//! What the user reads before agreeing.

use mend_core::{
    contract::{Bytes, Language, Target, Value},
    journal::{Record, State},
    policy::Change,
};

use super::adapter::alias;
use crate::reg;

pub fn apply(language: Language, change: &Change) -> String {
    let label = if change.entry().can_be_undone() {
        "can"
    } else {
        "cannot"
    };
    let what = say(language, change.entry().id, change.target(), change.old());
    format!("{what} {}", template(language, label).unwrap_or_default())
}

pub fn undo(language: Language, record: &Record) -> String {
    let key = match &record.target {
        Target::RegistryValue { name, .. } => format!("undo.{name}"),
        Target::HostsLine { .. } => "undo.hosts".into(),
        Target::AdapterDns { .. } => "undo.dns".into(),
        Target::WinHttpProxy => "undo.winhttp".into(),
        Target::Adapter { .. } | Target::DnsCache | Target::WinsockCatalog => "undo.other".into(),
    };
    say(language, &key, &record.target, &record.old)
}

/// The rest of a change that was cut short. `None` when its records leave nothing to finish.
pub fn finish(language: Language, record: &Record) -> Option<String> {
    match (record.state, &record.target) {
        (State::UndoPrepared, _) => Some(undo(language, record)),
        (_, target @ Target::Adapter { .. }) => {
            Some(say(language, "finish.adapter", target, &record.old))
        }
        _ => None,
    }
}

/// For a hosts file that holds a part of a write.
pub fn whole_hosts(language: Language) -> String {
    template(language, "finish.hosts")
        .unwrap_or_default()
        .into()
}

fn say(language: Language, key: &str, target: &Target, value: &Value) -> String {
    let mut words = Vec::new();
    if let Target::AdapterDns { adapter, .. } | Target::Adapter { adapter } = target {
        words.push(alias(adapter).unwrap_or_else(|_| adapter.clone()));
    }
    match value {
        Value::Line(Bytes(line)) => words.push(String::from_utf8_lossy(line).into_owned()),
        Value::Servers(servers) => words.push(servers.clone()),
        Value::Proxy { server, .. } => words.push(server.clone()),
        Value::Registry { data, .. } => words.push(reg::text(&data.0)),
        _ => {}
    }
    let template = template(language, key).or_else(|| template(language, "undo.other"));
    fill(template.unwrap_or_default(), &words)
}

fn template(language: Language, key: &str) -> Option<&'static str> {
    let texts = match language {
        Language::En => include_str!("../../lang/changes.en.txt"),
        Language::Ru => include_str!("../../lang/changes.ru.txt"),
    };
    texts
        .lines()
        .filter_map(|line| line.split_once('|'))
        .find_map(|(known, text)| (known == key).then_some(text))
}

/// Puts the words in the places `{0}` and `{1}`. Braces in a word stay as they are.
fn fill(template: &str, words: &[String]) -> String {
    let mut text = String::new();
    let mut parts = template.split('{');
    text.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let (number, rest) = part.split_once('}').unwrap_or_default();
        let word = number.parse().ok().and_then(|n: usize| words.get(n));
        text.push_str(&plain(word.map_or("?", String::as_str)));
        text.push_str(rest);
    }
    text
}

/// One short line without characters that hide or reorder text: a value may come from malware.
fn plain(word: &str) -> String {
    const LONGEST: usize = 100;
    let mut plain: String = word
        .trim()
        .chars()
        .take(LONGEST)
        .map(|c| match c {
            '\t' => ' ',
            '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect();
    if word.trim().chars().nth(LONGEST).is_some() {
        plain.push('\u{2026}');
    }
    plain
}

#[cfg(test)]
mod tests {
    use mend_core::catalogue::ENTRIES;

    use super::*;

    #[test]
    fn every_entry_has_a_text_in_both_languages() {
        let others = "finish.adapter finish.hosts undo.ProxyEnable undo.AutoConfigURL undo.hosts undo.dns \
                      undo.winhttp undo.other can cannot";
        for key in ENTRIES
            .iter()
            .map(|entry| entry.id)
            .chain(others.split_whitespace())
        {
            let [en, ru] = [Language::En, Language::Ru].map(|l| template(l, key).unwrap());
            assert_ne!(en, ru);
            for place in ["{0}", "{1}"] {
                assert_eq!(en.contains(place), ru.contains(place), "{key}");
            }
        }
    }

    #[test]
    fn a_word_cannot_disguise_itself() {
        let word = |text: &str| fill("<{0}>", &[text.into(), "second".into()]);
        assert_eq!(word(" 1.1.1.1\ta.example "), "<1.1.1.1 a.example>");
        assert_eq!(word("{1}"), "<{1}>");
        assert_eq!(word("a\0b\nc\u{202e}d"), "<a\u{fffd}b\u{fffd}c\u{fffd}d>");
        assert_eq!(
            word(&"\u{44f}".repeat(101)),
            format!("<{}\u{2026}>", "\u{44f}".repeat(100))
        );
        assert_eq!(
            word(&"\u{44f}".repeat(100)),
            format!("<{}>", "\u{44f}".repeat(100))
        );
        assert_eq!(fill("{0} {1}", &["one".into()]), "one ?");
    }
}
