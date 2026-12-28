//! The window in every state, with the real texts and an invented computer. With `OXIMEND_PICTURES` set,
//! `pictures` writes a PNG for each state, theme and size there.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test stops at the first surprise"
)]

mod question;

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, ElementQuery, TestingBackend, TestingBackendOptions,
    mock_elapsed_time,
};
use mend_core::{
    agent::look::{Check, Guide},
    catalogue::{self, ENTRIES},
    contract::{
        Bytes, EntryId, Fault, InEffect, IpFamily, Language, Reason, Scope, Target, UndoStop, Value,
    },
    journal::{ChangeId, SessionId, State},
    probe::{
        Answer,
        network::{
            AdapterKind, Address, AddressKind, CertificateFault, Gateway, HostsEntry, Https, Link,
            Lookup, Origin,
        },
        passport::{Disk, Gpu, Memory, PlanKind, PowerPlan, Space},
    },
    repair::{Cause, Certainty, Fact, Finding, Fix, Helped, Part, Reach, Remedy, Step, Why},
};
use mend_win::repair::{End, Event, Offer, Open, Planned, Say, Trouble, Wait};
use slint::{
    Color, ComponentHandle, Global, LogicalPosition, PhysicalSize, SharedString,
    platform::{Key, PointerEventButton, WindowEvent},
};

use crate::{
    page::{Computer, Page, View},
    ui::{self, MainWindow, Theme},
    window::show,
    words::{self, Words},
};

const FIRST: (u32, u32) = (1280, 860);
const LEAST: (u32, u32) = (720, 520);
const PROXY: &str = "127.0.0.1:10809";
const LOCAL: &str = "{4d36e972-0000-0000-0000-000000000001}";

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn proxy_leftover() -> Finding {
    Finding {
        step: Step::Proxy,
        cause: Cause::Proxy {
            server: PROXY.into(),
            status: None,
        },
        certainty: Certainty::Sure,
        origin: Some(Origin::Leftover),
        remedy: Remedy::Offer(fix("user_proxy_off")),
    }
}

fn fix(entry: &'static str) -> Fix {
    let target = catalogue::find(entry).unwrap().target.fixed();
    Fix {
        entry,
        targets: target.into_iter().collect(),
    }
}

fn offer(number: u32, finding: Finding, changes: Vec<Planned>) -> Event {
    let entry = finding.fix().unwrap().entry().unwrap();
    Event::Offer(Offer {
        number,
        finding,
        entry,
        changes,
    })
}

fn proxy_offer() -> Event {
    let target = fix("user_proxy_off").targets.remove(0);
    let planned = Planned {
        target,
        old: Some(Value::dword(1)),
        new: Some(Value::dword(0)),
    };
    offer(1, proxy_leftover(), vec![planned])
}

/// An offer of this entry as the repair makes it.
fn offer_of(entry: &'static str) -> Event {
    offers_of(entry).remove(0)
}

fn offers_of(entry: &'static str) -> Vec<Event> {
    let one = |cause, origin, old| {
        let entry = catalogue::find(entry).unwrap();
        let fix = fix(entry.id);
        let planned = Planned {
            target: fix.targets[0].clone(),
            new: Some(entry.new_value(&old).unwrap()),
            old: Some(old),
        };
        let finding = Finding {
            origin,
            ..guess(cause, Remedy::AskFirst(fix, Why::Unlikely))
        };
        offer(4, finding, vec![planned])
    };
    let leftover = Some(Origin::Leftover);
    let offer = match entry {
        "adapter_restart" => return adapter_causes().map(adapter_offer).into(),
        "user_proxy_off" => proxy_offer(),
        "adapter_dns_automatic" => dns_offer(),
        "winsock_reset" => winsock_offer(),
        "hosts_line_off" => hosts_offer(),
        "user_proxy_script_off" => {
            let script = Value::Registry {
                kind: 1,
                data: Bytes(vec![0x68, 0, 0, 0]),
            };
            let address = LONG_SCRIPT.into();
            one(Cause::ProxyScript { address }, leftover, script)
        }
        "winhttp_proxy_off" => {
            let server = "192.0.2.7:3128".to_owned();
            let proxy = Value::Proxy {
                server: server.clone(),
                bypass: None,
            };
            one(Cause::ServiceProxy { server }, leftover, proxy)
        }
        "dns_cache_flush" => one(Cause::DnsCache, None, Value::Unknown),
        _ => panic!("say here how {entry} is offered"),
    };
    vec![offer]
}

/// Longer than what the page and the worker show of a value.
const LONG_SCRIPT: &str = "http://192.0.2.7:8080/made/up/folder/with/a/long/name/and/another/folder/in/it/\
                           settings-of-the-network.pac?computer=example&user=nobody";

fn hosts_offer() -> Event {
    let site = "www.microsoft.com";
    let targets = [
        Target::HostsLine { line: 11 },
        Target::HostsLine { line: 12 },
    ];
    let entries = [(11, "0.0.0.0"), (12, "::")].map(|(line, address)| HostsEntry {
        line,
        address: ip(address),
        names: vec![site.into()],
    });
    let finding = guess(
        Cause::HostsLines {
            site,
            lines: entries.to_vec(),
        },
        Remedy::Offer(Fix {
            entry: "hosts_line_off",
            targets: targets.to_vec(),
        }),
    );
    let line = |text: &str| Some(Value::Line(Bytes(text.into())));
    let [first, second] = targets;
    let changes = vec![
        Planned {
            target: first,
            old: line("0.0.0.0 www.microsoft.com"),
            new: line("# 0.0.0.0 www.microsoft.com"),
        },
        Planned {
            target: second,
            old: line(":: www.microsoft.com"),
            new: line("# :: www.microsoft.com"),
        },
    ];
    offer(5, finding, changes)
}

/// Every cause for which `diagnose` offers to restart the adapter.
fn adapter_causes() -> [Cause; 6] {
    let adapter = || "Ethernet 2".to_owned();
    [
        Cause::Adapter { adapter: adapter() },
        Cause::NoAddress { adapter: adapter() },
        Cause::SameAddress {
            adapter: adapter(),
            ip: ip("192.0.2.15"),
        },
        Cause::NoGateway { adapter: adapter() },
        Cause::GatewaySilent {
            adapter: adapter(),
            ip: ip("192.0.2.1"),
        },
        Cause::NoDnsServers { adapter: adapter() },
    ]
}

fn adapter_offer(cause: Cause) -> Event {
    let target = Target::Adapter {
        adapter: LOCAL.into(),
    };
    let fix = Fix {
        entry: "adapter_restart",
        targets: vec![target.clone()],
    };
    let planned = Planned {
        target,
        old: Some(Value::AdapterUp),
        new: Some(Value::Done),
    };
    offer(6, guess(cause, Remedy::Offer(fix)), vec![planned])
}

fn dns_offer() -> Event {
    let target = Target::AdapterDns {
        adapter: LOCAL.into(),
        family: IpFamily::V4,
    };
    let finding = Finding {
        step: Step::Dns,
        cause: Cause::DnsServers {
            adapter: "Wi-Fi".into(),
            servers: vec![ip("127.0.0.1")],
        },
        certainty: Certainty::Sure,
        origin: Some(Origin::Leftover),
        remedy: Remedy::Offer(Fix {
            entry: "adapter_dns_automatic",
            targets: vec![target.clone()],
        }),
    };
    let planned = Planned {
        target,
        old: Some(Value::Servers("127.0.0.1".into())),
        new: Some(Value::Absent),
    };
    offer(2, finding, vec![planned])
}

fn winsock_offer() -> Event {
    let fix = fix("winsock_reset");
    let planned = Planned {
        target: Target::WinsockCatalog,
        old: Some(Value::Unknown),
        new: Some(Value::Done),
    };
    offer(
        3,
        guess(Cause::Winsock, Remedy::AskFirst(fix, Why::Unlikely)),
        vec![planned],
    )
}

fn guess(cause: Cause, remedy: Remedy) -> Finding {
    Finding {
        step: Step::Site,
        cause,
        certainty: Certainty::Possible,
        origin: None,
        remedy,
    }
}

/// Something of everything: likely and possible causes, with and without a repair, and gaps.
fn many_findings() -> Vec<Finding> {
    let unread = |part, status| guess(Cause::Unread { part, status }, Remedy::Nothing(Why::Unread));
    vec![
        unread(Part::Management, "access_denied"),
        unread(Part::Tunnels, "timeout"),
        Finding {
            step: Step::Proxy,
            cause: Cause::Proxy {
                server: "proxy.example.com:3128".into(),
                status: None,
            },
            certainty: Certainty::Likely,
            origin: Some(Origin::Unclear),
            remedy: Remedy::AskFirst(fix("user_proxy_off"), Why::MayBeOnPurpose),
        },
        guess(
            Cause::Tunnel {
                adapter: "Work".into(),
                description: "Example VPN Adapter".into(),
                up: false,
                carries_internet: false,
            },
            Remedy::Nothing(Why::NoEntry),
        ),
        guess(
            Cause::DnsCache,
            Remedy::AskFirst(fix("dns_cache_flush"), Why::Unlikely),
        ),
    ]
}

fn in_effect(change: u64, session: u64, entry: &str) -> InEffect {
    let target = catalogue::find(entry).and_then(|entry| entry.target.fixed());
    let line = u32::try_from(change).unwrap();
    InEffect {
        session: SessionId(session),
        change: ChangeId(change),
        entry: EntryId(entry.into()),
        target: target.unwrap_or(Target::HostsLine { line }),
    }
}

/// The repair names the adapter as the person knows it.
fn dns_in_effect(change: u64, adapter: &str, family: IpFamily) -> InEffect {
    InEffect {
        target: Target::AdapterDns {
            adapter: adapter.into(),
            family,
        },
        ..in_effect(change, 5, "adapter_dns_automatic")
    }
}

fn trouble(trouble: Trouble) -> Event {
    Event::Trouble {
        scope: Scope::System,
        trouble,
    }
}

fn change(state: State, fault: Option<Fault>) -> Event {
    Event::Change {
        scope: Scope::User,
        session: SessionId(7),
        change: ChangeId(7),
        state,
        fault,
    }
}

fn found(reach: Reach, findings: Vec<Finding>) -> Event {
    Event::Found { reach, findings }
}

/// The facts of a network that works up to the sites.
fn facts(site: Https) -> Vec<Event> {
    let link = Link {
        adapter: "Wi-Fi".into(),
        guid: Some(LOCAL.into()),
        kind: AdapterKind::Wifi,
        up: true,
        problem: None,
    };
    let address = Address {
        adapter: "Wi-Fi".into(),
        ip: ip("192.0.2.15"),
        kind: AddressKind::Private,
        duplicate: false,
    };
    let gateway = Gateway {
        adapter: "Wi-Fi".into(),
        ip: ip("192.0.2.1"),
        answers: Some(true),
    };
    [
        Fact::Link(Answer::Data(vec![link])),
        Fact::Addresses(Answer::Data(vec![address])),
        Fact::Gateways(Answer::Data(vec![gateway])),
        Fact::SystemDns(Answer::Data(Lookup::Resolved(vec![
            "192.0.2.80".parse().unwrap(),
        ]))),
        Fact::Https(Answer::Data(site)),
    ]
    .map(Event::Fact)
    .into()
}

fn computer() -> [Computer; 5] {
    const GB: u64 = 1 << 30;
    [
        Computer::Memory(Answer::Data(Memory {
            total_bytes: 16 * GB,
            free_bytes: 51 * GB / 10,
        })),
        Computer::Power(Answer::Data(PowerPlan {
            id: PowerPlan::STANDARD[0].into(),
            name: None,
            kind: Some(PlanKind::Balanced),
        })),
        Computer::Cores(Answer::Data(6)),
        Computer::Gpus(Answer::Data(vec![Gpu {
            name: "Radeon RX 6600".into(),
            pci: Some(mend_core::probe::passport::PciId {
                vendor: 0x1002,
                device: 0x73ff,
            }),
            driver_version: Some("32.0.12033.1030".into()),
            problem: None,
            basic_driver: false,
        }])),
        Computer::Disks(Answer::Data(vec![Disk {
            root: "C:\\".into(),
            system: true,
            space: Answer::Data(Space {
                total_bytes: 476 * GB,
                free_bytes: 118 * GB,
            }),
        }])),
    ]
}

/// A page that has heard these events, with all facts about the computer.
fn after(language: Language, events: Vec<Event>) -> Page {
    let mut page = Page::new(Words(language));
    for one in computer() {
        page.learn(one);
    }
    for event in events {
        page.hear(event);
    }
    page
}

fn hear_all(page: &mut Page, events: impl IntoIterator<Item = Event>) {
    for event in events {
        page.hear(event);
    }
}

fn broken(findings: Vec<Finding>) -> Vec<Event> {
    let mut events = facts(Https::CannotConnect);
    events.push(found(Reach::Broken, findings));
    events
}

fn works() -> Vec<Event> {
    let mut events = facts(Https::Answered(200));
    events.push(found(Reach::Works, Vec::new()));
    events
}

fn offered() -> Vec<Event> {
    let mut events = broken(vec![proxy_leftover()]);
    events.push(proxy_offer());
    events
}

/// The proxy is off, and the page looks whether it helped.
fn changed(page: &mut Page) {
    page.first();
    assert_eq!(
        page.yes(),
        Some(Say::Answer {
            offer: 1,
            yes: true
        })
    );
    page.hear(Event::Progress { step: 0, of: 1 });
    page.hear(change(State::Applied, None));
    page.hear(Event::InEffect {
        scope: Scope::User,
        changes: vec![in_effect(7, 7, "user_proxy_off")],
    });
}

/// Every state that has a look of its own.
#[allow(clippy::too_many_lines, reason = "a list")]
fn states(language: Language) -> Vec<(&'static str, Page)> {
    let after = |events| after(language, events);
    let then = |mut events: Vec<Event>, more: Vec<Event>| {
        events.extend(more);
        after(events)
    };
    let explained = || then(broken(many_findings()), vec![Event::Ended(End::Explained)]);
    let mut all = vec![("start", Page::new(Words(language)))];

    let mut arriving = Page::new(Words(language));
    computer()
        .into_iter()
        .take(3)
        .for_each(|one| arriving.learn(one));
    hear_all(
        &mut arriving,
        facts(Https::CannotConnect).into_iter().take(3),
    );
    all.push(("arriving", arriving));

    all.push(("works", then(works(), vec![Event::Ended(End::Works)])));
    all.push(("offer", after(offered())));

    let mut open = after(offered());
    open.first();
    all.push(("change", open));

    for (name, entry) in [
        ("change-system", "adapter_dns_automatic"),
        ("change-final", "winsock_reset"),
        ("change-script", "user_proxy_script_off"),
        ("change-hosts", "hosts_line_off"),
        ("change-cache", "dns_cache_flush"),
        ("change-adapter", "adapter_restart"),
        ("change-services", "winhttp_proxy_off"),
    ] {
        let mut sheet = then(broken(Vec::new()), vec![offer_of(entry)]);
        sheet.first();
        all.push((name, sheet));
    }

    all.push((
        "permission",
        then(broken(Vec::new()), vec![Event::Waiting(Wait::Elevation)]),
    ));

    let mut checking = after(offered());
    changed(&mut checking);
    checking.hear(facts(Https::CannotConnect).remove(0));
    all.push(("checking", checking));

    let mut helped = after(offered());
    changed(&mut helped);
    hear_all(&mut helped, works());
    helped.hear(Event::Checked {
        fix: fix("user_proxy_off"),
        helped: Helped::Back,
    });
    helped.hear(Event::Ended(End::Works));
    all.push(("helped", helped));

    let mut services = after(works());
    services.hear(Event::Checked {
        fix: fix("winhttp_proxy_off"),
        helped: Helped::Back,
    });
    services.hear(Event::Ended(End::Works));
    all.push(("helped-services", services));

    all.push(("explained", explained()));
    let mut findings = explained();
    findings.first();
    all.push(("findings", findings));

    all.push((
        "unknown",
        then(
            facts(Https::Failed(1)),
            vec![
                Event::Fact(Fact::Https(Answer::AccessDenied)),
                Event::Fact(Fact::SystemDns(Answer::Failed("made up".into()))),
                found(Reach::Unknown, many_findings()),
                Event::Ended(End::Unknown),
            ],
        ),
    ));
    all.push((
        "restart",
        then(broken(Vec::new()), vec![Event::Ended(End::Restart)]),
    ));

    let interrupted = || {
        vec![
            Event::InEffect {
                scope: Scope::System,
                changes: vec![
                    in_effect(4, 4, "winhttp_proxy_off"),
                    in_effect(3, 3, "hosts_line_off"),
                ],
            },
            Event::Trouble {
                scope: Scope::System,
                trouble: Trouble::MayBeUnfinished(vec![EntryId("hosts_line_off".into())]),
            },
        ]
    };
    let mut earlier = interrupted();
    earlier.extend(works());
    earlier.push(Event::Ended(End::Works));
    all.push(("cut-short", after(earlier)));

    let restarted = vec![
        trouble(Trouble::RestartDone(vec![EntryId("winsock_reset".into())])),
        Event::Ended(End::Works),
    ];
    all.push(("restarted", then(works(), restarted)));
    let restarted = vec![
        trouble(Trouble::RestartDone(vec![EntryId("winsock_reset".into())])),
        Event::Ended(End::Explained),
    ];
    all.push(("restarted-broken", then(broken(Vec::new()), restarted)));
    let mut helped = works();
    helped.push(Event::DidHelp {
        entry: None,
        helped: Helped::Back,
    });
    helped.push(Event::Ended(End::Works));
    all.push(("helped-earlier", after(helped)));

    let question = || {
        after(vec![Event::Unfinished {
            scope: Scope::System,
            change: ChangeId(4),
            target: Target::Adapter {
                adapter: "Ethernet 2".into(),
            },
            why: Open::Asks(Value::AdapterDown),
        }])
    };
    all.push(("question", question()));
    let mut asked = question();
    asked.first();
    all.push(("question-open", asked));

    let mut no_help = interrupted();
    no_help.truncate(1);
    no_help.extend(broken(Vec::new()));
    no_help.push(Event::DidNotHelp {
        scope: Scope::System,
        session: SessionId(4),
        changes: vec![ChangeId(4)],
        undo: Some(9),
    });
    let mut no_help = after(no_help);
    no_help.first();
    all.push(("no-help", no_help));

    all.push((
        "declined",
        then(
            broken(Vec::new()),
            vec![Event::Trouble {
                scope: Scope::System,
                trouble: Trouble::ElevationDeclined,
            }],
        ),
    ));
    for (name, what) in [
        ("undo-declined", Trouble::UndoDeclined),
        ("worker-lost", Trouble::WorkerLost),
        ("busy", Trouble::Busy),
        ("not-written", Trouble::JournalWrite),
    ] {
        let mut events = interrupted();
        events.truncate(1);
        events.extend(broken(Vec::new()));
        events.push(trouble(what));
        all.push((name, after(events)));
    }
    let agreed = |step| {
        let mut page = then(broken(Vec::new()), vec![hosts_offer()]);
        page.first();
        page.yes();
        for step in 0..=step {
            if step > 0 {
                page.hear(change(State::Applied, None));
            }
            page.hear(Event::Progress { step, of: 2 });
        }
        page
    };
    let mut half = agreed(1);
    half.hear(trouble(Trouble::JournalWrite));
    all.push(("half-written", half));
    let mut unrecorded = agreed(0);
    unrecorded.hear(trouble(Trouble::NotRecorded {
        change: ChangeId(20),
        state: State::Applied,
    }));
    all.push(("not-recorded", unrecorded));
    let mut lost = agreed(0);
    lost.hear(trouble(Trouble::WorkerLost));
    all.push(("lost-in-a-change", lost));
    let mut stays = after(interrupted().into_iter().take(1).collect());
    stays.hear(Event::Ended(End::Works));
    stays.changes();
    stays.pick(1);
    stays.hear(trouble(Trouble::UndoDeclined));
    all.push(("undo-refused", stays));
    all.push((
        "damaged",
        then(
            broken(Vec::new()),
            vec![Event::Trouble {
                scope: Scope::System,
                trouble: Trouble::JournalNewer { line: 41 },
            }],
        ),
    ));

    let mut undoable = vec![Event::InEffect {
        scope: Scope::System,
        changes: vec![
            in_effect(12, 12, "hosts_line_off"),
            in_effect(11, 12, "hosts_line_off"),
            dns_in_effect(6, "Wi-Fi", IpFamily::V4),
            dns_in_effect(5, "Ethernet 2", IpFamily::V4),
        ],
    }];
    undoable.extend(works());
    undoable.push(Event::Ended(End::Works));
    let mut undoable = after(undoable);
    undoable.changes();
    all.push(("changes", undoable));

    let mut about = then(works(), vec![Event::Ended(End::Works)]);
    about.about();
    all.push(("about", about));
    all.extend(question::states(language));
    all
}

/// The window without a screen, drawn by the software renderer, once its buttons can be pressed.
fn open(page: &Page, language: Language, dark: bool, size: (u32, u32)) -> MainWindow {
    let window = just_opened(page, language, dark, size);
    mock_elapsed_time(GUARD);
    window
}

/// How long the buttons of a new sheet wait.
const GUARD: Duration = Duration::from_millis(500);

fn just_opened(
    page: &Page,
    language: Language,
    dark: bool,
    (width, height): (u32, u32),
) -> MainWindow {
    // Once per thread; a second call finds the same backend there.
    let _ = slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })));
    let window = MainWindow::new().unwrap();
    let code = match language {
        Language::En => "en",
        Language::Ru => "ru",
    };
    slint::select_bundled_translation(code).unwrap();
    assert_eq!(ui::Page::get(&window).get_language(), code);
    Theme::get(&window).invoke_force(dark);
    show(&window, &View::default(), &page.view());
    window.window().set_size(PhysicalSize::new(width, height));
    window.show().unwrap();
    slint::platform::update_timers_and_animations();
    window
}

fn picture(window: &MainWindow, name: &str, dir: Option<&Path>) {
    let shot = window.window().take_snapshot().unwrap();
    let bytes = shot.as_bytes();
    assert!(
        bytes.chunks(4).any(|pixel| pixel != &bytes[..4]),
        "{name} is one flat colour"
    );
    if let Some(dir) = dir {
        let file = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, shot.width(), shot.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(bytes)
            .unwrap();
    }
}

#[test]
fn pictures() {
    let dir = std::env::var_os("OXIMEND_PICTURES").map(PathBuf::from);
    let dir = dir.as_deref();
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir).unwrap();
    }
    for (state, page) in states(Language::Ru) {
        for (dark, size, name) in [
            (false, FIRST, "light"),
            (true, FIRST, "dark"),
            (false, LEAST, "light-720x520"),
        ] {
            let window = open(&page, Language::Ru, dark, size);
            picture(&window, &format!("{state}-{name}"), dir);
        }
    }
    for (state, page) in question::guides(Language::Ru) {
        let window = open(&page, Language::Ru, false, LEAST);
        picture(&window, &format!("{state}-light-720x520"), dir);
    }
    for (state, page) in states(Language::En) {
        let is_shown = ["offer", "change", "findings"].contains(&state);
        if is_shown || state.starts_with("ask-") || state.starts_with("model-") {
            let window = open(&page, Language::En, false, LEAST);
            picture(&window, &format!("{state}-english-720x520"), dir);
        }
    }
}

fn elements(window: &MainWindow) -> Vec<ElementHandle> {
    ElementQuery::from_root(window).find_all()
}

/// Where each fact, each step and each button is. A fact reads "name: value"; its name is the key.
fn places(window: &MainWindow) -> BTreeMap<String, [i32; 4]> {
    let mut places = BTreeMap::new();
    let mut buttons = 0;
    let model = ui::Page::get(window).get_model();
    for element in elements(window) {
        let label = element.accessible_label().unwrap_or_default();
        let (at, size) = (element.absolute_position(), element.size());
        #[allow(
            clippy::cast_possible_truncation,
            reason = "tenths of a pixel on a screen"
        )]
        let place = [at.x, at.y, size.width, size.height].map(|v| (v * 10.0).round() as i32);
        let key = match element.accessible_role() {
            Some(AccessibleRole::Text) => match label.split_once(": ") {
                Some((name, _)) if !name.contains(". ") => name.to_owned(),
                _ => continue,
            },
            // It is as wide as its text and stands on the left of the line below, where nothing else is.
            Some(AccessibleRole::Button) if !model.is_empty() && label == model.as_str() => {
                continue;
            }
            // The text of a button may change, its place may not.
            Some(AccessibleRole::Button) => {
                buttons += 1;
                format!("button at {}", place[1])
            }
            _ => continue,
        };
        places.insert(key, place);
    }
    assert!(buttons > 0 && places.len() >= 10, "{places:?}");
    places
}

#[test]
fn nothing_moves_from_one_state_to_another() {
    for size in [FIRST, LEAST] {
        let mut known: BTreeMap<String, (&str, [i32; 4])> = BTreeMap::new();
        for (state, mut page) in states(Language::Ru) {
            page.close();
            // A conversation has its own page, see `tests/question.rs`.
            if page.view().talk.open {
                continue;
            }
            let window = open(&page, Language::Ru, false, size);
            for (name, place) in places(&window) {
                let (first, before) = *known.entry(name.clone()).or_insert((state, place));
                assert_eq!(
                    before, place,
                    "{name} moved from {first} to {state} at {size:?}"
                );
            }
        }
        // Nine facts and steps, the button of the field, the two of the card, the changes, the line at the bottom.
        assert_eq!(known.len(), 14, "{known:?}");
    }
}

fn press(window: &MainWindow, key: Key) {
    let text = SharedString::from(key);
    let window = window.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// Counts what the buttons do instead of doing it.
fn listen(window: &MainWindow) -> Rc<RefCell<BTreeSet<String>>> {
    let heard = Rc::new(RefCell::new(BTreeSet::new()));
    let page = ui::Page::get(window);
    let tell = |name: &'static str| {
        let heard = heard.clone();
        move || {
            heard.borrow_mut().insert(name.to_owned());
        }
    };
    page.on_first(tell("first"));
    page.on_second(tell("second"));
    page.on_yes(tell("yes"));
    page.on_no(tell("no"));
    page.on_changes(tell("changes"));
    page.on_about(tell("about"));
    page.on_close(tell("close"));
    page.on_ask(tell("ask"));
    page.on_open_model(tell("model"));
    page.on_ask_more(tell("ask more"));
    page.on_stop(tell("stop"));
    page.on_agree(tell("agree"));
    page.on_disagree(tell("disagree"));
    page.on_put_away(tell("put away"));
    let rows = heard.clone();
    page.on_pick(move |row| {
        rows.borrow_mut().insert(format!("row {row}"));
    });
    heard
}

#[test]
fn the_keyboard_reaches_every_button_and_each_has_a_name() {
    for size in [FIRST, LEAST] {
        for (state, page) in states(Language::Ru) {
            // Slint tells only of what is not scrolled away, so the buttons are counted where all of them show.
            let tall = open(&page, Language::Ru, false, (size.0, 2000));
            for one in elements(&tall) {
                let label = one.accessible_label().unwrap_or_default();
                assert!(
                    label.is_empty() || one.accessible_role() != Some(AccessibleRole::None),
                    "{state}: \"{label}\" is read twice"
                );
            }
            let mut names = BTreeSet::new();
            let live = elements(&tall)
                .iter()
                .filter(|one| {
                    one.accessible_role() == Some(AccessibleRole::Button)
                        && one.accessible_enabled() == Some(true)
                })
                .inspect(|one| {
                    let name = one.accessible_label().unwrap_or_default();
                    assert!(!name.is_empty(), "{state}: a button without a name");
                    assert!(names.insert(name.clone()), "{state}: two are named {name}");
                })
                .count();
            assert!(live > 0, "{state}");
            let window = open(&page, Language::Ru, false, size);
            // An empty field takes the keyboard back from its button.
            let ui = ui::Page::get(&window);
            ui.set_words("made up".into());
            ui.set_more("made up".into());
            // The one button that calls nobody: it only puts the keyboard into the field.
            let mut answer = ui.get_answer();
            answer.tells = false;
            ui.set_answer(answer);
            let heard = listen(&window);
            // Between the buttons lies the field. Enter there does what its button does.
            for _ in 0..live + 3 {
                press(&window, Key::Tab);
                press(&window, Key::Return);
            }
            assert_eq!(heard.borrow().len(), live, "{state}: {heard:?}");
            heard.borrow_mut().clear();
            press(&window, Key::Escape);
            let closed = heard.borrow().contains("close");
            assert_eq!(closed, page.view().sheet.is_some(), "{state}");
        }
    }
}

/// WCAG 2 contrast of two opaque colours.
fn contrast(a: Color, b: Color) -> f64 {
    let light = |c: Color| {
        let part = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(c.red()) + 0.7152 * part(c.green()) + 0.0722 * part(c.blue())
    };
    let (a, b) = (light(a) + 0.05, light(b) + 0.05);
    a.max(b) / a.min(b)
}

#[test]
fn text_has_contrast_of_4_5() {
    let page = Page::new(Words(Language::Ru));
    for dark in [false, true] {
        let window = open(&page, Language::Ru, dark, FIRST);
        let theme = Theme::get(&window);
        let accent = theme.get_accent();
        let grounds = [
            ("page", theme.get_page()),
            ("card", theme.get_card()),
            ("tint", accent.tint),
            ("control", theme.get_control()),
            ("hover", theme.get_control_hover()),
            ("pressed", theme.get_control_pressed()),
            ("track", theme.get_track()),
        ];
        let mut pairs = vec![
            ("ink on accent", accent.ink, accent.fill),
            ("ink on hover", accent.ink, accent.hover),
            ("ink on pressed", accent.ink, accent.pressed),
            (
                "notice on its fill",
                theme.get_notice(),
                theme.get_notice_fill(),
            ),
            ("accent text", accent.text, accent.tint),
            ("text on notice", theme.get_text(), theme.get_notice_fill()),
            (
                "soft text on notice",
                theme.get_text_soft(),
                theme.get_notice_fill(),
            ),
        ];
        for (_, ground) in grounds {
            pairs.push(("text", theme.get_text(), ground));
            pairs.push(("soft text", theme.get_text_soft(), ground));
        }
        for (_, ground) in &grounds[..3] {
            pairs.push(("notice", theme.get_notice(), *ground));
        }
        for (name, front, back) in pairs {
            let ratio = contrast(front, back);
            assert!(
                ratio >= 4.5,
                "dark={dark}: {name} {front} on {back} is {ratio:.2}"
            );
        }
    }
}

#[test]
fn no_text_is_smaller_than_12_px() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut sizes = 0;
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if path.extension() != Some("slint".as_ref()) {
            continue;
        }
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            if !line.contains("-size:") {
                continue;
            }
            for number in line.split(|c: char| !c.is_ascii_alphanumeric()) {
                if let Some(px) = number.strip_suffix("px")
                    && let Ok(px) = px.parse::<u32>()
                {
                    assert!(px >= 12, "{}: {line}", path.display());
                    sizes += 1;
                }
            }
        }
    }
    assert!(sizes >= 3, "the sizes were not found");
}

/// All keys the code can ask for: those of the variants, and those written out in the source.
fn keys() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let of_variants = [
        words::CAUSES,
        words::PARTS,
        words::WHYS,
        words::HELPED,
        words::STATES,
        words::FAULTS,
        words::REASONS,
        words::TROUBLES,
        words::OPENS,
        words::PLANS,
        words::OVERS,
        words::ABSENTS,
        words::MODEL_FAULTS,
    ];
    for key in of_variants.concat() {
        keys.extend(key.split(' ').map(String::from));
    }
    let titled = words::CAUSES.iter().chain(words::OVERS);
    keys.extend(titled.map(|key| format!("{key}.title")));
    keys.extend(
        Check::ALL
            .iter()
            .map(|check| format!("look.{}", check.id())),
    );
    for guide in Guide::ALL {
        keys.insert(format!("guide.{}.title", guide.id()));
        // Whether both languages have the same steps is seen from the keys that nobody asks for.
        let steps = Words(Language::En).guide(*guide).len();
        assert!((2..=5).contains(&steps), "{guide:?}: {steps}");
        keys.extend((1..=steps).map(|step| format!("guide.{}.{step}", guide.id())));
    }
    keys.extend(question::NOTICES.map(|name| format!("seen.{name}")));
    keys.extend(question::NOTICES.map(|name| format!("brief.{name}")));
    for check in Check::ALL {
        keys.insert(format!("check.{}", check.id()));
        keys.insert(format!("check.{}.good", check.id()));
        // Free space, memory and the list of programs are good or not.
        if !matches!(check, Check::DiskSpace | Check::Memory | Check::Startup) {
            keys.insert(format!("check.{}.open", check.id()));
        }
    }
    keys.extend(words::PLANS.iter().map(|key| format!("{key}.brief")));
    for sheet in ["fetching", "checking", "trying", "ready"] {
        keys.insert(format!("sheet.model.{sheet}.title"));
    }
    for status in [
        "partial",
        "empty",
        "access_denied",
        "timeout",
        "unsupported",
        "failed",
    ] {
        keys.insert(format!("answer.{status}"));
    }
    for entry in ENTRIES {
        for what in ["title", "what", "apply", "done"] {
            keys.insert(format!("entry.{}.{what}", entry.id));
        }
    }
    for form in ["one", "few", "many"] {
        keys.insert(format!("pc.cores.{form}"));
    }
    let source = concat!(
        include_str!("page.rs"),
        include_str!("page/question.rs"),
        include_str!("words.rs")
    );
    for literal in source.split('"').skip(1).step_by(2) {
        for key in literal.split(' ') {
            let is_key = key.split('.').count() > 1
                && key.split('.').all(|part| {
                    !part.is_empty()
                        && part
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                });
            if is_key {
                keys.insert(key.into());
            }
        }
    }
    // A status of the page is asked for by one name and has a title too.
    let status = include_str!("page.rs").split("both(\"").skip(1);
    for name in status.map(|rest| rest.split('"').next().unwrap()) {
        keys.insert(name.into());
        keys.insert(format!("{name}.title"));
    }
    // Those without a dot that are asked for in another way.
    keys.extend(["caution", "no_help"].map(String::from));
    keys
}

#[test]
fn every_text_is_there_in_both_languages() {
    let keys = keys();
    assert!(keys.len() > 200);
    let [en, ru] = [Language::En, Language::Ru]
        .map(|language| words::lines(language).collect::<BTreeMap<_, _>>());
    for key in &keys {
        let en = en
            .get(key.as_str())
            .unwrap_or_else(|| panic!("{key} has no English text"));
        let ru = ru
            .get(key.as_str())
            .unwrap_or_else(|| panic!("{key} has no Russian text"));
        for place in ["{0}", "{1}", "{2}", "{3}"] {
            assert_eq!(en.contains(place), ru.contains(place), "{key}");
        }
        assert!(!en.is_empty() && !ru.is_empty(), "{key}");
    }
    let known: BTreeSet<_> = en
        .keys()
        .chain(ru.keys())
        .map(|key| (*key).to_owned())
        .collect();
    let unused: Vec<_> = known.difference(&keys).collect();
    assert!(unused.is_empty(), "nobody asks for {unused:?}");
}

/// The page has four lines for them at 720x520, three when the last repair is mentioned below.
#[test]
fn texts_of_the_page_fit_into_their_place() {
    for language in [Language::En, Language::Ru] {
        for (key, text) in words::lines(language) {
            let most = match key.split('.').next().unwrap() {
                "entry" | "sheet" => continue,
                _ if key.rsplit('.').next() == Some("title") => 36,
                "now" | "wait" | "end" | "trouble" | "reason" | "state" | "undo_stop" | "help"
                | "over" | "seen" => 165,
                "cause" => 200,
                _ => continue,
            };
            let length = text.chars().count();
            assert!(length <= most, "{key}: {length} characters, {most} fit");
        }
    }
}

#[test]
fn every_event_says_something_or_changes_nothing() {
    for language in [Language::En, Language::Ru] {
        for (state, page) in states(language) {
            let view = page.view();
            assert!(
                !view.status.title.is_empty() && !view.status.text.is_empty(),
                "{state}"
            );
            let texts = [&view.status.title, &view.status.text, &view.status.earlier];
            assert!(
                texts.iter().all(|text| !text.contains('{')),
                "{state}: {texts:?}"
            );
            for line in &view.lines {
                assert!(!line.text.is_empty() && !line.text.contains('{'), "{state}");
            }
            if view.talk.answered {
                let card = &view.answer;
                assert!(!card.title.is_empty() && !card.lead.is_empty(), "{state}");
                let texts = [&card.title, &card.lead, &card.first, &card.note];
                assert!(texts.iter().all(|text| !text.contains('{')), "{state}");
            }
            if let Some(sheet) = view.sheet {
                assert!(!sheet.title.is_empty() && !sheet.no.is_empty(), "{state}");
            }
        }
    }
    let words = Words(Language::Ru);
    let clock = guess(
        Cause::Certificate {
            fault: CertificateFault::Date,
        },
        Remedy::Nothing(Why::NoEntry),
    );
    assert_ne!(
        words.finding(&clock).0,
        words
            .finding(&guess(
                Cause::Certificate {
                    fault: CertificateFault::Name
                },
                Remedy::Nothing(Why::NoEntry)
            ))
            .0
    );
    let lines = vec![HostsEntry {
        line: 3,
        address: ip("0.0.0.0"),
        names: vec!["learn.microsoft.com".into()],
    }];
    let hosts = guess(
        Cause::HostsLines {
            site: "learn.microsoft.com",
            lines,
        },
        Remedy::Nothing(Why::Managed),
    );
    assert!(words.finding(&hosts).1.contains("learn.microsoft.com"));
    let long = words
        .trouble(&Trouble::NotRecorded {
            change: ChangeId(1),
            state: State::Unclear,
        })
        .1;
    assert!(!long.contains('\u{2026}'), "{long}");
}

#[test]
fn nothing_is_agreed_to_without_the_sheet() {
    let mut page = after(Language::Ru, offered());
    assert_eq!(page.yes(), None, "no sheet is open");
    assert_eq!(page.first(), None, "it opens the sheet");
    page.close();
    assert!(page.view().sheet.is_none());
    assert_eq!(
        page.view().status.first,
        Words(Language::Ru).get("button.repair"),
        "the offer stays"
    );
    page.first();
    assert_eq!(
        page.no(),
        Some(Say::Answer {
            offer: 1,
            yes: false
        })
    );
    assert_eq!(page.yes(), None, "a second click finds nothing");
    assert_eq!(page.first(), None);
}

#[test]
fn a_change_that_did_not_help_is_told_until_the_end() {
    let words = Words(Language::Ru);
    let mut page = after(Language::Ru, offered());
    changed(&mut page);
    assert_eq!(page.view().status.title, words.get("now.progress.title"));
    hear_all(&mut page, broken(vec![proxy_leftover()]));
    assert_eq!(page.view().status.title, words.get("now.again.title"));
    page.hear(Event::Checked {
        fix: fix("user_proxy_off"),
        helped: Helped::NoHelp,
    });
    page.hear(change(State::NotVerified, None));
    page.hear(change(State::Undone, None));
    page.hear(Event::InEffect {
        scope: Scope::User,
        changes: Vec::new(),
    });
    hear_all(&mut page, broken(Vec::new()));
    page.hear(Event::Ended(End::Explained));
    let earlier = page.view().status.earlier;
    let failed = words.helped(Helped::NoHelp, "user_proxy_off");
    let back = words.get("state.undone");
    assert_eq!(earlier, format!("{failed} {back}"));
    assert!(!page.view().changed);
    assert_eq!(page.second(), Some(Say::Again));
    assert_eq!(page.view().status.earlier, "");
}

#[test]
fn a_trouble_waits_to_be_read_and_the_offer_behind_it_stays() {
    let words = Words(Language::Ru);
    let mut page = after(Language::Ru, Vec::new());
    let declined = || Event::Trouble {
        scope: Scope::System,
        trouble: Trouble::Declined,
    };
    page.hear(declined());
    page.hear(declined());
    page.hear(Event::Trouble {
        scope: Scope::System,
        trouble: Trouble::Refused(Reason::StillRunning),
    });
    hear_all(&mut page, offered());
    assert_eq!(page.view().status.text, words.get("trouble.declined"));
    assert_eq!(page.first(), None);
    assert!(page.view().sheet.is_none());
    page.second();
    assert_eq!(page.view().status.text, words.get("reason.still_running"));
    page.second();
    assert_eq!(page.view().status.first, words.get("button.repair"));
}

/// What the next start hears when the window was closed in the middle of a change.
#[test]
fn a_change_cut_short_by_closing_is_explained_at_the_next_start() {
    let words = Words(Language::Ru);
    let mut page = after(
        Language::Ru,
        vec![Event::Trouble {
            scope: Scope::System,
            trouble: Trouble::MayBeUnfinished(Vec::new()),
        }],
    );
    assert_eq!(
        page.view().status.title,
        words.get("now.looking.title"),
        "the run cannot take the click yet"
    );
    page.hear(Event::Ended(End::Works));
    assert_eq!(
        page.view().status.title,
        words.get("trouble.may_be_unfinished.title")
    );
    assert_eq!(page.first(), Some(Say::Look));

    page.hear(Event::Unfinished {
        scope: Scope::System,
        change: ChangeId(5),
        target: Target::HostsLine { line: 11 },
        why: Open::Asks(Value::Extended),
    });
    assert_eq!(page.first(), None);
    assert_eq!(
        page.view().sheet.unwrap().lead,
        words.get("unfinished.hosts")
    );
    assert_eq!(
        page.yes(),
        Some(Say::Settle {
            change: ChangeId(5),
            finish: true
        })
    );
}

#[test]
fn one_change_is_undone_and_the_others_of_its_session_stay() {
    let mut page = after(
        Language::Ru,
        vec![Event::InEffect {
            scope: Scope::System,
            changes: vec![
                in_effect(6, 5, "hosts_line_off"),
                in_effect(5, 5, "winhttp_proxy_off"),
                in_effect(2, 2, "winhttp_proxy_off"),
            ],
        }],
    );
    page.changes();
    assert_eq!(page.pick(0), None, "the run is at work");
    page.hear(Event::Ended(End::Works));
    let undo = |keep: &[u64]| {
        Some(Say::Undo {
            scope: Scope::System,
            session: SessionId(5),
            keep: keep.iter().copied().map(ChangeId).collect(),
        })
    };
    assert_eq!(page.pick(1), undo(&[6]));

    // Somebody has changed that setting. Only the other one is left, and it was to stay.
    let stopped = |change| Event::Trouble {
        scope: Scope::System,
        trouble: Trouble::UndoStopped {
            change: ChangeId(change),
            why: UndoStop::Present(Value::Absent),
        },
    };
    page.hear(stopped(5));
    page.hear(Event::Ended(End::Works));
    assert_eq!(page.first(), None);
    page.second();

    // An undo of the whole session, as after a repair that did not help.
    page.hear(proxy_offer());
    page.first();
    page.yes();
    page.hear(stopped(6));
    page.hear(Event::Ended(End::Explained));
    assert_eq!(page.first(), undo(&[6]));
}

#[test]
fn a_picked_repair_opens_by_itself() {
    let mut events = broken(many_findings());
    events.push(Event::Ended(End::Explained));
    let mut page = after(Language::Ru, events);
    page.first();
    assert_eq!(page.pick(1), None, "nothing to change there");
    assert_eq!(page.pick(0), Some(Say::Pick(fix("user_proxy_off"))));
    hear_all(&mut page, broken(many_findings()));
    page.hear(proxy_offer());
    assert_eq!(
        page.view().sheet.unwrap().yes,
        Words(Language::Ru).get("entry.user_proxy_off.apply")
    );
}

#[test]
fn an_answer_that_was_refused_never_reads_as_nothing() {
    let words = Words(Language::Ru);
    let mut page = Page::new(words);
    page.learn(Computer::Gpus(Answer::Empty));
    page.learn(Computer::Cores(Answer::Timeout));
    page.learn(Computer::Disks(Answer::Data(Vec::new())));
    let facts = page.view().facts;
    assert_eq!(facts[3].value, words.get("pc.none"));
    assert_eq!(facts[2].value, words.get("pc.unread"));
    assert_eq!(facts[1].value, words.get("pc.unread"));
    assert_eq!(facts[0].value, "", "nobody has answered yet");
}

#[test]
fn numbers_are_written_as_people_read_them() {
    let (en, ru) = (Words(Language::En), Words(Language::Ru));
    let megabytes = |count: u64| count << 20;
    assert_eq!(ru.gigabytes(megabytes(11_162)), "10,9");
    assert_eq!(en.gigabytes(megabytes(11_162)), "10.9");
    assert_eq!(ru.gigabytes(megabytes(16 * 1024)), "16");
    assert_eq!(ru.gigabytes(megabytes(476 * 1024 + 700)), "476");
    let cores = [1, 2, 6, 11, 12, 21, 24].map(|count| {
        ru.cores(count)
            .split_once(' ')
            .unwrap()
            .1
            .chars()
            .last()
            .unwrap()
    });
    let [one, few, many] = [1, 2, 6].map(|count| ru.cores(count).chars().last().unwrap());
    assert_eq!(cores, [one, few, many, many, many, one, few]);
}

/// The marks of the way end at the first break, and a step that kept silent was passed when sites open.
#[test]
fn the_way_shows_one_break() {
    use ui::Mark::{Bad, Good, Unknown, Waiting};
    let marks = |events| {
        after(Language::Ru, events)
            .view()
            .stops
            .map(|stop| stop.mark)
    };
    let silent = |answers| {
        Event::Fact(Fact::Gateways(Answer::Data(vec![Gateway {
            adapter: "Wi-Fi".into(),
            ip: ip("192.0.2.1"),
            answers,
        }])))
    };
    assert_eq!(marks(broken(Vec::new())), [Good, Good, Good, Bad]);
    let mut dead = facts(Https::NameNotResolved);
    dead.push(silent(Some(false)));
    dead.push(Event::Fact(Fact::SystemDns(Answer::Timeout)));
    assert_eq!(marks(dead), [Good, Bad, Waiting, Waiting]);
    let mut quiet = facts(Https::Answered(200));
    quiet.push(silent(None));
    assert_eq!(marks(quiet), [Good, Unknown, Good, Good]);
    let mut quiet = facts(Https::Answered(200));
    quiet.push(silent(None));
    quiet.push(found(Reach::Works, Vec::new()));
    assert_eq!(marks(quiet), [Good, Good, Good, Good]);
}

/// Its agree button would lie where "Close" was a moment ago.
#[test]
fn a_question_never_takes_the_place_of_an_open_sheet() {
    let no_help = || Event::DidNotHelp {
        scope: Scope::System,
        session: SessionId(4),
        changes: vec![ChangeId(4)],
        undo: Some(9),
    };
    let unfinished = || Event::Unfinished {
        scope: Scope::System,
        change: ChangeId(4),
        target: Target::HostsLine { line: 11 },
        why: Open::Asks(Value::Extended),
    };
    for question in [proxy_offer, no_help, unfinished] {
        let mut page = after(Language::En, broken(many_findings()));
        page.hear(Event::Ended(End::Explained));
        page.first();
        assert!(page.pick(0).is_some());
        page.about();
        page.hear(question());
        assert!(page.view().sheet.unwrap().about, "the sheet stays");
        assert_eq!((page.yes(), page.no()), (None, None), "it was only closed");
        assert!(page.view().sheet.is_none());
        page.first();
        assert_ne!(page.view().sheet.unwrap().yes, "");
        // Nor may another question come into this one.
        page.hear(question());
        assert!(page.view().sheet.is_none());

        // What nobody has picked waits on the page.
        let mut page = after(Language::En, broken(Vec::new()));
        page.hear(question());
        assert!(page.view().sheet.is_none());
    }
}

fn button(window: &MainWindow, name: &str) -> LogicalPosition {
    let all = elements(window);
    let found = all.iter().find(|one| {
        one.accessible_role() == Some(AccessibleRole::Button)
            && one.accessible_label().is_some_and(|label| label == name)
    });
    let found = found.unwrap_or_else(|| panic!("no button {name}"));
    let (at, size) = (found.absolute_position(), found.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn press_mouse(window: &MainWindow, position: LogicalPosition) {
    let button = PointerEventButton::Left;
    let window = window.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
}

fn release_mouse(window: &MainWindow, position: LogicalPosition) {
    let button = PointerEventButton::Left;
    let window = window.window();
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn a_click_or_a_key_from_before_the_sheet_agrees_to_nothing() {
    let mut page = after(Language::En, offered());
    page.first();
    let window = just_opened(&page, Language::En, false, FIRST);
    let heard = listen(&window);
    let yes = button(&window, "Turn off the proxy");
    // The second click of a double click, and Enter from somebody faster than the eye.
    press_mouse(&window, yes);
    release_mouse(&window, yes);
    press(&window, Key::Tab);
    press(&window, Key::Return);
    // Pressed too early, let go in time.
    press_mouse(&window, yes);
    mock_elapsed_time(GUARD);
    release_mouse(&window, yes);
    assert!(heard.borrow().is_empty(), "{heard:?}");

    press_mouse(&window, yes);
    release_mouse(&window, yes);
    assert!(heard.borrow().contains("yes"), "{heard:?}");

    // Enter that is still held down from the button before.
    heard.borrow_mut().clear();
    press(&window, Key::Tab);
    let text = SharedString::from(Key::Return);
    let held = WindowEvent::KeyPressRepeated { text };
    window.window().dispatch_event(held);
    assert!(heard.borrow().is_empty(), "{heard:?}");
    press(&window, Key::Return);
    assert!(!heard.borrow().is_empty());
}

/// An undo of a user setting asks nothing more, and its button comes into an open sheet when the check ends.
#[test]
fn an_undo_that_appears_under_a_click_waits_too() {
    let mut page = after(
        Language::En,
        vec![Event::InEffect {
            scope: Scope::User,
            changes: vec![in_effect(7, 7, "user_proxy_off")],
        }],
    );
    page.changes();
    let window = open(&page, Language::En, false, FIRST);
    let heard = listen(&window);
    let before = page.view();
    page.hear(Event::Ended(End::Works));
    show(&window, &before, &page.view());
    slint::platform::update_timers_and_animations();
    let undo = button(&window, "Undo: The proxy server is off, Proxy server");
    press_mouse(&window, undo);
    release_mouse(&window, undo);
    assert!(heard.borrow().is_empty(), "{heard:?}");
    mock_elapsed_time(GUARD);
    press_mouse(&window, undo);
    release_mouse(&window, undo);
    assert!(heard.borrow().contains("row 0"), "{heard:?}");
}

#[test]
fn both_journals_count_from_0_and_only_the_right_change_is_shown() {
    let mut page = after(
        Language::En,
        vec![
            Event::InEffect {
                scope: Scope::User,
                changes: vec![in_effect(5, 5, "user_proxy_off")],
            },
            Event::InEffect {
                scope: Scope::System,
                changes: vec![in_effect(5, 5, "hosts_line_off")],
            },
        ],
    );
    page.hear(Event::DidNotHelp {
        scope: Scope::System,
        session: SessionId(5),
        changes: vec![ChangeId(5)],
        undo: Some(1),
    });
    page.first();
    let items = page.view().sheet.unwrap().items;
    let settings: Vec<_> = items.iter().map(|one| one.setting.as_str()).collect();
    assert_eq!(settings, ["Hosts file, line 6"]);
}

/// "Nothing has changed" is for a no or a full disk before a change. After a no to an undo the change is
/// still there, and nobody knows what a lost worker has done.
#[test]
fn nothing_has_changed_is_said_only_when_it_is_true() {
    for language in [Language::En, Language::Ru] {
        let words = Words(language);
        let title = |trouble: Trouble| words.trouble(&trouble).0;
        let nothing = title(Trouble::Declined);
        assert_eq!(title(Trouble::ElevationDeclined), nothing);
        let says_so = words::TROUBLES
            .iter()
            .filter(|key| key.starts_with("trouble.declined.title "));
        assert_eq!(says_so.count(), 3, "look whether the new one is true");
        // "Could not" and "cannot" would tell of the change as not made.
        let failed = title(Trouble::NoWorker(None));
        for other in [Trouble::WorkerLost, Trouble::Busy, Trouble::UndoDeclined] {
            assert!(![&nothing, &failed].contains(&&title(other)));
        }
        let mut page = after(
            language,
            vec![Event::InEffect {
                scope: Scope::System,
                changes: vec![in_effect(5, 5, "hosts_line_off")],
            }],
        );
        page.hear(trouble(Trouble::UndoDeclined));
        let view = page.view();
        assert_eq!(view.status.title, words.get("trouble.undo_declined.title"));
        assert!(view.changed, "the text sends the person to that button");
    }
}

#[test]
fn a_change_that_waited_for_the_restart_was_not_cut_short() {
    let words = Words(Language::En);
    let mut page = after(
        Language::En,
        vec![trouble(Trouble::RestartDone(Vec::new()))],
    );
    hear_all(&mut page, works());
    page.hear(Event::Ended(End::Works));
    let status = page.view().status;
    assert_eq!(status.title, words.get("end.works.title"));
    assert_ne!(status.title, words.get("trouble.may_be_unfinished.title"));
    assert_eq!(page.first(), Some(Say::Look));
    page.hear(Event::DidHelp {
        entry: None,
        helped: Helped::Back,
    });
    page.hear(Event::Ended(End::Works));
    assert_eq!(page.view().status.earlier, "An earlier change helped.");

    let entry = Some(EntryId("user_proxy_off".into()));
    for (helped, expected) in [
        (Helped::Back, "It helped: the proxy server is off."),
        // The internet is still broken.
        (Helped::Fixed, "One cause is gone: the proxy server is off."),
    ] {
        let entry = entry.clone();
        page.hear(Event::DidHelp { entry, helped });
        assert_eq!(page.view().status.earlier, expected);
    }
}

#[test]
fn two_changes_of_a_kind_can_be_told_apart() {
    let mut page = after(
        Language::En,
        vec![Event::InEffect {
            scope: Scope::System,
            changes: vec![
                in_effect(12, 12, "hosts_line_off"),
                in_effect(11, 12, "hosts_line_off"),
                dns_in_effect(7, "Wi-Fi", IpFamily::V6),
                dns_in_effect(6, "Wi-Fi", IpFamily::V4),
                dns_in_effect(5, "Ethernet 2", IpFamily::V4),
            ],
        }],
    );
    page.changes();
    let items = page.view().sheet.unwrap().items;
    // For a screen reader the button says the setting too, see `window.slint`.
    let settings: Vec<_> = items.iter().map(|one| one.setting.as_str()).collect();
    let expected = [
        "Hosts file, line 13",
        "Hosts file, line 12",
        "DNS servers for IPv6, Wi-Fi",
        "DNS servers, Wi-Fi",
        "DNS servers, Ethernet 2",
    ];
    assert_eq!(settings, expected);
    assert_eq!(items[0].title, "The line of the hosts file is off");
    page.hear(Event::Ended(End::Works));
    let window = open(&page, Language::En, false, FIRST);
    let buttons: BTreeSet<_> = elements(&window)
        .iter()
        .filter_map(ElementHandle::accessible_label)
        .filter(|label| label.starts_with("Undo: "))
        .collect();
    assert_eq!(buttons.len(), expected.len(), "{buttons:?}");
}

#[test]
fn a_change_cut_short_names_its_setting() {
    for (target, name) in [
        (Target::HostsLine { line: 11 }, "Hosts file, line 12"),
        (
            Target::Adapter {
                adapter: "Ethernet 2".into(),
            },
            "Ethernet 2",
        ),
        (Target::WinHttpProxy, "Proxy of Windows services"),
    ] {
        let mut page = after(Language::En, Vec::new());
        page.hear(Event::Unfinished {
            scope: Scope::System,
            change: ChangeId(4),
            target,
            why: Open::Fault(Fault::Timeout),
        });
        page.first();
        assert_eq!(page.view().sheet.unwrap().items[0].title, name);
    }
}

/// The page has agreed to switch two hosts lines off.
fn two_lines() -> Page {
    let mut page = after(Language::En, vec![hosts_offer()]);
    page.first();
    assert!(page.yes().is_some());
    page
}

fn step(step: u32) -> Event {
    Event::Progress { step, of: 2 }
}

/// The journal is written before each change. What is true then depends on what was made before.
#[test]
fn a_full_disk_says_first_what_is_true_of_the_computer() {
    let words = Words(Language::En);
    let said = |mut page: Page| {
        page.hear(trouble(Trouble::JournalWrite));
        page.hear(Event::Ended(End::Explained));
        let status = page.view().status;
        (status.title.to_string(), status.text.to_string())
    };
    let nothing = (
        words.get("trouble.declined.title"),
        words.get("trouble.journal_write"),
    );
    // At the start, before the change, and when the worker first tells of one from an earlier run.
    assert_eq!(said(after(Language::En, Vec::new())), nothing);
    let mut before = two_lines();
    assert_eq!(said(two_lines()), nothing);
    before.hear(change(State::Applied, None));
    before.hear(step(0));
    assert_eq!(said(before), nothing);

    let mut half = two_lines();
    // The worker tells its steps at once and the results at the end.
    hear_all(&mut half, [step(0), step(1), change(State::Applied, None)]);
    let (title, text) = said(half);
    assert_eq!(title, "OxiMend has stopped");
    let first = "Already done: the line of the hosts file is off (line 12). ";
    assert!(text.starts_with(first), "{text}");

    // The new worker asks about an earlier change before it begins with this one.
    for finish in [true, false] {
        let mut between = two_lines();
        between.hear(unfinished());
        between.first();
        assert!(if finish { between.yes() } else { between.no() }.is_some());
        let settled = if finish {
            State::Applied
        } else {
            State::Undone
        };
        hear_all(
            &mut between,
            [
                change(settled, None),
                step(0),
                step(1),
                change(State::Applied, None),
            ],
        );
        let (_, text) = said(between);
        assert!(text.starts_with(first), "{finish}: {text}");
    }

    let mut settled = after(Language::En, vec![unfinished()]);
    settled.first();
    assert!(settled.yes().is_some());
    let (title, text) = said(settled);
    assert_eq!(title, "OxiMend has stopped");
    assert_eq!(text, words.get("trouble.journal_unsure"));
}

fn unfinished() -> Event {
    Event::Unfinished {
        scope: Scope::System,
        change: ChangeId(4),
        target: Target::HostsLine { line: 11 },
        why: Open::Asks(Value::Extended),
    }
}

/// Every trouble about one change says which, whenever the page knows it.
#[test]
fn a_trouble_names_its_change() {
    let text = |page: &Page| page.view().status.text.to_string();
    let listed = || {
        let changes = vec![
            in_effect(12, 12, "hosts_line_off"),
            in_effect(11, 12, "hosts_line_off"),
            in_effect(4, 4, "winhttp_proxy_off"),
        ];
        let scope = Scope::System;
        let mut page = after(Language::En, vec![Event::InEffect { scope, changes }]);
        page.hear(Event::Ended(End::Works));
        page
    };
    let undo = |line| {
        let mut page = listed();
        page.changes();
        assert!(page.pick(line).is_some());
        page
    };

    for (line, what) in [
        (1, "the line of the hosts file is off (line 12)"),
        (2, "the proxy of Windows services is off"),
    ] {
        let mut page = undo(line);
        page.hear(trouble(Trouble::UndoDeclined));
        let expected = format!("Still in effect: {what}. ");
        assert!(text(&page).starts_with(&expected), "{}", text(&page));
    }
    let mut stopped = undo(0);
    stopped.hear(trouble(Trouble::UndoStopped {
        change: ChangeId(12),
        why: UndoStop::Fault(Fault::Timeout),
    }));
    stopped.hear(Event::Ended(End::Works));
    assert_eq!(
        text(&stopped),
        "Hosts file, line 13: Windows took too long."
    );

    // The second of the two lines has failed, and the first stays.
    let mut half = two_lines();
    hear_all(&mut half, [step(0), step(1), change(State::Applied, None)]);
    half.hear(trouble(Trouble::UndoDeclined));
    let expected = "Still in effect: the line of the hosts file is off (line 12). ";
    assert!(text(&half).starts_with(expected), "{}", text(&half));

    let mut second = two_lines();
    second.hear(step(1));
    second.hear(trouble(Trouble::NotRecorded {
        change: ChangeId(20),
        state: State::Applied,
    }));
    let expected = "Hosts file, line 13: the change is made. ";
    assert!(text(&second).starts_with(expected), "{}", text(&second));
    let mut lost = two_lines();
    lost.hear(step(0));
    lost.hear(trouble(Trouble::WorkerLost));
    let expected = "Hosts file, line 12: whether the change was made is not known";
    assert!(text(&lost).starts_with(expected), "{}", text(&lost));

    let question = after(Language::En, vec![unfinished()]);
    assert!(text(&question).starts_with("Hosts file, line 12: OxiMend needs"));
    let mut no_help = listed();
    no_help.hear(Event::DidNotHelp {
        scope: Scope::System,
        session: SessionId(4),
        changes: vec![ChangeId(4)],
        undo: Some(1),
    });
    let expected = "It did not help: the proxy of Windows services is off. ";
    assert!(text(&no_help).starts_with(expected), "{}", text(&no_help));

    let mut cut = after(
        Language::En,
        vec![trouble(Trouble::MayBeUnfinished(vec![EntryId(
            "adapter_restart".into(),
        )]))],
    );
    cut.hear(Event::Ended(End::Works));
    let expected = "This may not be finished: restart the network adapter. ";
    assert!(text(&cut).starts_with(expected), "{}", text(&cut));
}

/// The sites open after the restart, so nothing is wrong. Only the list has to be finished.
#[test]
fn a_restart_that_helped_is_no_alarm() {
    let done = || trouble(Trouble::RestartDone(vec![EntryId("winsock_reset".into())]));
    let mut page = after(Language::En, vec![done()]);
    hear_all(&mut page, works());
    page.hear(Event::Ended(End::Works));
    let status = page.view().status;
    assert_eq!(status.mood, ui::Mood::Good);
    assert_eq!(status.title, "The internet works");
    let why = "to be checked (the network settings are reset), or OxiMend will go on";
    assert!(status.text.contains(why), "{}", status.text);
    assert_eq!(page.first(), Some(Say::Look));

    let mut page = after(Language::En, vec![done()]);
    hear_all(&mut page, broken(Vec::new()));
    page.hear(Event::Ended(End::Explained));
    let status = page.view().status;
    assert_eq!(status.mood, ui::Mood::Act);
    assert_eq!(status.title, "The computer was restarted");
    let which = "waited for that: the network settings are reset. ";
    assert!(status.text.contains(which), "{}", status.text);
}

/// A plan built on "High performance" is not that plan.
#[test]
fn a_power_plan_with_a_name_of_its_own_keeps_it() {
    let shown = |name: Option<&str>, kind| {
        let mut page = Page::new(Words(Language::En));
        page.learn(Computer::Power(Answer::Data(PowerPlan {
            id: String::new(),
            name: name.map(Into::into),
            kind,
        })));
        page.view().facts[4].value.to_string()
    };
    let high = Some(PlanKind::HighPerformance);
    assert_eq!(shown(Some("Quiet at night"), high), "Quiet at night");
    assert_eq!(shown(None, high), "High performance");
    assert_eq!(shown(None, None), "A plan of its own");
}

/// The advice stands where the person decides whether to look at the change, not only on the last sheet.
#[test]
fn a_setting_that_may_be_on_purpose_sends_to_the_administrator() {
    let mut page = after(Language::En, broken(many_findings()));
    page.hear(Event::Ended(End::Explained));
    page.first();
    let items = page.view().sheet.unwrap().items;
    let advice = "If this is a work or school computer, ask its administrator first.";
    assert!(items[0].text.contains(advice), "{}", items[0].text);
}

/// 1024x768 at 150 % leaves less than the least size of the window.
#[test]
fn a_screen_lower_than_the_page_scrolls_it() {
    let page = after(Language::En, offered());
    let window = open(&page, Language::En, false, (672, 438));
    // Top and bottom. What is out of view is not there.
    let place = |start: &str| {
        let mut all = elements(&window).into_iter();
        let one = all.find(|one| {
            let label = one.accessible_label();
            label.is_some_and(|label| label.starts_with(start))
        })?;
        let top = one.absolute_position().y;
        Some((top, top + one.size().height))
    };
    assert_eq!(place("About"), None);
    // The keyboard brings what it comes to into view.
    // The field, its button, the repair, the line at the bottom.
    for _ in 0..4 {
        press(&window, Key::Tab);
    }
    slint::platform::update_timers_and_animations();
    let (top, bottom) = place("About").unwrap();
    assert!(place("Power mode").unwrap().1 <= top, "{top}");
    assert!(bottom <= 438.0, "{bottom}");
}

/// Without the mouse the way goes on where it was: the button that has opened a sheet has the keyboard again.
#[test]
fn the_keyboard_comes_back_from_a_closed_sheet() {
    let page = Rc::new(RefCell::new(after(Language::En, offered())));
    let window = open(&page.borrow(), Language::En, false, FIRST);
    let redraw = {
        let (page, window) = (Rc::clone(&page), window.as_weak());
        Rc::new(move |act: fn(&mut Page)| {
            let before = page.borrow().view();
            act(&mut page.borrow_mut());
            show(&window.unwrap(), &before, &page.borrow().view());
        })
    };
    let opened = Rc::new(RefCell::new(0));
    let on_first = (Rc::clone(&redraw), Rc::clone(&opened));
    ui::Page::get(&window).on_first(move || {
        *on_first.1.borrow_mut() += 1;
        on_first.0(|page| {
            page.first();
        });
    });
    ui::Page::get(&window).on_close(move || redraw(Page::close));
    // Past the field and its button.
    for _ in 0..3 {
        press(&window, Key::Tab);
    }
    for times in 1..=3 {
        press(&window, Key::Return);
        slint::platform::update_timers_and_animations();
        assert_eq!(*opened.borrow(), times);
        assert!(page.borrow().view().sheet.is_some());
        mock_elapsed_time(GUARD);
        press(&window, Key::Tab);
        press(&window, Key::Escape);
        slint::platform::update_timers_and_animations();
        assert!(page.borrow().view().sheet.is_none());
    }
}

#[test]
fn only_our_own_registry_values_have_a_name() {
    let words = Words(Language::En);
    let ours = |entry| fix(entry).targets.remove(0);
    let proxy = ours("user_proxy_off");
    assert_eq!(words.setting(&proxy), "Proxy server");
    assert_eq!(
        words.setting(&ours("user_proxy_script_off")),
        "Proxy script"
    );
    let Target::RegistryValue { hive, key, name } = proxy else {
        panic!("{proxy:?}")
    };
    for (key, name) in [
        (key, "ProxyOverride".to_owned()),
        (r"Software\Example".into(), name),
    ] {
        let other = Target::RegistryValue { hive, key, name };
        assert_eq!(words.setting(&other), "A setting of Windows", "{other:?}");
    }
}

/// What the person agrees to: whether it can be undone, every value before and after, what comes next.
#[test]
#[allow(clippy::too_many_lines, reason = "a table")]
fn the_sheet_of_every_entry_says_what_will_change() {
    type Swaps = &'static [[&'static str; 4]];
    type Expected = (&'static str, bool, Swaps, &'static [&'static str]);
    const SYSTEM: &str = "note.rights.system";
    let expected: &[Expected] = &[
        (
            "user_proxy_off",
            true,
            &[[
                "Proxy server",
                "On",
                "Off",
                "The address 127.0.0.1:10809 stays saved.",
            ]],
            &["note.time.low note.undo.yes", "note.then.user"],
        ),
        (
            "user_proxy_script_off",
            true,
            &[["Proxy script", LONG_SCRIPT, "None", ""]],
            &["note.time.low note.undo.yes", "note.then.user"],
        ),
        (
            "hosts_line_off",
            true,
            &[
                [
                    "Hosts file, line 12",
                    "0.0.0.0 www.microsoft.com",
                    "Windows skips it",
                    "",
                ],
                [
                    "Hosts file, line 13",
                    ":: www.microsoft.com",
                    "Windows skips it",
                    "",
                ],
            ],
            &["note.time.low note.undo.yes", SYSTEM, "note.then.system"],
        ),
        (
            "adapter_dns_automatic",
            true,
            &[["DNS servers, Wi-Fi", "127.0.0.1", "From the network", ""]],
            &["note.time.low note.undo.yes", SYSTEM, "note.then.system"],
        ),
        (
            "dns_cache_flush",
            false,
            &[],
            &["note.time.low note.undo.no", SYSTEM, "note.then.final"],
        ),
        (
            "adapter_restart",
            false,
            &[],
            &[
                "Ethernet 2",
                "note.time.medium note.undo.no",
                SYSTEM,
                "note.then.final",
            ],
        ),
        (
            "winhttp_proxy_off",
            true,
            &[["Proxy of Windows services", "192.0.2.7:3128", "None", ""]],
            &["note.time.low note.undo.yes", SYSTEM, "note.then.services"],
        ),
        (
            "winsock_reset",
            false,
            &[],
            &["note.time.restart note.undo.no", SYSTEM, "note.then.final"],
        ),
    ];
    let words = Words(Language::En);
    let entries: Vec<_> = ENTRIES.iter().map(|entry| entry.id).collect();
    let known: Vec<_> = expected.iter().map(|one| one.0).collect();
    assert_eq!(entries, known);
    let offers = expected
        .iter()
        .flat_map(|one| offers_of(one.0).into_iter().map(move |offer| (one, offer)));
    for ((entry, undo, swaps, notes), offer) in offers {
        let mut page = after(Language::En, vec![offer]);
        page.first();
        let sheet = page.view().sheet.unwrap();
        let tag = if *undo {
            "Can be undone"
        } else {
            "Cannot be undone"
        };
        assert_eq!((sheet.tag.as_str(), sheet.undo), (tag, *undo), "{entry}");
        let shown: Vec<_> = sheet
            .swaps
            .iter()
            .map(|one| [&one.setting, &one.before, &one.after, &one.kept].map(ToString::to_string))
            .collect();
        assert_eq!(shown, *swaps, "{entry}");
        let shown: Vec<_> = sheet.notes.iter().map(|one| one.text.to_string()).collect();
        let notes: Vec<_> = notes
            .iter()
            .map(|keys| {
                if words.find(keys.split(' ').next().unwrap()).is_none() {
                    return (*keys).to_owned();
                }
                let texts: Vec<_> = keys.split(' ').map(|key| words.get(key)).collect();
                texts.join(" ")
            })
            .collect();
        assert_eq!(shown, notes, "{entry}");
        assert_eq!(sheet.title, words.get(&format!("entry.{entry}.title")));
        assert_eq!(sheet.yes, words.get(&format!("entry.{entry}.apply")));
        assert!(!sheet.caution.is_empty(), "{entry}");
    }
}

#[test]
fn sites_open_again_only_when_they_did_not() {
    let words = Words(Language::En);
    let text = |page: &Page| page.view().status.text;
    let mut page = after(Language::En, works());
    page.hear(Event::Checked {
        fix: fix("winhttp_proxy_off"),
        helped: Helped::Back,
    });
    page.hear(Event::Ended(End::Works));
    assert_eq!(text(&page), words.get("end.works"));
    let earlier = page.view().status.earlier;
    assert_eq!(earlier, words.get("helped.services"), "it claims no more");

    page.second();
    hear_all(&mut page, broken(Vec::new()));
    page.hear(Event::Ended(End::Explained));
    page.second();
    hear_all(&mut page, works());
    page.hear(Event::Ended(End::Works));
    assert_eq!(text(&page), words.get("end.works.after"));
    page.second();
    hear_all(&mut page, works());
    page.hear(Event::Ended(End::Works));
    assert_eq!(text(&page), words.get("end.works"));
}

#[test]
fn an_address_that_could_not_be_read_is_not_a_missing_one() {
    let router = |addresses| {
        let mut events = facts(Https::CannotConnect);
        events.push(Event::Fact(Fact::Addresses(addresses)));
        events.push(Event::Fact(Fact::Gateways(Answer::Empty)));
        after(Language::En, events).view().stops[1].result.clone()
    };
    let words = Words(Language::En);
    let (none, no_address) = (
        words.get("way.router.none"),
        words.get("way.router.no_address"),
    );
    for unread in [
        Answer::AccessDenied,
        Answer::Timeout,
        Answer::Failed("made up".into()),
        Answer::Partial(Vec::new()),
    ] {
        assert_eq!(router(unread), none);
    }
    assert_eq!(router(Answer::Empty), no_address);
    assert_eq!(router(Answer::Data(Vec::new())), no_address);
}

#[test]
fn a_new_check_starts_from_an_empty_way() {
    let unplugged = || {
        let link = Link {
            adapter: "Ethernet".into(),
            guid: None,
            kind: AdapterKind::Ethernet,
            up: false,
            problem: None,
        };
        Event::Fact(Fact::Link(Answer::Data(vec![link])))
    };
    let marks = |page: &Page| page.view().stops.map(|stop| stop.mark);
    // A look of its own, as after a change.
    let mut page = after(Language::En, broken(Vec::new()));
    page.hear(unplugged());
    assert_eq!(marks(&page), [ui::Mark::Waiting; 4]);
    page.hear(Event::Fact(Fact::Gateways(Answer::Empty)));
    assert_eq!(marks(&page)[0], ui::Mark::Bad, "the cable is out");
    // The person asks for it.
    let mut page = after(Language::En, works());
    page.hear(Event::Ended(End::Works));
    assert_eq!(page.second(), Some(Say::Again));
    assert_eq!(marks(&page), [ui::Mark::Waiting; 4]);
}

#[test]
fn check_again_is_the_main_button_when_the_text_advises_it() {
    let mut events = facts(Https::Failed(1));
    events.push(found(Reach::Unknown, many_findings()));
    events.push(Event::Ended(End::Unknown));
    let mut page = after(Language::En, events);
    let status = page.view().status;
    assert_eq!(
        (&*status.first, &*status.second),
        ("Check again", "Details")
    );
    assert_eq!(page.second(), None);
    assert!(page.view().sheet.is_some());
}
