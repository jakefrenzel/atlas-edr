//! Scratch probe for plan 1b-4b-1's brainstorm, never for `main`: how a changed
//! session setting is repaired. Session B's flags are set to 0 (blind), processes
//! start during the blindness, then the flags are restored by an update or the
//! session is restarted. Which processes does the agent learn about afterwards?
//! Also: restoring Session A's flush timer by an update. Elevated; CI's
//! `b4-probe` workflow runs it.
#![cfg(windows)]

use atlas_etw::parse::{ClassicKind, RawEvent, parse};
use atlas_etw::session::{self, Config, Consumer, EventRecord, Session};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::core::PCWSTR;

const SA: &str = "Atlas-Probe3-Sensor";
const SB: &str = "Atlas-Probe3-Process";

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

/// Queries, applies `change`, updates. Returns the update's status.
fn update(name: &str, change: impl FnOnce(&mut EVENT_TRACE_PROPERTIES)) -> u32 {
    let mut p = Props::new();
    assert_eq!(control(name, &mut p, EVENT_TRACE_CONTROL_QUERY), 0, "query");
    p.get().LogFileNameOffset = 0;
    change(p.get());
    control(name, &mut p, EVENT_TRACE_CONTROL_UPDATE)
}

fn query(name: &str) -> (u32, u32) {
    let mut p = Props::new();
    assert_eq!(control(name, &mut p, EVENT_TRACE_CONTROL_QUERY), 0, "query");
    (p.get().EnableFlags.0, p.get().FlushTimer)
}

/// (phase, kind, pid, ms since the phase began)
type Log = Arc<Mutex<Vec<(u8, u8, u32, u64)>>>;

fn consume(log: Log, phase: Arc<AtomicU8>, since: Arc<Mutex<Instant>>) -> Consumer {
    session::consume(SB, move |rec: &EventRecord| {
        let Some(meta) = rec.meta() else { return };
        if let Ok(RawEvent::ClassicProcess(p)) = parse(&meta, rec.payload()) {
            let ms = since.lock().unwrap().elapsed().as_millis() as u64;
            log.lock().unwrap().push((phase.load(Ordering::Relaxed), p.kind as u8, p.pid, ms));
        }
    })
    .expect("consume")
}

fn round(n: u32, restart: bool) {
    let log: Log = Arc::default();
    let phase = Arc::new(AtomicU8::new(0));
    let since = Arc::new(Mutex::new(Instant::now()));
    let mut s = Session::start(&Config::session_b(SB)).expect("start B");
    let mut consumer = consume(log.clone(), phase.clone(), since.clone());
    std::thread::sleep(Duration::from_millis(1500));

    phase.store(1, Ordering::Relaxed);
    *since.lock().unwrap() = Instant::now();
    let st_blind = update(SB, |p| p.EnableFlags = EVENT_TRACE_FLAG(0));
    std::thread::sleep(Duration::from_millis(500));
    // During the blindness: three that keep running, three that exit at once.
    let mut long: Vec<_> = (0..3)
        .map(|_| {
            std::process::Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("ping")
        })
        .collect();
    let long_pids: Vec<u32> = long.iter().map(|c| c.id()).collect();
    let mut short_pids = Vec::new();
    for _ in 0..3 {
        let mut c = std::process::Command::new("cmd.exe").args(["/c", "exit"]).spawn().expect("cmd");
        short_pids.push(c.id());
        c.wait().unwrap();
    }
    std::thread::sleep(Duration::from_millis(500));

    phase.store(2, Ordering::Relaxed);
    *since.lock().unwrap() = Instant::now();
    let t = Instant::now();
    let st_repair;
    if restart {
        st_repair = session::stop_by_name(SB).map_or(1, |_| 0);
        s.abandon();
        consumer.close();
        s = Session::start(&Config::session_b(SB)).expect("restart B");
        consumer = consume(log.clone(), phase.clone(), since.clone());
    } else {
        st_repair = update(SB, |p| p.EnableFlags = EVENT_TRACE_FLAG_PROCESS);
    }
    let repair_ms = t.elapsed().as_secs_f64() * 1000.0;
    std::thread::sleep(Duration::from_millis(300));
    // A process after the repair: is the flag working again?
    let mut after = std::process::Command::new("cmd.exe").args(["/c", "exit"]).spawn().expect("cmd");
    let after_pid = after.id();
    after.wait().unwrap();
    std::thread::sleep(Duration::from_millis(2000));
    let (flags, _) = query(SB);

    let log = log.lock().unwrap().clone();
    let count = |ph: u8, k: ClassicKind| log.iter().filter(|e| e.0 == ph && e.1 == k as u8).count();
    let seen = |ph: u8, k: ClassicKind, pid: u32| log.iter().any(|e| e.0 == ph && e.1 == k as u8 && e.2 == pid);
    let first_dcstart = log.iter().filter(|e| e.0 == 2 && e.1 == ClassicKind::DcStart as u8).map(|e| e.3).min();
    let long_dc = long_pids.iter().filter(|p| seen(2, ClassicKind::DcStart, **p)).count();
    let long_any = long_pids.iter().filter(|p| log.iter().any(|e| e.2 == **p)).count();
    let short_any = short_pids.iter().filter(|p| log.iter().any(|e| e.2 == **p)).count();
    println!(
        "REPAIR {{\"round\":{n},\"method\":\"{}\",\"blind_status\":{st_blind},\"repair_status\":{st_repair},\
         \"repair_ms\":{repair_ms:.1},\"flags_after\":{flags},\
         \"blind\":{{\"start\":{},\"end\":{},\"dcstart\":{},\"dcend\":{}}},\
         \"after\":{{\"start\":{},\"end\":{},\"dcstart\":{},\"dcend\":{}}},\
         \"first_dcstart_ms\":{},\"long_running_in_dcstart\":{long_dc},\"long_running_seen_at_all\":{long_any},\
         \"short_lived_seen_at_all\":{short_any},\"after_start_seen\":{}}}",
        if restart { "restart" } else { "restore" },
        count(1, ClassicKind::Start),
        count(1, ClassicKind::End),
        count(1, ClassicKind::DcStart),
        count(1, ClassicKind::DcEnd),
        count(2, ClassicKind::Start),
        count(2, ClassicKind::End),
        count(2, ClassicKind::DcStart),
        count(2, ClassicKind::DcEnd),
        first_dcstart.map_or("null".into(), |m| m.to_string()),
        seen(2, ClassicKind::Start, after_pid),
    );
    for c in &mut long {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = session::stop_by_name(SB);
    s.abandon();
    consumer.close();
}

#[test]
#[ignore = "needs administrator rights"]
fn repair() {
    for n in 0..8 {
        round(n, n % 2 == 1);
    }
    // Session A's flush timer: raised, then restored by an update.
    let s = Session::start(&Config::session_a(SA)).expect("start A");
    for n in 0..4 {
        let up = update(SA, |p| p.FlushTimer = 30_000);
        let (_, raised) = query(SA);
        let back = update(SA, |p| p.FlushTimer = 250);
        let (_, restored) = query(SA);
        println!("FLUSH {{\"round\":{n},\"raise_status\":{up},\"raised\":{raised},\"restore_status\":{back},\"restored\":{restored}}}");
    }
    s.stop().expect("stop A");
}
