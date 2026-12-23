//! The three looks of the first screen: rules every look obeys, and their pictures.
//! With `OXIMEND_LOOKS_DIR` set, `pictures` writes a PNG for each look, state and theme there.
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, ElementQuery, ElementRoot, TestingBackend, TestingBackendOptions,
};
use slint::platform::{Key, WindowEvent};
use slint::{Color, ComponentHandle, Global, PhysicalSize, PlatformError, SharedString};

#[allow(
    unused_qualifications,
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    reason = "written by the Slint compiler"
)]
mod ui {
    include!(concat!(env!("OUT_DIR"), "/looks.rs"));
}
use ui::{Look1, Look2, Look3, Picks, Sample, Step, Theme};

const FIRST: (u32, u32) = (1280, 860);
const LEAST: (u32, u32) = (720, 520);
const FULL: (u32, u32) = (1920, 1080);
const STEPS: [(&str, Step); 4] = [
    ("start", Step::Start),
    ("arriving", Step::Arriving),
    ("offline", Step::Offline),
    ("change", Step::Change),
];

/// Any of the three windows.
trait Window: Sized + ComponentHandle + ElementRoot + 'static {
    const NAME: &'static str;
    fn create() -> Result<Self, PlatformError>;
    fn show_step(&self, step: Step, dark: bool);
    fn on_pick(&self, heard: impl Fn(SharedString) + 'static);
}

macro_rules! window {
    ($type:ident, $name:literal) => {
        impl Window for $type {
            const NAME: &'static str = $name;
            fn create() -> Result<Self, PlatformError> {
                Self::new()
            }
            fn show_step(&self, step: Step, dark: bool) {
                Sample::get(self).set_step(step);
                Theme::get(self).set_dark(dark);
            }
            fn on_pick(&self, heard: impl Fn(SharedString) + 'static) {
                Picks::get(self).on_picked(heard);
            }
        }
    };
}
window!(Look1, "look1");
window!(Look2, "look2");
window!(Look3, "look3");

/// A window in Russian, drawn by the software renderer without a screen.
fn open<W: Window>(step: Step, dark: bool, (width, height): (u32, u32)) -> W {
    // Once per thread; a second call finds the same backend there.
    let _ = slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })));
    let window = W::create().unwrap();
    slint::select_bundled_translation("ru").unwrap();
    window.show_step(step, dark);
    window.window().set_size(PhysicalSize::new(width, height));
    window.show().unwrap();
    slint::platform::update_timers_and_animations();
    // The caret goes behind the text, as if somebody had just typed it.
    press(&window, Key::End);
    window
}

fn press(window: &impl ComponentHandle, key: Key) {
    let text = SharedString::from(key);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

fn picture<W: Window>(name: &str, step: Step, dark: bool, size: (u32, u32), dir: Option<&Path>) {
    let window = open::<W>(step, dark, size);
    let shot = window.window().take_snapshot().unwrap();
    assert_eq!((shot.width(), shot.height()), size, "{name}");
    let bytes = shot.as_bytes();
    assert!(
        bytes.chunks(4).any(|pixel| pixel != &bytes[..4]),
        "{name} is one flat colour"
    );
    if let Some(dir) = dir {
        let file = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, size.0, size.1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(bytes)
            .unwrap();
    }
}

fn pictures_of<W: Window>(dir: Option<&Path>) {
    for (state, step) in STEPS {
        let name = format!("{}-{state}", W::NAME);
        picture::<W>(&format!("{name}-light"), step, false, FIRST, dir);
        picture::<W>(&format!("{name}-dark"), step, true, FIRST, dir);
        picture::<W>(&format!("{name}-light-720x520"), step, false, LEAST, dir);
    }
    let name = format!("{}-offline-light-1920x1080", W::NAME);
    picture::<W>(&name, Step::Offline, false, FULL, dir);
}

#[test]
fn pictures() {
    let dir = std::env::var_os("OXIMEND_LOOKS_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        std::fs::create_dir_all(dir).unwrap();
    }
    pictures_of::<Look1>(dir.as_deref());
    pictures_of::<Look2>(dir.as_deref());
    pictures_of::<Look3>(dir.as_deref());
}

/// Where each fact, step, field and button is. A fact reads "name: value"; its name is the key.
fn places(window: &impl Window) -> BTreeMap<String, [i32; 4]> {
    let mut places = BTreeMap::new();
    for element in elements(window) {
        let label = element.accessible_label().unwrap_or_default();
        let key = match element.accessible_role() {
            Some(AccessibleRole::Text) => match label.split_once(": ") {
                Some((name, _)) => name.to_owned(),
                None => continue,
            },
            Some(AccessibleRole::Button | AccessibleRole::TextInput) => label.to_string(),
            _ => continue,
        };
        let (at, size) = (element.absolute_position(), element.size());
        #[allow(
            clippy::cast_possible_truncation,
            reason = "tenths of a pixel on a screen"
        )]
        let tenths = [at.x, at.y, size.width, size.height].map(|v| (v * 10.0).round() as i32);
        places.insert(key, tenths);
    }
    places
}

fn elements(window: &impl Window) -> Vec<ElementHandle> {
    ElementQuery::from_root(window).find_all()
}

fn nothing_moves<W: Window>(size: (u32, u32)) {
    let start = places(&open::<W>(Step::Start, false, size));
    // Five facts at least, the field and a button.
    assert!(start.len() >= 7, "{}: {start:?}", W::NAME);
    for step in [Step::Arriving, Step::Offline] {
        let later = places(&open::<W>(step, false, size));
        for (name, place) in &later {
            let before = start.get(name);
            assert!(
                before.is_none_or(|before| before == place),
                "{} at {size:?}: {name} moved from {before:?} to {place:?}",
                W::NAME
            );
        }
        let lost: Vec<_> = start.keys().filter(|k| !later.contains_key(*k)).collect();
        // Look 2 turns one line of its list into the offer, in the same place.
        assert!(lost.len() <= 1, "{}: {lost:?} went away", W::NAME);
    }
}

#[test]
fn nothing_moves_when_a_fact_arrives() {
    for size in [FIRST, LEAST] {
        nothing_moves::<Look1>(size);
        nothing_moves::<Look2>(size);
        nothing_moves::<Look3>(size);
    }
}

fn keyboard_reaches_every_button<W: Window>(step: Step) {
    let window = open::<W>(step, false, FIRST);
    let mut buttons = BTreeSet::new();
    for element in elements(&window) {
        if element.accessible_role() == Some(AccessibleRole::Button)
            && element.accessible_enabled() == Some(true)
        {
            let name = element.accessible_label().unwrap_or_default();
            assert!(!name.is_empty(), "{}: a button without a name", W::NAME);
            buttons.insert(name);
        }
    }
    assert!(!buttons.is_empty());
    let heard = Rc::new(RefCell::new(BTreeSet::new()));
    window.on_pick({
        let heard = heard.clone();
        move |name| {
            heard.borrow_mut().insert(name);
        }
    });
    for _ in 0..buttons.len() + 2 {
        press(&window, Key::Tab);
        press(&window, Key::Return);
    }
    assert_eq!(*heard.borrow(), buttons, "{}", W::NAME);
}

#[test]
fn the_keyboard_reaches_every_button_and_each_has_a_name() {
    for (_, step) in STEPS {
        keyboard_reaches_every_button::<Look1>(step);
        keyboard_reaches_every_button::<Look2>(step);
        keyboard_reaches_every_button::<Look3>(step);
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

fn contrast_is_enough<W: Window>()
where
    for<'a> Theme<'a>: Global<'a, W>,
{
    for dark in [false, true] {
        let window = open::<W>(Step::Start, dark, FIRST);
        let theme = window.global::<Theme>();
        let accent = theme.get_accent();
        let grounds = [
            ("page", theme.get_page()),
            ("side", theme.get_side()),
            ("card", theme.get_card()),
            ("control", theme.get_control()),
            ("hover", theme.get_control_hover()),
            ("track", theme.get_track()),
            ("tint", accent.tint),
        ];
        let mut pairs = vec![
            ("ink on accent", accent.ink, accent.fill),
            ("ink on hover", accent.ink, accent.hover),
            ("ink on pressed", accent.ink, accent.pressed),
        ];
        for (_, ground) in grounds {
            pairs.push(("text", theme.get_text(), ground));
            pairs.push(("soft text", theme.get_text_soft(), ground));
        }
        for (_, ground) in &grounds[..3] {
            pairs.push(("notice", theme.get_notice(), *ground));
        }
        pairs.push(("accent text", accent.text, accent.tint));
        for (name, front, back) in pairs {
            let ratio = contrast(front, back);
            assert!(
                ratio >= 4.5,
                "{} dark={dark}: {name} {front} on {back} is {ratio:.2}",
                W::NAME
            );
        }
    }
}

#[test]
fn text_has_contrast_of_4_5() {
    contrast_is_enough::<Look1>();
    contrast_is_enough::<Look2>();
    contrast_is_enough::<Look3>();
}

#[test]
fn no_text_is_smaller_than_12_px() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut sizes = 0;
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|e| e != "slint") {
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
    assert!(sizes > 5, "the sizes were not found");
}
