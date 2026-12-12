//! Scratch probe for plan 1b-4b-1's verify-first, never for `main`: how long a
//! start-up pass takes while the machine runs (B4, R1: events on unknown handles
//! wait for it). A restart asks for keys then files, one at a time (B7); this
//! times each from the request to its snapshot, back to back as in a stop loop.
//! `PASS_PROBE_SPIN=n` keeps n threads busy in this process meanwhile (CI's
//! stand-in for a busy machine; the host run uses its own load instead).
//! `PASS_PROBE_ROUNDS` (default 6). Elevated (SeDebugPrivilege).
#![cfg(windows)]

use atlas_agent::config::ServiceConfig;
use atlas_agent::services::{HandleKind, Reply, Request};
use atlas_agent::win::Services;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: a valid out pointer.
    unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&mut v) }.expect("qpc");
    v
}

fn qpc_freq() -> i64 {
    let mut v = 0i64;
    // SAFETY: a valid out pointer.
    unsafe { windows::Win32::System::Performance::QueryPerformanceFrequency(&mut v) }.expect("qpf");
    v
}

/// One pass of `kind`: (ms to the reply, ms from the request to T_snap, named, unnamable).
fn pass(s: &Services, kind: HandleKind) -> (f64, f64, usize, usize) {
    let f = qpc_freq() as f64 / 1000.0;
    let asked = qpc();
    let t = Instant::now();
    s.submit(Request::Seed { kind, addresses: vec![] });
    loop {
        for r in s.replies() {
            if let Reply::Snapshot(snap) = r {
                assert_eq!(snap.kind, kind);
                return (
                    t.elapsed().as_secs_f64() * 1000.0,
                    (snap.taken - asked) as f64 / f,
                    snap.named.len(),
                    snap.unnamable.len(),
                );
            }
        }
        assert!(t.elapsed() < Duration::from_secs(120), "no snapshot in 120 s");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "needs administrator rights"]
fn pass_time() {
    let spin: usize = std::env::var("PASS_PROBE_SPIN").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let rounds: usize = std::env::var("PASS_PROBE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
    let label = std::env::var("PASS_PROBE_LABEL").unwrap_or_else(|_| "run".into());
    let cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    let s = Services::start(&ServiceConfig::default());
    assert!(s.seeding(), "seeding is off: not elevated?");

    let stop = Arc::new(AtomicBool::new(false));
    let spinners: Vec<_> = (0..spin)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut x = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
                }
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(500));

    for n in 0..rounds {
        let t = Instant::now();
        let (k_ms, k_snap, k_named, k_un) = pass(&s, HandleKind::Key);
        let (f_ms, f_snap, f_named, f_un) = pass(&s, HandleKind::File);
        println!(
            "PASS {{\"label\":\"{label}\",\"round\":{n},\"cpus\":{cpus},\"spin\":{spin},\
             \"key_ms\":{k_ms:.1},\"key_tsnap_ms\":{k_snap:.1},\"key_named\":{k_named},\"key_unnamable\":{k_un},\
             \"file_ms\":{f_ms:.1},\"file_tsnap_ms\":{f_snap:.1},\"file_named\":{f_named},\"file_unnamable\":{f_un},\
             \"both_ms\":{:.1}}}",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    stop.store(true, Ordering::Relaxed);
    for h in spinners {
        h.join().unwrap();
    }
    let c = s.counters();
    println!("PASS_COUNTERS {c:?}");
}
