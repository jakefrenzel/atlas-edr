# Sub-project 1b-4b-1a — Passes That Can Run Again Implementation Plan

> **Status:** Approved by the user (2026-12-12), after an independent review (Review Log; its fixes are in). **For agentic workers:** steps use checkbox (`- [ ] `) syntax for tracking. Nothing in this plan needs the VM, a kernel driver or a run by the user: the tests that need elevation run in CI's `etw-live` and `agent-live`.

**Goal:** The first of plan 1b-4b-1's two parts (P1). Everything the watchdog of plan 1b-4b-1b will call, built and tested without the watchdog, so that 1b-4b-1b only wires it up:
- **the seeder does not ask a timed-out handle again** (V1): on the host every file pass after the first two named nothing, because each pass waited on the same blocking handle until file seeding paused;
- **start-up passes that can run again** (review M1, B7, B10, R1): known by a generation, one at a time per kind, owed until applied or failed, failed 30 s after they were sent (`housekeeping.seeder_pass_failures`), and waited for by events only when no other pass of their kind was asked in the minute before;
- **a mid-run rundown only fills what the process cache lacks** (R2), known by the classic events' process key;
- **`atlas-etw`** reads a session's settings back, updates them in place, and tells its caller when `ProcessTrace` returns.

**Architecture:**
- **`win/handles.rs`, `win/seeder.rs` (V1):** `FileNamer` numbers each helper it sets aside as stuck, and `FileName::TimedOut` says which (`None` if the cancel freed it). `Seeder` keeps `timed_out`, address → (holder PID, handle, stuck helper), for file handles whose name query left a helper stuck. A later snapshot skips such an address while that holder still holds that handle there (unnamable, as a pause makes it); the record goes when its helper returns.
- **`services.rs`, `win/services.rs`, `win/seeder.rs`:** `Request::Seed` and `Snapshot` carry `pass`, the full pass's generation (0 for a re-read). The seeder returns it.
- **`pipeline/seed.rs`:** `Seeding` keeps, per kind, `Passes { owed, last_asked, generation }`; each `Pass` has its generation, when it was sent, whether it replied, and `may_wait`. `ask_pass` (B7: merged into the waiting one, if any), `send_next`, `expire_passes` (B10), `on_snapshot` (M1: only the sent, unanswered generation is kept), `applied`, `pass_may_wait` (R1). `startup_pending` and `start` go.
- **`pipeline/mod.rs`:** the start-up passes are asked through `ask_pass`; `Pipeline::rerun_passes(kinds)` is the entry point for 1b-4b-1b; `advance` expires passes; `seeder_wait(kind, …)` gives the start-up deadline only while a pass that events may wait for is owed. The absent rule (M1) marks an entry unnamable only if it predates the snapshot.
- **`pipeline/proc.rs` (R2):** `Launches` gains `by_object` (process key → start key) and `holes` (the last 8 Session B hole starts). `Pipeline::session_b_hole(start)` is the entry point for 1b-4b-1b. A `DCStart` after a hole goes to `rundown_mid_run`.
- **`atlas-etw`:** `SessionInfo::settings` (`Settings`: buffer size, minimum and maximum buffers, flush timer, mode, flags); `Session::update(change)`; `Config::log_file_mode()` and `enable_flags()`; `consume_with(…, on_end)`.

**Tech stack:** Rust 1.97 (edition 2024). No new dependency. Tools (git-ignored): `spikes/1b4b1a-plan-src/` (`gen_plan.py`, `mutate.py`, `roundtrip.py`).

**Spec:** `docs/specs/2026-10-01-etw-sensor-design.md`, revision 3, with plan 1b-4b-1's clarifications (approved 2026-12-12). Section numbers (§) refer to it. The [1b-4b notes](../specs/2026-11-04-etw-sensor-1b-4b-brainstorm-notes.md) have each decision (B1–B10, R1–R5, V1, P1).

**Verification note (2026-12-12, host, Windows 11 build 26300, and the CI runner):** every code block below was compiled and run in a scratch worktree, `scratch/1b4b1a`, one commit per task on the docs branch's approved spec (`372ff93`): Task 1 `e160394`, Task 2 `e428d6f`, Task 3 `1be4cd2`, Task 4 `3ea9f10`, Task 5 `4a0e8e2`.
- **Lint:** `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` are clean at the end of every code task.
- **Unelevated:** `cargo test --workspace` passes 455 tests and ignores 20 after Task 1, 462 tests and ignores 20 after Task 2, 467 tests and ignores 20 after Task 3 and 467 tests and ignores 21 after Task 4 (`main` has 455 and 19). `atlas-agent` has 266, 273, 278 and 278 unit tests.
- **On the CI runner:** run 49063508319 on Task 5's commit (after the review's fixes) passed every job (`rust-linux`, `rust-windows`, `etw-live`, `agent-live`, `proto`, `powershell`, `audit`); so did run 49061084181 on the draft before the review. The elevated tests ran there: `a_timed_out_handle_is_not_asked_again` (`agent-live`) and `settings_update_and_consumer_end` (`etw-live`). The latter's first query of Session B read buffers min 8, max 16 (4 and 16 asked), the mode `0x2400110` (ours plus `0x400000`) and the flag; clearing the flag brought 146 `DCEnd`s in 0.4 s; restored, the settings were as the first query read them; `ProcessTrace` returned 0 at the outside stop.
- **Reverts (unelevated):** each rule reverted alone in the worktree, through `mutate.py`; each must fail its test:
  - a snapshot of any generation is kept: `passes_run_one_at_a_time_and_are_known_by_their_generation` (caught)
  - a pass is sent while one is unanswered: `passes_run_one_at_a_time_and_are_known_by_their_generation` (caught)
  - asks while one waits make one more each: `passes_run_one_at_a_time_and_are_known_by_their_generation` (caught)
  - a pass never fails: `a_pass_with_no_reply_fails_after_30_s` (caught)
  - a reply for a pass not yet sent is kept: `passes_run_one_at_a_time_and_are_known_by_their_generation` (caught)
  - failures are not counted: `a_pass_with_no_reply_fails_after_30_s` (caught)
  - every pass may be waited for: `events_wait_only_for_the_first_pass_in_a_minute` (caught)
  - no re-run pass may be waited for: `events_wait_only_for_the_first_pass_in_a_minute` (caught)
  - the minute runs from the last reply, not the ask: `events_wait_only_for_the_first_pass_in_a_minute` (caught)
  - the start-up deadline always: `the_start_up_deadline_holds_only_while_a_pass_may_be_waited_for` (caught)
  - a file entry newer than the read is marked: `a_full_pass_covers_only_what_existed_when_it_read_the_table` (caught)
  - a key waiter newer than the read is marked: `a_full_pass_covers_only_what_existed_when_it_read_the_table` (caught)
  - the history goes while a re-run pass is owed: `the_address_history_is_kept_while_a_rerun_pass_is_owed` (caught)
  - passes re-run with seeding off: `no_pass_is_asked_with_seeding_off` (caught)
  - a mid-run rundown seeds as at start: `a_mid_run_rundown_keeps_a_known_process` (caught)
  - a known process's command line replaced: `a_mid_run_rundown_keeps_a_known_process` (caught)
  - a known process's user not filled: `a_mid_run_rundown_fills_only_empty_fields` (caught)
  - a process from the hole starts at the agent's start: `a_mid_run_rundown_adds_a_process_started_in_the_hole` (caught)
  - the index kept at End: `the_process_key_index_goes_at_end` (caught)
  - known without the same PID: `a_reused_process_key_is_not_taken_for_its_old_process` (caught)
  - known after its Terminate: `a_reused_process_key_is_not_taken_for_its_old_process` (caught)
- **Reverts (elevated, on the CI runner):** two branches, never for `main`, each reverting one elevated rule per job, on the reviewed code (run 49063528786 on `scratch/1b4b1a-reverts-a`, run 49063535327 on `scratch/1b4b1a-reverts-b`). In each, `etw-live` and `agent-live` failed only the test meant, at the assertion meant for it (branch B's `rust-windows` failed too, on the unused `mut` its revert leaves; the other jobs passed):
  - a timed-out handle asked again: `a_timed_out_handle_is_not_asked_again`, "asked again: a second helper wedged" (2 timed out and 2 stuck, against 1 and 1) (caught)
  - a timed-out record kept after its helper returned: the same test, "the helper returned: forgotten" (caught)
  - no end notice: `settings_update_and_consumer_end`, "the end notice" (caught)
  - an update that ignores the change: the same test, "cleared" (the flag still 1) (caught)
- **Round trip:** `roundtrip.py` rebuilt every task from this document alone, applying its diff blocks in a fresh LF worktree of `372ff93`: each task is identical to its commit, and at each code task `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` are clean and the counts above were measured.
- **Not run:** the Linux build of the tests is run by CI only.

## Global Constraints

- **Branches.** This plan is reviewed on `docs/1b-4b-1-plan`. The build runs on `feat/1b-4b-1a`, created from `main` after this plan merges. Never commit to `main`. (Claude may merge a PR itself once every check on its current head is green; the user granted that on 2026-10-05.)
- **Portable code:** the pipeline's changes have no Windows call; the clock is passed in.
- **The ETW callback is untouched** (§3.2). The consumer thread calls `on_end` after `ProcessTrace` returns, outside any callback.
- **No behaviour change but the decided ones** while nothing calls `rerun_passes` or `session_b_hole` (plan 1b-4b-1b will): with one start-up pass per kind the only differences are the generation in the requests, the start-up deadline held while the start-up pass is owed rather than for the first 30 s, the start-up pass failing after 30 s with no reply, the absent rule's T_snap, V1, and the index.
- **Elevation:** Claude never runs elevated on the host (plan 1a, D2). The two elevated tests run in CI.
- **The host's data stays on the host:** logs and dumps stay in the git-ignored `spikes\results\`; only summary figures enter the docs.
- **Schema:** one field, `housekeeping.seeder_pass_failures` (field 19), additive.
- **Formatting and lint** at the end of every code task, as in the verification note.
- **Shell:** PowerShell 7 (`cargo` commands are the same in bash). Edits that contain backslashes are made with an editor, never a heredoc.

## Decisions

The spec (§7.4, §9.1, §17) and the 1b-4b notes hold the decisions this plan builds: V1 A, P1 A, R1–R5, B3–B10 and reviews M1, M6, M7. Choices this plan makes within them, for the reviewer:
0. **V1 as built ties the record to the stuck helper** (the review's M-a). V1 A says the record holds "until a Create or Close for the address is seen or the owner exits". The seeder sees no Create or Close, and a record kept by the holder's handle alone would outlive the block (a write through that handle dropped for the handle's life) and could take a new file at a reused address for the old one: the helper returns, the holder closes the handle, and its next open gets the same handle value and address. While the helper is stuck its duplicate keeps the file object, so the address cannot be reused and asking again would wedge one more helper; once it returns the block is over and the address may be reused, so the record goes and the handle is asked again. A Close or the owner's exit removes the holder's handle, which is then not skipped. A query the cancel freed leaves no record: asking again costs one timeout, no helper. At most 2 records (the stuck helpers' limit). The spec's §7.4 text says so (Task 5).
1. **A snapshot of a pass that is not sent and unanswered names nothing**, a failed pass's late reply included. After the failure the kind is no longer owed, so the address history that the reuse rule needs may be gone, and the reply cannot be checked against it; its handles are named by the next pass. On the host a pass takes 0.75–1.27 s, far from 30 s.
2. **A re-read is not a pass:** `pass` 0, queued and applied as before; only full passes have generations.
3. **`rerun_passes` with seeding off does nothing:** with `seed_on_start` false no pass runs at start either.
4. **Known, in a mid-run rundown,** needs the index's entry to be the same PID's and not ended; the spec's rule by key alone would take a key reused after an End lost in the hole for its old process (`a_reused_process_key_is_not_taken_for_its_old_process`). A process known by its live start key (a Launch whose classic half was lost) is known too: its entry keeps what the Launch gave. One case is left: in the hole the old process exits with both its End and its Terminate lost (Session A delivers the Terminate during Session B's hole), and a new process gets both its PID and its EPROCESS address; it is then taken for the old one. A parent check would not settle it (a seeded entry has no parent, and the parent may be the same).
5. **The index is bounded by the process cache:** over its cap, entries whose process left the cache go. Process key 0 (the tests' events) is no key.
6. **The last 8 hole starts** are kept; a `DCStart` after one is mid-run with the latest before it. A rundown comes well under a second after its restart.
7. **`Session::update` queries first and sends back what it read with the change**, as the probes did; it does not build the properties from our config, since Windows adjusted Session B's buffer counts (M6).
8. **The end notice comes at every return of `ProcessTrace`,** our own close included. The watchdog's generation rule (M7) is what tells them apart; `atlas-etw` does not know who stopped the session.

## Findings

- **F1, CI's `audit` failed on `main`** from 2026-12-06: `serde_json` 1.0.151 (RUSTSEC-2026-0649, -0650, -0659) and `rustix` 1.1.5 (RUSTSEC-2026-0486). Fixed on `main` by #39 (lock file only), merged 2026-12-12 before this plan's build.
- **F2, the CI runner's figures** (the verification note) match verify-first's: Session B's first query is not our config (M6), and a cleared flag brings a full `DCEnd` burst (B8).

## Deliberate clarifications of the spec (applied to the spec text in Task 5)

1. **§7.4:** V1 as built (Decision 0); a snapshot of a pass not sent and unanswered names nothing; re-reads carry no generation (Decisions 1, 2).
2. **§9.1:** the index's rules (Decisions 4–6) and `process_keys` in the size log.
3. **§10.3:** this plan adds `seeder_pass_failures`; the restart and cap counters come with plan 1b-4b-1b.
4. **§17:** the clarifications, with V1's and `atlas-etw`'s (Decisions 0, 7, 8).
5. **Status line:** plan 1b-4b-1a done. Its date is the build's merge day: change `2026-12-12` if it differs.

## Review Focus

1. **One pass at a time per kind, never more than one waiting** (B7): `send_next` sends only when no pass of the kind is sent and unanswered; `ask_pass` merges into the waiting one.
2. **The generation decides** (M1): a snapshot is kept only for the pass sent and unanswered; `applied` drops only its own generation.
3. **A pass fails 30 s after it was sent, not after it was asked** (B10); the waiting pass is then sent; H2 applies again once no pass that events may wait for is owed.
4. **The minute runs from the ask** (R1), the start-up pass included; events already waiting keep their deadline, and the next pass may still name them (`a_pass_with_no_reply_fails_after_30_s`). A merged ask making the waiting pass waitable cannot happen with the defaults (a waiting pass is asked within 30 s of the pass before it, inside the minute); the `|=` keeps it right if `startup_period` changes.
5. **The absent rule** (M1): file entries with `since` ≤ T_snap; key roots whose earliest waiter is ≤ T_snap.
6. **V1:** a skipped address is unnamable, never named; the record lives while its helper is stuck and goes when it returns; only a stuck helper makes a record; only file handles are recorded.
7. **R2:** a known process's entry keeps its parent, integrity, image and start; only an empty command line or user is filled; nothing is emitted.
8. **`atlas-etw`:** `update` changes only what `change` changes; `on_end` runs after the context is freed.
9. **Nothing else changes:** every earlier test passes with only the new field added to its literals.

Rules 1–3, 5, 7, 4's minute, 6's skip and forgetting, and 8's first half were checked by reverts (verification note). 4's merge, 6's other points, 8's second half and 9 are read from the diff and the tests.

## File Structure

```
crates/atlas-agent/src/win/handles.rs         V1: FileNamer numbers its stuck helpers
crates/atlas-agent/src/win/seeder.rs          V1; the pass's generation returned (Task 2)
crates/atlas-agent/src/services.rs            Request::Seed and Snapshot carry `pass`
crates/atlas-agent/src/win/services.rs        the seeder's lane carries `pass`
crates/atlas-agent/src/pipeline/seed.rs       passes: generation, one at a time, owed, may-wait, failure; the absent rule
crates/atlas-agent/src/pipeline/mod.rs        start-up asks, rerun_passes, expiry, seeder_wait(kind), counters; process_keys size
crates/atlas-agent/src/pipeline/file.rs       pass_may_wait for the file kind
crates/atlas-agent/src/pipeline/reg.rs        pass_may_wait for the key kind
crates/atlas-agent/src/pipeline/proc.rs       session_b_hole, the process-key index, rundown_mid_run
crates/atlas-agent/src/process.rs             ProcessCache::ended
crates/atlas-agent/src/pipeline/tests.rs      the new tests; `pass` in snapshot literals
crates/atlas-agent/src/config.rs              the deadlines' comments
crates/atlas-agent/src/counters.rs            seeder_pass_failures
crates/atlas-agent/src/health.rs              seeder_pass_failures in the report
crates/atlas-agent/src/win/agent.rs           consume_with's on_end (no-op until 1b-4b-1b)
crates/atlas-agent/tests/replay.rs            the fake seeder returns `pass`
crates/atlas-proto/proto/atlas/events/v1/sensor_health.proto   field 19
crates/atlas-schema/src/classes/sensor_health.rs               the field
crates/atlas-schema/tests/common/mod.rs                        the field in the generator
crates/atlas-etw/src/session/mod.rs           Settings, update, Config's mode and flags, logger_id's comment
crates/atlas-etw/src/session/consumer.rs      on_end
crates/atlas-etw/tests/live.rs                settings_update_and_consumer_end
docs/specs/2026-10-01-etw-sensor-design.md    Task 5
```

## Interfaces for later plans

- **Plan 1b-4b-1b (the watchdog):**
  - `Pipeline::rerun_passes(&[HandleKind::Key, HandleKind::File])` after a Session A restart once the new consumer is up (B4), and `&[kind]` after Kernel-File or Kernel-Registry is re-enabled (R3). It asks at the pipeline's last tick, so the watchdog's call reaches the pipeline thread (as the canary's `add_self_key` does).
  - `Pipeline::session_b_hole(start)`, through the pipeline's control channel, **before** `Session::start` for the new Session B or before the flag is restored: `start` is the last event's QPC before the stop, or for a flag restore the first `DCEnd`'s (§9.1), both known by then. Control closures run between the driver's passes and events are held only 750 ms (`hold`): a call that reaches the pipeline after the rundown's first `DCStart` has left the ordering stage sends those `DCStart`s through `seed_rundown`, which replaces known processes' entries, what R2 prevents.
  - `Session::query()?.settings` right after start is the first query the 5 s check compares with (M6); `Config::log_file_mode()` and `enable_flags()` are the bits it requires; `Session::update` puts settings back (B6).
  - `consume_with(…, on_end)`: the notice for B3; the watchdog marks a session as restarting before its own stop or close, since every stop brings Session B's `DCEnd` burst before `ProcessTrace` returns (B8). **`on_end` must not block:** it runs on the consumer thread, which `Consumer::close` and its `Drop` join, so a notice waiting on a full bounded channel or on a lock the watchdog holds while it closes that consumer would deadlock (the agent's clean stop drops consumers the same way). An unbounded send, or an atomic and a wake, is enough. `Consumer::is_finished()` may still be false for a moment when the notice arrives.
  - `counters().seeder_pass_failures` is already in the report.
- **Plan 1b-4c (the service):** the 24-hour run reads `seeder_pass_failures` (expected 0) and `seeder_handles_timed_out` (with V1, a handle whose query left a helper stuck counts once until that helper returns; one whose cancel worked counts at each pass that asks it).

---

### Task 1: The seeder does not ask a timed-out handle again (V1)

**Files:**
- Modify: `crates/atlas-agent/src/win/handles.rs`, `crates/atlas-agent/src/win/seeder.rs`

- [ ] **Step 1: The stuck helper's number.**

```diff
--- a/crates/atlas-agent/src/win/handles.rs
+++ b/crates/atlas-agent/src/win/handles.rs
@@ -195,8 +195,10 @@ pub(crate) enum FileName {
     /// Not a disk file, or the query failed.
     Unnamable,
     /// No answer within the timeout: the helper keeps the handle and closes it
-    /// when its query returns.
-    TimedOut,
+    /// when its query returns. `stuck` names the helper if it was set aside
+    /// as stuck, holding the handle (see [`FileNamer::stuck_ids`]); `None` if
+    /// the cancel freed it.
+    TimedOut { stuck: Option<u64> },
 }
 
 impl PartialEq for Owned {
@@ -240,24 +242,33 @@ impl Helper {
 /// helpers may be stuck: past that, [`FileNamer::paused`] is true.
 pub(crate) struct FileNamer {
     helper: Helper,
-    stuck: Vec<Helper>,
+    /// Stuck helpers, each with its number.
+    stuck: Vec<(u64, Helper)>,
+    next_id: u64,
     timeout: Duration,
     max_stuck: usize,
 }
 
 impl FileNamer {
     pub(crate) fn new(timeout: Duration, max_stuck: usize) -> Self {
-        FileNamer { helper: Helper::spawn(), stuck: Vec::new(), timeout, max_stuck }
+        FileNamer { helper: Helper::spawn(), stuck: Vec::new(), next_id: 0, timeout, max_stuck }
     }
 
     /// Helpers stuck now (a Sensor Health gauge). Recovered ones are dropped.
     pub(crate) fn stuck(&mut self) -> usize {
         // A stuck helper that answered has returned: its result is stale, the
         // handle closes with it, and the thread exits once its sender drops.
-        self.stuck.retain(|h| matches!(h.rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
+        self.stuck.retain(|(_, h)| matches!(h.rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
         self.stuck.len()
     }
 
+    /// The numbers of the helpers stuck now (V1): each still holds the handle
+    /// it was asked about, so that file object cannot be freed meanwhile.
+    pub(crate) fn stuck_ids(&mut self) -> Vec<u64> {
+        self.stuck();
+        self.stuck.iter().map(|(id, _)| *id).collect()
+    }
+
     /// Too many helpers are stuck: file seeding pauses (§7.4).
     pub(crate) fn paused(&mut self) -> bool {
         self.stuck() >= self.max_stuck
@@ -283,13 +294,14 @@ impl FileNamer {
             let _ = CancelSynchronousIo(HANDLE(self.helper.thread.as_raw_handle()));
         }
         match self.helper.rx.recv_timeout(Duration::from_millis(50)) {
-            Ok(_) => {}
+            Ok(_) => FileName::TimedOut { stuck: None },
             Err(_) => {
                 let replacement = Helper::spawn();
-                self.stuck.push(std::mem::replace(&mut self.helper, replacement));
+                self.next_id += 1;
+                self.stuck.push((self.next_id, std::mem::replace(&mut self.helper, replacement)));
+                FileName::TimedOut { stuck: Some(self.next_id) }
             }
         }
-        FileName::TimedOut
     }
 }
 
@@ -391,12 +403,14 @@ mod tests {
         let t0 = std::time::Instant::now();
         let got = loop {
             let got = namer.name(dup_own(waiter_raw));
-            if (got == FileName::TimedOut && namer.stuck() == 1) || t0.elapsed() > Duration::from_secs(10) {
+            if (matches!(got, FileName::TimedOut { .. }) && namer.stuck() == 1)
+                || t0.elapsed() > Duration::from_secs(10)
+            {
                 break got;
             }
             std::thread::sleep(Duration::from_millis(20));
         };
-        assert_eq!(got, FileName::TimedOut);
+        assert!(matches!(got, FileName::TimedOut { stuck: Some(_) }), "{got:?}");
         assert_eq!(namer.stuck(), 1);
         assert!(namer.paused());
         // SAFETY: test-only; releasing the first lock grants the second.
```

- [ ] **Step 2: The record, the skip and the forgetting, with the elevated test** (`a_timed_out_handle_is_not_asked_again`: a child holds a handle whose name query blocks behind a byte-range lock; a second snapshot gives it as unnamable without a new query or stuck helper; a full pass still names over 100 handles; once the lock is released and the helper returns, the record is gone and the handle, still held by the child, is named).

```diff
--- a/crates/atlas-agent/src/win/seeder.rs
+++ b/crates/atlas-agent/src/win/seeder.rs
@@ -25,6 +25,13 @@
 //!   once in `seeder_deferred_rereads`.
 //! - When file seeding pauses (too many stuck name queries), it stays paused
 //!   for the rest of that snapshot: the remaining file addresses are unnamable.
+//! - **A file handle whose name query timed out is not asked again** (plan
+//!   1b-4b-1a, V1) while the holder asked still holds it at that address: the
+//!   address is unnamable at once. Otherwise every full pass wedges one more
+//!   helper on the same handle, and on the host the second pass paused file
+//!   seeding for good. The record lives while the helper that timed out is
+//!   stuck: its duplicate keeps the file object, so the address cannot be
+//!   reused meanwhile. Once the helper returns, the handle is asked again.
 
 use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
 use std::sync::Arc;
@@ -153,6 +160,9 @@ pub(crate) struct Seeder {
     file_type: u16,
     namer: FileNamer,
     counters: Arc<ServiceCounters>,
+    /// File addresses whose name query timed out → the holder (PID, handle)
+    /// asked and the stuck helper that still holds a duplicate (V1).
+    timed_out: HashMap<u64, (u32, u64, u64)>,
 }
 
 impl Seeder {
@@ -184,6 +194,7 @@ impl Seeder {
             file_type,
             namer: FileNamer::new(cfg.name_timeout, cfg.max_stuck_helpers),
             counters,
+            timed_out: HashMap::new(),
         })
     }
 
@@ -203,6 +214,12 @@ impl Seeder {
         let mut held: Vec<(Named, (u32, u64), Option<Owned>)> = Vec::new();
         let mut unnamable: Vec<(u64, u32)> = own_only.into_iter().map(|a| (a, self.me)).collect();
         let mut paused = false;
+        if kind == HandleKind::File && !self.timed_out.is_empty() {
+            // Forgotten once its helper returns: the blocking operation is over,
+            // the duplicate closed, and the address may be reused (V1).
+            let stuck = self.namer.stuck_ids();
+            self.timed_out.retain(|_, r| stuck.contains(&r.2));
+        }
         for (address, hs) in holders {
             let owner = hs[0].pid;
             if kind == HandleKind::File && (paused || self.namer.paused()) {
@@ -210,6 +227,16 @@ impl Seeder {
                 unnamable.push((address, owner));
                 continue;
             }
+            // Asked before and timed out, by a holder that still holds it (V1).
+            if kind == HandleKind::File
+                && self
+                    .timed_out
+                    .get(&address)
+                    .is_some_and(|&(pid, h, _)| hs.iter().any(|e| (e.pid, e.handle) == (pid, h)))
+            {
+                unnamable.push((address, owner));
+                continue;
+            }
             let mut answer = None;
             for e in &hs {
                 let Some(p) = processes.entry(e.pid).or_insert_with(|| open_process(e.pid)).as_ref() else {
@@ -222,8 +249,13 @@ impl Seeder {
                         // The duplicate closes here: verified by the holder's handle.
                         FileName::Named(n, _dup) => Some((n, (e.pid, e.handle), None)),
                         FileName::Unnamable => None,
-                        FileName::TimedOut => {
+                        FileName::TimedOut { stuck } => {
                             c.seeder_handles_timed_out.fetch_add(1, Ordering::Relaxed);
+                            // Only a stuck helper would wedge again; a cancelled
+                            // query left nothing open.
+                            if let Some(helper) = stuck {
+                                self.timed_out.insert(address, (e.pid, e.handle, helper));
+                            }
                             None
                         }
                     },
@@ -503,6 +535,78 @@ mod tests {
             assert_eq!(s.counters.seeder_table_reads.load(Ordering::Relaxed), 4, "two reads per snapshot");
         }
 
+        /// Plan 1b-4b-1a, V1: a file handle whose name query timed out is not
+        /// asked again while its holder still holds it there, so a second pass
+        /// wedges no second helper and a full pass still names files; once the
+        /// handle is gone it is forgotten. The query blocks as in
+        /// `blocked_queries_time_out_and_recover`: a byte-range lock waits on the
+        /// file object, held here by a child, since the agent's own handles are
+        /// never asked about.
+        #[test]
+        #[ignore = "needs SeDebugPrivilege"]
+        fn a_timed_out_handle_is_not_asked_again() {
+            use windows::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LockFileEx, UnlockFile};
+            use windows::Win32::System::IO::OVERLAPPED;
+            let path = std::env::temp_dir().join(format!("atlas-timed-out-{}.bin", std::process::id()));
+            struct Remove(std::path::PathBuf);
+            impl Drop for Remove {
+                fn drop(&mut self) {
+                    let _ = std::fs::remove_file(&self.0);
+                }
+            }
+            std::fs::write(&path, b"0123").unwrap();
+            let _cleanup = Remove(path.clone()); // dropped last, on success or failure
+            let holder = std::fs::File::open(&path).unwrap();
+            let waiter = std::fs::File::open(&path).unwrap();
+            let lock = |f: &std::fs::File| {
+                let mut ov = OVERLAPPED::default();
+                // SAFETY: test-only; a synchronous handle, so the call waits until granted.
+                unsafe { LockFileEx(HANDLE(f.as_raw_handle()), LOCKFILE_EXCLUSIVE_LOCK, None, 1, 0, &mut ov) }.unwrap();
+            };
+            lock(&holder);
+            let waiter_raw = HANDLE(waiter.as_raw_handle());
+            let child = Holder::new(&[waiter_raw]);
+            let pid = child.0.id();
+            let fa = object_of(waiter_raw);
+            let t = std::thread::spawn(move || {
+                lock(&waiter);
+                waiter
+            });
+            let mut s = seeder();
+            let timed_out = |s: &Seeder| s.counters.seeder_handles_timed_out.load(Ordering::Relaxed);
+            // Until the lock request is pending the query is answered: ask until
+            // one times out, rather than guessing how long the thread takes.
+            let t0 = Instant::now();
+            while timed_out(&s) == 0 && t0.elapsed() < Duration::from_secs(10) {
+                s.snapshot(HandleKind::File, vec![fa]).unwrap();
+            }
+            assert_eq!(timed_out(&s), 1, "the query never blocked");
+            assert_eq!(s.namer.stuck(), 1);
+
+            let snap = s.snapshot(HandleKind::File, vec![fa]).unwrap();
+            assert_eq!(snap.unnamable, [(fa, pid)], "{snap:?}");
+            assert_eq!((timed_out(&s), s.namer.stuck()), (1, 1), "asked again: a second helper wedged");
+            let snap = s.snapshot(HandleKind::File, Vec::new()).unwrap();
+            assert!(snap.unnamable.contains(&(fa, pid)));
+            assert!(snap.named.len() > 100, "a full pass still names files: {} named", snap.named.len());
+            assert_eq!((timed_out(&s), s.namer.stuck()), (1, 1));
+
+            // SAFETY: test-only; releasing the first lock grants the second.
+            unsafe { UnlockFile(HANDLE(holder.as_raw_handle()), 0, 0, 1, 0) }.unwrap();
+            drop(t.join().unwrap());
+            let t0 = Instant::now();
+            while s.namer.stuck() != 0 && t0.elapsed() < Duration::from_secs(10) {
+                std::thread::sleep(Duration::from_millis(50));
+            }
+            assert_eq!(s.namer.stuck(), 0, "the helper returned");
+            // The child still holds the handle: asked again, and named.
+            let snap = s.snapshot(HandleKind::File, vec![fa]).unwrap();
+            assert!(s.timed_out.is_empty(), "the helper returned: forgotten");
+            assert!(snap.named.iter().any(|n| n.address == fa), "{snap:?}");
+            drop(child);
+            drop(holder);
+        }
+
         /// D2: on a no-access duplicate, `ObjectNameInformation` gives the name
         /// `NtQueryKey(KeyNameInformation)` gives on a handle with access.
         #[test]
```

- [ ] **Step 3: Check and commit**

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```
Expected: all pass. Workspace: 455 tests and ignores 20 (`atlas-agent` unit tests: 266). The new test needs `SeDebugPrivilege`: it runs in CI's `agent-live`.
```powershell
git add crates/atlas-agent
git commit -m "feat(agent): the seeder does not ask a timed-out file handle again (plan 1b-4b-1a, V1)"
```

### Task 2: Start-up passes by generation, one at a time, owed and may-wait, failed after 30 s (M1, B7, B10, R1)

**Files:**
- Modify: `crates/atlas-agent/src/services.rs`, `crates/atlas-agent/src/win/services.rs`, `crates/atlas-agent/src/win/seeder.rs`, `crates/atlas-agent/src/pipeline/seed.rs`, `crates/atlas-agent/src/pipeline/mod.rs`, `crates/atlas-agent/src/pipeline/file.rs`, `crates/atlas-agent/src/pipeline/reg.rs`, `crates/atlas-agent/src/config.rs`, `crates/atlas-agent/src/counters.rs`, `crates/atlas-agent/src/health.rs`, `crates/atlas-agent/src/pipeline/tests.rs`, `crates/atlas-agent/tests/replay.rs`, `crates/atlas-proto/proto/atlas/events/v1/sensor_health.proto`, `crates/atlas-schema/src/classes/sensor_health.rs`, `crates/atlas-schema/tests/common/mod.rs`

- [ ] **Step 1: The generation in the requests and replies.**

```diff
--- a/crates/atlas-agent/src/services.rs
+++ b/crates/atlas-agent/src/services.rs
@@ -58,8 +58,9 @@ pub enum Request {
     /// apart the paths of one event (a Rename has two); the reply repeats it.
     Expand { id: PendingId, slot: u8, nt_path: String },
     /// Read the handle table for these object addresses (§7.4). Empty: the
-    /// start-up pass over every handle.
-    Seed { kind: HandleKind, addresses: Vec<u64> },
+    /// start-up pass over every handle. `pass` is that pass's generation, which
+    /// its snapshot carries back (plan 1b-4b-1a, review M1); 0 for a re-read.
+    Seed { kind: HandleKind, addresses: Vec<u64>, pass: u64 },
 }
 
 /// A registry value read (§7.5).
@@ -103,6 +104,8 @@ pub struct Snapshot {
     pub taken: i64,
     /// The request's addresses; empty for the start-up pass.
     pub asked: Vec<u64>,
+    /// The request's `pass`: the start-up pass's generation, 0 for a re-read.
+    pub pass: u64,
     pub named: Vec<Named>,
     /// Addresses in the table that could not be named (protected processes,
     /// failed or timed-out queries, non-disk files), with their owner's PID:
```

```diff
--- a/crates/atlas-agent/src/win/services.rs
+++ b/crates/atlas-agent/src/win/services.rs
@@ -153,7 +153,7 @@ pub struct Services {
     invalidations: Arc<Mutex<Invalidations>>,
     /// The most invalidations that wait for either cache (the lane's capacity).
     invalidations_cap: usize,
-    seeder: Option<SyncSender<(HandleKind, Vec<u64>)>>,
+    seeder: Option<SyncSender<(HandleKind, Vec<u64>, u64)>>,
     replies: Receiver<Reply>,
     counters: Arc<ServiceCounters>,
 }
@@ -285,9 +285,9 @@ impl Services {
             }
             Request::ReadValue { id, read } => self.count(self.reader.try_send(ReaderJob::Read(id, read))),
             Request::Expand { id, slot, nt_path } => self.count(self.expander.try_send((id, slot, nt_path))),
-            Request::Seed { kind, addresses } => {
+            Request::Seed { kind, addresses, pass } => {
                 if let Some(s) = &self.seeder {
-                    self.count(s.try_send((kind, addresses)));
+                    self.count(s.try_send((kind, addresses, pass)));
                 }
             }
         }
@@ -514,7 +514,7 @@ mod tests {
         let s = Services::start(&ServiceConfig::default());
         assert_eq!(s.seeding(), privilege::enable(privilege::DEBUG));
         if !s.seeding() {
-            s.submit(Request::Seed { kind: HandleKind::Key, addresses: vec![] });
+            s.submit(Request::Seed { kind: HandleKind::Key, addresses: vec![], pass: 1 });
             std::thread::sleep(Duration::from_millis(200));
             assert_eq!(s.replies().count(), 0);
             assert_eq!(s.counters().service_queue_drops.load(Ordering::Relaxed), 0);
```

```diff
--- a/crates/atlas-agent/src/win/seeder.rs
+++ b/crates/atlas-agent/src/win/seeder.rs
@@ -282,7 +282,7 @@ impl Seeder {
         }
         c.seeder_handles_named.fetch_add(named.len() as u64, Ordering::Relaxed);
         c.seeder_handles_failed.fetch_add(unnamable.len() as u64, Ordering::Relaxed);
-        Some(Snapshot { kind, taken, asked, named, unnamable })
+        Some(Snapshot { kind, taken, asked, pass: 0, named, unnamable })
     }
 }
 
@@ -290,7 +290,7 @@ impl Seeder {
 /// 1b-4a-p4, C2): below normal, a busy machine held the start-up pass for 12 s or more.
 pub(crate) fn run(
     mut seeder: Seeder,
-    jobs: Receiver<(HandleKind, Vec<u64>)>,
+    jobs: Receiver<(HandleKind, Vec<u64>, u64)>,
     replies: Sender<Reply>,
     cfg: &ServiceConfig,
 ) {
@@ -304,15 +304,15 @@ pub(crate) fn run(
             jobs.recv_timeout(budget.retry_in(Instant::now()))
         };
         match job {
-            Ok((kind, addresses)) if addresses.is_empty() => {
+            Ok((kind, addresses, pass)) if addresses.is_empty() => {
                 // The start-up pass: at once, and not charged.
                 if let Some(s) = seeder.snapshot(kind, Vec::new())
-                    && replies.send(Reply::Snapshot(s)).is_err()
+                    && replies.send(Reply::Snapshot(Snapshot { pass, ..s })).is_err()
                 {
                     return;
                 }
             }
-            Ok((kind, addresses)) => {
+            Ok((kind, addresses, _)) => {
                 let new = waiting.add(kind, addresses);
                 if new && !budget.allows(Instant::now()) {
                     counters.seeder_deferred_rereads.fetch_add(1, Ordering::Relaxed);
```

- [ ] **Step 2: The passes and the absent rule.**

```diff
--- a/crates/atlas-agent/src/pipeline/seed.rs
+++ b/crates/atlas-agent/src/pipeline/seed.rs
@@ -9,6 +9,15 @@
 //! - it never overwrites an entry an ETW event set after the snapshot;
 //! - addresses that cannot be named go into a negative cache until the address
 //!   is reused or its owner exits; events on them do not wait.
+//!
+//! Full passes (plan 1b-4b-1a; §7.4) run at start and again whenever the
+//! watchdog asks ([`Pipeline::rerun_passes`]). Each has a generation, which its
+//! snapshot carries back (review M1); one at a time per kind, with at most one
+//! more waiting (B7); one with no reply 30 s after it was sent has failed (B10).
+//! A kind is owed a pass until its last one is applied or has failed. Events on
+//! unknown handles wait (and H2 is off) only while a pass is owed that was
+//! asked when no other pass of its kind had been asked in the minute before
+//! (R1): in a stop loop the stream is not held back behind every pass.
 
 use atlas_schema::{EventKind, File};
 
@@ -25,6 +34,33 @@ use crate::services::{HandleKind, Lookups, Request, Snapshot};
 const CHANGES_CAP: usize = 1 << 19;
 /// The negative cache's cap.
 const UNNAMABLE_CAP: usize = 1 << 16;
+/// Events wait for a full pass only if none of its kind was asked in this
+/// long before it (R1).
+pub(super) const WAIT_ONCE_PER: std::time::Duration = std::time::Duration::from_secs(60);
+
+/// One full pass of a kind.
+#[derive(Debug, Clone, Copy)]
+struct Pass {
+    generation: u64,
+    /// QPC when it was sent; `None` while it waits for the one before it.
+    sent: Option<i64>,
+    /// Its snapshot came and waits for stream time to reach it.
+    replied: bool,
+    /// Events on unknown handles of its kind wait for it (R1).
+    may_wait: bool,
+}
+
+/// One kind's full passes.
+#[derive(Debug, Default)]
+struct Passes {
+    /// Asked and neither applied nor failed, oldest first: at most one sent
+    /// and unanswered, one waiting to be sent, and those replied.
+    owed: Vec<Pass>,
+    /// QPC of the last ask, for the one-minute rule.
+    last_asked: Option<i64>,
+    /// The last generation given.
+    generation: u64,
+}
 
 pub struct Seeding {
     asks: FastMap<HandleKind, FastSet<u64>>,
@@ -36,8 +72,10 @@ pub struct Seeding {
     unnamable: FastMap<(HandleKind, u64), (u32, u64)>,
     unnamable_seq: u64,
     changes: Recent<(HandleKind, u64)>,
-    /// Kinds whose start-up pass has not been applied yet.
-    startup: FastSet<HandleKind>,
+    /// Each kind's full passes.
+    passes: FastMap<HandleKind, Passes>,
+    /// Passes with no reply `pass_timeout` after they were sent (B10).
+    pub(super) pass_failures: u64,
     /// On-miss seeding (§7.4). Off, no snapshot comes after the start-up
     /// passes, so the address history is kept only until they are applied
     /// (plan 1b-4a-p2, R3).
@@ -54,23 +92,65 @@ impl Seeding {
             unnamable: FastMap::default(),
             unnamable_seq: 0,
             changes: Recent::new(CHANGES_CAP),
-            startup: FastSet::default(),
+            passes: FastMap::default(),
+            pass_failures: 0,
             on_miss,
         }
     }
 
-    /// The start-up pass over every handle, keys first (§7.4).
-    pub(super) fn start(&mut self, requests: &mut Vec<Request>) {
+    /// Asks for a full pass of `kind` at QPC `now` (§7.4): sent at once unless
+    /// one of its kind is sent and unanswered, then sent after it; merged into
+    /// the one waiting, if any (B7). Events may wait for it only if no pass of
+    /// its kind was asked in the `minute` before (R1).
+    pub(super) fn ask_pass(&mut self, kind: HandleKind, now: i64, minute: i64, requests: &mut Vec<Request>) {
+        let p = self.passes.entry(kind).or_default();
+        let may_wait = p.last_asked.is_none_or(|t| now.saturating_sub(t) >= minute);
+        p.last_asked = Some(now);
+        if let Some(w) = p.owed.iter_mut().find(|x| x.sent.is_none()) {
+            w.may_wait |= may_wait;
+            return;
+        }
+        p.generation += 1;
+        p.owed.push(Pass { generation: p.generation, sent: None, replied: false, may_wait });
+        self.send_next(kind, now, requests);
+    }
+
+    /// Sends `kind`'s waiting pass once none is sent and unanswered.
+    fn send_next(&mut self, kind: HandleKind, now: i64, requests: &mut Vec<Request>) {
+        let Some(p) = self.passes.get_mut(&kind) else { return };
+        if p.owed.iter().any(|x| x.sent.is_some() && !x.replied) {
+            return;
+        }
+        if let Some(w) = p.owed.iter_mut().find(|x| x.sent.is_none()) {
+            w.sent = Some(now);
+            requests.push(Request::Seed { kind, addresses: Vec::new(), pass: w.generation });
+        }
+    }
+
+    /// A pass sent `timeout` ago or more with no reply has failed (B10): its
+    /// kind is no longer owed it, and the waiting one is sent.
+    pub(super) fn expire_passes(&mut self, now: i64, timeout: i64, requests: &mut Vec<Request>) {
         for kind in [HandleKind::Key, HandleKind::File] {
-            requests.push(Request::Seed { kind, addresses: Vec::new() });
-            self.startup.insert(kind);
+            let Some(p) = self.passes.get_mut(&kind) else { continue };
+            let before = p.owed.len();
+            p.owed.retain(|x| x.replied || x.sent.is_none_or(|t| now.saturating_sub(t) < timeout));
+            let failed = (before - p.owed.len()) as u64;
+            if failed > 0 {
+                self.pass_failures += failed;
+                self.send_next(kind, now, requests);
+            }
         }
     }
 
-    /// Whether the start-up pass for `kind` is still to come: events on unknown
-    /// handles may wait for it even with on-miss seeding off.
-    pub(super) fn startup_pending(&self, kind: HandleKind) -> bool {
-        self.startup.contains(&kind)
+    /// Whether events on unknown handles of `kind` may wait for a pass owed
+    /// (and H2 is off, provisional entries are made): only while a pass that
+    /// events may wait for is owed (R1).
+    pub(super) fn pass_may_wait(&self, kind: HandleKind) -> bool {
+        self.passes.get(&kind).is_some_and(|p| p.owed.iter().any(|x| x.may_wait))
+    }
+
+    fn owed_any(&self) -> bool {
+        self.passes.values().any(|p| !p.owed.is_empty())
     }
 
     fn mark_unnamable(&mut self, kind: HandleKind, address: u64, owner: u32) {
@@ -112,14 +192,38 @@ impl Seeding {
             if let Some(set) = self.asks.remove(&kind).filter(|s| !s.is_empty()) {
                 let mut addresses: Vec<u64> = set.into_iter().collect();
                 addresses.sort_unstable();
-                requests.push(Request::Seed { kind, addresses });
+                requests.push(Request::Seed { kind, addresses, pass: 0 });
                 self.last_request.insert(kind, now);
             }
         }
     }
 
-    pub(super) fn queue(&mut self, s: Snapshot) {
+    /// A snapshot came. A full pass's is kept only if its pass is the one sent
+    /// and unanswered; a late one, from a pass that failed, is dropped. The
+    /// next pass of its kind is then sent.
+    pub(super) fn on_snapshot(&mut self, s: Snapshot, now: i64, requests: &mut Vec<Request>) {
+        if !s.asked.is_empty() {
+            self.queued.push(s);
+            return;
+        }
+        let kind = s.kind;
+        let Some(x) = self
+            .passes
+            .get_mut(&kind)
+            .and_then(|p| p.owed.iter_mut().find(|x| x.generation == s.pass && x.sent.is_some() && !x.replied))
+        else {
+            return;
+        };
+        x.replied = true;
         self.queued.push(s);
+        self.send_next(kind, now, requests);
+    }
+
+    /// A full pass was applied: its kind is no longer owed it.
+    fn applied(&mut self, kind: HandleKind, generation: u64) {
+        if let Some(p) = self.passes.get_mut(&kind) {
+            p.owed.retain(|x| x.generation != generation);
+        }
     }
 
     /// A Create/Open/Close for this address: it may now belong to someone else.
@@ -130,9 +234,11 @@ impl Seeding {
         self.unnamable.remove(&(kind, address));
     }
 
-    /// Whether a snapshot can still come, so its reuse rule needs the history.
+    /// Whether a snapshot is owed or queued, so its reuse rule needs the
+    /// history. A pass asked later needs none from before it: nothing older
+    /// waits for it.
     fn history_needed(&self) -> bool {
-        self.on_miss || !self.startup.is_empty() || !self.queued.is_empty()
+        self.on_miss || self.owed_any() || !self.queued.is_empty()
     }
 
     pub(super) fn last_change(&self, kind: HandleKind, address: u64) -> Option<i64> {
@@ -184,15 +290,25 @@ impl<L: Lookups> Pipeline<L> {
         let taken = s.taken;
         let in_table: FastSet<u64> = s.named.iter().map(|n| n.address).chain(s.unnamable.iter().map(|u| u.0)).collect();
         // Covered but not in the table: closed before the read. Nothing can name
-        // the address until it is used again (the negative cache, owner 0).
+        // the address until it is used again (the negative cache, owner 0). A
+        // full pass covers only what existed when it read the table (review M1):
+        // a handle first seen after it, opened in a later hole, waits for the next.
         let absent: FastSet<u64> = if s.asked.is_empty() {
             match kind {
-                HandleKind::Key => self.reg.waiting.keys().copied().filter(|r| !in_table.contains(r)).collect(),
+                HandleKind::Key => self
+                    .reg
+                    .waiting
+                    .iter()
+                    .filter(|(r, ws)| {
+                        !in_table.contains(r) && ws.iter().map(|w| w.ts).min().is_some_and(|t| t <= taken)
+                    })
+                    .map(|(r, _)| *r)
+                    .collect(),
                 HandleKind::File => self
                     .files
                     .map
                     .iter()
-                    .filter(|(a, e)| e.nt.is_none() && !in_table.contains(a))
+                    .filter(|(a, e)| e.nt.is_none() && e.since <= taken && !in_table.contains(a))
                     .map(|(a, _)| *a)
                     .collect(),
             }
@@ -232,7 +348,7 @@ impl<L: Lookups> Pipeline<L> {
             }
         }
         if s.asked.is_empty() {
-            self.seeding.startup.remove(&kind);
+            self.seeding.applied(kind, s.pass);
             if !self.seeding.history_needed() {
                 self.seeding.changes = Recent::new(CHANGES_CAP);
             }
```

- [ ] **Step 3: The pipeline's start-up asks, `rerun_passes`, expiry and waits.**

```diff
--- a/crates/atlas-agent/src/pipeline/mod.rs
+++ b/crates/atlas-agent/src/pipeline/mod.rs
@@ -27,7 +27,7 @@ use crate::input::{Header, Incoming};
 use crate::keymap::KeyMap;
 use crate::ordering::{Ordering, Pushed};
 use crate::process::{Identity, ProcInfo, ProcessCache, start_key};
-use crate::services::{Lookups, Reply, Request};
+use crate::services::{HandleKind, Lookups, Reply, Request};
 use crate::time::{Anchor, Clock};
 use crate::watchlist::{BadPattern, Watchlist};
 
@@ -123,7 +123,11 @@ impl<L: Lookups> Pipeline<L> {
         };
         p.seed_builtins();
         if p.cfg.seed_on_start {
-            p.seeding.start(&mut p.requests);
+            // The start-up passes, keys first (§7.4).
+            let minute = p.ticks.of(seed::WAIT_ONCE_PER);
+            for kind in [HandleKind::Key, HandleKind::File] {
+                p.seeding.ask_pass(kind, p.started, minute, &mut p.requests);
+            }
         }
         Ok(p)
     }
@@ -149,7 +153,7 @@ impl<L: Lookups> Pipeline<L> {
             Reply::ValueRead { id, result } => self.on_value_read(id, result),
             Reply::EarlyRead { event, read, result } => self.reg.on_early_read(event, read, result),
             Reply::Expanded { id, slot, long_path } => self.on_expanded(id, slot, long_path),
-            Reply::Snapshot(s) => self.seeding.queue(s),
+            Reply::Snapshot(s) => self.seeding.on_snapshot(s, self.now, &mut self.requests),
         }
     }
 
@@ -190,6 +194,7 @@ impl<L: Lookups> Pipeline<L> {
         c.file_map_evictions = self.files.evictions();
         c.flow_table_evictions = self.net.evictions();
         c.pending_overflow = self.completion.overflow();
+        c.seeder_pass_failures = self.seeding.pass_failures;
         c
     }
 
@@ -198,6 +203,20 @@ impl<L: Lookups> Pipeline<L> {
         self.clock.set_anchor(anchor);
     }
 
+    /// Runs the start-up pass again for `kinds`, in order (plan 1b-4b-1a; §7.4):
+    /// after a Session A restart both kinds, keys first (B4); after Kernel-File
+    /// or Kernel-Registry is re-enabled, that kind (R3). Asked at the last
+    /// tick's clock. Nothing is asked with seeding off.
+    pub fn rerun_passes(&mut self, kinds: &[HandleKind]) {
+        if !self.cfg.seed_on_start {
+            return;
+        }
+        let minute = self.ticks.of(seed::WAIT_ONCE_PER);
+        for kind in kinds {
+            self.seeding.ask_pass(*kind, self.now, minute, &mut self.requests);
+        }
+    }
+
     /// Adds a start key to the self-filter (the canary child, §5.5; plan 1b-4).
     pub fn add_self_key(&mut self, key: u64) {
         self.self_keys.insert(key);
@@ -222,6 +241,7 @@ impl<L: Lookups> Pipeline<L> {
     fn advance(&mut self, stream: i64) {
         self.step(stream);
         let s = self.stream;
+        self.seeding.expire_passes(self.now, self.ticks.of(self.cfg.startup_period), &mut self.requests);
         self.seeding.flush_asks(self.now, self.ticks, &mut self.requests);
         self.reg.prune_early(s.saturating_sub(self.ticks.of(self.cfg.hold)));
         // Address history is only needed while a snapshot or a waiting event can predate it.
@@ -364,9 +384,11 @@ impl<L: Lookups> Pipeline<L> {
         Wait { reason, deadline: Some(self.now.saturating_add(self.ticks.of(deadline))), drop_at_deadline: false }
     }
 
-    pub(crate) fn seeder_wait(&self, drop_at_deadline: bool) -> Wait {
-        let startup = self.now.saturating_sub(self.started) < self.ticks.of(self.cfg.startup_period);
-        let d = if startup { self.cfg.seeder_startup_deadline } else { self.cfg.seeder_deadline };
+    /// The wait for the seeder to name a `kind` handle: the start-up deadline
+    /// while a pass that events may wait for is owed (R1), else the on-miss one.
+    pub(crate) fn seeder_wait(&self, kind: HandleKind, drop_at_deadline: bool) -> Wait {
+        let d =
+            if self.seeding.pass_may_wait(kind) { self.cfg.seeder_startup_deadline } else { self.cfg.seeder_deadline };
         Wait { drop_at_deadline, ..self.wait(Reason::Seeder, d) }
     }
 
```

```diff
--- a/crates/atlas-agent/src/pipeline/file.rs
+++ b/crates/atlas-agent/src/pipeline/file.rs
@@ -414,7 +414,7 @@ impl<L: Lookups> Pipeline<L> {
         // nothing can name a handle the agent never saw opened: its Update
         // would be dropped, and an entry would hold memory until a Close
         // that may never come (H2).
-        if !self.cfg.seed_on_miss && !self.seeding.startup_pending(HandleKind::File) {
+        if !self.cfg.seed_on_miss && !self.seeding.pass_may_wait(HandleKind::File) {
             return;
         }
         let mut e = entry(None, None, h.ts);
@@ -456,7 +456,7 @@ impl<L: Lookups> Pipeline<L> {
                 self.push_with(ev, vec![], expansion(expand, Expansion::file(Some(fo))));
             }
             None => {
-                let can_wait = self.cfg.seed_on_miss || self.seeding.startup_pending(HandleKind::File);
+                let can_wait = self.cfg.seed_on_miss || self.seeding.pass_may_wait(HandleKind::File);
                 if !can_wait || self.seeding.is_unnamable(HandleKind::File, fo) {
                     if drop_unresolved {
                         self.counters.unknown_file_object += 1;
@@ -469,7 +469,7 @@ impl<L: Lookups> Pipeline<L> {
                 }
                 // A seeded name is the handle's final (long) path: no expansion needed.
                 let ev = self.file_event(ts, actor, empty_file(), action);
-                let w = self.seeder_wait(drop_unresolved);
+                let w = self.seeder_wait(HandleKind::File, drop_unresolved);
                 let id = self.completion.push_pending(ev, vec![w]);
                 if let Some(e) = self.files.map.get_mut(&fo) {
                     e.waiting.push((id, ts, fill));
```

```diff
--- a/crates/atlas-agent/src/pipeline/reg.rs
+++ b/crates/atlas-agent/src/pipeline/reg.rs
@@ -113,7 +113,7 @@ impl<L: Lookups> Pipeline<L> {
     }
 
     fn key_wait(&mut self, partial: String, root: u64) -> KeyPath {
-        let can_wait = self.cfg.seed_on_miss || self.seeding.startup_pending(HandleKind::Key);
+        let can_wait = self.cfg.seed_on_miss || self.seeding.pass_may_wait(HandleKind::Key);
         if !can_wait || self.seeding.is_unnamable(HandleKind::Key, root) {
             return KeyPath::Unresolved(partial);
         }
@@ -145,7 +145,7 @@ impl<L: Lookups> Pipeline<L> {
             }
             KeyPath::Wait { partial, root } => {
                 set_path(&mut ev, &partial, true);
-                let w = self.seeder_wait(false);
+                let w = self.seeder_wait(HandleKind::Key, false);
                 let id = self.completion.push_pending(ev, vec![w]);
                 self.reg.waiting.entry(root).or_default().push(KeyWaiter { id, ts, key, read });
                 self.reg.waiter_root.insert(id, root);
```

```diff
--- a/crates/atlas-agent/src/config.rs
+++ b/crates/atlas-agent/src/config.rs
@@ -17,8 +17,11 @@ pub struct Config {
     pub value_read_deadline: Duration,
     pub expand_deadline: Duration,
     pub seeder_deadline: Duration,
-    /// The seeder deadline during the first `startup_period` after start (§3.2).
+    /// The seeder deadline while a start-up pass that events may wait for is
+    /// owed (§3.2; plan 1b-4b-1a, R1).
     pub seeder_startup_deadline: Duration,
+    /// A start-up pass with no reply this long after it was sent has failed
+    /// (§7.4; plan 1b-4b-1a, B10).
     pub startup_period: Duration,
     /// Launch join: the two halves match within this window (§5.2).
     pub join_window: Duration,
```

- [ ] **Step 4: The counter, through to the schema.**

```diff
--- a/crates/atlas-agent/src/counters.rs
+++ b/crates/atlas-agent/src/counters.rs
@@ -63,6 +63,8 @@ pub struct Counters {
     pub flow_table_evictions: u64,
     pub file_op_failed: u64,
     pub pending_overflow: u64,
+    /// Start-up passes with no reply 30 s after they were sent (plan 1b-4b-1a, B10).
+    pub seeder_pass_failures: u64,
     /// Events dropped at emission because their actor is the agent (§5.5).
     pub self_filtered: u64,
 }
```

```diff
--- a/crates/atlas-agent/src/health.rs
+++ b/crates/atlas-agent/src/health.rs
@@ -221,6 +221,7 @@ pub fn report(prev: &Snapshot, now: &Snapshot) -> (HealthReport, Diagnostics) {
         retention_evictions: None,
         file_op_failed: p(|c| c.file_op_failed),
         pending_overflow: p(|c| c.pending_overflow),
+        seeder_pass_failures: p(|c| c.seeder_pass_failures),
         seeding_enabled: Some(now.seeding),
         seeder_handles_named: Some(d(s0.seeder_handles_named, s1.seeder_handles_named)),
         seeder_handles_failed: Some(d(s0.seeder_handles_failed, s1.seeder_handles_failed)),
```

```diff
--- a/crates/atlas-proto/proto/atlas/events/v1/sensor_health.proto
+++ b/crates/atlas-proto/proto/atlas/events/v1/sensor_health.proto
@@ -112,6 +112,8 @@ message SensorHousekeeping {
   // Requests to the agent's service threads dropped because their queue was full. A dropped
   // work request costs its event's deadline; a dropped invalidation clears the 8.3 name cache.
   optional uint64 service_queue_drops = 18;
+  // Start-up passes over the handle table with no reply 30 s after they were sent.
+  optional uint64 seeder_pass_failures = 19;
 }
 
 // What the agent's ETW sessions delivered to it.
```

```diff
--- a/crates/atlas-schema/src/classes/sensor_health.rs
+++ b/crates/atlas-schema/src/classes/sensor_health.rs
@@ -202,6 +202,8 @@ counter_group!(
         seeder_negative_cache_size: Option<u64>,
         /// Requests dropped because their service lane was full.
         service_queue_drops: Option<u64>,
+        /// Start-up passes with no reply 30 s after they were sent.
+        seeder_pass_failures: Option<u64>,
     }
 );
 
```

```diff
--- a/crates/atlas-schema/tests/common/mod.rs
+++ b/crates/atlas-schema/tests/common/mod.rs
@@ -419,7 +419,18 @@ fn arb_health_report() -> BoxedStrategy<HealthReport> {
         });
     let housekeeping = (
         (counter(), counter(), counter(), counter(), counter(), counter(), counter(), counter(), counter()),
-        (any::<Option<bool>>(), counter(), counter(), counter(), counter(), counter(), counter(), counter(), counter()),
+        (
+            any::<Option<bool>>(),
+            counter(),
+            counter(),
+            counter(),
+            counter(),
+            counter(),
+            counter(),
+            counter(),
+            counter(),
+            counter(),
+        ),
     )
         .prop_map(|(a, b)| SensorHousekeeping {
             process_cache_evictions: a.0,
@@ -440,6 +451,7 @@ fn arb_health_report() -> BoxedStrategy<HealthReport> {
             seeder_stuck_helpers: b.6,
             seeder_negative_cache_size: b.7,
             service_queue_drops: b.8,
+            seeder_pass_failures: b.9,
         });
     let resources =
         (counter(), counter()).prop_map(|(cpu_time, working_set)| SensorResources { cpu_time, working_set });
```

- [ ] **Step 5: The tests.** The literals gain `pass` (1 for a full pass, 0 for a re-read). New: `passes_run_one_at_a_time_and_are_known_by_their_generation`, `a_pass_with_no_reply_fails_after_30_s`, `events_wait_only_for_the_first_pass_in_a_minute`, `the_start_up_deadline_holds_only_while_a_pass_may_be_waited_for`, `a_full_pass_covers_only_what_existed_when_it_read_the_table`, `the_address_history_is_kept_while_a_rerun_pass_is_owed`, `no_pass_is_asked_with_seeding_off`.

```diff
--- a/crates/atlas-agent/src/pipeline/tests.rs
+++ b/crates/atlas-agent/src/pipeline/tests.rs
@@ -682,6 +682,7 @@ fn a_set_attributes_the_seeder_answers_leaves_the_caches_alone() {
         kind: HandleKind::File,
         taken: ms(1_000),
         asked: vec![0xB],
+        pass: 0,
         named: vec![Named { address: 0xB, owner_pid: 100, name: f.into() }],
         unnamable: vec![],
     }));
@@ -1062,7 +1063,7 @@ fn an_unknown_handle_is_named_by_the_seeder_or_dropped() {
         .requests()
         .into_iter()
         .filter_map(|r| match r {
-            Request::Seed { kind: HandleKind::File, addresses } if !addresses.is_empty() => Some(addresses),
+            Request::Seed { kind: HandleKind::File, addresses, .. } if !addresses.is_empty() => Some(addresses),
             _ => None,
         })
         .collect();
@@ -1071,6 +1072,7 @@ fn an_unknown_handle_is_named_by_the_seeder_or_dropped() {
         kind: HandleKind::File,
         taken: ms(1_000),
         asked: vec![0xA, 0xB],
+        pass: 0,
         named: vec![Named { address: 0xA, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }],
         unnamable: vec![],
     }));
@@ -1205,6 +1207,7 @@ fn an_unknown_base_is_named_by_the_seeder_unless_it_was_reused() {
         kind: HandleKind::Key,
         taken: ms(900),
         asked: vec![0x50, 0x60, 0x70],
+        pass: 0,
         named: vec![
             Named { address: 0x50, owner_pid: 100, name: format!(r"\REGISTRY\USER\{SID}\Software") },
             Named { address: 0x60, owner_pid: 100, name: r"\REGISTRY\MACHINE\Elsewhere".into() },
@@ -1447,7 +1450,7 @@ fn seed_asks(t: &mut T, kind: HandleKind) -> Vec<Vec<u64>> {
     t.requests()
         .into_iter()
         .filter_map(|r| match r {
-            Request::Seed { kind: k, addresses } if k == kind && !addresses.is_empty() => Some(addresses),
+            Request::Seed { kind: k, addresses, .. } if k == kind && !addresses.is_empty() => Some(addresses),
             _ => None,
         })
         .collect()
@@ -1493,6 +1496,7 @@ fn a_reused_base_never_names_old_children() {
         kind: HandleKind::Key,
         taken: ms(1_000),
         asked: vec![0x60],
+        pass: 0,
         named: vec![Named { address: 0x60, owner_pid: 100, name: RUN.into() }],
         unnamable: vec![],
     }));
@@ -1521,7 +1525,7 @@ fn an_address_absent_from_the_table_is_answered_at_once() {
     t.at(1_000);
     assert_eq!(seed_asks(&mut t, HandleKind::Key), [vec![0x70]]);
     for (kind, asked) in [(HandleKind::Key, 0x70), (HandleKind::File, 0x80)] {
-        let s = Snapshot { kind, taken: ms(1_000), asked: vec![asked], named: vec![], unnamable: vec![] };
+        let s = Snapshot { kind, taken: ms(1_000), asked: vec![asked], pass: 0, named: vec![], unnamable: vec![] };
         t.reply(Reply::Snapshot(s));
     }
     t.at(1_800); // stream passes 1 000 ms: answered, not held to the 5 s deadline
@@ -1602,6 +1606,7 @@ fn without_on_miss_seeding_only_the_start_up_pass_is_waited_for() {
         kind: HandleKind::File,
         taken: ms(1_000),
         asked: vec![],
+        pass: 1,
         named: vec![Named { address: 0xA, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }],
         unnamable: vec![],
     }));
@@ -1633,6 +1638,7 @@ fn without_on_miss_seeding_the_address_history_ends_with_the_start_up_passes() {
                 kind,
                 taken: ms(1_000),
                 asked: vec![],
+                pass: 1,
                 named: vec![],
                 unnamable: vec![],
             }));
@@ -1820,6 +1826,222 @@ fn a_posix_double_report_through_a_short_name_is_one_delete() {
 
 /// Without seeding (no SeDebugPrivilege), a delete through a handle the agent
 /// never saw opened. The DeletePath carries the path; 1b-3a reported it.
+/// The full passes asked since the last look: (kind, generation).
+fn passes(t: &mut T) -> Vec<(HandleKind, u64)> {
+    t.requests()
+        .into_iter()
+        .filter_map(|r| match r {
+            Request::Seed { kind, addresses, pass } if addresses.is_empty() => Some((kind, pass)),
+            _ => None,
+        })
+        .collect()
+}
+
+/// A full pass's snapshot, taken at `taken` ms.
+fn full(kind: HandleKind, taken: i64, pass: u64, named: Vec<Named>) -> Reply {
+    Reply::Snapshot(Snapshot { kind, taken: ms(taken), asked: vec![], pass, named, unnamable: vec![] })
+}
+
+fn held(address: u64) -> Vec<Named> {
+    vec![Named { address, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }]
+}
+
+/// Plan 1b-4b-1a (review M1, B7): a pass's snapshot is known by its
+/// generation, one pass of a kind runs at a time, and asks while one runs
+/// make at most one more.
+#[test]
+fn passes_run_one_at_a_time_and_are_known_by_their_generation() {
+    let mut t = T::new();
+    assert_eq!(passes(&mut t), [(HandleKind::Key, 1), (HandleKind::File, 1)], "the start-up passes, keys first");
+    running(&mut t, 100, 10, EXPLORER);
+    t.reply(full(HandleKind::Key, 1, 1, vec![]));
+    t.ev(5, 100, Some(key(10)), write(0xA)); // waits for the start-up pass
+    t.ev(6, 4, None, RawEvent::FileCleanup(handle(0xA)));
+    t.at(1_000);
+    t.p.rerun_passes(&[HandleKind::File]);
+    t.p.rerun_passes(&[HandleKind::File]);
+    t.p.rerun_passes(&[HandleKind::Key]);
+    t.at(1_100);
+    assert_eq!(passes(&mut t), [(HandleKind::Key, 2)], "the file kind waits for its pass; keys do not");
+    // A snapshot of a pass not sent (or one that failed) names nothing.
+    t.reply(full(HandleKind::File, 1_000, 2, held(0xA)));
+    t.at(1_900);
+    assert!(files(&t.out).is_empty(), "named by a snapshot of the wrong generation");
+    t.reply(full(HandleKind::File, 1_000, 1, held(0xA)));
+    t.at(2_000);
+    assert_eq!(files(&t.out), [("update", r"C:\held.txt".into(), 100)]);
+    assert_eq!(passes(&mut t), [(HandleKind::File, 2)], "the two asks made one more pass, sent on the reply");
+    t.reply(full(HandleKind::File, 2_000, 2, vec![]));
+    t.at(3_000);
+    assert!(passes(&mut t).is_empty(), "never more than one waiting");
+}
+
+/// Plan 1b-4b-1a (B10): a pass with no reply 30 s after it was sent has
+/// failed: counted, its kind no longer owed it (H2 applies again), the waiting
+/// one sent; its late reply is dropped.
+#[test]
+fn a_pass_with_no_reply_fails_after_30_s() {
+    let mut t = T::new();
+    passes(&mut t);
+    running(&mut t, 100, 10, EXPLORER);
+    t.reply(full(HandleKind::Key, 1, 1, vec![]));
+    t.at(10_000);
+    t.p.rerun_passes(&[HandleKind::File]); // waits behind the start-up pass
+    t.ev(29_000, 100, Some(key(10)), write(0xB));
+    t.ev(29_001, 4, None, RawEvent::FileCleanup(handle(0xB)));
+    t.at(29_900);
+    assert!(t.p.files.map.contains_key(&0xB), "a provisional entry while the start-up pass is owed");
+    assert!(passes(&mut t).is_empty());
+    t.at(30_000);
+    assert_eq!(t.p.counters().seeder_pass_failures, 1);
+    assert_eq!(passes(&mut t), [(HandleKind::File, 2)], "the waiting pass is sent once the first failed");
+    // Asked 10 s after the start-up pass: events do not wait for it (R1).
+    t.ev(30_100, 100, Some(key(10)), write(0xC));
+    t.at(31_000);
+    assert!(!t.p.files.map.contains_key(&0xC), "H2 applies again");
+    // The failed pass's late snapshot names nothing.
+    t.reply(full(HandleKind::File, 30_500, 1, held(0xB)));
+    t.at(31_100);
+    assert!(t.p.files.map.get(&0xB).is_some_and(|e| e.nt.is_none()), "named by a failed pass's late reply");
+    assert!(files(&t.out).is_empty(), "0xB's write still waits, with its 5 s deadline");
+    // The next pass names it before that deadline (§7.4, R1).
+    t.reply(full(HandleKind::File, 31_000, 2, held(0xB)));
+    t.at(32_000); // applied once stream time passes the read
+    assert_eq!(files(&t.out), [("update", r"C:\held.txt".into(), 100)]);
+    // A pass that fails is counted each time.
+    t.p.rerun_passes(&[HandleKind::File]);
+    t.at(32_100);
+    assert_eq!(passes(&mut t), [(HandleKind::File, 3)]);
+    t.at(62_100);
+    assert_eq!(t.p.counters().seeder_pass_failures, 2);
+}
+
+/// Plan 1b-4b-1a (R1): events wait for a pass only if no other pass of its
+/// kind was asked in the minute before it, the start-up pass included; the
+/// minute runs from the ask.
+#[test]
+fn events_wait_only_for_the_first_pass_in_a_minute() {
+    let mut t = T::new();
+    passes(&mut t);
+    running(&mut t, 100, 10, EXPLORER);
+    t.reply(full(HandleKind::Key, 500, 1, vec![]));
+    t.reply(full(HandleKind::File, 500, 1, vec![]));
+    t.at(10_000);
+    t.p.rerun_passes(&[HandleKind::Key, HandleKind::File]); // 10 s after the start-up passes
+    t.at(10_000);
+    assert_eq!(passes(&mut t), [(HandleKind::Key, 2), (HandleKind::File, 2)]);
+    t.ev(10_100, 100, Some(key(10)), write(0xA));
+    t.ev(10_100, 100, Some(key(10)), reg_set(0x70, "v", 4, 4));
+    t.at(11_000);
+    assert!(!t.p.files.map.contains_key(&0xA), "no provisional entry: H2 stays on");
+    let v = values(&t.out);
+    assert_eq!((v.len(), v[0].0.as_str(), v[0].2), (1, "", true), "out at once, unresolved");
+    t.reply(full(HandleKind::Key, 11_000, 2, vec![]));
+    t.reply(full(HandleKind::File, 11_000, 2, vec![]));
+    t.at(12_000);
+    // 60 s after the last ask: this one is waited for.
+    t.at(70_000);
+    t.p.rerun_passes(&[HandleKind::Key, HandleKind::File]);
+    t.at(70_000);
+    assert_eq!(passes(&mut t), [(HandleKind::Key, 3), (HandleKind::File, 3)]);
+    t.ev(70_100, 100, Some(key(10)), write(0xB));
+    t.ev(70_100, 100, Some(key(10)), reg_set(0x71, "w", 4, 4));
+    t.at(71_000);
+    assert!(t.p.files.map.contains_key(&0xB), "a provisional entry while the pass is owed");
+    assert_eq!(values(&t.out).len(), 1, "the value set waits for the pass");
+    t.reply(Reply::Snapshot(Snapshot {
+        kind: HandleKind::Key,
+        taken: ms(71_000),
+        asked: vec![],
+        pass: 3,
+        named: vec![Named { address: 0x71, owner_pid: 100, name: RUN.into() }],
+        unnamable: vec![],
+    }));
+    t.at(72_000); // applied: named, and its value read asked
+    t.at(73_100); // the read's 1 s deadline
+    let v = values(&t.out);
+    assert_eq!((v[1].0.as_str(), v[1].2), (r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run", false));
+}
+
+/// Plan 1b-4b-1a (R1): the start-up deadline (5 s) holds while a pass that
+/// events may wait for is owed; after it, an on-miss wait has the 2 s one.
+#[test]
+fn the_start_up_deadline_holds_only_while_a_pass_may_be_waited_for() {
+    let mut t = T::seeding_on_miss();
+    passes(&mut t);
+    running(&mut t, 100, 10, EXPLORER);
+    t.ev(5, 100, Some(key(10)), reg_set(0x70, "v", 4, 4)); // the start-up pass is owed
+    t.at(1_000);
+    t.reply(full(HandleKind::Key, 1_000, 1, vec![]));
+    t.ev(2_000, 100, Some(key(10)), reg_set(0x71, "w", 4, 4));
+    // Stream time reaches the pass first: 0x70, absent from it, is answered;
+    // 0x71 is processed after it, so asked on a miss, waiting from now.
+    t.at(2_800);
+    assert_eq!(values(&t.out).len(), 1, "0x70 answered by the pass");
+    t.at(4_700);
+    assert_eq!(values(&t.out).len(), 1, "0x71 still waits");
+    t.at(4_900); // 2 s after its wait began, not 5 s
+    let v = values(&t.out);
+    assert_eq!((v.len(), v[1].1.as_str()), (2, "w"), "{v:?}");
+}
+
+/// Plan 1b-4b-1a (review M1): a full pass covers only what existed when it
+/// read the table. A handle first seen after that, absent from the table, is
+/// not marked unnamable: it waits for the next pass.
+#[test]
+fn a_full_pass_covers_only_what_existed_when_it_read_the_table() {
+    let mut t = T::new();
+    passes(&mut t);
+    running(&mut t, 100, 10, EXPLORER);
+    t.ev(5, 100, Some(key(10)), write(0xB)); // before the read at 1 000 ms
+    t.ev(5, 100, Some(key(10)), reg_set(0x71, "v", 4, 4));
+    t.ev(1_200, 100, Some(key(10)), write(0xA)); // after it
+    t.ev(1_200, 100, Some(key(10)), reg_set(0x70, "w", 4, 4));
+    t.at(2_000); // processed while the passes are owed
+    assert!(t.p.files.map.contains_key(&0xA) && t.p.files.map.contains_key(&0xB));
+    t.reply(full(HandleKind::File, 1_000, 1, vec![]));
+    t.reply(full(HandleKind::Key, 1_000, 1, vec![]));
+    t.at(2_100);
+    assert!(t.p.seeding.is_unnamable(HandleKind::File, 0xB) && t.p.seeding.is_unnamable(HandleKind::Key, 0x71));
+    assert!(!t.p.seeding.is_unnamable(HandleKind::File, 0xA), "a handle newer than the read");
+    assert!(!t.p.seeding.is_unnamable(HandleKind::Key, 0x70), "a key waiter newer than the read");
+    assert_eq!(values(&t.out).len(), 1, "0x71 answered; 0x70 still waits for its deadline");
+}
+
+/// Plan 1b-4b-1a: the reuse rule's address history is kept while any pass is
+/// owed or queued, a re-run one too, and goes once none is.
+#[test]
+fn the_address_history_is_kept_while_a_rerun_pass_is_owed() {
+    let history = |t: &T| t.p.bookkeeping().into_iter().find(|(n, _)| *n == "address history").unwrap().1;
+    let mut t = T::new();
+    passes(&mut t);
+    running(&mut t, 100, 10, EXPLORER);
+    t.reply(full(HandleKind::Key, 500, 1, vec![]));
+    t.reply(full(HandleKind::File, 500, 1, vec![]));
+    t.at(1_000);
+    t.ev(1_100, 100, Some(key(10)), create(0x1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
+    t.at(2_000);
+    assert_eq!(history(&t), 0, "no pass owed: no history");
+    t.p.rerun_passes(&[HandleKind::File]);
+    t.ev(2_100, 100, Some(key(10)), create(0x2, 0xB, r"\Device\HarddiskVolume3\b.txt", 0));
+    t.at(3_000);
+    assert_eq!(history(&t), 1, "kept while the re-run pass is owed");
+    t.reply(full(HandleKind::File, 3_000, 2, vec![]));
+    t.at(4_000);
+    assert_eq!(history(&t), 0, "gone with it");
+}
+
+/// Plan 1b-4b-1a: with seeding off, nothing is asked again.
+#[test]
+fn no_pass_is_asked_with_seeding_off() {
+    let mut t = T::with(Config { seed_on_start: false, ..Config::default() }, FakeLookups::default());
+    assert!(passes(&mut t).is_empty());
+    t.at(1_000);
+    t.p.rerun_passes(&[HandleKind::Key, HandleKind::File]);
+    t.at(1_100);
+    assert!(passes(&mut t).is_empty());
+}
+
 #[test]
 fn a_delete_through_an_unknown_handle_without_seeding() {
     let cfg = Config { seed_on_miss: false, seed_on_start: false, ..Config::default() };
@@ -2045,6 +2267,7 @@ fn an_entry_waited_on_stays_until_answered() {
         kind: HandleKind::File,
         taken: ms(1_500),
         asked: vec![],
+        pass: 1,
         named: vec![Named { address: 0xA, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }],
         unnamable: vec![],
     }));
@@ -2106,6 +2329,7 @@ fn with_on_miss_seeding_an_unknown_write_still_asks() {
         kind: HandleKind::File,
         taken: ms(1_000),
         asked: vec![],
+        pass: 1,
         named: vec![],
         unnamable: vec![],
     }));
@@ -2127,6 +2351,7 @@ fn after_the_start_up_pass_a_late_write_is_still_absorbed() {
         kind: HandleKind::File,
         taken: ms(1_000),
         asked: vec![],
+        pass: 1,
         named: vec![],
         unnamable: vec![],
     }));
```

```diff
--- a/crates/atlas-agent/tests/replay.rs
+++ b/crates/atlas-agent/tests/replay.rs
@@ -448,10 +448,11 @@ fn bench_pipeline_per_event() {
                 // The seeder answers the start-up passes with an empty table, as
                 // on a host whose earlier handles all closed.
                 let reply = match r {
-                    Request::Seed { kind, addresses } => Some(Reply::Snapshot(Snapshot {
+                    Request::Seed { kind, addresses, pass } => Some(Reply::Snapshot(Snapshot {
                         kind,
                         taken: now,
                         asked: addresses,
+                        pass,
                         named: vec![],
                         unnamable: vec![],
                     })),
```

- [ ] **Step 6: Check and commit**

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
git grep -n "startup_pending" crates
```
Expected: all pass, and the last command finds nothing. Workspace: 462 tests and ignores 20 (`atlas-agent` unit tests: 273).
```powershell
git add crates
git commit -m "feat(agent): start-up passes by generation, one at a time, owed and may-wait, failed after 30 s (plan 1b-4b-1a, M1, B7, B10, R1)"
```

### Task 3: A mid-run rundown only fills what the process cache lacks (R2)

**Files:**
- Modify: `crates/atlas-agent/src/pipeline/proc.rs`, `crates/atlas-agent/src/process.rs`, `crates/atlas-agent/src/pipeline/mod.rs`, `crates/atlas-agent/src/pipeline/tests.rs`

- [ ] **Step 1: The index, the holes and the mid-run rundown.**

```diff
--- a/crates/atlas-agent/src/pipeline/proc.rs
+++ b/crates/atlas-agent/src/pipeline/proc.rs
@@ -1,6 +1,6 @@
 //! Process Launch (the join of Kernel-Process 1 and Session B's classic Start,
-//! §5.2), Terminate, Module Load, the rundown that seeds the cache (§6.2), and
-//! enrichment results (§6.3).
+//! §5.2), Terminate, Module Load, the rundown that seeds the cache (§6.2), a
+//! rundown in mid-run (§6.2, R2), and enrichment results (§6.3).
 
 use atlas_etw::parse::{ClassicKind, ClassicProcess, ImageLoad, ProcessStart, ProcessStop};
 use atlas_schema::classes::module::{ModuleAction, ModuleActivity};
@@ -8,6 +8,8 @@ use atlas_schema::classes::process::ProcessActivity;
 use atlas_schema::limits::{CMD_LINE_MAX, USER_NAME_MAX, USER_UID_MAX, truncate_utf8};
 use atlas_schema::{Event, EventKind, File, Hashes, Process, ProcessRef, Signature, User};
 
+use std::collections::VecDeque;
+
 use super::expand::{Expansion, Slot};
 use super::{Pending, Pipeline, alive};
 use crate::completion::{PendingId, Reason};
@@ -27,9 +29,27 @@ pub struct Launches {
     /// pid → the classic half and its header: waiting for the Kernel-Process half.
     classic: FastMap<u32, (i64, ClassicProcess, Header)>,
     enrich: Pending<EnrichTarget>,
+    /// The classic events' process key (the EPROCESS address) → start key,
+    /// for a mid-run rundown (R2). Removed at End: the addresses are reused.
+    by_object: FastMap<u64, u64>,
+    /// The starts of Session B's holes, latest last (R2): a `DCStart` after
+    /// one is from a later generation, a rundown in mid-run.
+    holes: VecDeque<i64>,
 }
 
+/// Holes remembered: a rundown comes well under a second after its restart.
+const HOLES_KEPT: usize = 8;
+
 impl Launches {
+    /// The latest hole that began before `ts`, if any.
+    fn hole_before(&self, ts: i64) -> Option<i64> {
+        self.holes.iter().rev().find(|&&start| start < ts).copied()
+    }
+
+    /// The process-key index's entries and allocated capacity.
+    pub(super) fn object_sizes(&self) -> (usize, usize) {
+        (self.by_object.len(), self.by_object.capacity())
+    }
     /// The event left the completion stage.
     pub(super) fn forget(&mut self, id: PendingId) {
         self.enrich.take(id);
@@ -46,6 +66,32 @@ impl Launches {
 }
 
 impl<L: Lookups> Pipeline<L> {
+    /// Session B was down from `start` (QPC; the last event's time before the
+    /// stop, or for a flag restore the first `DCEnd`'s) and is running again:
+    /// its rundown only fills what the process cache lacks (R2).
+    pub fn session_b_hole(&mut self, start: i64) {
+        let holes = &mut self.launches.holes;
+        if holes.len() == HOLES_KEPT {
+            holes.pop_front();
+        }
+        holes.push_back(start);
+    }
+
+    /// Indexes a classic event's process key (0: none) to its start key, once
+    /// the process is cached; within the process cache's cap (an End lost in a
+    /// hole leaves one behind).
+    fn index_object(&mut self, object: u64, key: u64) {
+        if object == 0 {
+            return;
+        }
+        let index = &mut self.launches.by_object;
+        index.insert(object, key);
+        if index.len() > self.cfg.process_cap {
+            let procs = &self.procs;
+            index.retain(|_, k| procs.get(*k).is_some());
+        }
+    }
+
     pub(super) fn on_process_start(&mut self, h: &Header, s: ProcessStart) {
         let key = start_key(self.id.kernel_boot_id, s.sequence_number);
         let nt = s.image_name.to_string_lossy();
@@ -66,18 +112,19 @@ impl<L: Lookups> Pipeline<L> {
             ..ProcInfo::new(key, s.pid)
         };
         let window = self.ticks.of(self.cfg.join_window);
-        let joined = match self.launches.classic.remove(&s.pid) {
+        let (joined, object) = match self.launches.classic.remove(&s.pid) {
             Some((ts, c, _)) if ts.abs_diff(h.ts) <= window.unsigned_abs() => {
                 self.apply_classic(&mut info, &c);
-                true
+                (true, c.unique_process_key)
             }
             Some(other) => {
                 self.launches.classic.insert(s.pid, other);
-                false
+                (false, 0)
             }
-            None => false,
+            None => (false, 0),
         };
         self.procs.insert(info.clone(), h.ts);
+        self.index_object(object, key);
         let Some(actor) = self.actor_sync(h, Class::Process) else { return };
         self.push_launch(h.ts, actor, &info, &nt, joined, Some((s.pid, key)));
     }
@@ -132,6 +179,7 @@ impl<L: Lookups> Pipeline<L> {
                         self.apply_classic(&mut info, &c);
                         let (cmd, user) = (info.cmd_line.clone(), info.user.clone());
                         self.procs.insert(info, ts);
+                        self.index_object(c.unique_process_key, key);
                         self.completion.update(id, |e| set_launch_details(e, cmd, user));
                         self.completion.resolve(id, Reason::Join);
                     }
@@ -143,8 +191,14 @@ impl<L: Lookups> Pipeline<L> {
                     }
                 }
             }
-            ClassicKind::DcStart => self.seed_rundown(&c),
-            ClassicKind::End | ClassicKind::DcEnd => {}
+            ClassicKind::DcStart => match self.launches.hole_before(h.ts) {
+                None => self.seed_rundown(&c),
+                Some(hole) => self.rundown_mid_run(&c, hole),
+            },
+            ClassicKind::End => {
+                self.launches.by_object.remove(&c.unique_process_key);
+            }
+            ClassicKind::DcEnd => {}
         }
     }
 
@@ -160,6 +214,60 @@ impl<L: Lookups> Pipeline<L> {
             info.cmd_line = live.command_line;
         }
         self.procs.insert(info, i64::MIN);
+        self.index_object(c.unique_process_key, live.start_key);
+    }
+
+    /// A `DCStart` from a later Session B generation (R2): a process the cache
+    /// knows keeps its entry, only its empty fields filled; one it does not
+    /// know (started in the hole) is looked up live and added from the hole's
+    /// start. Never emitted: a pending Launch is not completed by it.
+    fn rundown_mid_run(&mut self, c: &ClassicProcess, hole: i64) {
+        if c.pid == 0 {
+            return;
+        }
+        // Known by the process key, not the PID the hole may have reused; the
+        // entry must be that PID's and still running (the key is reused too).
+        let indexed = self
+            .launches
+            .by_object
+            .get(&c.unique_process_key)
+            .copied()
+            .filter(|&k| self.procs.get(k).is_some_and(|p| p.pid == c.pid) && !self.procs.ended(k));
+        let key = match indexed {
+            Some(k) => k,
+            None => {
+                let Some(live) = self.lookups.live_process(c.pid) else { return };
+                if self.procs.get(live.start_key).is_none() {
+                    let mut info =
+                        ProcInfo { path: self.dos(&live.image_path), ..ProcInfo::new(live.start_key, c.pid) };
+                    self.apply_classic(&mut info, c);
+                    if info.cmd_line.as_deref().is_none_or(str::is_empty) {
+                        info.cmd_line = live.command_line;
+                    }
+                    self.procs.insert(info, hole);
+                    self.index_object(c.unique_process_key, live.start_key);
+                    return;
+                }
+                live.start_key // its Launch came without the classic half
+            }
+        };
+        self.index_object(c.unique_process_key, key);
+        let cmd = c.command_line.to_string_lossy();
+        let user = match self.procs.get(key) {
+            Some(p) if p.user.is_none() => c.user_sid.as_ref().map(|sid| {
+                let uid = sid.to_string();
+                let name = self.lookups.account_name(&uid).unwrap_or_default();
+                User { uid: fit(uid, USER_UID_MAX), name: fit(name, USER_NAME_MAX) }
+            }),
+            _ => None,
+        };
+        let Some(known) = self.procs.get_mut(key) else { return };
+        if known.cmd_line.as_deref().is_none_or(str::is_empty) && !cmd.is_empty() {
+            known.cmd_line = Some(cmd);
+        }
+        if user.is_some() {
+            known.user = user;
+        }
     }
 
     /// Launch halves whose partner did not come within the join window.
@@ -183,6 +291,9 @@ impl<L: Lookups> Pipeline<L> {
                 Counters::add_class(&mut self.counters.actor_dropped, Class::Process);
                 continue;
             };
+            if self.procs.get(live.start_key).is_some() {
+                self.index_object(c.unique_process_key, live.start_key);
+            }
             if let Some(known) = self.procs.get_mut(live.start_key) {
                 // Its Kernel-Process half came, more than the join window away: that
                 // Launch stands (its own join miss is counted at its deadline). The
@@ -204,6 +315,7 @@ impl<L: Lookups> Pipeline<L> {
             self.apply_classic(&mut info, &c);
             info.parent = self.procs.lookup_at(c.parent_pid, ts).map(|p| p.to_ref(&self.id));
             self.procs.insert(info.clone(), ts);
+            self.index_object(c.unique_process_key, live.start_key);
             let Some(actor) = self.actor_sync(&h, Class::Process) else { continue };
             self.push_launch(ts, actor, &info, &live.image_path, true, None);
         }
```

```diff
--- a/crates/atlas-agent/src/process.rs
+++ b/crates/atlas-agent/src/process.rs
@@ -164,6 +164,11 @@ impl ProcessCache {
         self.by_key.get_mut(&start_key).map(|e| &mut e.info)
     }
 
+    /// Whether the process's Terminate was seen.
+    pub fn ended(&self, start_key: u64) -> bool {
+        self.by_key.get(&start_key).is_some_and(|e| e.end.is_some())
+    }
+
     /// Records the Terminate; the entry stays `retention` longer.
     pub fn end(&mut self, start_key: u64, ts: i64) {
         if let Some(e) = self.by_key.get_mut(&start_key) {
```

```diff
--- a/crates/atlas-agent/src/pipeline/mod.rs
+++ b/crates/atlas-agent/src/pipeline/mod.rs
@@ -314,12 +314,14 @@ impl<L: Lookups> Pipeline<L> {
         let (line, line_cap, pending, pending_cap) = self.completion.sizes();
         let (tcp, tcp_cap, flows, flows_cap) = self.net.sizes();
         let [confirmed, failed, opened, cleaned, retiring] = self.files.recent_sizes();
+        let (objects, objects_cap) = self.launches.object_sizes();
         let n = |len: usize, cap: usize| (len as u64, cap as u64);
         let entries = [
             ("ordering", n(self.ordering.len(), self.ordering.capacity())),
             ("completion", n(line, line_cap)),
             ("pending", n(pending, pending_cap)),
             ("processes", n(self.procs.len(), self.procs.capacity())),
+            ("process_keys", n(objects, objects_cap)),
             ("file_map", n(self.files.map.len(), self.files.map.capacity())),
             ("key_map", n(self.keys.len(), self.keys.capacity())),
             ("confirmed_irps", n(confirmed.0, confirmed.1)),
```

- [ ] **Step 2: The tests:** `a_mid_run_rundown_keeps_a_known_process`, `a_mid_run_rundown_fills_only_empty_fields`, `a_mid_run_rundown_adds_a_process_started_in_the_hole`, `the_process_key_index_goes_at_end`, `a_reused_process_key_is_not_taken_for_its_old_process`; `process_keys` in the sizes' names.

```diff
--- a/crates/atlas-agent/src/pipeline/tests.rs
+++ b/crates/atlas-agent/src/pipeline/tests.rs
@@ -159,9 +159,14 @@ fn sid() -> Sid {
 }
 
 fn classic(kind: ClassicKind, pid: u32, ppid: u32, cmd: &str) -> RawEvent {
+    classic_at(kind, 0, pid, ppid, cmd)
+}
+
+/// A classic event with its process key (the EPROCESS address).
+fn classic_at(kind: ClassicKind, object: u64, pid: u32, ppid: u32, cmd: &str) -> RawEvent {
     RawEvent::ClassicProcess(ClassicProcess {
         kind,
-        unique_process_key: 0,
+        unique_process_key: object,
         pid,
         parent_pid: ppid,
         session_id: 1,
@@ -395,6 +400,131 @@ fn a_join_miss_takes_the_command_line_from_the_live_process() {
     assert_eq!((c.launch_join_miss, c.enrichment_misses), (1, 1));
 }
 
+/// A Launch of pid 200 (start key 20, process key 0x200) by explorer, both
+/// halves joined, out by 2 s.
+fn launched(t: &mut T) {
+    running(t, 100, 10, EXPLORER);
+    t.ev(5, 100, Some(key(10)), kp_start(200, 20, 100, 10, CMD));
+    t.ev(5, 100, None, classic_at(ClassicKind::Start, 0x200, 200, 100, "cmd /launched"));
+    t.at(2_000);
+}
+
+/// Plan 1b-4b-1a (R2): in a mid-run rundown a process the cache knows by its
+/// process key keeps its entry: no live lookup, its parent, image and start kept.
+#[test]
+fn a_mid_run_rundown_keeps_a_known_process() {
+    let mut t = T::new();
+    launched(&mut t);
+    // A live lookup would give another image and command line.
+    t.p.lookups.live.insert(
+        200,
+        LiveProcess { start_key: key(20), image_path: EXPLORER.into(), command_line: Some("live".into()) },
+    );
+    t.p.session_b_hole(ms(3_000));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /rundown"));
+    t.at(5_000);
+    let p = t.p.procs.get(key(20)).unwrap();
+    assert_eq!((p.path.as_str(), p.cmd_line.as_deref()), (r"C:\Windows\System32\cmd.exe", Some("cmd /launched")));
+    assert!(p.parent.is_some() && p.integrity.is_some(), "what the Launch gave is kept");
+    assert!(t.p.procs.lookup_at(200, ms(4)).is_none(), "its start is still the Launch's");
+    assert!(launches(&t.out).len() == 1, "the rundown emits nothing");
+}
+
+/// Plan 1b-4b-1a (R2): a known process whose classic half was lost gains only
+/// what it lacked (here the user), found through the live process.
+#[test]
+fn a_mid_run_rundown_fills_only_empty_fields() {
+    let mut t = T::new();
+    running(&mut t, 100, 10, EXPLORER);
+    t.p.lookups.live.insert(200, LiveProcess { start_key: key(20), image_path: CMD.into(), command_line: None });
+    t.ev(5, 100, Some(key(10)), kp_start(200, 20, 100, 10, CMD)); // no classic half: a join miss
+    t.at(2_000);
+    let before = t.p.procs.get(key(20)).unwrap().clone();
+    assert!(before.user.is_none() && before.cmd_line.is_none());
+    t.p.session_b_hole(ms(3_000));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /rundown"));
+    t.at(5_000);
+    let p = t.p.procs.get(key(20)).unwrap();
+    assert_eq!(p.cmd_line.as_deref(), Some("cmd /rundown"));
+    assert!(p.user.is_some(), "the user filled");
+    assert_eq!((&p.parent, &p.integrity, &p.created_time), (&before.parent, &before.integrity, &before.created_time));
+}
+
+/// Plan 1b-4b-1a (R2): a process started in the hole is added from the
+/// hole's start, not from the agent's start; a PID reused in the hole gets the
+/// new process, the old one kept.
+#[test]
+fn a_mid_run_rundown_adds_a_process_started_in_the_hole() {
+    let mut t = T::new();
+    launched(&mut t);
+    // In the hole: pid 200 exits (its End lost) and a new process takes its
+    // PID; pid 300 starts.
+    t.p.lookups.live.insert(200, LiveProcess { start_key: key(21), image_path: CMD.into(), command_line: None });
+    t.p.lookups.live.insert(300, LiveProcess { start_key: key(30), image_path: EXPLORER.into(), command_line: None });
+    t.p.session_b_hole(ms(3_000));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x210, 200, 100, "cmd /new"));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x300, 300, 100, "explorer /new"));
+    t.at(5_000);
+    let new = t.p.procs.lookup_at(300, ms(3_100)).expect("added");
+    assert_eq!((new.start_key, new.cmd_line.as_deref()), (key(30), Some("explorer /new")));
+    assert!(t.p.procs.lookup_at(300, ms(2_900)).is_none(), "from the hole's start");
+    assert_eq!(t.p.procs.lookup_at(200, ms(3_100)).unwrap().start_key, key(21), "the PID's new process");
+    assert_eq!(t.p.procs.lookup_at(200, ms(2_900)).unwrap().start_key, key(20), "the old one kept");
+    assert_eq!(launches(&t.out).len(), 1);
+}
+
+/// Plan 1b-4b-1a (R2): the index goes at End, so a reused process key is not
+/// taken for the process that had it; the first rundown is unchanged.
+#[test]
+fn the_process_key_index_goes_at_end() {
+    let sizes = |t: &T| t.p.sizes().into_iter().find(|s| s.0 == "process_keys").unwrap().1;
+    let mut t = T::new();
+    t.p.lookups.live.insert(400, LiveProcess { start_key: key(40), image_path: CMD.into(), command_line: None });
+    t.ev(0, 0, None, classic_at(ClassicKind::DcStart, 0x400, 400, 4, "first"));
+    t.at(1_000);
+    assert_eq!(sizes(&t), 1, "the first rundown fills the index");
+    assert!(t.p.procs.lookup_at(400, ms(0)).is_some(), "from the agent's start");
+    launched(&mut t);
+    assert_eq!(sizes(&t), 2);
+    t.ev(2_100, 200, None, classic_at(ClassicKind::End, 0x200, 200, 100, ""));
+    t.ev(2_100, 4, None, stop_ev(200, 20));
+    t.at(3_000);
+    assert_eq!(sizes(&t), 1);
+    // Its EPROCESS reused for another process with the same PID.
+    t.p.lookups.live.insert(200, LiveProcess { start_key: key(22), image_path: CMD.into(), command_line: None });
+    t.p.session_b_hole(ms(3_000));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /reused"));
+    t.at(5_000);
+    assert_eq!(t.p.procs.lookup_at(200, ms(3_100)).unwrap().start_key, key(22));
+    assert_eq!(t.p.procs.get(key(20)).unwrap().cmd_line.as_deref(), Some("cmd /launched"));
+}
+
+/// Plan 1b-4b-1a (R2): with the End lost in the hole, a process key reused
+/// by another process is not taken for the old one: known needs the same PID
+/// and no Terminate seen.
+#[test]
+fn a_reused_process_key_is_not_taken_for_its_old_process() {
+    // The old process's Terminate came (Session A), its classic End did not.
+    let mut t = T::new();
+    launched(&mut t);
+    t.ev(2_100, 4, None, stop_ev(200, 20));
+    t.p.lookups.live.insert(200, LiveProcess { start_key: key(22), image_path: CMD.into(), command_line: None });
+    t.p.session_b_hole(ms(2_500));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /same-pid"));
+    t.at(5_000);
+    assert_eq!(t.p.procs.lookup_at(200, ms(3_000)).unwrap().cmd_line.as_deref(), Some("cmd /same-pid"));
+    assert_eq!(t.p.procs.get(key(20)).unwrap().cmd_line.as_deref(), Some("cmd /launched"));
+    // Neither came: the key now belongs to a process with another PID.
+    let mut t = T::new();
+    launched(&mut t);
+    t.p.lookups.live.insert(500, LiveProcess { start_key: key(50), image_path: CMD.into(), command_line: None });
+    t.p.session_b_hole(ms(2_500));
+    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 500, 100, "cmd /other-pid"));
+    t.at(5_000);
+    assert_eq!(t.p.procs.lookup_at(500, ms(3_000)).unwrap().start_key, key(50));
+    assert_eq!(t.p.procs.get(key(20)).unwrap().cmd_line.as_deref(), Some("cmd /launched"));
+}
+
 #[test]
 fn a_classic_half_alone_uses_the_live_process_for_its_start_key() {
     let mut t = T::new();
@@ -620,6 +750,7 @@ fn the_sizes_name_each_bounded_structure() {
             "completion",
             "pending",
             "processes",
+            "process_keys",
             "file_map",
             "key_map",
             "confirmed_irps",
```

- [ ] **Step 3: Check and commit**

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```
Expected: all pass. Workspace: 467 tests and ignores 20 (`atlas-agent` unit tests: 278).
```powershell
git add crates/atlas-agent
git commit -m "feat(agent): a mid-run rundown only fills what the process cache lacks (plan 1b-4b-1a, R2)"
```

### Task 4: `atlas-etw`: settings read back, updated in place, and the end notice

**Files:**
- Modify: `crates/atlas-etw/src/session/mod.rs`, `crates/atlas-etw/src/session/consumer.rs`, `crates/atlas-etw/tests/live.rs`, `crates/atlas-agent/src/win/agent.rs`

- [ ] **Step 1: `Settings`, `update`, the mode and flags from `Config`, `logger_id`'s comment.**

```diff
--- a/crates/atlas-etw/src/session/mod.rs
+++ b/crates/atlas-etw/src/session/mod.rs
@@ -79,6 +79,19 @@ impl Config {
         }
     }
 
+    /// The mode we start the session with: real-time, the flush timer in ms,
+    /// and for Session B the system logger. ETW may add bits of its own.
+    pub fn log_file_mode(&self) -> u32 {
+        let mode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_USE_MS_FLUSH_TIMER;
+        if self.kind == Kind::ProcessLogger { mode | EVENT_TRACE_SYSTEM_LOGGER_MODE } else { mode }
+    }
+
+    /// The kernel flags we start the session with: `EVENT_TRACE_FLAG_PROCESS`
+    /// for Session B, none for Session A.
+    pub fn enable_flags(&self) -> u32 {
+        if self.kind == Kind::ProcessLogger { EVENT_TRACE_FLAG_PROCESS.0 } else { 0 }
+    }
+
     /// Session B's settings: 64 KB buffers, min 4, max 16, 250 ms flush.
     pub fn session_b(name: &str) -> Config {
         Config {
@@ -95,15 +108,29 @@ impl Config {
 /// A session's state, from `ControlTraceW` (query or stop).
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
 pub struct SessionInfo {
-    /// Identifies this instance of the session; a session recreated under the
-    /// same name gets a new one (§9.1).
+    /// The session's LoggerId: a small number Windows reuses, so a session
+    /// recreated under the same name may get the same one. It does not identify
+    /// an instance and cannot tell an impostor (§4.1, §9.1).
     pub logger_id: u16,
     pub events_lost: u32,
     pub realtime_buffers_lost: u32,
     pub buffers_written: u32,
     pub buffers: u32,
     pub free_buffers: u32,
+    pub settings: Settings,
+}
+
+/// A session's settings as a query reads them back (§9.1, B5). Windows may
+/// adjust the numbers we ask for (Session B's buffer counts, review M6) and
+/// adds bits of its own to the mode.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
+pub struct Settings {
+    pub buffer_kb: u32,
+    pub min_buffers: u32,
+    pub max_buffers: u32,
+    pub flush_timer_ms: u32,
     pub log_file_mode: u32,
+    pub enable_flags: u32,
 }
 
 /// `EVENT_TRACE_PROPERTIES` followed by room for the logger name, 8-byte aligned.
@@ -140,9 +167,27 @@ impl Props {
             buffers_written: p.BuffersWritten,
             buffers: p.NumberOfBuffers,
             free_buffers: p.FreeBuffers,
-            log_file_mode: p.LogFileMode,
+            settings: Settings {
+                buffer_kb: p.BufferSize,
+                min_buffers: p.MinimumBuffers,
+                max_buffers: p.MaximumBuffers,
+                flush_timer_ms: p.FlushTimer,
+                log_file_mode: p.LogFileMode,
+                enable_flags: p.EnableFlags.0,
+            },
         }
     }
+
+    /// Writes `s` into the properties, for an update.
+    fn set(&mut self, s: &Settings) {
+        let p = self.get_mut();
+        p.BufferSize = s.buffer_kb;
+        p.MinimumBuffers = s.min_buffers;
+        p.MaximumBuffers = s.max_buffers;
+        p.FlushTimer = s.flush_timer_ms;
+        p.LogFileMode = s.log_file_mode;
+        p.EnableFlags = EVENT_TRACE_FLAG(s.enable_flags);
+    }
 }
 
 fn wide(s: &str) -> Vec<u16> {
@@ -249,11 +294,8 @@ impl Session {
         p.MinimumBuffers = cfg.min_buffers;
         p.MaximumBuffers = cfg.max_buffers;
         p.FlushTimer = cfg.flush_timer_ms;
-        p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_USE_MS_FLUSH_TIMER;
-        if cfg.kind == Kind::ProcessLogger {
-            p.LogFileMode |= EVENT_TRACE_SYSTEM_LOGGER_MODE;
-            p.EnableFlags = EVENT_TRACE_FLAG_PROCESS;
-        }
+        p.LogFileMode = cfg.log_file_mode();
+        p.EnableFlags = EVENT_TRACE_FLAG(cfg.enable_flags());
         let mut handle = CONTROLTRACE_HANDLE::default();
         // SAFETY: `props` is a properties buffer with room for the name; `name` is NUL-terminated.
         check("StartTraceW", unsafe { StartTraceW(&mut handle, PCWSTR(name.as_ptr()), props.ptr()) })?;
@@ -309,6 +351,31 @@ impl Session {
         self.control(EVENT_TRACE_CONTROL_QUERY, "ControlTraceW(query)")
     }
 
+    /// Puts settings back in place (§9.1, B6) while the consumer keeps
+    /// running: the session is queried, `change` applied to what the query
+    /// read, and the result sent as an update. Windows applies what it can
+    /// change on a running real-time session (a system logger's flags, the
+    /// flush timer, a raised maximum buffer count) and keeps the rest; real-time
+    /// mode cannot be turned off this way. Returns the state the update reports;
+    /// query again to see what took.
+    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> Result<SessionInfo, EtwError> {
+        self.check_current("ControlTraceW(update)")?;
+        let mut props = Props::new();
+        // SAFETY: `props` is a properties buffer; the handle came from StartTraceW.
+        check("ControlTraceW(query)", unsafe {
+            ControlTraceW(self.handle, PCWSTR::null(), props.ptr(), EVENT_TRACE_CONTROL_QUERY)
+        })?;
+        let mut s = props.info().settings;
+        change(&mut s);
+        props.set(&s);
+        props.get_mut().LogFileNameOffset = 0; // real-time: no log file
+        // SAFETY: as above; the properties hold the queried state with `change` applied.
+        check("ControlTraceW(update)", unsafe {
+            ControlTraceW(self.handle, PCWSTR::null(), props.ptr(), EVENT_TRACE_CONTROL_UPDATE)
+        })?;
+        Ok(props.info())
+    }
+
     /// Delivers the buffers' contents now instead of at the next flush tick.
     pub fn flush(&self) -> Result<SessionInfo, EtwError> {
         self.control(EVENT_TRACE_CONTROL_FLUSH, "ControlTraceW(flush)")
```

- [ ] **Step 2: The end notice, and the agent's two consumers given none yet.**

```diff
--- a/crates/atlas-etw/src/session/consumer.rs
+++ b/crates/atlas-etw/src/session/consumer.rs
@@ -162,14 +162,18 @@ unsafe extern "system" fn trampoline(rec: *mut EVENT_RECORD) {
 /// event included (its `meta()` is `None`). The callback must stay fast (§3.2).
 /// Its counters start at 0; see [`consume_with`] for counters that outlive it.
 pub fn consume(name: &str, callback: impl FnMut(&EventRecord) + Send + 'static) -> Result<Consumer, EtwError> {
-    consume_with(name, callback, ConsumerCounters::default())
+    consume_with(name, callback, ConsumerCounters::default(), |_| {})
 }
 
-/// [`consume`], counting into the caller's `counters` (review M1).
+/// [`consume`], counting into the caller's `counters` (review M1), and calling
+/// `on_end` with `ProcessTrace`'s status on the consumer thread as soon as it
+/// returns (§9.1, B3): the session stopped, from outside or by us, or the
+/// consumer was closed. Every event has been delivered by then.
 pub fn consume_with(
     name: &str,
     callback: impl FnMut(&EventRecord) + Send + 'static,
     counters: ConsumerCounters,
+    on_end: impl FnOnce(u32) + Send + 'static,
 ) -> Result<Consumer, EtwError> {
     let ctx = Box::into_raw(Box::new(context(Box::new(callback), &counters)));
     let mut name_w: Vec<u16> = name.encode_utf16().chain([0]).collect();
@@ -198,6 +202,7 @@ pub fn consume_with(
             let st = unsafe { ProcessTrace(&[handle], None, None) };
             // SAFETY: ProcessTrace has returned, so no callback can still use the context.
             drop(unsafe { Box::from_raw(ctx_addr as *mut Context) });
+            on_end(st.0);
             st.0
         })
         .map_err(|_| {
```

```diff
--- a/crates/atlas-agent/src/win/agent.rs
+++ b/crates/atlas-agent/src/win/agent.rs
@@ -173,10 +173,20 @@ pub fn start(opts: AgentOptions, sink: impl FnMut(Event) + Send + 'static) -> Re
     let process = Session::start(&session::Config::session_b(&opts.process_session)).map_err(AgentError::Etw)?;
     let counters = [ConsumerCounters::default(), ConsumerCounters::default()];
     let consumers = vec![
-        session::consume_with(&opts.sensor_session, callback(Which::Sensor, sensor_intake), counters[0].clone())
-            .map_err(AgentError::Etw)?,
-        session::consume_with(&opts.process_session, callback(Which::Process, process_intake), counters[1].clone())
-            .map_err(AgentError::Etw)?,
+        session::consume_with(
+            &opts.sensor_session,
+            callback(Which::Sensor, sensor_intake),
+            counters[0].clone(),
+            |_| {},
+        )
+        .map_err(AgentError::Etw)?,
+        session::consume_with(
+            &opts.process_session,
+            callback(Which::Process, process_intake),
+            counters[1].clone(),
+            |_| {},
+        )
+        .map_err(AgentError::Etw)?,
     ];
 
     let service_counters = services.counters();
```

- [ ] **Step 3: The live test** (`settings_update_and_consumer_end`; `--exact live_scenario` keeps it out of the scenario's actor).

```diff
--- a/crates/atlas-etw/tests/live.rs
+++ b/crates/atlas-etw/tests/live.rs
@@ -779,6 +779,88 @@ fn live_scenario() {
     finish(report, &events);
 }
 
+const SU: &str = "Atlas-Test-Update";
+
+/// Plan 1b-4b-1a (§9.1, B3, B5, B6): a query reads a session's settings back;
+/// an update changes them in place while the consumer keeps running (Session
+/// B's flag cleared brings a `DCEnd` for every running process, B8, and
+/// restored, they are as before); the consumer tells when `ProcessTrace`
+/// returns, at a stop from outside and at our own close.
+#[test]
+#[ignore = "needs administrator rights; CI runs it on its Windows runner"]
+fn settings_update_and_consumer_end() {
+    let cfg = Config::session_b(SU);
+    let consumer = |dcends: Arc<AtomicU64>| {
+        let (tx, rx) = std::sync::mpsc::channel();
+        let c = session::consume_with(
+            SU,
+            move |rec: &EventRecord| {
+                if rec.opcode() == 4 {
+                    dcends.fetch_add(1, Ordering::Relaxed); // DCEnd
+                }
+            },
+            Default::default(),
+            move |st| {
+                let _ = tx.send(st);
+            },
+        )
+        .expect("consume");
+        (c, rx)
+    };
+    let s = Session::start(&cfg).expect("start (elevated?)");
+    let dcends = Arc::new(AtomicU64::new(0));
+    let (c, ended) = consumer(dcends.clone());
+    let first = s.query().expect("query").settings;
+    println!("first query: {first:?}");
+    assert_eq!((first.buffer_kb, first.flush_timer_ms), (cfg.buffer_kb, cfg.flush_timer_ms));
+    assert_eq!(first.log_file_mode & cfg.log_file_mode(), cfg.log_file_mode(), "our mode bits");
+    assert_eq!(first.enable_flags & cfg.enable_flags(), cfg.enable_flags(), "our flag");
+    assert!(first.min_buffers >= cfg.min_buffers && first.max_buffers >= first.min_buffers);
+    std::thread::sleep(Duration::from_millis(500)); // past the start's rundown
+
+    // The flag cleared, then restored.
+    s.update(|x| x.enable_flags = 0).expect("update: clear the flag");
+    assert_eq!(s.query().unwrap().settings.enable_flags & cfg.enable_flags(), 0, "cleared");
+    let t = Instant::now();
+    while dcends.load(Ordering::Relaxed) == 0 && t.elapsed() < Duration::from_secs(5) {
+        std::thread::sleep(Duration::from_millis(50));
+    }
+    let n = dcends.load(Ordering::Relaxed);
+    println!("DCEnd after the flag cleared: {n} in {:?}", t.elapsed());
+    assert!(n > 0, "a DCEnd for every running process");
+    s.update(|x| x.enable_flags = cfg.enable_flags()).expect("update: restore the flag");
+    assert_eq!(s.query().unwrap().settings, first, "restored as the first query read them");
+
+    // The flush timer raised, then put back.
+    s.update(|x| x.flush_timer_ms = 1000).expect("update: flush timer");
+    assert_eq!(s.query().unwrap().settings.flush_timer_ms, 1000);
+    s.update(|x| x.flush_timer_ms = first.flush_timer_ms).expect("update: flush timer back");
+    assert_eq!(s.query().unwrap().settings, first);
+    assert!(ended.try_recv().is_err() && !c.is_finished(), "the consumer ran through the updates");
+
+    // A stop from outside: the notice comes, with the consumer finished.
+    session::stop_by_name(SU).expect("stop from outside").expect("it existed");
+    let st = ended.recv_timeout(Duration::from_secs(5)).expect("the end notice");
+    println!("ProcessTrace returned {st} at the outside stop");
+    // The notice comes from the consumer thread just before it ends.
+    let t = Instant::now();
+    while !c.is_finished() && t.elapsed() < Duration::from_secs(5) {
+        std::thread::sleep(Duration::from_millis(10));
+    }
+    assert!(c.is_finished());
+    s.abandon();
+    c.close();
+
+    // Our own close: the notice comes too.
+    let s = Session::start(&cfg).expect("start again");
+    let (c, ended) = consumer(Arc::new(AtomicU64::new(0)));
+    std::thread::sleep(Duration::from_millis(200));
+    assert!(ended.try_recv().is_err());
+    let st = c.close();
+    assert_eq!(ended.recv_timeout(Duration::from_secs(5)).ok(), Some(st), "the notice carries the status");
+    s.stop().expect("stop");
+}
+
 fn port(v: &Value, i: usize) -> u16 {
     v[i].as_u64().unwrap() as u16
 }
```

- [ ] **Step 4: Check and commit**

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```
Expected: all pass. Workspace: 467 tests and ignores 21 (`atlas-agent` unit tests: 278). The live test runs in CI's `etw-live`.
```powershell
git add crates
git commit -m "feat(etw): settings read back, updated in place, and a notice when ProcessTrace returns (plan 1b-4b-1a)"
```

### Task 5: Documentation

- [ ] **Step 1: The spec.** In `docs/specs/2026-10-01-etw-sensor-design.md`: the status line (its date is the build's merge day: change `2026-12-12` if it differs); §7.4 (Decisions 1, 2); §9.1 (Decisions 4–6); §10.3; §17 ("Plan 1b-4b-1a clarifications").

```diff
--- a/docs/specs/2026-10-01-etw-sensor-design.md
+++ b/docs/specs/2026-10-01-etw-sensor-design.md
@@ -1,6 +1,6 @@
 # Sub-project 1 — ETW Sensor Design (Agent Core)
 
-**Status:** Approved (2026-10-02), revision 3. Revision 2 was approved on 2026-10-01; revision 3 folds the spike results (§15.3) and the decisions made during the spikes into the design sections (§17). Revision 1 had an independent review; its findings are folded in. Implementation: **plan 1a** (spikes S1–S10, §15.2) is done; **plan 1b** (the build) comes in six parts, each reviewed and approved before it runs (decision log, 2026-10-02; plan 1b-3 was split in two on 2026-10-05, and a plan 1b-3c added on 2026-10-06); plan 1b-1 (schema additions + `atlas-buffer`) is done (2026-10-04); plan 1b-2 (`atlas-etw`) is done (2026-10-05); plan 1b-3a (the `atlas-agent` pipeline core) is done (2026-10-05); plan 1b-3b (the Windows services behind it) is done (2026-10-06); plan 1b-3c (the driver, the agent-level live test, and deletes from the Cleanup outcome) is done (2026-10-06); plan 1b-4 is split in three (decision log, 2026-10-12): plan 1b-4a (a runnable agent: `run`, `dump`, `agent.toml`, the buffer as the sink, Sensor Health reports) is done (2026-10-13); the profiling step that comes before 1b-4b (decision log, 2026-10-12, D6) produced plan 1b-4a-p1 (the hash cache no longer forgets a file on a SetAttributes; the events each session delivers and each thread's CPU are measured), done (2026-10-15), and plan 1b-4a-p2 (on-miss seeding off; the pipeline's measured fixes; cache invalidations that wake no thread; Launch images hashed first; each bounded structure's size in the log; memory that follows contents; no power throttling), done (2026-10-27); the hour run (2026-10-31) met the CPU budget but not the working set, and produced plan 1b-4a-p3 (file map entries leave after their Cleanup; no provisional entry that nothing can name; one 1 s outcome window), done (2026-11-04); the hour run again (2026-11-04) met both budgets and ended the profiling step; plan 1b-4a-p4 (the hash workers and the seeder at normal priority) is done (2026-11-05); plan 1b-4b (blinding detection) is split in two (decision log, 2026-11-04, B1): plan 1b-4b-1 (the watchdog, session restart, Event Log Activity records) is specified (2026-12-10, §17; approved 2026-12-12) and in planning, then a small plan for Session A's stalls (B9), then 1b-4b-2 (the canaries and the Kernel-EventTracing decision), then 1b-4c (the service and acceptance). Brainstorm handoff: [etw-sensor-brainstorm-notes](2026-10-01-etw-sensor-brainstorm-notes.md).
+**Status:** Approved (2026-10-02), revision 3. Revision 2 was approved on 2026-10-01; revision 3 folds the spike results (§15.3) and the decisions made during the spikes into the design sections (§17). Revision 1 had an independent review; its findings are folded in. Implementation: **plan 1a** (spikes S1–S10, §15.2) is done; **plan 1b** (the build) comes in six parts, each reviewed and approved before it runs (decision log, 2026-10-02; plan 1b-3 was split in two on 2026-10-05, and a plan 1b-3c added on 2026-10-06); plan 1b-1 (schema additions + `atlas-buffer`) is done (2026-10-04); plan 1b-2 (`atlas-etw`) is done (2026-10-05); plan 1b-3a (the `atlas-agent` pipeline core) is done (2026-10-05); plan 1b-3b (the Windows services behind it) is done (2026-10-06); plan 1b-3c (the driver, the agent-level live test, and deletes from the Cleanup outcome) is done (2026-10-06); plan 1b-4 is split in three (decision log, 2026-10-12): plan 1b-4a (a runnable agent: `run`, `dump`, `agent.toml`, the buffer as the sink, Sensor Health reports) is done (2026-10-13); the profiling step that comes before 1b-4b (decision log, 2026-10-12, D6) produced plan 1b-4a-p1 (the hash cache no longer forgets a file on a SetAttributes; the events each session delivers and each thread's CPU are measured), done (2026-10-15), and plan 1b-4a-p2 (on-miss seeding off; the pipeline's measured fixes; cache invalidations that wake no thread; Launch images hashed first; each bounded structure's size in the log; memory that follows contents; no power throttling), done (2026-10-27); the hour run (2026-10-31) met the CPU budget but not the working set, and produced plan 1b-4a-p3 (file map entries leave after their Cleanup; no provisional entry that nothing can name; one 1 s outcome window), done (2026-11-04); the hour run again (2026-11-04) met both budgets and ended the profiling step; plan 1b-4a-p4 (the hash workers and the seeder at normal priority) is done (2026-11-05); plan 1b-4b (blinding detection) is split in two (decision log, 2026-11-04, B1): plan 1b-4b-1 (the watchdog, session restart, Event Log Activity records) is specified (2026-12-10, §17; approved 2026-12-12) and built as two plans (P1): plan 1b-4b-1a (passes that can run again, the mid-run rundown, `atlas-etw`'s settings and end notice) is done (2026-12-12), then plan 1b-4b-1b (the watchdog), then a small plan for Session A's stalls (B9), then 1b-4b-2 (the canaries and the Kernel-EventTracing decision), then 1b-4c (the service and acceptance). Brainstorm handoff: [etw-sensor-brainstorm-notes](2026-10-01-etw-sensor-brainstorm-notes.md).
 **Depends on:** 0a (event schema: domain types, `process_uid`, validating `TryFrom`), 0b (CI, nightly fuzz workflow).
 **Depended on by:** sub-project 2 (adds enrollment + gRPC on top of the buffer's read API), sub-project 3 (fills the agent-side detection hook), sub-project 6 (the driver becomes a second sensor feeding the same pipeline).
 
@@ -386,7 +386,7 @@ Querying `ProcessTelemetryIdInformation` for the new PID at Launch is **not** a
 - **Name.** Each handle is duplicated into the agent with **no access rights** (plan 1b-3b, D2). Nothing is read or written through it.
   - Key handles: `NtQueryObject(ObjectNameInformation)`. `NtQueryKey(KeyNameInformation)` is denied on a no-access duplicate, and a duplicate cannot gain a right its source lacks, so the earlier `KEY_QUERY_VALUE` fallback was unworkable. On 1,787 key handles the two queries gave identical names.
   - File handles: only disk files, and never network redirectors (`FileFsDeviceInformation`). Then `GetFinalPathNameByHandleW(VOLUME_NAME_NT)` on a helper thread with a 200 ms timeout.
-  - A query that times out is cancelled (`CancelSynchronousIo`), and its (PID, handle) goes into the negative cache. Since plan 1b-4b-1 (V1) the seeder also remembers it, with its address, and later passes report it unnamable without asking again, until a Create or Close for the address or the owner's exit: otherwise each full pass wedges one more helper on the same handle (on the host the second pass paused file seeding, and every later pass named nothing). At most 2 helpers may be stuck at a time. Past that, file seeding pauses and Sensor Health reports it.
+  - A query that times out is cancelled (`CancelSynchronousIo`), and its (PID, handle) goes into the negative cache. Since plan 1b-4b-1 (V1) the seeder also remembers it, with its address, and later passes report it unnamable without asking again, until a Create or Close for the address or the owner's exit: otherwise each full pass wedges one more helper on the same handle (on the host the second pass paused file seeding, and every later pass named nothing). As built (plan 1b-4b-1a), the record is tied to the helper the query left stuck, which holds a duplicate of the handle: later passes skip the address while that holder still holds that handle there, and the record goes when the helper returns (the blocking operation is over, the duplicate closed, and the address may be reused), so the handle is asked again. While the helper is stuck the file object cannot be freed, so no Create can reuse the address; a Close or the owner's exit removes the holder's handle, which then is not skipped. A query that the cancel freed leaves no record: no helper is wedged. The records are bounded by the stuck helpers' limit. At most 2 helpers may be stuck at a time. Past that, file seeding pauses and Sensor Health reports it.
   - A duplicate can briefly be a file's last handle. The final Cleanup or Close, and any delete-on-close, then happens in the agent's context. That is why actors come from the map entry, not the event header (§7.1).
 - **Actor.** A seeded file entry's actor is the owning process, resolved through the cache at the snapshot time. A `FileObject` owned by several processes (inherited or duplicated handles) takes the owner with the lowest PID: an arbitrary but fixed rule.
 - **Snapshot time.** Every snapshot carries the QPC time it was taken (T_snap). [3] applies a snapshot only once stream time reaches T_snap, and then by these rules:
@@ -406,7 +406,7 @@ Querying `ProcessTelemetryIdInformation` for the new PID at Launch is **not** a
   - The CPU budget charges the seeder thread's CPU time, not the start-up pass. Re-reads that wait for it are merged per kind and served oldest first; each counts once in `seeder_deferred_rereads`. A table read that fails gets no reply.
   - The seeder and its namer threads run at normal priority (plan 1b-4a-p4, C2): below normal, a busy machine held the start-up pass for 12 s to over 30 s, against under 1 s at normal (§15.3, P8). The budget does not bound that pass; what bounds it is that it is short and, since plan 1b-4b-1, that only one runs at a time (below); with on-miss seeding off no re-read is ever sent.
   - **The start-up pass runs again** (plan 1b-4b-1) after each Session A restart, both kinds, keys then files (B4), and after Kernel-File or Kernel-Registry is re-enabled, that kind only (R3): a handle opened while the session or provider was off is otherwise never named, and with on-miss seeding off a write through it would be dropped uncounted for good. Session B needs none: its restart brings a rundown (§6.2). A pass is asked only once the new consumer is up, as at start (§3.2). Like the first pass, these are outside the budget.
-  - **Passes are tracked one by one** (review M1). Each has a generation number. **One at a time per kind** (B7): the pipeline sends a pass only when the kind's previous one has replied or failed, and a restart while a pass is pending asks for one more after it, never more than one waiting. A kind is **owed** a pass from when one is asked until its last asked pass is applied or has failed. Being owed alone changes nothing for events; what the pipeline's `startup_pending` does today (events on unknown handles wait, H2 off, provisional entries made) holds only while a pass that events **may wait** for is owed (below). A pass with no reply 30 s (`startup_period`) after it was sent counts as failed (`housekeeping.seeder_pass_failures`, B10); if no other pass that events may wait for is owed, H2 applies again. Without that, a table read that fails would leave the kind pending for the rest of the run: H2 off, a provisional entry for every write on an unknown file handle, and nothing to report it.
+  - **Passes are tracked one by one** (review M1). Each has a generation number. **One at a time per kind** (B7): the pipeline sends a pass only when the kind's previous one has replied or failed, and a restart while a pass is pending asks for one more after it, never more than one waiting. A kind is **owed** a pass from when one is asked until its last asked pass is applied or has failed. Being owed alone changes nothing for events; what the pipeline's `startup_pending` does today (events on unknown handles wait, H2 off, provisional entries made) holds only while a pass that events **may wait** for is owed (below). A pass with no reply 30 s (`startup_period`) after it was sent counts as failed (`housekeeping.seeder_pass_failures`, B10); if no other pass that events may wait for is owed, H2 applies again. Without that, a table read that fails would leave the kind pending for the rest of the run: H2 off, a provisional entry for every write on an unknown file handle, and nothing to report it. A snapshot carries its pass's generation; one whose pass is not sent and unanswered (it failed, or was never sent) names nothing, so a late reply cannot mark as unnamable what a later pass covers (plan 1b-4b-1a). Re-reads carry no generation.
   - **The 5 s wait only for the first pass in a minute** (B10, R1). While a pass is pending, events on unknown handles of its kind wait for it with the start-up deadline (5 s; `seeder_wait` gives 2 s after the first `startup_period` today), but only for a pass asked when no other pass of that kind was asked in the minute before, the start-up pass at agent start included; the minute runs from when the restart or re-enable asked for the pass, not from when it is sent. A pass asked within that minute (a second stop, or a stop loop) still names handles for later events, and no new event waits for it: events go out as with no pass pending, H2 on. Events already waiting for an earlier pass keep their deadline, and the later pass may still resolve them. [5] emits in order (§3.2), so without this a stop loop would hold the whole stream back by up to 5 s for as long as it lasted.
   - **What a snapshot covers** (review M1): an entry absent from the table is marked unnamable only if it existed before the snapshot was taken (`since` ≤ T_snap). An entry made after it, for a handle opened in a later hole, waits for the next pass. Keys have no entry time: a waiting root whose earliest waiter came after T_snap is left to the next pass the same way.
   - Kernel key names keep their case (`\Registry\Machine\…`); §5.5's root mapping already ignores case (F4).
@@ -495,7 +495,7 @@ The writer stops appending, keeps events in a bounded in-memory backlog, retries
   - **Settings, every 5 s** (B5): each session is queried, the same query that reads its loss counters, and must still have what we set. Session B's `EVENT_TRACE_FLAG_PROCESS` and the mode (real-time) are checked as bits: ours must be present, since ETW adds its own (the mode came back with 0x400000 added). The flush timer, the buffer size and the minimum and maximum buffer counts (not the buffers in use or free, which change on their own) are compared with the session's first query after we started it, not with our config, since Windows may adjust them (review M6). An administrator can clear Session B's flag by a `ControlTraceW` update while its consumer keeps running (4 of 4 in the probe), and raise the flush timer; real-time mode cannot be turned off that way (refused 8 of 8), and a lowered maximum buffer count did not take (4 of 4).
   - **A changed setting is put back in place** (B6) by a `ControlTraceW` update. If the update fails, or the next check finds the setting still as the attacker left it although the update succeeded, the session is restarted as for a stop, and that Restart carries the failed update's status (no Stop record: the agent stopped it). A setting changed again after it held is new tampering. **Session B's flag cleared** → **Disable** (`log_provider` = `Windows Kernel Trace (Process)`, the name `atlas-etw` gives the provider), then the flag is restored: that brings a full rundown, as a restart does (the processes started meanwhile among them, 8 of 8 restores), in about 1 ms against 20–40 ms. **Any other setting** put back → Event Log Activity **Other (99)** naming the setting, its value found and the value restored (R4, §10.2).
   - **`DCEnd` in Session B** (B8): clearing the flag brings a `DCEnd` for every running process (146–149, 16 of 16). The intake sees it in the callback and tells the watchdog, which runs the settings check at once unless the agent is stopping or restarting Session B; a burst's notices collapse into one check; the check, not the event, decides. The 5 s check stays as the backstop.
-  - **A rundown in mid-run** (R2): a `DCStart` after start-up only fills what the process cache lacks. "Mid-run" means from any Session B generation but the first. A process the cache knows keeps its entry; only empty fields, such as the command line, are filled. Known is decided by the event's `UniqueProcessKey` (the EPROCESS address), not the PID, which the hole may have reused: the cache gains an index from that key to the start key, filled from classic Start and `DCStart` events and removed at End (the addresses are reused). A process with no index entry (started in the hole, or its classic half lost) is looked up live and added with its start at the hole's start, not `i64::MIN`; so a stop loop's later rundowns cost next to nothing. The watchdog passes the hole's start to the pipeline: the last event's time before the stop, or for a flag restore the first `DCEnd`'s. A `DCStart` does not complete a pending Launch: it goes out as today, counted in `launch_join_miss`.
+  - **A rundown in mid-run** (R2): a `DCStart` after start-up only fills what the process cache lacks. "Mid-run" means from any Session B generation but the first. A process the cache knows keeps its entry; only empty fields, such as the command line, are filled. Known is decided by the event's `UniqueProcessKey` (the EPROCESS address), not the PID, which the hole may have reused: the cache gains an index from that key to the start key, filled from classic Start and `DCStart` events and removed at End (the addresses are reused). A process with no index entry (started in the hole, or its classic half lost) is looked up live and added with its start at the hole's start, not `i64::MIN`; so a stop loop's later rundowns cost next to nothing. The watchdog passes the hole's start to the pipeline: the last event's time before the stop, or for a flag restore the first `DCEnd`'s. A `DCStart` does not complete a pending Launch: it goes out as today, counted in `launch_join_miss`. In plan 1b-4b-1a the index takes a key only from a classic event that has one (not 0), keeps an entry only while there is room under the process cache's cap or its process is still cached, and counts as known only an entry of the same PID whose Terminate was not seen (an address freed by an End lost in the hole may be reused). A process known by its live start key, its classic half lost, is known too. The pipeline keeps the last 8 holes' starts; a `DCStart` after one is mid-run. The index is in the size log as `process_keys`.
   - **A session stopped again and again** (B7) is always restarted at once; nothing backs off or gives up. The cost is bounded instead: one start-up pass at a time per kind, and the 5 s wait at most once a minute (§7.4); and at most 10 Event Log Activity records per session in each minute (a fixed window from the first record), Disable and Other included, with a Stop and its Restart written or held back together. Records past that are not written but counted in `housekeeping.watchdog_records_capped`; every restart is counted in Sensor Health (`loss.sensor_session_restarts`, `loss.process_session_restarts`), and a rise in a loss counter brings a report at once (§9.3). B7's "one record with a count" is these counters (R4): Event Log Activity has no count field.
   - **Who owns the sessions:** the watchdog thread [7] (the health thread) holds both sessions and their consumers while the agent runs, and hands them back when it ends, so the clean stop (§11.4) stops them as before. A new Session A intake needs a `FastRead` (§7.5), made from the reader lane, which the driver owns once it runs: the agent keeps a factory instead of one spare (a clone of the reader lane's sender and its counters, plan 1b-3c's second option), since restarts are unbounded (review M5); it is dropped before the services at the stop (§11.4). What the old intake held (pending Cleanups, early keys, DNS rate buckets) goes with it; the plan names the counter each lands in.
 - **Provider state:** each provider in Session A is still enabled with our keywords and level (`EnumerateTraceGuidsEx` / `TraceGuidQueryInfo`). Missing or changed → **Disable** (with the provider name), then re-enable. Plan 1b-4b-1 (R3): re-enabling Kernel-File or Kernel-Registry runs that kind's start-up pass (§7.4).
@@ -568,7 +568,7 @@ One activity, `Report`, carrying the §9.3 counters (`u64`, all optional), the i
 
 **Plan 1b-4a-p1 additions:** a `throughput` group with `sensor_session_events_received` and `process_session_events_received`, the ETW events each session delivered to the agent in the interval, counted before parsing (§9.3).
 
-**Plan 1b-4b-1 additions** (§9.1, §7.4): `loss.sensor_session_restarts` and `loss.process_session_restarts`, each session's restarts (a restart means a hole in its stream, so a rise brings a report at once); `housekeeping.seeder_pass_failures`, start-up passes with no reply 30 s after they were sent; `housekeeping.watchdog_records_capped`, Event Log Activity records held back by the cap.
+**Plan 1b-4b-1 additions** (§9.1, §7.4): `loss.sensor_session_restarts` and `loss.process_session_restarts`, each session's restarts (a restart means a hole in its stream, so a rise brings a report at once); `housekeeping.seeder_pass_failures`, start-up passes with no reply 30 s after they were sent; `housekeeping.watchdog_records_capped`, Event Log Activity records held back by the cap. Plan 1b-4b-1a adds `seeder_pass_failures`; the others come with plan 1b-4b-1b.
 
 ### 10.4 Registry fields (additive, from S4 and S7)
 
@@ -1079,3 +1079,10 @@ To verify first, in the plan's scratch worktree: how long events wait behind a p
 **Re-review of revision 2 (2026-12-10):** nothing major; all seven majors fixed. Folded in: owed passes and passes events may wait for kept apart, with only the latter turning H2 off; the minute counted from when a pass is asked; events already waiting keep their deadline; the key side of the absent rule; the minimum and maximum buffer counts only; one check per `DCEnd` burst; an index from the classic events' process key for R2, and where the hole's start comes from; §16's Session B hole and how cheap a no-wait pass is to reach. One point went to the user: R5 C (2026-12-12), no provisional entries while only a no-wait pass is owed; §16 states the cost exactly.
 
 **Approved by the user (2026-12-12).** Verify-first (2026-12-12, `scratch/1b4b1-verify`, never merged; CI run 49026366612 on two 4-CPU runners, and one host run on 22 CPUs, AC power, the Silent plan, `spikes/results/v1-host/20261212-141840`): **M6:** the first query after we start a session returns Session A's settings as asked (host: min 44, max 256), but Session B's raised: asked min 4, max 16, it returns min 8, max 16 on CI and min 44, max 44 on the host (both twice the CPUs), the same every round and 2 s later; so the check must compare against the first query, not our config. **B8:** no `DCEnd` in 30 s of normal running (about 230-280 launches and exits); clearing Session B's flag brings one `DCEnd` for every running process (145-149 on CI, about 343 on the host), 0.3-0.55 s after the update returns, all within 0.4 ms; **every stop, by another process (`logman`) or our own, also brings a full `DCEnd` burst**, 0-6 ms before `ProcessTrace` returns; the pipeline ignores `DCEnd` (`proc.rs`), and M7's rule covers an external stop in either order, but the watchdog must mark Session B as restarting before its own stop call. **B4/R1:** a full pass (keys then files) takes 80-210 ms on CI, idle or with every CPU spun, and on the host 0.75 s idle and 1.27 s with the agent running, every CPU busy and d6load's activity: far inside the 5 s deadline. **But on the host every file pass after the first two named nothing** (V1). **V1 A (2026-12-12):** the seeder remembers timed-out handles and does not ask again (§7.4). **P1 A (2026-12-12):** built as two plans: 1b-4b-1a (V1; passes by generation, one at a time, owed and may-wait, their 30 s failure and the one-minute rule; the mid-run rundown; `atlas-etw`'s settings query, update and consumer-end notice), then 1b-4b-1b (the watchdog, the schema's Other (99) and counters, the blinding tests).
+
+**Plan 1b-4b-1a clarifications (2026-12-12).** Passes that can run again (decision log, 2026-12-12 V1 and P1). Applied to §7.4, §9.1 and §10.3:
+1. a snapshot of a pass that is not sent and unanswered names nothing; re-reads carry no generation;
+2. the mid-run rundown's index: a key only from a classic event that has one, bounded by the process cache, an entry known only for the same PID and while its Terminate was not seen; the last 8 holes' starts kept; `process_keys` in the size log;
+3. `housekeeping.seeder_pass_failures` comes with this plan, the restart and cap counters with plan 1b-4b-1b;
+4. V1 as built: the record lives while the helper that timed out is stuck, and goes when it returns (§7.4);
+5. `atlas-etw`: a query reads the settings back with the loss counters (the buffer size, the minimum and maximum buffer counts, the flush timer, the mode and the flags); an update queries, changes what was read and sends it back, as the probes did; the consumer's end notice comes at every return of `ProcessTrace`, our own close included, which the generation rule (review M7) ignores; `SessionInfo::logger_id`'s comment no longer says the LoggerId identifies an instance.
```

- [ ] **Step 2: Commit**

```powershell
git add docs
git commit -m "docs(1): plan 1b-4b-1a clarifications"
```

### Task 6: PR and merge

- [ ] **Step 1:** Push `feat/1b-4b-1a` and open the PR. The body summarises V1, the passes, R2 and `atlas-etw`'s additions, the test counts, and ends with the attribution line.
- [ ] **Step 2:** CI runs `rust-linux`, `rust-windows`, `etw-live`, `agent-live`, `proto`, `powershell` and `audit`. If a test fails only on the runner, fix it with a test, never by skipping.
- [ ] **Step 3:** On `feat/1b-4b-1a`, before the merge: the roadmap, the 1b-4b notes' Next steps and a decision log row for the build, in their own commit (`docs(1): plan 1b-4b-1a built: roadmap and decision log`), so nothing goes to `main` outside the PR.
- [ ] **Step 4:** When every check on the PR's current head is green, merge. Then delete the remote `scratch/1b4b1a`, `scratch/1b4b1a-reverts-a`, `scratch/1b4b1a-reverts-b` and `scratch/1b4b1-verify` branches (ask first about the worktrees). Plan 1b-4b-1b follows.

## Review Log

### Independent review (2026-12-12, of the draft on `scratch/1b4b1a` at `290a4a0`)

An independent agent read the draft against the spec, the 1b-4b notes and the code in the scratch worktree, and ran `atlas-agent`'s unit tests there (278 passed, 16 ignored, as the draft said). It found no defect in the pass state machine. It found two major issues, five minor ones, and checked as sound: one pass sent and one waiting per kind at most, the waiting one always sent on a reply or a failure, no kind owed for ever, failures counted once, generations from 1 so a re-read never matches, the reply and expiry order within a driver pass, snapshots applied in `taken` order, `history_needed`, the absent rule on both kinds, R1's per-kind waits and H2 after a failure, R2's hole choice, removal and live fallback, V1's skip and its use of the second read, `Session::update`'s query-then-update on one buffer, `on_end` after the context is freed, the schema field, the counts and CI's jobs.

**Major:**
1. **M-a: V1 as built was not the spec's rule, and could misname.** The draft kept the record while the holder's (PID, handle) stayed at the address. The spec (§7.4) says until a Create or Close for the address or the owner's exit. Kept by the handle alone, a record outlives the block, so a write through that handle is dropped for the handle's life, and it survives a reuse: the stuck helper returns and drops its duplicate, the holder closes the handle, and its next open gets the same handle value at the same address, which the next pass then skips. The draft's 1b-4c line ("each blocked handle once while it stays blocked") was wrong too. **Fixed:** the record is tied to the stuck helper (`FileNamer` numbers its stuck helpers; `FileName::TimedOut { stuck }`), and goes when it returns; a query the cancel freed leaves no record. While the helper is stuck its duplicate keeps the file object, so the address cannot be reused. The elevated test now checks that once the helper returns the record is gone and the handle, still held, is named. Decision 0, §7.4 and §17 say so; the 1b-4c line is corrected; both elevated V1 reverts were run again on CI.
2. **M-b: the interfaces for 1b-4b-1b left out two rules the watchdog must meet.** `session_b_hole` must reach the pipeline before the rundown's first `DCStart` leaves the 750 ms hold, or those go through `seed_rundown` and replace known processes; and `on_end` runs on the consumer thread that `close` and `Drop` join, so a notice that blocks on the watchdog can deadlock. **Fixed:** Interfaces says to send `session_b_hole` through the control channel before `Session::start` (or the flag's restore), that `on_end` must not block, and that `is_finished()` may lag the notice.

**Minor:**
1. **m-1: `assert!(c.is_finished())` right after the notice could fail now and then,** since the notice is sent just before the thread ends. **Fixed:** the live test waits up to 5 s for it.
2. **m-2: Review Focus 4 described a branch that cannot run with the defaults** (a merged ask making the waiting pass waitable: a waiting pass is asked within 30 s of the one before, inside the minute), **and "events already waiting keep their deadline, and the later pass may still resolve them" had no test.** **Fixed:** Review Focus 4 says so; `a_pass_with_no_reply_fails_after_30_s` now has the next pass name the write that waited, before its deadline, and a third pass fail and be counted.
3. **m-3: Review Focus claimed a revert for "key handles are never skipped",** which none covers. **Fixed:** the sentence lists what the reverts cover.
4. **m-4: Decision 4 has a residual case:** a new process with the same PID and EPROCESS address, both the End and the Terminate lost. **Stated** in Decision 4; a parent check would not settle it.
5. **m-5: `index_object` ran before the cache insert,** so over the cap the entry just added could go with the `retain`. **Fixed:** each process is indexed once cached.

The fixes are in the task commits (each task's commit hash above is the fixed one); the unelevated reverts, the round trip and CI ran again on them.
