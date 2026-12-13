//! Starting and stopping the sensor (sensor spec §3.2, §11.4; plan 1b-3c,
//! decisions D1 and D4): identity, the two sessions and their consumers, the
//! callbacks' intakes, the Windows services, and the pipeline thread running
//! [`crate::driver::Driver`] into a sink.
//!
//! Plan 1b-4a runs it from `atlas-agent run` with the buffer writer as the
//! sink and the health thread reading its counters ([`Running::health_sources`]).

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use atlas_etw::providers;
use atlas_etw::session::{self, Consumer, ConsumerCounters, EtwError, EventRecord, Session, SessionInfo, VersionGate};
use atlas_schema::{Event, EventId};

use super::identity::{self, IdentityError, Started};
use super::lookups::WinLookups;
use super::services::Services;
use super::util::qpc_now;
use crate::config::{Config, ServiceConfig};
use crate::counters::{Counters, IntakeCounters, ServiceCounters};
use crate::driver::{Control, Driver, DriverConfig};
use crate::health::ThreadList;
use crate::input::{Header, Session as Which};
use crate::intake::{Intake, Queues};
use crate::pipeline::{Pipeline, Setup};
use crate::queue::QueueGauge;
use crate::watchlist::BadPattern;

/// What to start.
#[derive(Debug, Clone)]
pub struct AgentOptions {
    /// Session A (the manifest providers) and Session B (the system logger's
    /// process events). Tests use `Atlas-Test-*` names (§12.3).
    pub sensor_session: String,
    pub process_session: String,
    pub config: Config,
    pub services: ServiceConfig,
    pub driver: DriverConfig,
    /// `device.json` (§6.1).
    pub device_file: PathBuf,
}

#[derive(Debug)]
pub enum AgentError {
    Identity(IdentityError),
    Etw(EtwError),
    Watchlist(BadPattern),
    /// A configuration `check()` refused.
    Config(String),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentError::Identity(e) => write!(f, "{e}"),
            AgentError::Etw(e) => write!(f, "{e}"),
            AgentError::Watchlist(e) => write!(f, "watchlist: {e:?}"),
            AgentError::Config(e) => write!(f, "configuration: {e}"),
        }
    }
}

impl std::error::Error for AgentError {}

/// The running sensor. [`Running::stop`] stops it cleanly; dropping it stops
/// it without waiting for the hold.
pub struct Running {
    sensor: Option<Session>,
    process: Option<Session>,
    consumers: Vec<Consumer>,
    /// Each session's callback counters, Session A's then B's: owned here, so
    /// a restarted session's consumer counts on into the same ones (review M1).
    counters: [ConsumerCounters; 2],
    /// Senders kept so the queues stay open while a session is restarted
    /// (plan 1b-4's watchdog); dropped at stop, which ends the pipeline loop.
    spare: Option<Queues>,
    pipeline: Option<JoinHandle<Counters>>,
    control: Sender<Control<WinLookups>>,
    intake: Arc<IntakeCounters>,
    services: Arc<ServiceCounters>,
    seeding: bool,
    started: Started,
    /// The pipeline's settings as started (seeding turned off without
    /// `SeDebugPrivilege`): what a replacement `Intake` needs (plan 1b-4).
    config: Config,
    names: [String; 2],
}

/// What a stopped sensor counted.
#[derive(Debug)]
pub struct Stopped {
    /// The pipeline's counters, or the message of the panic that ended its
    /// thread (its counters died with it).
    pub pipeline: Result<Counters, String>,
    pub intake: Arc<IntakeCounters>,
    pub services: Arc<ServiceCounters>,
    /// Callbacks that panicked, both sessions (`loss.callback_panics`).
    pub callback_panics: u64,
    /// Events each consumer was delivered, Session A's then B's (`throughput`).
    pub received: [u64; 2],
    /// The sessions as they stopped: their final loss counters.
    pub sensor_session: Option<SessionInfo>,
    pub process_session: Option<SessionInfo>,
}

/// What the health thread reads while the sensor runs (plan 1b-4a, D1).
#[derive(Clone)]
pub struct HealthSources {
    /// The pipeline's counters are read through it, between two passes.
    pub control: Sender<Control<WinLookups>>,
    pub intake: Arc<IntakeCounters>,
    pub services: Arc<ServiceCounters>,
    /// Each session's callback counters (panics, events delivered), Session
    /// A's then B's: the agent's, so they survive a session restart.
    pub counters: [ConsumerCounters; 2],
    /// Session A's and Session B's names, for their loss counters.
    pub sessions: [String; 2],
    pub seeding: bool,
    /// Lists the agent's threads with their CPU time (`win::health::threads`;
    /// a test counts its calls). It costs ~45 ms, so it runs at most once a
    /// report period, for a report (plan 1b-4a-p1, Q7, review m3).
    pub threads: Arc<dyn Fn() -> Option<ThreadList> + Send + Sync>,
    /// The event queues' (and, added by `run`, the sink's) gauges, by name
    /// (R6, review 7).
    pub queues: Vec<(&'static str, QueueGauge)>,
}

/// Starts the sensor (§11.4): identity, the services, both sessions and their
/// consumers, then the pipeline thread. The pipeline's start-up seeding pass
/// is asked for on its first pass, after the sessions started (§3.2).
pub fn start(opts: AgentOptions, sink: impl FnMut(Event) + Send + 'static) -> Result<Running, AgentError> {
    opts.services.check().map_err(|e| AgentError::Config(e.to_string()))?;
    let started = identity::start(&opts.device_file).map_err(AgentError::Identity)?;
    let services = Services::start(&opts.services);
    let mut config = opts.config.clone();
    if !services.seeding() {
        config.seed_on_start = false;
        config.seed_on_miss = false;
    }
    let setup = Setup {
        config: config.clone(),
        ticks: started.ticks,
        anchor: started.anchor,
        identity: started.identity,
        current_control_set: started.current_control_set,
        self_keys: vec![started.self_key],
        started: started.started,
    };
    let pipeline =
        Pipeline::new(setup, WinLookups::new(), Box::new(|_| EventId::new_v7())).map_err(AgentError::Watchlist)?;

    let (ktx, krx) = crate::queue::bounded(opts.driver.kernel_queue_cap);
    let (utx, urx) = crate::queue::bounded(opts.driver.user_queue_cap);
    let queues = || Queues { kernel: ktx.clone(), user: utx.clone() };
    let intake_counters = Arc::new(IntakeCounters::default());
    let self_keys = [started.self_key];
    let fast_read = config.registry_value_reads.then(|| services.fast_read());
    let sensor_intake =
        Intake::new(Which::Sensor, &config, started.ticks, queues(), intake_counters.clone(), fast_read, &self_keys);
    let process_intake =
        Intake::new(Which::Process, &config, started.ticks, queues(), intake_counters.clone(), None, &self_keys);

    let sensor = Session::start(&session::Config::session_a(&opts.sensor_session)).map_err(AgentError::Etw)?;
    for e in providers::session_a(config.network_udp, config.file_op_end) {
        sensor.enable(&e).map_err(AgentError::Etw)?;
    }
    let process = Session::start(&session::Config::session_b(&opts.process_session)).map_err(AgentError::Etw)?;
    let counters = [ConsumerCounters::default(), ConsumerCounters::default()];
    let consumers = vec![
        session::consume_with(
            &opts.sensor_session,
            callback(Which::Sensor, sensor_intake),
            counters[0].clone(),
            |_| {},
        )
        .map_err(AgentError::Etw)?,
        session::consume_with(
            &opts.process_session,
            callback(Which::Process, process_intake),
            counters[1].clone(),
            |_| {},
        )
        .map_err(AgentError::Etw)?,
    ];

    let service_counters = services.counters();
    let seeding = services.seeding();
    let (control, control_rx) = channel();
    let driver =
        Driver::new(pipeline, services, krx, urx, Box::new(qpc_now), Box::new(identity::anchor), opts.driver.clone())
            .with_control(control_rx);
    let pipeline = std::thread::Builder::new()
        .name("atlas-pipeline".into())
        .spawn(move || driver.run(sink))
        .expect("spawn the pipeline thread");
    Ok(Running {
        sensor: Some(sensor),
        process: Some(process),
        consumers,
        counters,
        spare: Some(queues()),
        pipeline: Some(pipeline),
        control,
        intake: intake_counters,
        services: service_counters,
        seeding,
        started,
        config,
        names: [opts.sensor_session, opts.process_session],
    })
}

/// The ETW callback (§3.2 [1]): parse with the version check, then the intake.
fn callback(which: Which, mut intake: Intake) -> impl FnMut(&EventRecord) + Send + 'static {
    let mut gate = VersionGate::new();
    move |rec| {
        let header =
            Header { session: which, pid: rec.pid(), tid: rec.tid(), ts: rec.timestamp(), start_key: rec.start_key() };
        intake.on_event(header, gate.parse(rec));
    }
}

impl Running {
    /// Whether the seeder runs (`housekeeping.seeding_enabled`).
    pub fn seeding(&self) -> bool {
        self.seeding
    }

    pub fn started(&self) -> &Started {
        &self.started
    }

    pub fn intake_counters(&self) -> &Arc<IntakeCounters> {
        &self.intake
    }

    pub fn service_counters(&self) -> &Arc<ServiceCounters> {
        &self.services
    }

    /// The pipeline's settings as started.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Work to run on the pipeline thread between two passes (`driver::Control`):
    /// the canary's self key, Sensor Health reads (plan 1b-4).
    pub fn control(&self) -> Sender<Control<WinLookups>> {
        self.control.clone()
    }

    /// The sources of the Sensor Health reports.
    pub fn health_sources(&self) -> HealthSources {
        HealthSources {
            control: self.control.clone(),
            intake: self.intake.clone(),
            services: self.services.clone(),
            counters: self.counters.clone(),
            sessions: self.names.clone(),
            seeding: self.seeding,
            threads: Arc::new(super::health::threads),
            queues: self
                .spare
                .as_ref()
                .map(|q| vec![("kernel_queue", q.kernel.gauge()), ("user_queue", q.user.gauge())])
                .unwrap_or_default(),
        }
    }

    /// Whether the pipeline thread still runs: if it panicked, the callbacks'
    /// sends fail and nothing is emitted (the watchdog's check, plan 1b-4).
    pub fn pipeline_running(&self) -> bool {
        self.pipeline.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// A clean stop (§11.4): flush both sessions, wait out the hold, stop the
    /// sessions so the consumers deliver the rest and finish, then let the
    /// pipeline drain and stop. No event logged before this call is lost.
    pub fn stop(mut self) -> Stopped {
        for s in [&self.sensor, &self.process].into_iter().flatten() {
            let _ = s.flush();
        }
        std::thread::sleep(self.config.hold);
        self.finish()
    }

    fn finish(&mut self) -> Stopped {
        let mut last = [self.sensor.take(), self.process.take()].map(|s| s.and_then(|s| s.stop().ok()));
        // A stopped session's consumer delivers what is left and finishes; its
        // panic count is read after that (review R-m7).
        let t0 = std::time::Instant::now();
        while self.consumers.iter().any(|c| !c.is_finished()) && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let load = |a: &AtomicU64| a.load(std::sync::atomic::Ordering::Relaxed);
        let callback_panics = self.counters.iter().map(|c| load(&c.panics)).sum();
        let received = [0, 1].map(|i| load(&self.counters[i].received));
        // Closing a consumer drops its callback, and with it the intake's senders
        // and Session A's `FastRead`: before the services go (R-m11).
        for c in self.consumers.drain(..) {
            c.close();
        }
        self.spare = None;
        // A panicked pipeline thread must not take the caller down with it:
        // `run` still sends the final report and flushes the buffer.
        let pipeline = match self.pipeline.take().map(JoinHandle::join) {
            Some(Ok(c)) => Ok(c),
            Some(Err(p)) => Err(crate::panic_message(p.as_ref())),
            None => Ok(Counters::default()),
        };
        Stopped {
            pipeline,
            intake: self.intake.clone(),
            services: self.services.clone(),
            callback_panics,
            received,
            sensor_session: last[0].take(),
            process_session: last[1].take(),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.pipeline.is_some() {
            self.finish();
        }
    }
}
