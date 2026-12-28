//! Whether a graphics card may do the work of the model (DECISIONS D13). A card that fails or is slow loses
//! nothing but speed: the processor does the same work.

use std::{fmt::Write, time::Duration};

use serde_json::Value;

use super::{
    model::Model,
    prompt::{Reply, Request},
    session::{Next, Session},
};
use crate::probe::{
    LogEvent,
    events::{HardwareEvent, hardware_event},
    passport::Gpu,
};

/// What has to be free on the card beside the model.
const SPARE_BYTES: u64 = 1 << 30;
/// Some cards are slow only with a long question.
const LEAST_TOKENS: u64 = 1500;
/// The display driver was restarted not longer ago than this.
const RECENT_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// A card as the engine names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// For `--device`, such as "Vulkan0".
    pub id: String,
    pub name: String,
    pub bytes: u64,
    /// Less while a game runs.
    pub free_bytes: u64,
}

/// Reads what `llama-server --list-devices` prints: a title, then `  Vulkan0: NAME (8192 MiB, 7000 MiB free)`.
pub fn devices(printed: &str) -> Vec<Device> {
    printed.lines().filter_map(device).collect()
}

fn device(line: &str) -> Option<Device> {
    let (id, rest) = line.strip_prefix("  ")?.split_once(": ")?;
    // The name may have brackets of its own.
    let (name, memory) = rest.trim_end().rsplit_once(" (")?;
    let (all, free) = memory.strip_suffix(" MiB free)")?.split_once(" MiB, ")?;
    let bytes = |text: &str| text.parse::<u64>().ok()?.checked_mul(1 << 20);
    // It goes into a command line.
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(Device {
        id: id.to_owned(),
        name: name.to_owned(),
        bytes: bytes(all)?,
        free_bytes: bytes(free)?,
    })
}

/// The cards worth a try, the most promising first. A card may still have too little free memory for now.
pub fn worth_a_try(mut devices: Vec<Device>, gpus: &[Gpu], model: &Model) -> Vec<Device> {
    let is_ill = |device: &Device| {
        let mut same = gpus.iter().filter(|gpu| gpu.name == device.name);
        same.any(|gpu| gpu.basic_driver || gpu.problem.is_some())
    };
    devices.retain(|device| device.bytes >= needed(model) && !is_ill(device));
    // The engine does not say which of two is the one inside the processor. In a PC with both it is hardly
    // ever the one that comes first here.
    devices.sort_by_key(|device| {
        let is = |maker: &str| device.name.contains(maker);
        match () {
            () if is("NVIDIA") => 0,
            () if is("AMD") || is("Radeon") => 1,
            () => 2,
        }
    });
    devices
}

pub fn has_room(device: &Device, model: &Model) -> bool {
    device.free_bytes >= needed(model)
}

fn needed(model: &Model) -> u64 {
    model.bytes.saturating_add(SPARE_BYTES)
}

/// The display driver has failed lately. It gets no work that it can do without.
pub fn was_ill_lately(events: &[LogEvent], now_ms: i64) -> bool {
    events.iter().any(|event| {
        let kind = hardware_event(&event.provider, event.id);
        let display = matches!(
            kind,
            Some(
                HardwareEvent::DisplayRecovered
                    | HardwareEvent::DisplayBlockedProgram
                    | HardwareEvent::DisplayDisabled
                    | HardwareEvent::DisplayFallback
            )
        );
        display && now_ms.saturating_sub(event.unix_ms) < RECENT_MS
    })
}

/// What a result is good for: another card, driver, model or version of the app needs a new one, and so does a
/// card that has fallen ill.
pub fn key(gpus: &[Gpu], model: &str) -> String {
    let mut cards: Vec<String> = gpus
        .iter()
        .map(|gpu| {
            let driver = gpu.driver_version.as_deref().unwrap_or("?");
            let problem = gpu.problem.unwrap_or(0);
            format!("{} {driver} {problem} {}", gpu.name, gpu.basic_driver)
        })
        .collect();
    cards.sort();
    format!(
        "{} | {model} | {}",
        env!("CARGO_PKG_VERSION"),
        cards.join(", ")
    )
}

/// A long question with one right answer, the same for the processor and the card.
pub fn question() -> Option<Request> {
    let mut session = Session::for_the_model("The internet is gone. No site opens in any browser.");
    let mut pasted = String::new();
    for number in 1..60 {
        // Writing into a `String` cannot fail.
        let _ = write!(pasted, "{number}: 192.0.2.{number} no reply in 4000 ms; ");
    }
    session.paste(&pasted);
    match session.next() {
        Next::Ask(request) => Some(request),
        Next::Look(_) | Next::Ended(_) => None,
    }
}

/// How long one of them took for `question`, and what it said.
pub struct Trial {
    pub took: Duration,
    pub reply: Reply,
}

/// The card has to say the same as the processor in at most four fifths of its time.
pub fn passes(processor: &Trial, card: &Trial) -> bool {
    let choice = choice(&processor.reply);
    choice.is_some()
        && choice == self::choice(&card.reply)
        && card.reply.prompt_tokens > LEAST_TOKENS
        && is_fast(processor.took, card.took)
}

pub fn is_fast(processor: Duration, card: Duration) -> bool {
    card <= processor * 4 / 5
}

/// The reason is free text and may differ by a word.
fn choice(reply: &Reply) -> Option<(String, String)> {
    let step: Value = serde_json::from_str(reply.text.trim()).ok()?;
    let text = |name: &str| step.get(name)?.as_str().map(str::to_owned);
    Some((text("tool")?, text("what")?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::model::SMALL;

    const PRINTED: &str = "Available devices:\r\n  Vulkan0: AMD Radeon(TM) Graphics (8000 MiB, 7000 MiB free)\r\n  \
                           Vulkan1: NVIDIA GeForce RTX 0000 (8192 MiB, 7900 MiB free)\r\n";

    fn gpu(name: &str) -> Gpu {
        Gpu {
            name: name.into(),
            pci: None,
            driver_version: Some("1.2".into()),
            problem: None,
            basic_driver: false,
        }
    }

    #[test]
    fn the_list_of_the_engine_is_read() {
        let found = devices(PRINTED);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "Vulkan0");
        assert_eq!(found[0].name, "AMD Radeon(TM) Graphics");
        assert_eq!(found[1].free_bytes, 7900 << 20);
        for other in [
            "",
            "Available devices:\n  (none)\n",
            "  Vulkan0: no memory\n",
            "  Vulkan0 --x: A (1 MiB, 1 MiB free)\n",
            "  Vulkan0: A (1 MiB, 99999999999999999999 MiB free)\n",
            "  Vulkan0: A (1 MiB, 18446744073709551615 MiB free)\n",
        ] {
            assert_eq!(devices(other), [], "{other}");
        }
    }

    #[test]
    fn a_card_that_is_ill_or_small_is_not_tried() {
        let names = |gpus: &[Gpu]| -> Vec<String> {
            let found = worth_a_try(devices(PRINTED), gpus, &SMALL);
            found.into_iter().map(|device| device.id).collect()
        };
        assert_eq!(names(&[]), ["Vulkan1", "Vulkan0"]);
        let mut ill = gpu("NVIDIA GeForce RTX 0000");
        ill.problem = Some(43);
        assert_eq!(names(&[ill, gpu("AMD Radeon(TM) Graphics")]), ["Vulkan0"]);
        let mut basic = gpu("AMD Radeon(TM) Graphics");
        basic.basic_driver = true;
        assert_eq!(names(&[basic]), ["Vulkan1"]);
        let small = "  Vulkan0: A (3000 MiB, 3000 MiB free)\n";
        assert_eq!(worth_a_try(devices(small), &[], &SMALL), []);
        let busy = "  Vulkan0: A (4096 MiB, 1000 MiB free)\n";
        let busy = worth_a_try(devices(busy), &[], &SMALL);
        assert!(!has_room(&busy[0], &SMALL));
    }

    #[test]
    fn only_a_recent_reset_counts() {
        let now = 100 * RECENT_MS;
        let event = |id, ago| LogEvent {
            provider: "Display".into(),
            id,
            level: 3,
            unix_ms: now - ago,
            message: String::new(),
        };
        assert!(was_ill_lately(&[event(4101, 1000)], now));
        assert!(!was_ill_lately(&[event(4101, RECENT_MS)], now));
        assert!(!was_ill_lately(&[event(1, 1000)], now));
    }

    #[test]
    fn a_new_driver_is_a_new_key() {
        let (one, mut two) = ([gpu("A"), gpu("B")], [gpu("B"), gpu("A")]);
        assert_eq!(key(&one, "m"), key(&two, "m"));
        assert_ne!(key(&one, "m"), key(&one, "n"));
        two[0].problem = Some(43);
        assert_ne!(key(&one, "m"), key(&two, "m"));
        two[0].problem = None;
        two[0].driver_version = Some("1.3".into());
        assert_ne!(key(&one, "m"), key(&two, "m"));
    }

    #[test]
    fn the_question_is_long() {
        // The numbers in it are one token for each digit. The check itself looks at what the engine counted.
        assert!(question().unwrap().body().len() > 6000);
    }

    #[test]
    fn a_card_passes_when_it_is_right_and_faster() {
        let trial = |seconds, text: &str, prompt_tokens| Trial {
            took: Duration::from_secs(seconds),
            reply: Reply {
                text: text.into(),
                prompt_tokens,
                cached_tokens: None,
            },
        };
        let network = r#"{"reason":"a","tool":"check","what":"network"}"#;
        let processor = trial(10, network, 1600);
        let other_words = r#"{"reason":"b","tool":"check","what":"network"}"#;
        assert!(passes(&processor, &trial(8, other_words, 1600)));
        assert!(!passes(&processor, &trial(9, network, 1600)));
        assert!(!passes(&processor, &trial(1, network, 1500)));
        let other = r#"{"reason":"a","tool":"check","what":"memory"}"#;
        assert!(!passes(&processor, &trial(1, other, 1600)));
        assert!(!passes(&trial(10, "@@@@", 1600), &trial(1, "@@@@", 1600)));
    }
}
