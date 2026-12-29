//! The check of a graphics card, with the stand-in engine and cards that do not exist.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers of a test"
)]

mod engine_support;

use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use engine_support::{StandIn, choose, question};
use mend_core::agent::{gpu, model::Model};
use mend_win::engine::{
    Engine, Limits, Setup,
    gpu::{Card, Known, check, known},
};

static MODEL: Model = Model {
    file: "model",
    url: "",
    bytes: 1,
    sha256: "",
    needs_bytes: 0,
};
const ONE: &str = "Available devices:\n  Vulkan0: Made-up card (4096 MiB, 4000 MiB free)\n";
const TWO: &str = "Available devices:\n  Vulkan0: Made-up card (4096 MiB, 4000 MiB free)\n  \
                   Vulkan1: Made-up NVIDIA card (4096 MiB, 4000 MiB free)\n";

/// A PC with an engine in a folder of its own, as it is installed.
struct Pc {
    stand_in: StandIn,
}

impl Pc {
    fn new(devices: Option<&str>, script: &[&str]) -> Self {
        let stand_in = StandIn::new(script);
        let cards = stand_in.folder.join("engine").join("gpu");
        fs::create_dir_all(&cards).unwrap();
        let program = stand_in.setup().program;
        fs::copy(program, stand_in.folder.join(r"engine\llama-server.exe")).unwrap();
        if let Some(devices) = devices {
            fs::write(cards.join("devices"), devices).unwrap();
        }
        Self { stand_in }
    }

    fn setup(&self, card: Option<Card>) -> Setup {
        Setup {
            program: self.stand_in.folder.join(r"engine\llama-server.exe"),
            card,
            ..self.stand_in.setup()
        }
    }

    fn check(&self) -> Known {
        check(&self.stand_in.folder, &MODEL, &self.setup(None), &|| false)
    }

    fn known(&self) -> Known {
        known(&self.stand_in.folder, &MODEL)
    }

    fn verdict(&self) -> PathBuf {
        self.stand_in.folder.join(r"OxiMend\gpu-check.json")
    }

    /// The `--device` of each start.
    fn devices(&self) -> Vec<String> {
        let runs = self.stand_in.runs();
        let device = |run: &serde_json::Value| {
            let arguments = run["arguments"].as_array().unwrap();
            let at = arguments.iter().position(|one| one == "--device").unwrap();
            arguments[at + 1].as_str().unwrap().to_owned()
        };
        runs.iter().map(device).collect()
    }
}

/// What the processor says after a second, so that a card can be faster.
fn slowly() -> String {
    choose("check", "network").replacen("say", "slow 1000", 1)
}

#[test]
fn a_card_that_is_right_and_faster_gets_the_work() {
    let right = choose("check", "network");
    let pc = Pc::new(Some(ONE), &[&slowly(), &right, "say one"]);
    assert_eq!(pc.known(), Known::Unchecked);
    let Known::Use(card) = pc.check() else {
        unreachable!("{}", pc.stand_in.story());
    };
    assert_eq!(pc.known(), Known::Use(card.clone()));
    assert_eq!(pc.devices(), ["none", "Vulkan0"]);

    let engine = Engine::new(pc.setup(Some(card.clone())));
    assert_eq!(engine.ask(&question()).unwrap().text, "one");
    assert_eq!(pc.devices()[2..], ["Vulkan0"]);
    // A card that takes the PC down now has to pass again.
    assert_eq!(pc.known(), Known::Unchecked);
    engine.stop();
    assert_eq!(pc.known(), Known::Use(card));

    // The file that wakes the driver is only in the reach of an engine that needs it.
    let runs = pc.stand_in.runs();
    let folder = |run: usize| runs[run]["folder"].as_str().unwrap().to_owned();
    assert!(folder(0).ends_with("engine"), "{}", folder(0));
    assert!(folder(1).ends_with(r"engine\gpu"), "{}", folder(1));
}

#[test]
fn a_card_that_is_slow_wrong_or_dead_does_not() {
    let right = choose("check", "network");
    let (wrong, slow) = (choose("check", "memory"), slowly());
    for (script, starts) in [
        // The first long question of a card may be slow for another reason.
        (vec![&*right, &slow], 3),
        (vec![&slow, &wrong], 2),
        (vec![&slow, "raw {"], 2),
        (vec![&slow, "die"], 2),
        // Both of its tries to start.
        (vec![&slow, "start die", "start die", &right], 3),
    ] {
        let pc = Pc::new(Some(ONE), &script);
        assert_eq!(pc.check(), Known::Processor, "{script:?}");
        assert_eq!(pc.known(), Known::Processor, "{script:?}");
        assert_eq!(pc.devices().len(), starts, "{script:?}");
    }
}

#[test]
fn a_card_may_build_its_programs_first() {
    let right = choose("check", "network");
    let building = right.replacen("say", "slow 3000", 1);
    let pc = Pc::new(Some(ONE), &[&slowly(), &building, &right]);
    let started = Instant::now();
    assert!(matches!(pc.check(), Known::Use(_)));
    assert_eq!(pc.devices(), ["none", "Vulkan0", "Vulkan0"]);
    // Cut off after the second of the processor, a driver would have kept nothing.
    assert!(started.elapsed() > Duration::from_secs(4));
}

#[test]
fn the_second_card_gets_its_try() {
    let right = choose("check", "network");
    let pc = Pc::new(Some(TWO), &[&slowly(), "die", &right]);
    assert!(matches!(pc.check(), Known::Use(_)));
    assert_eq!(pc.devices(), ["none", "Vulkan1", "Vulkan0"]);
}

#[test]
fn without_a_card_nothing_is_asked() {
    for devices in [Some("Available devices:\n  (none)\n"), None] {
        let pc = Pc::new(devices, &["say one"]);
        assert_eq!(pc.check(), Known::Processor);
        assert_eq!(pc.known(), Known::Processor);
        assert_eq!(pc.stand_in.runs().len(), 0);
    }
}

#[test]
fn a_card_that_is_full_now_is_looked_at_again() {
    let full = "Available devices:\n  Vulkan0: Made-up card (4096 MiB, 100 MiB free)\n";
    let pc = Pc::new(Some(full), &["say one"]);
    assert_eq!(pc.check(), Known::Unchecked);
    assert_eq!(pc.known(), Known::Unchecked);
    assert_eq!(pc.stand_in.runs().len(), 0);
}

#[test]
fn a_check_that_was_stopped_says_nothing_and_one_that_was_cut_short_says_no() {
    let pc = Pc::new(Some(ONE), &[&slowly(), "silent"]);
    let mut left = None;
    let copy = std::cell::RefCell::new(&mut left);
    let stopped = || {
        let on_the_card = pc.stand_in.asked().len() == 2;
        if on_the_card {
            // What a PC that went down at this moment would find.
            **copy.borrow_mut() = fs::read(pc.verdict()).ok();
        }
        on_the_card
    };
    let setup = pc.setup(None);
    let found = check(&pc.stand_in.folder, &MODEL, &setup, &stopped);
    assert_eq!(found, Known::Unchecked);
    assert_eq!(pc.known(), Known::Unchecked);
    fs::write(pc.verdict(), left.unwrap()).unwrap();
    assert_eq!(pc.known(), Known::Processor);
}

#[test]
fn a_card_that_fails_in_use_is_out_and_the_question_is_answered() {
    let right = choose("check", "network");
    let pc = Pc::new(Some(ONE), &[&slowly(), &right, "die", "say one", "say two"]);
    let Known::Use(card) = pc.check() else {
        unreachable!("{}", pc.stand_in.story());
    };
    let engine = Engine::new(pc.setup(Some(card)));
    assert_eq!(engine.ask(&question()).unwrap().text, "one");
    assert_eq!(engine.ask(&question()).unwrap().text, "two");
    assert_eq!(pc.devices()[2..], ["Vulkan0", "none"]);
    drop(engine);
    assert_eq!(pc.known(), Known::Processor);
}

/// What the processor says to the question of the check, with a real engine and model:
/// `cargo test -p mend-win --test engine_gpu -- --ignored --nocapture report_question`
#[test]
#[ignore = "needs OXIMEND_ENGINE and OXIMEND_MODEL"]
fn report_question() {
    let path = |name| PathBuf::from(env::var_os(name).expect(name));
    let engine = Engine::new(Setup {
        program: path("OXIMEND_ENGINE"),
        model: path("OXIMEND_MODEL"),
        needs_bytes: 0,
        card: None,
        limits: Limits::default(),
    });
    let question = gpu::question().unwrap();
    let started = Instant::now();
    let reply = engine.ask(&question).unwrap();
    println!("with the start: {} ms", started.elapsed().as_millis());
    println!("{} tokens, answer {}", reply.prompt_tokens, reply.text);
    let trial = |reply| gpu::Trial {
        took: Duration::from_secs(1),
        reply,
    };
    let again = engine.ask(&question).unwrap();
    let mut faster = trial(again);
    faster.took /= 2;
    assert!(gpu::passes(&trial(reply), &faster));
    fs::write(
        path("OXIMEND_MODEL").with_extension("question.json"),
        question.body(),
    )
    .unwrap();
}
