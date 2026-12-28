//! The run with facts and a worker that say what the test wants. Nothing in Windows is changed.

use std::{
    env,
    fs::OpenOptions,
    os::windows::{
        fs::OpenOptionsExt,
        io::{BorrowedHandle, OwnedHandle},
    },
    process, slice,
    sync::{Mutex, mpsc::channel},
    thread::{self, JoinHandle},
};

use mend_core::{
    contract::{IpFamily, Language, Token},
    probe::{
        Answer, Limits as ProbeLimits,
        network::{AdapterKind, Https},
    },
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::*;
use crate::{
    net_facts::{each, healthy, no_site, nothing, part, proxy, tunnel, user_proxy},
    pc_support::is_disposable,
    repair::Run,
    worker::host::{self, Limits, Session},
};

/// The folders of the app and of the worker.
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let place = Self(env::temp_dir().join(format!("oximend-run-{name}-{}", process::id())));
        fs::create_dir(&place.0).unwrap();
        fs::create_dir(place.0.join("worker")).unwrap();
        place
    }

    /// A guide without a window, a worker or a journal.
    fn guide(&self) -> (Guide, Receiver<Event>, Sender<Message>) {
        let (tell, events) = channel();
        let (messages, inbox) = channel();
        let setup = Setup {
            base: self.0.clone(),
            language: Language::En,
            launch: Box::new(|_| Err(io::ErrorKind::NotFound.into())),
        };
        let tell = Box::new(move |event| drop(tell.send(event)));
        let guide = Guide::new(setup, tell, messages.clone(), inbox, Arc::default());
        (guide, events, messages)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the worker was asked, without the knocks and the lists.
type Asked = Arc<Mutex<Vec<Request>>>;
type Workers = Arc<Mutex<Vec<JoinHandle<io::Result<()>>>>>;

/// One start of the app.
struct Play {
    run: Option<Run>,
    events: Receiver<Event>,
    asked: Asked,
    looks: Arc<Mutex<u32>>,
    launches: Arc<Mutex<u32>>,
    workers: Workers,
}

impl Play {
    /// `facts` gets what the worker was asked and the number of the look, counted from 1. `news` is what the
    /// worker tells at its start, and `list` what is in effect until an undo.
    fn new(
        place: &Place,
        facts: impl Fn(&[Request], u32) -> Facts + Send + 'static,
        news: Vec<Reply>,
        list: Vec<InEffect>,
    ) -> Self {
        let (mut guide, events, messages) = place.guide();
        let (asked, looks) = (Asked::default(), Arc::new(Mutex::new(0)));
        let launches = Arc::new(Mutex::new(0));
        let (seen, count) = (Arc::clone(&asked), Arc::clone(&looks));
        guide.read = Box::new(move |messages, number| {
            *count.lock().unwrap() += 1;
            let facts = each(facts(&seen.lock().unwrap(), number));
            let many = facts.len();
            for fact in facts {
                messages.send(Message::Fact(number, fact)).unwrap();
            }
            many
        });
        let (base, heard) = (place.0.join("worker"), Arc::clone(&asked));
        let (starts, workers) = (Arc::clone(&launches), Workers::default());
        let running = Arc::clone(&workers);
        guide.setup.launch = Box::new(move |start| {
            *starts.lock().unwrap() += 1;
            let (start, base, asked) = (start.clone(), base.clone(), Arc::clone(&heard));
            let (news, list) = (news.clone(), list.clone());
            let worker = thread::spawn(move || {
                let yes = |_, _: &[String], _: &dyn Fn() -> bool| Ok(true);
                host::run(&start, &base, Limits::default(), &yes, |session| {
                    news.iter().try_for_each(|reply| session.reply(reply))?;
                    Ok(move |request: Request, session: &Session<'_>| {
                        let replies = answer(&request, &list, &asked.lock().unwrap());
                        if !matches!(request, Request::Changes) && request != KNOCK {
                            asked.lock().unwrap().push(request);
                        }
                        replies.iter().try_for_each(|reply| session.reply(reply))?;
                        session.reply(&Reply::Finished)
                    })
                })
            });
            running.lock().unwrap().push(worker);
            Ok(myself())
        });
        let shared = Arc::clone(&guide.shared);
        thread::spawn(move || guide.run());
        Self {
            run: Some(Run { messages, shared }),
            events,
            asked,
            looks,
            launches,
            workers,
        }
    }

    fn until<T>(&self, pick: impl Fn(&Event) -> Option<T>) -> T {
        let mut heard = Vec::new();
        loop {
            match self.events.recv_timeout(Duration::from_secs(30)) {
                Ok(event) => match pick(&event) {
                    Some(found) => return found,
                    None => heard.push(event),
                },
                Err(error) => panic!("{error}: {heard:#?}"),
            }
        }
    }

    fn offer(&self, entry: &str) -> u32 {
        self.until(|event| match event {
            Event::Offer(offer) => {
                assert_eq!(offer.entry.id, entry);
                Some(offer.number)
            }
            Event::Ended(end) => panic!("{end:?} and no offer of {entry}"),
            _ => None,
        })
    }

    /// The end of a run in which nothing more is offered.
    fn end(&self) -> End {
        self.until(|event| match event {
            Event::Ended(end) => Some(*end),
            Event::Offer(offer) => panic!("offered {}", offer.entry.id),
            _ => None,
        })
    }

    fn say(&self, say: Say) {
        self.run.as_ref().unwrap().say(say);
    }

    fn answer(&self, offer: u32, yes: bool) {
        self.say(Say::Answer { offer, yes });
    }

    fn asked(&self) -> Vec<Request> {
        self.asked.lock().unwrap().clone()
    }

    fn looks(&self) -> u32 {
        *self.looks.lock().unwrap()
    }

    fn launches(&self) -> u32 {
        *self.launches.lock().unwrap()
    }
}

impl Drop for Play {
    fn drop(&mut self) {
        drop(self.run.take());
        // The thread of the run is over when nobody can tell anything more.
        while self.events.recv_timeout(Duration::from_secs(30)).is_ok() {}
        // The next start would find the folder of the worker taken.
        for worker in self.workers.lock().unwrap().drain(..) {
            let _ = worker.join();
        }
    }
}

fn myself() -> OwnedHandle {
    // SAFETY: the pseudo-handle is always valid; the copy is a handle of our own.
    let copy = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()).try_clone_to_owned() };
    copy.unwrap()
}

const TOKEN: Token = Token {
    worker: 1,
    number: 1,
};

/// In effect again by the time of the first verdict.
const LATE: ChangeId = ChangeId(8);

/// Its undo ends in a fault.
const STUCK: SessionId = SessionId(9);

/// The person says no to its undo.
const KEPT: SessionId = SessionId(10);

/// A worker for which everything else goes well.
fn answer(request: &Request, list: &[InEffect], before: &[Request]) -> Vec<Reply> {
    let result = |session, change, state| {
        vec![Reply::Result {
            session,
            change,
            state,
            fault: None,
        }]
    };
    match request {
        Request::Targets { .. } => vec![Reply::Targets {
            offers: vec![contract::Offer {
                token: TOKEN,
                target: Target::Adapter { adapter: adapter() },
                present: Value::AdapterUp,
            }],
            left_out: 0,
            more: false,
        }],
        Request::Apply { plan } => {
            let state = match plan.steps[0].entry.0.as_str() {
                "winsock_reset" => State::NeedsRestart,
                _ => State::Applied,
            };
            let number = before.len() as u64 + 100;
            result(SessionId(number), ChangeId(number), state)
        }
        Request::Undo { session, .. } if *session == STUCK => vec![Reply::UndoStopped {
            change: ChangeId(STUCK.0),
            why: UndoStop::Fault(Fault::Timeout),
        }],
        Request::Undo { session, .. } if *session == KEPT => vec![Reply::Declined],
        Request::Undo { session, .. } => result(*session, ChangeId(session.0), State::Undone),
        Request::Settle { change, .. } => result(SessionId(change.0), *change, State::Undone),
        Request::Changes => {
            let undone = before.iter().any(|one| matches!(one, Request::Undo { .. }));
            let mut changes = if undone { vec![] } else { list.to_vec() };
            changes.retain(|one| one.change != LATE || !before.is_empty());
            vec![Reply::Changes { changes }]
        }
        _ if *request == KNOCK => vec![Reply::Failed(Failure::NotWaiting)],
        _ => vec![],
    }
}

/// One that is really there, because the run looks at it before it offers a restart.
fn adapter() -> String {
    let links = network::link(ProbeLimits {
        time: Duration::from_secs(20),
        items: 64,
    });
    let mut links = links.data().unwrap().iter();
    let real = links.find(|link| link.up && link.kind == AdapterKind::Ethernet);
    real.unwrap().guid.clone().unwrap()
}

fn applied(asked: &[Request], entry: &str) -> bool {
    asked.iter().any(|request| match request {
        Request::Apply { plan } => plan.steps[0].entry.0 == entry,
        _ => false,
    })
}

/// Names are found and no site opens, so the flush comes first.
fn stale() -> Facts {
    let mut facts = healthy();
    no_site(&mut facts, Https::NameNotResolved);
    part(&mut facts.link)[0].guid = Some(adapter());
    facts
}

/// Broken, and nothing to offer.
fn explained() -> Facts {
    let mut facts = healthy();
    tunnel(&mut facts, AdapterKind::Tunnel, true, true, true);
    nothing(&mut facts);
    facts
}

#[test]
fn the_flush_and_the_restart_reach_the_worker() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("steps");
    let facts = |asked: &[Request], _| {
        if applied(asked, "adapter_restart") {
            healthy()
        } else {
            stale()
        }
    };
    let play = Play::new(&place, facts, vec![], vec![]);
    play.answer(play.offer("dns_cache_flush"), true);
    let helped = |event: &Event| match event {
        Event::Checked { helped, .. } => Some(*helped),
        _ => None,
    };
    assert_eq!(play.until(helped), Helped::NoHelp);
    play.answer(play.offer("adapter_restart"), true);
    assert_eq!(play.until(helped), Helped::Back);
    assert_eq!(play.end(), End::Works);

    let apply = |entry: &str, token| Request::Apply {
        plan: Plan {
            steps: vec![Step {
                entry: EntryId(entry.into()),
                token,
                value: Value::Done,
            }],
        },
    };
    let checked = |change, verdict| Request::Checked {
        change: ChangeId(change),
        verdict,
    };
    let entry = EntryId("adapter_restart".into());
    // What cannot be undone is not asked to be.
    let expected = [
        apply("dns_cache_flush", None),
        checked(100, Verdict::NotVerified),
        Request::Targets { entry },
        apply("adapter_restart", Some(TOKEN)),
        checked(103, Verdict::Verified),
    ];
    assert_eq!(play.asked(), expected);
    assert_eq!(play.launches(), 1);
}

#[test]
fn nothing_is_changed_when_the_internet_is_back_by_the_time_of_the_answer() {
    if !is_disposable() {
        return;
    }
    for yes in [true, false] {
        let place = Place::new(&format!("back-{yes}"));
        let facts = |_: &[Request], look| if look == 1 { stale() } else { healthy() };
        let play = Play::new(&place, facts, vec![], vec![]);
        play.answer(play.offer("dns_cache_flush"), yes);
        assert_eq!(play.end(), End::Works, "{yes}");
        assert_eq!((play.looks(), play.launches()), (2, 0), "{yes}");
    }
}

#[test]
fn old_facts_are_read_again_before_a_change() {
    let place = Place::new("old");
    let (mut guide, _events, _messages) = place.guide();
    let broken = || {
        let mut facts = healthy();
        user_proxy(&mut facts, "127.0.0.1", Some(false));
        facts
    };
    let findings = diagnose(&broken());
    let read = |now: fn() -> Facts| -> Box<Read> {
        Box::new(move |messages, number| {
            let facts = each(now());
            let many = facts.len();
            for fact in facts {
                messages.send(Message::Fact(number, fact)).unwrap();
            }
            many
        })
    };
    guide.read = read(healthy);
    let needed = |guide: &mut Guide, age| {
        let mut seen = Seen {
            facts: broken(),
            at: Instant::now()
                .checked_sub(Duration::from_secs(age))
                .unwrap(),
        };
        let needed = guide.still_needed(&mut seen, Reach::Broken, &findings[0], false);
        (needed.unwrap_or(false), guide.looks)
    };
    assert_eq!(needed(&mut guide, 0), (true, 0));
    assert_eq!(needed(&mut guide, 6), (false, 1));
    guide.read = read(|| {
        let mut facts = healthy();
        user_proxy(&mut facts, "127.0.0.1", Some(false));
        facts
    });
    assert_eq!(needed(&mut guide, 6), (true, 2));
}

/// After a Winsock reset nothing is looked at or offered, whatever the person asks for, also when the app
/// itself was restarted.
#[test]
fn a_change_that_waits_for_a_restart_ends_everything_until_then() {
    if !is_disposable() {
        return;
    }
    let boot = System::boot().unwrap();
    let place = Place::new("restart");
    let facts = |_: &[Request], _| {
        let mut facts = stale();
        nothing(&mut facts);
        facts
    };
    let play = Play::new(&place, facts, vec![], vec![]);
    play.answer(play.offer("adapter_restart"), false);
    play.answer(play.offer("winsock_reset"), true);
    assert_eq!(play.end(), End::Restart);
    let looks = play.looks();
    for say in [
        Say::Again,
        Say::Look,
        Say::Pick(Fix {
            entry: "dns_cache_flush",
            targets: vec![Target::DnsCache],
        }),
    ] {
        play.say(say);
        assert_eq!(play.end(), End::Restart);
    }
    assert_eq!(play.looks(), looks);
    drop(play);

    let note = place.0.join(r"OxiMend\system-open");
    let expected = format!("{}\nwinsock_reset", boot.0);
    assert_eq!(fs::read_to_string(&note).unwrap(), expected);
    let play = Play::new(&place, facts, vec![], vec![]);
    assert_eq!(play.end(), End::Restart);
    assert_eq!((play.looks(), play.launches()), (0, 0));
    drop(play);

    // Windows was restarted since. The change is found by the worker and has helped.
    fs::write(&note, "an earlier start").unwrap();
    let play = Play::new(&place, |_, _| healthy(), earlier(), vec![]);
    play.until(|event| {
        let done = Trouble::RestartDone(Vec::new());
        matches!(event, Event::Trouble { trouble, .. } if *trouble == done).then_some(())
    });
    assert_eq!(play.end(), End::Works);
    play.say(Say::Look);
    play.until(|event| match event {
        Event::DidHelp {
            entry: None,
            helped: Helped::Back,
        } => Some(()),
        Event::Ended(end) => panic!("{end:?} without a word"),
        _ => None,
    });
    assert_eq!(play.end(), End::Works);
    assert!(!note.exists());
}

/// Only a change that waited for a restart leaves the name of a start of Windows. It was not cut short.
#[test]
fn the_next_start_tells_a_restart_from_an_interruption() {
    for (note, expected) in [
        ("an earlier start", Trouble::RestartDone(Vec::new())),
        (
            "an earlier start\nwinsock_reset",
            Trouble::RestartDone(vec![EntryId("winsock_reset".into())]),
        ),
        ("", Trouble::MayBeUnfinished(Vec::new())),
        (
            "\nhosts_line_off\nadapter_restart",
            Trouble::MayBeUnfinished(vec![
                EntryId("hosts_line_off".into()),
                EntryId("adapter_restart".into()),
            ]),
        ),
    ] {
        let place = Place::new("note");
        let (mut guide, events, _messages) = place.guide();
        fs::create_dir(guide.folder()).unwrap();
        fs::write(guide.note(), note).unwrap();
        guide.remember();
        let told: Vec<_> = events
            .try_iter()
            .filter_map(|event| match event {
                Event::Trouble { trouble, .. } => Some(trouble),
                _ => None,
            })
            .collect();
        assert_eq!(told, [expected]);
        assert!(guide.in_doubt, "the worker has to be asked");
    }
}

/// What the worker was asked to do is in the note, so the next start can say what may be unfinished.
#[test]
fn the_note_names_what_the_worker_was_asked_to_do() {
    let place = Place::new("named");
    let apply = |entry: &str| Request::Apply {
        plan: Plan {
            steps: vec![Step {
                entry: EntryId(entry.into()),
                token: None,
                value: Value::Done,
            }],
        },
    };
    let (mut guide, _events, _messages) = place.guide();
    guide.name(&apply("dns_cache_flush"));
    // The one before has ended well.
    guide.name(&apply("hosts_line_off"));
    guide.doubt();
    guide.keep_note();
    guide.name(&apply("adapter_restart"));
    guide.keep_note();
    drop(guide);

    let (mut guide, events, _messages) = place.guide();
    guide.remember();
    let named = ["hosts_line_off", "adapter_restart"].map(|id| EntryId(id.into()));
    let expected = Trouble::MayBeUnfinished(named.into());
    let told = events.try_iter().find_map(|event| match event {
        Event::Trouble { trouble, .. } => Some(trouble),
        _ => None,
    });
    assert_eq!(told, Some(expected));
}

/// Without a name of this start of Windows nobody can say that there was a restart.
#[test]
fn a_restart_is_told_only_when_it_is_known() {
    let now = |name: &str| Ok(Some(name.to_owned()));
    let unknown = Trouble::MayBeUnfinished(Vec::new());
    assert_eq!(
        meaning("one", now("one"), Vec::new()),
        Trouble::RestartFirst
    );
    assert_eq!(
        meaning("one", now("two"), Vec::new()),
        Trouble::RestartDone(Vec::new())
    );
    // The name is gone with the restart, and the worker has not been there since.
    assert_eq!(
        meaning("one", Ok(None), Vec::new()),
        Trouble::RestartDone(Vec::new())
    );
    assert_eq!(meaning("one", Err(5), Vec::new()), unknown);
    assert_eq!(meaning("", now("two"), Vec::new()), unknown);
}

/// The proxy is gone, and something else keeps the sites away.
#[test]
fn one_cause_less_is_not_told_as_the_internet_back() {
    let place = Place::new("fixed");
    let (mut guide, events, _messages) = place.guide();
    let mut broken = healthy();
    user_proxy(&mut broken, "127.0.0.1", Some(false));
    guide.waiting.push(Waiting {
        scope: Scope::User,
        session: SessionId(5),
        change: ChangeId(5),
        finding: Some(diagnose(&broken).remove(0)),
        judged: false,
        told: None,
    });
    assert!(matches!(guide.judge_earlier(&explained()), Ok(false)));
    let told = events.try_recv();
    assert!(
        matches!(&told, Ok(Event::DidHelp { entry: Some(entry), helped: Helped::Fixed })
            if entry.0 == "user_proxy_off"),
        "{told:?}"
    );
}

/// "Nothing has changed" would be false: the change is still there.
#[test]
fn a_no_to_an_undo_is_told_as_one() {
    let place = Place::new("no");
    let (mut guide, events, _messages) = place.guide();
    guide.setup.launch = Box::new(|_| {
        let code = ERROR_CANCELLED.cast_signed();
        Err(io::Error::from_raw_os_error(code))
    });
    let told = || {
        events.try_iter().find_map(|event| match event {
            Event::Trouble { trouble, .. } => Some(trouble),
            _ => None,
        })
    };
    assert!(guide.undo(Scope::System, KEPT, vec![]).is_ok());
    assert_eq!(told(), Some(Trouble::UndoDeclined));
    assert!(matches!(guide.ready(Scope::System), Ok(false)));
    assert_eq!(told(), Some(Trouble::ElevationDeclined));

    if !is_disposable() {
        return;
    }
    let play = Play::new(&place, |_, _| healthy(), vec![], vec![]);
    assert_eq!(play.end(), End::Works);
    play.say(Say::Undo {
        scope: Scope::System,
        session: KEPT,
        keep: vec![],
    });
    play.until(|event| match event {
        Event::Trouble { trouble, .. } => {
            assert_eq!(*trouble, Trouble::UndoDeclined);
            Some(())
        }
        Event::Ended(end) => panic!("{end:?} without a word"),
        _ => None,
    });
}

/// Two adapters would look the same without their names, and a GUID says nothing to the person.
#[test]
fn an_adapter_is_told_by_the_name_the_person_knows() {
    let links = network::link(ProbeLimits {
        time: Duration::from_secs(20),
        items: 64,
    });
    let mut links = links.data().unwrap().iter();
    let (guid, name) = links
        .find_map(|link| Some((link.guid.clone()?, link.adapter.clone())))
        .unwrap();
    let dns = |adapter: &str| Target::AdapterDns {
        adapter: adapter.into(),
        family: IpFamily::V6,
    };
    assert_eq!(named(dns(&guid)), dns(&name));
    let gone = "{00000000-0000-0000-0000-000000000001}";
    assert_eq!(named(dns(gone)), dns(gone));

    let place = Place::new("named");
    let (mut guide, events, _messages) = place.guide();
    let list = |adapter| {
        vec![InEffect {
            target: dns(adapter),
            ..in_effect().remove(0)
        }]
    };
    guide.told_in_effect(Scope::System, list(&guid));
    let told = events.try_recv();
    assert!(
        matches!(&told, Ok(Event::InEffect { changes, .. }) if *changes == list(&name)),
        "{told:?}"
    );
}

fn earlier() -> Vec<Reply> {
    vec![Reply::Result {
        session: SessionId(5),
        change: ChangeId(5),
        state: State::Applied,
        fault: None,
    }]
}

fn in_effect() -> Vec<InEffect> {
    vec![InEffect {
        session: SessionId(5),
        change: ChangeId(5),
        entry: EntryId("hosts_line_off".into()),
        target: Target::HostsLine { line: 0 },
    }]
}

fn did_not_help(play: &Play) -> Option<u32> {
    play.until(|event| match event {
        Event::DidNotHelp {
            scope: Scope::System,
            session: SessionId(5),
            changes,
            undo,
        } => {
            assert_eq!(*changes, [ChangeId(5)]);
            Some(*undo)
        }
        Event::Ended(end) => panic!("{end:?} without a word"),
        _ => None,
    })
}

#[test]
fn an_earlier_change_that_did_not_help_is_told_and_its_undo_offered() {
    if !is_disposable() {
        return;
    }
    let checked = Request::Checked {
        change: ChangeId(5),
        verdict: Verdict::NotVerified,
    };
    let undo = Request::Undo {
        session: SessionId(5),
        keep: vec![],
    };
    for yes in [true, false] {
        let place = Place::new(&format!("earlier-{yes}"));
        let play = Play::new(&place, until_undone, earlier(), in_effect());
        assert_eq!(play.end(), End::Explained);
        play.say(Say::Look);
        assert!(did_not_help(&play).is_some());
        // Somebody who goes away is asked again.
        play.run.as_ref().unwrap().cancel();
        assert_eq!(play.end(), End::Cancelled);
        assert_eq!(play.asked(), []);
        play.say(Say::Again);
        play.answer(did_not_help(&play).unwrap(), yes);
        if yes {
            assert_eq!(play.end(), End::Works);
            assert_eq!(play.asked(), [checked.clone(), undo.clone()]);
        } else {
            assert_eq!(play.end(), End::Explained);
            assert_eq!(play.asked(), slice::from_ref(&checked));
        }
    }
    // One that cannot be undone is told all the same.
    let place = Place::new("earlier");
    let play = Play::new(&place, until_undone, earlier(), vec![]);
    assert_eq!(play.end(), End::Explained);
    play.say(Say::Look);
    assert_eq!(did_not_help(&play), None);
    assert_eq!(play.end(), End::Explained);
}

/// Change `change` of session `session`, still there.
fn one_more(session: u64, change: u64) -> InEffect {
    InEffect {
        session: SessionId(session),
        change: ChangeId(change),
        ..in_effect().remove(0)
    }
}

/// Broken until the first undo.
fn until_undone(asked: &[Request], _: u32) -> Facts {
    let undone = asked.iter().any(|one| matches!(one, Request::Undo { .. }));
    if undone { healthy() } else { explained() }
}

#[test]
fn the_undo_of_an_unchecked_change_keeps_the_checked_ones_of_its_session() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("keep");
    let others = vec![one_more(5, 6), one_more(7, 7), one_more(5, LATE.0)];
    let list = [in_effect(), others].concat();
    let play = Play::new(&place, until_undone, earlier(), list);
    assert_eq!(play.end(), End::Explained);
    play.say(Say::Look);
    play.answer(did_not_help(&play).unwrap(), true);
    assert_eq!(play.end(), End::Works);
    let undo = Request::Undo {
        session: SessionId(5),
        keep: vec![ChangeId(6), LATE],
    };
    assert_eq!(play.asked().last(), Some(&undo));
}

#[test]
fn after_an_undo_the_next_earlier_change_is_judged_by_new_facts() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("anew");
    let mut news = earlier();
    news.push(Reply::Result {
        session: SessionId(6),
        change: ChangeId(6),
        state: State::Applied,
        fault: None,
    });
    let list = [in_effect(), vec![one_more(6, 6)]].concat();
    let play = Play::new(&place, until_undone, news, list);
    assert_eq!(play.end(), End::Explained);
    play.say(Say::Look);
    play.answer(did_not_help(&play).unwrap(), true);
    assert_eq!(play.end(), End::Works);
    let helped = Request::Checked {
        change: ChangeId(6),
        verdict: Verdict::Verified,
    };
    assert_eq!(play.asked().last(), Some(&helped));
}

/// The journal may say that the undo has begun. Only a new worker looks at that.
#[test]
fn an_undo_that_ended_in_a_fault_is_remembered_until_a_new_worker_has_looked() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("stuck");
    let facts = |asked: &[Request], _| {
        if applied(asked, "dns_cache_flush") {
            healthy()
        } else {
            stale()
        }
    };
    let play = Play::new(&place, facts, vec![], vec![]);
    play.answer(play.offer("dns_cache_flush"), false);
    play.answer(play.offer("adapter_restart"), false);
    play.end();
    play.say(Say::Undo {
        scope: Scope::System,
        session: STUCK,
        keep: vec![],
    });
    assert_eq!(play.end(), End::Explained);
    // A later change that goes well says nothing about the undo.
    play.say(Say::Again);
    play.answer(play.offer("dns_cache_flush"), true);
    assert_eq!(play.end(), End::Works);
    assert_eq!(play.launches(), 1);
    drop(play);

    let note = place.0.join(r"OxiMend\system-open");
    assert!(note.exists());
    let play = Play::new(&place, |_, _| healthy(), vec![], vec![]);
    assert_eq!(play.end(), End::Works);
    assert!(note.exists());
    play.say(Say::Look);
    assert_eq!(play.end(), End::Works);
    assert!(!note.exists());
}

/// The next start asks for the check of the change that has waited for it, whatever else is in doubt.
#[test]
fn a_change_that_waits_for_a_restart_is_named_beside_one_in_doubt() {
    if !is_disposable() {
        return;
    }
    let boot = System::boot().unwrap();
    let place = Place::new("both");
    let facts = |_: &[Request], _| {
        let mut facts = stale();
        nothing(&mut facts);
        facts
    };
    let play = Play::new(&place, facts, vec![], vec![]);
    play.answer(play.offer("adapter_restart"), false);
    play.answer(play.offer("winsock_reset"), false);
    play.end();
    play.say(Say::Undo {
        scope: Scope::System,
        session: STUCK,
        keep: vec![],
    });
    play.end();
    play.say(Say::Again);
    play.answer(play.offer("adapter_restart"), false);
    play.answer(play.offer("winsock_reset"), true);
    assert_eq!(play.end(), End::Restart);
    drop(play);
    let note = fs::read_to_string(place.0.join(r"OxiMend\system-open")).unwrap();
    assert_eq!(note, format!("{}\nwinsock_reset", boot.0));
}

#[test]
fn an_earlier_change_for_the_services_waits_until_their_proxy_is_read() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("services");
    let facts = |_: &[Request], look| {
        let mut facts = healthy();
        if look < 3 {
            proxy(&mut facts).services = Answer::AccessDenied;
        }
        facts
    };
    let mut list = in_effect();
    list[0].entry = EntryId("winhttp_proxy_off".into());
    let play = Play::new(&place, facts, earlier(), list);
    assert_eq!(play.end(), End::Works);
    play.say(Say::Look);
    assert_eq!(play.end(), End::Works);
    assert_eq!(play.asked(), []);
    play.say(Say::Again);
    assert_eq!(play.end(), End::Works);
    let checked = Request::Checked {
        change: ChangeId(5),
        verdict: Verdict::Verified,
    };
    assert_eq!(play.asked(), [checked]);
}

/// A cancelled request ends like one that was done, so nobody knows which verdict the journal has.
#[test]
fn a_cancelled_verdict_is_told_again() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("verdict");
    let (mut guide, events, _messages) = place.guide();
    assert!(matches!(guide.ready(Scope::User), Ok(true)));
    let changes = [ChangeId(5), ChangeId(6)];
    guide.waiting.extend(changes.map(|change| Waiting {
        scope: Scope::User,
        session: SessionId(5),
        change,
        finding: None,
        judged: false,
        told: None,
    }));
    guide.shared.cancelled.store(true, Ordering::SeqCst);
    let told = guide.report(Scope::User, &changes, Verdict::NotVerified);
    assert!(told.is_ok());
    assert_eq!(guide.waiting.len(), 2);
    guide.shared.cancelled.store(false, Ordering::SeqCst);
    // The internet is back meanwhile, and the verdict is still the same.
    assert!(matches!(guide.judge_earlier(&healthy()), Ok(false)));
    assert_eq!(guide.waiting.len(), 0);
    let same =
        |event: Event| matches!(event, Event::DidNotHelp { changes: of, .. } if of == changes);
    assert!(events.try_iter().any(same));
}

#[test]
fn a_cancel_does_not_lose_the_question_about_an_unfinished_change() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("question");
    let change = ChangeId(7);
    let news = vec![Reply::Question {
        change,
        target: Target::DnsCache,
        present: Value::AdapterDown,
    }];
    let play = Play::new(&place, |_, _| healthy(), news, vec![]);
    assert_eq!(play.end(), End::Works);
    let unfinished = |event: &Event| match event {
        Event::Unfinished { change, .. } => Some(*change),
        Event::Ended(end) => panic!("{end:?} without the question"),
        _ => None,
    };
    play.say(Say::Look);
    assert_eq!(play.until(unfinished), change);
    play.run.as_ref().unwrap().cancel();
    assert_eq!(play.end(), End::Cancelled);
    play.say(Say::Again);
    assert_eq!(play.until(unfinished), change);
    let finish = true;
    play.say(Say::Settle { change, finish });
    assert_eq!(play.end(), End::Works);
    assert_eq!(play.asked(), [Request::Settle { change, finish }]);
    assert_eq!(play.launches(), 1);
    play.say(Say::Again);
    assert_eq!(play.end(), End::Works);
}

#[test]
fn the_next_start_knows_what_is_in_effect_without_the_worker() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("list");
    let system = |play: &Play| {
        play.until(|event| match event {
            Event::InEffect {
                scope: Scope::System,
                changes,
            } => Some(changes.clone()),
            _ => None,
        })
    };
    let play = Play::new(&place, |_, _| healthy(), vec![], in_effect());
    assert_eq!(system(&play), []);
    assert_eq!(play.end(), End::Works);
    play.say(Say::Look);
    assert_eq!(system(&play), in_effect());
    drop(play);

    let play = Play::new(&place, |_, _| healthy(), vec![], in_effect());
    assert_eq!(system(&play), in_effect());
    assert_eq!((play.end(), play.launches()), (End::Works, 0));
    let (scope, session, keep) = (Scope::System, SessionId(5), vec![]);
    play.say(Say::Undo {
        scope,
        session,
        keep,
    });
    assert_eq!(play.end(), End::Works);
    let list = place.0.join(r"OxiMend\system-changes");
    assert!(!list.exists());
    drop(play);

    // One that cannot be read is no empty one.
    fs::write(list, "[").unwrap();
    let play = Play::new(&place, |_, _| healthy(), vec![], vec![]);
    play.until(|event| {
        let unknown = Trouble::MayBeUnfinished(Vec::new());
        matches!(event, Event::Trouble { trouble, .. } if *trouble == unknown).then_some(())
    });
}

/// The next start would show the old list as if nothing had happened.
#[test]
fn a_list_that_could_not_be_kept_is_told() {
    let place = Place::new("unkept");
    let (guide, _events, _messages) = place.guide();
    assert!(guide.keep_list(&[]).is_ok());
    assert!(guide.keep_list(&in_effect()).is_ok());
    drop(guide);
    if !is_disposable() {
        return;
    }
    let mut reader = OpenOptions::new();
    let file = place.0.join(r"OxiMend\system-changes");
    let _reader = reader.read(true).share_mode(1).open(file).unwrap();
    let play = Play::new(&place, |_, _| healthy(), vec![], vec![]);
    assert_eq!(play.end(), End::Works);
    play.say(Say::Look);
    play.until(|event| match event {
        Event::Trouble { trouble, .. } => {
            assert_eq!(*trouble, Trouble::ListNotSaved);
            Some(())
        }
        Event::Ended(end) => panic!("{end:?} without a word"),
        _ => None,
    });
}

/// A yes to a change of a user setting while another window has the journal.
#[test]
fn a_closed_journal_is_opened_again_or_told() {
    if !is_disposable() {
        return;
    }
    let place = Place::new("closed");
    let (mut guide, events, _messages) = place.guide();
    fs::create_dir(place.0.join("OxiMend")).unwrap();
    let mut alone = OpenOptions::new();
    alone.write(true).create(true).truncate(false).share_mode(0);
    let other = alone.open(place.0.join(r"OxiMend\journal")).unwrap();
    assert!(matches!(guide.ready(Scope::User), Ok(false)));
    let told = events.try_recv();
    assert!(
        matches!(
            told,
            Ok(Event::Trouble {
                trouble: Trouble::Busy,
                ..
            })
        ),
        "{told:?}"
    );
    drop(other);
    assert!(matches!(guide.ready(Scope::User), Ok(true)));
    assert_eq!(guide.blocked, []);
}

/// What the window is told about each reply that is not a plain success, and whether the journal
/// behind it takes more changes in this run.
#[test]
fn every_reply_reaches_the_window() {
    let refused = |reason| Reply::Refused(Refusal { step: 0, reason });
    let unmet = Reason::NotMet(Precondition::HostsIsWritable);
    let change = ChangeId(3);
    let state = State::Applied;
    let stopped = |why| Reply::UndoStopped { change, why };
    let cases = [
        (
            refused(Reason::StillRunning),
            Trouble::Refused(Reason::StillRunning),
            true,
        ),
        (refused(unmet.clone()), Trouble::Refused(unmet), false),
        (
            refused(Reason::Changed),
            Trouble::Refused(Reason::Changed),
            false,
        ),
        (Reply::Declined, Trouble::Declined, false),
        (
            Reply::RecordLost { line: 4 },
            Trouble::RecordLost { line: 4 },
            false,
        ),
        (
            Reply::Failed(Failure::NotRecorded { change, state }),
            Trouble::NotRecorded { change, state },
            true,
        ),
        (
            Reply::Failed(Failure::JournalWrite),
            Trouble::JournalWrite,
            true,
        ),
        (
            Reply::Failed(Failure::JournalDamaged { line: 1 }),
            Trouble::JournalDamaged { line: 1 },
            true,
        ),
        (
            Reply::Failed(Failure::JournalNewer { line: 1 }),
            Trouble::JournalNewer { line: 1 },
            true,
        ),
        (
            Reply::Failed(Failure::RestartFirst),
            Trouble::RestartFirst,
            false,
        ),
        (
            stopped(UndoStop::Present(Value::Absent)),
            Trouble::UndoStopped {
                change,
                why: UndoStop::Present(Value::Absent),
            },
            false,
        ),
        (
            stopped(UndoStop::Fault(Fault::Gone)),
            Trouble::UndoStopped {
                change,
                why: UndoStop::Fault(Fault::Gone),
            },
            false,
        ),
        (
            stopped(UndoStop::NotRecorded(State::Undone)),
            Trouble::UndoStopped {
                change,
                why: UndoStop::NotRecorded(State::Undone),
            },
            true,
        ),
    ];
    for (reply, expected, blocked) in cases {
        let place = Place::new("replies");
        let (mut guide, events, _messages) = place.guide();
        let what = format!("{reply:?}");
        assert!(guide.take_in(Scope::System, vec![reply]).is_ok());
        let told = events.try_recv();
        assert!(
            matches!(&told, Ok(Event::Trouble { trouble, .. }) if *trouble == expected),
            "{what}: {told:?}"
        );
        assert_eq!(guide.blocked.contains(&Scope::System), blocked, "{what}");
        // The next start has to look at a change that no journal knows of, and to know of the restart.
        let unknown = matches!(
            expected,
            Trouble::NotRecorded { .. }
                | Trouble::RestartFirst
                | Trouble::UndoStopped {
                    why: UndoStop::NotRecorded(_) | UndoStop::Fault(_),
                    ..
                }
        );
        assert_eq!(guide.note().exists(), unknown, "{what}");
    }
}

/// The next start has to name this start of Windows too.
#[test]
fn a_change_that_no_journal_knows_of_waits_for_the_restart_all_the_same() {
    let place = Place::new("unrecorded");
    let (mut guide, _events, _messages) = place.guide();
    let reply = Reply::Failed(Failure::NotRecorded {
        change: ChangeId(3),
        state: State::NeedsRestart,
    });
    assert!(guide.take_in(Scope::System, vec![reply]).is_ok());
    assert!(guide.restart);
    let now = boot_now().unwrap().unwrap_or_default();
    assert_eq!(fs::read_to_string(guide.note()).unwrap(), now);
}

/// A hosts file of which only a part was written waits for the person, and so does the note.
#[test]
fn a_cut_hosts_file_waits_for_the_person() {
    let place = Place::new("cut");
    let (mut guide, events, messages) = place.guide();
    let change = ChangeId(7);
    let say = |say| messages.send(Message::Say(say)).unwrap();
    // About another change, so it is no answer.
    say(Say::Settle {
        change: ChangeId(6),
        finish: true,
    });
    messages.send(Message::Wake).unwrap();
    let question = Reply::Question {
        change,
        target: Target::HostsLine { line: 3 },
        present: Value::Extended,
    };
    let asked = guide.take_in(Scope::System, vec![question]);
    assert!(asked.is_err(), "the person has gone away");
    assert!(guide.note().exists());
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Unfinished {
            change: ChangeId(7),
            target: Target::HostsLine { line: 3 },
            why: Open::Asks(Value::Extended),
            ..
        })
    ));
}
