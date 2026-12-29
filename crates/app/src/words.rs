//! The words for what the repair and the probes say. The keys are chosen here, the texts are in
//! `lang/window.*.txt`.

use std::net::IpAddr;

use mend_core::{
    agent::{
        look::{Check, Guide, Notice, Outcome, Remedy as NoticeRemedy},
        session::{EngineFault, Why as Over},
    },
    catalogue::{self, Entry},
    contract::{
        EntryId, Fault, InEffect, IpFamily, Language, Precondition, Reason, Target, UndoStop, Value,
    },
    journal::State,
    probe::{
        network::{CertificateFault, Origin},
        passport::{PlanKind, PowerPlan},
    },
    repair::{Cause, Finding, Helped, Part, Remedy, Why},
};
use mend_win::{
    model::Fault as ModelFault,
    repair::{Open, Trouble},
};

/// Its cause does not touch the browser, so some texts of the others would claim too much.
pub const SERVICES: &str = "winhttp_proxy_off";

/// Names a text for every variant. A new variant does not compile without a key here, and a key without a
/// text in both languages fails a test.
macro_rules! keys {
    ($(#[$doc:meta])* $name:ident($type:ty) in $all:ident { $($pattern:pat => $key:literal,)* }) => {
        $(#[$doc])*
        fn $name(of: $type) -> &'static str {
            match of {
                $($pattern => $key,)*
            }
        }

        #[cfg(test)]
        pub const $all: &[&str] = &[$($key),*];
    };
}

keys! { cause((&Cause, Option<Origin>)) in CAUSES {
    (Cause::Unread { .. }, _) => "cause.unread",
    (Cause::NoLink, _) => "cause.no_link",
    (Cause::AdapterProblem { code: 22, .. }, _) => "cause.adapter_off",
    (Cause::AdapterProblem { .. }, _) => "cause.adapter_problem",
    (Cause::NoAddress { .. }, _) => "cause.no_address",
    (Cause::SameAddress { .. }, _) => "cause.same_address",
    (Cause::NoGateway { .. }, _) => "cause.no_gateway",
    (Cause::GatewaySilent { .. }, _) => "cause.gateway_silent",
    (Cause::NoDnsServers { .. }, _) => "cause.no_dns_servers",
    (Cause::DnsServers { .. }, Some(Origin::Leftover)) => "cause.dns_leftover",
    (Cause::DnsServers { .. }, _) => "cause.dns_servers",
    (Cause::DnsPolicy { .. }, _) => "cause.dns_policy",
    (Cause::HostsLines { .. }, _) => "cause.hosts_lines",
    (Cause::SignInPage, _) => "cause.sign_in_page",
    (Cause::Certificate { fault: CertificateFault::Date }, _) => "cause.certificate_date",
    (Cause::Certificate { .. }, _) => "cause.certificate",
    (Cause::Proxy { status: Some(407), .. }, _) => "cause.proxy_password",
    (Cause::Proxy { .. }, Some(Origin::Leftover)) => "cause.proxy_leftover",
    (Cause::Proxy { .. }, _) => "cause.proxy",
    (Cause::ProxyScript { .. }, _) => "cause.proxy_script",
    (Cause::ProxySearch, _) => "cause.proxy_search",
    (Cause::ServiceProxy { .. }, Some(Origin::Leftover)) => "cause.service_leftover",
    (Cause::ServiceProxy { .. }, _) => "cause.service_proxy",
    (Cause::Tunnel { up: true, .. }, _) => "cause.tunnel_up",
    (Cause::Tunnel { up: false, .. }, _) => "cause.tunnel_down",
    (Cause::DnsCache, _) => "cause.dns_cache",
    (Cause::Adapter { .. }, _) => "cause.adapter",
    (Cause::Winsock, _) => "cause.winsock",
    (Cause::BeyondRouter, _) => "cause.beyond_router",
} }

keys! { part(Part) in PARTS {
    Part::Link => "part.link",
    Part::Addresses => "part.addresses",
    Part::Gateways => "part.gateways",
    Part::SystemDns => "part.system_dns",
    Part::OtherDns => "part.other_dns",
    Part::Https => "part.https",
    Part::Direct => "part.direct",
    Part::Connectivity => "part.connectivity",
    Part::Proxy => "part.proxy",
    Part::Dns => "part.dns",
    Part::Tunnels => "part.tunnels",
    Part::Hosts => "part.hosts",
    Part::Management => "part.management",
} }

keys! { why(Why) in WHYS {
    Why::NoEntry => "why.no_entry",
    Why::OnPurpose => "why.on_purpose",
    Why::MayBeOnPurpose => "why.may_be_on_purpose",
    Why::Unlikely => "why.unlikely",
    Why::Policy => "why.policy",
    Why::Managed => "why.managed",
    Why::ManagementUnread => "why.management_unread",
    Why::Unread => "why.unread",
} }

keys! { helped_key(Helped) in HELPED {
    Helped::Back => "helped.back",
    Helped::Fixed => "helped.fixed",
    Helped::NoHelp => "helped.no_help",
    Helped::Unknown => "helped.unknown",
} }

keys! { state_key(State) in STATES {
    State::Prepared => "state.prepared",
    State::Applied => "state.applied",
    State::NotApplied => "state.not_applied",
    State::Unclear => "state.unclear",
    State::Verified => "state.verified",
    State::NotVerified => "state.not_verified",
    State::NeedsRestart => "state.needs_restart",
    State::UndoPrepared => "state.undo_prepared",
    State::Undone => "state.undone",
} }

keys! { fault_key(Fault) in FAULTS {
    Fault::AccessDenied => "fault.access_denied",
    Fault::Gone => "fault.gone",
    Fault::Timeout => "fault.timeout",
    Fault::Command(_) => "fault.command",
    Fault::Unsupported => "fault.unsupported",
    Fault::Os(_) => "fault.os",
} }

keys! { reason_key(&Reason) in REASONS {
    Reason::EmptyPlan => "reason.empty_plan",
    Reason::UnknownEntry => "reason.unknown_entry",
    Reason::WrongScope => "reason.wrong_scope",
    Reason::StaleToken => "reason.stale_token",
    Reason::UnexpectedToken => "reason.unexpected_token",
    Reason::ValueNotPermitted => "reason.value_not_permitted",
    Reason::AlreadySet => "reason.already_set",
    Reason::WouldLoseSettings => "reason.would_lose_settings",
    Reason::SameTargetTwice => "reason.same_target_twice",
    Reason::NotMet(Precondition::AddressIsAutomatic) => "reason.address_by_hand",
    Reason::NotMet(Precondition::ProxyIsPerUser) => "reason.proxy_by_policy",
    Reason::NotMet(Precondition::HostsIsWritable) => "reason.hosts_read_only",
    Reason::Changed => "reason.changed",
    Reason::StillRunning => "reason.still_running",
    Reason::Unreadable(_) => "reason.unreadable",
} }

keys! {
/// The title and the text of a trouble. The text of some comes from what is inside them.
trouble_key(&Trouble) in TROUBLES {
    Trouble::ElevationDeclined => "trouble.declined.title trouble.elevation_declined",
    Trouble::UndoDeclined => "trouble.undo_declined.title trouble.undo_declined",
    Trouble::Declined => "trouble.declined.title trouble.declined",
    Trouble::Refused(_) => "trouble.refused.title",
    Trouble::NoWorker(_) => "trouble.worker.title trouble.no_worker",
    Trouble::WorkerLost => "trouble.worker_lost.title trouble.worker_lost",
    Trouble::Busy => "trouble.busy.title trouble.busy",
    Trouble::FolderHeld => "trouble.worker.title trouble.folder_held",
    Trouble::OtherVersion => "trouble.worker.title trouble.other_version",
    Trouble::RecordLost { .. } => "trouble.journal.title trouble.record_lost",
    Trouble::JournalDamaged { .. } => "trouble.journal.title trouble.journal_damaged",
    Trouble::JournalNewer { .. } => "trouble.journal_newer.title trouble.journal_newer",
    Trouble::JournalWrite => "trouble.declined.title trouble.journal_write",
    Trouble::NotRecorded { .. } => "trouble.not_recorded.title trouble.not_recorded",
    Trouble::UndoStopped { .. } => "trouble.undo_stopped.title",
    Trouble::RestartFirst => "end.restart.title end.restart",
    Trouble::MayBeUnfinished(_) => "trouble.may_be_unfinished.title trouble.may_be_unfinished",
    Trouble::RestartDone(_) => "trouble.restart_done.title trouble.restart_done",
    Trouble::ListNotSaved => "trouble.list_not_saved.title trouble.list_not_saved",
} }

keys! { open_key(&Open) in OPENS {
    Open::Asks(Value::AdapterDown) => "unfinished.adapter",
    Open::Asks(Value::Extended) => "unfinished.hosts",
    Open::Asks(_) => "unfinished.setting",
    Open::Fault(_) => "unfinished.fault",
} }

keys! { plan_key(Option<PlanKind>) in PLANS {
    Some(PlanKind::PowerSaver) => "pc.power_saver",
    Some(PlanKind::Balanced) => "pc.balanced",
    Some(PlanKind::HighPerformance) => "pc.high_performance",
    None => "pc.power_other",
} }

keys! {
/// Why a question ends without an advice. Each has a title too.
over(Over) in OVERS {
    Over::ComplaintUnclear => "over.unclear",
    Over::NothingFound => "over.nothing",
    Over::NothingRead => "over.unread",
    Over::NoModel => "over.no_model",
    Over::TooManySteps | Over::BadArgumentsTwice | Over::SameErrorTwice | Over::ThreeFailures => "over.lost",
} }

keys! { absent(EngineFault) in ABSENTS {
    EngineFault::TooLittleMemory => "absent.memory",
    EngineFault::NotStarted => "absent.start",
    EngineFault::Died
        | EngineFault::Silent
        | EngineFault::Garbled
        | EngineFault::Refused(_)
        | EngineFault::Busy
        | EngineFault::Stopped => "absent.failed",
} }

keys! { model_fault(&ModelFault) in MODEL_FAULTS {
    ModelFault::Stopped => "model.fault.stopped",
    ModelFault::Network(_) => "model.fault.network",
    ModelFault::Refused(_) => "model.fault.refused",
    ModelFault::WrongFile => "model.fault.wrong",
    ModelFault::DiskFull => "model.fault.full",
    ModelFault::Disk(_) => "model.fault.disk",
} }

/// The texts in one language.
#[derive(Clone, Copy)]
pub struct Words(pub Language);

impl Words {
    /// The text of `key`, with `words` in the places `{0}`, `{1}` and so on.
    pub fn say(self, key: &str, words: &[&str]) -> String {
        let mut text = String::new();
        let mut parts = self.find(key).unwrap_or(key).split('{');
        text.push_str(parts.next().unwrap_or_default());
        for part in parts {
            let (number, rest) = part.split_once('}').unwrap_or_default();
            let word = number.parse().ok().and_then(|n: usize| words.get(n));
            text.push_str(&plain(word.unwrap_or(&"?")));
            text.push_str(rest);
        }
        text
    }

    pub fn get(self, key: &str) -> String {
        self.say(key, &[])
    }

    /// Puts a text of our own into another. `say` would cut it.
    pub fn around(self, key: &str, inner: &str) -> String {
        self.find(key).unwrap_or(key).replace("{0}", inner)
    }

    pub fn find(self, key: &str) -> Option<&'static str> {
        lines(self.0).find_map(|(known, text)| (known == key).then_some(text))
    }

    /// The title of a finding, and what it means for the person.
    pub fn finding(self, finding: &Finding) -> (String, String) {
        let key = cause((&finding.cause, finding.origin));
        let words = match &finding.cause {
            Cause::Unread {
                part: which,
                status,
            } => vec![
                self.get(part(*which)),
                self.get(&format!("answer.{status}")),
            ],
            Cause::AdapterProblem { adapter, code } => vec![adapter.clone(), code.to_string()],
            Cause::NoAddress { adapter }
            | Cause::NoGateway { adapter }
            | Cause::NoDnsServers { adapter }
            | Cause::Adapter { adapter } => vec![adapter.clone()],
            Cause::SameAddress { adapter, ip } | Cause::GatewaySilent { adapter, ip } => {
                vec![adapter.clone(), ip.to_string()]
            }
            Cause::DnsServers { adapter, servers } => vec![adapter.clone(), list(servers)],
            Cause::DnsPolicy { servers } => vec![servers.clone()],
            Cause::HostsLines { site, .. } => vec![(*site).into()],
            Cause::Proxy { server, .. } | Cause::ServiceProxy { server } => vec![server.clone()],
            Cause::ProxyScript { address } => vec![address.clone()],
            Cause::Tunnel {
                adapter,
                description,
                ..
            } => vec![adapter.clone(), description.clone()],
            Cause::NoLink
            | Cause::SignInPage
            | Cause::Certificate { .. }
            | Cause::ProxySearch
            | Cause::DnsCache
            | Cause::Winsock
            | Cause::BeyondRouter => Vec::new(),
        };
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        (self.get(&format!("{key}.title")), self.say(key, &words))
    }

    /// Why a finding is not offered by itself. Nothing for one that is.
    pub fn why(self, remedy: &Remedy) -> Option<String> {
        match remedy {
            Remedy::Offer(_) => None,
            // These two are no settings. What speaks against them is a VPN (`diagnose` in the core).
            Remedy::AskFirst(fix, Why::MayBeOnPurpose)
                if ["adapter_restart", "winsock_reset"].contains(&fix.entry) =>
            {
                Some(self.get("why.beside_vpn"))
            }
            Remedy::AskFirst(_, reason) | Remedy::Nothing(reason) => Some(self.get(why(*reason))),
        }
    }

    /// What an entry has done, also one that this version no longer knows.
    pub fn done(self, entry: &str) -> String {
        self.find(&format!("entry.{entry}.done"))
            .map_or_else(|| self.get("entry.other.done"), Into::into)
    }

    /// Changes that were made, in the middle of a sentence, each with what tells it from others of its kind.
    pub fn made(self, changes: &[InEffect]) -> String {
        let Some(first) = changes.first() else {
            return String::new();
        };
        let done = lower(&self.done(&first.entry.0));
        let place = match &first.target {
            Target::HostsLine { line } => {
                self.say("place.line", &[&(u64::from(*line) + 1).to_string()])
            }
            Target::Adapter { adapter } => plain(adapter),
            Target::AdapterDns { adapter, family } => match family {
                IpFamily::V4 => plain(adapter),
                IpFamily::V6 => format!("{}, IPv6", plain(adapter)),
            },
            _ => String::new(),
        };
        let mut made = if place.is_empty() {
            done
        } else {
            format!("{done} ({place})")
        };
        if changes.len() > 1 {
            made.push(' ');
            made.push_str(&self.say("pc.more", &[&(changes.len() - 1).to_string()]));
        }
        made
    }

    /// The setting that a change is about, or the change itself where there is no setting.
    pub fn subject(self, one: &InEffect) -> String {
        let setting = self.setting(&one.target);
        if setting.is_empty() {
            return self.title(&one.entry);
        }
        setting
    }

    /// What an entry does, also one that this version no longer knows.
    fn title(self, entry: &EntryId) -> String {
        self.find(&format!("entry.{}.title", entry.0))
            .map_or_else(|| self.get("entry.other.done"), Into::into)
    }

    /// The sites open after the restart that a change has waited for.
    pub fn restarted_and_works(self, entries: &[EntryId]) -> (String, String) {
        let done = sentence(entries, |entry| self.done(&entry.0));
        let done = if done.is_empty() {
            done
        } else {
            format!(" ({done})")
        };
        (
            self.get("end.works.title"),
            self.around("trouble.restart_done.works", &done),
        )
    }

    pub fn entry(self, entry: &Entry, what: &str) -> String {
        self.get(&format!("entry.{}.{what}", entry.id))
    }

    pub fn helped(self, helped: Helped, entry: &str) -> String {
        // The check sees that the setting is gone and that sites open. The services themselves it does not try.
        if helped == Helped::Back && entry == SERVICES {
            return self.get("helped.services");
        }
        self.say(helped_key(helped), &[&lower(&self.done(entry))])
    }

    pub fn state(self, state: State) -> String {
        self.get(state_key(state))
    }

    pub fn fault(self, fault: Fault) -> String {
        let code = match fault {
            Fault::Command(code) | Fault::Os(code) => code.to_string(),
            _ => String::new(),
        };
        self.say(fault_key(fault), &[&code])
    }

    pub fn trouble(self, trouble: &Trouble) -> (String, String) {
        let keys = trouble_key(trouble);
        let (title, text) = keys.split_once(' ').unwrap_or((keys, ""));
        let text = match trouble {
            Trouble::Refused(Reason::Unreadable(fault)) => {
                self.around("reason.unreadable", &self.fault(*fault))
            }
            Trouble::Refused(reason) => self.get(reason_key(reason)),
            Trouble::UndoStopped { why, .. } => match why {
                UndoStop::Present(_) => self.get("undo_stop.present"),
                UndoStop::Fault(fault) => self.fault(*fault),
                UndoStop::JournalWrite => self.get("undo_stop.journal"),
                UndoStop::NotRecorded(state) => self.not_recorded(*state),
            },
            Trouble::NotRecorded { state, .. } => self.not_recorded(*state),
            Trouble::RecordLost { line }
            | Trouble::JournalDamaged { line }
            | Trouble::JournalNewer { line } => {
                // People count lines from 1.
                self.say(text, &[&(u64::from(*line) + 1).to_string()])
            }
            Trouble::NoWorker(code) => {
                let code = code.map_or_default(|code| format!(" ({code})"));
                self.around(text, &code)
            }
            Trouble::MayBeUnfinished(entries) if !entries.is_empty() => self.around(
                "trouble.may_be_unfinished.named",
                &sentence(entries, |entry| self.title(entry)),
            ),
            Trouble::RestartDone(entries) if !entries.is_empty() => self.around(
                "trouble.restart_done.named",
                &sentence(entries, |entry| self.done(&entry.0)),
            ),
            _ => self.get(text),
        };
        (self.get(title), text)
    }

    fn not_recorded(self, state: State) -> String {
        self.around("trouble.not_recorded", &self.state(state))
    }

    /// The button that finishes a change that was cut short.
    pub fn finish(self, why: &Open) -> String {
        self.get(match why {
            Open::Asks(Value::AdapterDown) => "button.switch_on",
            Open::Asks(_) => "button.undo_back",
            Open::Fault(_) => "button.finish",
        })
    }

    pub fn unfinished(self, why: &Open) -> String {
        let fault = match why {
            Open::Fault(fault) => self.fault(*fault),
            Open::Asks(_) => String::new(),
        };
        self.around(open_key(why), &fault)
    }

    /// Why there is no advice: title and text.
    pub fn over(self, why: Over) -> (String, String) {
        let key = over(why);
        (self.get(&format!("{key}.title")), self.get(key))
    }

    pub fn absent(self, fault: EngineFault) -> String {
        self.get(absent(fault))
    }

    pub fn model_fault(self, fault: &ModelFault) -> String {
        let code = match fault {
            ModelFault::Network(code) => code.to_string(),
            ModelFault::Refused(status) => status.to_string(),
            ModelFault::Disk(error) => {
                let code = error.raw_os_error();
                code.map_or_default(|code| format!(" ({code})"))
            }
            _ => String::new(),
        };
        self.around(model_fault(fault), &code)
    }

    /// What a check looks at, in the middle of a sentence.
    pub fn look(self, check: Check) -> String {
        self.get(&format!("look.{}", check.id()))
    }

    /// A check and what it has brought, in one line. `status` is that of `Answer`.
    pub fn result(
        self,
        check: Check,
        outcome: Outcome,
        status: &str,
        notices: &[Notice],
    ) -> String {
        let id = check.id();
        let unread = || {
            let why = lower(&self.get(&format!("answer.{status}")));
            why.trim_end_matches('.').to_owned()
        };
        let result = match outcome {
            Outcome::Good => self.get(&format!("check.{id}.good")),
            Outcome::Open => self.get(&format!("check.{id}.open")),
            Outcome::Unread => unread(),
            Outcome::Noticed => {
                let mut found = Vec::new();
                for text in notices.iter().map(|notice| self.brief(notice)) {
                    if !found.contains(&text) {
                        found.push(text);
                    }
                }
                // One break of the way brings the others with it, and the first is the one to repair.
                if check == Check::Network {
                    found.truncate(1);
                }
                if status == "partial" {
                    found.push(unread());
                }
                found.join("; ")
            }
        };
        format!("{}: {result}", self.get(&format!("check.{id}")))
    }

    /// What code has noticed, for the line of its check.
    fn brief(self, notice: &Notice) -> String {
        if notice.check == Check::Network {
            let title = self.cause_title(notice);
            return title.map_or_else(|| self.get("brief.other"), lower);
        }
        let key = match &*notice.name {
            // Something else than heat holds it back.
            "throttling" if !notice.hardware => "brief.slowed".into(),
            name => format!("brief.{name}"),
        };
        self.find(&key)
            .map_or_else(|| self.get("brief.other"), Into::into)
    }

    /// Of a notice of the network. Its name is that of `Cause`, and two of those have more than one title, see
    /// `cause`.
    fn cause_title(self, notice: &Notice) -> Option<&'static str> {
        let name = match &*notice.name {
            "certificate" if notice.remedy == NoticeRemedy::Steps(Guide::SetClock) => {
                "certificate_date"
            }
            "tunnel" if notice.detail["up"] == true => "tunnel_up",
            "tunnel" => "tunnel_down",
            name => name,
        };
        self.find(&format!("cause.{name}.title"))
    }

    /// What code has noticed, as a sentence.
    pub fn notice(self, notice: &Notice) -> String {
        if notice.check == Check::Network {
            let title = self.cause_title(notice);
            return title.map_or_else(|| self.get("seen.other"), |title| format!("{title}."));
        }
        let detail = &notice.detail;
        let name = ["drive", "disk", "card", "name", "programs"]
            .iter()
            .find_map(|key| detail.get(key));
        let name = name.map_or_default(|name| {
            let name = name.as_str().map_or_else(|| name.to_string(), clean);
            if name.is_empty() {
                name
            } else {
                format!(" ({name})")
            }
        });
        let key = format!("seen.{}", notice.name);
        let known = self.find(&key).map_or("seen.other", |_| &key);
        self.around(known, &name)
    }

    /// What cannot wait for the steps of another answer. Heat has nothing like that: the PC slows down or turns itself
    /// off, and no file is lost.
    pub fn first_step(self, notice: &Notice) -> Option<String> {
        match notice.remedy {
            NoticeRemedy::Steps(guide @ (Guide::BackUpDrive | Guide::TakeToService)) => {
                Some(self.get(&format!("guide.{}.1", guide.id())))
            }
            _ => None,
        }
    }

    /// The steps of a guide. A command in them comes from the list of the core.
    pub fn guide(self, guide: Guide) -> Vec<String> {
        let command = guide.command().unwrap_or_default();
        let steps = (1..).map_while(|step| {
            let key = format!("guide.{}.{step}", guide.id());
            self.find(&key).map(|text| text.replace("{0}", command))
        });
        steps.collect()
    }

    /// `form` is empty or ".brief", for the row above a conversation.
    pub fn power(self, plan: &PowerPlan, form: &str) -> String {
        let key = || self.get(&format!("{}{form}", plan_key(plan.kind)));
        plan.name.as_deref().map_or_else(key, plain)
    }

    /// What a target is called. An adapter has its name here, not its GUID.
    pub fn setting(self, target: &Target) -> String {
        let is_of = |entry| {
            let entry = catalogue::find(entry);
            entry.and_then(|entry| entry.target.fixed()).as_ref() == Some(target)
        };
        match target {
            _ if is_of("user_proxy_script_off") => self.get("swap.script"),
            _ if is_of("user_proxy_off") => self.get("swap.proxy"),
            // From another version, or from a damaged list.
            Target::RegistryValue { .. } => self.get("swap.other"),
            Target::HostsLine { line } => {
                self.say("swap.hosts", &[&(u64::from(*line) + 1).to_string()])
            }
            Target::AdapterDns { adapter, family } => {
                let key = match family {
                    IpFamily::V4 => "swap.dns_v4",
                    IpFamily::V6 => "swap.dns_v6",
                };
                self.around(key, &clean(adapter))
            }
            Target::WinHttpProxy => self.get("swap.services"),
            Target::Adapter { adapter } => clean(adapter),
            // There is one of each, and the action says which.
            Target::DnsCache | Target::WinsockCatalog => String::new(),
        }
    }

    pub fn cores(self, count: u32) -> String {
        let form = match (self.0, count % 10, count % 100) {
            (Language::En, ..) if count == 1 => "one",
            (Language::Ru, 1, tens) if tens != 11 => "one",
            (Language::Ru, 2..=4, tens) if !(12..=14).contains(&tens) => "few",
            _ => "many",
        };
        self.say(&format!("pc.cores.{form}"), &[&count.to_string()])
    }

    /// Gigabytes as Explorer counts them, with one digit after the point below 100.
    pub fn gigabytes(self, bytes: u64) -> String {
        const MEGABYTE: u64 = 1 << 20;
        let tenths = (bytes / MEGABYTE * 10 + 512) / 1024;
        let (whole, tenth) = (tenths / 10, tenths % 10);
        if whole >= 100 || tenth == 0 {
            return whole.to_string();
        }
        let point = match self.0 {
            Language::En => '.',
            Language::Ru => ',',
        };
        format!("{whole}{point}{tenth}")
    }
}

/// As the progress of a download is counted.
pub fn megabytes(bytes: u64) -> String {
    (bytes >> 20).to_string()
}

pub fn lines(language: Language) -> impl Iterator<Item = (&'static str, &'static str)> {
    let texts = match language {
        Language::En => include_str!("../lang/window.en.txt"),
        Language::Ru => include_str!("../lang/window.ru.txt"),
    };
    texts.lines().filter_map(|line| line.split_once('|'))
}

/// The start of one of our texts in the middle of a sentence. Names keep their capital.
pub fn lower(text: &str) -> String {
    if ["DNS", "OxiMend", "Windows"]
        .iter()
        .any(|name| text.starts_with(name))
    {
        return text.into();
    }
    let mut rest = text.chars();
    let first = rest.next().into_iter().flat_map(char::to_lowercase);
    first.chain(rest).collect()
}

/// The model of a graphics card without its maker. A name without a number is nothing without the maker.
pub fn card_model(name: &str) -> String {
    const MAKERS: [&str; 6] = [
        "AMD",
        "GeForce",
        "Intel(R)",
        "NVIDIA",
        "Radeon",
        "Radeon(TM)",
    ];
    let model: Vec<_> = name
        .split(' ')
        .filter(|word| !MAKERS.contains(word))
        .collect();
    let model = model.join(" ");
    if model.contains(|c: char| c.is_ascii_digit()) {
        model
    } else {
        name.into()
    }
}

/// Entries in the middle of a sentence, by one of their texts.
fn sentence(entries: &[EntryId], text: impl Fn(&EntryId) -> String) -> String {
    let texts: Vec<_> = entries.iter().map(|entry| lower(&text(entry))).collect();
    texts.join("; ")
}

/// What a text is about, then the text.
pub fn about(subject: &str, text: &str) -> String {
    if subject.is_empty() {
        return text.into();
    }
    format!("{subject}: {}", lower(text))
}

fn list(servers: &[IpAddr]) -> String {
    let servers: Vec<String> = servers.iter().map(ToString::to_string).collect();
    servers.join(", ")
}

/// One short line without characters that hide or reorder text: a value may come from malware. The question
/// of the worker does the same (`change::text` in `mend-win`).
pub fn plain(word: &str) -> String {
    const LONGEST: usize = 100;
    let word = word.trim();
    let mut plain = clean(&word.chars().take(LONGEST).collect::<String>());
    if word.chars().nth(LONGEST).is_some() {
        plain.push('\u{2026}');
    }
    plain
}

/// The same without a limit, for what the person has to see whole before they agree.
pub fn clean(word: &str) -> String {
    word.trim()
        .chars()
        .map(|c| match c {
            '\t' => ' ',
            '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}
