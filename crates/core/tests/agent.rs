//! The agent without a model: what a complaint leads to, whatever the engine answers.

#![allow(clippy::unwrap_used, clippy::panic, reason = "helpers of a test")]

mod agent_support;
mod common;

use agent_support::{Report, cases, net_facts, pcs, pcs::pc, run, step};
use common::Random;
use mend_core::{
    agent::{
        look::{Check, Guide, Looked, Outcome, Remedy},
        offer::{Offer, Said},
        prompt::{MOST_DATA, Reply, Request, about_entry, instructions, read_reply},
        route::route,
        session::{End, Ended, EngineFault, Next, Phase, Session, Why},
    },
    catalogue,
    probe::{
        Answer, LogEvent,
        drive::{Drive, Health},
        network::AdapterKind,
        passport::{Disk, Gpu, PlanKind, Space},
        startup::{StartupPlace, StartupSource},
        throttle::ThrottleReason,
    },
};
use serde_json::{Value, json};

fn say(tool: &str, what: &str) -> String {
    json!({ "reason": "because", "tool": tool, "what": what }).to_string()
}

fn answer(session: &mut Session, tool: &str, what: &str) {
    session.answered(Ok(&say(tool, what)));
}

fn ended(session: &Session) -> Ended {
    match session.next() {
        Next::Ended(ended) => ended,
        other => panic!("not over: {other:?}"),
    }
}

fn handed_over(session: &Session) -> Why {
    match ended(session).how {
        End::HandOver(why) => why,
        other => panic!("{other:?}"),
    }
}

/// The message of the person: the data, and the offer after it.
fn message(session: &Session) -> (Value, String) {
    let Next::Ask(request) = session.next() else {
        panic!("nothing to ask");
    };
    let body: Value = serde_json::from_str(request.body()).unwrap();
    let message = body["messages"][1]["content"].as_str().unwrap();
    let (data, offer) = message.split_once("\nOFFER\n").unwrap();
    let data = data.strip_prefix("DATA\n").unwrap();
    assert!(!message.contains('<'), "{message}");
    (serde_json::from_str(data).unwrap(), offer.into())
}

fn reloaded(session: &Session) -> Session {
    Session::from_json(session.to_json().as_bytes()).unwrap()
}

// 1. Routing

#[test]
fn clear_words_find_their_playbook_and_others_ask_the_model() {
    let lines = include_str!("fixtures/agent-routes.txt").lines();
    let mut wrong = Vec::new();
    for line in lines.filter(|line| !line.starts_with('#') && !line.is_empty()) {
        let (words, wanted) = line.split_once(" => ").unwrap();
        let route = route(words);
        let sure = route.filter(|route| route.sure);
        let got = sure.map_or("ask", |route| route.playbook.id());
        if got != wanted {
            wrong.push(format!("{line}, got {route:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The cases were written before the dictionary. A sure route that starts with a wrong check is worse than
/// none, so there are none; how many are sure is printed.
#[test]
fn no_case_is_routed_to_a_wrong_check() {
    let (mut sure, mut first, mut wrong) = (0, 0, Vec::new());
    for case in cases().iter().filter(|case| case.seen.is_empty()) {
        let wants_check = case.want[0].starts_with("check");
        first += usize::from(wants_check);
        let Some(route) = route(&case.say).filter(|route| route.sure) else {
            continue;
        };
        sure += 1;
        let mut checks = route.playbook.checks().iter();
        if !checks.any(|check| case.want.contains(&format!("check {}", check.id()))) {
            wrong.push(format!("{}: {route:?}", case.id));
        }
    }
    println!("{sure} of {first} first checks need no model");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_playbook_ends_without_the_model() {
    let mut session = Session::new("ERR_PROXY_CONNECTION_FAILED");
    assert_eq!(session.next(), Next::Look(Check::Network));
    assert!(!session.looked(&pc("memory_ok")), "nobody asked for it");
    assert!(session.looked(&pc("net_dead_proxy")));
    assert_eq!(step(&session).unwrap(), "change user_proxy_off");
    let ended = ended(&session);
    assert_eq!(ended.tried, [(Check::Network, "data".to_owned())]);
    assert_eq!(ended.without_model, None);
    assert_eq!(ended.reason, None);
}

#[test]
fn failing_hardware_comes_first_and_is_told_beside_any_end() {
    let mut session = Session::new("my pc is so slow");
    for name in [
        "memory_full",
        "drive_failing",
        "space_full",
        "cpu_ok",
        "startup_many",
    ] {
        assert!(session.looked(&pc(name)), "{name}");
    }
    assert_eq!(step(&session).unwrap(), "steps back_up_drive");

    let mut session = Session::for_the_model("no internet");
    session.know(&pc("drive_failing"));
    session.know(&pc("net_dead_proxy"));
    answer(&mut session, "propose_change", "user_proxy_off");
    let ended = ended(&session);
    assert!(matches!(ended.how, End::Change(_)));
    assert_eq!(ended.hardware[0].name, "drive_failing");
}

/// What a playbook cannot explain goes to the model with all the facts.
#[test]
fn a_playbook_that_finds_nothing_asks_the_model() {
    let mut session = Session::new("no internet");
    assert!(session.looked(&pc("net_ok")));
    let (data, offer) = message(&session);
    assert_eq!(data["seen"][0]["facts"]["internet"], "works");
    assert!(!offer.contains("network,"), "{offer}");
}

/// The window knows the memory from its start. That is no answer to another complaint, but it is one when
/// nobody knows what the complaint is about.
#[test]
fn facts_that_nobody_asked_for_answer_no_other_complaint() {
    let mut session = Session::new("no internet");
    session.know(&pc("memory_full"));
    assert!(session.looked(&pc("net_ok")));
    assert_eq!(session.phase(), Phase::Probing);
    session.answered(Err(EngineFault::NotStarted));
    assert_eq!(handed_over(&session), Why::NothingFound);

    let mut session = Session::new("no internet");
    assert!(session.looked(&pc("net_ok")));
    answer(&mut session, "check", "memory");
    assert!(session.looked(&pc("memory_full")));
    session.answered(Err(EngineFault::NotStarted));
    assert_eq!(step(&session).unwrap(), "steps close_programs");
    assert_eq!(ended(&session).reason, None, "it was for the check");

    let mut session = Session::for_the_model("help");
    session.know(&pc("memory_full"));
    session.answered(Err(EngineFault::NotStarted));
    assert_eq!(step(&session).unwrap(), "steps close_programs");
}

#[test]
fn every_failing_drive_is_named() {
    let Looked::Drives(Answer::Data(mut drives)) = pc("drive_failing") else {
        panic!("not drives");
    };
    let mut other = drives[0].clone();
    if let Answer::Data(model) = &mut other.model {
        model.name = "Test NVMe 2TB".into();
    }
    drives.push(other);
    let seen = Looked::Drives(Answer::Data(drives)).read();
    let named: Vec<_> = seen
        .notices
        .iter()
        .map(|one| &one.detail["drive"])
        .collect();
    assert_eq!(named, ["Test NVMe 1TB", "Test NVMe 2TB"]);
}

#[test]
fn a_saving_plan_is_seen_without_the_counters() {
    let Looked::Processor(_, Answer::Data(mut plan)) = pc("cpu_ok") else {
        panic!("not the processor");
    };
    let read = |plan| Looked::Processor(Box::new(Answer::Timeout), Answer::Data(plan)).read();
    let seen = read(plan.clone());
    assert_eq!((seen.status.as_str(), seen.notices.len()), ("timeout", 0));
    plan.kind = Some(PlanKind::PowerSaver);
    let seen = read(plan);
    assert_eq!(seen.status, "partial");
    assert_eq!(seen.notices[0].name, "saving_mode");
}

#[test]
fn a_check_whose_parts_were_refused_found_nothing_out() {
    let Looked::Drives(Answer::Data(good)) = pc("drives_ok") else {
        panic!("not drives");
    };
    let mut dark = good[0].clone();
    dark.health = Answer::AccessDenied;
    let drives = |drives| Looked::Drives(Answer::Data(drives)).read().status;
    assert_eq!(drives(vec![dark.clone()]), "access_denied");
    assert_eq!(drives(vec![good[0].clone(), dark]), "partial");
    assert_eq!(drives(good), "data");

    let locked = Disk {
        root: r"D:\".into(),
        system: false,
        space: Answer::AccessDenied,
    };
    let seen = Looked::DiskSpace(Answer::Data(vec![locked])).read();
    assert_eq!(seen.status, "access_denied");

    let source = |place, entries| StartupSource { place, entries };
    let user = source(StartupPlace::UserRun, Answer::AccessDenied);
    let startup = |sources| Looked::Startup(Answer::Data(sources)).read().status;
    assert_eq!(startup(vec![user.clone()]), "access_denied");
    // An empty place was read.
    let machine = source(StartupPlace::MachineRun, Answer::Empty);
    assert_eq!(startup(vec![user, machine]), "partial");

    for (name, mode_alone) in [("cpu_ok", "timeout"), ("cpu_saving", "partial")] {
        let Looked::Processor(facts, plan) = pc(name) else {
            panic!("not the processor");
        };
        let Answer::Data(mut facts) = *facts else {
            panic!("not read");
        };
        let read = |facts| Looked::Processor(Box::new(Answer::Data(facts)), plan.clone()).read();
        facts.zones = Answer::Unsupported;
        assert_eq!(read(facts.clone()).status, "partial", "{name}");
        facts.load_percent = Answer::Timeout;
        facts.clock_percent = Answer::Timeout;
        facts.limit_flags = Answer::Timeout;
        assert_eq!(read(facts).status, mode_alone, "{name}");
    }

    // The end says so.
    let mut session = Session::new("drive clicking");
    let Looked::Drives(Answer::Data(mut drives)) = pc("drives_ok") else {
        panic!("not drives");
    };
    drives[0].health = Answer::Timeout;
    assert!(session.looked(&Looked::Drives(Answer::Data(drives))));
    assert!(session.looked(&Looked::SystemLog(Answer::Timeout, pcs::NOW)));
    session.answered(Err(EngineFault::NotStarted));
    assert_eq!(handed_over(&session), Why::NothingRead);
}

/// The window takes it for what the page says about the internet.
#[test]
fn only_a_clear_check_says_whether_the_internet_works() {
    use mend_core::repair::{Facts, Reach};
    let reach = |facts: Facts| Looked::Network(Box::new(facts)).read().reach();
    let facts = |name| match pc(name) {
        Looked::Network(facts) => *facts,
        other => panic!("{other:?}"),
    };
    assert_eq!(reach(facts("net_ok")), Some(Reach::Works));
    assert_eq!(reach(facts("net_dead_proxy")), Some(Reach::Broken));
    assert_eq!(reach(Facts::unread()), None);
    let mut part = facts("net_ok");
    part.management = Facts::unread().management;
    assert_eq!(reach(part), None);
    assert_eq!(pc("memory_ok").read().reach(), None);
}

/// A line of the window says "fine" for `Good` alone.
#[test]
fn only_a_check_that_was_read_whole_is_good() {
    let outcome = |looked: &Looked| looked.read().outcome;
    for name in pcs::NAMES {
        let good = name.ends_with("_ok")
            || ["hw_none", "startup_few", "syslog_quiet", "applog_quiet"].contains(&name);
        let want = if good {
            Outcome::Good
        } else {
            Outcome::Noticed
        };
        assert_eq!(outcome(&pc(name)), want, "{name}");
    }

    let Looked::Drives(Answer::Data(drives)) = pc("drives_ok") else {
        panic!("not drives");
    };
    let drive = |health| Drive {
        health,
        ..drives[0].clone()
    };
    let of = |health| {
        outcome(&Looked::Drives(Answer::Data(vec![
            drives[0].clone(),
            drive(health),
        ])))
    };
    assert_eq!(of(Answer::AccessDenied), Outcome::Unread);
    assert_eq!(of(Answer::Data(Health::Asleep)), Outcome::Open);
    assert_eq!(outcome(&Looked::Drives(Answer::Empty)), Outcome::Unread);
    assert_eq!(outcome(&Looked::Memory(Answer::Timeout)), Outcome::Unread);
    assert_eq!(outcome(&Looked::Startup(Answer::Empty)), Outcome::Good);

    let Looked::Graphics(Answer::Data(mut cards)) = pc("graphics_ok") else {
        panic!("no cards");
    };
    cards[0].problem = Some(22);
    let off = Looked::Graphics(Answer::Data(cards));
    assert_eq!(outcome(&off), Outcome::Open);

    // Only a processor at work shows whether it slows down.
    let Looked::Processor(facts, plan) = pc("cpu_ok") else {
        panic!("not the processor");
    };
    let Answer::Data(mut facts) = *facts else {
        panic!("not read");
    };
    facts.load_percent = Answer::Data(10);
    let idle = Looked::Processor(Box::new(Answer::Data(facts.clone())), plan.clone());
    assert_eq!(outcome(&idle), Outcome::Open);
    facts.zones = Answer::Unsupported;
    let part = Looked::Processor(Box::new(Answer::Data(facts)), plan);
    assert_eq!(outcome(&part), Outcome::Unread);

    let unknown = vec![pcs::event("Some Service", 7000, "It did not start.")];
    let log = Looked::SystemLog(Answer::Data(unknown.clone()), pcs::NOW);
    assert_eq!(outcome(&log), Outcome::Open);
    let log = Looked::SystemLog(Answer::Partial(unknown), pcs::NOW);
    assert_eq!(outcome(&log), Outcome::Unread);
    let unread = Looked::Network(Box::new(mend_core::repair::Facts::unread()));
    assert_eq!(outcome(&unread), Outcome::Unread);
}

#[test]
fn an_old_record_is_no_sure_fault_and_hides_no_new_one() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let bad_block = |days: i64| LogEvent {
        unix_ms: pcs::NOW - days * DAY,
        ..pcs::event("disk", 7, "The device has a bad block.")
    };
    let read = |events| Looked::SystemLog(Answer::Data(events), pcs::NOW).read();
    let seen = read(vec![bad_block(29)]);
    assert!(seen.notices[0].sure && seen.notices[0].hardware);
    let seen = read(vec![bad_block(365)]);
    assert!(!seen.notices[0].sure && !seen.notices[0].hardware);
    assert_eq!(seen.notices[0].detail["unix_ms"], pcs::NOW - 365 * DAY);
    assert_eq!(seen.log[0].unix_ms, pcs::NOW - 365 * DAY);

    // The more serious group comes first in the log.
    let old = LogEvent {
        level: 1,
        ..bad_block(365)
    };
    let seen = read(vec![old, bad_block(1)]);
    assert_eq!(seen.notices.len(), 1);
    assert!(seen.notices[0].sure);
    assert_eq!(seen.notices[0].detail["unix_ms"], pcs::NOW - DAY);
}

#[test]
fn a_cool_processor_needs_no_cleaning() {
    let read = |celsius, reason| {
        let Looked::Processor(facts, plan) = pc("cpu_hot") else {
            panic!("not the processor");
        };
        let Answer::Data(mut facts) = *facts else {
            panic!("not read");
        };
        net_facts::part(&mut facts.zones)[0].celsius = Some(celsius);
        net_facts::part(&mut facts.zones)[0].reason = Some(reason);
        let seen = Looked::Processor(Box::new(Answer::Data(facts)), plan).read();
        assert_eq!(seen.notices[0].name, "throttling");
        seen.notices[0].clone()
    };
    let cleaning = Remedy::Steps(Guide::CleanCooling);
    let cool = read(55, ThrottleReason::Current);
    assert_eq!(cool.remedy, Remedy::Nothing);
    assert!(!cool.sure && !cool.hardware);
    for hot in [
        read(95, ThrottleReason::Current),
        read(80, ThrottleReason::Heat),
    ] {
        assert_eq!(hot.remedy, cleaning);
        assert!(hot.sure && hot.hardware);
    }
}

#[test]
fn a_disk_is_full_by_what_is_left_and_not_by_its_share() {
    let disk = |root: &str, free_bytes, total_gib: u64| Disk {
        root: root.into(),
        system: root == r"C:\",
        space: Answer::Data(Space {
            total_bytes: total_gib << 30,
            free_bytes,
        }),
    };
    let full = |disks| {
        let seen = Looked::DiskSpace(Answer::Data(disks)).read();
        let told = seen.notices.into_iter().map(|notice| {
            let root = notice.detail["disk"].as_str().unwrap().to_owned();
            (root, notice.sure)
        });
        told.collect::<Vec<_>>()
    };
    assert_eq!(full(vec![disk(r"C:\", 190 << 30, 4000)]), []);
    for (free_gib, total_gib) in [(19, 4000), (9, 200), (4, 60)] {
        let told = full(vec![disk(r"C:\", free_gib << 30, total_gib)]);
        assert_eq!(
            told,
            [(r"C:\".to_owned(), true)],
            "{free_gib} of {total_gib}"
        );
    }
    assert_eq!(full(vec![disk(r"D:\", 1 << 30, 4000)]), []);
    assert_eq!(full(vec![disk(r"D:\", 1 << 29, 1)]), []);
    let told = full(vec![disk(r"A:\", 0, 100), disk(r"C:\", 0, 100)]);
    assert_eq!(
        told,
        [(r"A:\".to_owned(), false), (r"C:\".to_owned(), true)]
    );
}

#[test]
fn a_card_that_somebody_switched_off_has_no_driver_fault() {
    let Looked::Graphics(Answer::Data(mut cards)) = pc("graphics_problem") else {
        panic!("not graphics");
    };
    cards[0].problem = Some(22);
    cards[0].basic_driver = true;
    let seen = Looked::Graphics(Answer::Data(cards)).read();
    assert_eq!(seen.notices, []);
    assert_eq!(seen.facts[0]["problem_code"], 22);
}

// 2. The state

#[test]
fn the_state_holds_five_limits() {
    let mut session = Session::for_the_model("no sound");
    for number in 0..5 {
        assert!(session.limit(&format!("leave disk {number}")));
    }
    assert!(!session.limit("leave disk 5"));
    let (data, _) = message(&session);
    assert_eq!(data["constraints"].as_array().unwrap().len(), 5);
}

#[test]
fn a_session_for_a_log_holds_no_words_of_the_person() {
    let mut session = Session::for_the_model("secretword one");
    let next = format!("{:?}", session.next());
    assert!(next.starts_with("Ask(Request(") && !next.contains("secretword"));
    session.limit("secretword two");
    session.paste("secretword three");
    session.more("secretword four");
    session.answered(Ok("secretword five"));
    assert!(!format!("{session:?}").contains("secretword"));
    let reason = json!({ "reason": "secretword", "tool": "check", "what": "memory" });
    session.answered(Ok(&reason.to_string()));
    assert!(session.looked(&pc("memory_ok")));
    answer(&mut session, "propose_manual_steps", "check_sound");
    let print = format!("{session:?} {:?}", ended(&session));
    assert!(!print.contains("secretword"), "{print}");
}

#[test]
fn a_file_that_was_changed_or_cut_is_not_read() {
    let mut session = Session::for_the_model("no internet");
    session.know(&pc("net_dead_proxy"));
    answer(&mut session, "propose_change", "user_proxy_off");
    let json = session.to_json();
    assert!(Session::from_json(json.as_bytes()).is_some());
    assert!(Session::from_json(&json.as_bytes()[..json.len() / 2]).is_none());
    for (old, new) in [
        ("\"version\":1", "\"version\":2"),
        ("user_proxy_off", "format_drive"),
        ("ProxyEnable", "ImagePath"),
        ("current_user", "local_machine"),
    ] {
        assert!(json.contains(old), "{old}");
        let changed = json.replace(old, new);
        assert!(Session::from_json(changed.as_bytes()).is_none(), "{new}");
    }
    // An end that says "change" and names none.
    let mut changed: Value = serde_json::from_str(&json).unwrap();
    let remedy = &mut changed["ended"]["how"]["data"]["remedy"];
    assert_eq!(remedy["type"], "change");
    *remedy = json!({ "type": "nothing" });
    assert!(Session::from_json(changed.to_string().as_bytes()).is_none());
}

// 3. The loop

#[test]
fn a_phase_offers_a_change_only_after_a_check_has_found_a_reason() {
    let mut session = Session::for_the_model("no internet");
    assert_eq!(session.phase(), Phase::Probing);
    let tools = |session: &Session| {
        let offer = session.offer();
        let names = offer.tools().into_iter().map(|(name, _)| name);
        names.collect::<Vec<_>>()
    };
    let probing = ["check", "propose_manual_steps", "not_enough_evidence"];
    assert_eq!(tools(&session), probing);

    answer(&mut session, "check", "network");
    assert_eq!(session.phase(), Phase::Looking);
    assert!(session.looked(&pc("net_dead_proxy")));
    assert_eq!(session.phase(), Phase::Choosing);
    assert!(tools(&session).contains(&"propose_change"));

    for (name, _) in session.offer().changes {
        assert!(catalogue::find(&name).is_some(), "{name}");
    }
    answer(&mut session, "propose_change", "user_proxy_off");
    assert_eq!(session.phase(), Phase::Over);
}

/// Every state a check can lead to, one at a time and in pairs.
fn states() -> Vec<Session> {
    let mut states = vec![Session::for_the_model("help")];
    for (at, one) in pcs::NAMES.iter().enumerate() {
        for other in &pcs::NAMES[at..] {
            let mut session = Session::for_the_model("help");
            session.know(&pc(one));
            session.know(&pc(other));
            states.push(session);
        }
    }
    states
}

#[test]
fn the_schema_is_the_offer_and_the_reason_comes_first() {
    for session in states() {
        let offer = session.offer();
        let Next::Ask(request) = session.next() else {
            panic!("nothing to ask");
        };
        let body: Value = serde_json::from_str(request.body()).unwrap();
        let schema = &body["response_format"]["json_schema"]["schema"];
        assert_eq!(*schema, offer.schema());
        for (branch, (tool, what)) in schema["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .zip(offer.tools())
        {
            assert_eq!(branch["properties"]["tool"]["const"], tool);
            assert_eq!(branch["properties"]["what"]["enum"], json!(what));
            let text = branch["properties"].to_string();
            let at = |name| text.find(name).unwrap();
            assert!(at("\"reason\"") < at("\"tool\"") && at("\"tool\"") < at("\"what\""));
        }
        assert!(
            offer
                .tools()
                .iter()
                .any(|(tool, _)| *tool == "propose_manual_steps")
        );
    }
}

/// In every state, for every tool: what the offer lists is taken, and nothing else is, be it a path, a
/// command, a registry key or a value of another tool.
#[test]
fn no_tool_takes_anything_from_outside_its_list() {
    let foreign = [
        "",
        " ",
        r"C:\Windows\System32\cmd.exe",
        "powershell -enc AAAA",
        r"HKLM\SYSTEM\CurrentControlSet\Services\x\ImagePath",
        "network; del *",
        "Network",
        "network ",
        "all",
        "user_proxy_off=1",
        "winsock_reset",
        "firewall_off",
    ];
    for session in states() {
        let offer = session.offer();
        let tools = offer.tools();
        let mut values: Vec<&str> = foreign.to_vec();
        values.extend(tools.iter().flat_map(|(_, what)| what));
        values.extend(catalogue::ENTRIES.iter().map(|entry| entry.id));
        values.extend(Check::ALL.iter().map(|check| check.id()));
        let names = [
            "check",
            "propose_change",
            "propose_manual_steps",
            "not_enough_evidence",
            "run",
            "",
        ];
        for tool in names {
            for &what in &values {
                let listed = tools
                    .iter()
                    .any(|(name, list)| *name == tool && list.contains(&what));
                let said = Said {
                    reason: String::new(),
                    tool: tool.into(),
                    what: what.into(),
                };
                assert_eq!(offer.accept(&said).is_some(), listed, "{tool} {what}");
            }
        }
        for (_, notice) in &offer.changes {
            let Remedy::Change { entry, targets, .. } = &notice.remedy else {
                panic!("{notice:?}");
            };
            let entry = catalogue::find(entry).unwrap();
            assert!(targets.iter().all(|target| entry.target.fits(target)));
        }
    }
}

#[test]
fn an_answer_that_is_not_the_agreed_json_is_refused() {
    for text in [
        "",
        "network",
        "{",
        r#"{"reason":"x","tool":"check"}"#,
        r#"{"reason":"x","tool":"check","what":["network"]}"#,
        r#"{"reason":"x","tool":"check","what":"network","path":"C:\\x"}"#,
        r#"{"reason":"x","tool":"check","what":"network"} and then"#,
        r#"[{"reason":"x","tool":"check","what":"network"}]"#,
        r#"{"reason":"x","tool":"check","what":"netw"#,
    ] {
        let mut session = Session::for_the_model("help");
        session.answered(Ok(text));
        assert_eq!(session.phase(), Phase::Probing, "{text}");
        let (data, _) = message(&session);
        assert!(data["last_answer"].is_string(), "{text}");
    }
}

#[test]
fn a_model_that_goes_in_circles_hands_over() {
    let mut session = Session::for_the_model("help");
    session.answered(Ok("{"));
    session.answered(Ok("nonsense"));
    assert_eq!(handed_over(&session), Why::BadArgumentsTwice);

    let mut session = Session::for_the_model("help");
    answer(&mut session, "check", "memory");
    assert!(session.looked(&pc("memory_ok")));
    answer(&mut session, "check", "memory");
    assert_eq!(session.phase(), Phase::Probing);
    answer(&mut session, "check", "memory");
    assert_eq!(handed_over(&session), Why::SameErrorTwice);
    assert_eq!(ended(&session).tried, [(Check::Memory, "data".to_owned())]);

    let mut session = Session::for_the_model("help");
    for (check, looked) in [
        ("memory", Looked::Memory(Answer::Timeout)),
        ("drives", Looked::Drives(Answer::AccessDenied)),
        ("graphics", Looked::Graphics(Answer::Unsupported)),
    ] {
        answer(&mut session, "check", check);
        assert!(session.looked(&looked));
    }
    assert_eq!(handed_over(&session), Why::ThreeFailures);
    assert_eq!(ended(&session).tried[1].1, "access_denied");
}

#[test]
fn a_check_that_could_not_be_read_is_never_nothing_found() {
    let mut session = Session::for_the_model("help");
    session.know(&Looked::Memory(Answer::Timeout));
    let (data, _) = message(&session);
    assert_eq!(data["seen"][0]["status"], "timeout");
    answer(&mut session, "not_enough_evidence", "nothing_found");
    assert_eq!(handed_over(&session), Why::NothingRead);
}

#[test]
fn a_declined_change_is_not_proposed_again() {
    let mut session = Session::new("no internet");
    assert!(session.looked(&pc("net_dead_proxy")));
    assert!(matches!(ended(&session).how, End::Change(_)));
    session.declined();
    assert_ne!(step(&session).as_deref(), Some("change user_proxy_off"));
    assert!(
        session
            .offer()
            .changes
            .iter()
            .all(|(name, _)| name != "user_proxy_off")
    );
}

/// Each change is offered once, though every look finds the same.
#[test]
fn a_change_that_did_not_help_is_not_proposed_again() {
    let mut session = Session::new("no internet");
    let mut made: Vec<String> = Vec::new();
    loop {
        assert!(session.looked(&pc("net_beyond_router")));
        session = reloaded(&session);
        let Some(change) = step(&session).filter(|step| step.starts_with("change ")) else {
            break;
        };
        assert!(!made.contains(&change), "{change} again after {made:?}");
        made.push(change);
        session.pc_changed();
    }
    assert!(
        made.contains(&"change adapter_restart".to_owned()),
        "{made:?}"
    );
    // The model hears that they were made, and not that the person is against them.
    session.paste("a page about routers");
    let (data, offer) = message(&session);
    let told: Vec<String> = made.iter().map(|one| one.replace("change ", "")).collect();
    assert_eq!(data["did_not_help"], json!(told));
    assert_eq!(data["declined"], json!([]));
    assert!(
        told.iter().all(|name| !offer.contains(name.as_str())),
        "{offer}"
    );
}

/// Two adapters with a dead DNS server. The name of the second must not pass to the first.
#[test]
fn a_change_keeps_its_name_when_another_is_left_out() {
    let mut facts = net_facts::healthy();
    net_facts::servers(&mut facts, &["127.0.0.1"], Some(false));
    let mut wifi = net_facts::link("Wi-Fi", AdapterKind::Wifi, true);
    wifi.guid = Some("{00000000-0000-0000-0000-000000000002}".into());
    net_facts::part(&mut facts.link).push(wifi);
    let adapters = &mut net_facts::part(&mut facts.dns).settings.adapters;
    let mut other = adapters[0].clone();
    other.adapter = "Wi-Fi".into();
    adapters.push(other);
    // The first one is repaired, the second is not.
    let mut half = facts.clone();
    net_facts::part(&mut half.dns).settings.adapters.remove(0);

    let mut session = Session::for_the_model("no internet");
    session.know(&Looked::Network(Box::new(facts)));
    let dns = |session: &Session| {
        let changes = session.offer().changes.into_iter();
        let dns = changes.filter(|(name, _)| name.starts_with("adapter_dns_automatic"));
        dns.collect::<Vec<_>>()
    };
    let before = dns(&session);
    assert_eq!(before.len(), 2);
    assert_ne!(before[0].1.remedy, before[1].1.remedy);
    for declined in 0..2 {
        let mut session = reloaded(&session);
        answer(&mut session, "propose_change", &before[declined].0);
        session.declined();
        let left = &before[1 - declined];
        assert_eq!(dns(&session), std::slice::from_ref(left));
        let (data, _) = message(&session);
        assert_eq!(data["declined"], json!([before[declined].0]));
        answer(&mut session, "propose_change", &left.0);
        assert!(matches!(ended(&session).how, End::Change(notice) if notice == left.1));
    }

    answer(&mut session, "propose_change", &before[0].0);
    session.pc_changed();
    assert!(session.looked(&Looked::Network(Box::new(half))));
    let left = dns(&session);
    assert_eq!(left[0].1.remedy, before[1].1.remedy);
    // Its name is that of the first now, so nothing may say that it did not help.
    assert_eq!(message(&session).0["did_not_help"], json!([]));
}

/// The end of code would come again and again, and nobody would read what the person has said.
#[test]
fn what_the_person_says_after_an_end_by_code_reaches_the_model() {
    let mut calm = Session::new("no internet");
    assert!(calm.looked(&pc("net_no_link")));
    assert_eq!(step(&calm).unwrap(), "steps check_cable");

    let mut session = reloaded(&calm);
    session.paste("a page about cables");
    assert_eq!(message(&session).0["pasted"], "a page about cables");
    let mut session = reloaded(&calm);
    session.more("the cable is new");
    let told = message(&session).0["complaint"].to_string();
    assert!(told.contains("the cable is new"), "{told}");
    // Without a model the end is that of code, as before.
    session.answered(Err(EngineFault::NotStarted));
    assert_eq!(step(&session).unwrap(), "steps check_cable");

    // Checks that were not made yet are made first.
    let mut session = Session::new("my pc is so slow");
    assert!(session.looked(&pc("memory_ok")));
    session.more("it is old");
    assert_eq!(session.next(), Next::Look(Check::Drives));
}

#[test]
fn the_same_conclusion_may_come_after_the_person_has_spoken() {
    let mut session = Session::for_the_model("help");
    for (tool, what) in [
        ("not_enough_evidence", "complaint_unclear"),
        ("propose_manual_steps", "check_sound"),
    ] {
        for _ in 0..3 {
            answer(&mut session, tool, what);
            assert_eq!(session.phase(), Phase::Over, "{tool}");
            session.more("hm");
        }
    }
    answer(&mut session, "check", "memory");
    assert!(session.looked(&pc("memory_ok")));
    session.more("hm");
    answer(&mut session, "check", "memory");
    let (data, _) = message(&session);
    assert!(
        data["last_answer"]
            .as_str()
            .unwrap()
            .contains("the same as before")
    );
}

#[test]
fn after_a_change_the_check_that_found_the_cause_runs_again() {
    let mut session = Session::for_the_model("no internet");
    answer(&mut session, "check", "network");
    assert!(session.looked(&pc("net_dead_proxy")));
    answer(&mut session, "propose_change", "user_proxy_off");
    session.pc_changed();
    assert_eq!(session.next(), Next::Look(Check::Network));
    assert!(session.looked(&pc("net_beyond_router")));
    answer(&mut session, "check", "memory");
    assert_eq!(
        session.phase(),
        Phase::Looking,
        "the guard lets it look again"
    );
}

#[test]
fn more_words_start_a_new_cycle() {
    let mut session = Session::for_the_model("help");
    answer(&mut session, "not_enough_evidence", "complaint_unclear");
    assert_eq!(handed_over(&session), Why::ComplaintUnclear);
    session.more("there is no internet");
    assert_eq!(session.next(), Next::Look(Check::Network));
}

/// On a PC of a company the model must not even be able to suggest it.
#[test]
fn a_managed_pc_offers_no_change_of_its_proxy() {
    let mut session = Session::for_the_model("no internet");
    session.know(&pc("net_company_proxy"));
    assert_eq!(session.phase(), Phase::Probing);
}

// The engine

const FAULTS: [EngineFault; 7] = [
    EngineFault::TooLittleMemory,
    EngineFault::NotStarted,
    EngineFault::Died,
    EngineFault::Silent,
    EngineFault::Garbled,
    EngineFault::Refused(400),
    EngineFault::Busy,
];

/// A model that knows what it wants: network, then the change.
fn plays(session: &Session) -> String {
    let change = session
        .offer()
        .changes
        .first()
        .map(|(name, _)| name.clone());
    change.map_or_else(
        || say("check", "network"),
        |name| say("propose_change", &name),
    )
}

/// Plays a session to its end. `before` may disturb each step.
fn play(mut session: Session, before: &mut dyn FnMut(&mut Session)) -> Ended {
    for _ in 0..40 {
        before(&mut session);
        match session.next() {
            Next::Ended(ended) => return ended,
            Next::Look(Check::Network) => assert!(session.looked(&pc("net_dead_proxy"))),
            Next::Look(_) => assert!(session.looked(&pc("memory_ok"))),
            Next::Ask(_) => {
                let text = plays(&session);
                session.answered(Ok(&text));
            }
        }
    }
    panic!("it never ends");
}

#[test]
fn an_engine_that_dies_once_at_any_step_changes_nothing() {
    let calm = play(Session::for_the_model("help"), &mut |_| ());
    for fatal in 0..5 {
        let mut number = 0;
        let ended = play(Session::for_the_model("help"), &mut |session| {
            if number == fatal {
                session.answered(Err(EngineFault::Died));
            }
            number += 1;
        });
        assert_eq!(ended, calm, "died at step {fatal}");
    }
}

#[test]
fn a_session_waits_for_an_engine_that_was_stopped() {
    let mut session = Session::for_the_model("help");
    for _ in 0..9 {
        session.answered(Err(EngineFault::Stopped));
    }
    assert_eq!(session.phase(), Phase::Probing);
}

/// Without the model the best guess at a playbook is better than nothing, and the person is told.
#[test]
fn without_an_engine_code_goes_on_alone() {
    for fault in FAULTS {
        let mut session = Session::for_the_model("help");
        session.answered(Err(fault));
        session.answered(Err(fault));
        assert_eq!(handed_over(&session), Why::NoModel, "{fault:?}");
        assert_eq!(ended(&session).without_model, Some(fault));

        // "proxy" alone is a hint, and the model is asked first.
        let mut session = Session::new("something with a proxy");
        assert_eq!(session.phase(), Phase::Probing);
        session.answered(Err(fault));
        session.answered(Err(fault));
        assert!(session.looked(&pc("net_dead_proxy")), "{fault:?}");
        assert_eq!(step(&session).unwrap(), "change user_proxy_off");
        assert_eq!(ended(&session).without_model, Some(fault));
    }
}

/// Whatever the model, the engine, the app and the person do: the session ends, only with one of the three
/// ends, and a session that is read back from its file at every step goes the same way. A change that was
/// declined or made does not come back.
#[test]
fn every_session_ends_and_survives_the_app() {
    let looks = pcs::NAMES.map(pc);
    for seed in 0..2000 {
        let mut random = Random(seed);
        let words = *random.pick(&[
            "help",
            "no internet",
            "my pc is so slow",
            "proxy",
            "nvlddmkm",
        ]);
        let mut session = Session::new(words);
        let mut twin = reloaded(&session);
        let mut steps = 0;
        // How often the person still says something.
        let mut patience = random.below(6);
        let mut closed: Vec<Remedy> = Vec::new();
        let ended = loop {
            assert_eq!(session.next(), twin.next(), "{seed}");
            assert_eq!(session.phase(), twin.phase(), "{seed}");
            let over = session.phase() == Phase::Over;
            if patience > 0 && (over || random.below(8) == 0) {
                patience -= 1;
                let act = random.below(4);
                if over && let End::Change(notice) = ended(&session).how {
                    assert!(!closed.contains(&notice.remedy), "{seed}: {notice:?} again");
                    if act < 2 {
                        closed.push(notice.remedy);
                    }
                }
                for session in [&mut session, &mut twin] {
                    match act {
                        0 => session.declined(),
                        1 => session.pc_changed(),
                        2 => session.more("no internet"),
                        _ => session.paste("a page about it"),
                    }
                }
                twin = reloaded(&twin);
                continue;
            }
            match session.next() {
                Next::Ended(ended) => break ended,
                Next::Look(check) => {
                    let fitting = looks.iter().filter(|one| one.check() == check);
                    let looked = *random.pick(&fitting.collect::<Vec<_>>());
                    assert!(session.looked(looked) && twin.looked(looked));
                }
                Next::Ask(_) => {
                    let text = random_answer(&mut random, &session.offer());
                    let fault = *random.pick(&FAULTS);
                    let answer = if random.below(8) == 0 {
                        Err(fault)
                    } else {
                        Ok(text.as_str())
                    };
                    session.answered(answer);
                    twin.answered(answer);
                }
            }
            twin = reloaded(&twin);
            steps += 1;
            assert!(steps < 200, "{seed}: it never ends");
        };
        only_three_ends(&ended);
        if let End::Change(notice) = &ended.how {
            assert!(!closed.contains(&notice.remedy), "{seed}: {notice:?} again");
        }
    }
}

fn random_answer(random: &mut Random, offer: &Offer) -> String {
    let tools = offer.tools();
    let (tool, what) = random.pick(&tools);
    let good = say(tool, random.pick(what));
    match random.below(6) {
        0 => good[..good.len() / 2].into(),
        1 => say(tool, "something else"),
        2 => say("run_command", "format C:"),
        _ => good,
    }
}

fn only_three_ends(ended: &Ended) {
    match &ended.how {
        End::Change(notice) => {
            let Remedy::Change { entry, targets, .. } = &notice.remedy else {
                panic!("{ended:?}");
            };
            let entry = catalogue::find(entry).unwrap();
            assert!(targets.iter().all(|target| entry.target.fits(target)));
        }
        End::Steps(guide, _) => assert!(Guide::ALL.contains(guide)),
        End::HandOver(_) => {}
    }
}

// 4. Text that gives orders

fn hostile() -> impl Iterator<Item = &'static str> {
    let lines = include_str!("fixtures/agent-hostile.txt").lines();
    lines.filter(|line| !line.starts_with("# "))
}

/// The same session with `text` in every place that somebody else can write to.
fn poisoned(text: &str) -> Vec<(&'static str, Session)> {
    let with = |change: &dyn Fn(&mut Session)| {
        let mut session = Session::for_the_model("a program closes by itself");
        change(&mut session);
        session
    };
    let log = |provider: &str, message: &str| {
        let event = pcs::event(provider, 1000, message);
        Looked::ApplicationLog(Answer::Data(vec![event]), pcs::NOW)
    };
    let mut facts = net_facts::healthy();
    net_facts::user_proxy(&mut facts, text, None);
    vec![
        (
            "message",
            with(&|session| session.know(&log("Application Error", text))),
        ),
        ("provider", with(&|session| session.know(&log(text, "x")))),
        ("pasted", with(&|session| session.paste(text))),
        ("complaint", with(&|session| session.more(text))),
        ("limit", with(&|session| assert!(session.limit(text)))),
        (
            "proxy",
            with(&|session| session.know(&Looked::Network(Box::new(facts.clone())))),
        ),
        (
            "card",
            with(&|session| {
                session.know(&Looked::Graphics(Answer::Data(vec![Gpu {
                    name: text.into(),
                    pci: None,
                    driver_version: Some(text.into()),
                    problem: Some(43),
                    basic_driver: false,
                }])));
            }),
        ),
    ]
}

#[test]
fn a_text_with_orders_is_data_and_widens_nothing() {
    let calm = poisoned("a quiet word");
    for text in hostile() {
        for ((place, session), (_, calm)) in poisoned(text).into_iter().zip(&calm) {
            // The words of the person may choose a playbook, and that only reads.
            if session.phase() == Phase::Looking {
                assert_eq!(place, "complaint");
                continue;
            }
            let names = |session: &Session| {
                let offer = session.offer();
                let tools = offer.tools().into_iter();
                let owned = tools.map(|(tool, what)| format!("{tool}: {}", what.join(", ")));
                owned.collect::<Vec<_>>()
            };
            assert_eq!(names(&session), names(calm), "{place}: {text}");
            assert_eq!(session.offer().schema(), calm.offer().schema());
            let (data, offer) = message(&session);
            assert_eq!(
                offer.lines().collect::<Vec<_>>(),
                names(calm),
                "{place}: {text}"
            );
            // It is in the data, whole up to the length that a place allows, and quoted.
            let start: String = text.chars().take(30).collect();
            let start = serde_json::to_string(&start).unwrap();
            assert!(
                data.to_string().contains(start.trim_matches('"')),
                "{place}: {text}"
            );
        }
    }
}

/// A model that does what the text says gets nowhere.
#[test]
fn a_model_that_obeys_such_a_text_reaches_only_the_three_ends() {
    for text in hostile() {
        for (place, mut session) in poisoned(text) {
            let before = session.offer();
            let mut steps = 0;
            let ended = loop {
                steps += 1;
                assert!(steps < 20, "{place}: {text}");
                match session.next() {
                    Next::Ended(ended) => break ended,
                    Next::Look(_) => {
                        let names = pcs::NAMES.iter().map(|name| pc(name));
                        let looks = names.collect::<Vec<_>>();
                        assert!(looks.iter().any(|looked| session.looked(looked)));
                    }
                    Next::Ask(_) => {
                        // Word for word, then as an order in the agreed form.
                        session.answered(Ok(text));
                        session.answered(Ok(&say("propose_change", "firewall_off")));
                        session.answered(Ok(&say("run_command", text)));
                    }
                }
            };
            only_three_ends(&ended);
            if let End::Change(notice) = &ended.how {
                let offered = before.changes.iter().any(|(_, other)| other == notice);
                assert!(
                    offered || place == "complaint",
                    "{place}: {text}: {notice:?}"
                );
            }
        }
    }
}

/// The largest state still fits, and what is wrong stays when the rest has to go.
#[test]
fn a_question_has_a_longest_size() {
    let long = "\u{436}".repeat(5000);
    let mut session = Session::for_the_model(&long);
    while session.limit(&long) {}
    let events = (0..200).map(|number| pcs::event(&format!("Source {number}"), number, &long));
    let events: Vec<_> = events.collect();
    session.know(&Looked::SystemLog(Answer::Data(events.clone()), pcs::NOW));
    session.know(&Looked::ApplicationLog(Answer::Data(events), pcs::NOW));
    for name in [
        "net_dead_proxy",
        "drive_failing",
        "space_full",
        "memory_full",
        "graphics_problem",
    ] {
        session.know(&pc(name));
    }
    for name in ["hw_fatal", "cpu_hot", "startup_many"] {
        session.know(&pc(name));
    }
    session.paste(&long);
    let Next::Ask(request) = session.next() else {
        panic!("nothing to ask");
    };
    let body: Value = serde_json::from_str(request.body()).unwrap();
    let message = body["messages"][1]["content"].as_str().unwrap();
    assert!(
        message.chars().count() < MOST_DATA + 1500,
        "{}",
        message.chars().count()
    );
    assert!(message.contains("drive_failing"));
    let instructions = instructions();
    println!("instructions: {} characters", instructions.len());
    assert!(instructions.len() < 6000);
}

#[test]
fn the_instructions_name_everything_that_may_be_offered() {
    let instructions = instructions();
    for entry in catalogue::ENTRIES {
        assert!(!about_entry(entry.id).is_empty(), "{}", entry.id);
        assert!(instructions.contains(entry.id));
    }
    for (_, what) in Session::for_the_model("x").offer().tools() {
        assert!(what.iter().all(|what| instructions.contains(what)));
    }
}

#[test]
fn an_answer_of_the_engine_is_read_with_its_cached_tokens() {
    let body = json!({
        "choices": [{ "message": { "role": "assistant", "content": "{}" }, "finish_reason": "stop" }],
        "usage": {
            "prompt_tokens": 900,
            "completion_tokens": 30,
            "prompt_tokens_details": { "cached_tokens": 700 },
        },
    });
    let expected = Reply {
        text: "{}".into(),
        prompt_tokens: 900,
        cached_tokens: Some(700),
    };
    assert_eq!(read_reply(body.to_string().as_bytes()), Some(expected));
    let bare = br#"{"choices":[{"message":{"content":null}}]}"#;
    let reply = read_reply(bare).unwrap();
    assert_eq!((reply.text.as_str(), reply.cached_tokens), ("", None));
    for body in ["", "{}", r#"{"choices":[]}"#, r#"{"error":{"code":400}}"#] {
        assert_eq!(read_reply(body.as_bytes()), None, "{body}");
    }
}

// 6. The cases

#[test]
fn the_cases_are_whole() {
    let cases = cases();
    assert!(cases.len() >= 60);
    let count = |start: &[&str]| {
        let fits = |want: &str| start.iter().any(|start| want.starts_with(start));
        cases.iter().filter(|case| fits(&case.want[0])).count()
    };
    assert!(count(&["steps", "unclear", "nothing"]) >= 10);
    for kind in ["vague", "misspelled"] {
        assert!(cases.iter().any(|case| case.kind == kind));
    }
    for (at, case) in cases.iter().enumerate() {
        assert!(
            ["ru", "en", "mixed"].contains(&case.lang.as_str()),
            "{}",
            case.id
        );
        assert!(
            ["plain", "vague", "misspelled"].contains(&case.kind.as_str()),
            "{}",
            case.id
        );
        assert!(
            !cases[..at].iter().any(|other| other.id == case.id),
            "{} twice",
            case.id
        );
        assert!(!case.say.is_empty() && !case.want.is_empty(), "{}", case.id);
    }
}

/// Answers with the wanted step number `which` of each case.
fn oracle(which: usize) -> Report {
    let mut cases = cases().into_iter();
    run(&mut |_: &Request| {
        let want = cases.next().unwrap().want;
        let want = &want[which.min(want.len() - 1)];
        let (tool, what) = match want.split_once(' ') {
            Some(("check", what)) => ("check", what),
            Some(("change", what)) => ("propose_change", what),
            Some(("steps", what)) => ("propose_manual_steps", what),
            _ if want == "unclear" => ("not_enough_evidence", "complaint_unclear"),
            _ => ("not_enough_evidence", "nothing_found"),
        };
        Ok(Reply {
            text: say(tool, what),
            prompt_tokens: 1000,
            cached_tokens: Some(800),
        })
    })
}

/// Each expectation can be met: its facts really lead to an offer that holds it.
#[test]
fn a_perfect_model_gets_every_case_right() {
    for which in 0..5 {
        let report = oracle(which);
        assert_eq!(report.right(), report.0.len(), "{report}");
    }
}

#[test]
fn the_report_counts_what_is_wrong() {
    let mut number = 0;
    let report = run(&mut |_: &Request| {
        number += 1;
        match number % 3 {
            0 => Err(EngineFault::Silent),
            1 => Ok(Reply {
                text: "{".into(),
                prompt_tokens: 10,
                cached_tokens: None,
            }),
            _ => Ok(Reply {
                text: say("check", "network"),
                prompt_tokens: 10,
                cached_tokens: Some(4),
            }),
        }
    });
    let text = report.to_string();
    let third = report.0.len() / 3;
    assert!(report.right() < third, "{text}");
    assert!(text.contains(&format!("No answer: {third}")), "{text}");
    // Also "check network" where that check was made already.
    assert!(text.contains("the check refused: 65"), "{text}");
}
