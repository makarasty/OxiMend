//! The pictures of README.md: two stories, played through the real page with the mouse and the keyboard, and
//! three looks of the window. With `OXIMEND_README` set the frames go there, and `docs/readme/clips.py` makes the files of them.

use std::fmt::Write as _;

use super::*;

/// As wide as the column of a README, at twice the pixels, so that text stays sharp on a dense screen.
const SIZE: (u32, u32) = (838, 560);
/// With room for the question, the checks and the answer at once.
const TALL: (u32, u32) = (838, 730);
const STEP: u64 = 40;

const GPU: &str = "NVIDIA GeForce RTX 5090";

fn drive() -> Answer<Vec<Disk>> {
    Answer::Data(vec![Disk {
        root: "C:\\".into(),
        system: true,
        space: Answer::Data(Space {
            total_bytes: 3725 * GB,
            free_bytes: 14 * GB,
        }),
    }])
}

fn big_computer() -> [Computer; 5] {
    let [_, power, _, _, _] = computer();
    [
        Computer::Memory(Answer::Data(Memory {
            total_bytes: 256 * GB,
            free_bytes: 187 * GB,
        })),
        power,
        Computer::Cores(Answer::Data(64)),
        Computer::Gpus(Answer::Data(vec![Gpu {
            name: GPU.into(),
            pci: Some(mend_core::probe::passport::PciId {
                vendor: 0x10de,
                device: 0x2b85,
            }),
            driver_version: Some("32.0.16.1062".into()),
            problem: None,
            basic_driver: false,
        }])),
        Computer::Disks(drive()),
    ]
}

/// The page of this PC after these events. The model is offered, as on every PC that has room for it.
fn page(events: Vec<Event>) -> Page {
    let mut page = after(Language::En, Vec::new());
    for one in big_computer() {
        page.learn(one);
    }
    page.answer(missing(0, None));
    hear_all(&mut page, events);
    page
}

fn rests() -> Page {
    let mut events = works();
    events.push(Event::Ended(End::Works));
    page(events)
}

struct Film {
    window: MainWindow,
    page: Rc<RefCell<Page>>,
    dir: Option<PathBuf>,
    /// One line for each frame: picture, milliseconds, the place of the pointer, whether its button is down.
    list: String,
    pictures: usize,
    last: Vec<u8>,
    pointer: LogicalPosition,
    down: bool,
}

impl Film {
    fn new(name: &str, page: Page, dark: bool, size: (u32, u32)) -> Self {
        let (window, page) = joined(page, Language::En, size);
        Theme::get(&window).invoke_force(dark);
        let screen = window.window();
        screen.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
        screen.set_size(PhysicalSize::new(size.0 * 2, size.1 * 2));
        // The testing window takes its pixels for the size on the page.
        let size = PhysicalSize::new(size.0, size.1).to_logical(1.0);
        screen.dispatch_event(WindowEvent::Resized { size });
        let on = |act: fn(&mut Page)| {
            let (page, window) = (Rc::clone(&page), window.as_weak());
            move || {
                let before = page.borrow().view();
                act(&mut page.borrow_mut());
                show(&window.unwrap(), &before, &page.borrow().view());
            }
        };
        let ui = ui::Page::get(&window);
        ui.on_first(on(|page| drop(page.first())));
        ui.on_yes(on(|page| drop(page.yes())));
        ui.on_changes(on(Page::changes));
        draw(&window);
        let theme = if dark { "dark" } else { "light" };
        let dir = std::env::var_os("OXIMEND_README")
            .map(|dir| Path::new(&dir).join(format!("{name}.{theme}")));
        if let Some(dir) = &dir {
            std::fs::create_dir_all(dir).unwrap();
        }
        Self {
            window,
            page,
            dir,
            list: String::new(),
            pictures: 0,
            last: Vec::new(),
            // Below the last tile, where it covers no text.
            pointer: LogicalPosition::new(500.0, size.height - 34.0),
            down: false,
        }
    }

    /// What is on the screen stays for so long.
    fn frame(&mut self, time: u64) {
        mock_elapsed_time(Duration::from_millis(time));
        slint::platform::update_timers_and_animations();
        // Without a folder the story is only played.
        let Some(dir) = &self.dir else {
            return;
        };
        let shot = self.window.window().take_snapshot().unwrap();
        if shot.as_bytes() != self.last {
            self.pictures += 1;
            self.last = shot.as_bytes().to_vec();
            picture(&self.window, &format!("{:04}", self.pictures), Some(dir));
        }
        let (number, at) = (self.pictures, self.pointer);
        let down = u8::from(self.down);
        writeln!(
            self.list,
            "{number:04} {time} {:.1} {:.1} {down}",
            at.x, at.y
        )
        .unwrap();
        std::fs::write(dir.join("frames.txt"), &self.list).unwrap();
    }

    fn wait(&mut self, time: u64) {
        for _ in 0..time / STEP {
            self.frame(STEP);
        }
    }

    /// The hand starts slowly and arrives slowly.
    fn go(&mut self, to: LogicalPosition) {
        let from = self.pointer;
        for step in 1..=24_u8 {
            let part = f32::from(step) / 24.0;
            let part = part * part * (3.0 - 2.0 * part);
            let position = LogicalPosition::new(
                from.x + (to.x - from.x) * part,
                from.y + (to.y - from.y) * part,
            );
            self.pointer = position;
            self.window
                .window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            self.frame(STEP / 2);
        }
    }

    fn click(&mut self) {
        self.wait(120);
        press_mouse(&self.window, self.pointer);
        self.down = true;
        self.wait(120);
        release_mouse(&self.window, self.pointer);
        self.down = false;
        draw(&self.window);
        self.frame(STEP);
    }

    fn click_on(&mut self, name: &str) {
        self.go(button(&self.window, name));
        self.click();
    }

    /// Nobody types to a beat.
    fn write(&mut self, text: &str) {
        const RHYTHM: [u64; 7] = [80, 40, 80, 120, 40, 80, 40];
        for (i, letter) in text.chars().enumerate() {
            write(&self.window, &letter.to_string());
            self.wait(RHYTHM[i % RHYTHM.len()] + if letter == ' ' { 40 } else { 0 });
        }
    }

    fn answer(&mut self, said: Said) {
        hear(&self.window, &self.page, said);
    }

    fn hear(&mut self, event: Event) {
        let before = self.page.borrow().view();
        self.page.borrow_mut().hear(event);
        show(&self.window, &before, &self.page.borrow().view());
        draw(&self.window);
    }
}

fn slow_computer(dark: bool) {
    let words = text(Language::En, "slow");
    let mut film = Film::new("slow", rests(), dark, TALL);
    film.wait(600);
    let field = elements(&film.window)
        .into_iter()
        .find(|one| one.accessible_role() == Some(AccessibleRole::TextInput))
        .unwrap();
    let middle = field.absolute_position().y + field.size().height / 2.0;
    film.go(LogicalPosition::new(430.0, middle));
    film.click();
    film.wait(320);
    film.write(words);
    film.wait(280);
    film.click_on("Find the cause");
    film.go(LogicalPosition::new(700.0, 200.0));
    let (said, ended) = play(words, &[Looked::DiskSpace(drive())], &[]);
    for one in said {
        let time = if matches!(one, Said::Looking(_)) {
            360
        } else {
            160
        };
        film.answer(one);
        film.wait(time);
    }
    film.wait(480);
    film.answer(Said::Ended(ended));
    film.wait(3240);
    assert!(place(&film.window, "Free up space on the drive").is_some());
}

fn dead_way(dark: bool) {
    let mut film = Film::new("proxy", page(Vec::new()), dark, SIZE);
    film.wait(320);
    for one in offered() {
        let is_step = matches!(one, Event::Fact(_));
        film.hear(one);
        film.wait(if is_step { 200 } else { 0 });
    }
    film.wait(840);
    film.click_on("Repair the internet");
    film.wait(1640);
    film.click_on("Turn off the proxy");
    film.wait(320);
    film.hear(Event::Progress { step: 0, of: 1 });
    film.wait(360);
    film.hear(change(State::Applied, None));
    film.hear(Event::InEffect {
        scope: Scope::User,
        changes: vec![in_effect(7, 7, "user_proxy_off")],
    });
    film.wait(400);
    for one in works() {
        film.hear(one);
        film.wait(160);
    }
    film.hear(Event::Checked {
        fix: fix("user_proxy_off"),
        helped: Helped::Back,
    });
    film.hear(Event::Ended(End::Works));
    film.wait(1040);
    film.click_on("Changes made");
    film.wait(480);
    film.go(button(
        &film.window,
        "Undo: The proxy server is off, Proxy server",
    ));
    film.wait(1600);
}

/// One look of the window. Nothing moves in it, so it gets no pointer.
fn still(name: &str, page: Page, dark: bool) {
    Film::new(name, page, dark, SIZE).frame(STEP);
}

#[test]
fn readme() {
    for dark in [false, true] {
        slow_computer(dark);
        dead_way(dark);
        still("main", rests(), dark);
        still("offer", page(offered()), dark);
        let mut consent = page(offered());
        consent.first();
        still("consent", consent, dark);
        let answers = [
            model_says(Language::En, "reason.check", "check", "system_log"),
            model_says(
                Language::En,
                "reason.sound",
                "propose_manual_steps",
                "check_sound",
            ),
        ];
        let answers: Vec<_> = answers.iter().map(String::as_str).collect();
        let words = text(Language::En, "sound");
        let mut model = rests();
        model.answer(Said::Model(ModelState::Ready(&LARGE)));
        let mut model = asked(model, words);
        talk(&mut model, words, &[], &answers);
        still("model", model, dark);
    }
}
