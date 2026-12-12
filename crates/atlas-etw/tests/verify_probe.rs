//! Scratch probe for plan 1b-4b-1's verify-first, never for `main`.
//! - `dcend` (B8, M7): when Session B's `DCEnd`s arrive after its flags go to 0;
//!   that none come in a normal run; whether an external stop (another process)
//!   or our own stop brings them too.
//! - `first_query` (M6): what the first query after we start a session returns
//!   for the flush timer and the buffers, against what we asked.
//!
//! Elevated; CI's `verify-probe` workflow runs it.
#![cfg(windows)]

use atlas_etw::parse::{ClassicKind, RawEvent, parse};
use atlas_etw::session::{self, Config, Consumer, EventRecord, Session};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::core::PCWSTR;

const SA: &str = "Atlas-ProbeV1-Sensor";
const SB: &str = "Atlas-ProbeV1-Process";

struct Props(Vec<u64>);

impl Props {
    fn new() -> Props {
        let mut p = Props(vec![0u64; (size_of::<EVENT_TRACE_PROPERTIES>() + 2 * 1024).div_ceil(8)]);
        let len = (p.0.len() * 8) as u32;
        let h = p.get();
        h.Wnode.BufferSize = len;
        h.LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        p
    }

    fn get(&mut self) -> &mut EVENT_TRACE_PROPERTIES {
        // SAFETY: larger than the struct, 8-byte aligned, all-zero is valid.
        unsafe { &mut *self.0.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>() }
    }
}

fn control(name: &str, props: &mut Props, code: EVENT_TRACE_CONTROL) -> u32 {
    let n: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: a properties buffer with room for the name; NUL-terminated name.
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, PCWSTR(n.as_ptr()), props.get(), code) }.0
}

fn update(name: &str, change: impl FnOnce(&mut EVENT_TRACE_PROPERTIES)) -> u32 {
    let mut p = Props::new();
    assert_eq!(control(name, &mut p, EVENT_TRACE_CONTROL_QUERY), 0, "query");
    p.get().LogFileNameOffset = 0;
    change(p.get());
    control(name, &mut p, EVENT_TRACE_CONTROL_UPDATE)
}

/// The settings fields of a query, as JSON.
fn settings(name: &str) -> String {
    let mut p = Props::new();
    let st = control(name, &mut p, EVENT_TRACE_CONTROL_QUERY);
    let h = p.get();
    format!(
        "{{\"status\":{st},\"buffer_kb\":{},\"min_buffers\":{},\"max_buffers\":{},\"flush_timer\":{},\
         \"number_of_buffers\":{},\"free_buffers\":{},\"log_file_mode\":{},\"enable_flags\":{},\"age_limit\":{}}}",
        h.BufferSize,
        h.MinimumBuffers,
        h.MaximumBuffers,
        h.FlushTimer,
        h.NumberOfBuffers,
        h.FreeBuffers,
        h.LogFileMode,
        h.EnableFlags.0,
        unsafe { h.Anonymous.AgeLimit }
    )
}

/// (kind, pid, ms since the mark)
type Log = Arc<Mutex<Vec<(u8, u32, f64)>>>;

struct Watch {
    log: Log,
    mark: Arc<Mutex<Instant>>,
    consumer: Consumer,
    session: Option<Session>,
}

impl Watch {
    fn start() -> Watch {
        let _ = session::stop_by_name(SB);
        let log: Log = Arc::default();
        let mark = Arc::new(Mutex::new(Instant::now()));
        let session = Session::start(&Config::session_b(SB)).expect("start B");
        let (l, m) = (log.clone(), mark.clone());
        let consumer = session::consume(SB, move |rec: &EventRecord| {
            let Some(meta) = rec.meta() else { return };
            if let Ok(RawEvent::ClassicProcess(p)) = parse(&meta, rec.payload()) {
                let ms = m.lock().unwrap().elapsed().as_secs_f64() * 1000.0;
                l.lock().unwrap().push((p.kind as u8, p.pid, ms));
            }
        })
        .expect("consume");
        std::thread::sleep(Duration::from_millis(1500));
        Watch { log, mark, consumer, session: Some(session) }
    }

    /// Clears the log and restarts the clock.
    fn mark(&self) {
        self.log.lock().unwrap().clear();
        *self.mark.lock().unwrap() = Instant::now();
    }

    fn since(&self) -> f64 {
        self.mark.lock().unwrap().elapsed().as_secs_f64() * 1000.0
    }

    /// (count, first ms, last ms) of `kind` since the mark.
    fn of(&self, kind: ClassicKind) -> (usize, Option<f64>, Option<f64>) {
        let log = self.log.lock().unwrap();
        let ms: Vec<f64> = log.iter().filter(|e| e.0 == kind as u8).map(|e| e.2).collect();
        (ms.len(), ms.iter().copied().reduce(f64::min), ms.iter().copied().reduce(f64::max))
    }

    fn end(mut self) {
        let _ = session::stop_by_name(SB);
        if let Some(s) = self.session.take() {
            s.abandon();
        }
        self.consumer.close();
    }
}

fn opt(v: Option<f64>) -> String {
    v.map_or("null".into(), |v| format!("{v:.1}"))
}

fn churn(ms: u64) -> usize {
    let t = Instant::now();
    let mut n = 0;
    while t.elapsed() < Duration::from_millis(ms) {
        let mut c = std::process::Command::new("cmd.exe").args(["/c", "exit"]).spawn().expect("cmd");
        c.wait().unwrap();
        n += 1;
        std::thread::sleep(Duration::from_millis(100));
    }
    n
}

#[test]
#[ignore = "needs administrator rights"]
fn dcend() {
    let normal_ms: u64 = std::env::var("DCEND_NORMAL_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(30_000);

    // A normal run: processes start and exit; no DCEnd expected.
    let w = Watch::start();
    w.mark();
    let n = churn(normal_ms);
    let (d, _, _) = w.of(ClassicKind::DcEnd);
    let (st, _, _) = w.of(ClassicKind::Start);
    let (en, _, _) = w.of(ClassicKind::End);
    println!("NORMAL {{\"ms\":{normal_ms},\"spawned\":{n},\"start\":{st},\"end\":{en},\"dcend\":{d}}}");

    // Flags to 0 by an update, then put back: when do the DCEnds come?
    for r in 0..4 {
        w.mark();
        let running = w_dcstart_proxy();
        let st0 = update(SB, |p| p.EnableFlags = EVENT_TRACE_FLAG(0));
        let upd_ms = w.since();
        std::thread::sleep(Duration::from_millis(3000));
        let (d, first, last) = w.of(ClassicKind::DcEnd);
        let st1 = update(SB, |p| p.EnableFlags = EVENT_TRACE_FLAG_PROCESS);
        std::thread::sleep(Duration::from_millis(1500));
        println!(
            "FLAGS0 {{\"round\":{r},\"status\":{st0},\"update_ms\":{upd_ms:.1},\"running\":{running},\"dcend\":{d},\
             \"first_ms\":{},\"last_ms\":{},\"restore_status\":{st1}}}",
            opt(first),
            opt(last)
        );
    }
    w.end();

    // A stop: by another process (logman), or our own ControlTrace stop.
    for r in 0..6 {
        let external = r % 2 == 0;
        let mut w = Watch::start();
        w.mark();
        let ok = if external {
            std::process::Command::new("logman")
                .args(["stop", SB, "-ets"])
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        } else {
            w.session.take().unwrap().stop().is_ok()
        };
        let stop_ms = w.since();
        let t = Instant::now();
        while !w.consumer.is_finished() && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let finished_ms = w.since();
        let (d, first, last) = w.of(ClassicKind::DcEnd);
        let (e, _, _) = w.of(ClassicKind::End);
        println!(
            "STOP {{\"round\":{r},\"by\":\"{}\",\"ok\":{ok},\"stop_ms\":{stop_ms:.1},\"finished\":{},\
             \"finished_ms\":{finished_ms:.1},\"dcend\":{d},\"first_ms\":{},\"last_ms\":{},\"end\":{e}}}",
            if external { "logman" } else { "own" },
            w.consumer.is_finished(),
            opt(first),
            opt(last)
        );
        w.end();
    }
}

/// Processes running now, as the system counts them.
fn w_dcstart_proxy() -> usize {
    let out = std::process::Command::new("tasklist").args(["/fo", "csv", "/nh"]).output().expect("tasklist");
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).count()
}

#[test]
#[ignore = "needs administrator rights"]
fn first_query() {
    let cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    for r in 0..3 {
        for (name, cfg) in [(SA, Config::session_a(SA)), (SB, Config::session_b(SB))] {
            let _ = session::stop_by_name(name);
            let s = Session::start(&cfg).expect("start");
            let first = settings(name);
            std::thread::sleep(Duration::from_millis(2000));
            let later = settings(name);
            println!(
                "FIRSTQ {{\"round\":{r},\"session\":\"{name}\",\"cpus\":{cpus},\
                 \"asked\":{{\"buffer_kb\":{},\"min_buffers\":{},\"max_buffers\":{},\"flush_timer\":{}}},\
                 \"first\":{first},\"after_2s\":{later}}}",
                cfg.buffer_kb, cfg.min_buffers, cfg.max_buffers, cfg.flush_timer_ms
            );
            s.stop().expect("stop");
        }
    }
}
