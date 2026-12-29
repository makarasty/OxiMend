//! Opens the window and joins it with the repair and the probes. Its thread only draws and passes words on:
//! every read and every change runs on a thread of its own and comes back as an event of the window.

use std::{
    env,
    error::Error,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::channel},
    thread,
    time::Duration,
};

use mend_core::{contract::Language, probe::Limits};
use mend_win::{
    help::{self, Help},
    probe::passport,
    repair::{self, End, Event, Run, Say, Setup},
    screen,
    worker::client::launch,
};
use slint::{ComponentHandle, Global, Model, ModelRc, VecModel, Weak};

use crate::{
    page::{Computer, Page, Sheet, View},
    ui::{self, MainWindow},
    words::Words,
};

const READS: [fn(Limits) -> Computer; 5] = [
    |limits| Computer::Memory(passport::memory(limits)),
    |limits| Computer::Disks(passport::disks(limits)),
    |limits| Computer::Cores(passport::cores(limits)),
    |limits| Computer::Gpus(passport::gpus(limits)),
    |limits| Computer::Power(passport::power_plan(limits)),
];

struct App {
    page: Page,
    /// Missing only when Windows had no thread for it.
    run: Option<Run>,
    /// The same for the questions.
    help: Option<Help>,
    shown: View,
}

type Shared = Arc<Mutex<App>>;

/// Only the window's thread takes it, so nobody waits.
fn lock(app: &Shared) -> MutexGuard<'_, App> {
    app.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn open() -> Result<(), Box<dyn Error>> {
    const PATIENCE: Duration = Duration::from_secs(3);
    let window = MainWindow::new()?;
    let words = Words(language(&window));
    let app = Arc::new(Mutex::new(App {
        page: Page::new(words),
        run: None,
        help: None,
        shown: View::default(),
    }));
    connect(&window, &app);
    change(&app, &window, |_| None);
    window.show()?;

    let (alive, gone) = channel::<()>();
    let setup = Setup {
        base: local_app_data(),
        language: words.0,
        launch: Box::new(|start| {
            let worker = env::current_exe()?.with_file_name("OxiMendWorker.exe");
            launch(&worker, start)
        }),
    };
    let start = help::Setup {
        base: local_app_data(),
        engine: env::current_exe()
            .unwrap_or_default()
            .with_file_name("engine")
            .join("llama-server.exe"),
    };
    let answer = {
        let (app, window, alive) = (Arc::clone(&app), window.as_weak(), alive.clone());
        move |event| {
            let _ = &alive;
            pass_on(&app, &window, |page| page.answer(event));
        }
    };
    let help = help::start(start, answer).ok();
    lock(&app).help = help;
    let tell = {
        let (app, window) = (Arc::clone(&app), window.as_weak());
        move |event| {
            // Dropped with the threads of the repair and of the questions. See the end of this function.
            let _ = &alive;
            pass_on(&app, &window, |page| page.hear(event));
        }
    };
    match repair::start(setup, tell) {
        Ok(run) => lock(&app).run = Some(run),
        Err(_) => change(&app, &window, |page| {
            page.hear(Event::Ended(End::Unknown));
            None
        }),
    }
    for read in READS {
        let (app, window) = (Arc::clone(&app), window.as_weak());
        // Without its thread the tile goes on saying that it is being read. Nothing false is shown.
        let _ = thread::Builder::new()
            .name("computer".into())
            .spawn(move || {
                let answer = read(Limits {
                    time: Duration::from_secs(15),
                    items: 64,
                });
                pass_on(&app, &window, |page| page.learn(answer));
            });
    }
    // The first thing after the window is made. Before that nobody knows its place.
    let _ = slint::invoke_from_event_loop(screen::fit);
    window.run()?;

    // A change of the user's own settings takes a moment and is finished here. One that takes longer is left
    // to its journal: the next start tells what has become of it.
    drop(lock(&app).run.take());
    // A question that runs is stopped, and its words are deleted.
    drop(lock(&app).help.take());
    let _ = gone.recv_timeout(PATIENCE);
    Ok(())
}

/// Slint has picked the language that Windows speaks to this user, if there are texts in it.
fn language(window: &MainWindow) -> Language {
    if ui::Page::get(window).get_language() == "ru" {
        Language::Ru
    } else {
        Language::En
    }
}

fn local_app_data() -> PathBuf {
    env::var_os("LOCALAPPDATA").map_or_else(
        || {
            let home = env::home_dir().unwrap_or_default();
            home.join(r"AppData\Local")
        },
        PathBuf::from,
    )
}

/// From any thread. After the window has closed there is nobody to tell.
fn pass_on(app: &Shared, window: &Weak<MainWindow>, news: impl FnOnce(&mut Page) + Send + 'static) {
    let app = Arc::clone(app);
    let _ = window.upgrade_in_event_loop(move |window| {
        change(&app, &window, |page| {
            news(page);
            None
        });
    });
}

/// Lets something happen to the page, tells the threads what the person wants, and shows what is new.
fn change(app: &Shared, window: &MainWindow, happen: impl FnOnce(&mut Page) -> Option<Say>) {
    let mut app = lock(app);
    let say = happen(&mut app.page);
    for say in say.into_iter().chain(app.page.take_says()) {
        match &app.run {
            Some(run) => {
                // An offer may wait for its answer, and until then the run takes nothing else.
                if say == Say::Again {
                    run.cancel();
                }
                run.say(say);
            }
            None => app.page.hear(Event::Ended(End::Unknown)),
        }
    }
    for ask in app.page.take_asks() {
        match &app.help {
            Some(help) => help.say(ask),
            None => app.page.answer(help::Event::Stopped),
        }
    }
    let view = app.page.view();
    show(window, &app.shown, &view);
    app.shown = view;
}

fn connect(window: &MainWindow, app: &Shared) {
    let on = |act: fn(&mut Page) -> Option<Say>| {
        let (app, window) = (Arc::clone(app), window.as_weak());
        move || {
            if let Some(window) = window.upgrade() {
                change(&app, &window, act);
            }
        }
    };
    let page = ui::Page::get(window);
    page.on_first(on(Page::first));
    page.on_second(on(Page::second));
    page.on_yes(on(Page::yes));
    page.on_no(on(Page::no));
    page.on_changes(on(|page| {
        page.changes();
        None
    }));
    page.on_about(on(|page| {
        page.about();
        None
    }));
    page.on_close(on(|page| {
        page.close();
        None
    }));
    page.on_ask(on(|page| {
        page.enter();
        None
    }));
    page.on_ask_more(on(|page| {
        page.enter_more();
        None
    }));
    page.on_stop(on(|page| {
        page.stop();
        None
    }));
    page.on_agree(on(|page| {
        page.agree();
        None
    }));
    page.on_disagree(on(|page| {
        page.disagree();
        None
    }));
    page.on_put_away(on(|page| {
        page.put_answer_away();
        None
    }));
    page.on_open_model(on(|page| {
        page.model();
        None
    }));
    {
        let (app, window) = (Arc::clone(app), window.as_weak());
        page.on_edited(move || {
            if let Some(window) = window.upgrade() {
                let words = ui::Page::get(&window).get_words();
                change(&app, &window, |page| {
                    page.typed(&words);
                    None
                });
            }
        });
    }
    {
        let (app, window) = (Arc::clone(app), window.as_weak());
        page.on_more_edited(move || {
            if let Some(window) = window.upgrade() {
                let words = ui::Page::get(&window).get_more();
                change(&app, &window, |page| {
                    page.typed_more(&words);
                    None
                });
            }
        });
    }
    let (app, window) = (Arc::clone(app), window.as_weak());
    page.on_pick(move |line| {
        if let (Some(window), Ok(line)) = (window.upgrade(), usize::try_from(line)) {
            change(&app, &window, |page| page.pick(line));
        }
    });
}

/// Sets what differs. A list that is set again builds its rows anew, and the keyboard would lose its place. The
/// lines of a conversation grow one by one, so they are changed in their list: a screen reader hears of the new
/// one alone, and what is on the screen is not laid out again.
pub fn show(window: &MainWindow, old: &View, new: &View) {
    let page = ui::Page::get(window);
    if old.facts != new.facts {
        page.set_facts(model(&new.facts));
    }
    if old.stops != new.stops {
        page.set_stops(model(&new.stops));
    }
    page.set_question(new.question.clone());
    // Against what stands there: a text that was cut is the old one again.
    if page.get_words() != new.typed {
        page.set_words(new.typed.clone());
    }
    if old.top != new.top {
        page.set_top(model(&new.top));
    }
    if old.lines != new.lines {
        follow(&page.get_lines(), &new.lines, |lines| page.set_lines(lines));
    }
    if old.steps != new.steps {
        page.set_steps(model(&new.steps));
    }
    page.set_answer(new.answer.clone());
    page.set_talk(new.talk.clone());
    if page.get_more() != new.more {
        page.set_more(new.more.clone());
    }
    page.set_model(new.model.clone());
    page.set_status(new.status.clone());
    page.set_changed(new.changed);
    if old.sheet != new.sheet {
        page.set_sheet(new.sheet.as_ref().map_or_default(sheet));
    }
}

fn sheet(sheet: &Sheet) -> ui::Sheet {
    ui::Sheet {
        open: true,
        about: sheet.about,
        tag: sheet.tag.as_str().into(),
        undo: sheet.undo,
        title: sheet.title.as_str().into(),
        lead: sheet.lead.as_str().into(),
        swaps: model(&sheet.swaps),
        notes: model(&sheet.notes),
        items: model(&sheet.items),
        caution: sheet.caution.as_str().into(),
        quiet: sheet.quiet,
        yes: sheet.yes.as_str().into(),
        no: sheet.no.as_str().into(),
    }
}

/// Makes a list say `new` and touches only the rows that differ.
fn follow<T: Clone + PartialEq + 'static>(
    shown: &ModelRc<T>,
    new: &[T],
    set: impl FnOnce(ModelRc<T>),
) {
    let Some(rows) = shown.as_any().downcast_ref::<VecModel<T>>() else {
        return set(model(new));
    };
    while rows.row_count() > new.len() {
        rows.remove(rows.row_count() - 1);
    }
    for (row, one) in new.iter().enumerate() {
        match rows.row_data(row) {
            None => rows.push(one.clone()),
            Some(old) if old != *one => rows.set_row_data(row, one.clone()),
            Some(_) => {}
        }
    }
}

fn model<T: Clone + 'static>(items: &[T]) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.to_vec()))
}
