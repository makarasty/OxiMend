mod common;

use common::Random;
use mend_core::sanitise::{Known, sanitise};

const FIXTURE: &str = include_str!("fixtures/sanitise.txt");

fn table() -> (Known, Vec<(&'static str, &'static str)>) {
    let mut known = Known::default();
    let mut rows = Vec::new();
    for line in FIXTURE.lines().filter(|line| !line.starts_with('#')) {
        if let Some((text, clean)) = line.split_once(" => ") {
            rows.push((text, clean));
        } else if let Some(name) = line.strip_prefix("user: ") {
            known.users.push(name.into());
        } else if let Some(name) = line.strip_prefix("computer: ") {
            known.computers.push(name.into());
        } else if let Some(name) = line.strip_prefix("network: ") {
            known.networks.push(name.into());
        } else {
            assert_eq!(line, "");
        }
    }
    (known, rows)
}

#[test]
fn the_table_of_paths_addresses_tokens_and_names() {
    let (known, rows) = table();
    assert!(rows.len() > 90);
    let wrong: Vec<_> = rows
        .iter()
        .map(|(text, clean)| (text, clean, sanitise(text, &known)))
        .filter(|(_, clean, got)| got != *clean)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Built here, because a repository scanner would take them for real keys.
#[test]
fn keys_known_by_their_first_letters() {
    let known = Known::default();
    let body = "aB3dE5fG7hJ9";
    for prefix in ["ghp_", "github_pat_", "sk-", "AKIA", "xoxb-", "eyJ"] {
        let text = format!("key {prefix}{body}{body}{body}, end");
        assert_eq!(sanitise(&text, &known), "key [REDACTED], end");
    }
    let pem = |what: &str| format!("-----{what} RSA PRIVATE KEY-----");
    let text = format!("a\n{}\nabc\ndef\n{}\nb", pem("BEGIN"), pem("END"));
    assert_eq!(sanitise(&text, &known), "a\n[REDACTED]\nb");
    let cut = format!("a\n{}\nabc", pem("BEGIN"));
    assert_eq!(sanitise(&cut, &known), "a\n[REDACTED]");
    let blob = format!("{body}{body}{body}==");
    assert_eq!(sanitise(&blob, &known), "[REDACTED]");
}

#[test]
fn rows_do_not_disturb_each_other() {
    let (known, rows) = table();
    let join = |pick: fn(&(&'static str, &'static str)) -> &'static str| {
        rows.iter().map(pick).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(sanitise(&join(|row| row.0), &known), join(|row| row.1));
}

/// Rows glued together, cut anywhere, with tags and single characters in between, and with names that
/// look like parts of our tags.
#[test]
fn running_it_twice_changes_nothing() {
    let (mut known, rows) = table();
    for name in [
        "ASCII",
        "HOST",
        "REDACTED",
        "[USER_ASCII]",
        "IP_LAN]",
        "   ",
    ] {
        known.users.push(name.into());
        known.networks.push(format!("{name} 5"));
    }
    let glue = [
        "",
        "",
        " ",
        "\n",
        "\\",
        "\\\\",
        "/",
        "//",
        ":",
        "=",
        "\"",
        "@",
        ".",
        "-",
        "%",
        "[",
        "]",
        "::",
        "[HOST]",
        "[USER_ASCII]",
        "[REDACTED]",
        "[IP_LAN]",
        "password: ",
        "Users\\",
        "UNC\\",
        "1",
        "a",
        "\u{42f}",
        "\u{301}",
        "\u{130}",
    ];
    let mut changed = 0;
    for seed in 0..10_000 {
        let mut random = Random(seed);
        let mut text = String::new();
        for _ in 0..=random.below(5) {
            let (row, _) = *random.pick(&rows);
            let from = row.floor_char_boundary(random.below(row.len()));
            let to = row.ceil_char_boundary(from + random.below(row.len() - from + 1));
            text.push_str(&row[from..to]);
            text.push_str(random.pick(&glue));
            text.push_str(random.pick(&glue));
        }
        let once = sanitise(&text, &known);
        assert_eq!(sanitise(&once, &known), once, "seed {seed}: {text}");
        changed += usize::from(once != text);
    }
    assert!(changed > 3_000);
}
