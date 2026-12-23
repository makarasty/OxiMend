mod common;

use common::Random;
use mend_core::sanitise::{Known, sanitise};

const FIXTURE: &str = include_str!("fixtures/sanitise.txt");
const SHORT_NAMES: &str = include_str!("fixtures/sanitise-short-names.txt");

fn table(file: &str) -> (Known, Vec<(String, String)>) {
    let mut known = Known::default();
    let mut rows = Vec::new();
    for line in file.lines().filter(|line| !line.starts_with('#')) {
        if let Some((text, clean)) = line.split_once(" => ") {
            rows.push((text.replace('¶', "\n"), clean.replace('¶', "\n")));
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
    let (known, rows) = table(FIXTURE);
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
    let (known, rows) = table(FIXTURE);
    let (text, clean): (Vec<String>, Vec<String>) = rows.into_iter().unzip();
    // A blank line, because a serial number may stand on the line behind its label.
    assert_eq!(sanitise(&text.join("\n\n"), &known), clean.join("\n\n"));
}

/// The caller may know only the first name, or the short name of the folder.
#[test]
fn a_known_name_does_not_leave_the_rest_of_a_longer_one() {
    let (known, rows) = table(SHORT_NAMES);
    for (text, clean) in rows {
        assert_eq!(sanitise(&text, &known), clean);
    }
}

#[test]
fn a_login_longer_than_the_window_is_masked() {
    for length in [10, 255, 256, 257, 5000] {
        let login = "a:".to_owned() + &"b%2F".repeat(length / 4) + "c";
        let text = format!("get https://{login}@example.com/x?y now");
        let clean = "get https://[REDACTED]@example.com/x?y now";
        assert_eq!(sanitise(&text, &Known::default()), clean, "{length}");
    }
}

/// Windows allows folder names of 64 characters, however many bytes they take.
#[test]
fn a_name_of_64_characters_is_still_one_name() {
    for letter in ["b", "\u{44f}"] {
        let first = if letter == "b" {
            "[USER_ASCII]"
        } else {
            "[USER_CYRILLIC]"
        };
        let whole = first.replace("[USER_ASCII]", "") + "[USER_SPACES]";
        let name = format!("{letter} ").repeat(31) + letter + letter;
        assert_eq!(name.chars().count(), 64);
        let mask = |name: &str| sanitise(&format!(r"\Users\{name}\x"), &Known::default());
        assert_eq!(mask(&name), format!(r"\Users\{whole}\x"));
        // One more, and nothing says where the name ends, so only its first word is sure.
        let rest = format!("{}{letter}", &name[letter.len()..]);
        assert_eq!(mask(&(name + letter)), format!(r"\Users\{first}{rest}\x"));
    }
}

#[test]
fn blank_known_names_do_not_switch_masking_off() {
    let (mut known, rows) = table(SHORT_NAMES);
    for blank in ["", "  "] {
        known.users.insert(0, blank.into());
        known.computers.insert(0, blank.into());
        known.networks.insert(0, blank.into());
    }
    for (text, clean) in rows {
        assert_eq!(sanitise(&text, &known), clean);
    }
}

/// Whatever a secret is made of, nothing of it is left on its line.
#[test]
fn no_piece_of_a_labelled_secret_is_left() {
    let signs: Vec<char> = "aZ9\u{444} ()[]{},;:&=+$#@!?*%^~|<>/\\-_.'`"
        .chars()
        .collect();
    let labels = [
        "password: ",
        "Password=",
        "PIN secret = ",
        "\"token\": \"",
        "--password ",
        "--password \"",
        "Key Content            : ",
        "\u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}: ",
        "DefaultPassword    REG_SZ    ",
    ];
    for seed in 0..5000 {
        let mut random = Random(seed);
        let mut secret = String::from("q");
        for _ in 0..random.below(20) {
            secret.push(*random.pick(&signs));
        }
        secret.push('q');
        let label = random.pick(&labels);
        let end = if label.ends_with('"') { "\"" } else { "" };
        let text = format!("before\n{label}{secret}{end}\nafter");
        let clean = format!("before\n{label}[REDACTED]{end}\nafter");
        assert_eq!(sanitise(&text, &Known::default()), clean, "{text}");
    }
}

/// Text made to be slow. All on one line, because the end of the line is as far as a rule may look.
#[test]
fn a_megabyte_of_hostile_text_takes_seconds() {
    // The quoted ones come first, so that most of the megabyte lies behind them. "user: " takes the
    // rest of the line with it.
    const PIECES: [&str; 32] = [
        "serial: \"a\" ",
        "password: \"\"",
        "\"",
        "\\\"",
        "f:",
        "\\",
        "/",
        "a\\",
        "\\\\a",
        "Users\\",
        "Users\\a ",
        "Users\\A B",
        "a@",
        "a%40",
        "1.",
        "1:",
        "::",
        "a:",
        "0-",
        "00-",
        "a",
        "A1b",
        " ",
        "://",
        "S-1-5-21-",
        "eyJ",
        "-----BEGIN ",
        "password",
        "<Data Name=",
        "UNC\\",
        "\u{44f}",
        "user: ",
    ];
    let known = Known {
        users: vec!["aaaaaaaa".into(), "A B".into()],
        ..Known::default()
    };
    let size = (1 << 20) / PIECES.len();
    let text: String = PIECES
        .iter()
        .map(|piece| piece.repeat(size / piece.len()))
        .collect();
    let started = std::time::Instant::now();
    let clean = sanitise(&text, &known);
    let took = started.elapsed();
    assert_ne!(clean, "[REDACTED]");
    assert!(took.as_secs() < 120, "{took:?}");
}

/// Rows glued together, cut anywhere, with tags and single characters in between, and with names that
/// look like parts of our tags.
#[test]
fn running_it_twice_changes_nothing() {
    let (mut known, rows) = table(FIXTURE);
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
            let (row, _) = random.pick(&rows);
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
