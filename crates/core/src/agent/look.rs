//! What can be looked at, and what code alone sees in the answers.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::short;
use crate::{
    contract::Target,
    fold::{Folded, fold},
    hardware::{self, Status},
    probe::{
        Answer, LogEvent,
        drive::{Drive, Health, NvmeWarning},
        events::{HardwareEvent, hardware_event},
        network::CertificateFault,
        passport::{Disk, Gpu, Memory, PlanKind, PowerPlan},
        startup::StartupSource,
        throttle::{PowerMode, ThrottleFacts, ThrottleReason},
    },
    repair::{Cause, Certainty, Facts, Finding, Fix, Reach, Why, diagnose, next, reach},
};

named! {
    /// A read-only look at the PC. Each one is a probe, or a few that belong together.
    Check {
        Network "network" "cable or Wi-Fi, address, router, DNS, proxy, hosts file, VPN, whether sites open",
        Drives "drives" "health that each drive reports about itself",
        DiskSpace "disk_space" "free space on each drive",
        Memory "memory" "how much memory is free now",
        Graphics "graphics" "graphics cards, their driver and Device Manager problem code",
        HardwareEvents "hardware_events" "hardware errors and graphics driver resets that Windows recorded",
        Processor "processor" "heat, speed limits and power mode of the processor",
        Startup "startup" "programs that start with Windows",
        SystemLog "system_log" "errors of Windows, drivers and services",
        ApplicationLog "application_log" "programs that crashed or stopped answering",
    }
}

named! {
    /// Written steps that somebody has reviewed. The window has their text in both languages.
    Guide {
        BackUpDrive "back_up_drive" "a drive is failing: copy important files now, then replace the drive",
        FreeDiskSpace "free_disk_space" "remove large files and temporary files",
        ClosePrograms "close_programs" "memory is full: find and close what uses it, or add memory",
        ReinstallGraphicsDriver "reinstall_graphics_driver" "install a fresh graphics driver from its maker",
        CleanCooling "clean_cooling" "the processor overheats: clean dust, free the vents, check the fan",
        ChangePowerMode "change_power_mode" "a power saving mode slows the PC: choose another one",
        TrimStartup "trim_startup" "switch off programs that start with Windows",
        CheckCable "check_cable" "no connection: check the cable, the Wi-Fi switch and the adapter",
        RestartRouter "restart_router" "the router gives no address or does not answer: restart it",
        CallProvider "call_provider" "the router works and nothing behind it does: ask the internet provider",
        SignInPage "sign_in_page" "the network of a hotel or cafe wants a sign-in in the browser",
        SetClock "set_clock" "certificates fail because the date or time is wrong",
        AskAdministrator "ask_administrator" "a company runs this PC or its settings: ask its administrator",
        TestMemory "test_memory" "random crashes: run the memory test of Windows",
        ReinstallProgram "reinstall_program" "one program crashes: update, repair or reinstall it",
        CheckSound "check_sound" "no sound: choose the output device, check the volume and the plug",
        CheckDevice "check_device" "a printer, mouse, camera or other device does not work: cable, power, driver",
        ScanForMalware "scan_for_malware" "unwanted ads, pages or programs: scan with Microsoft Defender",
        RecoverAccount "recover_account" "a forgotten Windows password or PIN",
        TakeToService "take_to_service" "damage or a hardware fault that a person has to look at",
    }
}

impl Guide {
    /// The only commands the app ever shows. None is run by it (DECISIONS D7).
    pub fn command(self) -> Option<&'static str> {
        (self == Self::TestMemory).then_some("mdsched.exe")
    }
}

/// What a check has brought, as the probes tell it. Beside log records stands the time of the look as
/// `unix_ms`: this crate has no clock, and an old record means less.
#[derive(Debug, Clone)]
pub enum Looked {
    Network(Box<Facts>),
    Drives(Answer<Vec<Drive>>),
    DiskSpace(Answer<Vec<Disk>>),
    Memory(Answer<Memory>),
    Graphics(Answer<Vec<Gpu>>),
    HardwareEvents(Answer<Vec<LogEvent>>, i64),
    Processor(Box<Answer<ThrottleFacts>>, Answer<PowerPlan>),
    Startup(Answer<Vec<StartupSource>>),
    SystemLog(Answer<Vec<LogEvent>>, i64),
    ApplicationLog(Answer<Vec<LogEvent>>, i64),
}

/// What is kept of a check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    pub check: Check,
    /// That of `Answer`, so a refused check never reads as "nothing found". See also `Seen::parts`.
    pub status: String,
    /// Short numbers and names. A name may come from anybody, so it is data like the log.
    pub facts: Value,
    pub log: Vec<LogLine>,
    pub notices: Vec<Notice>,
    /// For the person. The model is never told it.
    pub outcome: Outcome,
}

/// What a person can be told of a check in one line. Nothing but `Good` may read as "fine".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Read whole, and nothing is wrong with it.
    Good,
    /// Something is wrong, the notices say what.
    Noticed,
    /// Read whole, and it says neither: a drive that sleeps, a processor without work, unknown errors in a log.
    Open,
    /// Refused, late or read only in part. The status says which.
    Unread,
}

/// A group of log records that say the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogLine {
    pub source: String,
    pub id: u16,
    pub count: u32,
    /// Of the last record.
    pub unix_ms: i64,
    pub text: String,
}

/// Something wrong that code has recognised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    pub check: Check,
    /// A key for the texts of the window. Those of the network are the names of `repair::Cause`.
    pub name: String,
    /// What those texts mention.
    pub detail: Value,
    /// Reported before any software repair.
    pub hardware: bool,
    pub sure: bool,
    pub remedy: Remedy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Remedy {
    /// A catalogue entry and what it would touch, both found by code.
    Change {
        entry: String,
        targets: Vec<Target>,
        /// The setting may be there on purpose.
        ask_first: bool,
    },
    Steps(Guide),
    Nothing,
}

impl Remedy {
    /// The same entry and targets. After a new look the person may have to be asked for it first, which makes
    /// no other change of it.
    pub(super) fn is_same_change(&self, other: &Self) -> bool {
        let (
            Self::Change { entry, targets, .. },
            Self::Change {
                entry: other_entry,
                targets: other_targets,
                ..
            },
        ) = (self, other)
        else {
            return false;
        };
        entry == other_entry && targets == other_targets
    }
}

/// Whether a check, or a part of one, has said something about the PC. "Empty" does: nothing is there.
pub(super) fn is_read(status: &str) -> bool {
    matches!(status, "data" | "partial" | "empty")
}

/// Longest lists that are kept.
const MOST_ITEMS: usize = 4;
const MOST_LINES: usize = 8;
const MOST_NAME: usize = 60;
const MOST_TEXT: usize = 300;

/// 30 days. A record older than this says little about the PC of today: the drive may be another one by now.
/// The number is a judgement, nobody has measured it.
const OLD_MS: i64 = 30 * 24 * 60 * 60 * 1000;

impl Looked {
    pub fn check(&self) -> Check {
        match self {
            Self::Network(_) => Check::Network,
            Self::Drives(_) => Check::Drives,
            Self::DiskSpace(_) => Check::DiskSpace,
            Self::Memory(_) => Check::Memory,
            Self::Graphics(_) => Check::Graphics,
            Self::HardwareEvents(..) => Check::HardwareEvents,
            Self::Processor(..) => Check::Processor,
            Self::Startup(_) => Check::Startup,
            Self::SystemLog(..) => Check::SystemLog,
            Self::ApplicationLog(..) => Check::ApplicationLog,
        }
    }

    pub fn read(&self) -> Seen {
        let mut seen = Seen {
            check: self.check(),
            status: String::new(),
            facts: Value::Null,
            log: Vec::new(),
            notices: Vec::new(),
            outcome: Outcome::Unread,
        };
        match self {
            Self::Network(facts) => network(facts, &mut seen),
            Self::Drives(answer) => seen.list(answer, drive_parts, drive),
            Self::DiskSpace(answer) => seen.list(answer, |disk| vec![disk.space.status()], disk),
            Self::Memory(answer) => {
                answer.status().clone_into(&mut seen.status);
                if let Some(memory) = answer.data() {
                    memory_use(memory, &mut seen);
                }
            }
            Self::Graphics(answer) => seen.list(answer, |_| Vec::new(), gpu),
            Self::HardwareEvents(answer, now) => seen.events(answer, *now, hardware_record),
            Self::Processor(throttle, plan) => processor(throttle, plan, &mut seen),
            Self::Startup(answer) => startup(answer, &mut seen),
            Self::SystemLog(answer, now) => seen.events(answer, *now, system_record),
            Self::ApplicationLog(answer, now) => seen.events(answer, *now, program_record),
        }
        seen.outcome = self.outcome(&seen);
        seen
    }

    fn outcome(&self, seen: &Seen) -> Outcome {
        let is_open = match self {
            _ if !seen.notices.is_empty() => return Outcome::Noticed,
            Self::HardwareEvents(..) | Self::SystemLog(..) | Self::ApplicationLog(..) => {
                !seen.log.is_empty()
            }
            Self::Startup(_) => false,
            // Every PC has the rest, so an empty answer about it is no answer.
            _ if seen.status == "empty" => return Outcome::Unread,
            Self::Network(facts) => reach(facts) != Reach::Works,
            Self::Drives(answer) => answer
                .data()
                .into_iter()
                .flatten()
                .any(|drive| matches!(drive.health.data(), Some(Health::Asleep))),
            // A card with a problem has a notice, but not one that somebody has switched off.
            Self::Graphics(answer) => {
                let mut cards = answer.data().into_iter().flatten();
                cards.any(|gpu| gpu.problem.is_some())
            }
            Self::Processor(..) => seen.facts["slowed_by_heat_or_power"] != json!(Status::Normal),
            Self::DiskSpace(_) | Self::Memory(_) => false,
        };
        match seen.status.as_str() {
            "data" | "empty" if is_open => Outcome::Open,
            "data" | "empty" => Outcome::Good,
            _ => Outcome::Unread,
        }
    }
}

impl Seen {
    /// Whether the internet works, when this check has said so. Nothing for one that was refused or read in part
    /// without a cause.
    pub fn reach(&self) -> Option<Reach> {
        let reach = Reach::deserialize(&self.facts["internet"]).ok();
        reach.filter(|reach| *reach != Reach::Unknown && self.outcome != Outcome::Unread)
    }

    /// `parts` gives the status of whatever an item could not be read for.
    fn list<T>(
        &mut self,
        answer: &Answer<Vec<T>>,
        parts: fn(&T) -> Vec<&'static str>,
        read: fn(&T, &mut Self) -> Value,
    ) {
        answer.status().clone_into(&mut self.status);
        let items = answer.data().map_or_default(Vec::as_slice);
        self.parts(&items.iter().flat_map(parts).collect::<Vec<_>>());
        // Every item is looked at, also those that are not kept.
        let mut facts: Vec<Value> = items.iter().map(|item| read(item, self)).collect();
        facts.truncate(MOST_ITEMS);
        if !facts.is_empty() {
            self.facts = facts.into();
        }
    }

    /// A list whose items were all refused is no "data": the end would say "nothing found".
    fn parts(&mut self, parts: &[&'static str]) {
        let status = match parts.iter().find(|part| !is_read(part)) {
            Some(refusal) if !parts.iter().any(|part| is_read(part)) => refusal,
            None if !parts.contains(&"partial") => return,
            _ => "partial",
        };
        status.clone_into(&mut self.status);
    }

    fn events(
        &mut self,
        answer: &Answer<Vec<LogEvent>>,
        now: i64,
        notice: fn(&LogEvent) -> Record,
    ) {
        answer.status().clone_into(&mut self.status);
        let groups = fold(answer.data().map_or_default(Vec::as_slice));
        let is_old = |group: &&Folded| now.saturating_sub(group.last.unix_ms) > OLD_MS;
        // Of each name only the first is told, and an old record must not hide a new one.
        let new = groups.iter().filter(|group| !is_old(group));
        for group in new.chain(groups.iter().filter(is_old)) {
            let event = &group.last;
            let recent = !is_old(&group);
            if let Some((name, hardware, sure, guide)) = notice(event) {
                let detail = json!({
                    "source": short(&event.provider, MOST_NAME),
                    "event": event.id,
                    "count": group.count,
                    "unix_ms": event.unix_ms,
                });
                let remedy = Remedy::Steps(guide);
                self.notice(name, detail, hardware && recent, sure && recent, remedy);
            }
        }
        self.log = groups
            .iter()
            .take(MOST_LINES)
            .map(|group| LogLine {
                source: short(&group.last.provider, MOST_NAME),
                id: group.last.id,
                count: group.count,
                unix_ms: group.last.unix_ms,
                text: short(&group.last.message, MOST_TEXT),
            })
            .collect();
    }

    /// The first of each name is enough, but every failing drive needs its backup, and a full disk hides no
    /// other one.
    fn notice(&mut self, name: &str, detail: Value, hardware: bool, sure: bool, remedy: Remedy) {
        let told = |notice: &Notice| {
            let each = matches!(self.check, Check::Drives | Check::DiskSpace);
            notice.name == name && (!each || notice.detail == detail)
        };
        if self.notices.iter().any(told) {
            return;
        }
        self.notices.push(Notice {
            check: self.check,
            name: name.into(),
            detail,
            hardware,
            sure,
            remedy,
        });
    }
}

fn network(facts: &Facts, seen: &mut Seen) {
    let reach = reach(facts);
    let mut findings = diagnose(facts);
    let unread: Vec<Value> = findings
        .iter()
        .filter(|finding| matches!(finding.cause, Cause::Unread { .. }))
        .map(|finding| json!(finding.cause)["data"].take())
        .collect();
    findings.retain(|finding| !matches!(finding.cause, Cause::Unread { .. }));

    // The order in which the guided repair would offer them, then the surer ones.
    let mut offers: Vec<Fix> = Vec::new();
    while let Some(fix) = next(reach, &findings, &offers).and_then(Finding::fix) {
        offers.push(fix.clone());
    }
    findings.sort_by_key(|finding| {
        let offer = finding.fix();
        let place = offers.iter().position(|fix| Some(fix) == offer);
        (
            place.unwrap_or(usize::MAX),
            std::cmp::Reverse(finding.certainty),
        )
    });

    let status = match reach {
        Reach::Unknown => "failed",
        _ if unread.is_empty() => "data",
        _ => "partial",
    };
    status.clone_into(&mut seen.status);
    seen.facts = json!({ "internet": reach });
    if !unread.is_empty() {
        seen.facts["not_read"] = unread.into_iter().take(MOST_ITEMS).collect();
    }
    seen.notices = findings.iter().map(network_notice).collect();
}

fn network_notice(finding: &Finding) -> Notice {
    let mut cause = json!(finding.cause);
    let name = cause["type"].as_str().unwrap_or_default().to_owned();
    let remedy = match &finding.remedy {
        // The one who runs the PC decides, and the model must not even suggest it.
        crate::repair::Remedy::AskFirst(_, Why::Managed | Why::Policy)
        | crate::repair::Remedy::Nothing(Why::Managed | Why::Policy) => {
            Remedy::Steps(Guide::AskAdministrator)
        }
        crate::repair::Remedy::Offer(fix) => change(fix, false),
        crate::repair::Remedy::AskFirst(fix, _) => change(fix, true),
        crate::repair::Remedy::Nothing(_) => {
            network_guide(&finding.cause).map_or(Remedy::Nothing, Remedy::Steps)
        }
    };
    Notice {
        check: Check::Network,
        name,
        detail: cause["data"].take(),
        hardware: false,
        sure: finding.certainty == Certainty::Sure,
        remedy,
    }
}

fn change(fix: &Fix, ask_first: bool) -> Remedy {
    Remedy::Change {
        entry: fix.entry.into(),
        targets: fix.targets.clone(),
        ask_first,
    }
}

fn network_guide(cause: &Cause) -> Option<Guide> {
    match cause {
        Cause::NoLink | Cause::AdapterProblem { .. } => Some(Guide::CheckCable),
        Cause::NoAddress { .. }
        | Cause::SameAddress { .. }
        | Cause::NoGateway { .. }
        | Cause::GatewaySilent { .. }
        | Cause::NoDnsServers { .. } => Some(Guide::RestartRouter),
        Cause::BeyondRouter => Some(Guide::CallProvider),
        Cause::SignInPage => Some(Guide::SignInPage),
        Cause::Certificate {
            fault: CertificateFault::Date,
        } => Some(Guide::SetClock),
        Cause::DnsPolicy { .. } => Some(Guide::AskAdministrator),
        _ => None,
    }
}

fn drive_parts(drive: &Drive) -> Vec<&'static str> {
    match drive.health.data() {
        Some(Health::Sata(health)) => {
            vec![health.predicts_failure.status(), health.attributes.status()]
        }
        _ => vec![drive.health.status()],
    }
}

fn drive(drive: &Drive, seen: &mut Seen) -> Value {
    let name = drive
        .model
        .data()
        .map_or_else(String::new, |model| short(&model.name, MOST_NAME));
    let mut failing = |name: &str, sure| {
        let detail = json!({ "drive": name });
        let notice = if sure { "drive_failing" } else { "drive_worn" };
        seen.notice(
            notice,
            detail,
            true,
            sure,
            Remedy::Steps(Guide::BackUpDrive),
        );
    };
    let health = match &drive.health {
        Answer::Data(health) | Answer::Partial(health) => health,
        other => return json!({ "drive": name, "health": other.status() }),
    };
    match health {
        Health::Nvme(health) => {
            // Heat passes. The other warnings do not.
            let warned = |warning: &NvmeWarning| *warning != NvmeWarning::Temperature;
            if health.warnings.iter().any(warned)
                || health.spare_percent < health.spare_threshold_percent
            {
                failing(&name, true);
            } else if health.media_errors > 0 || health.used_percent >= 100 {
                failing(&name, false);
            }
            json!({
                "drive": name,
                "warnings": health.warnings,
                "celsius": health.celsius,
                "spare_percent": health.spare_percent,
                "used_percent": health.used_percent,
                "media_errors": health.media_errors,
            })
        }
        Health::Sata(health) => {
            let attributes = health.attributes.data().map(Vec::as_slice);
            // 5, 197 and 198 count bad sectors. The upper bytes of some vendors mean something else.
            let bad: u64 = attributes
                .unwrap_or_default()
                .iter()
                .filter(|attribute| matches!(attribute.id, 5 | 197 | 198))
                .map(|attribute| attribute.raw & 0xFFFF_FFFF)
                .sum();
            let predicted = health.predicts_failure.data().copied();
            if predicted == Some(true) {
                failing(&name, true);
            } else if bad > 0 {
                failing(&name, false);
            }
            json!({
                "drive": name,
                "predicts_failure": predicted,
                "bad_sectors": attributes.map(|_| bad),
            })
        }
        Health::Asleep => json!({ "drive": name, "health": "asleep" }),
    }
}

fn gib(bytes: u64) -> u64 {
    bytes >> 30
}

fn disk(disk: &Disk, seen: &mut Seen) -> Value {
    let root = short(&disk.root, MOST_NAME);
    let Some(space) = disk.space.data() else {
        return json!({ "disk": root, "space": disk.space.status() });
    };
    let facts = json!({
        "disk": root,
        "windows": disk.system,
        "free_gib": gib(space.free_bytes),
        "total_gib": gib(space.total_bytes),
    });
    // An update of Windows needs several gigabytes, and a drive that is nearly full gets slow. On a large one
    // a twentieth is more than either needs.
    let least = if disk.system {
        (space.total_bytes / 20).clamp(5 << 30, 20 << 30)
    } else {
        // An empty stick or service partition may hold less than that in all.
        (space.total_bytes / 20).min(1 << 30)
    };
    if space.free_bytes < least {
        let remedy = Remedy::Steps(Guide::FreeDiskSpace);
        // Windows itself does not suffer from another full disk, so that one explains less.
        seen.notice("disk_full", facts.clone(), false, disk.system, remedy);
    }
    facts
}

fn memory_use(memory: &Memory, seen: &mut Seen) {
    seen.facts = json!({
        "free_mib": memory.free_bytes >> 20,
        "total_mib": memory.total_bytes >> 20,
    });
    if memory.free_bytes < memory.total_bytes / 10 {
        let remedy = Remedy::Steps(Guide::ClosePrograms);
        seen.notice("memory_full", seen.facts.clone(), false, true, remedy);
    }
}

fn gpu(gpu: &Gpu, seen: &mut Seen) -> Value {
    let facts = json!({
        "card": short(&gpu.name, MOST_NAME),
        "driver": gpu.driver_version.as_deref().map(|version| short(version, MOST_NAME)),
        "problem_code": gpu.problem,
        "basic_driver": gpu.basic_driver,
    });
    let remedy = Remedy::Steps(Guide::ReinstallGraphicsDriver);
    match gpu.problem {
        // CM_PROB_DISABLED: somebody has switched the card off. No driver is at fault.
        Some(22) => {}
        Some(_) => seen.notice("graphics_problem", facts.clone(), false, true, remedy),
        None if gpu.basic_driver => {
            seen.notice("graphics_basic_driver", facts.clone(), false, true, remedy);
        }
        None => {}
    }
    facts
}

/// Name, hardware, sure, steps.
type Record = Option<(&'static str, bool, bool, Guide)>;

fn hardware_record(event: &LogEvent) -> Record {
    let driver = Guide::ReinstallGraphicsDriver;
    Some(match hardware_event(&event.provider, event.id)? {
        HardwareEvent::Fatal => ("hardware_fault", true, true, Guide::TakeToService),
        // The hardware has repaired it itself. A few of them are normal.
        HardwareEvent::Corrected => return None,
        HardwareEvent::DisplayRecovered | HardwareEvent::DisplayBlockedProgram => {
            ("graphics_reset", false, false, driver)
        }
        HardwareEvent::DisplayDisabled | HardwareEvent::DisplayFallback => {
            ("graphics_driver_failed", false, true, driver)
        }
    })
}

fn system_record(event: &LogEvent) -> Record {
    match (event.provider.as_str(), event.id) {
        // A bad block, and a drive that predicts its own failure.
        ("disk", 7 | 52) => Some(("drive_failing", true, true, Guide::BackUpDrive)),
        // Retries and lost requests: the drive, its cable or its driver.
        ("disk", 11 | 51 | 153 | 154) | ("storahci" | "stornvme", 11 | 129) => {
            Some(("drive_errors", true, false, Guide::BackUpDrive))
        }
        _ => None,
    }
}

fn program_record(event: &LogEvent) -> Record {
    match (event.provider.as_str(), event.id) {
        ("Application Error", 1000) | ("Application Hang", 1002) | (".NET Runtime", 1026) => {
            Some(("program_crash", false, false, Guide::ReinstallProgram))
        }
        _ => None,
    }
}

fn processor(throttle: &Answer<ThrottleFacts>, plan: &Answer<PowerPlan>, seen: &mut Seen) {
    throttle.status().clone_into(&mut seen.status);
    let by_plan = plan.data().and_then(|plan| plan.kind);
    let Some(read) = throttle.data() else {
        // The plan alone can explain a slow PC.
        if by_plan == Some(PlanKind::PowerSaver) {
            "partial".clone_into(&mut seen.status);
            seen.facts = json!({ "saving_mode": true });
            let remedy = Remedy::Steps(Guide::ChangePowerMode);
            seen.notice("saving_mode", seen.facts.clone(), false, true, remedy);
        }
        return;
    };
    let zones = read.zones.data().map_or_default(Vec::as_slice);
    let celsius = zones.iter().filter_map(|zone| zone.celsius).max();
    let hot = zones
        .iter()
        .any(|zone| zone.reason == Some(ThrottleReason::Heat));
    let limited = read.limit_flags.data().map(|&flags| flags != 0);
    let by_mode = read.mode.data();
    let saving = matches!(
        by_mode,
        Some(PowerMode::BatterySaver | PowerMode::BetterBattery)
    ) || by_plan == Some(PlanKind::PowerSaver);
    let saving_known = (by_plan.is_some() || by_mode.is_some()).then_some(saving);
    let verdict = hardware::throttling(&hardware::ThrottleFacts {
        saving_plan: saving_known,
        load_percent: read
            .load_percent
            .data()
            .and_then(|&load| u8::try_from(load).ok()),
        // Only the ratio counts, and the counter gives just that.
        mhz: read.clock_percent.data().copied(),
        base_mhz: Some(100),
        throttle_flag: if hot { Some(true) } else { limited },
        temperature_c: celsius.and_then(|celsius| i16::try_from(celsius).ok()),
    });
    seen.facts = json!({
        "load_percent": read.load_percent.data(),
        "clock_percent_of_base": read.clock_percent.data(),
        "celsius": celsius,
        "saving_mode": saving_known,
        "slowed_by_heat_or_power": verdict.status,
    });
    seen.parts(&[
        read.load_percent.status(),
        read.clock_percent.status(),
        read.limit_flags.status(),
        read.zones.status(),
    ]);
    let facts = seen.facts.clone();
    if matches!(verdict.status, Status::Confirmed | Status::Suspected) {
        let heat = hot || celsius.is_some_and(|celsius| celsius >= i32::from(hardware::HOT_C));
        if heat {
            let sure = verdict.status == Status::Confirmed;
            let remedy = Remedy::Steps(Guide::CleanCooling);
            seen.notice("throttling", facts, true, sure, remedy);
        } else {
            // A power limit holds back a cool processor too, and a clean fan changes nothing about that.
            seen.notice("throttling", facts, false, false, Remedy::Nothing);
        }
    } else if saving {
        // The mode says this much without any counter.
        if !is_read(&seen.status) {
            "partial".clone_into(&mut seen.status);
        }
        let remedy = Remedy::Steps(Guide::ChangePowerMode);
        seen.notice("saving_mode", facts, false, true, remedy);
    }
}

/// More than this and the first minutes after signing in are slow on any drive. A judgement: nobody has
/// measured it.
const MANY_PROGRAMS: usize = 15;

fn startup(answer: &Answer<Vec<StartupSource>>, seen: &mut Seen) {
    answer.status().clone_into(&mut seen.status);
    let Some(sources) = answer.data() else {
        return;
    };
    let entries = || {
        let lists = sources.iter().filter_map(|source| source.entries.data());
        lists.flatten().filter(|entry| entry.disabled != Some(true))
    };
    let names: Vec<String> = entries()
        .take(MOST_LINES)
        .map(|entry| short(&entry.name, MOST_NAME))
        .collect();
    let refused = sources
        .iter()
        .filter(|source| source.entries.data().is_none() && source.entries != Answer::Empty)
        .count();
    let count = entries().count();
    let parts = sources.iter().map(|source| source.entries.status());
    seen.parts(&parts.collect::<Vec<_>>());
    seen.facts = json!({ "programs": count, "names": names, "places_not_read": refused });
    if let Some(hidden) = entries().find(|entry| entry.hidden) {
        let detail = json!({ "name": short(&hidden.name, MOST_NAME) });
        let remedy = Remedy::Steps(Guide::ScanForMalware);
        seen.notice("hidden_startup_entry", detail, false, false, remedy);
    }
    if count > MANY_PROGRAMS {
        let remedy = Remedy::Steps(Guide::TrimStartup);
        let detail = json!({ "programs": count });
        seen.notice("many_startup_programs", detail, false, true, remedy);
    }
}
