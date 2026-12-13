# Sub-project 1 — ETW Sensor Design (Agent Core)

**Status:** Approved (2026-10-02), revision 3. Revision 2 was approved on 2026-10-01; revision 3 folds the spike results (§15.3) and the decisions made during the spikes into the design sections (§17). Revision 1 had an independent review; its findings are folded in. Implementation: **plan 1a** (spikes S1–S10, §15.2) is done; **plan 1b** (the build) comes in six parts, each reviewed and approved before it runs (decision log, 2026-10-02; plan 1b-3 was split in two on 2026-10-05, and a plan 1b-3c added on 2026-10-06); plan 1b-1 (schema additions + `atlas-buffer`) is done (2026-10-04); plan 1b-2 (`atlas-etw`) is done (2026-10-05); plan 1b-3a (the `atlas-agent` pipeline core) is done (2026-10-05); plan 1b-3b (the Windows services behind it) is done (2026-10-06); plan 1b-3c (the driver, the agent-level live test, and deletes from the Cleanup outcome) is done (2026-10-06); plan 1b-4 is split in three (decision log, 2026-10-12): plan 1b-4a (a runnable agent: `run`, `dump`, `agent.toml`, the buffer as the sink, Sensor Health reports) is done (2026-10-13); the profiling step that comes before 1b-4b (decision log, 2026-10-12, D6) produced plan 1b-4a-p1 (the hash cache no longer forgets a file on a SetAttributes; the events each session delivers and each thread's CPU are measured), done (2026-10-15), and plan 1b-4a-p2 (on-miss seeding off; the pipeline's measured fixes; cache invalidations that wake no thread; Launch images hashed first; each bounded structure's size in the log; memory that follows contents; no power throttling), done (2026-10-27); the hour run (2026-10-31) met the CPU budget but not the working set, and produced plan 1b-4a-p3 (file map entries leave after their Cleanup; no provisional entry that nothing can name; one 1 s outcome window), done (2026-11-04); the hour run again (2026-11-04) met both budgets and ended the profiling step; plan 1b-4a-p4 (the hash workers and the seeder at normal priority) is done (2026-11-05); plan 1b-4b (blinding detection) is split in two (decision log, 2026-11-04, B1): plan 1b-4b-1 (the watchdog, session restart, Event Log Activity records) is specified (2026-12-10, §17; approved 2026-12-12) and built as two plans (P1): plan 1b-4b-1a (passes that can run again, the mid-run rundown, `atlas-etw`'s settings and end notice) is done (2026-12-12), then plan 1b-4b-1b (the watchdog), then a small plan for Session A's stalls (B9), then 1b-4b-2 (the canaries and the Kernel-EventTracing decision), then 1b-4c (the service and acceptance). Brainstorm handoff: [etw-sensor-brainstorm-notes](2026-10-01-etw-sensor-brainstorm-notes.md).
**Depends on:** 0a (event schema: domain types, `process_uid`, validating `TryFrom`), 0b (CI, nightly fuzz workflow).
**Depended on by:** sub-project 2 (adds enrollment + gRPC on top of the buffer's read API), sub-project 3 (fills the agent-side detection hook), sub-project 6 (the driver becomes a second sensor feeding the same pipeline).

---

## 1. Purpose & Scope

Build the **agent core**: a Rust user-mode agent that collects Windows telemetry through ETW, normalizes it into 0a domain events, enriches it, and stores it durably on disk until a transport (sub-project 2) ships it.

**In scope**
- `atlas-etw` crate: ETW session plumbing (Windows) and hand-written event parsers (portable).
- `atlas-buffer` crate: the on-disk segment log.
- `atlas-agent` binary: pipeline, process cache, enrichment, health watchdog, Windows-service wrapper, CLI.
- Additive schema changes to `atlas.events.v1` (§10).
- Verification spikes for the items 0a handed over and the new ones found in this brainstorm and its review (§15).
- Tests in three CI tiers, new fuzz targets, an operations runbook.

**Out of scope** (owned elsewhere)
- Transport, enrollment, mTLS, server → sub-project 2. The buffer's read API is designed for it (§8.5) but has no consumer yet.
- Detection logic → sub-project 3. The pipeline has an empty hook where it plugs in (§3.2).
- Tamper *resistance* (protecting the agent and its sessions) → sub-project 8. This sub-project *detects* blinding (§9).
- Boot-time coverage (an AutoLogger session that starts before the agent) → sub-project 8 (§16).
- Attack-simulation validation (Atomic Red Team) → first task once the `edr-test` VM exists (§14.2).
- Final performance budgets → sub-project 8. This spec sets provisional ones (§13).

**Development location:** ETW consumption is user-mode, so the agent is developed and run on the host. CLAUDE.md's VM-only rule applies to kernel driver code only.

## 2. Key Decisions (from brainstorm)

| # | Decision | Rationale |
|---|---|---|
| E1 | Scope = agent core (sensor, enrichment, buffer, dev CLI, service wrapper); no transport | Self-contained and runnable on a real machine; sub-project 2 adds only enrollment and gRPC. |
| E2 | Own thin `atlas-etw` crate on the official `windows` crate; hand-written parsers; TDH used only as an oracle | Learning goal; small auditable `unsafe` surface in a SYSTEM service; parsers fuzzable on Linux; no TDH per-event cost. `ferrisetw` rejected (last release 2024-06, hides the mechanics). |
| E3 | Manifest `Microsoft-Windows-Kernel-*` providers + DNS-Client in one real-time session | `EnableTraceEx2` gives the start-key enable property and event-ID filtering. |
| E10 | Revises E3: a second, minimal system-logger session for process events only | Kernel-Process ProcessStart has no command line; the classic Process Start event does (plus the user SID). |
| E4 | File: changes only, coalesced, plus a sensitive-path watchlist | Matches what rules use; Read volume avoided; credential-file access still visible. |
| E5 | SHA-256 + Authenticode for launched images and loaded modules, cached by file identity | High detection value; module loads are mostly cache hits. |
| E6 | Buffer = own append-only segment log | Queue workload; no compaction; cheap deletes; pure Rust, fuzzable. |
| E7 | Tests in three CI tiers: pure (Linux), `.etl` replay (Windows), live sessions (Windows) | Each tier catches a different class of bug; none needs the VM. |
| E8 | Network: TCP Open/Close; UDP flows synthesized in the agent, behind a measured CPU gate | UDP C2 is real; per-packet events never enabled. The gate passed (S9): UDP is on by default. |
| E9 | Sensor health monitoring in this sub-project: watchdog, canary, health records in the buffer | Blinding is a standard intrusion step; silent loss makes an EDR untrustworthy. |
| E11 | Never drop an event for lack of context: if the actor's uid is computable, emit with what is known (empty path/name) and count it; drop and count only when no uid can be computed. Carve-out (rev 3): a file write whose handle never resolves to a path is counted, not emitted (§7.1) | Incomplete telemetry beats missing telemetry; dropping creates a blind spot an attacker can aim at (very short-lived processes, activity right after a blinding). |
| E12 | Registry value data is read by the agent after the SetValueKey event and flagged as read after (§7.5). A fast path in Session A's callback reads within about 0.1–0.3 s; otherwise the ordered path reads about 1 s after the write | Kernel-Registry never fills `CapturedData` (S4), and value data is what registry detections key on. Racy by design; type and length checks catch most stale reads; the driver (sub-project 6) later supplies exact data. Re-decided after the rev 3 review showed the ordered path alone reads about 1 s late. Rejected: ordered path only; no data. |
| E13 | The `FileObject` and `KeyObject` maps are seeded from the system handle table at start and on a miss (on a miss: off by default since plan 1b-4a-p2), with snapshots applied in stream-time order and a negative cache for handles that cannot be named (§7.4); unresolvable registry paths are emitted with a `path_unresolved` flag | Neither provider has a rundown, and their names are relative to handles (S6, S7). The handle table's object addresses equal the ETW object fields (verified). Rejected: keeping it a documented gap; dropping (contradicts E11). |
| E14 | A process-launch canary joins the registry and file canaries (§9.2) | It costs 0.082% of one core with Defender on (S8), within the 0.1% threshold. |

## 3. Architecture

### 3.1 Crates

| Crate | Platform | Contents |
|---|---|---|
| `atlas-etw` | `parse` portable; `session` `#[cfg(windows)]` | **`parse`**: pure functions `&[u8]` (+ provider, event ID, version, per-event pointer size) → typed `RawEvent`. No `unsafe`. **`layout`**: the manifest layout of every version parsed. **`session`**: start, enable, consume, query and stop sessions; extended-data extraction (start key); the watchdog's primitives (query by name, provider state, stop by name); TDH for the version check and the test oracle. All of the sensor's ETW `unsafe` lives here, behind a safe API. What Session A's callback *does* (queues, rate limit, OperationEnd filter, early key map) is the agent's, passed to the consumer as a closure (plan 1b-2). |
| `atlas-buffer` | portable | Segment log (§8). No Windows or ETW knowledge; stores opaque records. |
| `atlas-agent` | binary; Windows functionality behind `#[cfg(windows)]` | Ordering stage, pipeline, process cache, coalescers, flow table, registry key map, enrichment and value reads, completion stage, handle-table seeder, watchdog, config, service wrapper, CLI. Compiles on Linux (all portable modules tested there); on non-Windows `main` exits with "unsupported platform". |

### 3.2 Threads and data flow

```
ETW (Session A: manifest providers; Session B: system logger, process events)
   │
[1] one consumer thread per session (ProcessTrace callback)
      parse → RawEvent (+ header: pid, tid, raw QPC timestamp, start key)
      Session A only: OperationEnd (24) forwarded only when its status is a failure;
        early registry key map + fast value-read trigger (§7.5) ──────────┐
      → kernel queue (Kernel-* + Session B)    ┐ bounded, never block;     │
      → user-mode queue (DNS-Client), per-PID  ┘ full ⇒ drop + count       │
        rate limit (§4.4)                                                   │
   │                                                                        │
[2] ordering stage: merges all queues; holds each event until               │
      now − event time ≥ hold (default 750 ms); releases in timestamp order │
      late arrivals (older than stream time) pass through at once, counted
   │                                                                        │
[3] pipeline thread: owns ALL mutable state, sees events in time order      │
      process cache · FileObject map · KeyObject map · Update coalescer     │
      UDP flow table · Launch join · failure-confirm window (12/26/27)      │
      actor resolution · canary matching · path normalization               │
      then, at emission: self-filter on the resolved actor                  │
      → domain Events (some pending: see "Pending events")                  │
   │              ▲ seeder replies         [4] workers (2) ◄────────────────┘
   │              │                            SHA-256 + Authenticode (§6.3), Launch images first
   │              │                            + 1 reader lane: registry value reads (§7.5)
   │              │                            + 1 expander lane: 8.3 name expansion (§7.2)
   │         [8] seeder: names key and file handles from the
   │             system handle table at start, and on a miss if enabled (§7.4)
[5] completion stage: emits in order; a pending event holds the line until
      completed, cancelled, or past its deadline, then goes as-is
   │
      agent-side detection hook (empty; sub-project 3)
   │
[6] buffer writer thread → segment log (§8)

[7] watchdog thread: session/provider checks, canaries, counters, restart (§9)
      (plan 1b-4a: the counters and Sensor Health reports; 1b-4b adds the rest)
```

**Order before state.** The stateful pipeline [3] must see events in timestamp order. Otherwise an ImageLoad that arrives before its ProcessStart misses the cache, and a Cleanup that arrives before its Write loses the Update. Stage [2] provides that order. Real-time ETW delivers per-CPU buffers at the session flush timer (250 ms, §4.1), so an event older than flush timer + scheduling slack has almost certainly arrived. The 750 ms hold is three flush periods. A late event (one older than stream time, the watermark; plan 1b-3a) is processed immediately, out of order, and counted. It is never dropped.

**Stream time.** [3]'s clock is the ordering watermark: max(timestamp of the last event [2] released, now − hold). It therefore keeps advancing when no events arrive. Every wait that depends on other events (the failure-confirm window, §5.5; when seeder snapshots apply, §7.4) is measured in stream time, so it is unaffected by how late events arrive. Waits for workers and the seeder are measured in wall time from the moment the event enters [5].

**Single owner of state.** One pipeline thread removes locking and its race conditions; per-event work is a few hash-map operations. Sharding by process is the escape hatch if profiling ever demands it. Two deliberate exceptions, both caches that never feed emitted fields directly: Session A's callback keeps an early registry key map for the fast value read (§7.5), and the seeder holds its last snapshot (§7.4). The seeder's answers reach the maps only through [3].

**Pending events.** [3] hands an event to [5] with an id and the reasons it is incomplete. Each reason has a deadline:
- enrichment, 1 s (§6.3);
- the Launch join, 1 s (§5.2);
- a registry value read, 1 s (§7.5);
- a 8.3 expansion, 1 s (§7.2);
- waiting for the seeder, 2 s (5 s during the first 30 s after start, while the initial pass runs, §7.4; plan 1b-4b-1: 5 s while a start-up pass that events may wait for is pending, R1).

[4] reports its results to [5] by event id. Seeder replies go to [3], which owns the maps; [3] then completes the waiting events in [5] by id. [3] can also cancel a pending event, which [5] then drops: for example a delete whose operation failed. An event is emitted when all its reasons are resolved or past their deadlines, except that a reason marked "drop at deadline" drops the event when it expires unresolved (§7.1). [5] is bounded: if more than 100 000 events are pending, the oldest goes out as is and `pending_overflow` counts it. End-to-end latency is about hold + time to complete: 1–2 s, at worst 3 s when the seeder is involved, and up to about 6 s while a start-up pass is pending (at start, and after a restart, at most once a minute, plan 1b-4b-1, R1): [5] emits in order, so one event waiting for the pass holds every event behind it. Prevention (sub-project 7) uses the driver path, not this one.

**Seeding.** Handles opened before the sessions started are never named by ETW (§7.4). The seeder [8] names them from the system handle table. At start the sessions start first and the seeder runs after, so no handle falls between the snapshot and the first event. Each snapshot is stamped with its QPC time, and [3] applies it in stream-time order (§7.4).

**Service lanes** (plan 1b-3b). The hash workers, the reader lane, the expander lane and the seeder each take at most 8,192 waiting requests; the hash workers have two queues of 8,192, Launch images taken before module loads (plan 1b-4a-p2, R4). A full lane drops the request and counts `service_queue_drops`: a dropped work request costs its event's deadline. The reader lane does no file I/O, so a stalled directory never delays a value read.
- **Invalidations wake no thread** (plan 1b-4a-p2, R3a). Waking a parked worker costs about 22 µs of CPU, and under load invalidations are the most frequent request. The hash cache's go on a channel the hash workers drain before their next lookup, so the pipeline thread takes no lock a worker could hold (review finding 4); the cache's key holds the USN, so they only free memory, and past 8,192 waiting the newest is dropped. The 8.3 cache's invalidations wait in a shared list (at most 8,192) that the expander applies before its next expansion; a list that overflows clears the expansion cache instead, and keeps nothing more until then.
- So to hand work out the pipeline thread takes only short locks, shared with threads of its own priority or for a queue operation: the hash lane's and the expander's list's.

**One thread for [2], [3] and [5]** (plan 1b-3a, D2). The three stages are one loop on the pipeline thread, with the clock passed in: the driver pushes queued events and worker replies, and calls `tick(now)` at least every 50 ms, which returns the events to emit in order. Measured at 0.57 µs per event in steady state, and 0.91 µs at 52,000 events/s of never-repeated addresses.
- **Plan 1b-4a-p2 (R3)** measured the three with a replay benchmark (`bench_pipeline_per_event`, an ignored `atlas-agent` test that replays the CI recording 300 times, its kernel objects moved each round, with the driver's 10 ms ticks; the best of 10 runs): 0.573 µs per event, then 0.385 with foldhash for the maps keyed by kernel addresses, PIDs and ids (maps whose keys an outsider chooses, paths and network endpoints, keep SipHash), the ordering stage's heap holding keys only while events wait in reused slots, and an all-ASCII name narrowed to UTF-8 in one allocation. A literal-run pre-check before the watchlist's `GlobSet` (§7.2) took a typical path from 220 to 95 ns. With on-miss seeding off, the seeding address history is kept only until the start-up passes are applied (§7.4).
- **Memory** (R6b): after a burst, the ordering stage compacts its slots once fewer than an eighth hold an event, never below 8,192 (about 1.4 MB); without this a burst's slots stayed (131,072 after the host's synthetic load).

**The driver** (plan 1b-3c, D1, D4). The pipeline thread runs one pass every 10 ms, or 40 ms after a pass that found no event (plan 1b-4a-p2, R3: on a quiet machine ETW delivers once a flush period, so most 10 ms passes found nothing; `tick` still comes at least every 50 ms): drain both queues into the pipeline, feed in the services' replies, `tick` with the current QPC, hand the new requests to the services, and pass the emitted events, in order, to the sink (the buffer writer, plan 1b-4). It re-takes the anchor every 60 s (§3.3). The loop is portable and tested with fakes, including the CI recording, which it turns into exactly the events of the synchronous replay. The loop ends when both queues are closed: it applies the replies already in and stops the pipeline (§11.4). It owns the services, so they go after the callbacks' senders and Session A's `FastRead`.
- Stream time advances to each released event before that event is processed. Seeder snapshots, confirm windows and Launch halves that fall due by then are applied first.
- Sweeps over whole tables (UDP idle, cache retention) run once per second of stream time.
- A pending event's request bookkeeping is freed when the event leaves [5], whether or not its reply came; a later reply is ignored. Each request gets at most one reply.

**The sink and the health thread** (plan 1b-4a, D1, D5). The sink moves each emitted event into a queue of at most 65,536 events to the buffer writer thread [6] and never blocks: a full queue drops the event and counts it in `loss.buffer_backlog_drops` (§10.3). [6] encodes and appends each event and calls the writer's `tick` about every 100 ms (at most about 200: a wait for the first record, then a drain as long; the writer flushes every second); `tick` may block on the disk while the channel absorbs events. Thread [7] is, for now, the health thread: every 5 s it takes a snapshot of every counter (the pipeline's through the driver's control channel, between two passes), and every 60 s, or at once when a loss counter rose, it sends [6] a Sensor Health report (§9.3). Plan 1b-4b adds the watchdog's checks to it.

**Backpressure.** The ETW callback must stay fast: a slow consumer makes ETW drop events in the kernel. The callback parses, enqueues and keeps the small early registry map (a hash-map operation per CreateKey, OpenKey or CloseKey). Successful OperationEnds, about half of Kernel-File's volume, are discarded right there: they cost parse time but never reach [2]. The exceptions are a Cleanup's OperationEnd that reports a delete, and a delete request's (§5.1, plan 1b-3c): the callback remembers each Cleanup's and each request's `Irp` until its OperationEnd, one or two hash-map operations per Kernel-File event. Queues never block (kernel queue default 65,536 entries; user-mode queue 8,192); drops are counted per queue.
- **Memory follows contents** (plan 1b-4a-p2, R6b). std's bounded channel allocates and stamps every slot when it is made, so the sink's 65,536 events of 688 bytes (about 45 MB) and the kernel queue (about 11.5 MB) were resident from start-up. The sink and both event queues are std's unbounded channel, which allocates blocks of 31 messages and frees each once read, with the cap kept by a counter: a full queue refuses an event exactly as before, and the drop is counted the same way. User-mode providers get their own queue so a process flooding forged DNS-Client events (§4.4) cannot push kernel events out.

### 3.3 Time base

- **Both sessions use raw QPC timestamps** (`ClientContext = 1`). Ordering ([2]) and all internal comparisons use raw QPC, which is monotonic and unaffected by clock changes.
- **Conversion to `meta.time`** (Unix ns, UTC) is done by the agent: `time = anchor_unix_ns + (qpc − anchor_qpc) × 10⁹ / qpc_frequency`. The anchor pair (QPC, `GetSystemTimePreciseAsFileTime`) is taken at start and re-taken every 60 s; each event uses the newest anchor. A wall-clock change therefore shows up in `meta.time` within 60 s and never reorders events.
- **Synthesized events get a defined time:** File Update = the time of the `Cleanup`; UDP Close = the time of the last datagram in the flow; Network Close (TCP) = the disconnect event; health and Event Log Activity records = QPC at generation, converted the same way.

## 4. ETW Sessions

### 4.1 Session settings

| Setting | Session A `Atlas-Sensor` | Session B `Atlas-Process` |
|---|---|---|
| Mode | Real-time | Real-time + `EVENT_TRACE_SYSTEM_LOGGER_MODE` |
| Clock | `ClientContext = 1` (QPC) | `ClientContext = 1` (QPC) |
| Flush timer | 250 ms (`EVENT_TRACE_USE_MS_FLUSH_TIMER`) | 250 ms |
| Buffers | 64 KB each; min = 2 × CPU count; max = max(256, 4 × CPU count). Confirmed by S9/S10: no loss at about 10 000 events/s average and 52 000/s peaks on a 22-CPU host | 64 KB; min 4, max 16 |
| Enabled | Providers in §4.2, each with `EVENT_ENABLE_PROPERTY_PROCESS_START_KEY` | `EnableFlags = EVENT_TRACE_FLAG_PROCESS` only |

**Session B uses the legacy flag on every Windows build.** System-logger sessions with `EnableFlags` work from Windows 8 onward, so one code path covers Windows 10 22H2 (build 19045) and Windows 11, and that path is the one CI tests. The newer System Process Provider route (`EnableTraceEx2`, builds ≥ 20348) is not used. Process events are low-volume, so the lack of event-ID filtering here costs little. At session start the kernel emits process rundown events (`DCStart`) for every running process, including its command line; the cache uses them (§6.2).

At start, a leftover session with our name (from a crash) is stopped and recreated. Session names are fixed so the watchdog and the blinding test can address them. The watchdog records each session's `LoggerId` at creation (§9.1). The session handle is that LoggerId, which Windows reuses once the session stops, so the agent checks before every control call that the session with our name still has our LoggerId. A handle that fails the check is stale: nothing is done with it, and the session is recreated as a new one (plan 1b-2). **The LoggerId does not identify an instance** (plan 1b-4b-1, B5): Windows gives the lowest free one, so a session recreated under our name got the same LoggerId in 64 of 64 probe rounds, and our session GUID too when the recreator copied it from a query (16 of 16). So a handle is also stale once its consumer's `ProcessTrace` has returned, and no control call is made on it after that; the stop that must come before any impostor is seen that way (§9.1).

### 4.2 Providers and filters (Session A)

Each provider is enabled with the listed keywords and an `EVENT_FILTER_TYPE_EVENT_ID` allow-list. **The event-ID filter is evaluated when each event is written**, so events that are filtered out still cost CPU in the kernel I/O path, though they never reach user mode. S10 measured that cost (§13).

| Provider | Keywords | Event IDs allowed |
|---|---|---|
| Microsoft-Windows-Kernel-Process | `WINEVENT_KEYWORD_PROCESS`, `WINEVENT_KEYWORD_IMAGE` | 1 ProcessStart, 2 ProcessStop, 5 ImageLoad |
| Microsoft-Windows-Kernel-File | `FILEIO` 0x20, `OP_END` 0x40, `CREATE` 0x80, `WRITE` 0x200, `DELETE_PATH` 0x400, `RENAME_SETLINK_PATH` 0x800, `CREATE_NEW_FILE` 0x1000 (mask `0x1EE0`) | 12 Create, 13 Cleanup, 14 Close, 16 Write, 17 SetInformation, 18 SetDelete, 24 OperationEnd, 26 DeletePath, 27 RenamePath, 30 CreateNewFile |
| Microsoft-Windows-Kernel-Registry | `CloseKey` 0x1, `SetValueKey` 0x100, `DeleteValueKey` 0x200, `CreateKey` 0x1000, `OpenKey` 0x2000, `DeleteKey` 0x4000 (mask `0x7301`) | 1 CreateKey, 2 OpenKey, 3 DeleteKey, 5 SetValueKey, 6 DeleteValueKey, 13 CloseKey |
| Microsoft-Windows-Kernel-Network | `IPV4` 0x10, `IPV6` 0x20 (mask `0x30`) | TCP 12/28 connect, 13/29 disconnect, 15/31 accept; UDP 42/43/58/59 (`network.udp`, on by default, §7.3) |
| Microsoft-Windows-DNS-Client | the Operational channel keyword `0x8000000000000000`, the only one that delivers 3008 (S3) | 3008 |

`FILEIO` is needed because Cleanup, Close and SetInformation sit under it. `OP_END` adds one OperationEnd (24) per operation of the enabled keywords, roughly doubling Kernel-File's kernel-side volume. Session A's callback forwards only those with a failure status and discards the rest on arrival (§3.2), so the extra cost stops at parsing. `OpenKey` is the largest single source (S9: about 5 600/s average, 32 000/s peaks), and `CloseKey` adds about 1 100/s (S7). The key map needs both (§7.4). S10 measured the set without `OP_END` and `CloseKey`, so DoD item 4 re-checks the §13 budget with them.

With `file.op_end` off (§11.2, the second §13 fallback), Kernel-File is enabled without 24 and `OP_END` (mask `0x1EA0`), and the callback pairs no Cleanup with an outcome, so none is counted unpaired (plan 1b-4a). A Delete then comes from its request (§5.5).

### 4.3 Parsers

- One parser per (provider, event ID, version) that we consume. Pointer-sized fields take the pointer size from **each event's** header flags (32-bit processes log 32-bit pointers from user-mode providers). Kernel providers and Session B log with the kernel's pointer size even for WOW64 processes (S8). The field layouts found by the spikes are in §15.3.
- **Versions parsed** (plan 1b-2): Kernel-Process ProcessStart 3 and 4, ProcessStop 2, ImageLoad 0; Kernel-File 1 (OperationEnd 0); Kernel-Registry 0; Kernel-Network 0; DNS-Client 3008 v0; the classic process class v4 (opcodes 1–4). An older version is counted as `unknown_version` and dropped (ProcessStart before v3 has no sequence number, so no uid). Windows 10's versions are unverified. A test checks every layout against the installed manifests, and the classic one against its MOF class, without elevation.
- **Unknown higher versions** of a known event: the first time a (provider, ID, version) is seen, the agent asks TDH once for that version's layout **as installed on this machine** (the manifest, or the MOF class for Session B), never the layout carried by the event: a forged user-mode event (§4.4) could otherwise decide the verdict. It checks that our newest known layout is a prefix of it (same field names and types, in order; ETW manifests append fields). The verdict is cached. An equal layout → parse exactly as ours; a strict prefix → parse with our layout, except that a name ending our layout stops at its first NUL (fields may follow it); otherwise → count `unknown_version` and drop. TDH is never used per event.
- Strings: kept as raw UTF-16 slices until an event is emitted (most `Create` events are only matched and mapped, never emitted). At emit, converted lossily (U+FFFD for unpaired surrogates, 0a §6.1) and truncated to the schema limits with the matching `*_truncated` flag.
- Parsers never trust lengths in the payload: every read is bounds-checked, and a malformed event yields an error that is counted, never a panic.
- **TDH as oracle:** the fixtures carry TDH's decoding from the machine that recorded them, and replay compares it field by field with our parsers (§12.2). The same comparison runs locally against live events on the host, so the host's build is checked without committing host recordings.

### 4.4 Trust in user-mode providers

DNS-Client logs from user mode. Any process can register its provider GUID and write forged events, and a process can patch its own `EtwEventWrite` to suppress real ones. Consequences:
- DNS events go to their own queue with a per-PID token-bucket limit (default 100 events/s per PID; excess dropped and counted per PID). A forger cannot starve kernel events.
- A forged event's header PID is the forger's own, and attribution is by header PID and start key (S3), so a forger can only claim lookups for itself.

## 5. Provider → Schema Mapping

### 5.1 Mapping table

| Schema event | Source (event ID) | Mapping rules |
|---|---|---|
| Process Launch | Kernel-Process 1 (v3+) ⨝ Session B classic Process Start | §5.2. |
| Process Terminate | Kernel-Process 2 | `process` from the cache entry live at the event time; on a miss, built from the event's own `ProcessID`, sequence number and `ImageName`. `exit_code` from `ExitCode`. |
| Module Load | Kernel-Process 5 | `actor` = payload `ProcessID` (§5.3); `module.file` from `ImageName`; `base_address` = `ImageBase`; hashes/signature per §6.3. |
| File Create | Kernel-File 30 `CreateNewFile` | New files only; 30 fires only when the create succeeded (S6). Overwriting an existing file has no 30: it is a truncation and maps to File Update (§7.1). |
| File Update | Kernel-File 16 `Write`; 17 `SetInformation` with `InfoClass` 19 (end of file) | Coalesced per handle (§7.1). A truncation on a mapped handle (the overwrite case) counts as a write. |
| File Delete | Kernel-File 13 `Cleanup` and its 24 `OperationEnd`; requests from 26 `DeletePath`, 18 `SetDelete` and 12 `Create` with `FILE_DELETE_ON_CLOSE` | Emitted at the Cleanup that removed the name, as the file system reports it (plan 1b-3c, D3): the Cleanup's OperationEnd carries `FILE_CLEANUP_*` (`ntifs.h`) in `ExtraInformation`: `0x4` file deleted, `0x8` a hard link, `0x10` a stream, `0x20` set with them for a POSIX-style delete, `0x2` nothing removed, `0` unknown; any other value is not an outcome. `file.path` is the 26's `FilePath` (current after a rename, and known for a handle the agent never saw opened; a link's or a stream's own path for those), else the handle's name. The actor is whoever asked: the process of the 26 or 18 that set the disposition, or the opener of a delete-on-close handle; with no request seen, the process whose Cleanup removed the name. A reported delete is no longer outstanding. A request does not emit: an undelete (the disposition set, then cleared; 18 carries 1 for a set and 0 for a clear, on any handle for the file) reports `0x2` and gives no Delete, and a failed delete never reports one, so no confirm window is needed. A request whose own operation fails (a read-only file) is taken back when its OperationEnd comes, so a `FileKey` reused by another file does not inherit it; the callback passes on the request's successful OperationEnd too, because each thread reuses one `Irp` for every operation and a later one may fail. A clear on a delete-on-close handle is taken as clearing that handle's flag (`FileDispositionInformationEx`), and leaves a disposition another handle set. A POSIX delete while another handle is open is reported twice (the name at the deleter's Cleanup with `0x20`, the file at the last handle's): it is one Delete, the second report matched by `FileKey` and a handle opened before the first. **Pairing a Cleanup with its outcome:** the next OperationEnd of the Cleanup's `Irp`, within 1 s; an outcome delivered before its Cleanup (logged on another CPU) is paired when the Cleanup comes; any other operation on the `Irp` ends the wait, and a Cleanup left unpaired is counted as `quality.file_cleanup_unpaired`. Where the outcome is unknown (an SMB share), a Cleanup of a file with a request outstanding is the Delete, counted as `quality.file_delete_outcome_unknown`. With `file.op_end` off there is no outcome, and the request is the Delete, as before 1b-3c. |
| File Rename | Kernel-File 27 `RenamePath` | `file` (the original) from the `FileObject` map; `file_result` from `FilePath`, which is the new name (S6). Emitted unless a failed OperationEnd arrives within the confirm window (§5.5); a confirmed rename also updates the map entry (§7.1). |
| File SetAttributes | Kernel-File 17 `SetInformation` | Only `InfoClass` 4 = `FileBasicInformation` (timestamps and attributes; timestomping). |
| File Open (new, §10.1) | Kernel-File 12 `Create` | Only paths matching the watchlist (§7.2). |
| Registry Key Create | Kernel-Registry 1 | Only `Status` = 0 and `Disposition` = 1 (created new); a nested create logs one event per new level (S7). Path from the key map (§7.4). |
| Registry Key Delete | Kernel-Registry 3 | Only `Status` = 0. Path from the key map (§7.4). |
| Registry Key Rename | — | **v1 gap**: no event carries the new name (S7, §16). |
| Registry Value Set | Kernel-Registry 5 | Only `Status` = 0. `type` from `Type`; `data` read right after the event (§7.5), truncated to 4 KiB with `data_truncated`; `CapturedData` is never filled (S4). |
| Registry Value Delete | Kernel-Registry 6 | Only `Status` = 0. `key_path` from the key map (§7.4), `name` from `ValueName`. |
| Network Open / Close | Kernel-Network | §7.3. |
| DNS Response | DNS-Client 3008 | §5.4. |
| Event Log Activity, Sensor Health (new, §10.2–10.3) | watchdog, pipeline counters | §9. |

### 5.2 Process Launch and process identity

**One uid formula everywhere.** `process.uid` must come out the same whether a process appears as a Launch, an actor, a parent or a Terminate; otherwise events cannot be tied together. Spike S1 settled the start key (row 2 below, confirmed on builds 26200 and 26300): **start key = `(BootId << 48) | ProcessSequenceNumber`**, with BootId the kernel's value (§6.1). The table keeps the alternatives for the record:

| S1 outcome | Start key for a new process (Launch) | Start key for an actor (other events) |
|---|---|---|
| `ProcessSequenceNumber` = start key | `ProcessSequenceNumber` | extended data |
| start key = f(`BootId`, sequence number) (e.g. `(BootId << 48) \| seq`, as public research suggests) and S1 confirms f | f(`BootId`, `ProcessSequenceNumber`) | extended data |
| neither | **all paths switch to the 0a fallback formula** (`hash(pid, create time)`, domain tag `atlas.process.v1-fallback`), with create time from ProcessStart / the cache | the extended-data start key is then only a cache key |

Querying `ProcessTelemetryIdInformation` for the new PID at Launch is **not** a uid source: the process may already be gone (the same race E10 rejected). S1 compares `ProcessStartKey` and `ProcessSequenceNumber` from `PROCESS_TELEMETRY_ID_INFORMATION` for live processes, which tests the relationship directly.

**Fields:**
- **`parent_process`** from `ParentProcessID` + `ParentProcessSequenceNumber` (the *claimed* parent), resolved through the cache entry live at the event time; if the parent is unknown, a `ProcessRef` with the computed uid, the PID and empty path/name (E11).
- **`actor`** from the event header (the creator). It differs from the parent under PPID spoofing (0a §5.2).
- **`integrity`** from `MandatoryLabel`: S-1-16-0 Untrusted; -4096 Low; -8192 and -8448 Medium; -12288 High; -16384 System; -20480 and -28672 Protected; anything else → absent.
- **`cmd_line`, `user`** from Session B's classic Process Start v4 (`CommandLine`; `UserSID` → `user.uid`, with `user.name` from `LookupAccountSid`, cached; plan 1b-3b: on a helper thread, waited for at most 100 ms and not at all while an earlier lookup is overdue, with failures retried after 10 minutes). The SID follows a 16-byte `TOKEN_USER` header (kernel pointer, attributes, padding); offsets in §15.3 (S8). It is parsed from the raw bytes; TDH would render it as an account name.
- **Join:** the pipeline creates the cache entry from whichever half arrives first and marks the Launch pending. The halves match by PID with timestamps within 200 ms (a PID cannot be reused while its process is alive). S8 paired 201 of 201 launches, 1–56 µs apart. If the partner has not arrived by the completion deadline, the Launch is emitted with what exists and `launch_join_miss` increments. For a missing Session B half, the agent first tries `PROCESS_TELEMETRY_ID_INFORMATION` (its `CommandLineOffset`) while the process may still be running.
- Hashes and signature for `process.file` per §6.3.
- **One half only** (plan 1b-3a):
  - A Launch seen only through its classic half takes its start key from the live process. Without one it has no uid: dropped, counting `launch_join_miss` and `actor_dropped`.
  - A classic half that arrives after the join window, for a process whose Kernel-Process half came, adds the command line and user to the cache entry. That Launch stands; no second one is made.

### 5.3 Actor attribution

| Event kind | Actor source | Why |
|---|---|---|
| Process, image load, file create/delete/rename/setinfo/open, registry, DNS | Event header PID + start-key extended data | Logged synchronously in the caller's context (DNS confirmed by S3). |
| Network | Payload `PID` → cache | Logged in arbitrary or system context; the header is not the owner (S5: an accept was logged under the peer's header PID). |
| Module Load | Payload `ProcessID` → cache | The image is mapped into that process; the header is usually the same, but the payload is authoritative. |
| File Update; File Delete for a delete-on-close handle | The handle's opener from the `FileObject` map (event 12, or the owning process for a seeded handle, §7.4) | The cache manager issues many writes later from System, and the closing context can be the agent's own duplicate during seeding. The Cleanup header is never used. |

**Lookup rule:** "the cache entry for this PID that was live **at the event's timestamp**", which includes entries in their 30 s post-exit retention. Because [3] runs in time order, this is a straightforward interval check.

**Unresolvable actors (E11).**
1. Built-in identities: PID 0 (Idle), PID 4 (System), and the minimal processes (Secure System, Registry, Memory Compression) get synthetic `ProcessRef`s with their well-known names and a fixed empty path, seeded at start. Idle has no telemetry: its start key is `(BootId << 48) | 0` (plan 1b-3a). The others come from the rundown.
2. A miss with a known start key (any synchronous event): live lookup via `ProcessTelemetryIdInformation` (accepted only if its start key matches). The process found is cached as started at that event's time, so a later lookup by payload PID finds it, not an earlier process with the same PID (plan 1b-3a). If that fails, emit with the computed uid, the PID, and empty `file.path`/`file.name`; count `actor_unresolved` per class. Empty strings are valid under 0a.
3. A miss with no start key (network events for a PID with no live-at-time entry): uid cannot be computed → drop and count `actor_dropped` per class.

### 5.4 DNS Response

- `query.hostname` = `QueryName`; `query.type` = `QueryType`.
- `platform_status` = `QueryStatus` (always kept). `rcode` mapped for known codes: 0 and 9501 (no records) → NOERROR (0); 9001 → FORMERR (1); 9002 → SERVFAIL (2); 9003 → NXDOMAIN (3); 9004 → NOTIMP (4); 9005 → REFUSED (5); otherwise absent.
- `answers[]` parsed from `QueryResults`: `;`-separated entries, addresses in text form (IPv4 and IPv6), CNAMEs as `type: 5 <name>` before the addresses, empty on failure (S3). An entry in neither form is kept with type 0 and its raw text (plan 1b-3a). The parser is fuzzed; at most 64 entries per 0a.
- **Actor:** the event header PID and start key, which are the requesting process's, including for cache hits, failures and 32-bit callers (S3). The sibling events (3009–3020, logged by the DNS Client service) are not used.

### 5.5 Failures and normalization

- **Failed operations are dropped.**
  - Registry: keep only `Status` = 0. This also drops the `STATUS_REPARSE` (`0x104`) first attempt that precedes a `CurrentControlSet` open (S7).
  - Kernel-File: 30 fires only on success. Create (12), DeletePath (26) and RenamePath (27) fire before the outcome (S6). A Delete comes from the Cleanup that removed the name (§5.1), so a failed delete has nothing to cancel; only 12 and 27 need the window (plan 1b-3c). Session A's callback forwards only failed OperationEnds: 24s whose `Status` has **error** severity (its top two bits set). Success, informational and warning codes such as `STATUS_REPARSE` (0x104), `STATUS_OPLOCK_BREAK_IN_PROGRESS` (0x108) and `STATUS_BUFFER_OVERFLOW` (0x80000005) are not failures. This is narrower than `!NT_SUCCESS`, which also counts warnings (plan 1b-2). A failure is the exception, so success is the default.
  - [3] holds each 12 and 27 for a **failure-confirm window** of stream time: default 250 ms after its timestamp, configurable. By then its OperationEnd, logged within microseconds of the operation, has almost surely passed the ordering stage too.
  - A failed 24 within the window cancels the event: dropped, `file_op_failed` counted, and for a 12 its map entry removed. It is matched to the most recent pending event with the same `Irp` and an earlier timestamp. Irps are recycled, so the window keeps the match local.
  - No failure by the end of the window means the event stands; it is emitted, or for a 12 its entry stays. A short ring of recent failed 24s (also covering the window) catches a failure that arrives before its event.
  - The window bounds the table; pending entries expire by stream time.
  - A slow operation that completes after the window is treated as successful. A failure it later reports is counted as `file_op_late_failure`, not reversed (§16). Such a failure is recognised for 40 confirm windows (10 s) after its operation stood (plan 1b-3a).
  - With `file.op_end` off (§11.2, §13), Create, DeletePath and RenamePath are emitted at once, without the window; a DeletePath is then the Delete (§5.1).
- **File paths:** NT device paths (`\Device\HarddiskVolume3\…`) → drive paths (`C:\…`) via a device map from `QueryDosDeviceW`, built at start and refreshed every 60 s and on a lookup miss (at most once per 5 s). Prefixes match only on a path-component boundary (`HarddiskVolume1` never matches `HarddiskVolume10\…`). Unmappable paths (shadow copies, network redirectors, unmounted volumes) stay as NT paths. Only `\Device\…` targets are kept: a `subst` drive's target is itself a drive path (plan 1b-3b).
- **Registry paths:** come from the key map (§7.4); `KeyName` and `BaseName` are always empty (S7). Then: `\REGISTRY\MACHINE\…` → `HKLM\…`; `\REGISTRY\USER\<SID>\…` → `HKU\<SID>\…`; and `HKLM\SYSTEM\ControlSet00N\…` → `HKLM\SYSTEM\CurrentControlSet\…` when N is the current control set (from `HKLM\SYSTEM\Select\Current`, read at start). These are the forms Sigma uses. WOW64 views stay as `…\WOW6432Node\…` (the kernel logs the real path).
- **Self-filtering** happens at emission, after [3] has updated its maps, joins and canary matching. Otherwise the agent's own CreateKey/OpenKey would be missing from the key map, and the registry canary could not be named.
  - Events whose resolved actor is the agent (by start key) are dropped, including the agent's own buffer and log writes.
  - So are events from the launch canary's child (its start key is taken from its Launch).
  - The test uses the resolved actor, never a Cleanup's header (§7.1).
  - Canary events are consumed by the watchdog, never emitted (§9.2). Activity done on the agent's behalf by other processes (e.g. CryptSvc catalog lookups during signature checks) cannot be self-filtered and is documented (§16).

## 6. Identity and Enrichment

### 6.1 Device and boot identity

- `device.uid`: random UUID generated on first run, persisted in `C:\ProgramData\Atlas\device.json`, written once.
- `device.boot_id`: per 0a §4.4, `BLAKE3("atlas.boot.v1" ‖ BootId ‖ boot_time)[0..16]`.
  - **`BootId`** = `KUSER_SHARED_DATA.BootId` (user-mode address `0x7FFE0000 + 0x2c4`; the offset is from public symbols on builds 26200 and 26300). At start the agent checks it against its own `PROCESS_TELEMETRY_ID_INFORMATION.BootId`, the same kernel value. On a mismatch it uses the telemetry value and logs the disagreement. The registry's `PrefetchParameters\BootId` is never used: it lagged the kernel value by one in the VM (S2).
  - **`boot_time`** = the creation time of the System process (PID 4) (FILETIME, u64 LE). It stayed identical across clock and time-zone changes, sleep and restarts, and changed on reboot (S2). It is read from `SystemProcessInformation`, the same kernel field `GetProcessTimes` returns, because an unelevated caller cannot open PID 4 (plan 1b-3b, F5).
- **`device.json`** (plan 1b-3b): `{"device_uid": "<32 lowercase hex>"}`, written once through a temporary file with a random name and a hard link, so no reader sees a partial file and a second writer loses cleanly. A damaged file is an error, never replaced: a new uid would split the device's history.

### 6.2 Process cache

- **Seeded** at start from Session B's process rundown (`DCStart`, opcode 3: PID, parent, command line, user SID; S8 saw 318 for 317 running processes) plus `ProcessTelemetryIdInformation` per PID (start key, create time, image path). Seeded processes are cached, not emitted as Launch events.
- **Maintained** from Launch and Terminate events.
- **Keyed by start key**, never by PID; a PID index holds each PID's entries with their live intervals.
- **Retention:** entries stay 30 s after Terminate (late events still resolve), then are removed.
- **Bounded:** a hard entry cap with an eviction counter, so lost Terminate events cannot grow memory without limit. Past the cap an eighth goes at once: ended processes first, then the least recently looked up, so long-running services stay (plan 1b-3a).

### 6.3 Hashes and signatures

- Applies to `process.file` on Launch and `module.file` on Module Load.
- **Cache key:** volume serial + 128-bit file ID (`FILE_ID_INFO`) + **the file's USN** (`FSCTL_READ_FILE_USN_DATA`). The USN changes on every modification and, unlike last-write time, cannot be set back by a user. On volumes without a USN journal, results are not cached. Entries for a path are also invalidated when the pipeline sees an Update, Rename or Delete on it; a hash worker applies them before its next lookup (§3.2, plan 1b-4a-p2). A SetAttributes does not invalidate (plan 1b-4a-p1, D6): attributes and timestamps change neither a file's content nor its name, and the System process sets the basic information of the DLLs that starting processes load, so invalidating there re-hashed them on every launch.
- **Work** runs on 2 worker threads, never on an ETW or pipeline thread. They run at normal priority (plan 1b-4a-p4, C1): below normal, a busy machine starved them past the deadline, and a load an attacker can make would strip Launches of their hashes (§15.3, P1, P2). No thread of the agent runs above normal, so they share the CPU with the ETW consumers, the pipeline and other programs as equals. Launch images are taken before module loads (plan 1b-4a-p2, R4): while the cache is cold a Launch would otherwise wait behind dozens of module loads and could miss its deadline (plan 1b-4a-p1, F9). Files are opened with full sharing (`FILE_SHARE_READ | WRITE | DELETE`) and read sequentially.
- **SHA-256** for files up to the size cap (default 100 MB); larger files skip hashing.
- **Signature:** `WinVerifyTrust` with `WTD_UI_NONE`, `WTD_REVOKE_NONE`, `WTD_CACHE_ONLY_URL_RETRIEVAL` (no network calls from the sensor), and catalog lookup (`CryptCATAdmin*`) for catalog-signed OS files. `signer` = the leaf certificate's subject CN. Mapping: valid chain → `Valid`; no signature (`TRUST_E_NOSIGNATURE`) → `Unsigned`; a signature that fails verification (bad digest, untrusted root, explicit distrust, revoked per local cache) → `Invalid`; any operational error (file locked, CryptSvc unavailable, timeout) → signature **absent**, counted.
- **Deadline:** the completion stage's (§3.2), 1 s. A late result is cached for the next event on the same file. S10 measured 38 first launches with no miss (p99 540 ms), so the deadline stays. Plan 1b-4a-p2 (R4) kept it at 1 s for start-up too: the completion stage emits in order, so a longer deadline would hold every later event (about 80,000 in 5 s at 16,000 events/s, near the 100,000 pending cap) exactly when the workers fall behind.
- **Plan 1b-3b:**
  - The file is opened by `\\?\GLOBALROOT` + its NT path, for reading, with full sharing and backup semantics. One handle gives the key, the hash and the signature.
  - While some handle can write the file, the cache is neither read nor written: writes through a handle that stays open do not change the USN. An open for reading that refuses write sharing tells, without blocking anyone. A result is also cached only if the USN is the same after the reads.
  - A USN of zero counts as no USN. Results with an operational error are not cached. The cache (65,536 entries) starts over when full, counting `hash_cache_evictions`.
  - The signature is checked even above the hash size cap, and that check reads the whole file.
  - Catalogs are searched by SHA-256, then SHA-1. `signer` is the leaf certificate's subject CN for `Valid` and `Invalid` alike.
  - `Invalid` covers failures of the signature or its chain: the certificate facility (`0x800B….`), trust errors `0x80096002`–`0x800960FF`, revocation, admin policy, and malformed ASN.1 (`0x80093xxx`). Anything else is an operational error.
- **Known gaps:** a binary deleted right after launch may be unreadable. Hashing re-opens the file by path, so a binary renamed away and replaced in between is hashed as the replacement (§16).

## 7. Coalescing, Watchlist, Flows, Handle Maps

### 7.1 File handle map and Update coalescing

**The map.** `FileObject → entry`. An entry holds:
- the logged NT path;
- the opener's `ProcessRef`;
- `written` and `delete_on_close` flags;
- its source: an ETW Create, a seeder answer, or provisional.

**Entries from Create.** Every Create (12) adds an entry, and `delete_on_close` comes from `CreateOptions` bit `0x1000`. A failed Create is removed when its failure OperationEnd arrives within the confirm window (§5.5). A Create on a `FileObject` already in the map replaces the entry (address reuse after a lost Close) and counts `file_object_replaced`; so does a Create on a `FileObject` in the cleaned record (below), whose Close never came (plan 1b-4a-p3).

**Writes.** The first Write (16), or a SetInformation 17 with `InfoClass` 19 (a truncation, the overwrite case), marks the entry written. Further writes are absorbed.

**Unknown `FileObject`.** A Write, truncation, RenamePath (27) or SetInformation 17/4 on a `FileObject` with no entry creates a **provisional** entry: `written` is set for a write or truncation, the path and actor are unknown. It also asks the seeder (§7.4). The seeder's answer fills in the path and actor (the owning process). Cleanup is not a trigger: by then the last handle is closed and cannot be seeded.

**Cleanup (13), the last handle closed.**
- A written entry emits **one** File Update.
- A Cleanup whose OperationEnd reports a removed name emits a File Delete (§5.1). A `delete_on_close` entry records its opener as the file's requester at its Cleanup, so the Delete keeps that actor when another handle's Cleanup is the one that deletes (plan 1b-3c).
- The actor of an Update is the entry's opener, never the Cleanup's header. The cache manager, or the agent's own duplicate during seeding (§7.4), can be the closing context.
- A File Update or Delete from a provisional entry waits in [5] with a "drop at deadline" seeder reason (§3.2): if the entry is still unresolved at the deadline, the event is dropped and `unknown_file_object` counts it. This is a deliberate carve-out from E11: a file event without a path, and usually without a trustworthy actor, has no detection value.

**After the Cleanup** (plan 1b-4a-p3, H1).
- The entry leaves once the Cleanup's **outcome window** has passed: 1 s, the window in which the callback pairs a Cleanup with its outcome (§5.1) and the pipeline keeps the Cleanup's record (`cleanup::OUTCOME_WINDOW`, H3). With `file.op_end` off it leaves at the Cleanup itself. Past its Cleanup an entry serves only that outcome (the delete's path and requester, the POSIX-style check) and late writes. Windows may send the Close (14) long after the Cleanup, or not for hours, for a file it keeps cached or mapped: a `du` walk once left 204,526 entries past their Cleanup, and the working set at 281 MB (§15.3, plan 1b-4a-p3 F3).
- An entry that an event waits on for the seeder stays until the event is answered or leaves the completion stage, and leaves at the next pass after that. An entry made for a Cleanup's outcome on a handle the agent never saw opened (to wait for the seeder) is past its Cleanup too, and leaves the same way.
- A FileObject whose entry left is kept in a **cleaned record**, FileObject values only, for 60 s (at most 65,536, oldest out first). A Create or a Close on it takes it out: the address belongs to another file object then.
- Close (14) removes the entry if it is still there.
- Writes that arrive after Cleanup (lazy-writer flushes, memory-mapped paging writes) are absorbed into the Update already emitted and counted as `writes_after_cleanup`, whether the entry is still there or its FileObject is in the cleaned record. Past the record's 60 s such a write is an unknown handle's (on the host, 99.6% of late writes came within 60 s). Any other event on a FileObject whose entry left (a SetAttributes, a rename) is an unknown handle's; on the host none came (F4).
- A confirmed rename (§5.5) changes the entry's path to the new name, so a later Update carries the name the file has now.

**Unknown handles, refined** (plan 1b-3a):
- A SetAttributes on a handle that is never named is dropped and counted (`unknown_file_object`), like Update and Delete.
- A RenamePath on a handle whose name is unknown is emitted at once, with an empty source. It does not wait for the seeder, because a snapshot read after the rename could only give the new name. The handle takes the new name once the rename stands.
- With on-miss seeding off (§11.2), such events wait only for the start-up pass, while it is outstanding. After the pass a write or truncation on an unknown handle makes no provisional entry: nothing can name it, so its Update would be dropped, and on the host such entries got no Cleanup or Close (plan 1b-4a-p3, H2). `unknown_file_object` then does not count that Update. A write on a FileObject in the cleaned record is absorbed first, as above.

**Bounds.** The map is bounded (cap + counter; past the cap, the least recently used eighth goes at once, plan 1b-3a). Since plan 1b-4a-p3 it holds open handles, cleaned ones for one outcome window, provisional entries (during the start-up pass, and always with on-miss seeding on) and failed Creates whose failure came after the confirm window, so on the host the cap is a safety net. The cleaned record is bounded on its own (about 4 MB at its cap). Seeded entries do not know `delete_on_close`, but the Cleanup outcome still reports the delete of a handle opened with that flag before the agent started (plan 1b-3c); its actor is then the process whose Cleanup removed the name, the handle's owner.

### 7.2 Watchlist

- Patterns are **volume-relative** globs (`\Windows\System32\config\SAM`, `\Users\*\AppData\Local\Google\Chrome\User Data\*\Login Data`), case-insensitive, compiled once into a single `GlobSet`. They are matched against the path with its volume prefix removed, so they also match shadow copies (`\Device\HarddiskVolumeShadowCopyN\…`), the classic route for stealing SAM and NTDS.
- Alternate data streams are stripped before matching (`file.txt:stream`, `file::$DATA` match `file.txt` / `file`).
- **8.3 names.** A Create opened through a short name logs the short form (S6), for example `…\ATLASS~1\…\LONG-F~1.TXT`.
  - A path with any component matching the 8.3 pattern (`^[^.~]{1,6}~[0-9]+(\.[^.]{0,3})?$`, case-insensitive) is expanded by a worker [4]. The Open is pending meanwhile (deadline §3.2).
  - Each short component is looked up in its parent directory, opened by NT path, with `NtQueryDirectoryFile` (`FileBothDirectoryInformation`) and the short name as the filter, about 54 µs each; the answer counts only if its short or long name equals the component exactly. `GetLongPathNameW` cannot do this: it rejects `\\?\GLOBALROOT\Device\…` paths (plan 1b-3b, F1). This works for shadow copies too. Only `\Device\HarddiskVolume…` paths are expanded, on a lane of their own (the expander lane).
  - Results are cached by (parent directory, short name). Short names are reused after a delete or rename, so the pipeline's `InvalidateHash` for a path drops the entries for that path and everything under it (sent on an Update, Rename or Delete; not on a SetAttributes, which frees no name, plan 1b-4a-p1). Short components in that path are resolved from the cache, and one it cannot resolve clears the whole cache. Invalidations wait in a list the expander applies before its next expansion; one that overflows the list clears the cache too (plan 1b-4a-p2, R3a). Entries expire after 60 s (plan 1b-3b, D4).
  - The logged path is matched at once. An Open that matches neither form is dropped only after the expansion.
  - The emitted `file.path` is the expanded form when expansion succeeded, otherwise the logged one.
  - **Every emitted file path is expanded the same way** (plan 1b-3a, D4), not only a watchlist Open's: Create, Update, Delete, SetAttributes, both paths of a Rename, and the images of Launch and Module Load. An event with a short component waits for its expansion (deadline §3.2). The handle map keeps the expanded path, and a Launch's expanded image also updates the cached process; actor references built before the reply keep the short form. On the CI runner 13% of file events had a short component (`C:\Users\RUNNER~1\…`, from `TEMP`).
- Built-in default list (replaceable or extendable in config): Chromium `Login Data`, `Cookies`, `Local State` and Firefox `logins.json`, `key4.db` under `\Users\*\…`; `SAM`, `SECURITY`, `SYSTEM` hives and `*.sav`/`*.bak` copies under `\Windows\System32\config\`; `\Windows\NTDS\ntds.dit`; `\Users\*\.ssh\*`; `\Users\*\.aws\credentials`, `\Users\*\.azure\*`, `\Users\*\AppData\Roaming\gcloud\*`; `*.kdbx`.
- A successful Create on a matching path emits File System Activity **Open** (§10.1). It waits for the failure-confirm window, because a failed open logs a Create too (§5.5). An open is not proof of a read; rules should treat it as access intent.
- Repeated opens of the same path by the same process are coalesced to one per 60 s, keyed on (actor uid, logged path lowercased). A failed Create removes its record, so a retry after a sharing violation is still emitted (plan 1b-3a).

### 7.3 Network

- **TCP:** connect (12/28) → Open outbound; accept (15/31) → Open inbound; disconnect (13/29) → Close. A Close for a connection opened before the agent watched has no known direction: the end with the lower port is taken to be the server (plan 1b-3a). The direction table is a safety cap that clears at once when full; a cleared entry only makes its Close use that rule. `bytes_in`/`bytes_out` stay absent: the Disconnect `size` field is not a byte total (S5). Per-packet events are never enabled.
- **UDP flows:** datagram events (42/43/58/59) feed a flow table keyed by (actor uid, local endpoint, remote endpoint). The first datagram emits Open (direction from send vs. receive); a Close is emitted after 60 s idle (configurable), timestamped at the last datagram. The table is bounded (cap + eviction counter; evicted flows emit Close).
- **Performance gate (E8):** passed. Under real QUIC streaming (about 2 900 UDP events/s, peaks near 11 000/s) the full provider set cost 0.495% of one core with nothing lost (S9). `network.udp = true` is the default.
- Ports and addresses are decoded in network byte order (confirmed by fixtures).
- **Which end is which** (plan 1b-2, F5): `saddr`/`sport` is the local end for TCP connect, TCP accept and UDP send. For **UDP receive** it is the remote sender, and `daddr`/`dport` is the local end. The flow table keys on this.

### 7.4 Registry key map and handle-table seeding (E13)

**Key map.** Kernel-Registry names keys relative to handles, and its handle identity (`KeyObject`) is per handle, not per key (S7). The pipeline keeps `KeyObject → entry`:
- A successful CreateKey (1) or OpenKey (2) with a `RelativeName` starting with `\REGISTRY\` stores the absolute name.
- Otherwise it stores `(BaseObject, RelativeName)` and resolves it through the base's entry. If the base is resolved, the full name is computed at once. If not, the entry joins the base's list of pending children and is resolved, recursively, when the base is.
- CloseKey (13) removes the entry. A closed base that still has unresolved children stays as a tombstone until they resolve or expire. This keeps the map to live handles; the cap and LRU eviction are only a safety net.
  - **CloseKey events whose actor is the agent are ignored**, in this map and in the early map (§7.5). The seeder closes its own duplicates, and value reads close their keys. If those closes removed entries, seeding would wipe out its own results. If an agent duplicate really was the last handle, the stale entry is harmless: the next CreateKey/OpenKey on that address overwrites it.
  - CloseKey is event 13, version 0 (`KeyObject`, `Status`, `KeyName`). It fires when the **last** handle to a key object closes: closing a duplicated handle logs nothing (plan 1b-2, F1). The rules above are correct either way.
- Events 3, 5 and 6 carry only `KeyObject` and take their path from the map.

**Seeding.** Neither Kernel-File nor Kernel-Registry has a rundown (S6, S7). Handles opened before the sessions started (by services and Explorer at boot, by every process after an agent or session restart) are therefore never named by ETW. The seeder [8] names them from the system handle table.

- **Privilege.** Object addresses appear in the table only with `SeDebugPrivilege` enabled. The agent enables it at start (LocalSystem holds it; `atlas-agent run` from an elevated admin shell does too). If it cannot, seeding is off and Sensor Health says so.
- **Enumerate.** `NtQuerySystemInformation(SystemExtendedHandleInformation)` lists every handle with its owning PID, type index and kernel object address. That address equals Kernel-Registry's `KeyObject`/`BaseObject` and Kernel-File's `FileObject` (verified, S6/S7). The Key and File type indices are learned from one handle of each type that the agent opens itself.
- **Name.** Each handle is duplicated into the agent with **no access rights** (plan 1b-3b, D2). Nothing is read or written through it.
  - Key handles: `NtQueryObject(ObjectNameInformation)`. `NtQueryKey(KeyNameInformation)` is denied on a no-access duplicate, and a duplicate cannot gain a right its source lacks, so the earlier `KEY_QUERY_VALUE` fallback was unworkable. On 1,787 key handles the two queries gave identical names.
  - File handles: only disk files, and never network redirectors (`FileFsDeviceInformation`). Then `GetFinalPathNameByHandleW(VOLUME_NAME_NT)` on a helper thread with a 200 ms timeout.
  - A query that times out is cancelled (`CancelSynchronousIo`), and its (PID, handle) goes into the negative cache. Since plan 1b-4b-1 (V1) the seeder also remembers it, with its address, and later passes report it unnamable without asking again, until a Create or Close for the address or the owner's exit: otherwise each full pass wedges one more helper on the same handle (on the host the second pass paused file seeding, and every later pass named nothing). As built (plan 1b-4b-1a), the record is tied to the helper the query left stuck, which holds a duplicate of the handle: later passes skip the address while that holder still holds that handle there, and the record goes when the helper returns (the blocking operation is over, the duplicate closed, and the address may be reused), so the handle is asked again. While the helper is stuck the file object cannot be freed, so no Create can reuse the address; a Close or the owner's exit removes the holder's handle, which then is not skipped. A query that the cancel freed leaves no record: no helper is wedged. The records are bounded by the stuck helpers' limit. At most 2 helpers may be stuck at a time. Past that, file seeding pauses and Sensor Health reports it.
  - A duplicate can briefly be a file's last handle. The final Cleanup or Close, and any delete-on-close, then happens in the agent's context. That is why actors come from the map entry, not the event header (§7.1).
- **Actor.** A seeded file entry's actor is the owning process, resolved through the cache at the snapshot time. A `FileObject` owned by several processes (inherited or duplicated handles) takes the owner with the lowest PID: an arbitrary but fixed rule.
- **Snapshot time.** Every snapshot carries the QPC time it was taken (T_snap). [3] applies a snapshot only once stream time reaches T_snap, and then by these rules:
  - A seeded name for address A answers a pending event at time t only if [3] saw no Create/OpenKey/CloseKey (for files: no Create or Close) for A between t and T_snap. Otherwise the event stays unresolved, because the address may have changed owner in between.
  - A seeded entry never overwrites an entry created by an ETW event newer than T_snap.
- **When.**
  - At start, after the sessions are live: keys first (about 140 ms on the host; 205–363 ms with plan 1b-3b's verification), then files (about 1.2 s; 0.5–1.0 s in plan 1b-3b).
  - Then on a miss: an unknown `KeyObject`/`BaseObject`, or a Write, truncation, rename or attribute change on an unknown `FileObject` (§7.1).
  - **On-miss seeding is off by default** (plan 1b-4a-p2, R2; §13's first fallback). After start-up it spent its whole budget, 1% of one core, every minute, quiet ones included (two table reads per snapshot, about 70 ms each, mostly inside the kernel's handle-table walk), and named about 20 handles in 9 minutes against about 1,500 dropped file events and 180 unresolved registry events. `on_miss = true` under `[seeding]` in `agent.toml` turns it back on.
  - Only an address absent from the latest snapshot triggers a re-read. Misses are batched, the table is re-read at most once per second, and the seeder keeps to a CPU budget (default 1% of one core averaged over 60 s; beyond it, re-reads are deferred and counted).
- **Negative cache.** Addresses that are in the snapshot but cannot be named (protected processes, failed or timed-out queries) go into a negative cache. They stay there until a CreateKey, OpenKey or CloseKey (for files: a Create or Close) for that address is seen, or the owning process exits. Events on them are emitted unresolved at once, without waiting. Without this cache, writes through protected processes' handles would force constant re-reads (S6/S7 saw 955 key and 2 174 file handles in processes the agent cannot open).
- **Cost** (host, all processes): keys, 15 156 handles, 42 ms to read the table + 98 ms to name, 93% named; files, 10 494 handles, 3 830 disk files named in 1.18 s (3 timeouts).
- **Plan 1b-3b:**
  - Each covered address is answered once, `named` if any holder's handle was named, else `unnamable`. Its owner is the holder with the lowest PID, the agent excluded; an address only the agent holds is unnamable, with the agent as owner. The name query is made once per address; a holder that cannot be opened or duplicated is skipped for the next.
  - **Verification (F2).** A handle can be closed and its value reused for another object between the table read and the duplicate. The table is read a second time after naming, and a name is kept only if its handle still sits at the address. Key duplicates stay open until then and are checked themselves. File duplicates are closed as soon as they are named, so an owner's close still releases its sharing at once, and the check is on the holder's (PID, handle). T_snap is the QPC of that second read.
  - When file seeding pauses (2 stuck helpers), it stays paused for the rest of that snapshot. A name query blocks when another thread's synchronous operation on the same file object is pending, and `CancelSynchronousIo` does not free it; the device check never blocks (F3).
  - The CPU budget charges the seeder thread's CPU time, not the start-up pass. Re-reads that wait for it are merged per kind and served oldest first; each counts once in `seeder_deferred_rereads`. A table read that fails gets no reply.
  - The seeder and its namer threads run at normal priority (plan 1b-4a-p4, C2): below normal, a busy machine held the start-up pass for 12 s to over 30 s, against under 1 s at normal (§15.3, P8). The budget does not bound that pass; what bounds it is that it is short and, since plan 1b-4b-1, that only one runs at a time (below); with on-miss seeding off no re-read is ever sent.
  - **The start-up pass runs again** (plan 1b-4b-1) after each Session A restart, both kinds, keys then files (B4), and after Kernel-File or Kernel-Registry is re-enabled, that kind only (R3): a handle opened while the session or provider was off is otherwise never named, and with on-miss seeding off a write through it would be dropped uncounted for good. Session B needs none: its restart brings a rundown (§6.2). A pass is asked only once the new consumer is up, as at start (§3.2). Like the first pass, these are outside the budget.
  - **Passes are tracked one by one** (review M1). Each has a generation number. **One at a time per kind** (B7): the pipeline sends a pass only when the kind's previous one has replied or failed, and a restart while a pass is pending asks for one more after it, never more than one waiting. A kind is **owed** a pass from when one is asked until its last asked pass is applied or has failed. Being owed alone changes nothing for events; what the pipeline's `startup_pending` does today (events on unknown handles wait, H2 off, provisional entries made) holds only while a pass that events **may wait** for is owed (below). A pass with no reply 30 s (`startup_period`) after it was sent counts as failed (`housekeeping.seeder_pass_failures`, B10); if no other pass that events may wait for is owed, H2 applies again. Without that, a table read that fails would leave the kind pending for the rest of the run: H2 off, a provisional entry for every write on an unknown file handle, and nothing to report it. A snapshot carries its pass's generation; one whose pass is not sent and unanswered (it failed, or was never sent) names nothing, so a late reply cannot mark as unnamable what a later pass covers (plan 1b-4b-1a). Re-reads carry no generation.
  - **The 5 s wait only for the first pass in a minute** (B10, R1). While a pass is pending, events on unknown handles of its kind wait for it with the start-up deadline (5 s; `seeder_wait` gives 2 s after the first `startup_period` today), but only for a pass asked when no other pass of that kind was asked in the minute before, the start-up pass at agent start included; the minute runs from when the restart or re-enable asked for the pass, not from when it is sent. A pass asked within that minute (a second stop, or a stop loop) still names handles for later events, and no new event waits for it: events go out as with no pass pending, H2 on. Events already waiting for an earlier pass keep their deadline, and the later pass may still resolve them. [5] emits in order (§3.2), so without this a stop loop would hold the whole stream back by up to 5 s for as long as it lasted.
  - **What a snapshot covers** (review M1): an entry absent from the table is marked unnamable only if it existed before the snapshot was taken (`since` ≤ T_snap). An entry made after it, for a handle opened in a later hole, waits for the next pass. Keys have no entry time: a waiting root whose earliest waiter came after T_snap is left to the next pass the same way.
  - Kernel key names keep their case (`\Registry\Machine\…`); §5.5's root mapping already ignores case (F4).
- **Refinements** (plan 1b-3a):
  - **Address reuse.** Key objects are per handle, so a successful CreateKey or OpenKey at an address is a new object there. Children waiting on that address belonged to the earlier object: they become orphans, which only the seeder naming the child handle itself can name. The same holds for the children of an unknown base that closes, and of a tombstone whose address the seeder names after the tombstone closed. Otherwise a reused address would give a key the path of an unrelated one.
  - **Coverage.** A snapshot carries the addresses it was asked about; the start-up pass covers the whole table. Every covered handle is in `named` or `unnamable` (non-disk files are unnamable). A covered address in neither was not in the table: it joins the negative cache until the address is used again, and the events waiting on it are answered at once.
  - **The reuse rule is conservative:** a seeded name answers an event only if no Create, Open or Close for the address came after the earlier of the event and the snapshot.
  - **Bounds.** The address history and the negative cache are capped, and the history expires after four start-up seeder deadlines (20 s). With on-miss seeding off no snapshot comes after the start-up passes, so the history is kept only until they are applied (plan 1b-4a-p2, R3).
- **Floor (E11).** A registry event whose key stays unresolved is emitted, not dropped, with `path_unresolved = true` (§10.4) and the longest name known: the chain of relative names below the first unresolved base, or empty if nothing is known. It counts `registry_unresolved`. Unresolved file entries follow §7.1.

### 7.5 Registry value reads (E12)

Kernel-Registry never fills `CapturedData` (S4). The agent reads the value itself, as soon after the write as it can.

**The fast path.** Session A's callback [1] keeps an **early key map**: the same construction as §7.4, but in arrival order, and without seeding. On a successful SetValueKey whose key it can name, it sends a read request straight to the reader lane of [4], a separate thread, so reads never wait behind hashing (hash p99 was 540 ms, S10). The early map is bounded (default 200 000 entries, LRU eviction, counted); an eviction only costs a fallback to the ordered path. The read then happens within ETW's delivery delay plus the read itself: about 0.1–0.3 s after the write, mostly the 250 ms buffer flush.

The early map is only a cache. Its names are never emitted, and the event's path always comes from [3]'s map. If the two disagree, the early read is discarded and redone on the ordered path, counted as `early_read_redone`.

**The ordered path.** When the early map misses, the read happens after [3] has resolved the path, about 1 s after the write, or more if seeding was needed. Misses happen when events arrive out of order across CPU buffers, or when the key was opened before the agent started.

**The read.** (Plan 1b-3b: one query with room for 4 KiB of data. A larger value answers `STATUS_BUFFER_OVERFLOW` with its type, full size and first bytes, which is all the event keeps, so a value of any size is read without reading it whole. Without `SeBackupPrivilege`, a normal open.)
- `NtOpenKeyEx` by the raw NT name as logged (`ControlSet00N`, not the normalized form), with `REG_OPTION_BACKUP_RESTORE` (the agent enables `SeBackupPrivilege`). This defeats a deny-SYSTEM DACL a user can put on their own key.
- `OBJ_OPENLINK`, so a key swapped for a symbolic link is not followed.
- `NtQueryValueKey` for the value name as counted in the event, so embedded NULs are kept. The kernel logs counted names whole (plan 1b-2, F4): a value name `a`, NUL, `b` appears as all three units plus a terminator, in SetValueKey, DeleteValueKey and CreateKey/OpenKey. TDH stops at the first NUL; the parser does not. In SetValueKey the name ends at the last NUL after which the remaining fields parse exactly to the payload's end; that choice is unique while the captured buffers are empty (S4), and the parser flags `value_name_ambiguous` if it ever is not.
- `\REGISTRY\A\…` (application hives) and `\REGISTRY\WC\…` (containers) cannot be opened this way; their reads fail and are flagged.
- Key paths are kept as UTF-8, converted lossily (plan 1b-3a). A key whose name contains unpaired surrogates therefore cannot be read back, and its reads fail and are counted. Value names are kept as UTF-16.

**Result and flags** (§10.4):
- `type` always comes from the event.
- `data` is the value read, up to 4 KiB. It is accepted only if its type equals the event's `Type` **and** its length equals the event's `DataSize`. That catches most stale reads, and a decoy value with an embedded-NUL name.
- `data_truncated` is set when `DataSize` > 4 KiB.
- `data_read_after = true` whenever a read was attempted. An unresolved key means no read was attempted: `data_read_after = false`, `data_unavailable = true`, counted as `value_read_failed` (plan 1b-3a).
- `data_unavailable = true` whenever no data was obtained: the key is unresolved, the read failed, or a check failed. `data` is then empty and `data_truncated` false. Counted as `value_read_failed`.
- Value types above `REG_QWORD` (11) are outside 0a's `type` range. Such events are emitted with `type` absent, the raw type in `raw_type` (§10.4), and `data_unavailable`, and counted as `reg_type_unusual`. Dropping them would let an attacker hide a value just by giving it an unusual type.

**Other notes.**
- The Value Set waits in [5] (deadline §3.2); a fast-path read has usually finished before the event arrives there.
- SetValueKey is rare (about 1–2/s on the host, S9/S10), so the cost is negligible.
- The agent's own key opens are self-filtered at emission (§5.5). QueryValueKey is not enabled, so the reads log nothing.
- The read is racy by design: a value changed or deleted within the window (0.1–0.3 s on the fast path, about 1 s on the ordered path) is reported in its new state, which the length and type checks often catch, or as unavailable (§16). The driver (sub-project 6) can capture the exact data synchronously.

## 8. Buffer (`atlas-buffer`)

### 8.1 Layout

- Directory `C:\ProgramData\Atlas\buffer\` of numbered segment files, ~16 MiB each.
- Record: `[u32 LE length][u32 LE CRC32C of payload][payload]`. Payload = an encoded `atlas.events.v1.Event`; every record is an Event (gap information travels as Sensor Health events, §9.3).
- One writer thread. Writes are appended and flushed (`FlushFileBuffers`) in batches every 1 s: a power cut loses at most ~1 s. Rotation flushes and closes the old segment before creating the next.
- **Segment header (plan 1b-1):** every segment starts with the 8 bytes `ATLSEG01` (magic + format version); records follow. A newest segment whose header is torn (a prefix of the magic followed by nothing or zeros, as NTFS can leave after a power cut) is rewritten empty; one with any other header is kept as foreign, skipped by readers and reported.
- **Writer API (plan 1b-1):** `append` only queues in memory; `tick(now)` writes and flushes when 1 s has passed (or half the backlog is used), and does no I/O when idle. One thread owns the writer, fed by a bounded channel; `tick` may block on the disk while the channel absorbs events. The backlog is 32 MiB by default.

### 8.2 Recovery

- At open, the newest segment is scanned; it is truncated at the first record whose length is invalid (0 or > 256 KiB, the 0a encoded-event limit; checked **before** allocating) or whose CRC fails. Older segments were sealed by a clean rotation and are not rescanned.
- Replay decodes every record through 0a's validating `TryFrom`; an invalid record is skipped and counted, never trusted.
- **The writer starts a new segment at every open** (plan 1b-1). A reader can see records written but not yet flushed, so an ack can be ahead of what a power cut kept; appending to the recovered segment would put new records behind that ack, where they would be skipped. Segment numbers never wrap (a name or cursor at `u64::MAX` is refused), and segments that are symlinks or junctions are refused at open.

### 8.3 Disk full and I/O errors

The writer stops appending, keeps events in a bounded in-memory backlog, retries every 10 s, and counts dropped events once the backlog is full. On a retry the active segment is first cut back to its last good length, removing any torn write. Recovery is reported in Sensor Health (its `buffer` group, §10.3). The agent never deletes data it has not been configured to delete to make room.

### 8.4 Retention and overflow

- **Sub-project 1 (no transport, `transport = none`): rolling retention.** Nothing is ever acked, so the buffer is a local history: at the cap (default 1 GiB) the oldest whole segment is deleted, counted in `retention_evictions`. No gap events (this is expected behaviour, not loss).
- **Once a transport exists (sub-project 2): keep head + tail.** At the cap, the oldest ~25% of *unacked* data is pinned, the oldest segments after it are deleted, and a Sensor Health gap event records the time range and count lost. Drop-oldest lets a flood erase the initial compromise; drop-newest blinds the sensor from the flood onward. `drop_oldest` and `drop_newest` remain config options. This sub-project implements and tests the policy; sub-project 2 switches it on.
- **Mechanics (plan 1b-1):** room is made when a new segment starts, by deleting whole sealed segments until a full new one fits under the cap. Head + tail pins the oldest segments holding at least 25% of the bytes on disk and deletes the first one after them. Drop-newest deletes nothing and gathers dropped records in an open gap, closed at each Sensor Health report. A gap's time range comes from a function the agent passes in, so the buffer stays opaque. A segment that cannot be deleted (another process holds it without delete sharing) is skipped and counted, the next one goes instead, and if none can go the cap is exceeded rather than stalling writes. One record larger than a segment also exceeds the cap.

### 8.5 Read API (for sub-project 2)

- `reader.from(cursor)` iterates records after a `(segment, offset)` cursor.
- `ack(cursor)` persists the cursor atomically (`cursor` file: segment, offset, CRC; written to a temp file and renamed) and deletes segments wholly behind it.
- Delivery is at-least-once; the server de-duplicates on `event_id` (0a §4.1).
- **Concurrent readers** (`dump --follow`) open segments with `FILE_SHARE_DELETE`, treat an incomplete tail record as "not written yet" (wait, don't flag corruption), and skip ahead when a segment is deleted under them.
- **Corruption (plan 1b-1):** in the newest segment any record that is not whole and valid means "not written yet", because a concurrent read can see a write in progress. Only in a sealed segment (one with a newer segment after it) is a bad record corruption: the rest of that segment is skipped and counted.

## 9. Sensor Health and Blinding Detection

### 9.1 Watchdog

- **Session identity** (replaced by plan 1b-4b-1, below; the LoggerId cannot tell an impostor, §4.1): each session exists and has the `LoggerId` recorded at creation (`ControlTraceW` query). Missing, or an impostor session recreated under our name → Event Log Activity **Stop**, then the agent recreates it → **Restart**.
- **`ProcessTrace` returning** on either consumer thread also means Stop.
- **Plan 1b-4b-1** (decision log, 2026-12-10, B3–B8, R1–R4): the watchdog looks at the stop that must come before any impostor, and at the settings we gave each session.
  - **A stop, at once** (B3): each consumer thread tells the watchdog [7] as soon as `ProcessTrace` returns, unless the agent is stopping. The watchdog reports **Stop**, starts the session again with its consumer (Session A's providers enabled as at start; the callback counters the agent owns, §9.3) and reports **Restart**. A session that a query finds missing is handled the same way. Starting a session stops one under our name first (§4.1), so an impostor never keeps the name. In the probe (decision log, 2026-12-10) a new session and consumer were up in about 1 ms (the 20–40 ms of B6's restarts also stop the old session and close its consumer); the hole in the stream with an immediate restart had medians of about 6–19 ms on Session A and 116–250 ms on Session B (at most 618 ms), Session B's an upper bound set by the activity's grain (a process every 100 ms). Session B's restart brings a rundown (below); a Session A restart runs the start-up pass again (§7.4).
  - **One stop, one restart** (review M7): each session and consumer carries a generation. A notice from a consumer that is no longer the current one is ignored; a restart the agent makes itself counts as stopping for its old consumer, and a `DCEnd` or a missing session seen while a restart of that session is under way starts no second one. The provider check skips a session being restarted.
  - **Reacting at once** (review minor): a notice wakes the watchdog loop, and a restart does not wait behind a report's 2 s pipeline snapshot or its thread listing, nor send a report on every wake. A notice that comes while the agent is still starting is kept and handled once the watchdog runs.
  - **Settings, every 5 s** (B5): each session is queried, the same query that reads its loss counters, and must still have what we set. Session B's `EVENT_TRACE_FLAG_PROCESS` and the mode (real-time) are checked as bits: ours must be present, since ETW adds its own (the mode came back with 0x400000 added). The flush timer, the buffer size and the minimum and maximum buffer counts (not the buffers in use or free, which change on their own) are compared with the session's first query after we started it, not with our config, since Windows may adjust them (review M6). An administrator can clear Session B's flag by a `ControlTraceW` update while its consumer keeps running (4 of 4 in the probe), and raise the flush timer; real-time mode cannot be turned off that way (refused 8 of 8), and a lowered maximum buffer count did not take (4 of 4).
  - **A changed setting is put back in place** (B6) by a `ControlTraceW` update. If the update fails, or the next check finds the setting still as the attacker left it although the update succeeded, the session is restarted as for a stop, and that Restart carries the failed update's status (no Stop record: the agent stopped it). A setting changed again after it held is new tampering. **Session B's flag cleared** → **Disable** (`log_provider` = `Windows Kernel Trace (Process)`, the name `atlas-etw` gives the provider), then the flag is restored: that brings a full rundown, as a restart does (the processes started meanwhile among them, 8 of 8 restores), in about 1 ms against 20–40 ms. **Any other setting** put back → Event Log Activity **Other (99)** naming the setting, its value found and the value restored (R4, §10.2).
  - **`DCEnd` in Session B** (B8): clearing the flag brings a `DCEnd` for every running process (146–149, 16 of 16). The intake sees it in the callback and tells the watchdog, which runs the settings check at once unless the agent is stopping or restarting Session B; a burst's notices collapse into one check; the check, not the event, decides. The 5 s check stays as the backstop.
  - **A rundown in mid-run** (R2): a `DCStart` after start-up only fills what the process cache lacks. "Mid-run" means from any Session B generation but the first. A process the cache knows keeps its entry; only empty fields, such as the command line, are filled. Known is decided by the event's `UniqueProcessKey` (the EPROCESS address), not the PID, which the hole may have reused: the cache gains an index from that key to the start key, filled from classic Start and `DCStart` events and removed at End (the addresses are reused). A process with no index entry (started in the hole, or its classic half lost) is looked up live and added with its start at the hole's start, not `i64::MIN`; so a stop loop's later rundowns cost next to nothing. The watchdog passes the hole's start to the pipeline: the last event's time before the stop, or for a flag restore the first `DCEnd`'s. A `DCStart` does not complete a pending Launch: it goes out as today, counted in `launch_join_miss`. In plan 1b-4b-1a the index takes a key only from a classic event that has one (not 0), keeps an entry only while there is room under the process cache's cap or its process is still cached, and counts as known only an entry of the same PID whose Terminate was not seen (an address freed by an End lost in the hole may be reused). A process known by its live start key, its classic half lost, is known too. The pipeline keeps the last 8 holes' starts; a `DCStart` after one is mid-run. The index is in the size log as `process_keys`.
  - **A session stopped again and again** (B7) is always restarted at once; nothing backs off or gives up. The cost is bounded instead: one start-up pass at a time per kind, and the 5 s wait at most once a minute (§7.4); and at most 10 Event Log Activity records per session in each minute (a fixed window from the first record), Disable and Other included, with a Stop and its Restart written or held back together. Records past that are not written but counted in `housekeeping.watchdog_records_capped`; every restart is counted in Sensor Health (`loss.sensor_session_restarts`, `loss.process_session_restarts`), and a rise in a loss counter brings a report at once (§9.3). B7's "one record with a count" is these counters (R4): Event Log Activity has no count field.
  - **Who owns the sessions:** the watchdog thread [7] (the health thread) holds both sessions and their consumers while the agent runs, and hands them back when it ends, so the clean stop (§11.4) stops them as before. A new Session A intake needs a `FastRead` (§7.5), made from the reader lane, which the driver owns once it runs: the agent keeps a factory instead of one spare (a clone of the reader lane's sender and its counters, plan 1b-3c's second option), since restarts are unbounded (review M5); it is dropped before the services at the stop (§11.4). What the old intake held (pending Cleanups, early keys, DNS rate buckets) goes with it; the plan names the counter each lands in.
- **Provider state:** each provider in Session A is still enabled with our keywords and level (`EnumerateTraceGuidsEx` / `TraceGuidQueryInfo`). Missing or changed → **Disable** (with the provider name), then re-enable. Plan 1b-4b-1 (R3): re-enabling Kernel-File or Kernel-Registry runs that kind's start-up pass (§7.4).
  - The event-ID filter cannot be read back: `TraceGuidQueryInfo` returns level, keywords, enable property and LoggerId only, and ETW adds bits of its own (property 0x80 reads back as 0xC0). So the check is that our bits are present, not that the values are equal (plan 1b-2, F3).
  - `Microsoft-Windows-Kernel-EventTracing` logs every enable (event 14) and disable (15) of a provider in our session, a filter change included, with the **caller's** PID and start key in the header (F2). It is the candidate for detecting a narrowed filter and naming who changed it; plan 1b-4b decides.
- **Counters:** session events-lost and real-time-buffers-lost, plus all pipeline counters, sampled for Sensor Health.
  - **A restarted session's counters start again from 0** (plan 1b-4b-1): its base becomes 0, as at start (`Snapshot::at_start`), in the interval's start and in the final snapshot too, so the 32-bit difference never wraps to about 4.29e9 lost. Losses counted between the last query and an external stop are not known; the old session's final counters cannot be read once someone else has stopped it.

### 9.2 Canaries

- **Registry:** every 60 s the agent sets `HKLM\SOFTWARE\Atlas\Canary` and expects the matching SetValueKey event within 10 s.
- **File:** every 60 s the agent creates and deletes `C:\ProgramData\Atlas\canary\<n>` and expects CreateNewFile + DeletePath within 10 s.
- **Process launch (E14):** every 60 s the agent starts itself as `atlas-agent.exe canary` (exits at once) and expects the child's Launch, both halves of the join (§5.2), within 10 s. The child is matched by its **creator's** start key (the event header), which PPID spoofing cannot fake, not by the claimed parent. All of the child's own events are self-filtered (§5.5). Cost with Defender on: 49 ms of CPU per launch, 0.082% of one core (S8).
- Matching is by path (or, for the launch canary, by creator start key and image) plus the agent's own start key as actor, never by value. A kernel provider event attributed to the agent cannot be forged by another process.
- A miss → Event Log Activity **Disable** for that provider. This catches a provider that silently stops delivering, which the session checks cannot see.
- Canary events are consumed by the watchdog and never emitted (no daily noise).
- Kernel-Network relies on the watchdog's provider checks.
- `HKLM\SOFTWARE\Atlas` and the canary directory carry the same SYSTEM + Administrators ACL as §11.1.

### 9.3 Sensor Health records

Emitted every 60 s (and immediately on a non-zero change in a loss counter):
- **Loss:** ETW events lost, real-time buffers lost, queue drops (per queue), DNS rate-limit drops, `actor_dropped`, buffer backlog drops, gap events (§8.4).
- **Quality:** late arrivals, parse errors, `unknown_version`, `launch_join_miss`, `actor_unresolved`, `unknown_file_object`, `registry_unresolved`, `value_read_failed`, `early_read_redone`, `reg_type_unusual`, `file_op_late_failure`, `writes_after_cleanup`, `file_object_replaced`, invalid records found on replay (§8.2), enrichment misses and errors.
- **Housekeeping:** cache, map and flow-table evictions, `retention_evictions`, `file_op_failed` (failed creates, deletes and renames dropped, §5.5), `pending_overflow` (§3.2), seeder results (handles named, failed, timed out; stuck helpers outstanding; negative-cache size; table reads; deferred re-reads; whether seeding is on).
- **Self-measurement:** agent CPU time and working set for the interval (`GetProcessTimes`, `GetProcessMemoryInfo`), so long runs measure themselves (§13).
- **Throughput** (plan 1b-4a-p1): the ETW events each session delivered to the agent, counted in the callback before parsing, so CPU can be read per event and a session that falls silent shows.

**How a report is made** (plan 1b-4a, D1, D5):
- **Snapshots and differences:** the health thread [7] reads every cumulative counter into a snapshot: the pipeline's (through the driver's control channel, waiting at most 2 s), the intake's and the services' atomics, the callbacks' panics and delivered events (counters the agent owns and hands to each consumer it starts, so a restarted session counts on into them; plan 1b-4a-p1, review M1), both sessions' losses (`ControlTraceW` query), the sink's drops, and the process's CPU time and working set. A report holds the differences between two snapshots. The sessions' counters are 32-bit, so their differences wrap. A source that could not be read is absent from the report, and the next report covers its interval too.
- **When:** every 60 s; at once when a loss counter rose (checked every 5 s); and a final report at the clean stop, taken after the sessions stopped, so everything counted during the run is reported. The intervals chain: each starts where the last ended, the first at the anchor taken at start. A report's time is the system clock at generation (`GetSystemTimePreciseAsFileTime`, the clock the anchor reads, §3.3); its id is a UUIDv7. If the pipeline thread died, the final report is still sent, without the pipeline's counters (they died with it).
- **The buffer's figures:** [6] fills in the `buffer` group, `loss.buffer_backlog_drops`, `housekeeping.retention_evictions` and the gap as it appends the report, each since the report before; so the drops of the events queued ahead of a report, the final drain's included, are in it (review finding 3). The health thread's own reading of the drops only decides an early report; the first report of a run carries what recovery found at open. A report the writer's backlog cannot take is held (up to 16) and written before anything else once there is room.
- **The diagnostic log** gets one line per report with its main figures, including the two parts of `quality.file_cleanup_unpaired` (another operation came first on the `Irp`; the outcome came after the window), which the schema sums, and (plan 1b-4a-p1) the CPU each agent thread used since the last listing: each thread's difference (a thread is its id and creation time), summed by thread name, most first, with the listings' own interval. Threads are listed with a snapshot of every thread in the system (about 45 ms on the host), so at most once a report period, for a report of either kind; a report without them leaves them to the next listing. The final report's listing is taken just before the sensor stops, while its threads still run. Plan 1b-4a-p2 (R6) adds each bounded structure's entries and capacity, `sizes="name=entries/capacity …"`: the ordering stage, the completion stage's line and its pending events, the process cache, the file and key maps, the two `Irp` tables, the watchlist opens, the cleaned FileObjects and the entries past their Cleanup (`cleaned_fos`, `retiring_fos`, plan 1b-4a-p3), the seeding address history, the negative cache, the TCP and UDP tables, the early key map, the hash and expansion caches, and the kernel, user and sink queues.
- **Not measured yet** (absent): `quality.buffer_invalid_records` and `buffer.corrupt_segments` (the agent never reads its own buffer back; `dump` counts both), and `housekeeping.seeder_negative_cache_size` (the negative cache's size is in the diagnostic log's `sizes=` since plan 1b-4a-p2, not in the schema).

## 10. Schema Additions (`atlas.events.v1`, additive)

All additions pass `buf breaking`, get golden fixtures, are documented in `docs/schema-reference.md`, and keep the 0a rules: no `Unknown`/`Other` activities emitted; unknown enums rejected. Two deliberate deviations from 0a are recorded in the decision log: classes without an actor (0a D5 says every event carries one), and an Atlas extension *class* (0a §5.9 reserved the `atlas` namespace for fields).

### 10.1 File System Activity: `Open` (14)

OCSF 1.9.0: "A request to create a file handle." Fields: `file`, `actor.process`.

### 10.2 Event Log Activity (OCSF class 1008, category 1)

| Activity | Meaning here |
|---|---|
| Stop (7) | An Atlas ETW session was found stopped or replaced. |
| Restart (8) | The agent recreated it. |
| Disable (10) | A provider was disabled or changed in our session, Session B's process flag was cleared (plan 1b-4b-1), or a canary went silent. |
| Other (99) | Plan 1b-4b-1: a setting of an Atlas session other than Session B's flag was found changed and put back. |

Fields: `log_name` (session name, required, so non-empty, ≤ 256 B), `log_provider` (provider name, required and so non-empty for Disable, ≤ 256 B), `status_code` (`u32`, optional: the Win32 error or status that revealed it). `actor.process` is **optional**: the watchdog sees the effect, not who caused it.

**Plan 1b-4b-1** (R4): an additive activity, **Other (99)**, for a session setting found changed and put back, with the setting, the value found and the value restored (the plan picks the fields: OCSF's `activity_name` and `message`, or typed ones). Session B's flag cleared is a Disable whose `log_provider` is `Windows Kernel Trace (Process)`. At most 10 records per session per minute; the rest are counted in Sensor Health (§9.1, §10.3).

### 10.3 Sensor Health (Atlas extension class)

One activity, `Report`, carrying the §9.3 counters (`u64`, all optional), the interval, and for gap reports the lost time range and count. No actor. Category: Application Activity (6). Its `class_uid` follows OCSF's extension rule (`extension_uid × 100000 + category_uid × 1000 + n`, as Windows' `201001`), with an Atlas extension UID the plan picks from outside OCSF's registered extensions: **500** (decision log 2026-10-04, D2), so `class_uid` 50006001.

**Counter semantics (D1, plan 1b-1):** typed `optional uint64` fields in six groups (`loss`, `quality`, `housekeeping`, `resources`, `buffer`, `throughput`) plus an optional `gap`. Counters count occurrences during `[interval_start, time]`; gauges are sampled at the end; absent means not measured. Per-class counts are `{class_uid, count}` lists of at most 32 entries.

**Plan 1b-3a additions:** `loss.callback_panics`, for events skipped because the ETW callback panicked on them (caught, never unwound into ETW), and `quality.reg_name_ambiguous`, for value names that could end in more than one place (§7.5).

**Plan 1b-3b addition:** `housekeeping.service_queue_drops`, for requests dropped because a service lane was full (§3.2).

**Plan 1b-4a:** no new field. `loss.buffer_backlog_drops` also counts events dropped because the channel to the buffer writer thread was full (§3.2).

**Plan 1b-3c additions:** `quality.file_delete_outcome_unknown`, for Deletes reported from the request alone because the file system reported no Cleanup outcome, and `quality.file_cleanup_unpaired`, for Cleanups whose outcome could not be paired with them (§5.1).

**Plan 1b-4a-p1 additions:** a `throughput` group with `sensor_session_events_received` and `process_session_events_received`, the ETW events each session delivered to the agent in the interval, counted before parsing (§9.3).

**Plan 1b-4b-1 additions** (§9.1, §7.4): `loss.sensor_session_restarts` and `loss.process_session_restarts`, each session's restarts (a restart means a hole in its stream, so a rise brings a report at once); `housekeeping.seeder_pass_failures`, start-up passes with no reply 30 s after they were sent; `housekeeping.watchdog_records_capped`, Event Log Activity records held back by the cap. Plan 1b-4b-1a adds `seeder_pass_failures`; the others come with plan 1b-4b-1b.

### 10.4 Registry fields (additive, from S4 and S7)

| Message | Field | Meaning |
|---|---|---|
| `RegistryValueSet` | `bool data_read_after = 4` | `data` was read from the registry after the event (§7.5), not captured with it. |
| `RegistryValueSet` | `bool data_unavailable = 5` | No data was obtained: the key is unresolved, the read failed, or the read's type or length did not match the event (§7.5). |
| `RegistryValueSet` | `optional uint32 raw_type = 6` | The value's type when it is above `REG_QWORD` (11); `type` is then absent (§7.5). |
| `RegistryKeyActivity` | `bool path_unresolved = 6` | `path` holds only what ETW logged (a relative name, or empty), not a full path (§7.4). |
| `RegistryValueActivity` | `bool path_unresolved = 6` | Same for `key_path`. |

These have no OCSF equivalent, so OCSF exports carry them under the reserved `atlas` field namespace (0a §5.9). Sigma rules see the flags and can exclude or qualify unresolved paths.

**Validation** (in `atlas-schema`'s `TryFrom`):
- `data_unavailable` requires empty `data` and `data_truncated` false.
- Exactly one of `type` (0–11) and `raw_type` (> 11) is present. This relaxes 0a's "absent `type` is Missing" rule only when `raw_type` is set; every message 0a accepts stays valid.
- `path_unresolved` allows any path, including empty.

Plan 1b-1 also updates the 0a documents: the 0a spec's status line and its §5.9 note that the `atlas` namespace is empty in v1. It also updates the derived OCSF ids (`atlas-schema/src/ocsf.rs`) and `schema-reference.md`, which documents how the new fields map into the `atlas` namespace for the OCSF exporter, a later adapter (no exporter exists yet; clarified in plan 1b-1).

## 11. Configuration, Service, CLI

### 11.1 Install locations and permissions

- **Binary:** `service install` copies the executable to `C:\Program Files\Atlas\atlas-agent.exe` (writable only by administrators) and registers that path, quoted. It never registers the path it was run from (`target\`, `Downloads\`, …).
- **Data:** `C:\ProgramData\Atlas\` holds `buffer\` (segments and the `cursor` file), `canary\`, `agent.toml`, `device.json`, and `logs\`. `C:\ProgramData` lets ordinary users create folders, so a non-admin could pre-create `Atlas\` with their own ACL or plant a junction, turning the agent's deletes and renames into SYSTEM-level primitives. Therefore:
  - `service install` creates the directory with owner Administrators and a **protected** DACL (no inheritance): SYSTEM and Administrators full control, nothing else.
  - **On every start** the agent verifies the owner, the protected DACL, and that neither the directory nor anything it opens inside is a reparse point (files opened with `FILE_FLAG_OPEN_REPARSE_POINT` and checked). On failure it refuses to start and reports to the Windows Event Log (its own log directory is untrusted at that point).
- **Plan 1b-4a (D2):** `run` creates the directory, `buffer\` and `logs\` with the SDDL `O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)`, or verifies them; `service install` (plan 1b-4c) calls the same code. Each is opened through one handle with `FILE_FLAG_OPEN_REPARSE_POINT` and refused if it is a reparse point or not a directory, its owner is not Administrators or SYSTEM, its DACL is null or not protected, or an allow entry names anyone but SYSTEM and Administrators (deny entries are accepted). Files inside are not checked one by one: in a verified directory only SYSTEM and Administrators can create them, and the buffer refuses segments that are reparse points (§8.2). Until the service exists (1b-4c), a refusal is printed on the console, which is the elevated user's own.
- **The folders above it** (plan 1b-4a, review finding 4): a user who could rename one could swap in a directory of their own after the checks, with an `agent.toml` that turns the sensor off. So first, every folder above the directory, from the volume root down, is opened the same way and refused if it is a reparse point or not a directory, if its owner is not SYSTEM, Administrators or TrustedInstaller, or if an allow entry that applies to it gives anyone else `DELETE`, `WRITE_DAC`, `WRITE_OWNER`, `FILE_DELETE_CHILD` or `GENERIC_ALL` (inherit-only entries are skipped; deny entries accepted). The path must be absolute, without `..`. `C:\` and `C:\ProgramData` pass; a user's profile or `%TEMP%` does not, so `--data-dir` cannot point there. The default directory is unchanged.

### 11.2 `agent.toml`

- Keys: buffer cap, retention/overflow policy, `transport` (`none` in this sub-project), ordering hold, completion deadline, enrichment size cap, watchlist (replace or extend the default), per-class enable, `network.udp`, UDP idle timeout, DNS per-PID rate, the failure-confirm window (§5.5), `file.op_end` (on by default; off emits Create, Delete and Rename without the window), seeding on start and on miss (two settings: on start on, on miss off since plan 1b-4a-p2; without `SeDebugPrivilege` both are off; with on-miss off, events on unknown handles wait only for the start-up pass), the seeder CPU budget (§7.4), `registry.value_reads` (on by default), log level.
- Built-in defaults; the file only overrides them. Validated at start: an invalid file stops startup with a clear error in the Windows Event Log (Application, source `Atlas`). No hot reload in v1.
- **Plan 1b-4a (D5):** the file's sections, keys and ranges are documented in `atlas-agent`'s `settings` module. Unknown keys and sections are refused, and every error names its key. Every key above exists except per-class enable, which is deferred: it is the last §13 fallback, and a later plan adds it if the fallbacks reach it. Until the service exists (1b-4c), an invalid file is reported on the console and in the diagnostic log.

### 11.3 CLI

| Command | Behaviour |
|---|---|
| `atlas-agent run` | Console mode (admin required); Ctrl+C triggers a clean stop. Refuses to start if another instance holds the single-instance lock, so it cannot tear down the service's sessions. |
| `atlas-agent service install \| uninstall \| start \| stop` | Install per §11.1; LocalSystem, auto-start. Recovery: restart after 5 s, then 60 s, then every 10 min, so a bad config does not loop hot. Uses the `windows-service` crate. |
| `atlas-agent dump [--follow] [--from <cursor>] [--class <name>]` | JSON lines from the buffer; read-only (never acks); §8.5 concurrency rules. |

**Plan 1b-4a (D3, D5):**
- `run` takes `--data-dir` (default `C:\ProgramData\Atlas`) and names its sessions `Atlas-Sensor` and `Atlas-Process`. Ctrl+Break and closing the console also stop it cleanly. It exits with 0 after a clean stop, 1 when start-up is refused, and 2 when the pipeline thread or the buffer writer thread ended on its own (after the final report and the flush, as at a clean stop; a panic's message goes to the log).
- **The single-instance lock** (review finding 1): a mutex `Atlas\Agent` inside a private namespace whose boundary holds the Administrators SID, with a DACL for SYSTEM and Administrators only. A mutex in `Global\` would not do: any user can create one there first. Only a token with Administrators enabled can create the namespace; one of the same name with another boundary is a different namespace; private namespaces are not per session, so the service in session 0 and `run` in a user's session find the same one; and it goes with its last handle, so a process that died does not block the next start. Verified on the host before it was built: squats on the old name and on the namespace's name blocked nothing, a non-admin could neither create nor open it, SYSTEM in session 0 saw a holder in session 1, and a holder that died freed it.
- `dump` prints protobuf's standard JSON mapping, the replay snapshot's, one event per line. `--from` takes `segment:offset`, and `--class` one of `process`, `module`, `network`, `file`, `registry_key`, `registry_value`, `dns`, `event_log` and `sensor_health`. Invalid records are skipped and counted (§8.2). A summary goes to stderr at the end: events printed, invalid records, corrupt segments, and the cursor to continue from. With `--follow` there is no end: Ctrl+C ends it without the summary.

### 11.4 Lifecycle

- **Start:** take the single-instance lock (§11.3) → verify the data directory (§11.1) → load config → load `device.json` → compute `boot_id` → start sessions (recreating stale ones) → seed the process cache from the rundown → start threads → seed the key and file maps from the handle table (§7.4).
- **Clean stop:** flush both sessions → wait out the hold → stop the sessions, so the consumers deliver the rest and finish → drain the ordering and completion stages → flush the buffer (plan 1b-3c: the queues close when the consumers do, which ends the pipeline loop). No in-flight event is lost on a clean stop. Pending events go out as at their deadlines, so one marked "drop at deadline" is dropped (plan 1b-3a).
- **Diagnostic log:** `tracing` with a rolling file in `logs\`; its writes are self-filtered (§5.5).
- **Plan 1b-4a:**
  - **Start:** `run` checks for an elevated token first. Just before the sensor starts, the agent opts out of Windows' power throttling (plan 1b-4a-p2, R8): Windows otherwise lowers a background process's quality of service by its own heuristics (a minimized window, a quiet power plan), and its threads then wait for a slow core. The diagnostic log starts once the config is loaded, at its level. The buffer opens before the sessions start, so the sink is ready for the first event, and the health thread starts last. The console handler is installed just before the sessions start, so Ctrl+C during start-up waits and then stops cleanly, instead of ending the process with the sessions running (review finding 6).
  - **Clean stop:** the health thread, then the sensor (as above), then a final Sensor Health report covering the stop, then the buffer flushed and closed. On the host it took 1.0 s (§15.3). The same stop follows when the pipeline thread or the buffer writer thread died (review findings 2 and 7): neither's panic takes `run` down with it. A console close waits for the stop and for the log file's last lines.
  - **The log** goes to the console (stderr) and to `logs\atlas-agent.<date>.log`, rolled daily with seven files kept, through a non-blocking writer.

## 12. Testing

### 12.1 Tier 1 — pure, Linux CI

- Parser unit tests per event and version, built from fixture byte strings, for both pointer sizes where relevant.
- **Property tests:** the ordering stage releases in timestamp order and passes late events through; the completion stage preserves order; actor lookup-at-timestamp resolves correctly across PID reuse; the coalescer emits exactly one Update per written handle (truncations included); a Create or RenamePath is dropped iff a failed OperationEnd for its `Irp` falls in its confirm window, with recycled `Irp`s, a failure arriving before its event, and late failures; the key map resolves names through any chain of relative opens, including bases resolved later by the seeder, removes entries on CloseKey and keeps tombstones while children are pending; seeder snapshots apply only by the stream-time rule (§7.4), never name an address that changed owner after the event, and never overwrite newer ETW entries; the negative cache stops re-reads; an early (fast-path) read that disagrees with [3]'s path is redone; every UDP Open gets exactly one Close; retention and head + tail overflow never delete the pinned head; buffer round-trip; recovery after truncation at **every** byte offset of a segment (simulated torn writes).
- **Fuzz targets** (each its own fuzz workspace under its crate, run 10 min nightly): `parse_any` (dispatches over every parser), `dns_query_results`, `buffer_recover` (arbitrary bytes as a segment file).
- **CI wiring** (part of the plan): `fuzz.yml` becomes a matrix over (fuzz workspace, target) with per-target corpus cache keys, crash artifacts, and PR path filters per crate; `ci.yml` runs `cargo check` on each fuzz workspace and `cargo audit` on each fuzz lockfile; `atlas-agent` builds on the Linux job.

### 12.2 Tier 2 — `.etl` replay, Windows CI

- Fixtures are recorded **on a GitHub Windows runner, not the host**: CI's `etw-live` job runs the live test (§12.3) on a clean, throwaway runner and uploads its recording. The repo is public, and a host recording would leak usernames, paths and DNS history. Fixtures are reviewed, then committed. (A `workflow_dispatch` job cannot be used: it runs only from the default branch.)
- **Fixtures are text, filtered at capture** (plan 1b-2, D2): one JSON line per event of the scenario's process tree, holding the header fields, the start key, the payload in hex, and TDH's decoding on the recording machine. Replay parses each payload and compares every field with that decoding. It runs on Linux too, and fails on any unreadable line.
- **Full-pipeline replay** (plan 1b-3a, D3): the CI recording runs through the parsers, the intake and the pipeline, with fake Windows services. Scenario assertions check each step, and a golden snapshot (protobuf-JSON, one event per line) catches any other change. The real consumer is exercised by the live tests (§12.3).
- Locally, the same replay runs against host recordings that are never committed (§4.3).

### 12.3 Tier 3 — live sessions, Windows CI

- Tests start real sessions on `windows-latest` (the runner is admin), run the scripted scenario, and assert the expected normalized events, filtered to the test's own process tree, with timeouts. The scenario: spawn a process with a known command line; create, write, overwrite, rename and delete a file; a failed delete (no event); a delete-on-close file; an undelete (disposition set, then cleared) and a delete-on-close cleared through `FileDispositionInformationEx`, which must produce no Delete (result documented either way); open a watchlisted path, also through its 8.3 name; create, set and delete a registry key and value (with the value data read after); a handle opened **before** the agent starts that is then written to (file) or created under (registry), named by seeding; open a TCP connection; send UDP; resolve a name.
- Marked `#[ignore]` locally; CI runs them explicitly.
- **Split by crate** (plan 1b-2): `atlas-etw`'s live test covers the ETW level of this scenario (process, files, failed operations, delete-on-close, registry including embedded NULs and the CloseKey handle test, TCP and UDP over IPv4 and IPv6, DNS), plus the session primitives and the event-ID filters. It runs the scenario in a second process (the actor), so the observer's own TDH lookups are not recorded. The agent-level parts (watchlist and 8.3, undelete, seeding, value reads) are `atlas-agent`'s live test (plan 1b-3c, D2): the real sessions, services and pipeline thread against an actor that opens a file and a key handle before the agent starts and is then told, over its stdin, to run the scenario. It also checks the real enrichment of the `cmd.exe` Launch (SHA-256, catalog signature, account, DOS path), that nothing of the agent's own (hashing, value reads, seeding) is emitted, and that no queue dropped. `atlas-etw`'s live test also checks the Cleanup outcomes of a delete, a delete-on-close, an undelete, a hard-link delete and a stream delete, and `SetDelete` on set and clear. CI's `agent-live` job runs the service tests that need `SeDebugPrivilege` or `SeBackupPrivilege` (plan 1b-3b) and the agent live test. Test sessions are named `Atlas-Test-*`.
- **The binary-level test** (plan 1b-4a, D4), also in `agent-live`, runs the `atlas-agent` executable: `run` against an actor (a file created, renamed and deleted; a registry key and value; loopback TCP; two name lookups; a child `cmd`), then Ctrl+Break, then `dump`. It checks every class the actor produces; Sensor Health reports with no loss whose intervals chain, the first starting at the agent's start and the last after the stop; as many lines as the writer logged as written (`records=`), not only as a second read of the disk finds; the class filter; the protected directories and a log file; that a second instance, a directory with a loose ACL and one below `%TEMP%` are refused; and that Ctrl+Break while the sensor starts still stops it cleanly, with no session left and a final report. Its zero-loss check fails on a busy host (bursts of 18–36k events a minute; §13), pending the profiling before 1b-4b.
- **The blinding tests** (plan 1b-4b-1). In `agent-live` against the `atlas-agent` executable, each within 10 s: each session stopped through `logman` gives Stop then Restart, and the actor's events after it are seen; Session B's flag cleared by an update gives Disable and the flag is back; a raised flush timer gives Other and is back; a provider disabled in Session A gives Disable; after a stop, a session recreated under our name with our GUID ends with ours holding the name. At the agent's live-test level, where the process cache can be read: a process started while Session B's flag was cleared, and still running, is in the cache after the restore with its command line, and a process the cache knew keeps its entry. In unit tests with the clock passed in: a stop loop's cap (a minute is too long for CI), one pass at a time with the 5 s wait at most once a minute, a pass's generation and its 30 s failure, one restart per stop.

### 12.4 Known gaps

- CI runs one Windows build (`windows-latest`, 26100). Because Session B uses one code path on all builds (§4.1), the main residual risk is manifest-version differences on older builds, which the runtime prefix check (§4.3) handles.
- Attack-technique validation needs the VM (§14.2).

## 13. Performance Budget (provisional)

Measured on the host. Sub-project 8 sets final budgets. CPU is the agent's own process CPU time (from its Sensor Health self-measurement, §9.3, cross-checked once with `typeperf`), expressed as a share of one core.

| Metric | Budget |
|---|---|
| Agent CPU, workday average | < 2% of one core |
| Agent CPU, heavy load (S9 streaming; S10 build + browsing) | < 5% of one core |
| Working set | < 150 MB |
| Lost events, normal use (ETW events lost + real-time buffers lost + queue drops) | 0 |

Late arrivals, enrichment misses and DNS rate-limit drops are reported, not gated.

**Measured by the spikes (S9, S10, §15.3).** With the full provider set except `OP_END`:
- Probe CPU (the probe parsed every event and ran a model of the ordering stage; it is not the agent): 0.39–0.50% of one core in S10 (build + browsing) and S9's QUIC confirmation; 1.04–1.20% in S9's two 10-minute runs at about 10 000 events/s. Working set 18–26 MB. Nothing lost.
- About 10 000 events/s on an ordinary desktop, peaks of 52 000/s.
- Builds about 3% slower (median) with the sessions on: accepted; sub-project 8 re-measures on an idle machine.
- Buffer growth ceiling: 150–235 MB per hour of build plus browsing. This is the sizing input for sub-project 2.

`OP_END`, `CloseKey`, seeding, the fast path and value reads were added after these measurements; DoD item 4 checks the budget with them.

**Measured by plan 1b-4a's host run** (2026-10-12, 103 minutes of normal use; the agent's own Sensor Health records; §15.3). With everything above on, nothing was lost, but the agent is **over budget**: CPU averaged 10.1% of one core (3–4% in quiet minutes, 40–70% in the busiest), and the working set grew to 200 MB, then held. The cause is profiled before plan 1b-4b, ahead of any fallback (decision log, 2026-10-12).

**Profiled** (D6, 2026-10-15; a WPR CPU trace on the host, §15.3): the hash workers took two-thirds of the agent's CPU, most of it re-checking DLLs they had already checked (about half the agent's CPU), because each SetAttributes the System process makes on a loaded DLL made the cache forget it. Plan 1b-4a-p1 removed that invalidation (§6.3). Under the same trace script, five minutes of normal use at about 14,000 events/s went from 19.0% to 7.9% of one core (13.1 to 5.6 ms of CPU per 1,000 events), and the synthetic load from 17.6% to 12.9% (11.4% on the final code, F10). Still over budget: the hash workers' first-time checks, the pipeline (2.0%, spread over the ordering stage, allocation and the key map), on-miss seeding (0.8%, all handle-table snapshots) and the working set are profiled next, and the first-time checks can leave a launch early in a run without its hash (F9, §15.3); the hour run measures the result at the end of the profiling step.

**Plan 1b-4a-p2** (D6, 2026-10-15 to 2026-10-27): on-miss seeding off (§13's first fallback), the pipeline's measured fixes, invalidations that wake no thread, Launch images first, memory that follows contents and no power throttling (§15.3). The old and the new build, back to back on the host under the same trace script, both on AC power, the Silent power plan and Windows' high quality of service: under the synthetic load, 11.4% → 10.5% of one core (without the hash workers 5.3% → 3.4%; the seeder 1.0% → 0), with 0 and 1 enrichment misses; the working set 109–130 MB → 40–66 MB, under budget. Five minutes of normal use took 2.2% of one core, most of it first-time hashes of DLLs the agent had not seen since it started; quiet minutes 1.4%. The hash workers vary from run to run (6.1% and 6.1% for the old build, 5.3% and 7.2% for the new under the same load). The hour run judges the workday figures; anything still over budget comes back as a decision. On the merged code (Task 14, F11), with the two runs' quiet and synthetic phases at the same event rates: quiet 3.1% → 1.1% of one core; the synthetic load 13.6% → 10.1% (without the hash workers 6.1% → 3.0%), with 34 and 3 enrichment misses and 3 and 0 Launches without a hash; the working set 105–132 MB → 43–58 MB.

**The hour run** (2026-10-31, 74.7 minutes of normal use on the merged plan 1b-4a-p2 code, AC power, the Silent plan; §15.3): CPU averaged **1.59% of one core**, within the workday budget (per-minute p10 / p50 / p90 / max 0.67 / 0.98 / 3.35 / 7.87%); nothing lost. The working set reached **281 MB**, over budget: the file map kept FileObjects past their Cleanup whose Close Windows sent late or not at all (a `du` walk running in the background), up to its cap. **Plan 1b-4a-p3** (H1, H2, H3): entries leave the map after their Cleanup's outcome window, and no provisional entry is made that nothing can name. On the host, with Git's `du` walking the same folder: 30 minutes on a probe build of the old code left 231k entries and 312 MB (F3); 10 minutes on plan 1b-4a-p3's code, about 4.5k–4.9k entries, flat, and at most 65 MB (F9). **The hour run again** (2026-11-04, 70.6 minutes on plan 1b-4a-p3's code, AC power, the Silent plan; §15.3, F10): the working set at most **63.6 MB**, within budget, CPU 0.97% of one core, nothing lost. It was a lighter hour than the first, with about two-thirds of the events a minute, so 1.59% stays the heavier hour's figure. Both workday budgets are met, and the profiling step ends.

**Plan 1b-4a-p4** (2026-11-05, the host, AC power, the Silent plan; §15.3, P13): what the hash workers at normal priority cost, with all 22 CPUs busy and a cold hash for each launch. Another program did 0.59% less work with the agent than without it, against 0.63% with them below normal: no difference seen, though 4 runs a build could not show one under about 0.8%. Its worst moments may be a little worse (about 1 chunk in 24,000 more over 50 ms; not shown, the two runs without the agent differ by as much). ETW sessions and the kernel and user queues lost nothing on either build, and enrichment misses went from 1,958–10,323 a run to 0. Not everything arrived in time: on both builds Session A's delivery stalled now and then, and each of the three stalls dropped 10–11 Launches' classic halves (`actor_dropped`: 21 in 1,800 launches at normal, 11 in 1,800 below normal; too few to tell the builds apart, P14). The agent used about 3 s more CPU a run (8.1 → 11.0 s), nearly all in the hash workers; that they now finish their work is the likely reason, not measured. The load began after the start-up pass, so the seeder was not exercised, and the workers were far from flat out (about 7.5 s of CPU between them in about 110 s). An interactive program's feel was not measured.

**Fallbacks if over budget** (applied in order, each one a decision-log entry): on-miss seeding off (start-up seeding stays; applied by plan 1b-4a-p2); then `file.op_end` off (Create, Delete and Rename are emitted without failure confirmation, counted); then UDP off; then File Update and SetAttributes off (drops the `FILEIO` and `WRITE` keywords, the largest kernel-side cost; Create/Delete/Rename/Open remain); then registry value reads off (`data_unavailable` on every Value Set); then per-class disable in config as a last resort.

## 14. Definition of Done

### 14.1 Done means

1. Every spike in §15.2 is resolved and written into §15.3, with fallbacks in the decision log (done 2026-10-02).
2. CI runs tiers 1–3 green on every push; the new fuzz targets run nightly.
3. §10 schema additions are in `atlas.events.v1`, pass `buf breaking`, and have golden fixtures and `schema-reference.md` entries.
4. **24-hour host run as a service** with the full §4.2 set (including `OP_END`), seeding and value reads: no crashes, within the §13 budget (from the agent's own Sensor Health records), zero lost events as defined in §13. A `dump` shows every class the tier-3 scenario produces, plus Sensor Health records.
5. **Blinding test:** `logman stop Atlas-Sensor` produces Stop then Restart within 10 s; a test helper that disables one provider in our session (`EnableTraceEx2` with `EVENT_CONTROL_CODE_DISABLE_PROVIDER`) produces Disable within 10 s; an impostor session recreated under our name is detected (plan 1b-4b-1: after its stop, ours ends holding the name); and Session B's process flag cleared by an update produces Disable within 10 s and is restored.
6. **Crash-safety test:** killing the agent mid-write recovers cleanly and replay finds no invalid records. (Torn writes from power loss are covered by the tier-1 truncation property test, not by this test.)
7. Runbook `docs/runbooks/atlas-agent.md` (install, config, dump, uninstall, troubleshooting); decision log and roadmap updated.

### 14.2 Not in DoD

Atomic Red Team validation. It is the first task once the `edr-test` VM exists, and it pairs naturally with sub-project 3's detections.

## 15. Verification Notes

### 15.1 Checked 2026-10-01

Against the jdu2600/Windows10EtwEvents manifest dump (Windows 11 26H1, build 28000), Microsoft Learn and schema.ocsf.io.

| Claim | Result |
|---|---|
| Kernel-Process ProcessStart carries a command line | **No** (manifest v0–v5; Microsoft Q&A 1331639) → E10. |
| ProcessStart v3+ | Has `ProcessSequenceNumber`, `ParentProcessSequenceNumber`, `MandatoryLabel`, elevation fields; v5 current. |
| System Providers via `EnableTraceEx2` | Windows 10 SDK 20348+, system-logger sessions only. Not used: Session B uses the legacy flag on all builds (§4.1). |
| Event-ID filtering | Evaluated on each event write (Microsoft Learn), so filtered events still cost kernel CPU. |
| Kernel-File new-file event | `CreateNewFile` (30) exists with its own keyword. `DeletePath` (26) / `RenamePath` (27) carry `FilePath`. Write/SetInformation/Cleanup/Close carry only `FileObject`/`FileKey`. `OperationEnd` (24) carries the status. |
| Kernel-Registry | Every op has `Status`; SetValueKey has `CapturedData` + `PreviousData`; **no RenameKey event**; hive export (41) exists. |
| Kernel-Network | Payload `PID` on TCP and UDP events; Disconnect has a `size` field of unknown meaning. |
| DNS-Client 3008 | No `ClientPID` in the payload; sibling events 3009–3020 (v1+) carry `ClientPID`. |
| OCSF 1.9.0 | File System Activity `Open` = 14; Event Log Activity = class 1008 with Stop 7, Restart 8, Disable 10. |
| `ferrisetw` | Last release 1.2.0 (2024-06-27); fixes from 2025-08 unreleased. |

### 15.2 Spikes (plan phase 0, on the host)

| # | Question | Fallback if it fails |
|---|---|---|
| S1 | Is `ProcessSequenceNumber` the start key, or is the start key f(`BootId`, sequence number)? (Compare `ProcessStartKey` and `ProcessSequenceNumber` from `PROCESS_TELEMETRY_ID_INFORMATION` and extended data, across processes and boots.) | All paths switch to the 0a fallback formula (§5.2). |
| S2 | Which `boot_time` source is stable for the boot and immune to clock changes? | (must find one; candidates compared in the spike) |
| S3 | Is the DNS 3008 header PID the requesting process? Which keyword is minimal? | Join with a sibling event's `ClientPID` (lower trust, §4.4). |
| S4 | Is `CapturedData` populated by default for SetValueKey? | Post-event read of the value, flagged as such, or no data. |
| S5 | Does Disconnect `size` carry byte totals? | Leave `bytes_in`/`bytes_out` absent. |
| S6 | Kernel-File: do 26/27/30 fire for failed operations? What is in `RenamePath.FilePath`? How are overwrites of existing files and delete-on-close seen? Does the `FILENAME` rundown map already-open handles? Are `Create` names ever 8.3 short names? | Enable `OperationEnd` and join on `Irp`; parse `Create` disposition for overwrites; document remaining gaps. |
| S7 | Kernel-Registry: are `KeyName` and `BaseName` + `RelativeName` full paths? Does any event reveal key rename? | `KeyObject → name` map from CreateKey/OpenKey; rename documented as a v1 gap. |
| S8 | Classic Process Start/DCStart: fields, version and `UserSID` layout on current builds (both pointer sizes); Launch join unambiguous; canary-launch cost. | Design adjusts in §5.2 / §9.2. |
| S9 | UDP event rate and agent CPU under heavy QUIC streaming (E8 gate). | `network.udp = false` by default. |
| S10 | Kernel-File and TCP event rates and agent CPU under a `cargo build` plus browsing; first-launch enrichment miss rate. | §13 fallbacks; raise the Launch completion deadline. |

### 15.3 Results

Plan 1a ([2026-10-02-etw-sensor-spikes-plan](../plans/2026-10-02-etw-sensor-spikes-plan.md)). Host: Windows 11 build 26200. VM `edr-test`: build 26300 (Windows Update had moved it on from the 26100 recorded at the 0b build). Raw evidence stays in the git-ignored `spikes/results/`.

| # | Answer | Evidence | Design consequence |
|---|---|---|---|
| S1 | **Start key = `(BootId << 48) \| ProcessSequenceNumber`**, where BootId is the kernel's value (`KUSER_SHARED_DATA.BootId`). It is not the bare sequence number. | Host: `ProcessStartKey` matched the formula for 313 of 313 readable processes (none matched the bare sequence number). For 21 of 21 traced launches, Kernel-Process ProcessStart v4's `ProcessSequenceNumber` with the formula gave exactly the extended-data start key on that process's own events. VM: the formula held for 170 of 170 processes, then 96 of 96 after a reboot, with the high 16 bits stepping 6 → 7 with BootId. The one unreadable process is PID 0 (Idle). | §5.2 row 2: Launch start key = `(BootId << 48) \| ProcessSequenceNumber`; other events use the extended data, so all paths give the same uid. BootId is read from `KUSER_SHARED_DATA` (offset `0x2c4` on 26200 and 26300). The registry copy can lag (S2), so it is never used. BootId has 16 bits in the key. |
| S2 | **`boot_time` = creation time of the System process (PID 4)**, from `GetProcessTimes` (needs the SYSTEM or admin rights the agent has). | VM, 100 ns resolution: identical across +2 h and −1 day clock changes (time sync and w32time off), a time-zone change, a save/resume, and repeated separate reads; different after a reboot. Rejected: `SystemTimeOfDayInformation.BootTime`, WMI `LastBootUpTime`, and now − (unbiased) interrupt time all shifted by exactly each clock change (+7199.8 s, −79 200 s). The Registry and `smss.exe` creation times also passed, but need a lookup by name. Kernel-General event 12 `StartTime` also passed, but an attacker can clear the log. | §6.1: `boot_time` = PID 4 creation time (FILETIME, u64 LE in the 0a formula). One fixed-PID call, no event log. |
| S3 | **The 3008 header PID and start key are the requesting process. The minimal keyword is `0x8000000000000000` (the Operational channel).** | Host, `DnsQuery_W` from a test process: 6 of 6 lookups produced exactly one 3008 (v0) with the requester's header PID and extended-data start key: fresh, cached, cache-bypass, AAAA, a CNAME chain, and NXDOMAIN (`QueryStatus` 9003). Events 3009–3020 are logged by the DNS Client service with `ClientPID` = the requester. A WOW64 caller (`Resolve-DnsName` from 32-bit Windows PowerShell) was attributed the same way, with a 32-bit event header (3008 has no pointer fields, so the layout is unchanged). Keyword masks tried alone: only `0x8000000000000000` delivered 3008 (6 of 6); `0x100`, `0x4000000000000000`, `0x10000000`, `0x100000000` and `0x200000000` delivered none. `QueryResults` format: `addr;addr;` with IPv6 in text form; CNAMEs as `type: 5 <name>;` entries before the addresses; empty on NXDOMAIN. | §5.4: actor = header PID + start key; no sibling join, so the §16 note about `ClientPID` forgery does not apply. §4.2: DNS-Client keyword `0x8000000000000000`, event 3008 only. The `QueryResults` parser handles the `type: N <name>;` form (and is fuzzed). |
| S4 | **`CapturedData` is never populated.** | Host, all Kernel-Registry keywords: 11 of 11 SetValueKey (5, v0) events had `CapturedDataSize` = 0 and empty `PreviousData`, for REG_SZ, EXPAND_SZ, MULTI_SZ, DWORD, QWORD, BINARY 16 B and BINARY 8 KiB. `Type` and `DataSize` are correct. | **Decided 2026-10-02: read after the event.** Right after a successful SetValueKey whose key path is resolved, the agent reads the value (≤ 4 KiB, `data_truncated` as before) and marks it with an additive flag, `reg_value.data_read_after` (§10). The read is racy: a value deleted or changed before the read is missed or read in its new state (the window is set out in §7.5: about 0.1–0.3 s on the fast path, about 1 s otherwise). Cost is low (SetValueKey ≈ 2/s host-wide). The driver (sub-project 6) later supplies the exact data. |
| S5 | **Disconnect `size` does not carry byte totals.** | Host, loopback only (decided after a VM-side variant was dropped): a client sent exactly 1 000 000 bytes and received 3 000 000. Both disconnects (13, v0), one per side, had `size` = 0, and so did the connect (12) and accept (15). Header vs payload: the accept was logged under the client's header PID while its payload `PID` named the server. | §7.3: `bytes_in`/`bytes_out` stay absent (the spec's fallback). §5.3 confirmed: network events use the payload `PID`. Not tested over a real NIC; a zero on loopback rules out totals as the field's meaning. |
| S6 | **`CreateNewFile` fires only on success; `DeletePath` and `RenamePath` fire before the outcome; `RenamePath.FilePath` is the new name. Delete-on-close and overwrites have no dedicated event. `Create` names can be 8.3 short names. There is no rundown.** | Host, keywords `0x1EF0` (§4.2 set + FILENAME + OP_END), no ID filter, 0 events lost. **Failures:** a `CREATE_NEW` on an existing file or in a missing directory gave `Create` (12) then `OperationEnd` (24, same `Irp`, `0xC0000035` / `0xC000003A`) and no 30. A delete of a read-only file gave 26 then 24 with `0xC0000121`. A rename onto an existing name gave 27 then 24 with `0xC0000035`. A delete refused for sharing failed at the open (12 + 24 `0xC0000043`, no 26). **Rename:** 27's `FilePath` is the target name; NameDelete (11) old / NameCreate (10) new follow a successful rename. **Overwrite:** `CREATE_ALWAYS` / `TRUNCATE_EXISTING` on an existing file give 12 (disposition open / open-if) plus `SetInformation` (17) with `InfoClass` 19 (end of file), no 30. **Delete:** `DeleteFileW` → 26 (`InfoClass` 64); disposition delete → 26 (13); POSIX delete → 26 (64); `FILE_FLAG_DELETE_ON_CLOSE` → no 26, only `CreateOptions` bit `0x1000` on 12. **Timestomp / attributes:** 17 with `InfoClass` 4. **Writes:** one 16 per write call on the handle's `FileObject`, then Cleanup (13), Close (14). **Names:** opening through a short name logs `…\ATLASS~1\…\LONG-F~1.TXT`; streams log as written (`h.txt:secret`, `h.txt::$DATA`). **Rundown:** capture-state on FILENAME produced nothing; a handle opened before the session was never named (only its 16/22/13 appeared). | §4.2: add `OperationEnd` (24, keyword OP_END `0x40`); §5.5: drop 12/26/27 when a failed 24 for their `Irp` arrives within a stream-time confirm window (refined in rev 3, §5.5); 30 needs no join. §5.1 Rename: new name from 27, old name from the `FileObject` map. §5.1 Create: overwrite = 17 with class 19 on a mapped handle, emitted as File Update. §5.1 Delete: also emit Delete at Cleanup for a handle created with `FILE_DELETE_ON_CLOSE`. §7.2: expand 8.3 components before watchlist matching (`GetLongPathNameW`, §7.2). §7.1: **handles opened before the agent: decided 2026-10-02, seed the `FileObject` map from the handle table** (verified the same day: the handle table's object address equals Kernel-File's `FileObject`; a write on a handle opened before any trace was named `…\held.txt` from the snapshot, while ETW never saw its Create). Only disk files are named (`GetFileType` = disk, then `GetFinalPathNameByHandleW`), from a worker thread with a timeout, because some handle types can block a name query. Host cost: 10 494 file handles; 3 830 disk files named in 1.18 s (3 timeouts at 200 ms); 4 477 non-disk; 2 174 in processes that cannot be opened. The opener (actor) of a seeded handle is the owning process. Writes on handles that stay unnamed are still counted `unknown_file_object`. |
| S7 | **Names are handle-relative, and the handle identity is per handle, not per key. No event reveals a key rename. There is no rundown.** | Host. `KeyName` (3, 5, 6) and `BaseName` (1, 2) are always empty. `RelativeName` (1, 2) is relative to `BaseObject` unless it starts with `\REGISTRY\`. Replaying a `KeyObject → name` map built from successful CreateKey/OpenKey resolved 30 of 30 successful writes to full paths. `KeyObject` is per handle: three processes opening `\REGISTRY\MACHINE` got three different values. `RegRenameKey` produced only OpenKey, QueryKey and CloseKey; the new name appears nowhere. `EVENT_CONTROL_CODE_CAPTURE_STATE` produced no rundown (counts per ID unchanged within noise). Failures carry `Status` (`0xC0000034` not found). Opening `CurrentControlSet` first returns `0x104` (`STATUS_REPARSE`), then succeeds as `\REGISTRY\MACHINE\SYSTEM\ControlSet001\…`. WOW64 views appear as `…\WOW6432Node\…`. CreateKey `Disposition`: 1 = created, 2 = opened. `RegCreateKeyEx` of a nested path logs one CreateKey per new level. Volume (whole host, all keywords): OpenKey ≈ 1 500/s, QueryValueKey ≈ 1 550/s, QueryKey ≈ 1 200/s, CloseKey ≈ 1 100/s, CreateKey ≈ 60/s; the §4.2 set alone ≈ 68/s. | §4.2: add OpenKey (2, keyword `0x2000`); the map needs it, and S10 measures with it. §5.5: `KeyObject → name` map from successful CreateKey/OpenKey, bounded like the file map; keep only `Status == 0` (this also drops `STATUS_REPARSE`); normalize `ControlSet00N` per §5.5. §16: key rename is a confirmed v1 gap. **Handles opened before the agent started: decided 2026-10-02, seed from the handle table plus a floor** (see the note below the table). |
| S8 | **Classic Process Start is v4 and carries `CommandLine` and `UserSID`. The PID + 200 ms join is unambiguous. A launch canary costs 0.082% of one core.** | Host: 200 launches 8-wide plus 1 trailing command: 201 of 201 Kernel-Process starts had exactly one classic partner, 1–56 µs apart (avg 3 µs). 5 WOW64 launches (`SysWOW64\cmd.exe`): same result and the same payload layout (the kernel logs with its own pointer size; header flags `0x0340`). Layout (v4, 64-bit): `UniqueProcessKey` @0 (ptr), `ProcessId` @8, `ParentId` @12, `SessionId` @16, `ExitStatus` @20, `DirectoryTableBase` @24 (ptr), `Flags` @32, `UserSID` @36 as `TOKEN_USER` (16 bytes: kernel pointer, attributes, padding) with the SID at @52 (8 + 4·n bytes), then `ImageFileName` (ANSI, NUL-terminated), `CommandLine` (UTF-16, NUL-terminated), `PackageFullName`, `ApplicationId`. TDH renders `UserSID` as an account name and PIDs as hex. Rundown: 318 DCStart (opcode 3) for 317 running processes; 312 carry a command line. Canary: 60 launches at 1/s with Defender on cost 20.9 ms (child) + 6.2 ms (spawner) + 22.1 ms (Defender) = 49 ms each. | §5.2 join kept (200 ms is far above the observed 56 µs). Parser layout above for plan 1b; `UserSID` is parsed from the raw SID, never via TDH. §9.2: **add a process-launch canary** (0.082% ≤ the 0.1% threshold, D3): the agent starts itself with a no-op argument every 60 s and expects its Launch within 10 s. |
| S9 | **UDP passes the E8 gate: with real QUIC streaming the probe used 0.495% of one core and lost nothing.** | Host. Calibration: 2 000 datagrams/s for 60 s → 120 022 send events, 0.65 µs of probe CPU per event (parse + `--model`). Confirmation (3 min, full §4.2 set with UDP, both sessions, a 4K video actively streaming over QUIC): UDP receive (43) avg 2 594/s, peak 9 845/s; send (42) avg 275/s, peak 1 048/s; probe CPU 0.495% of one core; 0 events and 0 buffers lost. Two 10-minute runs earlier the same day (UDP off / on) gave 1.044% / 1.195% with 0 lost, but the video was not actually streaming over QUIC then (UDP ≈ 0.6/s), so they are not the gate evidence. Those runs also measured the whole host: Session A ≈ 10 000 events/s on average (OpenKey ≈ 5 600/s, peak 32 235/s; Kernel-File Create/Cleanup/Close ≈ 1 400/s each; Write ≈ 300/s); Session B ≈ 4/s. The default buffers (min 44, max 256, 64 KB, 22 logical CPUs) lost nothing. | §7.3 / E8: **UDP stays on by default** (`network.udp = true`); D3 threshold met (≤ 2.5%, 0 lost). §4.1: buffer defaults confirmed as is. |
| S10 | **Within budget: probe CPU 0.39–0.42% of one core under a clean build plus browsing, working set 18–26 MB, nothing lost; no first launch missed the 1 s enrichment deadline; builds run ≈ 3% slower (median) with the sessions on.** | Host, full §4.2 set incl. OpenKey, OperationEnd not yet added, UDP on, both sessions, `--model`. Two 15-minute runs (clean `cargo build --workspace --release`, then normal browsing): 0.385% and 0.422% (with `--enrich`) of one core; 0 events and 0 buffers lost; Session A avg 2 708/s and 1 974/s, peaks 52 122/s and 39 251/s (OpenKey avg 1 832/s, peak 42 307/s; Kernel-File Create ≈ 200/s, peak 9 261/s; Write ≈ 190/s, peak 13 398/s; Module Load ≈ 10/s, peak 1 059/s). Enrichment: 38 first launches (153 repeats), p50 30 ms, p95 522 ms, p99 540 ms, max 540 ms; 0 over 1 s, 2 over 500 ms; signatures 19 embedded, 7 catalog, 12 unsigned. Kernel-side cost (clean builds alternating without/with the sessions, 9 pairs over two batches on a busy laptop): median per-pair slowdown 3.2%, mean 5.6% (t = 2.45; two pairs at 15–19% where the untraced build was unusually fast); the steadier second batch alone: median 2.4%, mean 4.1% (t = 1.75). Buffer growth ceiling (all Cleanups counted as Updates, every CreateKey as new, 250 B per event): 150–235 MB per hour of build + browsing. | §13: no fallback needed (CPU far below 2% / 5%, working set far below 150 MB, 0 lost). §6.3: Launch deadline stays 1 s (0 misses ≤ the 5% threshold, D3). Kernel-side cost **accepted 2026-10-02** (≈ 3% typical; the mean straddles the 5% D3 line only through noisy pairs); sub-project 8 re-measures on an idle machine. Sub-project 2: size storage from the ceiling above as an upper bound; the 1 GiB rolling buffer holds at least 4–7 hours of sustained heavy use. |

**S7 follow-up, seeding the key map (decided 2026-10-02, verified the same day).** `SystemExtendedHandleInformation` lists every handle with its kernel object address. For Key handles (type index found from a key handle of the agent's own), that address **is** Kernel-Registry's `KeyObject`/`BaseObject`. Test: a process opened `HKCU\Software` before any trace ran, then created a subkey relative to it. ETW never saw that handle opened, but the handle-table map named it (`\REGISTRY\USER\<SID>\Software`). Seeding works by duplicating each key handle into the agent (`PROCESS_DUP_HANDLE`) and calling `NtQueryKey(KeyNameInformation)`. The object addresses are visible only with `SeDebugPrivilege` enabled (LocalSystem has it; elevated admins must enable it). Host cost, all processes: 15 156 key handles, 42 ms to read the table plus 98 ms to name them; 14 139 named (93%); 955 sit in processes that cannot be opened (protected processes) and 62 failed to duplicate or query. Consequences for plan 1b:
- Order at start: start the sessions, then seed, so no handle falls between the snapshot and the first event. (Refined in rev 3, §7.4: misses re-read the whole table at most once per second, with a negative cache.)
- (Superseded in rev 3, §7.4: the map does use CloseKey, ignoring the agent's own closes, so it holds only live handles.)
- Floor (E11): an event whose key stays unresolved is emitted with the known relative name and the additive `path_unresolved` flag (§10.4), never dropped, and counted (`registry_unresolved`).

**S2, the BootId sources disagree.** In the same boot, `KUSER_SHARED_DATA.BootId` = `PROCESS_TELEMETRY_ID_INFORMATION.BootId` = the start key's high 16 bits, but the registry's `PrefetchParameters\BootId` was one lower in the VM (5 vs 6; after the reboot, 6 vs 7). On the host, where a user had signed in, all three matched. The likely reason is that the registry copy is written only once the boot is marked successful (after an interactive sign-in); the VM had none after its baseline. The mechanism was not tested further: `boot_id` includes `boot_time`, so a repeated BootId cannot merge two boots, but the agent reads BootId only from `KUSER_SHARED_DATA`. This refines 0a §4.4, which calls the two "the same counter".

**Plan 1b-2 (2026-10-05): the live test on the host** (build 26200, four elevated runs by the user; raw evidence in the git-ignored `spikes/results/1b2*`).
- **F1, CloseKey** fires only when the last handle closes (§7.4).
- **F2, Kernel-EventTracing** ({B675EC37-BDB6-4648-BC92-F3FDC74D3CA2}) logs event 14 on every enable of a provider in our session, a re-apply and a filter change included. Event 15 marks a disable, events 8 and 11 a session stop. The header carries the caller's PID and start key. The provider also logs other processes' provider activity (events 8, 9 and 29), so it must be filtered by session name (§9.1).
- **F3, the event-ID filter cannot be read back,** and ETW reports extra enable bits (§9.1). For Kernel-Process, Kernel-EventTracing showed keywords 0x850, level 255 and property 0x3C1 where we asked for 0x50, 5 and 0x80.
- **F4, counted registry names** with embedded NULs are logged whole; TDH truncates them and cannot decode such a SetValueKey (§7.5).
- **F5, address ends** for TCP and UDP (§7.3).
- **F6, the classic class:** `ExitStatus` is a signed `Int32`. Session B also logs opcode 11 (v2) and v5 opcode 39 events, which are not parsed.
- **F7, elevation:** an unelevated `StartTraceW` succeeds, but enabling a kernel provider returns error 5.
- **F8, TDH offline:** it describes manifest and MOF events from a record built by hand, without a session or elevation.
- **F9:** the two halves of a Launch arrived 14–15 µs apart (§5.2). No event of an unrequested ID reached Session A, so the event-ID filters work (§4.2). DNS-Client had 75 registered instances, each enabled by our session. No events were lost.

**Plan 1b-3a (2026-10-05): building the pipeline core** (portable code; the CI recording replayed through it):
- **B1, cost:** 0.57 µs per event in steady state, and 0.91 µs at 52,000 events/s on never-repeated addresses (§3.2). A run that rebuilt the pipeline each time measured 5.7 µs, dominated by start-up and idle ticks.
- **B2, an O(n) trap:** evicting one entry per insert from a full map scans the whole map. Every bounded map evicts an eighth at once instead, and time-bounded sets are queues ordered by time. The independent review found the same trap in the seeder's address history (24–53 µs per event before the fix).
- **B3, stream time must advance per event:** applied only after a whole released batch, a confirm window let a later Cleanup run before an earlier rename stood, so the Update carried the old name (§3.2).
- **B4, a failure "before its event"** happens only when the operation itself arrives late: an OperationEnd is always logged after its operation.
- **B5, the CI recording resolves end to end with no seeding:** every registry path through the actor's own absolute opens, every file actor, and the observer (running before the sessions started) through the rundown.

**Plan 1b-3c (2026-10-06): deletes, the driver and the live test** (verified on the host, build 26200, unelevated and in five elevated probe runs and two test runs; and on the CI runner, 26100):
- **F1, undeletes gave false Deletes:** every one of five undelete cases (the disposition set, then cleared, through `FileDispositionInformation` and `FileDispositionInformationEx`, on one handle or two) produced a Delete under 1b-3a's rule, and setting it twice produced two. `DeletePath` (26) fires only on a set; `SetDelete` (18) fires on both, with `ExtraInformation` 1 or 0.
- **F2, `NameDelete` (11) cannot mark a delete:** for ordinary deletes it comes from the System process 0.3–1.2 s later, at the file's final close; a hard-link delete gives none; renames give it at once. It needs the FILENAME keyword, which stays off.
- **F3, the Cleanup outcome:** the Cleanup's OperationEnd carries the file system's `FILE_CLEANUP_*` outcome on NTFS, FAT32 and exFAT, at once and from the deleting process; an SMB share reports 0. `FileDispositionInformationEx` is refused on FAT, exFAT and SMB.
- **F4, a POSIX delete while another handle is open** reports `0x24` at the deleter's Cleanup and `0x4` at the last one.
- **F5, `FileKey` is reused** for a new file within seconds of a delete, so state keyed by it is dropped when the file goes, and the POSIX match also compares the path.
- **F6, host rates over 60 s:** `NameDelete` 2.4/s, `DeletePath` and `SetDelete` 0.7/s each.
- **F7, 1b-3b's symbolic-link test leaked its volatile test key** on every run (`RegDeleteTreeW` follows a link instead of deleting it), and a reused PID then failed the test. The link is now deleted through its own handle.
- **F8, key names keep their hive's case on the runner too:** the CI runner's `HKU\<SID>\SOFTWARE` is upper case, which only a case-sensitive test noticed; paths are compared ignoring case (§5.5).

**Plan 1b-4a (2026-10-12): the runnable agent** (verified on the host, build 26200, unelevated, in one elevated test run and a 103-minute run of normal use; and on the CI runner, 26100):
- **F1, `file.op_end` off left OperationEnd enabled:** only the pipeline's rule changed, and the callback still waited for every Cleanup's outcome, so with the fallback applied every Cleanup would have been counted unpaired. Session A now leaves out 24 and `OP_END`, and the callback pairs nothing (§4.2).
- **F2, NTFS protects an explicit DACL given at creation:** a directory created with a security descriptor reads back with its DACL protected, even without the `P` flag. An inheriting directory is what a plain create makes (its owner then set), so that is how the test builds the case the check must refuse.
- **F3, the CI runner's `%TEMP%` is an 8.3 path** (`RUNNER~1`); the agent reports paths in their long form (§7.2), so the binary test's actor works under the long path.
- **F4, the host run** (103 minutes, normal use, `C:\ProgramData\Atlas`): 103 reports, chained without gaps; nothing lost of any kind; both unpaired-Cleanup parts 0; 447,287 records (150 MB); no invalid records or corrupt segments; the clean stop took 1.0 s. CPU averaged 10.1% of one core: 3–4% in quiet minutes, 40–70% in the busiest, which were also those with the most file activity (`housekeeping.file_op_failed` at 40,000–65,000 a minute against about 8,000 when quiet). The working set grew from 122 to 200 MB and then held, with no cache or map evictions. Over the §13 budget (§13).
- **F5, on the CI runner:** the binary-level test wrote 851 events and two reports with nothing lost, and stopped in 0.9 s.

**Plan 1b-3b (2026-10-06): building the Windows services** (verified on the host, unelevated and in four elevated runs):
- **F1, `GetLongPathNameW` cannot expand NT paths:** it rejects `\\?\GLOBALROOT\Device\…` (`ERROR_INVALID_NAME`) and costs 1.55 ms for a path with 7 short components. Per-component `NtQueryDirectoryFile` takes about 54 µs per short component (§7.2).
- **F2, a handle can change between the table read and the duplicate;** names are verified by a second read (§7.4).
- **F3, which name queries block:** `FileFsDeviceInformation` never does; `GetFinalPathNameByHandleW` does behind a pending synchronous operation, and `CancelSynchronousIo` does not free it. The host's start-up pass met one such handle in each of two runs.
- **F4, kernel key names keep their case;** 96 of the host's key handles were `\Registry\…`.
- **F5, PID 4 cannot be opened unelevated;** its creation time comes from `SystemProcessInformation` (§6.1).
- **F6, a dead counter:** the pipeline's `seeder_deferred` was never incremented and is removed.
- **F7, an upper-case `\DEVICE\`** was not recognised as a device path; fixed.
- **Elevated, on the host:** the start-up pass named 10,111–10,158 key handles in 205–363 ms and 3,382–3,428 disk files in 0.5–1.0 s. A read of `HKLM\SAM\SAM\Domains\Account` succeeded only with backup semantics.

**Plan 1b-4a-p1 (2026-10-15): the profiling step's first fix** (the host, build 26200; the CI runner, 26100):
- **F1, the method:** a WPR CPU trace (sampling and context switches, with stacks) of the release agent, built with line tables, during 30 s of quiet, 2 minutes of a fixed synthetic load (1,000 failed opens, 100 file cycles, 300 registry operations, 5 launches of fresh binary copies and 5 DNS lookups per second) and 5 minutes of normal use; each agent thread's CPU at every phase boundary (thread descriptions and times); each session's events per second from the `Event Tracing for Windows Session` performance counters. `xperf` could not read the trace (`0x80070032`); Microsoft's TraceProcessor library could.
- **F2, where the CPU went** (normal use, 14,480 events/s, 19.0% of one core): hash workers 12.6%, pipeline 4.0%, seeder 1.1%, Session A's callback 0.9% (about 0.6 µs per event, so the callback was not the cause), the buffer writer 0.3%. 55% of the hash workers' time was inside `WinVerifyTrust`.
- **F3, the cause:** the System process sets `FileBasicInformation` on the DLLs that starting processes load (about 1,300 SetAttributes events on module files in the five minutes; over the whole run 2,006, `KERNEL32.DLL` alone 85 times). Each one invalidated the file's cached hash, so the next load paid a full SHA-256 and signature check (11 ms on average in the replay below, 15–80 ms for the system DLLs probed) instead of a cache hit (about 0.1 ms). Replayed through the same code with one cache, the phase's 29,476 module loads cost 7.5 s against the 37 s spent live, and the agent's own SHA-256 had hashed about four times the bytes of its distinct files.
- **F4, after the fix** (the same script): normal use 7.9% of one core at 14,161 events/s (hash workers 3.6%, pipeline 2.0%, seeder 0.8%, callback 0.5%), 5.6 ms of CPU per 1,000 events against 13.1; the synthetic load 12.9% against 17.6%; hash CPU per module load 0.46 ms against 1.28. What remains of the hash workers' time is mostly first-time checks (668 distinct module files in the five minutes).
- **F5, the thread listing's cost:** listing the threads takes a snapshot of every thread in the system, 45 ms on the host; at every 5 s check it cost 0.86% of one core, so threads are listed only for periodic reports (about 0.08%).
- **F6, a test bug found on the CI runner:** the live test read a consumer's count before closing it, while a stopped session's consumer still delivers the rest of its buffers until `close`; both counts are now read after `close`.
- **F7, the working set:** about 92–122 MB private in both runs; not changed by the fix, profiled next.
- **F8, the disk:** a third trace run got no trace: WPR stopped recording on its own with 1.6 GB left on the drive. The trace script now refuses to start below 16 GB free.
- **F9, launches at start-up can miss their hash:** on the CI runner the agent live test's `cmd.exe` launch went out without its hash and signature in 2 of 9 runs on the same code (0 in the 33 runs before this plan). The live test's notes now record the enrichment counters: in four more runs of the same code, 0 errors every time and 0, 74, 50 and 0 enrichment misses (results past the 1 s deadline). So the hash workers sometimes fall over a second behind early in a run, when every file is checked for the first time (10–80 ms each, two workers), and a launch then goes out without its hash (the late result is cached for the next event on that file). This plan's fix only lowers that work; why it never showed before is not known (runner load; the earlier runs recorded no miss counts).
- **F10, the final code** (Task 3's script, the build branch): the synthetic load 11.4% of one core (hash workers 5.9%, pipeline 3.1%, seeder 1.1%), against F4's 12.9%, the health thread now 0.05% against 0.85% (F5's listing change); quiet 3.3%. The normal use was lighter than F4's (6,521 events/s and 159 launches against 14,161 and 1,199), so its 4.7% is not compared with F4's 7.9%. All ten reports carried both sessions' received counts and a thread line, the final report too; nothing was lost of any kind; the clean stop took 1.5 s.

**Plan 1b-4a-p2 (2026-10-15 to 2026-10-27): the rest of the profiling step** (the host, build 26200; the CI runner, 26100; the D6 notes have the details):
- **F1, the seeder's yield:** after start-up, on-miss seeding spent its whole budget (600 ms per 60 s) every minute, 16–18 table reads a minute, 68% of it inside the kernel's `ExpSnapShotHandleTables`, and named about 20 handles in the 9 minutes after start against about 1,500 dropped file events and 180 unresolved registry events (R2).
- **F2, the pipeline:** in a quiet minute half its time was `tick`, 29% the 10 ms loop's sleep (a waitable timer created per sleep: 18 µs per wake, 0.17% of one core idle); under load, allocation about 25%, the ordering stage 16%, worker wakes about 10%. Live it costs about 1.9 µs per event against the benchmark's 0.58: the benchmark has no real lookups, worker wakes, sink or tracing (R3).
- **F3, a worker wake** (an unelevated probe, 2,000 jobs 5 ms apart): handing a job to a parked worker costs about 22 µs of CPU, 6–7 µs for the sender and 15–16 µs for the worker's wake and park; at the synthetic load's 622 jobs a second, about 1.4% of one core, most of them invalidations (R3a).
- **F4, the completion stage holds the line:** it emits strictly in order, so one event waiting on a longer deadline holds every later one (R4).
- **F5, the kernel's own signature verdict** (the MOF image-load event's `SignatureLevel` and `SignatureType`) cannot replace `WinVerifyTrust`: it gives no signer's name.
- **F6, the working set** (the first host run of the new build, with R6's `sizes=` line): std's bounded channels made the sink (about 45 MB) and the kernel queue (about 11.5 MB) resident from start-up, and the ordering stage's slots grew to 131,072 after the synthetic load and stayed. With R6b the working set went from 107–151 MB to 43–75 MB, and no cap needed changing.
- **F7, power plans and quality of service:** the laptop's vendor tool switches between its Silent and Turbo plans by itself; the replay benchmark ran 1.7 times slower on battery with Silent than on AC. F10 above and the final pair below ran on AC with Silent. In the first pair, Windows ran the new build's whole process at its Low quality of service (EcoQoS) for the whole run, by its own heuristics (the old build's run mostly at High): on the Silent plan its threads then waited for one of a few slow cores, each hash worker ready but not running for 30.5 s of a 40 s span under the synthetic load, while Defender scanned each fresh binary copy; 3,471 enrichment misses and 143 Launches without a hash followed. Hence R8, and the trace script now gives every build high QoS from outside.
- **F8, the final pair** (both builds at high QoS for the whole run): see §13. The old build's quiet and normal phases received 17,000–25,000 events/s of background activity it filtered out (11–13 emitted a second), so its normal use does not compare.
- **F9, not chased:** in both of the new build's runs that day, the System process set the attributes of the same 28 system files (`ntdll.dll`, `kernel32.dll`, the `.nls` tables, the volume root) at every launch, about 12,000–13,600 times in the synthetic load, against 430–530 in the old build's runs. The new build always ran second, after the user's normal use, and its first host run showed 210, so the order is as likely a cause as the build; they cost about 2 µs each. In F11's pair the merged build, again second, saw 268: not the build.
- **F11, the merged code** (Task 14's script on `main`, 2026-10-27; both at high QoS, on AC with Silent; the quiet phases at 2,073 and 2,071 events/s, the synthetic at 17,509 and 17,295): quiet 3.07% → 1.06% of one core (the seeder 1.6% → 0, the pipeline 0.71% → 0.25%); the synthetic load 13.6% → 10.1% (hash workers 7.5% and 7.1%, pipeline 3.2% → 2.1%, seeder 1.1% → 0), with 34 and 3 enrichment misses and 3 and 0 Launches without a hash; the working set 105–132 MB → 43–58 MB, the `sizes=` line's queues empty between reports. The new build's normal phase was much lighter (108 module loads against 962), so it does not compare.
- **F10, SetAttributes kept** (R5): Windows' SMB server (`srv2.sys`) works in the System process, so a remote client's changes on this machine's shares also show as PID 4; a filter on PID 4 would hide their timestomping.

**Plan 1b-4a-p3 (2026-10-31 to 2026-11-04): the file map's memory** (the host, build 26200; the p3 notes have the details):
- **F1, the hour run:** 74.7 minutes of normal use: CPU 1.59% of one core, nothing lost, both unpaired-Cleanup parts 0, 109 enrichment misses in one busy minute; the working set 51 → 281 MB.
- **F2, where the memory went:** in the `sizes=` lines only the file map grew, 3,000–5,000 entries a minute, quiet minutes included, to its 262,144 cap; each jump in the working set was one doubling of its table (229k → 458k slots: +67 MB).
- **F3, what it held** (a probe build, never merged; 30 minutes with `du` running throughout): 204,526 of 231,340 entries were files Git Bash's `du` had looked at, 99.99% past their Cleanup with no Close; the working set reached 312 MB. Windows sends such a Close late or not for a long time (12,000 came at once in one minute); the agent's own hash reads linger the same way. Close (14) reaches the pipeline: nothing is lost.
- **F4, what reaches a FileObject past its Cleanup** (the synthetic load and five minutes of normal use): no SetAttributes, Rename or SetDelete (41,102 SetAttributes, the System process's bursts included, hit open handles); the Cleanup's outcomes, all within 100 ms; 2,246 late writes, 99.6% within 60 s; Closes, 98% within 100 ms.
- **F5, provisional entries:** a write on a FileObject never seen opened made one, about 400–600 a minute (17.5k in 30 minutes), none ever cleaned up or closed; with on-miss seeding off nothing names them after the start-up pass.
- **F6, H1 on the host** (`run-p3-host.ps1`: the agent, then `du -s` over the same folder for 10 minutes, then 3 quiet minutes): the file map 4.6k → 9.6k entries and the working set at most 70 MB; the remaining growth was F5's.
- **F7, H1 and H2 on the host** (the same script): the file map 4,485 → 4,511 entries, at most 71 MB, `cleaned_fos` 2.3k–4.9k during the walk; nothing lost.
- **F8, tooling:** Windows PowerShell 5.1's `Start-Process` does not quote arguments (the first host try walked nothing); the agent's log rolls over at UTC midnight; a revert whose test filter matches no test now fails the check.
- **F9, the reviewed code on the host** (the same script, 2026-11-02, AC power, the Turbo plan): the file map 4,512–4,873 entries through the 13 minutes, `cleaned_fos` 4.0k–8.4k during the walk and under 50 after it, `retiring_fos` at most 1,177, the working set 43 → 65 MB at most; nothing lost, both unpaired-Cleanup parts 0, no late outcome.
- **F10, the hour run again** (Task 4, `feat/1b-4a-p3`'s release build, 2026-11-04, 70.6 minutes of normal use, AC power, the Silent plan): the working set 47 MB at the first report, 63.6 MB at most, with no upward trend; CPU 0.97% of one core (per-minute p10 / p50 / p90 / max 0.44 / 0.70 / 1.53 / 5.84%); nothing lost, both unpaired-Cleanup parts 0, no enrichment miss, no file map eviction; the file map 3,620–5,043 entries, `cleaned_fos` at most 465, `retiring_fos` at most 1,615. It was a lighter hour than F1 (392k sensor events a minute against 584k; 48,503 records against 134,276), so the lower CPU is no evidence of a CPU gain and F1's 1.59% stays the heavier hour's figure. F9 is the file map's figure under a `du` walk.
- **F11, a launch without its hash, again** (CI on PR #35's head, 2026-11-04): `agent-live` failed once on `launch_sha256` and `launch_signature_valid`, with 79 enrichment misses in a run of 711 events, and passed twice on the same commit with 2 misses each. The signature is plan 1b-4a-p1's F9, which the Launch lane (plan 1b-4a-p2, R4) lowered but did not remove. The live test failed in 1 of 9 runs on this plan's code against 0 of 9 sampled before it, too few to compare; the two highest miss counts, 79 and 32, are both on this plan's code, and the highest before it is 2. This plan's code changes no hash, enrichment or Launch line, so no link is known, but none is ruled out. F10's hour had no miss, so it seems to need a cold start on a busy machine. The user merged the build and took the question to the 1b-4b brainstorm.

**Plan 1b-4a-p4 (2026-11-04 to 2026-11-05): a launch without its hash** (a probe build on the CI runner, 4 vCPUs, under a load generator, on debug and release builds; the host; the p4 notes have the details):
- **P1, two causes, under heavy overload:** starvation (below normal, a hash took about 4,700 ms of wall time for about 19 ms of CPU, and jobs waited a median of 10–14 s; at normal, under 20 ms) and the deadline clock (§16; at normal, 1,905 of 1,980 late Launches were on the pipeline's side).
- **P2, the live test's Launch, at 2–8 times the real failure's load:** its hash was missing in 13 of 24 runs with the workers below normal, 0 of 56 at normal, 1 of 24 at normal with a cap of 2,000 events a tick, and 2 of 32 with a dedicated normal-priority Launch worker and modules below normal.
- **P3:** with the Launch worker, module hashes stop on a busy machine: 288 finished, median 13.7 s, against 5,751, median 9 ms, with all workers at normal.
- **P4:** the tick cap showed no benefit: on release builds no pass took over 50 ms in the light-load runs. 1–3 Launches in about 400 per cell still missed on the pipeline's side; that is not reconciled with P9's lower rate under a heavier load.
- **P5:** this spec gave no measured reason for below normal.
- **P6, the seeder starves the same way:** with all CPUs busy `seeded_file_handle_update` failed in 22 of 32 runs (0 of 32 with light load).
- **P7, `enrichment_misses` also counts what is pending at stop:** a quiet run reported 61 with no late reply; two launches came at the very end.
- **P8, the seeder at normal priority:** the seeded check failed in 10 of 16 runs below normal and 0 of 16 at normal, and the start-up pass fell from 12 s to over 30 s (eight runs reached the test's 30 s wait) to 0.26–0.75 s. A table read that fails is not settled by this.
- **P9, the deadline clock:** under overload (about 1.2M events), 2 of 3,109 Launches missed on the pipeline's side on a release build, against 1,639 of 4,363 on a debug build (about 2.5M events), whose pipeline cannot keep up.
- **P10:** `no_queue_drops` failed in 2 of 24 runs below normal and 0 of 56 at normal.
- **P11, the check can fail:** putting the call back on the hash workers, the seeder or the namer failed `the_workers_run_at_normal_priority` and no other of the 52 checks.
- **P12, `agent-live`'s tests at normal priority, no load added** (8 fresh VMs, 2 passes each): the live and the binary test each passed 16 of 16. One pass reached the real failure's scale (257,826 events against 228k): 3 misses, and its Launch kept its hash. One light pass had 63 misses, not explained. Misses remain at normal priority.
- **P13, the host run** (§13; no agent, then below normal and normal in the order B N B N N B N B, then no agent; 90 s each, with all 22 CPUs busy and a cold hash for each launch): another program's work 743,507 chunks with no agent, -0.63% below normal, -0.59% at normal (between the builds p = 0.91, and a 95% interval of about ±0.8%). At normal its chunks over 50 ms (54 → 85) and its p99.99 (42.8 → 56.8 ms) were higher in all 4 adjacent pairs, but p = 0.09 and 0.06, and the two no-agent runs had 52 and 80 chunks, 43 and 55 ms. ETW session and kernel and user queue loss 0 on both builds in all 18 reports (10.7M and 11.3M sensor events). Enrichment misses 10,323, 4,061, 2,647 and 1,958 below normal, 8,958 of them in reports that did not end at stop, and 0 in all 9 reports at normal; service queue drops 1,592 in one run below normal. Launches and module loads are one counter, so how many were Launches is not known.
- **The stalls in P13:** three reports, two in one run at normal and one in one run below normal, had about 20,000 late arrivals each, about the 750 ms hold at this load; every other report had at most 326. Only those three had `actor_dropped` (Process: 10, 11 and 11) and `launch_join_miss` (10, 32 and 22). A classic half whose process is gone when its join window ends is dropped, one of each; a Kernel-Process half that then goes out alone is a second join miss. The counts fit that exactly (10 + 32 = 2 × 21, 22 = 2 × 11), which would be about 32 of 3,600 Launches without their command line and user. That is inferred: each run's buffer was wiped. Why delivery stalled is not known.
- **P14, the same signal on the CI runner** (the probes' reports, which hold late arrivals but not `actor_dropped`): 1,000 late arrivals or more in 0 of 24 runs below normal and 0 of 112 at normal at the same loads (at most 64), and the live test's Launch kept its command line in all of them. 7 of 8 overload runs on a debug build did stall, on a pipeline that cannot keep up (P9), and one of 32 with the Launch worker. These runs last about 7 s, so nothing here shows that a stall depends on the workers' priority, or that it does not.
- **Not shown:** the real failure was not reproduced, so starvation is its likely cause, not a proven one, and 0 of 56 is not never. Normal priority's cost was measured on one laptop, on one plan, against one synthetic program; ETW loss with the workers flat out on few CPUs was not measured.

## 16. Known Limitations

- **No boot-time coverage:** events before the agent starts (early boot, or while the service is stopped) are not captured. An AutoLogger session is sub-project 8.
- **DNS bypassing the Windows client** (browser DoH, custom resolvers) produces no DNS events (0a §5.8). UDP flows (on by default) still show the traffic.
- **DNS events come from a user-mode provider:** a process can forge them (under its own PID only) or suppress its own by patching `EtwEventWrite`.
- **Registry key rename** is invisible in v1: no event carries the new name (S7).
- **Registry value data is read after the event** (§7.5): within about 0.1–0.3 s on the fast path, about 1 s otherwise. A value changed in that window is reported in its new state (type and length checks catch many cases) or as unavailable. An attacker can set a value and replace it at once. Values with types above `REG_QWORD` are emitted without data (`raw_type`, §7.5).
- **A lost CreateKey/OpenKey (or file Create)** leaves a stale map entry. When the address is reused, the stale name can be attached to the new handle: a wrong path, not an unresolved one. The Sensor Health loss counters flag the affected interval.
- **Slow file operations:** a rename that fails after the failure-confirm window is reported as having happened (counted as `file_op_late_failure`).
- **Deletes on SMB shares** report no Cleanup outcome: the first Cleanup of any handle to a file with a delete request outstanding stands for the Delete, so a disposition cleared after that Cleanup still gives one, and the time is that Cleanup's (`file_delete_outcome_unknown`). ReFS is untested and, if it reports no outcome, takes the same path.
- **A Cleanup and its outcome delivered far apart** (more than 1 s, or with another operation on the thread's `Irp` in between) are not paired: the delete is missed and counted (`file_cleanup_unpaired`).
- **A file replaced by a rename** (`MoveFileEx` with `MOVEFILE_REPLACE_EXISTING`) gives no Delete for the replaced target: no Cleanup of a handle to it removes the name.
- **Unresolvable handles:** handles in processes the agent cannot open (protected processes), and name queries that block, stay unnamed after seeding (§7.4). Their registry events carry `path_unresolved`; their file writes are counted, not emitted.
- **Hive export** (`reg save HKLM\SAM`) has an ETW event but no schema class yet: a later additive class.
- **An open is not a read:** watchlist `Open` events show access intent. 8.3 names are expanded before matching (§7.2); a name that cannot be expanded (e.g. a file deleted at once) is matched as logged.
- **Network byte counts** are absent: Kernel-Network's Disconnect `size` is not a byte total (S5; checked on loopback only).
- **Self-deleting binaries** may be unhashable; **a binary swapped on disk** between launch and hashing is hashed as the replacement.
- **Work done on the agent's behalf** by other processes (CryptSvc catalog lookups) appears as their activity.
- **Argument spoofing:** a process created suspended whose command line is rewritten before it runs shows the original (fake) command line. The kernel driver (sub-project 6) does not fix this either; detection relies on the behaviour that follows.
- **8.3 expansion** (plan 1b-3b) happens about 1 s after the event. A directory swapped within that window resolves to the new one's long name. Paths on network redirectors are not expanded. A directory whose listing stalls (a Cloud Files placeholder, a symbolic link to a share) holds the expander lane: events waiting for an expansion go out at their deadline with the logged path, and a watchlist pattern then matches only the logged form.
- **File reads for hashing have no timeout:** a stalled read holds one of the two hash workers.
- **A Launch can still go out without its hash and signature:** the deadline stays 1 s (§6.3), a late result only helps the next event on that file, and a load an attacker makes can use up the 1 s. Normal priority made this rare, not impossible (§15.3, P2). `enrichment_misses` counts it, with module loads and with what is pending at stop.
- **The enrichment deadline starts before its request is sent** (plan 1b-4a-p4): a deadline runs from the clock value of the pass (a late event processed in `push`, from the last pass's), and the requests go out after the pass. A Launch processed late in a long pass has used up part of its 1 s, and a pass over 1 s leaves it none. On a release build this took 2 of 3,109 Launches under overload (§15.3, P9; P4 is not reconciled with that).
- **A stall in Session A's delivery longer than the 750 ms hold** costs Launches their classic half (§5.2): counted in `actor_dropped` and `launch_join_miss`, and seen with every CPU busy on either priority (§15.3, P13). Why it stalls is not known.
- **A hole in a session's stream** (plan 1b-4b-1): between a stop and the restart (in the probe, medians about 6–19 ms on Session A and 116–250 ms on Session B, at most 618 ms), while Session B's flag is cleared (up to 5 s, sooner after its `DCEnd`s), or while a provider is off (up to 5 s), events are lost. The rundown and the start-up pass name what is still running or open afterwards; a process that starts and exits inside the hole, or a file opened, written and closed inside it, is not seen. Events do not wait for a pass asked within a minute of another of its kind (R1), so a second stop within a minute (or one within a minute of the agent's start) is enough: until that pass is applied, an event on a handle opened in that hole is dropped (file) or unresolved (registry) as before plan 1b-4b-1. The pass then names the handle, so later events on it resolve; but writes made before it are not remembered (no provisional entry, H2), so the handle's Update is lost, uncounted, unless it is written again after the pass (R5). The restart counters show each stop. Losses counted after the last query before an external stop are not known.
- **Stuck name queries stop file passes:** while 2 helpers are stuck (§7.4), file seeding is paused, so an attacker who wedges two can make every later file pass name nothing; Sensor Health shows the stuck helpers.
- **64-bit Windows only:** the structure offsets the services read are the x64 layouts.
- **An admin attacker can blind ETW.** This sub-project detects and reports it (§9); resisting it is sub-project 8, and the driver (sub-project 6) adds an independent sensor.

## 17. Review Log

**Revision 1 → 2 (2026-10-01), after an independent review.** Main changes:
- Ordering stage moved **before** the stateful pipeline; completion stage after it (§3.2). This corrects approved Section 1.
- E11 (unresolvable-actor policy) decided by the user; lookup-at-timestamp and built-in identities (§5.3).
- One uid formula across all paths (§5.2); defined time base (§3.3).
- Session B uses the legacy flag on all builds (§4.1); user-mode provider queue and rate limit (§4.4).
- Security: install path and data-directory ACL checks (§11.1); hash cache keyed on USN (§6.3).
- Gap markers are Sensor Health events (§8.1, §9.3); rolling retention while there is no transport (§8.4); disk-full behaviour (§8.3).
- Spike S10 (file/TCP volume) and the §13 fallback order; runtime manifest-prefix check (§4.3).
- Smaller fixes: registry path handling, watchlist matching, File Update edge cases, canaries, signature error mapping, CI fuzz wiring, single-instance mutex, recovery backoff, DoD definitions, DNS 9501, integrity −28672, buffer counts.

**Revision 2 → 3 (2026-10-02), after the spikes (§15.3).** The results and the user's decisions during the spikes are folded into the design:
- Decisions E12 (registry value read after the event), E13 (handle-table seeding of the file and key maps, `path_unresolved` floor), E14 (process-launch canary); E8's gate passed.
- §4.2: exact keyword masks; `OP_END`/24 and `OpenKey`/2 added; DNS on the Operational keyword only.
- §5: start key formula settled; failure handling by `Status` (registry) and the OperationEnd join (files); rename, overwrite and delete-on-close mappings.
- §6.1: BootId from `KUSER_SHARED_DATA` (checked against telemetry), `boot_time` from the System process.
- New §7.4 (key map, seeding) and §7.5 (value reads); §7.2 8.3 expansion; §7.3 UDP on, byte counts absent.
- New counters (§9.3); §10.4 registry schema fields; tests (§12) and DoD (§14) cover the new mechanisms; §13 records the measurements; §16 updated.
- **After an independent review of the first draft** (1 blocker, 12 major, 9 minor):
  - E12's read was really about 1 s after the write, not "right after". The user re-decided: a fast path in Session A's callback (§7.5).
  - Seeder snapshots apply in stream-time order, with a negative cache, no-access duplicates, cancelled stuck queries and a CPU budget (§7.4).
  - Provisional file entries keep Updates on seeded handles, and a confirmed rename updates the map (§7.1).
  - OperationEnd handling is now failure-only with a stream-time confirm window covering Create, Delete and Rename (§5.5).
  - The key map stores parent links and uses CloseKey (§4.2, §7.4).
  - Value-read flags and checks are defined, and the read is hardened (§7.5).
  - 8.3 expansion runs on a worker (§7.2). Self-filtering moves to emission and covers the canary child (§5.5, §9.2).
  - Per-reason deadlines and the stage protocol are defined (§3.2); counters, fallbacks and limitations are completed.

**Plan 1b-1 clarifications (2026-10-04).** Applied to §8.1–8.5, §10, §10.2, §10.3 and §11.1: the segment header `ATLSEG01`; a new segment at every writer open; the writer's `append` / `tick` API and its ownership by one thread; the overflow mechanics, including segments that cannot be deleted; the reader's corruption rule; the cursor file inside `buffer\`; no OCSF exporter exists yet; non-empty `log_name` / `log_provider`; Sensor Health's extension uid (500) and counter semantics (D1, D2).

**Plan 1b-2 clarifications (2026-10-05).** Applied to §3.1, §4.1, §4.3, §5.5, §7.3, §7.4, §7.5, §9.1, §12.2, §12.3 and §15.3:
- the crate boundary (parsing and session primitives in `atlas-etw`; the callback's logic in the agent);
- the versions parsed, and the layout table checked against the installed manifests and MOF class;
- the version check reads only the installed description, and accepts a prefix or an equal layout;
- counted registry names with embedded NULs;
- CloseKey on the last handle;
- the address ends;
- the provider check compares bits as a subset (the filter cannot be read back), with Kernel-EventTracing as the candidate for 1b-4;
- stale session handles;
- OperationEnd failures are error severity, not `!NT_SUCCESS`;
- text replay fixtures recorded by CI's `etw-live` job;
- tier 3 split by crate, with test sessions named `Atlas-Test-*`.

**Plan 1b-3a clarifications (2026-10-05).** Applied to §3.2, §5.2–§5.5, §6.2, §7.1–§7.5, §10.3, §11.2, §11.4, §12.2 and §15.3 (numbers as in the plan):
1. plan 1b-3 is split into 1b-3a (portable pipeline) and 1b-3b (Windows services);
2. one pipeline thread, with stream time advancing per released event;
3. the Windows boundary: `Lookups`, and `Request`/`Reply`;
4. 8.3 expansion in every emitted file path;
5. the full-pipeline replay;
6. bounds: batch eviction, time-ordered sets, two safety caps that clear at once, sweeps once a second;
7. unknown file handles: SetAttributes dropped, a Rename's unknown source left empty;
8. the lower port as the server for a TCP Close of unknown direction;
9. DNS answers in neither form kept with type 0;
10. Idle's synthetic start key;
11. strings cut to the schema's limits;
12. two Sensor Health counters;
13. a Launch seen only through its classic half;
14. `file.op_end` off;
15. watchlist coalescing, and the late-failure window;
16. key address reuse orphans old children;
17. snapshot coverage and absent addresses;
18. the conservative reuse rule;
19. seeding on start and on miss;
20. late arrivals measured against stream time;
21. a clean stop drops what a deadline would;
22. a process found live is cached from that event's time;
23. a classic half after the join window;
24. the Value Set floor;
25. request bookkeeping freed when the event leaves;
26. lossy key names (a known limitation).

**Plan 1b-3b clarifications (2026-10-06).** Applied to §3.2, §5.3, §6.1, §6.3, §7.2, §7.4, §7.5, §10.3, §12.3, §15.3 and §16:
1. plan 1b is six plans; 1b-3c is the minimal driver and the agent-level live test;
2. keys are named with `ObjectNameInformation` on no-access duplicates;
3. 8.3 expansion per short component, on its own lane, with an invalidated cache;
4. seeding: one answer per address, owners, verification by a second read, pausing, the budget;
5. boot time from `SystemProcessInformation`;
6. `device.json`;
7. hashes and signatures: one handle, no caching while a writer is open, the SHA-1 catalog fallback, the `Invalid` mapping;
8. account names on a helper thread;
9. the device map keeps only `\Device\…` targets;
10. value reads of any size;
11. service lanes;
12. `housekeeping.service_queue_drops`;
13. the `agent-live` CI job;
14. known limitations of expansion and hashing;
15. 64-bit Windows only.

**Plan 1b-3c clarifications (2026-10-06).** Applied to §3.2, §4.2, §5.1, §5.5, §7.1, §10.3, §11.4, §12.1, §12.3, §15.3 and §16:
1. the driver: a portable loop every 10 ms, the anchor every 60 s, the end when the queues close;
2. a File Delete comes from the Cleanup outcome, its actor from the request; undeletes give none;
3. Session A enables Kernel-File 18 `SetDelete`;
4. the callback passes on the Cleanup outcomes that report a delete;
5. one Delete for a POSIX delete reported twice;
6. the request stands for the Delete where the outcome is unknown, counted as `quality.file_delete_outcome_unknown`;
7. the clean stop's order;
8. the agent-level live test, and `atlas-etw`'s checks of the outcomes; the delete rules are covered by scenario tests and the replay of the CI recording, not by a property test;
9. known limitations: SMB and ReFS, a file replaced by a rename, a Cleanup and its outcome delivered far apart; the delete-on-close limitation is gone;
10. the path from the request's `DeletePath`; a delete request's successful OperationEnd passed on; pairing by the next operation on the `Irp`, within 1 s, in either delivery order; `quality.file_cleanup_unpaired`; a delete-on-close clear keeps another handle's disposition; the driver's control channel (review, Review Log of plan 1b-3c).

**Plan 1b-4a clarifications (2026-10-12).** Applied to §3.2, §4.2, §9.1, §9.3, §10.3, §11.1–§11.4, §12.3, §13 and §15.3:
1. plan 1b-4 is split in three: 1b-4a, a runnable agent; 1b-4b, blinding detection; 1b-4c, the service and acceptance;
2. the sink: a bounded channel to the writer thread, never blocking, its drops in `loss.buffer_backlog_drops`;
3. thread [7] starts as the health thread: snapshots every 5 s, a report every 60 s, early on a loss, and at the clean stop;
4. how a report is made: differences of snapshots, wrapping session counters, absent sources carried over, the buffer's figures filled in by the writer, chained intervals;
5. the two unpaired-Cleanup parts in the diagnostic log; two counters not measured yet;
6. `file.op_end` off leaves 24 and `OP_END` out of Session A, and the callback pairs no Cleanup;
7. the data directory created or verified by `run`, through one handle, deny entries accepted, files inside covered by the directory's DACL;
8. `agent.toml`: unknown keys refused, per-class enable deferred; errors on the console and in the log until the service exists;
9. `run`'s options, stop signals and exit codes; `dump`'s format, cursor, classes and summary;
10. the start and clean-stop order, and the diagnostic log's files;
11. the binary-level test in `agent-live`;
12. the host run's figures, over the §13 budget, and the profiling that comes before 1b-4b.

**Plan 1b-4a review fixes (2026-10-13).** The plan's independent review found two major and six minor issues; each fix has a test, and each test was checked by reverting the fix. Applied to §3.2, §9.3, §11.1, §11.3, §11.4 and §12.3:
1. the single-instance lock is a private namespace bounded by the Administrators SID, not `Global\Atlas-Agent`, which any user could take first;
2. a panicked pipeline thread no longer panics `run`: the final report (without the pipeline's counters) and the flush still happen, and `run` exits 2;
3. the writer fills `loss.buffer_backlog_drops`, so a report counts the drops of the events queued ahead of it, the final drain's included;
4. the folders above the data directory are checked, so a user cannot swap one;
5. a bad watchlist pattern is refused when `agent.toml` is read, naming its key;
6. the console handler is installed before the sessions start;
7. a dead buffer writer thread stops `run` (exit 2), and closing the buffer reports its panic instead of panicking;
8. tests that could not catch their bug or would hang were fixed; the binary test's new check against the writer's count found that the `records=` logged at stop missed the last write's records (the buffer's `close` now returns its final counts).

**Plan 1b-4a-p1 clarifications (2026-10-15).** The profiling step's first fix (decision log, 2026-10-15). Applied to §6.3, §7.2, §9.3, §10.3, §13 and §15.3:
1. a SetAttributes no longer invalidates the hash and 8.3 caches; Update, Rename and Delete still do;
2. Sensor Health's new `throughput` group counts the events each session delivered;
3. the diagnostic log gives each thread's CPU per periodic report.

**Plan 1b-4a-p1 review fixes (2026-10-15).** The plan's independent review found one major and seven minor issues; each fix has a test checked by reverting it. Applied to §9.3:
1. each session's callback counters are the agent's and are handed to every consumer it starts, so a restarted session (plan 1b-4b) counts on into them instead of leaving the health thread reading a dead consumer's;
2. per-thread CPU is differenced per thread, then summed by name, so a thread that ends no longer takes its whole lifetime out of its name's sum; the final report's threads are listed before the sensor stops; the threads are listed once a period for a report of either kind, with the listings' own interval;
3. tests: every file action's invalidation, the sessions' order, the final report's count, and a report that lists the threads.

**Plan 1b-4a-p2 clarifications (2026-10-27).** The rest of the profiling step (decision log, 2026-10-15 and 2026-10-27). Applied to §3.2, §6.3, §7.2, §7.4, §9.3, §11.2, §11.4, §13 and §15.3:
1. on-miss seeding is off by default; with it off, the address history ends with the start-up passes;
2. the pipeline loop waits 40 ms after a pass that found no event; the pipeline's measured fixes, with a replay benchmark;
3. cache invalidations wake no thread: the hash workers apply the hash cache's from a channel before their next lookup, and the expander the 8.3 cache's from a list;
4. Launch images are hashed before module loads; the enrichment deadline stays 1 s;
5. the diagnostic log gives each bounded structure's entries and capacity;
6. the sink and the event queues hold memory only for what they hold, and the ordering stage gives a burst's slots back;
7. the agent opts out of power throttling at start.

**Plan 1b-4a-p2 review fixes (2026-10-27).** The plan's independent review found no major issue and seven minor ones; each fix has a test checked by reverting it. Applied to §3.2, §6.3, §7.2 and §9.3:
1. the watchlist's pre-check reads a pattern's `/` as `\` and a `]` first in a class as a member, so a user's pattern written with `/` is no longer hidden;
2. the hash cache's invalidations go through a channel the workers apply, so the pipeline thread never waits on a lock a below-normal worker holds; the expander's list keeps nothing more once it has overflowed;
3. the set of watchlist Opens, keyed by path, keeps SipHash;
4. the `sizes=` line gives the kernel, user and sink queues too;
5. a test that could not catch its bug (the expander list's overflow) now can.

**Plan 1b-4a-p3 clarifications (2026-10-31).** The hour run's working set (decision log, 2026-10-31). Applied to §7.1, §9.3, §13 and §15.3:
1. a file map entry leaves one outcome window after its Cleanup (at the Cleanup without OperationEnds; later while an event waits on it for the seeder), not at its Close; a 60 s record of cleaned FileObjects absorbs late writes, and a Create on a recorded FileObject counts `file_object_replaced` (H1);
2. after the start-up pass, with on-miss seeding off, a write on an unknown handle makes no provisional entry, and `unknown_file_object` does not count its Update (H2);
3. `sizes=` gives the cleaned FileObjects and the entries past their Cleanup.

**Plan 1b-4a-p3 review fixes (2026-10-31).** An independent review of the plan and its code:
1. **one outcome window** (H3): the callback pairs a Cleanup with its outcome within 1 s (§5.1), but the pipeline kept the Cleanup's record for one 250 ms confirm window, so a Delete whose outcome came 250 ms–1 s after its Cleanup was lost and not counted (on `main` before this plan). One constant, `cleanup::OUTCOME_WINDOW` (1 s), now sets the callback's pairing, the pipeline's record and the retire delay;
2. an entry made for a Cleanup's outcome on a handle the agent never saw opened leaves like any other;
3. an outcome exactly one window after its Cleanup still finds its entry;
4. a late 8.3 expansion fills a map entry only if the entry still has the NT path it asked about: after a Close and a Create at the same address, the next file's Update carried the first file's path (on `main` since plan 1b-3a).

**Plan 1b-4a-p4 clarifications (2026-11-05).** A Launch without its hash (decision log, 2026-11-04 and 2026-11-05). Applied to §3.2, §6.3, §7.4, §13, §15.3 and §16:
1. the hash workers run at normal priority (C1);
2. the seeder and its namer run at normal priority; what bounds them is that the start-up pass runs once and is short, not the CPU budget (C2);
3. the enrichment deadline's clock, a Launch without its hash, and a stall in Session A's delivery are Known Limitations (C2, C3);
4. the binary test reads each of these threads' priority from the running agent (`the_workers_run_at_normal_priority`).

**Plan 1b-4b-1 clarifications (2026-12-10).** The watchdog and session restart (decision log, 2026-11-04 B1, 2026-12-10 B3–B10 and R1–R4; [1b-4b notes](2026-11-04-etw-sensor-1b-4b-brainstorm-notes.md); three probes on `scratch/b4-probe`, never merged: CI runs 42164266085, 48698424299, 48699426580). Applied to §3.2, §4.1, §7.4, §9.1, §10.2, §10.3, §12.3, §14 and §16:
1. a stop is seen when `ProcessTrace` returns, and the session restarts at once (B3); the LoggerId identifies no instance, so the identity check gives way to that signal (B5); one restart per stop, by generation (review M7);
2. the start-up pass runs again after each Session A restart (B4) and after Kernel-File or Kernel-Registry is re-enabled (R3), tracked one by one and one at a time (B7, review M1), each failed after 30 s with no reply (B10), with the 5 s wait only for the first in a minute (R1);
3. the 5 s check compares the settings we gave each session, flags as bits and numbers against the first query (B5, review M6); a changed one is put back by an update, with a restart if that fails (B6); a `DCEnd` in Session B runs the check at once (B8);
4. a mid-run rundown only fills what the process cache lacks (R2);
5. records: Disable for Session B's flag, an additive Other (99) for any other setting (R4); capped per session per minute, with every restart counted (B7, R4);
6. the watchdog thread holds the sessions; a `FastRead` factory replaces the one spare (review M5); a restarted session's health base is 0;
7. Session A's stalls go to a small plan of their own after this one (B9).

**Review of the draft (2026-12-10).** An independent review of the first draft (6a25628) found seven major and some minor issues; all are folded in above. Four went to the user (R1–R4); the rest were fixes: passes tracked by generation, with the absent-from-table rule limited to entries older than the snapshot (M1); a `FastRead` factory (M5); numeric settings against the first query (M6); one restart per stop (M7); reacting without waiting behind a report, and keeping notices from start-up; the health base 0 in the final snapshot too; the cap on records in pairs; the provider's name as `atlas-etw` gives it; the probe figures (restores 8 of 8; holes as medians; Session B's as an upper bound; what the 1 ms and 20–40 ms each cover); §3.2's deadline and latency; the stuck-helper limitation; tests that can be observed where they run.

To verify first, in the plan's scratch worktree: how long events wait behind a pass while the agent runs (B4, R1); how long Session B's `DCEnd`s take to arrive, that none come in a normal run, and whether an external stop brings them too (B8, M7); what the first query after we start a session returns for the flush timer and the buffers (M6). The plan also corrects `SessionInfo::logger_id`'s comment (`atlas-etw`, `session/mod.rs`), which still says the LoggerId identifies an instance.

**Re-review of revision 2 (2026-12-10):** nothing major; all seven majors fixed. Folded in: owed passes and passes events may wait for kept apart, with only the latter turning H2 off; the minute counted from when a pass is asked; events already waiting keep their deadline; the key side of the absent rule; the minimum and maximum buffer counts only; one check per `DCEnd` burst; an index from the classic events' process key for R2, and where the hole's start comes from; §16's Session B hole and how cheap a no-wait pass is to reach. One point went to the user: R5 C (2026-12-12), no provisional entries while only a no-wait pass is owed; §16 states the cost exactly.

**Approved by the user (2026-12-12).** Verify-first (2026-12-12, `scratch/1b4b1-verify`, never merged; CI run 49026366612 on two 4-CPU runners, and one host run on 22 CPUs, AC power, the Silent plan, `spikes/results/v1-host/20261212-141840`): **M6:** the first query after we start a session returns Session A's settings as asked (host: min 44, max 256), but Session B's raised: asked min 4, max 16, it returns min 8, max 16 on CI and min 44, max 44 on the host (both twice the CPUs), the same every round and 2 s later; so the check must compare against the first query, not our config. **B8:** no `DCEnd` in 30 s of normal running (about 230-280 launches and exits); clearing Session B's flag brings one `DCEnd` for every running process (145-149 on CI, about 343 on the host), 0.3-0.55 s after the update returns, all within 0.4 ms; **every stop, by another process (`logman`) or our own, also brings a full `DCEnd` burst**, 0-6 ms before `ProcessTrace` returns; the pipeline ignores `DCEnd` (`proc.rs`), and M7's rule covers an external stop in either order, but the watchdog must mark Session B as restarting before its own stop call. **B4/R1:** a full pass (keys then files) takes 80-210 ms on CI, idle or with every CPU spun, and on the host 0.75 s idle and 1.27 s with the agent running, every CPU busy and d6load's activity: far inside the 5 s deadline. **But on the host every file pass after the first two named nothing** (V1). **V1 A (2026-12-12):** the seeder remembers timed-out handles and does not ask again (§7.4). **P1 A (2026-12-12):** built as two plans: 1b-4b-1a (V1; passes by generation, one at a time, owed and may-wait, their 30 s failure and the one-minute rule; the mid-run rundown; `atlas-etw`'s settings query, update and consumer-end notice), then 1b-4b-1b (the watchdog, the schema's Other (99) and counters, the blinding tests).

**Plan 1b-4b-1a clarifications (2026-12-12).** Passes that can run again (decision log, 2026-12-12 V1 and P1). Applied to §7.4, §9.1 and §10.3:
1. a snapshot of a pass that is not sent and unanswered names nothing; re-reads carry no generation;
2. the mid-run rundown's index: a key only from a classic event that has one, bounded by the process cache, an entry known only for the same PID and while its Terminate was not seen; the last 8 holes' starts kept; `process_keys` in the size log;
3. `housekeeping.seeder_pass_failures` comes with this plan, the restart and cap counters with plan 1b-4b-1b;
4. V1 as built: the record lives while the helper that timed out is stuck, and goes when it returns (§7.4);
5. `atlas-etw`: a query reads the settings back with the loss counters (the buffer size, the minimum and maximum buffer counts, the flush timer, the mode and the flags); an update queries, changes what was read and sends it back, as the probes did; the consumer's end notice comes at every return of `ProcessTrace`, our own close included, which the generation rule (review M7) ignores; `SessionInfo::logger_id`'s comment no longer says the LoggerId identifies an instance.
