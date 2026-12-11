//! Scratch probe for plan 1b-4b-1's brainstorm, never for `main`: what the 5 s
//! session check can see. (1) What a query returns that could tell a recreated
//! session from ours, and whether an impostor can copy it. (2) Whether an
//! administrator can change a running session (`ControlTraceW` update) without
//! `ProcessTrace` returning, and whether a query shows it. Elevated; CI's
//! `b4-probe` workflow runs it.
#![cfg(windows)]

use atlas_etw::providers::session_a;
use atlas_etw::session::{self, Config, EventRecord, Session};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::Duration;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{GUID, PCWSTR};

const SA: &str = "Atlas-Probe2-Sensor";
const SB: &str = "Atlas-Probe2-Process";
/// `EVENT_TRACE_USE_MS_FLUSH_TIMER` (evntrace.h); missing from the `windows` crate.
const EVENT_TRACE_USE_MS_FLUSH_TIMER: u32 = 0x10;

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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn control(name: &str, props: &mut Props, code: EVENT_TRACE_CONTROL) -> u32 {
    let n = wide(name);
    // SAFETY: a properties buffer with room for the name; NUL-terminated name.
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, PCWSTR(n.as_ptr()), props.get(), code) }.0
}

fn query(name: &str) -> (u32, Props) {
    let mut p = Props::new();
    let st = control(name, &mut p, EVENT_TRACE_CONTROL_QUERY);
    (st, p)
}

fn qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: a valid out pointer.
    unsafe { QueryPerformanceCounter(&mut v) }.unwrap();
    v
}

fn freq() -> i64 {
    let mut v = 0i64;
    // SAFETY: a valid out pointer.
    unsafe { QueryPerformanceFrequency(&mut v) }.unwrap();
    v
}

fn fields(p: &mut Props) -> String {
    let p = p.get();
    // SAFETY: after a query these union members hold the session handle and a timestamp.
    let (hist, ts) = unsafe { (p.Wnode.Anonymous1.HistoricalContext, p.Wnode.Anonymous2.TimeStamp) };
    format!(
        "{{\"guid\":\"{:032x}\",\"hist\":{hist},\"timestamp\":{ts},\"client_context\":{},\"wnode_flags\":{},\
         \"mode\":{},\"enable_flags\":{},\"flush_timer\":{},\"buffer_kb\":{},\"min\":{},\"max\":{},\"buffers\":{},\
         \"logger_thread\":{},\"events_lost\":{},\"rt_lost\":{}}}",
        p.Wnode.Guid.to_u128(),
        p.Wnode.ClientContext,
        p.Wnode.Flags,
        p.LogFileMode,
        p.EnableFlags.0,
        p.FlushTimer,
        p.BufferSize,
        p.MinimumBuffers,
        p.MaximumBuffers,
        p.NumberOfBuffers,
        p.LoggerThreadId.0 as usize,
        p.EventsLost,
        p.RealTimeBuffersLost,
    )
}

fn start(is_b: bool) -> Session {
    if is_b {
        Session::start(&Config::session_b(SB)).expect("start B")
    } else {
        let s = Session::start(&Config::session_a(SA)).expect("start A");
        for e in session_a(true, true) {
            s.enable(&e).expect("enable");
        }
        s
    }
}

/// An impostor: a session under our name with the settings and GUID a query
/// of ours returned.
fn impostor(name: &str, is_b: bool, guid: u128) -> u32 {
    let cfg = if is_b { Config::session_b(name) } else { Config::session_a(name) };
    let n = wide(name);
    let mut props = Props::new();
    let p = props.get();
    p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.Wnode.ClientContext = 1;
    p.Wnode.Guid = GUID::from_u128(guid);
    p.BufferSize = cfg.buffer_kb;
    p.MinimumBuffers = cfg.min_buffers;
    p.MaximumBuffers = cfg.max_buffers;
    p.FlushTimer = cfg.flush_timer_ms;
    p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_USE_MS_FLUSH_TIMER;
    if is_b {
        p.LogFileMode |= EVENT_TRACE_SYSTEM_LOGGER_MODE;
        p.EnableFlags = EVENT_TRACE_FLAG_PROCESS;
    }
    let mut h = CONTROLTRACE_HANDLE::default();
    // SAFETY: as in `Session::start`.
    unsafe { StartTraceW(&mut h, PCWSTR(n.as_ptr()), props.get()) }.0
}

fn identity_round(is_b: bool, n: u32) {
    let name = if is_b { SB } else { SA };
    let ours = start(is_b);
    let (st1, mut q1) = query(name);
    let guid = q1.get().Wnode.Guid.to_u128();
    let f1 = fields(&mut q1);
    session::stop_by_name(name).expect("stop");
    ours.abandon();
    let st_imp = impostor(name, is_b, guid);
    let (st2, mut q2) = query(name);
    let f2 = fields(&mut q2);
    println!(
        "IDENTITY {{\"session\":\"{}\",\"round\":{n},\"query_ours\":{st1},\"impostor_start\":{st_imp},\
         \"query_impostor\":{st2},\"ours\":{f1},\"impostor\":{f2}}}",
        if is_b { "B" } else { "A" },
    );
    let _ = session::stop_by_name(name);
}

#[derive(Default, Clone)]
struct Seen {
    count: Arc<AtomicU64>,
    /// Session B: process Start events only.
    starts: Arc<AtomicU64>,
    /// Largest delivery lag in this window, in QPC ticks.
    max_lag: Arc<AtomicI64>,
}

fn watch(seen: Seen) -> impl FnMut(&EventRecord) + Send + 'static {
    move |rec| {
        seen.count.fetch_add(1, Ordering::Relaxed);
        if rec.opcode() == 1 {
            seen.starts.fetch_add(1, Ordering::Relaxed);
        }
        seen.max_lag.fetch_max(qpc() - rec.timestamp(), Ordering::Relaxed);
    }
}

/// Events, process starts and the largest lag (ms) in the next `secs` seconds.
fn window(seen: &Seen, secs: u64) -> (u64, u64, f64) {
    let c0 = seen.count.load(Ordering::Relaxed);
    let s0 = seen.starts.load(Ordering::Relaxed);
    seen.max_lag.store(0, Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(secs));
    let lag = seen.max_lag.load(Ordering::Relaxed) as f64 * 1000.0 / freq() as f64;
    (seen.count.load(Ordering::Relaxed) - c0, seen.starts.load(Ordering::Relaxed) - s0, lag)
}

fn update_case(is_b: bool, label: &str, n: u32, change: impl FnOnce(&mut EVENT_TRACE_PROPERTIES)) {
    let name = if is_b { SB } else { SA };
    let s = start(is_b);
    let seen = Seen::default();
    let consumer = session::consume(name, watch(seen.clone())).expect("consume");
    std::thread::sleep(Duration::from_millis(1500));
    let before = window(&seen, 3);
    let (_, mut p) = query(name);
    let f_before = fields(&mut p);
    {
        let h = p.get();
        h.LogFileNameOffset = 0;
        change(h);
    }
    let st = control(name, &mut p, EVENT_TRACE_CONTROL_UPDATE);
    let after = window(&seen, 3);
    let later = window(&seen, 3);
    let finished = consumer.is_finished();
    let (st_q, mut q) = query(name);
    let f_after = fields(&mut q);
    println!(
        "UPDATE {{\"session\":\"{}\",\"case\":\"{label}\",\"round\":{n},\"update_status\":{st},\
         \"consumer_finished\":{finished},\"before\":[{},{},{:.1}],\"after\":[{},{},{:.1}],\"later\":[{},{},{:.1}],\
         \"query_status\":{st_q},\"fields_before\":{f_before},\"fields_after\":{f_after}}}",
        if is_b { "B" } else { "A" },
        before.0, before.1, before.2, after.0, after.1, after.2, later.0, later.1, later.2,
    );
    let _ = session::stop_by_name(name);
    s.abandon();
    consumer.close();
}

#[test]
#[ignore = "needs administrator rights"]
fn session_identity() {
    let stop = Arc::new(AtomicBool::new(false));
    // Activity for both sessions: files, and a process every 100 ms.
    let churn = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let p = std::env::temp_dir().join("atlas-b4-probe2.txt");
            let mut i = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let _ = std::fs::write(&p, b"x");
                let _ = std::fs::remove_file(&p);
                i += 1;
                if i % 20 == 0 {
                    let _ = std::process::Command::new("cmd.exe").args(["/c", "exit"]).status();
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    for n in 0..4 {
        identity_round(false, n);
        identity_round(true, n);
    }
    for n in 0..2 {
        update_case(true, "b_flags_zero", n, |p| p.EnableFlags = EVENT_TRACE_FLAG(0));
        update_case(true, "b_realtime_off", n, |p| p.LogFileMode &= !EVENT_TRACE_REAL_TIME_MODE);
        update_case(false, "a_flush_30s", n, |p| p.FlushTimer = 30_000);
        update_case(false, "a_realtime_off", n, |p| p.LogFileMode &= !EVENT_TRACE_REAL_TIME_MODE);
        update_case(false, "a_max_buffers_min", n, |p| p.MaximumBuffers = p.MinimumBuffers);
        update_case(false, "a_none", n, |_| {});
    }
    stop.store(true, Ordering::Relaxed);
    churn.join().unwrap();
}
