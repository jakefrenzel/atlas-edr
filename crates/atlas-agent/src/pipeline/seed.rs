//! Seeding the key and file maps from the handle table (sensor spec §7.4).
//!
//! The pipeline asks for addresses it cannot name, at most once per second per
//! handle type and only for addresses absent from the latest snapshot. Each
//! snapshot is applied once stream time reaches the time it was taken, and:
//! - a seeded name answers an event at time t only if no Create/Open/Close for
//!   that address happened between t and the snapshot (the address may have
//!   changed hands);
//! - it never overwrites an entry an ETW event set after the snapshot;
//! - addresses that cannot be named go into a negative cache until the address
//!   is reused or its owner exits; events on them do not wait.
//!
//! Full passes (plan 1b-4b-1a; §7.4) run at start and again whenever the
//! watchdog asks ([`Pipeline::rerun_passes`]). Each has a generation, which its
//! snapshot carries back (review M1); one at a time per kind, with at most one
//! more waiting (B7); one with no reply 30 s after it was sent has failed (B10).
//! A kind is owed a pass until its last one is applied or has failed. Events on
//! unknown handles wait (and H2 is off) only while a pass is owed that was
//! asked when no other pass of its kind had been asked in the minute before
//! (R1): in a stop loop the stream is not held back behind every pass.

use atlas_schema::{EventKind, File};

use super::Pipeline;
use super::file::{Fill, fill_file_event, forgets_cached};
use crate::completion::Reason;
use crate::config::Ticks;
use crate::fast::{FastMap, FastSet};
use crate::process::file_name;
use crate::recent::Recent;
use crate::services::{HandleKind, Lookups, Request, Snapshot};

/// Address history kept for the reuse rule (Creates, Opens, Closes).
const CHANGES_CAP: usize = 1 << 19;
/// The negative cache's cap.
const UNNAMABLE_CAP: usize = 1 << 16;
/// Events wait for a full pass only if none of its kind was asked in this
/// long before it (R1).
pub(super) const WAIT_ONCE_PER: std::time::Duration = std::time::Duration::from_secs(60);

/// One full pass of a kind.
#[derive(Debug, Clone, Copy)]
struct Pass {
    generation: u64,
    /// QPC when it was sent; `None` while it waits for the one before it.
    sent: Option<i64>,
    /// Its snapshot came and waits for stream time to reach it.
    replied: bool,
    /// Events on unknown handles of its kind wait for it (R1).
    may_wait: bool,
}

/// One kind's full passes.
#[derive(Debug, Default)]
struct Passes {
    /// Asked and neither applied nor failed, oldest first: at most one sent
    /// and unanswered, one waiting to be sent, and those replied.
    owed: Vec<Pass>,
    /// QPC of the last ask, for the one-minute rule.
    last_asked: Option<i64>,
    /// The last generation given.
    generation: u64,
}

pub struct Seeding {
    asks: FastMap<HandleKind, FastSet<u64>>,
    last_request: FastMap<HandleKind, i64>,
    latest: FastMap<HandleKind, FastSet<u64>>,
    queued: Vec<Snapshot>,
    /// (kind, address) → (owner PID, insertion order). Owner 0: the address
    /// was not in the table at all.
    unnamable: FastMap<(HandleKind, u64), (u32, u64)>,
    unnamable_seq: u64,
    changes: Recent<(HandleKind, u64)>,
    /// Each kind's full passes.
    passes: FastMap<HandleKind, Passes>,
    /// Passes with no reply `pass_timeout` after they were sent (B10).
    pub(super) pass_failures: u64,
    /// On-miss seeding (§7.4). Off, no snapshot comes after the start-up
    /// passes, so the address history is kept only until they are applied
    /// (plan 1b-4a-p2, R3).
    on_miss: bool,
}

impl Seeding {
    pub(super) fn new(on_miss: bool) -> Self {
        Seeding {
            asks: FastMap::default(),
            last_request: FastMap::default(),
            latest: FastMap::default(),
            queued: Vec::new(),
            unnamable: FastMap::default(),
            unnamable_seq: 0,
            changes: Recent::new(CHANGES_CAP),
            passes: FastMap::default(),
            pass_failures: 0,
            on_miss,
        }
    }

    /// Asks for a full pass of `kind` at QPC `now` (§7.4): sent at once unless
    /// one of its kind is sent and unanswered, then sent after it; merged into
    /// the one waiting, if any (B7). Events may wait for it only if no pass of
    /// its kind was asked in the `minute` before (R1).
    pub(super) fn ask_pass(&mut self, kind: HandleKind, now: i64, minute: i64, requests: &mut Vec<Request>) {
        let p = self.passes.entry(kind).or_default();
        let may_wait = p.last_asked.is_none_or(|t| now.saturating_sub(t) >= minute);
        p.last_asked = Some(now);
        if let Some(w) = p.owed.iter_mut().find(|x| x.sent.is_none()) {
            w.may_wait |= may_wait;
            return;
        }
        p.generation += 1;
        p.owed.push(Pass { generation: p.generation, sent: None, replied: false, may_wait });
        self.send_next(kind, now, requests);
    }

    /// Sends `kind`'s waiting pass once none is sent and unanswered.
    fn send_next(&mut self, kind: HandleKind, now: i64, requests: &mut Vec<Request>) {
        let Some(p) = self.passes.get_mut(&kind) else { return };
        if p.owed.iter().any(|x| x.sent.is_some() && !x.replied) {
            return;
        }
        if let Some(w) = p.owed.iter_mut().find(|x| x.sent.is_none()) {
            w.sent = Some(now);
            requests.push(Request::Seed { kind, addresses: Vec::new(), pass: w.generation });
        }
    }

    /// A pass sent `timeout` ago or more with no reply has failed (B10): its
    /// kind is no longer owed it, and the waiting one is sent.
    pub(super) fn expire_passes(&mut self, now: i64, timeout: i64, requests: &mut Vec<Request>) {
        for kind in [HandleKind::Key, HandleKind::File] {
            let Some(p) = self.passes.get_mut(&kind) else { continue };
            let before = p.owed.len();
            p.owed.retain(|x| x.replied || x.sent.is_none_or(|t| now.saturating_sub(t) < timeout));
            let failed = (before - p.owed.len()) as u64;
            if failed > 0 {
                self.pass_failures += failed;
                self.send_next(kind, now, requests);
            }
        }
    }

    /// Whether events on unknown handles of `kind` may wait for a pass owed
    /// (and H2 is off, provisional entries are made): only while a pass that
    /// events may wait for is owed (R1).
    pub(super) fn pass_may_wait(&self, kind: HandleKind) -> bool {
        self.passes.get(&kind).is_some_and(|p| p.owed.iter().any(|x| x.may_wait))
    }

    fn owed_any(&self) -> bool {
        self.passes.values().any(|p| !p.owed.is_empty())
    }

    fn mark_unnamable(&mut self, kind: HandleKind, address: u64, owner: u32) {
        if self.unnamable.len() >= UNNAMABLE_CAP {
            let n = self.unnamable.len();
            for k in crate::evict::oldest(self.unnamable.iter().map(|(k, (_, seq))| (*k, *seq)), n) {
                self.unnamable.remove(&k);
            }
        }
        self.unnamable_seq += 1;
        self.unnamable.insert((kind, address), (owner, self.unnamable_seq));
    }

    #[cfg(test)]
    pub(super) fn sizes(&self) -> [(&'static str, usize); 2] {
        [("address history", self.changes.len()), ("queued snapshots", self.queued.len())]
    }

    /// Forgets address history older than `before`.
    pub(super) fn expire(&mut self, before: i64) {
        self.changes.expire(before);
    }

    pub(super) fn ask(&mut self, kind: HandleKind, address: u64, enabled: bool) {
        if !enabled || self.latest.get(&kind).is_some_and(|s| s.contains(&address)) {
            return;
        }
        self.asks.entry(kind).or_default().insert(address);
    }

    /// Sends the batched questions, at most once per second per kind.
    pub(super) fn flush_asks(&mut self, now: i64, ticks: Ticks, requests: &mut Vec<Request>) {
        let second = ticks.of(std::time::Duration::from_secs(1));
        for kind in [HandleKind::Key, HandleKind::File] {
            let due = self.last_request.get(&kind).is_none_or(|t| now.saturating_sub(*t) >= second);
            if !due {
                continue;
            }
            if let Some(set) = self.asks.remove(&kind).filter(|s| !s.is_empty()) {
                let mut addresses: Vec<u64> = set.into_iter().collect();
                addresses.sort_unstable();
                requests.push(Request::Seed { kind, addresses, pass: 0 });
                self.last_request.insert(kind, now);
            }
        }
    }

    /// A snapshot came. A full pass's is kept only if its pass is the one sent
    /// and unanswered; a late one, from a pass that failed, is dropped. The
    /// next pass of its kind is then sent.
    pub(super) fn on_snapshot(&mut self, s: Snapshot, now: i64, requests: &mut Vec<Request>) {
        if !s.asked.is_empty() {
            self.queued.push(s);
            return;
        }
        let kind = s.kind;
        let Some(x) = self
            .passes
            .get_mut(&kind)
            .and_then(|p| p.owed.iter_mut().find(|x| x.generation == s.pass && x.sent.is_some() && !x.replied))
        else {
            return;
        };
        x.replied = true;
        self.queued.push(s);
        self.send_next(kind, now, requests);
    }

    /// A full pass was applied: its kind is no longer owed it.
    fn applied(&mut self, kind: HandleKind, generation: u64) {
        if let Some(p) = self.passes.get_mut(&kind) {
            p.owed.retain(|x| x.generation != generation);
        }
    }

    /// A Create/Open/Close for this address: it may now belong to someone else.
    pub(super) fn changed(&mut self, kind: HandleKind, address: u64, ts: i64) {
        if self.history_needed() {
            self.changes.insert((kind, address), ts);
        }
        self.unnamable.remove(&(kind, address));
    }

    /// Whether a snapshot is owed or queued, so its reuse rule needs the
    /// history. A pass asked later needs none from before it: nothing older
    /// waits for it.
    fn history_needed(&self) -> bool {
        self.on_miss || self.owed_any() || !self.queued.is_empty()
    }

    pub(super) fn last_change(&self, kind: HandleKind, address: u64) -> Option<i64> {
        self.changes.get(&(kind, address))
    }

    pub(super) fn is_unnamable(&self, kind: HandleKind, address: u64) -> bool {
        self.unnamable.contains_key(&(kind, address))
    }

    pub(super) fn owner_exited(&mut self, pid: u32) {
        self.unnamable.retain(|_, (owner, _)| *owner != pid);
    }

    pub fn negative_cache_len(&self) -> usize {
        self.unnamable.len()
    }

    pub fn negative_cache_capacity(&self) -> usize {
        self.unnamable.capacity()
    }

    pub fn history_len(&self) -> usize {
        self.changes.len()
    }

    pub fn history_capacity(&self) -> usize {
        self.changes.capacity()
    }
}

impl<L: Lookups> Pipeline<L> {
    /// Applies every queued snapshot taken at or before stream time `stream`.
    pub(super) fn apply_snapshots(&mut self, stream: i64) {
        if self.seeding.queued.is_empty() {
            return;
        }
        let (mut due, later): (Vec<Snapshot>, Vec<Snapshot>) =
            std::mem::take(&mut self.seeding.queued).into_iter().partition(|s| s.taken <= stream);
        self.seeding.queued = later;
        due.sort_by_key(|s| s.taken);
        for s in due {
            self.apply_snapshot(s);
        }
    }

    fn apply_snapshot(&mut self, s: Snapshot) {
        let kind = s.kind;
        let taken = s.taken;
        let in_table: FastSet<u64> = s.named.iter().map(|n| n.address).chain(s.unnamable.iter().map(|u| u.0)).collect();
        // Covered but not in the table: closed before the read. Nothing can name
        // the address until it is used again (the negative cache, owner 0). A
        // full pass covers only what existed when it read the table (review M1):
        // a handle first seen after it, opened in a later hole, waits for the next.
        let absent: FastSet<u64> = if s.asked.is_empty() {
            match kind {
                HandleKind::Key => self
                    .reg
                    .waiting
                    .iter()
                    .filter(|(r, ws)| {
                        !in_table.contains(r) && ws.iter().map(|w| w.ts).min().is_some_and(|t| t <= taken)
                    })
                    .map(|(r, _)| *r)
                    .collect(),
                HandleKind::File => self
                    .files
                    .map
                    .iter()
                    .filter(|(a, e)| e.nt.is_none() && e.since <= taken && !in_table.contains(a))
                    .map(|(a, _)| *a)
                    .collect(),
            }
        } else {
            s.asked.iter().copied().filter(|a| !in_table.contains(a)).collect()
        };
        let unchanged = |p: &Self, address: u64| p.seeding.last_change(kind, address).is_none_or(|c| c <= taken);
        for (address, owner) in &s.unnamable {
            if unchanged(self, *address) {
                self.seeding.mark_unnamable(kind, *address, *owner);
            }
        }
        for address in &absent {
            if unchanged(self, *address) {
                self.seeding.mark_unnamable(kind, *address, 0);
            }
        }
        match kind {
            HandleKind::Key => {
                for n in &s.named {
                    self.keys.seed(n.address, n.name.clone(), taken);
                }
                let roots: Vec<u64> =
                    self.reg.waiting.keys().copied().filter(|r| in_table.contains(r) || absent.contains(r)).collect();
                for root in roots {
                    let named = in_table.contains(&root) && !self.seeding.is_unnamable(kind, root);
                    self.answer_key_waiters(root, taken, named);
                }
            }
            HandleKind::File => {
                for n in &s.named {
                    self.seed_file(n.address, n.owner_pid, &n.name, taken);
                }
                for address in s.unnamable.iter().map(|u| u.0).chain(absent.iter().copied()) {
                    self.unnamable_file(address);
                }
            }
        }
        if s.asked.is_empty() {
            self.seeding.applied(kind, s.pass);
            if !self.seeding.history_needed() {
                self.seeding.changes = Recent::new(CHANGES_CAP);
            }
        }
        self.seeding.latest.insert(kind, in_table);
    }

    fn seed_file(&mut self, address: u64, owner: u32, nt: &str, taken: i64) {
        let opener = self.procs.lookup_at(owner, taken).map(|p| p.to_ref(&self.id));
        match self.files.map.get_mut(&address) {
            // An ETW event after the snapshot set this entry: keep it.
            Some(e) if e.since > taken => return,
            Some(e) if e.nt.is_some() => return,
            Some(e) => {
                e.nt = Some(nt.to_string());
                e.opener = opener.clone();
            }
            None => {
                self.files.map.insert(address, super::file::seeded_entry(nt, opener.clone(), taken));
                return;
            }
        }
        let waiting = self.files.map.get_mut(&address).map(|e| std::mem::take(&mut e.waiting)).unwrap_or_default();
        let changed = self.seeding.last_change(crate::services::HandleKind::File, address);
        let path = self.dos(nt);
        let file = File { name: file_name(&path).to_string(), path, hashes: None, signature: None };
        for (id, ts, fill) in waiting {
            if !self.completion.is_waiting(id, Reason::Seeder) {
                continue;
            }
            // Any Create or Close since the earlier of the event and the read: the
            // address may have changed hands (conservative for a late snapshot).
            let reused = changed.is_some_and(|c| c > ts.min(taken));
            if reused || (fill == Fill::Opened && opener.is_none()) {
                continue; // left to its deadline
            }
            let (f, a) = (file.clone(), opener.clone());
            let mut forget = true;
            self.completion.update(id, |e| {
                if let EventKind::File(x) = &e.kind {
                    forget = forgets_cached(&x.action);
                }
                fill_file_event(e, fill, f, a)
            });
            self.completion.resolve(id, Reason::Seeder);
            if forget {
                self.requests.push(Request::InvalidateHash { nt_path: nt.to_string() });
            }
        }
    }

    /// The seeder saw the handle but could not name it: its waiting events do
    /// not wait any longer (§7.4).
    fn unnamable_file(&mut self, address: u64) {
        let waiting = self.files.map.get_mut(&address).map(|e| std::mem::take(&mut e.waiting)).unwrap_or_default();
        for (id, _, _) in waiting {
            if !self.completion.is_waiting(id, Reason::Seeder) {
                continue;
            }
            self.completion.cancel(id);
            self.counters.unknown_file_object += 1;
        }
    }
}
