//! Pipeline scenarios (sensor spec §12.1): synthetic events in, domain events
//! out, with a fake clock and fake Windows services.

use std::net::IpAddr;

use atlas_etw::parse::*;
use atlas_schema::classes::dns::DnsAction;
use atlas_schema::classes::file::FileAction;
use atlas_schema::classes::network::{NetworkAction, NetworkDirection, NetworkProtocol};
use atlas_schema::classes::process::ProcessActivity;
use atlas_schema::classes::registry::{RegType, RegValueType, RegistryKeyAction, RegistryValueAction};
use atlas_schema::{BootId, DeviceUid, Event, EventKind, Hashes, Integrity, decode_event, encode_event};

use super::{Pipeline, Setup};
use crate::config::{Config, Ticks};
use crate::fakes::{FakeLookups, sequential_ids};
use crate::input::{Header, Incoming, Session};
use crate::process::{Identity, start_key};
use crate::services::{
    EarlyKey, EnrichTarget, HandleKind, LiveProcess, Named, Reply, Request, Snapshot, ValueData, ValueRead,
};
use crate::time::Anchor;

const FREQ: i64 = 10_000_000;
const BOOT: u16 = 7;
const AGENT: u64 = 0x0007_0000_0000_0999;
const SID: &str = "S-1-5-21-1-2-3-1001";

fn ms(n: i64) -> i64 {
    n * FREQ / 1000
}

fn key(seq: u64) -> u64 {
    start_key(BOOT, seq)
}

fn identity() -> Identity {
    Identity { device: DeviceUid::from_bytes([0xd0; 16]), boot: BootId::from_bytes([0xb0; 16]), kernel_boot_id: BOOT }
}

struct T {
    p: Pipeline<FakeLookups>,
    out: Vec<Event>,
    reqs: Vec<Request>,
    now: i64,
}

impl T {
    fn new() -> T {
        T::with(Config::default(), FakeLookups::default())
    }

    /// With on-miss seeding on (off by default since plan 1b-4a-p2, R2).
    fn seeding_on_miss() -> T {
        T::with(Config { seed_on_miss: true, ..Config::default() }, FakeLookups::default())
    }

    fn with(config: Config, lookups: FakeLookups) -> T {
        let lookups = lookups.with_device(r"\Device\HarddiskVolume3", "C:");
        let mut accounts = lookups.accounts.clone();
        accounts.insert(SID.into(), r"DESK\jake".into());
        let lookups = FakeLookups { accounts, ..lookups };
        let setup = Setup {
            config,
            ticks: Ticks::new(FREQ),
            anchor: Anchor { qpc: 0, unix_ns: 1_790_000_000_000_000_000 },
            identity: identity(),
            current_control_set: 1,
            self_keys: vec![AGENT],
            started: 0,
        };
        let mut p = Pipeline::new(setup, lookups, sequential_ids()).unwrap();
        let reqs = p.take_requests();
        T { p, out: Vec::new(), reqs, now: 0 }
    }

    /// An event from Session A (or B for classic process events) at `at` ms.
    fn ev(&mut self, at: i64, pid: u32, start: Option<u64>, event: RawEvent) {
        let session = if matches!(event, RawEvent::ClassicProcess(_)) { Session::Process } else { Session::Sensor };
        let header = Header { session, pid, tid: 1, ts: ms(at), start_key: start };
        self.p.push(Incoming { header, event });
    }

    /// Advances the clock to `at` ms.
    fn at(&mut self, at: i64) -> &mut Self {
        self.now = ms(at);
        self.out.extend(self.p.tick(self.now));
        self.reqs.extend(self.p.take_requests());
        self
    }

    fn reply(&mut self, r: Reply) {
        self.p.reply(r);
    }

    /// Runs far ahead: every hold, window and deadline passes. Two ticks: the
    /// first releases what is held (deadlines start then), the second passes them.
    fn settle(&mut self) -> Vec<Event> {
        let t = self.now / (FREQ / 1000) + 60_000;
        self.at(t);
        self.at(t + 70_000);
        std::mem::take(&mut self.out)
    }

    fn requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.reqs)
    }
}

/// Every emitted event must pass the schema's validating decoder unchanged.
fn valid(events: &[Event]) {
    for e in events {
        let back = decode_event(&encode_event(e.clone())).unwrap_or_else(|err| panic!("{err}: {e:?}"));
        assert_eq!(&back, e);
    }
}

// ---- builders ----

fn wstr(s: &str) -> WStr {
    s.into()
}

/// `S-1-16-<rid>`: a mandatory label.
fn label(rid: u32) -> Sid {
    let mut b = vec![1u8, 1, 0, 0, 0, 0, 0, 16];
    b.extend(rid.to_le_bytes());
    Sid::from_bytes(&b).unwrap()
}

fn kp_start(pid: u32, seq: u64, ppid: u32, pseq: u64, image: &str) -> RawEvent {
    RawEvent::ProcessStart(ProcessStart {
        pid,
        sequence_number: seq,
        create_time: 134_354_398_476_102_067,
        parent_pid: ppid,
        parent_sequence_number: pseq,
        session_id: 1,
        flags: 0,
        token_elevation_type: 3,
        token_is_elevated: 0,
        mandatory_label: label(8192),
        image_name: wstr(image),
        image_checksum: 0,
        time_date_stamp: 0,
        package_full_name: WStr::default(),
        package_relative_app_id: WStr::default(),
        security_mitigations: Some(0),
    })
}

/// `SID` (S-1-5-21-1-2-3-1001).
fn sid() -> Sid {
    let mut b = vec![1u8, 5, 0, 0, 0, 0, 0, 5];
    for s in [21u32, 1, 2, 3, 1001] {
        b.extend(s.to_le_bytes());
    }
    Sid::from_bytes(&b).unwrap()
}

fn classic(kind: ClassicKind, pid: u32, ppid: u32, cmd: &str) -> RawEvent {
    classic_at(kind, 0, pid, ppid, cmd)
}

/// A classic event with its process key (the EPROCESS address).
fn classic_at(kind: ClassicKind, object: u64, pid: u32, ppid: u32, cmd: &str) -> RawEvent {
    RawEvent::ClassicProcess(ClassicProcess {
        kind,
        unique_process_key: object,
        pid,
        parent_pid: ppid,
        session_id: 1,
        exit_status: 259,
        directory_table_base: 0,
        flags: 0,
        user_sid: Some(sid()),
        image_file_name: Box::from(&b"x.exe"[..]),
        command_line: wstr(cmd),
        package_full_name: WStr::default(),
        application_id: WStr::default(),
    })
}

fn create(irp: u64, fo: u64, name: &str, options: u32) -> RawEvent {
    RawEvent::FileCreate(FileCreate {
        irp,
        file_object: fo,
        issuing_tid: 1,
        create_options: options,
        create_attributes: 0,
        share_access: 7,
        file_name: wstr(name),
    })
}

fn handle(fo: u64) -> FileHandle {
    FileHandle { irp: 0, file_object: fo, file_key: 0, issuing_tid: 1 }
}

fn write(fo: u64) -> RawEvent {
    RawEvent::FileWrite(FileWrite {
        byte_offset: 0,
        irp: 0,
        file_object: fo,
        file_key: 0,
        issuing_tid: 1,
        io_size: 5,
        io_flags: 0,
        extra_flags: 0,
    })
}

fn set_info(fo: u64, class: u32) -> RawEvent {
    RawEvent::FileSetInfo(FileSetInfo {
        irp: 0,
        file_object: fo,
        file_key: 0,
        extra_information: 0,
        issuing_tid: 1,
        info_class: class,
    })
}

fn op_end(irp: u64, status: u32) -> RawEvent {
    RawEvent::FileOpEnd(FileOpEnd { irp, extra_information: 0, status })
}

/// A Cleanup with its Irp and FileKey, for the outcome that follows.
fn cleanup(irp: u64, fo: u64, file_key: u64) -> RawEvent {
    RawEvent::FileCleanup(FileHandle { irp, file_object: fo, file_key, issuing_tid: 1 })
}

/// A Cleanup's successful OperationEnd reporting `FILE_CLEANUP_*` (`info`).
fn outcome(irp: u64, info: u64) -> RawEvent {
    RawEvent::FileOpEnd(FileOpEnd { irp, extra_information: info, status: 0 })
}

fn set_delete(fo: u64, file_key: u64, delete: bool) -> RawEvent {
    RawEvent::FileSetDelete(FileSetInfo {
        irp: 0,
        file_object: fo,
        file_key,
        extra_information: u64::from(delete),
        issuing_tid: 1,
        info_class: 13,
    })
}

fn delete_path(irp: u64, fo: u64, file_key: u64, path: &str) -> RawEvent {
    RawEvent::FileDeletePath(FilePath { file_key, ..path_event(irp, fo, path) })
}

fn path_event(irp: u64, fo: u64, path: &str) -> FilePath {
    FilePath {
        irp,
        file_object: fo,
        file_key: 0,
        extra_information: 0,
        issuing_tid: 1,
        info_class: 64,
        file_path: wstr(path),
    }
}

fn reg_open(key: u64, base: u64, rel: &str, disposition: u32) -> RegOpen {
    RegOpen {
        base_object: base,
        key_object: key,
        status: 0,
        disposition,
        base_name: WStr::default(),
        relative_name: wstr(rel),
    }
}

fn reg_set(key: u64, name: &str, value_type: u32, size: u32) -> RawEvent {
    RawEvent::RegSetValue(RegSetValue {
        key_object: key,
        status: 0,
        value_type,
        data_size: size,
        key_name: WStr::default(),
        value_name: wstr(name),
        value_name_ambiguous: false,
        captured_data: Box::default(),
        previous_data_type: 0,
        previous_data_size: 0,
        previous_data: Box::default(),
    })
}

fn net(pid: u32, s: &str, sport: u16, d: &str, dport: u16) -> NetEvent {
    NetEvent { pid, size: 0, saddr: s.parse().unwrap(), sport, daddr: d.parse().unwrap(), dport, seqnum: 0, connid: 0 }
}

/// A process already running (as the rundown would seed it).
fn running(t: &mut T, pid: u32, seq: u64, image: &str) {
    t.p.lookups.live.insert(
        pid,
        LiveProcess { start_key: key(seq), image_path: image.into(), command_line: Some(format!("{image} --x")) },
    );
    t.ev(0, 0, None, classic(ClassicKind::DcStart, pid, 1, ""));
}

const EXPLORER: &str = r"\Device\HarddiskVolume3\Windows\explorer.exe";
const CMD: &str = r"\Device\HarddiskVolume3\Windows\System32\cmd.exe";

fn launches(events: &[Event]) -> Vec<&atlas_schema::Process> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Process(ProcessActivity::Launch { process, .. }) => Some(process),
            _ => None,
        })
        .collect()
}

fn files(events: &[Event]) -> Vec<(&str, String, u32)> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::File(f) => Some((
                match &f.action {
                    FileAction::Create => "create",
                    FileAction::Update => "update",
                    FileAction::Delete => "delete",
                    FileAction::Rename { .. } => "rename",
                    FileAction::SetAttributes => "setattr",
                    FileAction::Open => "open",
                    FileAction::Read => "read",
                },
                f.file.path.clone(),
                f.actor.pid,
            )),
            _ => None,
        })
        .collect()
}

// ---- processes ----

#[test]
fn a_launch_joins_both_halves_in_either_order() {
    for classic_first in [false, true] {
        let mut t = T::new();
        running(&mut t, 100, 10, EXPLORER);
        let (kp, cl) = (kp_start(200, 20, 100, 10, CMD), classic(ClassicKind::Start, 200, 100, "cmd /c dir"));
        if classic_first {
            t.ev(5, 100, None, cl);
            t.ev(5, 100, Some(key(10)), kp);
        } else {
            t.ev(5, 100, Some(key(10)), kp);
            t.ev(5, 100, None, cl);
        }
        t.at(1_000);
        let enrich = t.requests().into_iter().find_map(|r| match r {
            Request::Enrich { id, target: EnrichTarget::LaunchImage, nt_path } => Some((id, nt_path)),
            _ => None,
        });
        let (id, nt) = enrich.expect("an enrichment request");
        assert_eq!(nt, CMD);
        assert!(t.out.is_empty(), "waits for enrichment");
        t.reply(Reply::Enriched { id, hashes: Some(Hashes { sha256: Some([7; 32]) }), signature: None, error: false });
        let out = t.settle();
        let l = launches(&out);
        assert_eq!(l.len(), 1, "classic first: {classic_first}");
        let p = l[0];
        assert_eq!(
            (p.pid, p.file.path.as_str(), p.file.name.as_str()),
            (200, r"C:\Windows\System32\cmd.exe", "cmd.exe")
        );
        assert_eq!(p.cmd_line, "cmd /c dir");
        assert_eq!(p.user.as_ref().map(|u| (u.uid.as_str(), u.name.as_str())), Some((SID, r"DESK\jake")));
        assert_eq!(p.integrity, Some(Integrity::Medium));
        assert_eq!(p.uid, identity().uid(key(20)));
        assert_eq!(p.parent_process.as_ref().map(|r| r.file.name.as_str()), Some("explorer.exe"));
        assert_eq!(p.file.hashes, Some(Hashes { sha256: Some([7; 32]) }));
        assert_eq!(p.created_time, 1_790_966_247_610_206_700);
        if let EventKind::Process(ProcessActivity::Launch { actor, .. }) = &out[0].kind {
            assert_eq!(actor.file.name, "explorer.exe");
        }
        assert_eq!(t.p.counters().launch_join_miss, 0);
        valid(&out);
    }
}

#[test]
fn a_join_miss_takes_the_command_line_from_the_live_process() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.p.lookups.live.insert(
        200,
        LiveProcess { start_key: key(20), image_path: CMD.into(), command_line: Some("cmd /live".into()) },
    );
    t.ev(5, 100, Some(key(10)), kp_start(200, 20, 100, 10, CMD));
    let out = t.settle();
    let l = launches(&out);
    assert_eq!(l[0].cmd_line, "cmd /live");
    let c = t.p.counters();
    assert_eq!((c.launch_join_miss, c.enrichment_misses), (1, 1));
}

/// A Launch of pid 200 (start key 20, process key 0x200) by explorer, both
/// halves joined, out by 2 s.
fn launched(t: &mut T) {
    running(t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), kp_start(200, 20, 100, 10, CMD));
    t.ev(5, 100, None, classic_at(ClassicKind::Start, 0x200, 200, 100, "cmd /launched"));
    t.at(2_000);
}

/// Plan 1b-4b-1a (R2): in a mid-run rundown a process the cache knows by its
/// process key keeps its entry: no live lookup, its parent, image and start kept.
#[test]
fn a_mid_run_rundown_keeps_a_known_process() {
    let mut t = T::new();
    launched(&mut t);
    // A live lookup would give another image and command line.
    t.p.lookups.live.insert(
        200,
        LiveProcess { start_key: key(20), image_path: EXPLORER.into(), command_line: Some("live".into()) },
    );
    t.p.session_b_hole(ms(3_000));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /rundown"));
    t.at(5_000);
    let p = t.p.procs.get(key(20)).unwrap();
    assert_eq!((p.path.as_str(), p.cmd_line.as_deref()), (r"C:\Windows\System32\cmd.exe", Some("cmd /launched")));
    assert!(p.parent.is_some() && p.integrity.is_some(), "what the Launch gave is kept");
    assert!(t.p.procs.lookup_at(200, ms(4)).is_none(), "its start is still the Launch's");
    assert!(launches(&t.out).len() == 1, "the rundown emits nothing");
}

/// Plan 1b-4b-1a (R2): a known process whose classic half was lost gains only
/// what it lacked (here the user), found through the live process.
#[test]
fn a_mid_run_rundown_fills_only_empty_fields() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.p.lookups.live.insert(200, LiveProcess { start_key: key(20), image_path: CMD.into(), command_line: None });
    t.ev(5, 100, Some(key(10)), kp_start(200, 20, 100, 10, CMD)); // no classic half: a join miss
    t.at(2_000);
    let before = t.p.procs.get(key(20)).unwrap().clone();
    assert!(before.user.is_none() && before.cmd_line.is_none());
    t.p.session_b_hole(ms(3_000));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /rundown"));
    t.at(5_000);
    let p = t.p.procs.get(key(20)).unwrap();
    assert_eq!(p.cmd_line.as_deref(), Some("cmd /rundown"));
    assert!(p.user.is_some(), "the user filled");
    assert_eq!((&p.parent, &p.integrity, &p.created_time), (&before.parent, &before.integrity, &before.created_time));
}

/// Plan 1b-4b-1a (R2): a process started in the hole is added from the
/// hole's start, not from the agent's start; a PID reused in the hole gets the
/// new process, the old one kept.
#[test]
fn a_mid_run_rundown_adds_a_process_started_in_the_hole() {
    let mut t = T::new();
    launched(&mut t);
    // In the hole: pid 200 exits (its End lost) and a new process takes its
    // PID; pid 300 starts.
    t.p.lookups.live.insert(200, LiveProcess { start_key: key(21), image_path: CMD.into(), command_line: None });
    t.p.lookups.live.insert(300, LiveProcess { start_key: key(30), image_path: EXPLORER.into(), command_line: None });
    t.p.session_b_hole(ms(3_000));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x210, 200, 100, "cmd /new"));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x300, 300, 100, "explorer /new"));
    t.at(5_000);
    let new = t.p.procs.lookup_at(300, ms(3_100)).expect("added");
    assert_eq!((new.start_key, new.cmd_line.as_deref()), (key(30), Some("explorer /new")));
    assert!(t.p.procs.lookup_at(300, ms(2_900)).is_none(), "from the hole's start");
    assert_eq!(t.p.procs.lookup_at(200, ms(3_100)).unwrap().start_key, key(21), "the PID's new process");
    assert_eq!(t.p.procs.lookup_at(200, ms(2_900)).unwrap().start_key, key(20), "the old one kept");
    assert_eq!(launches(&t.out).len(), 1);
}

/// Plan 1b-4b-1a (R2): the index goes at End, so a reused process key is not
/// taken for the process that had it; the first rundown is unchanged.
#[test]
fn the_process_key_index_goes_at_end() {
    let sizes = |t: &T| t.p.sizes().into_iter().find(|s| s.0 == "process_keys").unwrap().1;
    let mut t = T::new();
    t.p.lookups.live.insert(400, LiveProcess { start_key: key(40), image_path: CMD.into(), command_line: None });
    t.ev(0, 0, None, classic_at(ClassicKind::DcStart, 0x400, 400, 4, "first"));
    t.at(1_000);
    assert_eq!(sizes(&t), 1, "the first rundown fills the index");
    assert!(t.p.procs.lookup_at(400, ms(0)).is_some(), "from the agent's start");
    launched(&mut t);
    assert_eq!(sizes(&t), 2);
    t.ev(2_100, 200, None, classic_at(ClassicKind::End, 0x200, 200, 100, ""));
    t.ev(2_100, 4, None, stop_ev(200, 20));
    t.at(3_000);
    assert_eq!(sizes(&t), 1);
    // Its EPROCESS reused for another process with the same PID.
    t.p.lookups.live.insert(200, LiveProcess { start_key: key(22), image_path: CMD.into(), command_line: None });
    t.p.session_b_hole(ms(3_000));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /reused"));
    t.at(5_000);
    assert_eq!(t.p.procs.lookup_at(200, ms(3_100)).unwrap().start_key, key(22));
    assert_eq!(t.p.procs.get(key(20)).unwrap().cmd_line.as_deref(), Some("cmd /launched"));
}

/// Plan 1b-4b-1a (R2): with the End lost in the hole, a process key reused
/// by another process is not taken for the old one: known needs the same PID
/// and no Terminate seen.
#[test]
fn a_reused_process_key_is_not_taken_for_its_old_process() {
    // The old process's Terminate came (Session A), its classic End did not.
    let mut t = T::new();
    launched(&mut t);
    t.ev(2_100, 4, None, stop_ev(200, 20));
    t.p.lookups.live.insert(200, LiveProcess { start_key: key(22), image_path: CMD.into(), command_line: None });
    t.p.session_b_hole(ms(2_500));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 200, 100, "cmd /same-pid"));
    t.at(5_000);
    assert_eq!(t.p.procs.lookup_at(200, ms(3_000)).unwrap().cmd_line.as_deref(), Some("cmd /same-pid"));
    assert_eq!(t.p.procs.get(key(20)).unwrap().cmd_line.as_deref(), Some("cmd /launched"));
    // Neither came: the key now belongs to a process with another PID.
    let mut t = T::new();
    launched(&mut t);
    t.p.lookups.live.insert(500, LiveProcess { start_key: key(50), image_path: CMD.into(), command_line: None });
    t.p.session_b_hole(ms(2_500));
    t.ev(3_600, 0, None, classic_at(ClassicKind::DcStart, 0x200, 500, 100, "cmd /other-pid"));
    t.at(5_000);
    assert_eq!(t.p.procs.lookup_at(500, ms(3_000)).unwrap().start_key, key(50));
    assert_eq!(t.p.procs.get(key(20)).unwrap().cmd_line.as_deref(), Some("cmd /launched"));
}

#[test]
fn a_classic_half_alone_uses_the_live_process_for_its_start_key() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.p.lookups.live.insert(300, LiveProcess { start_key: key(30), image_path: CMD.into(), command_line: None });
    t.ev(5, 100, None, classic(ClassicKind::Start, 300, 100, "cmd /only-classic"));
    let out = t.settle();
    let l = launches(&out);
    assert_eq!((l[0].uid, l[0].cmd_line.as_str()), (identity().uid(key(30)), "cmd /only-classic"));
    // Without a live process there is no start key, hence no uid: dropped.
    let mut t = T::new();
    t.ev(5, 100, None, classic(ClassicKind::Start, 301, 100, "gone"));
    assert!(launches(&t.settle()).is_empty());
    assert_eq!(t.p.counters().launch_join_miss, 1);
}

#[test]
fn terminate_from_the_cache_or_from_the_event() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let stop = |pid, seq| {
        RawEvent::ProcessStop(ProcessStop {
            pid,
            sequence_number: seq,
            create_time: 0,
            exit_time: 0,
            exit_code: 7,
            image_name: Box::from(&b"gone.exe"[..]),
        })
    };
    t.ev(10, 100, Some(key(10)), stop(100, 10));
    t.ev(11, 555, Some(key(55)), stop(555, 55));
    let out = t.settle();
    let terms: Vec<_> = out
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Process(ProcessActivity::Terminate { process, exit_code }) => {
                Some((process.file.name.clone(), *exit_code))
            }
            _ => None,
        })
        .collect();
    assert_eq!(terms, [("explorer.exe".into(), Some(7)), ("gone.exe".into(), Some(7))]);
    valid(&out);
}

#[test]
fn actors_resolve_at_the_events_time_across_pid_reuse() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), kp_start(400, 40, 100, 10, CMD));
    t.ev(5, 100, None, classic(ClassicKind::Start, 400, 100, "first"));
    t.ev(
        20,
        400,
        Some(key(40)),
        RawEvent::ProcessStop(ProcessStop {
            pid: 400,
            sequence_number: 40,
            create_time: 0,
            exit_time: 0,
            exit_code: 0,
            image_name: Box::from(&b"cmd.exe"[..]),
        }),
    );
    let notepad = r"\Device\HarddiskVolume3\Windows\notepad.exe";
    t.ev(30, 100, Some(key(10)), kp_start(400, 41, 100, 10, notepad)); // PID 400 reused
    t.ev(30, 100, None, classic(ClassicKind::Start, 400, 100, "second"));
    let f = r"\Device\HarddiskVolume3\a.txt";
    t.ev(
        15,
        400,
        Some(key(40)),
        RawEvent::FileCreateNew(FileCreate {
            irp: 1,
            file_object: 1,
            issuing_tid: 1,
            create_options: 0,
            create_attributes: 0,
            share_access: 0,
            file_name: wstr(f),
        }),
    );
    t.ev(
        35,
        400,
        Some(key(41)),
        RawEvent::FileCreateNew(FileCreate {
            irp: 2,
            file_object: 2,
            issuing_tid: 1,
            create_options: 0,
            create_attributes: 0,
            share_access: 0,
            file_name: wstr(f),
        }),
    );
    let out = t.settle();
    let actors: Vec<_> = out
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::File(x) => Some(x.actor.file.name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(actors, ["cmd.exe", "notepad.exe"]);
}

#[test]
fn an_unknown_actor_with_a_start_key_is_kept_bare_and_counted() {
    let mut t = T::new();
    t.ev(
        5,
        777,
        Some(key(77)),
        RawEvent::FileCreateNew(FileCreate {
            irp: 1,
            file_object: 1,
            issuing_tid: 1,
            create_options: 0,
            create_attributes: 0,
            share_access: 0,
            file_name: wstr(r"\Device\HarddiskVolume3\x"),
        }),
    );
    let out = t.settle();
    let EventKind::File(f) = &out[0].kind else { panic!() };
    assert_eq!((f.actor.uid, f.actor.pid, f.actor.file.path.as_str()), (identity().uid(key(77)), 777, ""));
    assert_eq!(t.p.counters().actor_unresolved.values().sum::<u64>(), 1);
    valid(&out);
}

#[test]
fn a_network_event_for_an_unknown_pid_is_dropped_and_counted() {
    let mut t = T::new();
    t.ev(5, 4, None, RawEvent::TcpConnect(net(999, "10.0.0.5", 50000, "1.2.3.4", 443)));
    assert!(t.settle().is_empty());
    assert_eq!(t.p.counters().actor_dropped.values().sum::<u64>(), 1);
}

#[test]
fn events_are_ordered_before_the_state_sees_them() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    // The child's image load arrives before its ProcessStart, with a later time.
    t.ev(
        6,
        500,
        Some(key(50)),
        RawEvent::ImageLoad(ImageLoad {
            image_base: 0x1000,
            image_size: 0x10,
            pid: 500,
            image_checksum: 0,
            time_date_stamp: 0,
            default_base: 0,
            image_name: wstr(CMD),
        }),
    );
    t.ev(5, 100, Some(key(10)), kp_start(500, 50, 100, 10, CMD));
    let out = t.settle();
    let module_actor = out.iter().find_map(|e| match &e.kind {
        EventKind::Module(m) => Some(m.actor.file.name.clone()),
        _ => None,
    });
    assert_eq!(module_actor.as_deref(), Some("cmd.exe"));
    assert_eq!(t.p.counters().late_arrivals, 0);
    assert_eq!(t.p.counters().actor_unresolved.values().sum::<u64>(), 0);
}

// ---- files ----

#[test]
fn one_update_per_written_handle_with_the_opener_as_actor() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\Users\jake\a.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), write(0xA));
    t.ev(7, 100, Some(key(10)), write(0xA));
    // The cache manager closes it from System: the actor is still the opener.
    t.ev(8, 4, None, RawEvent::FileCleanup(handle(0xA)));
    t.ev(9, 4, None, write(0xA)); // a lazy-writer flush after Cleanup
    t.ev(10, 4, None, RawEvent::FileClose(handle(0xA)));
    // An overwrite: Create on an existing file plus end-of-file truncation.
    t.ev(20, 100, Some(key(10)), create(2, 0xB, f, 0));
    t.ev(21, 100, Some(key(10)), set_info(0xB, 19));
    t.ev(22, 100, Some(key(10)), RawEvent::FileCleanup(handle(0xB)));
    let out = t.settle();
    assert_eq!(
        files(&out),
        [("update", r"C:\Users\jake\a.txt".into(), 100), ("update", r"C:\Users\jake\a.txt".into(), 100)]
    );
    assert_eq!(t.p.counters().writes_after_cleanup, 1);
    valid(&out);
}

/// The paths the hash and 8.3 caches were told to forget, in order.
fn forgotten(t: &mut T) -> Vec<String> {
    t.requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::InvalidateHash { nt_path } => Some(nt_path),
            _ => None,
        })
        .collect()
}

/// R6: every bounded structure by name, each with its entries and capacity.
#[test]
fn the_sizes_name_each_bounded_structure() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(0x1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), create(0x2, 0xB, r"\Device\HarddiskVolume3\b.txt", 0));
    t.at(400); // still held
    let held = t.p.sizes();
    let names: Vec<&str> = held.iter().map(|s| s.0).collect();
    assert_eq!(
        names,
        [
            "ordering",
            "completion",
            "pending",
            "processes",
            "process_keys",
            "file_map",
            "key_map",
            "confirmed_irps",
            "failed_irps",
            "watch_opens",
            "cleaned_fos",
            "retiring_fos",
            "address_history",
            "negative_cache",
            "tcp",
            "udp_flows"
        ]
    );
    let get = |s: &[(&str, u64, u64)], n: &str| s.iter().find(|x| x.0 == n).map(|x| (x.1, x.2)).unwrap();
    assert!(get(&held, "ordering").0 >= 2, "both Creates held");
    assert!(held.iter().all(|(_, len, cap)| len <= cap), "{held:?}");
    t.at(1_200);
    let after = t.p.sizes();
    assert_eq!(get(&after, "ordering").0, 0);
    assert_eq!(get(&after, "file_map").0, 2, "both handles mapped");
    assert!(get(&after, "processes").0 >= 1);
}

/// D6: the System process sets the basic information of the DLLs starting
/// processes load; forgetting their hashes then re-hashed them on every launch.
#[test]
fn a_set_attributes_leaves_the_caches_alone_and_an_update_does_not() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\Windows\System32\kernel32.dll";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), set_info(0xA, 4));
    t.ev(7, 100, Some(key(10)), write(0xA));
    t.ev(8, 100, Some(key(10)), RawEvent::FileCleanup(handle(0xA)));
    let out = t.settle();
    assert_eq!(
        files(&out),
        [
            ("setattr", r"C:\Windows\System32\kernel32.dll".into(), 100),
            ("update", r"C:\Windows\System32\kernel32.dll".into(), 100)
        ]
    );
    assert_eq!(forgotten(&mut t), [f], "the Update only");
    valid(&out);
}

/// The same for a handle the seeder names: the waiting SetAttributes is
/// answered without forgetting, the waiting Update forgets.
#[test]
fn a_set_attributes_the_seeder_answers_leaves_the_caches_alone() {
    let mut t = T::seeding_on_miss();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\Windows\System32\kernel32.dll";
    t.ev(5, 100, Some(key(10)), set_info(0xB, 4)); // a handle from before the agent
    t.ev(6, 100, Some(key(10)), write(0xB));
    t.ev(7, 4, None, RawEvent::FileCleanup(handle(0xB)));
    t.at(1_000);
    assert_eq!(seed_asks(&mut t, HandleKind::File), [vec![0xB]]);
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::File,
        taken: ms(1_000),
        asked: vec![0xB],
        pass: 0,
        named: vec![Named { address: 0xB, owner_pid: 100, name: f.into() }],
        unnamable: vec![],
    }));
    let out = t.settle();
    assert_eq!(
        files(&out),
        [
            ("setattr", r"C:\Windows\System32\kernel32.dll".into(), 100),
            ("update", r"C:\Windows\System32\kernel32.dll".into(), 100)
        ]
    );
    assert_eq!(forgotten(&mut t), [f], "the Update only");
    valid(&out);
}

/// Review m4: every action but SetAttributes makes the caches forget, Delete
/// and Rename included (a Delete on a known handle, or at a delete-on-close
/// Cleanup, asks `forgets_cached`).
#[test]
fn only_a_set_attributes_leaves_the_caches_alone() {
    let file_result = atlas_schema::File { name: String::new(), path: String::new(), hashes: None, signature: None };
    let actions = [
        (FileAction::Create, true),
        (FileAction::Read, true),
        (FileAction::Update, true),
        (FileAction::Delete, true),
        (FileAction::Rename { file_result }, true),
        (FileAction::Open, true),
        (FileAction::SetAttributes, false),
    ];
    for (action, forgets) in actions {
        assert_eq!(super::file::forgets_cached(&action), forgets, "{action:?}");
    }
}

/// The renames' results, the only part a rename of an unknown handle carries.
fn rename_results(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::File(f) => match &f.action {
                FileAction::Rename { file_result } => Some(file_result.path.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn delete_on_close_is_a_delete_when_the_cleanup_reports_it() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\tmp\d.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, FileCreate::DELETE_ON_CLOSE));
    t.ev(6, 100, Some(key(10)), cleanup(2, 0xA, 0x50));
    t.ev(6, 100, Some(key(10)), outcome(2, crate::cleanup::FILE_DELETED));
    // Cleared through FileDispositionInformationEx before the Cleanup: no outcome, no Delete.
    t.ev(7, 100, Some(key(10)), create(3, 0xB, r"\Device\HarddiskVolume3\tmp\e.txt", FileCreate::DELETE_ON_CLOSE));
    t.ev(8, 100, Some(key(10)), set_delete(0xB, 0x51, false));
    t.ev(9, 100, Some(key(10)), cleanup(4, 0xB, 0x51));
    t.ev(9, 100, Some(key(10)), outcome(4, crate::cleanup::FILE_REMAINS));
    assert_eq!(files(&t.settle()), [("delete", r"C:\tmp\d.txt".into(), 100)]);
}

#[test]
fn an_undelete_gives_no_delete() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\u.txt", 0));
    t.ev(6, 100, Some(key(10)), set_delete(0xA, 0x50, true));
    t.ev(6, 100, Some(key(10)), delete_path(2, 0xA, 0x50, r"\Device\HarddiskVolume3\u.txt"));
    t.ev(7, 100, Some(key(10)), set_delete(0xA, 0x50, false));
    t.ev(8, 100, Some(key(10)), cleanup(3, 0xA, 0x50));
    t.ev(8, 100, Some(key(10)), outcome(3, crate::cleanup::FILE_REMAINS));
    // On SMB the outcome is unknown: a cleared request is not reported either.
    t.ev(9, 100, Some(key(10)), create(4, 0xB, r"\Device\Mup\srv\share\u.txt", 0));
    t.ev(10, 100, Some(key(10)), delete_path(5, 0xB, 0x60, r"\Device\Mup\srv\share\u.txt"));
    t.ev(11, 100, Some(key(10)), set_delete(0xB, 0x60, false));
    t.ev(12, 100, Some(key(10)), cleanup(6, 0xB, 0x60));
    t.ev(12, 100, Some(key(10)), outcome(6, crate::cleanup::UNKNOWN));
    assert!(files(&t.settle()).is_empty());
    assert_eq!(t.p.counters().file_delete_outcome_unknown, 0);
}

#[test]
fn a_delete_comes_from_the_cleanup_that_removed_the_name_with_the_requester_as_actor() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    running(&mut t, 200, 20, CMD);
    let f = r"\Device\HarddiskVolume3\shared.txt";
    // 200 holds the file open; 100 asks for the delete and closes first.
    t.ev(5, 200, Some(key(20)), create(1, 0xB, f, 0));
    t.ev(6, 100, Some(key(10)), create(2, 0xA, f, 0));
    t.ev(7, 100, Some(key(10)), set_delete(0xA, 0x50, true));
    t.ev(7, 100, Some(key(10)), delete_path(3, 0xA, 0x50, f));
    t.ev(8, 100, Some(key(10)), cleanup(4, 0xA, 0x50));
    t.ev(8, 100, Some(key(10)), outcome(4, crate::cleanup::FILE_REMAINS));
    t.at(2_000);
    assert!(files(&t.out).is_empty(), "not deleted yet");
    // 200's Cleanup is the last: the name goes then.
    t.ev(3_000, 200, Some(key(20)), cleanup(5, 0xB, 0x50));
    t.ev(3_000, 200, Some(key(20)), outcome(5, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    assert_eq!(files(&out), [("delete", r"C:\shared.txt".into(), 100)]);
    assert!(
        t.requests().iter().any(|r| matches!(r, Request::InvalidateHash { nt_path } if nt_path == f)),
        "the hash cache forgets the file"
    );
    // A delete nobody was seen asking for (a handle from before the agent):
    // the process whose Cleanup removed the name.
    t.ev(4_000, 200, Some(key(20)), create(6, 0xC, r"\Device\HarddiskVolume3\other.txt", 0));
    t.ev(4_001, 200, Some(key(20)), cleanup(7, 0xC, 0x70));
    t.ev(4_001, 200, Some(key(20)), outcome(7, crate::cleanup::FILE_DELETED | crate::cleanup::POSIX_STYLE_DELETE));
    assert_eq!(files(&t.settle()), [("delete", r"C:\other.txt".into(), 200)]);
    valid(&out);
}

#[test]
fn a_posix_delete_reported_twice_is_one_delete() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let d = r"\Device\HarddiskVolume3\dir";
    let posix = crate::cleanup::FILE_DELETED | crate::cleanup::POSIX_STYLE_DELETE;
    let deleted = crate::cleanup::FILE_DELETED;
    // remove_dir_all: an enumeration handle stays open while another deletes.
    t.ev(5, 100, Some(key(10)), create(1, 0xA, d, 0));
    t.ev(6, 100, Some(key(10)), create(2, 0xB, d, 0));
    t.ev(7, 100, Some(key(10)), delete_path(3, 0xB, 0x50, d));
    t.ev(8, 100, Some(key(10)), cleanup(4, 0xB, 0x50));
    t.ev(8, 100, Some(key(10)), outcome(4, posix));
    t.ev(9, 100, Some(key(10)), cleanup(5, 0xA, 0x50));
    t.ev(9, 100, Some(key(10)), outcome(5, deleted));
    // The FileKey reused by another file, deleted the classic way: its own Delete.
    t.ev(10, 100, Some(key(10)), create(6, 0xC, r"\Device\HarddiskVolume3\new.txt", 0));
    t.ev(11, 100, Some(key(10)), cleanup(7, 0xC, 0x50));
    t.ev(11, 100, Some(key(10)), outcome(7, deleted));
    // A POSIX delete with no second report (a mapped file: no other handle),
    // then its FileKey reused by another file: that file's delete stands.
    t.ev(12, 100, Some(key(10)), create(8, 0xE, r"\Device\HarddiskVolume3\mapped.txt", 0));
    t.ev(13, 100, Some(key(10)), cleanup(9, 0xE, 0x60));
    t.ev(13, 100, Some(key(10)), outcome(9, posix));
    t.ev(14, 100, Some(key(10)), create(10, 0xF, r"\Device\HarddiskVolume3\later.txt", 0));
    t.ev(15, 100, Some(key(10)), cleanup(11, 0xF, 0x60));
    t.ev(15, 100, Some(key(10)), outcome(11, deleted));
    let out = t.settle();
    let got: Vec<_> = files(&out).into_iter().map(|(a, p, _)| (a, p)).collect();
    assert_eq!(
        got,
        [
            ("delete", r"C:\dir".into()),
            ("delete", r"C:\new.txt".into()),
            ("delete", r"C:\mapped.txt".into()),
            ("delete", r"C:\later.txt".into())
        ]
    );
}

#[test]
fn links_and_streams_are_deletes_of_their_own_name() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let link = r"\Device\HarddiskVolume3\link.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, link, 0));
    t.ev(6, 100, Some(key(10)), delete_path(2, 0xA, 0x50, link));
    t.ev(7, 100, Some(key(10)), cleanup(3, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), outcome(3, crate::cleanup::LINK_DELETED));
    let stream = r"\Device\HarddiskVolume3\s.txt:x";
    t.ev(8, 100, Some(key(10)), create(4, 0xB, stream, 0));
    t.ev(9, 100, Some(key(10)), delete_path(5, 0xB, 0x60, stream));
    t.ev(10, 100, Some(key(10)), cleanup(6, 0xB, 0x60));
    t.ev(10, 100, Some(key(10)), outcome(6, crate::cleanup::STREAM_DELETED));
    let out = t.settle();
    let got: Vec<_> = files(&out).into_iter().map(|(a, p, _)| (a, p)).collect();
    assert_eq!(got, [("delete", r"C:\link.txt".into()), ("delete", r"C:\s.txt:x".into())]);
}

#[test]
fn an_unknown_outcome_reports_a_requested_delete_and_counts_it() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\Mup\srv\share\x.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), delete_path(2, 0xA, 0x50, f));
    t.ev(7, 100, Some(key(10)), cleanup(3, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), outcome(3, crate::cleanup::UNKNOWN));
    // Nothing asked for on this one.
    t.ev(8, 100, Some(key(10)), create(4, 0xB, r"\Device\Mup\srv\share\y.txt", 0));
    t.ev(9, 100, Some(key(10)), cleanup(5, 0xB, 0x60));
    t.ev(9, 100, Some(key(10)), outcome(5, crate::cleanup::UNKNOWN));
    let out = t.settle();
    assert_eq!(files(&out).len(), 1);
    assert_eq!(files(&out)[0].0, "delete");
    assert_eq!(t.p.counters().file_delete_outcome_unknown, 1);
}

#[test]
fn failed_operations_are_dropped_by_irp_within_the_window() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    running(&mut t, 200, 20, CMD);
    let p = |irp, path: &str| RawEvent::FileRenamePath(path_event(irp, 0xF, path));
    // A failed rename, a rename that stands.
    t.ev(7, 100, Some(key(10)), p(2, r"\Device\HarddiskVolume3\new.txt"));
    t.ev(8, 100, Some(key(10)), op_end(2, 0xC000_0035));
    t.ev(9, 100, Some(key(10)), p(3, r"\Device\HarddiskVolume3\ok.txt"));
    t.ev(10, 100, Some(key(10)), op_end(3, 0x104)); // informational, not a failure
    // A failure long after the window: the rename stands, counted as late.
    t.ev(30, 100, Some(key(10)), p(5, r"\Device\HarddiskVolume3\slow.txt"));
    t.ev(900, 100, Some(key(10)), op_end(5, 0xC000_0001));
    // The failure is processed first when its operation arrives late (after
    // the ordering stage released newer events): the ring of failures catches it.
    t.ev(1_000, 100, Some(key(10)), op_end(4, 0xC000_0043));
    t.at(2_000);
    t.ev(999, 100, Some(key(10)), p(4, r"\Device\HarddiskVolume3\late.txt"));
    // A failed delete: no Cleanup ever reports it removed, and the request is
    // taken back: the FileKey, reused by another file that 200 deletes through
    // a handle we never saw opened, does not make 100 its actor.
    t.ev(2_100, 100, Some(key(10)), delete_path(6, 0xE, 0x50, r"\Device\HarddiskVolume3\ro.txt"));
    t.ev(2_101, 100, Some(key(10)), op_end(6, 0xC000_0121));
    t.ev(2_200, 200, Some(key(20)), create(7, 0xD, r"\Device\HarddiskVolume3\other.txt", 0));
    t.ev(2_201, 200, Some(key(20)), cleanup(8, 0xD, 0x50));
    t.ev(2_201, 200, Some(key(20)), outcome(8, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    assert_eq!(rename_results(&out), [r"C:\ok.txt", r"C:\slow.txt"]);
    assert_eq!(files(&out).len(), 3);
    assert_eq!(files(&out)[2], ("delete", r"C:\other.txt".into(), 200));
    let c = t.p.counters();
    assert_eq!((c.file_op_failed, c.file_op_late_failure, c.late_arrivals), (2, 1, 1));
}

#[test]
fn a_failed_create_takes_its_map_entry_and_open_with_it() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let sam = r"\Device\HarddiskVolume3\Windows\System32\config\SAM";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, sam, 0));
    t.ev(6, 100, Some(key(10)), op_end(1, 0xC000_0022));
    t.ev(7, 100, Some(key(10)), write(0xA)); // unknown now: provisional
    assert!(files(&t.settle()).is_empty());
}

#[test]
fn a_confirmed_rename_renames_the_handle() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), write(0xA));
    t.ev(7, 100, Some(key(10)), RawEvent::FileRenamePath(path_event(2, 0xA, r"\Device\HarddiskVolume3\b.txt")));
    t.ev(900, 100, Some(key(10)), RawEvent::FileCleanup(handle(0xA)));
    let out = t.settle();
    let EventKind::File(r) = &out[0].kind else { panic!() };
    match &r.action {
        FileAction::Rename { file_result } => {
            assert_eq!((r.file.path.as_str(), file_result.path.as_str()), (r"C:\a.txt", r"C:\b.txt"))
        }
        a => panic!("{a:?}"),
    }
    assert_eq!(files(&out)[1], ("update", r"C:\b.txt".into(), 100));
}

#[test]
fn watchlist_opens_wait_for_confirmation_and_coalesce() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let sam = r"\Device\HarddiskVolumeShadowCopy2\Windows\System32\config\SAM";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, sam, 0));
    t.ev(6, 100, Some(key(10)), create(2, 0xB, sam, 0)); // same process, same path: coalesced
    t.ev(7, 100, Some(key(10)), create(3, 0xC, r"\Device\HarddiskVolume3\Windows\notes.txt", 0));
    t.at(900);
    let out = t.settle();
    assert_eq!(files(&out), [("open", sam.into(), 100)]); // shadow copies keep their NT path
}

#[test]
fn short_names_are_matched_after_expansion() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let short = r"\Device\HarddiskVolume3\Users\jake\.ssh\ID_ED2~1";
    let plain = r"\Device\HarddiskVolume3\Users\jake\DOCUME~1\x.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, short, 0));
    t.ev(6, 100, Some(key(10)), create(2, 0xB, plain, 0));
    t.at(1_000);
    let ids: Vec<_> = t
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Expand { id, slot, nt_path } => Some((id, slot, nt_path)),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);
    let long = |s: &str| Some(format!(r"\Device\HarddiskVolume3\Users\jake\{s}"));
    t.reply(Reply::Expanded { id: ids[0].0, slot: ids[0].1, long_path: long(r".ssh\id_ed25519") });
    t.reply(Reply::Expanded { id: ids[1].0, slot: ids[1].1, long_path: long(r"Documents\x.txt") });
    let out = t.settle();
    // The first matches as logged (.ssh\*) and is emitted with its long name;
    // the second matches neither form and is dropped.
    assert_eq!(files(&out), [("open", r"C:\Users\jake\.ssh\id_ed25519".into(), 100)]);
}

#[test]
fn short_names_in_emitted_paths_are_expanded() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let short = r"\Device\HarddiskVolume3\Users\JOHN~1.SMI\AppData\Local\Temp\INVOIC~1.EXE";
    let long = r"\Device\HarddiskVolume3\Users\john.smith\AppData\Local\Temp\invoice-2026.exe";
    t.ev(
        5,
        100,
        Some(key(10)),
        RawEvent::FileCreateNew(FileCreate {
            irp: 1,
            file_object: 0xA,
            issuing_tid: 1,
            create_options: 0,
            create_attributes: 0,
            share_access: 0,
            file_name: wstr(short),
        }),
    );
    t.ev(6, 100, Some(key(10)), write(0xA));
    t.ev(7, 100, Some(key(10)), RawEvent::FileCleanup(handle(0xA)));
    t.ev(
        8,
        100,
        Some(key(10)),
        RawEvent::FileRenamePath(path_event(2, 0xA, r"\Device\HarddiskVolume3\Users\JOHN~1.SMI\x.exe")),
    );
    t.at(1_000);
    let asks: Vec<_> = t
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Expand { id, slot, nt_path } => Some((id, slot, nt_path)),
            _ => None,
        })
        .collect();
    // The Create; the Rename's result and source (the Update reuses nothing yet:
    // its expansion was asked before the Create's answer came back).
    assert_eq!(asks.len(), 4, "{asks:?}");
    for (id, slot, nt) in asks {
        let l = if nt == short { long.to_string() } else { nt.replace("JOHN~1.SMI", "john.smith") };
        t.reply(Reply::Expanded { id, slot, long_path: Some(l) });
    }
    let out = t.settle();
    let paths: Vec<_> = files(&out).into_iter().map(|(a, p, _)| (a, p)).collect();
    let l = r"C:\Users\john.smith\AppData\Local\Temp\invoice-2026.exe".to_string();
    assert_eq!(paths, [("create", l.clone()), ("update", l.clone()), ("rename", l)]);
    let EventKind::File(r) = &out[2].kind else { panic!() };
    let FileAction::Rename { file_result } = &r.action else { panic!() };
    assert_eq!(file_result.path, r"C:\Users\john.smith\x.exe");
    // A failed expansion leaves the path as logged.
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xB, short, 0));
    t.ev(6, 100, Some(key(10)), cleanup(2, 0xB, 0x50));
    t.ev(6, 100, Some(key(10)), outcome(2, crate::cleanup::FILE_DELETED));
    t.at(1_000);
    for r in t.requests() {
        if let Request::Expand { id, slot, .. } = r {
            t.reply(Reply::Expanded { id, slot, long_path: None });
        }
    }
    assert_eq!(files(&t.settle())[0].1, r"C:\Users\JOHN~1.SMI\AppData\Local\Temp\INVOIC~1.EXE");
}

#[test]
fn an_unknown_handle_is_named_by_the_seeder_or_dropped() {
    let mut t = T::seeding_on_miss();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), write(0xA)); // opened before we watched
    t.ev(6, 4, None, RawEvent::FileCleanup(handle(0xA)));
    t.ev(7, 100, Some(key(10)), write(0xB));
    t.ev(8, 4, None, RawEvent::FileCleanup(handle(0xB)));
    t.at(1_000);
    let asked: Vec<_> = t
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Seed { kind: HandleKind::File, addresses, .. } if !addresses.is_empty() => Some(addresses),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [vec![0xA, 0xB]]);
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::File,
        taken: ms(1_000),
        asked: vec![0xA, 0xB],
        pass: 0,
        named: vec![Named { address: 0xA, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }],
        unnamable: vec![],
    }));
    let out = t.settle();
    assert_eq!(files(&out), [("update", r"C:\held.txt".into(), 100)]);
    assert_eq!(t.p.counters().unknown_file_object, 1); // 0xB was never named
}

// ---- registry ----

fn values(events: &[Event]) -> Vec<(String, String, bool, Vec<u8>, bool)> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::RegistryValue(v) => match &v.action {
                RegistryValueAction::Set { data, data_unavailable, .. } => {
                    Some((v.key_path.clone(), v.name.clone(), v.path_unresolved, data.clone(), *data_unavailable))
                }
                RegistryValueAction::Delete => {
                    Some((v.key_path.clone(), v.name.clone(), v.path_unresolved, vec![], false))
                }
            },
            _ => None,
        })
        .collect()
}

const RUN: &str = r"\REGISTRY\MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Run";

#[test]
fn keys_and_values_with_reads_after_the_event() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(1, 0, r"\REGISTRY\MACHINE\SOFTWARE", 0)));
    t.ev(6, 100, Some(key(10)), RawEvent::RegCreateKey(reg_open(2, 1, r"Microsoft\Windows\CurrentVersion\Run", 2)));
    t.ev(7, 100, Some(key(10)), RawEvent::RegCreateKey(reg_open(3, 2, "Atlas", 1)));
    t.ev(8, 100, Some(key(10)), reg_set(2, "evil", 1, 6));
    t.ev(9, 100, Some(key(10)), reg_set(2, "wrong", 4, 4));
    t.at(1_000);
    let reads: Vec<_> = t
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::ReadValue { id, read } => Some((id, read)),
            _ => None,
        })
        .collect();
    assert_eq!(reads.len(), 2);
    assert_eq!(reads[0].1.key_path, RUN); // the raw NT name, not the normalized one
    t.reply(Reply::ValueRead {
        id: reads[0].0,
        result: Some(ValueData { value_type: 1, size: 6, data: b"x\0y\0\0\0".to_vec() }),
    });
    // The value changed before the read: its length no longer matches.
    t.reply(Reply::ValueRead { id: reads[1].0, result: Some(ValueData { value_type: 4, size: 8, data: vec![0; 8] }) });
    let out = t.settle();
    let created: Vec<_> = out
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::RegistryKey(k) if k.action == RegistryKeyAction::Create => Some(k.path.clone()),
            _ => None,
        })
        .collect();
    // Only a new key is a Create (disposition 1).
    assert_eq!(created, [r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run\Atlas"]);
    let hklm_run = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run".to_string();
    assert_eq!(
        values(&out),
        [
            (hklm_run.clone(), "evil".into(), false, b"x\0y\0\0\0".to_vec(), false),
            (hklm_run, "wrong".into(), false, vec![], true)
        ]
    );
    assert_eq!(t.p.counters().value_read_failed, 1);
    valid(&out);
}

#[test]
fn a_fast_path_read_is_used_when_it_names_the_same_key() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(1, 0, RUN, 0)));
    t.ev(6, 100, Some(key(10)), reg_set(1, "v", 4, 4));
    t.ev(7, 100, Some(key(10)), reg_set(1, "w", 4, 4));
    let read = |name: &str, path: &str| ValueRead { key_path: path.into(), value_name: name.encode_utf16().collect() };
    let data = Some(ValueData { value_type: 4, size: 4, data: vec![1, 0, 0, 0] });
    t.reply(Reply::EarlyRead {
        event: EarlyKey { ts: ms(6), tid: 1, key_object: 1 },
        read: read("v", RUN),
        result: data.clone(),
    });
    // The early map named the key differently: redone on the ordered path.
    t.reply(Reply::EarlyRead {
        event: EarlyKey { ts: ms(7), tid: 1, key_object: 1 },
        read: read("w", r"\REGISTRY\MACHINE\Other"),
        result: data,
    });
    t.at(1_000);
    let ordered = t.requests().into_iter().filter(|r| matches!(r, Request::ReadValue { .. })).count();
    assert_eq!(ordered, 1);
    assert_eq!(t.p.counters().early_read_redone, 1);
    let out = t.settle();
    assert_eq!(values(&out)[0].3, vec![1, 0, 0, 0]);
}

#[test]
fn unusual_value_types_are_kept_without_data() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(1, 0, RUN, 0)));
    t.ev(6, 100, Some(key(10)), reg_set(1, "odd", 0x2000_0000, 4));
    let out = t.settle();
    let EventKind::RegistryValue(v) = &out[0].kind else { panic!() };
    let RegistryValueAction::Set { value_type, data_unavailable, data_read_after, .. } = &v.action else { panic!() };
    assert_eq!((*value_type, *data_unavailable, *data_read_after), (RegType::Raw(0x2000_0000), true, false));
    assert_eq!(t.p.counters().reg_type_unusual, 1);
    valid(&out);
}

#[test]
fn an_unknown_base_is_named_by_the_seeder_unless_it_was_reused() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    // HKCU\Software was opened before we watched (address 0x50).
    t.ev(5, 100, Some(key(10)), RawEvent::RegCreateKey(reg_open(1, 0x50, "Atlas", 1)));
    t.ev(6, 100, Some(key(10)), RawEvent::RegCreateKey(reg_open(2, 0x60, "Reused", 1)));
    // 0x60 is reused (opened again) before the snapshot is taken.
    t.ev(7, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(0x60, 0, r"\REGISTRY\MACHINE\Elsewhere", 0)));
    t.ev(8, 100, Some(key(10)), RawEvent::RegCreateKey(reg_open(3, 0x70, "Hidden", 1)));
    t.at(1_000);
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::Key,
        taken: ms(900),
        asked: vec![0x50, 0x60, 0x70],
        pass: 0,
        named: vec![
            Named { address: 0x50, owner_pid: 100, name: format!(r"\REGISTRY\USER\{SID}\Software") },
            Named { address: 0x60, owner_pid: 100, name: r"\REGISTRY\MACHINE\Elsewhere".into() },
        ],
        unnamable: vec![(0x70, 4)], // a protected process's handle
    }));
    let out = t.settle();
    let keys: Vec<_> = out
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::RegistryKey(k) => Some((k.path.clone(), k.path_unresolved)),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [(format!(r"HKU\{SID}\Software\Atlas"), false), ("Reused".into(), true), ("Hidden".into(), true)]);
    assert_eq!(t.p.counters().registry_unresolved, 2);
    valid(&out);
}

#[test]
fn the_agents_own_closes_do_not_forget_keys() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(1, 0, RUN, 0)));
    let close = RawEvent::RegCloseKey(RegKey { key_object: 1, status: 0, key_name: WStr::default() });
    t.ev(6, 9, Some(AGENT), close);
    t.ev(
        7,
        100,
        Some(key(10)),
        RawEvent::RegDeleteValue(RegDeleteValue {
            key_object: 1,
            status: 0,
            key_name: WStr::default(),
            value_name: wstr("a\0b"),
        }),
    );
    let out = t.settle();
    let v = values(&out);
    assert_eq!(
        (v[0].0.as_str(), v[0].1.as_str(), v[0].2),
        (r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run", "a\0b", false)
    );
}

// ---- network, DNS, self-filter ----

#[test]
fn tcp_and_udp_ends_and_flows() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 4, None, RawEvent::TcpConnect(net(100, "10.0.0.5", 50000, "93.184.216.34", 443)));
    t.ev(6, 4, None, RawEvent::TcpAccept(net(100, "10.0.0.5", 8080, "10.0.0.9", 60000)));
    t.ev(7, 4, None, RawEvent::TcpDisconnect(net(100, "10.0.0.5", 8080, "10.0.0.9", 60000)));
    // UDP: a send and its reply, then nothing for 60 s.
    t.ev(10, 4, None, RawEvent::UdpSend(net(100, "10.0.0.5", 5353, "8.8.8.8", 53)));
    t.ev(11, 4, None, RawEvent::UdpRecv(net(100, "8.8.8.8", 53, "10.0.0.5", 5353))); // saddr is the sender (F5)
    t.ev(12, 4, None, RawEvent::UdpRecv(net(100, "1.1.1.1", 53, "10.0.0.5", 5354)));
    let out = t.settle();
    let nets: Vec<_> = out
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Network(n) => Some((
                n.protocol,
                n.direction,
                matches!(n.action, NetworkAction::Open),
                (n.src_endpoint.ip, n.src_endpoint.port),
                (n.dst_endpoint.ip, n.dst_endpoint.port),
                e.meta.time,
            )),
            _ => None,
        })
        .collect();
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    use {NetworkDirection::*, NetworkProtocol::*};
    assert_eq!(
        (nets[0].0, nets[0].1, nets[0].2, nets[0].3, nets[0].4),
        (Tcp, Outbound, true, (ip("10.0.0.5"), 50000), (ip("93.184.216.34"), 443))
    );
    assert_eq!((nets[1].1, nets[1].3, nets[1].4), (Inbound, (ip("10.0.0.9"), 60000), (ip("10.0.0.5"), 8080)));
    assert_eq!((nets[2].1, nets[2].2), (Inbound, false)); // the Close keeps the accept's direction
    let udp: Vec<_> = nets.iter().filter(|n| n.0 == Udp).collect();
    assert_eq!(udp.len(), 4); // two flows, each one Open and one Close
    assert_eq!((udp[0].1, udp[0].2, udp[0].4), (Outbound, true, (ip("8.8.8.8"), 53)));
    assert_eq!((udp[1].1, udp[1].2, udp[1].3), (Inbound, true, (ip("1.1.1.1"), 53)));
    // The first flow's Close is timestamped at its last datagram (the reply at 11 ms).
    let close = udp.iter().find(|n| !n.2 && n.4 == (ip("8.8.8.8"), 53)).unwrap();
    assert_eq!(close.5, 1_790_000_000_000_000_000 + 11_000_000);
    valid(&out);
}

#[test]
fn dns_responses_map_status_and_answers() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let q = |name: &str, status, results: &str| {
        RawEvent::DnsQuery(DnsQuery {
            query_name: wstr(name),
            query_type: 1,
            query_options: 0,
            query_status: status,
            query_results: wstr(results),
        })
    };
    t.ev(5, 100, Some(key(10)), q("example.com", 0, "type: 5 edge.example.net;93.184.216.34;2606:2800::1;odd;"));
    t.ev(6, 100, Some(key(10)), q("nx.invalid", 9003, ""));
    let out = t.settle();
    let got: Vec<_> = out
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Dns(d) => {
                let DnsAction::Response { rcode, answers, .. } = &d.action;
                Some((
                    d.hostname.clone(),
                    *rcode,
                    answers.iter().map(|a| (a.rr_type, a.data.clone())).collect::<Vec<_>>(),
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(got[0].1, Some(0));
    assert_eq!(
        got[0].2,
        [(5, "edge.example.net".into()), (1, "93.184.216.34".into()), (28, "2606:2800::1".into()), (0, "odd".into())]
    );
    assert_eq!((got[1].0.as_str(), got[1].1, got[1].2.len()), ("nx.invalid", Some(3), 0));
    valid(&out);
}

#[test]
fn the_agents_own_activity_is_not_emitted() {
    let mut t = T::new();
    t.p.lookups.live.insert(
        9,
        LiveProcess {
            start_key: AGENT,
            image_path: r"\Device\HarddiskVolume3\Program Files\Atlas\atlas-agent.exe".into(),
            command_line: None,
        },
    );
    t.ev(
        5,
        9,
        Some(AGENT),
        RawEvent::FileCreateNew(FileCreate {
            irp: 1,
            file_object: 1,
            issuing_tid: 1,
            create_options: 0,
            create_attributes: 0,
            share_access: 0,
            file_name: wstr(r"\Device\HarddiskVolume3\ProgramData\Atlas\buffer\1.seg"),
        }),
    );
    t.ev(6, 9, Some(AGENT), RawEvent::RegOpenKey(reg_open(1, 0, RUN, 0)));
    t.ev(7, 9, Some(AGENT), reg_set(1, "canary", 4, 4));
    assert!(t.settle().is_empty());
    assert_eq!(t.p.counters().self_filtered, 2);
}

#[test]
fn a_clean_stop_emits_everything_pending() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::FileRenamePath(path_event(1, 0xA, r"\Device\HarddiskVolume3\x")));
    t.ev(6, 4, None, RawEvent::UdpSend(net(100, "10.0.0.5", 5353, "8.8.8.8", 53)));
    let out = t.p.stop();
    // The rename (its window not yet passed) and the flow's Open and Close.
    assert_eq!(out.len(), 3);
    valid(&out);
}

#[test]
fn without_op_end_operations_are_not_held() {
    let cfg = Config { file_op_end: false, ..Config::default() };
    let mut t = T::with(cfg, FakeLookups::default());
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::FileDeletePath(path_event(1, 0xA, r"\Device\HarddiskVolume3\x")));
    t.at(800); // released; nothing to wait for
    assert_eq!(files(&t.out), [("delete", r"C:\x".into(), 100)]);
}

#[test]
fn pathological_lengths_still_make_valid_events() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    // 40,000 two-byte characters: 80 KB of UTF-8, over the schema's 32 KiB path limit.
    let long = format!(r"\Device\HarddiskVolume3\{}", "é".repeat(40_000));
    t.ev(
        5,
        100,
        Some(key(10)),
        RawEvent::FileCreateNew(FileCreate {
            irp: 1,
            file_object: 1,
            issuing_tid: 1,
            create_options: 0,
            create_attributes: 0,
            share_access: 0,
            file_name: wstr(&long),
        }),
    );
    t.ev(
        6,
        100,
        Some(key(10)),
        RawEvent::RegOpenKey(reg_open(9, 0, &format!(r"\REGISTRY\MACHINE\{}", "é".repeat(40_000)), 0)),
    );
    t.ev(7, 100, Some(key(10)), reg_set(9, &"é".repeat(40_000), 4, 4));
    let out = t.settle();
    assert_eq!(out.len(), 2);
    valid(&out);
}

// ---- plan 1b-3a review: leaks, reuse, waiting ----

fn no_bookkeeping_left(t: &T) {
    for (what, n) in t.p.bookkeeping() {
        assert_eq!(n, 0, "{what}");
    }
}

fn stop_ev(pid: u32, seq: u64) -> RawEvent {
    RawEvent::ProcessStop(ProcessStop {
        pid,
        sequence_number: seq,
        create_time: 0,
        exit_time: 0,
        exit_code: 0,
        image_name: Box::from(&b"x.exe"[..]),
    })
}

fn key_close(key: u64) -> RawEvent {
    RawEvent::RegCloseKey(RegKey { key_object: key, status: 0, key_name: WStr::default() })
}

fn seed_asks(t: &mut T, kind: HandleKind) -> Vec<Vec<u64>> {
    t.requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Seed { kind: k, addresses, .. } if k == kind && !addresses.is_empty() => Some(addresses),
            _ => None,
        })
        .collect()
}

#[test]
fn bookkeeping_is_freed_when_no_reply_comes() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    for i in 0..50u64 {
        // An 8.3 expansion, an enrichment and join, a value read and two seeder
        // questions: none is ever answered.
        t.ev(5, 100, Some(key(10)), create(i, 0x1000 + i, &format!(r"\Device\HarddiskVolume3\PROGRA~{i}\x"), 0));
        t.ev(6, 100, Some(key(10)), kp_start(1000 + i as u32, 500 + i, 100, 10, CMD));
        t.ev(7, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(0x2000 + i, 0, RUN, 0)));
        t.ev(8, 100, Some(key(10)), reg_set(0x2000 + i, "v", 4, 4));
        t.ev(9, 100, Some(key(10)), reg_set(0x3000 + i, "w", 4, 4));
        t.ev(10, 100, Some(key(10)), write(0x4000 + i));
        t.ev(11, 4, None, RawEvent::FileCleanup(handle(0x4000 + i)));
        t.ev(12, 100, Some(key(10)), op_end(9000 + i, 0xC000_0034)); // failures with no operation
    }
    let out = t.settle();
    assert!(!out.is_empty());
    // An entry past its Cleanup leaves at the first pass after the events
    // waiting on it for the seeder, a window later (plan 1b-4a-p3, H1).
    let later = t.now / (FREQ / 1000) + 2_000;
    t.at(later);
    no_bookkeeping_left(&t);
}

#[test]
fn a_reused_base_never_names_old_children() {
    // 0x50 was opened before we watched, and Run is opened below it. Then 0x50
    // closes: Run can only be named by asking about Run itself.
    let mut t = T::seeding_on_miss();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(0x60, 0x50, "Run", 0)));
    t.ev(6, 100, Some(key(10)), key_close(0x50));
    t.ev(8, 100, Some(key(10)), reg_set(0x60, "evil", 1, 6));
    t.at(1_000);
    assert_eq!(seed_asks(&mut t, HandleKind::Key), [vec![0x60]]);
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::Key,
        taken: ms(1_000),
        asked: vec![0x60],
        pass: 0,
        named: vec![Named { address: 0x60, owner_pid: 100, name: RUN.into() }],
        unnamable: vec![],
    }));
    let v = values(&t.settle());
    assert_eq!((v[0].0.as_str(), v[0].2), (r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run", false));

    // 0x50 is opened again with no close seen (an agent close is ignored, §7.4):
    // a new object at that address, so Run is not "Benign\Run". Unanswered, the
    // floor is what ETW logged.
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(0x60, 0x50, "Run", 0)));
    t.ev(7, 100, Some(key(10)), RawEvent::RegOpenKey(reg_open(0x50, 0, r"\REGISTRY\MACHINE\SOFTWARE\Benign", 0)));
    t.ev(8, 100, Some(key(10)), reg_set(0x60, "evil", 1, 6));
    let v = values(&t.settle());
    assert_eq!((v[0].0.as_str(), v[0].2), ("Run", true));
}

#[test]
fn an_address_absent_from_the_table_is_answered_at_once() {
    let mut t = T::seeding_on_miss();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), reg_set(0x70, "v", 4, 4)); // its key closed before the read
    t.ev(6, 100, Some(key(10)), write(0x80));
    t.ev(7, 4, None, RawEvent::FileCleanup(handle(0x80)));
    t.at(1_000);
    assert_eq!(seed_asks(&mut t, HandleKind::Key), [vec![0x70]]);
    for (kind, asked) in [(HandleKind::Key, 0x70), (HandleKind::File, 0x80)] {
        let s = Snapshot { kind, taken: ms(1_000), asked: vec![asked], pass: 0, named: vec![], unnamable: vec![] };
        t.reply(Reply::Snapshot(s));
    }
    t.at(1_800); // stream passes 1 000 ms: answered, not held to the 5 s deadline
    assert_eq!(values(&t.out), [(String::new(), "v".into(), true, vec![], true)]);
    let EventKind::RegistryValue(v) = &t.out[0].kind else { panic!() };
    let RegistryValueAction::Set { data_read_after, .. } = &v.action else { panic!() };
    assert!(!data_read_after); // no read was attempted (§7.5)
    let c = t.p.counters();
    assert_eq!((c.registry_unresolved, c.value_read_failed, c.unknown_file_object), (1, 1, 1));
    // Later events on either address do not wait either.
    t.ev(1_900, 100, Some(key(10)), reg_set(0x70, "w", 4, 4));
    t.ev(1_901, 100, Some(key(10)), set_info(0x80, 4));
    t.at(2_700);
    assert_eq!(values(&t.out).len(), 2);
    assert_eq!(t.p.counters().unknown_file_object, 2);
    t.settle();
    no_bookkeeping_left(&t);
}

#[test]
fn a_rename_of_an_unknown_handle_does_not_wait_for_the_seeder() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), RawEvent::FileRenamePath(path_event(1, 0xA, r"\Device\HarddiskVolume3\new.txt")));
    t.ev(300, 100, Some(key(10)), set_info(0xA, 4));
    t.at(1_100); // past the hold and the confirm window; a seeder deadline is 5 s away
    let EventKind::File(r) = &t.out[0].kind else { panic!() };
    let FileAction::Rename { file_result } = &r.action else { panic!() };
    assert_eq!((r.file.path.as_str(), file_result.path.as_str()), ("", r"C:\new.txt"));
    // The handle took the new name.
    assert_eq!(files(&t.out)[1], ("setattr", r"C:\new.txt".into(), 100));
    valid(&t.out);
}

#[test]
fn a_failed_watchlist_open_does_not_suppress_the_retry() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let sam = r"\Device\HarddiskVolume3\Windows\System32\config\SAM";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, sam, 0));
    t.ev(6, 100, Some(key(10)), op_end(1, 0xC000_0043)); // sharing violation
    t.ev(2_000, 100, Some(key(10)), create(2, 0xB, sam, 0)); // the retry succeeds
    let out = t.settle();
    assert_eq!(files(&out), [("open", r"C:\Windows\System32\config\SAM".into(), 100)]);
}

#[test]
fn a_process_found_live_answers_for_its_pid_from_then_on() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    // A (PID 500) runs and exits; B reuses PID 500, and its Launch is lost.
    t.ev(5, 100, Some(key(10)), kp_start(500, 50, 100, 10, CMD));
    t.ev(5, 100, None, classic(ClassicKind::Start, 500, 100, "a"));
    t.ev(10, 500, Some(key(50)), stop_ev(500, 50));
    let notepad = r"\Device\HarddiskVolume3\Windows\notepad.exe";
    t.p.lookups.live.insert(500, LiveProcess { start_key: key(51), image_path: notepad.into(), command_line: None });
    t.ev(20, 500, Some(key(51)), create(1, 0xA, r"\Device\HarddiskVolume3\x.txt", 0)); // found live
    t.ev(25, 4, None, RawEvent::TcpConnect(net(500, "10.0.0.5", 50_000, "1.1.1.1", 443)));
    let out = t.settle();
    let actor = out.iter().find_map(|e| match &e.kind {
        EventKind::Network(n) => Some(n.actor.clone()),
        _ => None,
    });
    let actor = actor.expect("the connect");
    assert_eq!((actor.uid, actor.file.name.as_str()), (identity().uid(key(51)), "notepad.exe"));
}

#[test]
fn without_on_miss_seeding_only_the_start_up_pass_is_waited_for() {
    let cfg = Config { seed_on_miss: false, ..Config::default() };
    let mut t = T::with(cfg, FakeLookups::default());
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), write(0xA)); // waits for the start-up pass
    t.ev(6, 4, None, RawEvent::FileCleanup(handle(0xA)));
    t.at(1_000);
    assert!(seed_asks(&mut t, HandleKind::File).is_empty()); // no question on a miss
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::File,
        taken: ms(1_000),
        asked: vec![],
        pass: 1,
        named: vec![Named { address: 0xA, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }],
        unnamable: vec![],
    }));
    t.at(1_800);
    assert_eq!(files(&t.out), [("update", r"C:\held.txt".into(), 100)]);
    // After the pass nothing can name an unknown handle: its write makes no
    // entry, so its Cleanup has nothing to report (plan 1b-4a-p3, H2).
    t.ev(1_900, 100, Some(key(10)), write(0xB));
    t.at(2_000);
    assert!(!t.p.files.map.contains_key(&0xB), "no provisional entry");
    t.ev(1_901, 4, None, RawEvent::FileCleanup(handle(0xB)));
    t.at(2_700);
    assert_eq!((t.p.counters().unknown_file_object, t.p.completion.pending_len()), (0, 0));
}

#[test]
fn without_on_miss_seeding_the_address_history_ends_with_the_start_up_passes() {
    // Plan 1b-4a-p2, R3: with on-miss seeding off no snapshot comes after the
    // start-up passes, so the reuse rule's address history goes with them.
    let history = |t: &T| t.p.bookkeeping().into_iter().find(|(n, _)| *n == "address history").unwrap().1;
    for on_miss in [false, true] {
        let mut t = T::with(Config { seed_on_miss: on_miss, ..Config::default() }, FakeLookups::default());
        running(&mut t, 100, 10, EXPLORER);
        t.ev(5, 100, Some(key(10)), create(0x1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
        t.at(1_000);
        assert_eq!(history(&t), 1, "kept while a start-up pass is to come (on_miss {on_miss})");
        for kind in [HandleKind::Key, HandleKind::File] {
            t.reply(Reply::Snapshot(Snapshot {
                kind,
                taken: ms(1_000),
                asked: vec![],
                pass: 1,
                named: vec![],
                unnamable: vec![],
            }));
        }
        t.ev(1_100, 100, Some(key(10)), create(0x2, 0xB, r"\Device\HarddiskVolume3\b.txt", 0));
        t.at(2_000);
        assert_eq!(history(&t), if on_miss { 2 } else { 0 }, "on_miss {on_miss}");
    }
}

#[test]
fn a_clean_stop_drops_what_a_deadline_would() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), write(0xA)); // a handle nobody named
    t.ev(6, 4, None, RawEvent::FileCleanup(handle(0xA)));
    let out = t.p.stop();
    assert!(files(&out).is_empty()); // no placeholder Update with a made-up actor
    assert_eq!(t.p.counters().unknown_file_object, 1);
}

#[test]
fn a_classic_half_past_the_window_does_not_make_a_second_launch() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.p.lookups.live.insert(
        600,
        LiveProcess { start_key: key(60), image_path: CMD.into(), command_line: Some("cmd /live".into()) },
    );
    t.ev(5, 100, Some(key(10)), kp_start(600, 60, 100, 10, CMD));
    t.ev(500, 100, None, classic(ClassicKind::Start, 600, 100, "cmd /late"));
    let out = t.settle();
    assert_eq!(launches(&out).len(), 1);
    assert_eq!(t.p.counters().launch_join_miss, 1);
}

#[test]
fn an_event_older_than_stream_time_is_late() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), write(0xA));
    t.at(800); // stream time is now 50 ms
    t.ev(30, 100, Some(key(10)), write(0xB)); // newer than anything released, older than stream time
    t.at(900);
    assert_eq!(t.p.counters().late_arrivals, 1);
}

#[test]
fn reg_value_types_map_to_the_schema() {
    assert_eq!(RegType::from_raw(4), RegType::Known(RegValueType::Dword));
}

// ---- the independent review's cases (plan 1b-3c, Review Log) ----

fn set_delete_irp(irp: u64, fo: u64, file_key: u64, delete: bool) -> RawEvent {
    RawEvent::FileSetDelete(FileSetInfo {
        irp,
        file_object: fo,
        file_key,
        extra_information: u64::from(delete),
        issuing_tid: 1,
        info_class: 13,
    })
}

/// Real Irps are per-thread and reused: the request, its Cleanup and the next
/// failed open all carry the same Irp. The request's own successful
/// OperationEnd never reaches the pipeline (the callback drops it).
#[test]
fn a_later_failure_on_the_requests_irp_does_not_take_the_request_back() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    running(&mut t, 200, 20, CMD);
    let f = r"\Device\HarddiskVolume3\shared.txt";
    t.ev(5, 200, Some(key(20)), create(9, 0xB, f, 0));
    t.ev(6, 100, Some(key(10)), create(3, 0xA, f, 0));
    t.ev(7, 100, Some(key(10)), set_delete_irp(3, 0xA, 0x50, true));
    t.ev(7, 100, Some(key(10)), delete_path(3, 0xA, 0x50, f));
    t.ev(8, 100, Some(key(10)), cleanup(3, 0xA, 0x50));
    // (FILE_REMAINS: the callback drops it)
    // 100 checks whether the file is gone: delete pending, the open fails.
    t.ev(9, 100, Some(key(10)), create(3, 0xC, f, 0));
    t.ev(9, 100, Some(key(10)), op_end(3, 0xC000_0056));
    // 200 closes last.
    t.ev(50, 200, Some(key(20)), cleanup(10, 0xB, 0x50));
    t.ev(50, 200, Some(key(20)), outcome(10, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    assert_eq!(files(&out), [("delete", r"C:\shared.txt".into(), 100)], "the requester");
}

/// The same, with the last handle the agent's own (a hash worker): the actor
/// is still the requester, so the Delete is not self-filtered away.
#[test]
fn the_same_with_the_agent_closing_last() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    running(&mut t, 999, 0x999, CMD);
    let f = r"\Device\HarddiskVolume3\shared.txt";
    t.ev(5, 999, Some(key(0x999)), create(9, 0xB, f, 0));
    t.ev(6, 100, Some(key(10)), create(3, 0xA, f, 0));
    t.ev(7, 100, Some(key(10)), set_delete_irp(3, 0xA, 0x50, true));
    t.ev(7, 100, Some(key(10)), delete_path(3, 0xA, 0x50, f));
    t.ev(8, 100, Some(key(10)), cleanup(3, 0xA, 0x50));
    t.ev(9, 100, Some(key(10)), create(3, 0xC, f, 0));
    t.ev(9, 100, Some(key(10)), op_end(3, 0xC000_0056));
    t.ev(50, 999, Some(key(0x999)), cleanup(10, 0xB, 0x50));
    t.ev(50, 999, Some(key(0x999)), outcome(10, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    assert_eq!(files(&out), [("delete", r"C:\shared.txt".into(), 100)], "the requester");
}

/// Rename, then delete through the same handle, inside the confirm window.
#[test]
fn rename_then_delete_on_one_handle_reports_the_new_name() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let old = r"\Device\HarddiskVolume3\a.txt";
    let new = r"\Device\HarddiskVolume3\b.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, old, 0));
    t.ev(6, 100, Some(key(10)), RawEvent::FileRenamePath(path_event(1, 0xA, new)));
    t.ev(7, 100, Some(key(10)), delete_path(1, 0xA, 0x50, new));
    t.ev(8, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(8, 100, Some(key(10)), outcome(1, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    let d: Vec<_> = files(&out).into_iter().filter(|f| f.0 == "delete").collect();
    assert_eq!(d, [("delete", r"C:\b.txt".into(), 100)]);
}

/// A handle opened before another handle renamed the file, then used to delete it.
#[test]
fn delete_through_a_handle_opened_before_a_rename() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let old = r"\Device\HarddiskVolume3\a.txt";
    let new = r"\Device\HarddiskVolume3\b.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xB, old, 0));
    t.ev(6, 100, Some(key(10)), create(2, 0xA, old, 0));
    t.ev(7, 100, Some(key(10)), RawEvent::FileRenamePath(path_event(2, 0xA, new)));
    t.ev(800, 100, Some(key(10)), delete_path(3, 0xB, 0x50, new));
    t.ev(801, 100, Some(key(10)), cleanup(3, 0xB, 0x50));
    t.ev(801, 100, Some(key(10)), outcome(3, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    let d: Vec<_> = files(&out).into_iter().filter(|f| f.0 == "delete").collect();
    assert_eq!(d, [("delete", r"C:\b.txt".into(), 100)]);
}

/// A POSIX delete that is never reported a second time (a mapped file), then
/// the same path recreated, its FileKey reused, and deleted the ordinary way.
#[test]
fn a_stale_posix_entry_does_not_suppress_a_later_delete_of_the_same_path() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\app.dll";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), delete_path(1, 0xA, 0x50, f));
    t.ev(7, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), outcome(1, crate::cleanup::FILE_DELETED | crate::cleanup::POSIX_STYLE_DELETE));
    t.ev(60_000, 100, Some(key(10)), create(2, 0xB, f, 0));
    t.ev(60_001, 100, Some(key(10)), delete_path(2, 0xB, 0x50, f));
    t.ev(60_002, 100, Some(key(10)), cleanup(2, 0xB, 0x50));
    t.ev(60_002, 100, Some(key(10)), outcome(2, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    let d: Vec<_> = files(&out).into_iter().filter(|f| f.0 == "delete").collect();
    assert_eq!(d.len(), 2, "{d:?}");
}

/// A POSIX delete whose other handle was opened by its 8.3 name.
#[test]
fn a_posix_double_report_through_a_short_name_is_one_delete() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let long = r"\Device\HarddiskVolume3\longdirectory";
    let short = r"\Device\HarddiskVolume3\LONGDI~1";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, short, 0));
    t.ev(6, 100, Some(key(10)), create(2, 0xB, long, 0));
    t.ev(7, 100, Some(key(10)), delete_path(2, 0xB, 0x50, long));
    t.ev(8, 100, Some(key(10)), cleanup(2, 0xB, 0x50));
    t.ev(8, 100, Some(key(10)), outcome(2, crate::cleanup::FILE_DELETED | crate::cleanup::POSIX_STYLE_DELETE));
    t.ev(9, 100, Some(key(10)), cleanup(3, 0xA, 0x50));
    t.ev(9, 100, Some(key(10)), outcome(3, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    let d: Vec<_> = files(&out).into_iter().filter(|f| f.0 == "delete").collect();
    assert_eq!(d.len(), 1, "{d:?}");
}

/// Without seeding (no SeDebugPrivilege), a delete through a handle the agent
/// never saw opened. The DeletePath carries the path; 1b-3a reported it.
/// The full passes asked since the last look: (kind, generation).
fn passes(t: &mut T) -> Vec<(HandleKind, u64)> {
    t.requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::Seed { kind, addresses, pass } if addresses.is_empty() => Some((kind, pass)),
            _ => None,
        })
        .collect()
}

/// A full pass's snapshot, taken at `taken` ms.
fn full(kind: HandleKind, taken: i64, pass: u64, named: Vec<Named>) -> Reply {
    Reply::Snapshot(Snapshot { kind, taken: ms(taken), asked: vec![], pass, named, unnamable: vec![] })
}

fn held(address: u64) -> Vec<Named> {
    vec![Named { address, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }]
}

/// Plan 1b-4b-1a (review M1, B7): a pass's snapshot is known by its
/// generation, one pass of a kind runs at a time, and asks while one runs
/// make at most one more.
#[test]
fn passes_run_one_at_a_time_and_are_known_by_their_generation() {
    let mut t = T::new();
    assert_eq!(passes(&mut t), [(HandleKind::Key, 1), (HandleKind::File, 1)], "the start-up passes, keys first");
    running(&mut t, 100, 10, EXPLORER);
    t.reply(full(HandleKind::Key, 1, 1, vec![]));
    t.ev(5, 100, Some(key(10)), write(0xA)); // waits for the start-up pass
    t.ev(6, 4, None, RawEvent::FileCleanup(handle(0xA)));
    t.at(1_000);
    t.p.rerun_passes(&[HandleKind::File]);
    t.p.rerun_passes(&[HandleKind::File]);
    t.p.rerun_passes(&[HandleKind::Key]);
    t.at(1_100);
    assert_eq!(passes(&mut t), [(HandleKind::Key, 2)], "the file kind waits for its pass; keys do not");
    // A snapshot of a pass not sent (or one that failed) names nothing.
    t.reply(full(HandleKind::File, 1_000, 2, held(0xA)));
    t.at(1_900);
    assert!(files(&t.out).is_empty(), "named by a snapshot of the wrong generation");
    t.reply(full(HandleKind::File, 1_000, 1, held(0xA)));
    t.at(2_000);
    assert_eq!(files(&t.out), [("update", r"C:\held.txt".into(), 100)]);
    assert_eq!(passes(&mut t), [(HandleKind::File, 2)], "the two asks made one more pass, sent on the reply");
    t.reply(full(HandleKind::File, 2_000, 2, vec![]));
    t.at(3_000);
    assert!(passes(&mut t).is_empty(), "never more than one waiting");
}

/// Plan 1b-4b-1a (B10): a pass with no reply 30 s after it was sent has
/// failed: counted, its kind no longer owed it (H2 applies again), the waiting
/// one sent; its late reply is dropped.
#[test]
fn a_pass_with_no_reply_fails_after_30_s() {
    let mut t = T::new();
    passes(&mut t);
    running(&mut t, 100, 10, EXPLORER);
    t.reply(full(HandleKind::Key, 1, 1, vec![]));
    t.at(10_000);
    t.p.rerun_passes(&[HandleKind::File]); // waits behind the start-up pass
    t.ev(29_000, 100, Some(key(10)), write(0xB));
    t.ev(29_001, 4, None, RawEvent::FileCleanup(handle(0xB)));
    t.at(29_900);
    assert!(t.p.files.map.contains_key(&0xB), "a provisional entry while the start-up pass is owed");
    assert!(passes(&mut t).is_empty());
    t.at(30_000);
    assert_eq!(t.p.counters().seeder_pass_failures, 1);
    assert_eq!(passes(&mut t), [(HandleKind::File, 2)], "the waiting pass is sent once the first failed");
    // Asked 10 s after the start-up pass: events do not wait for it (R1).
    t.ev(30_100, 100, Some(key(10)), write(0xC));
    t.at(31_000);
    assert!(!t.p.files.map.contains_key(&0xC), "H2 applies again");
    // The failed pass's late snapshot names nothing.
    t.reply(full(HandleKind::File, 30_500, 1, held(0xB)));
    t.at(31_100);
    assert!(t.p.files.map.get(&0xB).is_some_and(|e| e.nt.is_none()), "named by a failed pass's late reply");
    assert!(files(&t.out).is_empty(), "0xB's write still waits, with its 5 s deadline");
    // The next pass names it before that deadline (§7.4, R1).
    t.reply(full(HandleKind::File, 31_000, 2, held(0xB)));
    t.at(32_000); // applied once stream time passes the read
    assert_eq!(files(&t.out), [("update", r"C:\held.txt".into(), 100)]);
    // A pass that fails is counted each time.
    t.p.rerun_passes(&[HandleKind::File]);
    t.at(32_100);
    assert_eq!(passes(&mut t), [(HandleKind::File, 3)]);
    t.at(62_100);
    assert_eq!(t.p.counters().seeder_pass_failures, 2);
}

/// Plan 1b-4b-1a (R1): events wait for a pass only if no other pass of its
/// kind was asked in the minute before it, the start-up pass included; the
/// minute runs from the ask.
#[test]
fn events_wait_only_for_the_first_pass_in_a_minute() {
    let mut t = T::new();
    passes(&mut t);
    running(&mut t, 100, 10, EXPLORER);
    t.reply(full(HandleKind::Key, 500, 1, vec![]));
    t.reply(full(HandleKind::File, 500, 1, vec![]));
    t.at(10_000);
    t.p.rerun_passes(&[HandleKind::Key, HandleKind::File]); // 10 s after the start-up passes
    t.at(10_000);
    assert_eq!(passes(&mut t), [(HandleKind::Key, 2), (HandleKind::File, 2)]);
    t.ev(10_100, 100, Some(key(10)), write(0xA));
    t.ev(10_100, 100, Some(key(10)), reg_set(0x70, "v", 4, 4));
    t.at(11_000);
    assert!(!t.p.files.map.contains_key(&0xA), "no provisional entry: H2 stays on");
    let v = values(&t.out);
    assert_eq!((v.len(), v[0].0.as_str(), v[0].2), (1, "", true), "out at once, unresolved");
    t.reply(full(HandleKind::Key, 11_000, 2, vec![]));
    t.reply(full(HandleKind::File, 11_000, 2, vec![]));
    t.at(12_000);
    // 60 s after the last ask: this one is waited for.
    t.at(70_000);
    t.p.rerun_passes(&[HandleKind::Key, HandleKind::File]);
    t.at(70_000);
    assert_eq!(passes(&mut t), [(HandleKind::Key, 3), (HandleKind::File, 3)]);
    t.ev(70_100, 100, Some(key(10)), write(0xB));
    t.ev(70_100, 100, Some(key(10)), reg_set(0x71, "w", 4, 4));
    t.at(71_000);
    assert!(t.p.files.map.contains_key(&0xB), "a provisional entry while the pass is owed");
    assert_eq!(values(&t.out).len(), 1, "the value set waits for the pass");
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::Key,
        taken: ms(71_000),
        asked: vec![],
        pass: 3,
        named: vec![Named { address: 0x71, owner_pid: 100, name: RUN.into() }],
        unnamable: vec![],
    }));
    t.at(72_000); // applied: named, and its value read asked
    t.at(73_100); // the read's 1 s deadline
    let v = values(&t.out);
    assert_eq!((v[1].0.as_str(), v[1].2), (r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run", false));
}

/// Plan 1b-4b-1a (R1): the start-up deadline (5 s) holds while a pass that
/// events may wait for is owed; after it, an on-miss wait has the 2 s one.
#[test]
fn the_start_up_deadline_holds_only_while_a_pass_may_be_waited_for() {
    let mut t = T::seeding_on_miss();
    passes(&mut t);
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), reg_set(0x70, "v", 4, 4)); // the start-up pass is owed
    t.at(1_000);
    t.reply(full(HandleKind::Key, 1_000, 1, vec![]));
    t.ev(2_000, 100, Some(key(10)), reg_set(0x71, "w", 4, 4));
    // Stream time reaches the pass first: 0x70, absent from it, is answered;
    // 0x71 is processed after it, so asked on a miss, waiting from now.
    t.at(2_800);
    assert_eq!(values(&t.out).len(), 1, "0x70 answered by the pass");
    t.at(4_700);
    assert_eq!(values(&t.out).len(), 1, "0x71 still waits");
    t.at(4_900); // 2 s after its wait began, not 5 s
    let v = values(&t.out);
    assert_eq!((v.len(), v[1].1.as_str()), (2, "w"), "{v:?}");
}

/// Plan 1b-4b-1a (review M1): a full pass covers only what existed when it
/// read the table. A handle first seen after that, absent from the table, is
/// not marked unnamable: it waits for the next pass.
#[test]
fn a_full_pass_covers_only_what_existed_when_it_read_the_table() {
    let mut t = T::new();
    passes(&mut t);
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), write(0xB)); // before the read at 1 000 ms
    t.ev(5, 100, Some(key(10)), reg_set(0x71, "v", 4, 4));
    t.ev(1_200, 100, Some(key(10)), write(0xA)); // after it
    t.ev(1_200, 100, Some(key(10)), reg_set(0x70, "w", 4, 4));
    t.at(2_000); // processed while the passes are owed
    assert!(t.p.files.map.contains_key(&0xA) && t.p.files.map.contains_key(&0xB));
    t.reply(full(HandleKind::File, 1_000, 1, vec![]));
    t.reply(full(HandleKind::Key, 1_000, 1, vec![]));
    t.at(2_100);
    assert!(t.p.seeding.is_unnamable(HandleKind::File, 0xB) && t.p.seeding.is_unnamable(HandleKind::Key, 0x71));
    assert!(!t.p.seeding.is_unnamable(HandleKind::File, 0xA), "a handle newer than the read");
    assert!(!t.p.seeding.is_unnamable(HandleKind::Key, 0x70), "a key waiter newer than the read");
    assert_eq!(values(&t.out).len(), 1, "0x71 answered; 0x70 still waits for its deadline");
}

/// Plan 1b-4b-1a: the reuse rule's address history is kept while any pass is
/// owed or queued, a re-run one too, and goes once none is.
#[test]
fn the_address_history_is_kept_while_a_rerun_pass_is_owed() {
    let history = |t: &T| t.p.bookkeeping().into_iter().find(|(n, _)| *n == "address history").unwrap().1;
    let mut t = T::new();
    passes(&mut t);
    running(&mut t, 100, 10, EXPLORER);
    t.reply(full(HandleKind::Key, 500, 1, vec![]));
    t.reply(full(HandleKind::File, 500, 1, vec![]));
    t.at(1_000);
    t.ev(1_100, 100, Some(key(10)), create(0x1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.at(2_000);
    assert_eq!(history(&t), 0, "no pass owed: no history");
    t.p.rerun_passes(&[HandleKind::File]);
    t.ev(2_100, 100, Some(key(10)), create(0x2, 0xB, r"\Device\HarddiskVolume3\b.txt", 0));
    t.at(3_000);
    assert_eq!(history(&t), 1, "kept while the re-run pass is owed");
    t.reply(full(HandleKind::File, 3_000, 2, vec![]));
    t.at(4_000);
    assert_eq!(history(&t), 0, "gone with it");
}

/// Plan 1b-4b-1a: with seeding off, nothing is asked again.
#[test]
fn no_pass_is_asked_with_seeding_off() {
    let mut t = T::with(Config { seed_on_start: false, ..Config::default() }, FakeLookups::default());
    assert!(passes(&mut t).is_empty());
    t.at(1_000);
    t.p.rerun_passes(&[HandleKind::Key, HandleKind::File]);
    t.at(1_100);
    assert!(passes(&mut t).is_empty());
}

#[test]
fn a_delete_through_an_unknown_handle_without_seeding() {
    let cfg = Config { seed_on_miss: false, seed_on_start: false, ..Config::default() };
    let mut t = T::with(cfg, FakeLookups::default());
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\pre.txt";
    t.ev(6, 100, Some(key(10)), delete_path(1, 0xA, 0x50, f));
    t.ev(7, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), outcome(1, crate::cleanup::FILE_DELETED));
    let out = t.settle();
    assert_eq!(
        files(&out),
        [("delete", r"C:\pre.txt".into(), 100)],
        "unknown_file_object {}",
        t.p.counters().unknown_file_object
    );
}

/// The Cleanup's outcome processed before the Cleanup (a late Cleanup).
#[test]
fn an_outcome_processed_before_its_late_cleanup_is_paired() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\x.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), delete_path(1, 0xA, 0x50, f));
    t.ev(8, 100, Some(key(10)), outcome(1, crate::cleanup::FILE_DELETED));
    t.at(2_000);
    t.ev(7, 100, Some(key(10)), cleanup(1, 0xA, 0x50)); // late
    let out = t.settle();
    let d: Vec<_> = files(&out).into_iter().filter(|f| f.0 == "delete").collect();
    assert_eq!(d.len(), 1, "{d:?}");
}

/// A late Cleanup's outcome must not be another operation's OperationEnd.
#[test]
fn a_cleanup_never_pairs_with_another_operations_end() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\x.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    // (its outcome, FILE_REMAINS, the callback drops)
    t.ev(8, 100, Some(key(10)), create(1, 0xB, f, 0));
    t.ev(9, 100, Some(key(10)), outcome(1, crate::cleanup::FILE_DELETED)); // no Cleanup on 0xB: not ours
    let out = t.settle();
    assert!(files(&out).iter().all(|f| f.0 != "delete"), "{:?}", files(&out));
}

/// Clearing a delete-on-close handle's flag (`FileDispositionInformationEx`)
/// leaves the disposition another handle set (review R-m3).
#[test]
fn clearing_a_handles_delete_on_close_keeps_another_handles_request() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    running(&mut t, 200, 20, CMD);
    let f = r"\Device\HarddiskVolume3\both.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, 0));
    t.ev(6, 100, Some(key(10)), set_delete(0xA, 0x50, true));
    t.ev(6, 100, Some(key(10)), delete_path(2, 0xA, 0x50, f));
    t.ev(7, 200, Some(key(20)), create(3, 0xB, f, FileCreate::DELETE_ON_CLOSE));
    t.ev(8, 200, Some(key(20)), set_delete(0xB, 0x50, false));
    t.ev(9, 200, Some(key(20)), cleanup(4, 0xB, 0x50));
    t.ev(9, 200, Some(key(20)), outcome(4, crate::cleanup::FILE_DELETED));
    assert_eq!(files(&t.settle()), [("delete", r"C:\both.txt".into(), 100)]);
}

/// The request's own OperationEnd (passed on by the callback) closes its Irp:
/// a failure of a later operation on the Irp whose start the agent does not
/// log (a query) does not take it back (review R-M1).
#[test]
fn a_request_that_succeeded_stands_against_a_later_failure_on_its_irp() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    running(&mut t, 200, 20, CMD);
    let f = r"\Device\HarddiskVolume3\kept.txt";
    t.ev(5, 200, Some(key(20)), create(9, 0xB, f, 0));
    t.ev(6, 100, Some(key(10)), delete_path(3, 0xA, 0x50, f));
    t.ev(6, 100, Some(key(10)), outcome(3, 0)); // the request's success
    t.ev(7, 100, Some(key(10)), op_end(3, 0xC000_0022)); // a query on the same Irp fails
    t.ev(50, 200, Some(key(20)), cleanup(10, 0xB, 0x50));
    t.ev(50, 200, Some(key(20)), outcome(10, crate::cleanup::FILE_DELETED));
    assert_eq!(files(&t.settle()), [("delete", r"C:\kept.txt".into(), 100)]);
}

// ---- plan 1b-4a-p3: entries leave the file map after their Cleanup (H1) ----

fn size_of(t: &T, name: &str) -> u64 {
    t.p.sizes().into_iter().find(|s| s.0 == name).map(|s| s.1).expect(name)
}

/// A walk like `du`'s: thousands of files opened and cleaned up whose Close
/// Windows sends late or not for hours. Only the open handle stays mapped.
#[test]
fn a_walk_without_closes_leaves_only_open_handles_in_the_map() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\open.log", 0));
    for i in 0..1_000u64 {
        let f = format!(r"\Device\HarddiskVolume3\src\f{i}.js");
        t.ev(6, 100, Some(key(10)), create(10 + i, 0x10_000 + i, &f, 0));
        t.ev(7, 100, Some(key(10)), cleanup(10 + i, 0x10_000 + i, 0x90_000 + i));
    }
    t.at(2_000);
    assert_eq!((size_of(&t, "file_map"), size_of(&t, "cleaned_fos")), (1, 1_000));
    t.at(63_000); // the cleaned record keeps them 60 s
    assert_eq!((size_of(&t, "file_map"), size_of(&t, "cleaned_fos")), (1, 0));
    assert_eq!(t.p.counters().file_map_evictions, 0);
}

/// A lazy-writer flush after the entry left is absorbed, as before (§7.1);
/// past the record's 60 s it is an unknown handle's write, today's rule.
#[test]
fn a_late_write_after_the_entry_left_is_absorbed() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), write(0xA));
    t.ev(7, 4, None, cleanup(1, 0xA, 0x50));
    t.at(2_000);
    assert_eq!(size_of(&t, "file_map"), 0, "the entry left");
    t.ev(10_000, 4, None, write(0xA)); // 10 s after its Cleanup
    t.at(12_000);
    assert_eq!((t.p.counters().writes_after_cleanup, size_of(&t, "file_map")), (1, 0));
    assert_eq!(files(&t.out), [("update", r"C:\a.txt".into(), 100)], "one Update");
    t.ev(70_000, 4, None, write(0xA)); // past the record
    t.at(72_000);
    assert_eq!((t.p.counters().writes_after_cleanup, size_of(&t, "file_map")), (1, 1));
}

/// The outcome that follows a Cleanup still finds the entry: a delete-on-close
/// handle's Delete keeps its path and its opener (§5.1).
#[test]
fn the_cleanup_outcome_still_finds_the_entry() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\tmp\d.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, FileCreate::DELETE_ON_CLOSE));
    t.ev(6, 4, None, cleanup(2, 0xA, 0x50));
    t.ev(900, 4, None, outcome(2, crate::cleanup::FILE_DELETED)); // late, inside the 1 s window (review M1)
    let out = t.settle();
    assert_eq!(files(&out), [("delete", r"C:\tmp\d.txt".into(), 100)]);
    assert_eq!(t.p.counters().unknown_file_object, 0);
}

/// Without OperationEnds no outcome follows: the entry leaves at its Cleanup.
#[test]
fn without_operation_ends_an_entry_leaves_at_its_cleanup() {
    for (op_end, mapped) in [(true, 1), (false, 0)] {
        let mut t = T::with(Config { file_op_end: op_end, ..Config::default() }, FakeLookups::default());
        running(&mut t, 100, 10, EXPLORER);
        t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
        t.ev(6, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
        t.ev(7, 100, Some(key(10)), create(2, 0xB, r"\Device\HarddiskVolume3\b.txt", 0));
        t.at(757); // stream time 7 ms: the Cleanup's window is still open
        assert_eq!(size_of(&t, "file_map") - 1, mapped, "op_end {op_end}");
    }
}

/// A Create or a Close on a recorded FileObject takes it out of the record:
/// the address belongs to another file object now.
#[test]
fn a_reused_or_closed_address_leaves_the_cleaned_record() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), create(2, 0xB, r"\Device\HarddiskVolume3\b.txt", 0));
    t.ev(8, 100, Some(key(10)), cleanup(2, 0xB, 0x51));
    t.at(2_000);
    assert_eq!(size_of(&t, "cleaned_fos"), 2);
    t.ev(1_300, 100, Some(key(10)), create(3, 0xA, r"\Device\HarddiskVolume3\c.txt", 0));
    t.at(2_100);
    assert_eq!(size_of(&t, "cleaned_fos"), 1, "a Create reuses 0xA");
    t.ev(1_400, 4, None, RawEvent::FileClose(handle(0xB)));
    t.at(2_200);
    assert_eq!(size_of(&t, "cleaned_fos"), 0, "0xB closed at last");
}

/// An address closed and opened again inside the first Cleanup's window: the
/// first retirement leaves the new, open handle alone.
#[test]
fn a_reused_address_inside_the_window_keeps_its_new_entry() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), RawEvent::FileClose(handle(0xA)));
    t.ev(8, 100, Some(key(10)), create(2, 0xA, r"\Device\HarddiskVolume3\b.txt", 0));
    t.ev(9, 100, Some(key(10)), write(0xA));
    t.ev(2_000, 100, Some(key(10)), cleanup(3, 0xA, 0x51)); // long after the first window
    assert_eq!(files(&t.settle()), [("update", r"C:\b.txt".into(), 100)]);
}

/// The same address cleaned up twice inside one window: the second entry
/// waits for its own outcome's window, not the first's.
#[test]
fn a_second_cleanup_on_a_reused_address_waits_for_its_own_outcome() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\tmp\d.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), RawEvent::FileClose(handle(0xA)));
    t.ev(200, 100, Some(key(10)), create(2, 0xA, f, FileCreate::DELETE_ON_CLOSE));
    t.ev(210, 4, None, cleanup(3, 0xA, 0x51));
    // After the first Cleanup's window (6 + 1,000 ms), inside the second's.
    t.ev(1_100, 4, None, outcome(3, crate::cleanup::FILE_DELETED));
    assert_eq!(files(&t.settle()), [("delete", r"C:\tmp\d.txt".into(), 100)]);
}

/// An entry an event waits on for the start-up seeder stays past its
/// Cleanup's window, so the answer still names the event; then it leaves.
#[test]
fn an_entry_waited_on_stays_until_answered() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), write(0xA)); // waits for the start-up pass
    t.ev(6, 4, None, RawEvent::FileCleanup(handle(0xA)));
    t.at(2_000); // stream time 1,250 ms: the Cleanup's window has passed
    assert_eq!(size_of(&t, "file_map"), 1, "kept for the waiting Update");
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::File,
        taken: ms(1_500),
        asked: vec![],
        pass: 1,
        named: vec![Named { address: 0xA, owner_pid: 100, name: r"\Device\HarddiskVolume3\held.txt".into() }],
        unnamable: vec![],
    }));
    t.at(3_000);
    assert_eq!(files(&t.out), [("update", r"C:\held.txt".into(), 100)]);
    t.at(4_000);
    assert_eq!(size_of(&t, "file_map"), 0, "gone once answered");
}

/// An outcome exactly one window after its Cleanup is still the Cleanup's,
/// as the callback pairs them, and still finds the entry (review nit).
#[test]
fn an_outcome_exactly_one_window_late_still_finds_its_entry() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    let f = r"\Device\HarddiskVolume3\tmp\d.txt";
    t.ev(5, 100, Some(key(10)), create(1, 0xA, f, FileCreate::DELETE_ON_CLOSE));
    t.ev(6, 4, None, cleanup(2, 0xA, 0x50));
    t.ev(1_006, 4, None, outcome(2, crate::cleanup::FILE_DELETED));
    assert_eq!(files(&t.settle()), [("delete", r"C:\tmp\d.txt".into(), 100)]);
}

/// A Create on an address in the cleaned record is a reuse after a Close that
/// never came: `file_object_replaced` counts it, as it did while such entries
/// stayed until their Close (review m1).
#[test]
fn a_create_on_a_cleaned_address_counts_a_replaced_file_object() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(6, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(2_000, 100, Some(key(10)), create(2, 0xA, r"\Device\HarddiskVolume3\b.txt", 0));
    t.settle();
    assert_eq!(t.p.counters().file_object_replaced, 1);
}

/// An outcome on a handle the agent never saw opened makes an entry that waits
/// for the seeder; it is past its Cleanup, and leaves like any other (review m3).
#[test]
fn an_entry_an_outcome_makes_leaves_too() {
    let mut t = T::new(); // the start-up pass never answers: the Delete waits
    running(&mut t, 100, 10, EXPLORER);
    t.ev(6, 100, Some(key(10)), cleanup(2, 0xA, 0x50));
    t.ev(7, 100, Some(key(10)), outcome(2, crate::cleanup::FILE_DELETED));
    t.settle();
    let later = t.now / (FREQ / 1000) + 2_000;
    t.at(later);
    assert_eq!(size_of(&t, "file_map"), 0);
}

/// With on-miss seeding on, a write on an unknown handle after the start-up
/// pass still makes an entry and asks the seeder about it (H2 leaves it).
#[test]
fn with_on_miss_seeding_an_unknown_write_still_asks() {
    let mut t = T::seeding_on_miss();
    running(&mut t, 100, 10, EXPLORER);
    t.at(1_000);
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::File,
        taken: ms(1_000),
        asked: vec![],
        pass: 1,
        named: vec![],
        unnamable: vec![],
    }));
    t.at(2_000); // the start-up pass is applied
    t.requests();
    t.ev(1_900, 100, Some(key(10)), write(0xB));
    t.at(2_700);
    assert_eq!(seed_asks(&mut t, HandleKind::File), [vec![0xB]]);
}

/// After the start-up pass a late write on a cleaned FileObject is still
/// absorbed: the cleaned record is looked at before H2's rule (review m2).
#[test]
fn after_the_start_up_pass_a_late_write_is_still_absorbed() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.at(1_000);
    t.reply(Reply::Snapshot(Snapshot {
        kind: HandleKind::File,
        taken: ms(1_000),
        asked: vec![],
        pass: 1,
        named: vec![],
        unnamable: vec![],
    }));
    t.at(2_000); // the start-up pass is applied
    t.ev(1_300, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\a.txt", 0));
    t.ev(1_301, 100, Some(key(10)), write(0xA));
    t.ev(1_302, 4, None, cleanup(1, 0xA, 0x50));
    t.at(4_000);
    assert_eq!(size_of(&t, "file_map"), 0, "the entry left");
    t.ev(10_000, 4, None, write(0xA));
    t.at(12_000);
    assert_eq!(t.p.counters().writes_after_cleanup, 1);
}

/// A late expansion does not name the next file at the same address: A's long
/// path stays A's when B reuses its FileObject before the answer comes
/// (plan 1b-4a-p3 review).
#[test]
fn a_late_expansion_does_not_name_the_next_file_at_its_address() {
    let mut t = T::new();
    running(&mut t, 100, 10, EXPLORER);
    t.ev(5, 100, Some(key(10)), create(1, 0xA, r"\Device\HarddiskVolume3\PROGRA~1\a.txt", 0));
    t.ev(6, 100, Some(key(10)), write(0xA));
    t.ev(7, 100, Some(key(10)), cleanup(1, 0xA, 0x50));
    t.ev(8, 100, Some(key(10)), RawEvent::FileClose(handle(0xA)));
    t.ev(10, 100, Some(key(10)), create(2, 0xA, r"\Device\HarddiskVolume3\b.txt", 0));
    t.ev(11, 100, Some(key(10)), write(0xA));
    t.at(1_000);
    for r in t.requests() {
        if let Request::Expand { id, slot, .. } = r {
            t.reply(Reply::Expanded {
                id,
                slot,
                long_path: Some(r"\Device\HarddiskVolume3\Program Files\a.txt".into()),
            });
        }
    }
    t.ev(1_100, 100, Some(key(10)), cleanup(3, 0xA, 0x51));
    let out = t.settle();
    assert_eq!(files(&out), [("update", r"C:\Program Files\a.txt".into(), 100), ("update", r"C:\b.txt".into(), 100)]);
}
