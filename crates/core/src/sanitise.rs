//! Takes identity out of text that is about to leave the PC and keeps the clue.
//!
//! Every rule looks at one place in the text and may replace what starts there by a tag. Tags are never
//! looked into, so each pass leaves less to find, and the passes stop when one changes nothing. That is
//! also why running the sanitiser on its own output changes nothing.
//!
//! The text may come from anywhere, so the work has to stay in proportion to its length. A rule sees
//! only a window around its place; it reads further only over text that it then replaces.

use std::{
    borrow::Cow,
    net::{Ipv4Addr, Ipv6Addr},
    sync::LazyLock,
};

/// Bytes a rule sees to each side. Longer than any name, address or label.
const WINDOW: usize = 256;
/// Real text needs three. Text made to need more is not worth keeping.
const PASSES: usize = 16;

/// Kind and label.
static LABELS: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
    data(include_str!("../data/sanitise-labels.txt"))
        .filter_map(|line| line.split_once(' '))
        .collect()
});
const USER_FOLDERS: &str = include_str!("../data/user-folders.txt");
const VERSION_WORDS: &str = include_str!("../data/version-words.txt");

const HOST: &str = "[HOST]";
const SHARE: &str = "[SHARE]";
const WIFI: &str = "[WIFI]";
const MAC: &str = "[MAC]";
const LAN: &str = "[IP_LAN]";
const PUBLIC: &str = "[IP_PUBLIC]";
const NO_DHCP: &str = "[IP_APIPA_NO_DHCP]";
const SECRET: &str = "[REDACTED]";
const CYRILLIC: &str = "[USER_CYRILLIC]";
const NON_ASCII: &str = "[USER_NON_ASCII]";
const SPACES: &str = "[USER_SPACES]";
const ASCII: &str = "[USER_ASCII]";
const TAGS: [&str; 12] = [
    HOST, SHARE, WIFI, MAC, LAN, PUBLIC, NO_DHCP, SECRET, CYRILLIC, NON_ASCII, SPACES, ASCII,
];

/// Names only the caller can know. One shorter than three letters is masked in paths only: as a plain
/// word it would match half the text.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub users: Vec<String>,
    pub computers: Vec<String>,
    pub networks: Vec<String>,
}

/// One place in the text.
struct Place<'a> {
    before: &'a str,
    ahead: &'a str,
    /// Everything from here on. Only for text that is about to be replaced.
    rest: &'a str,
    known: &'a Known,
}

/// The length of the match and what to put in its place.
type Found = Option<(usize, String)>;

type Rule = fn(&Place) -> Found;

/// The first rule that matches wins.
const RULES: [Rule; 13] = [
    secret,
    user_folder,
    server,
    share,
    domain_user,
    account_id,
    url_login,
    email,
    labelled_name,
    mac,
    ip,
    key,
    known_name,
];

pub fn sanitise(text: &str, known: &Known) -> String {
    let clean = |names: &[String]| {
        let names = names.iter().map(|name| name.trim().to_owned());
        names.filter(|name| !name.is_empty()).collect()
    };
    let known = Known {
        users: clean(&known.users),
        computers: clean(&known.computers),
        networks: clean(&known.networks),
    };
    // Secrets go first, alone: another rule might take only the start of one, as in "User: x --password a,b".
    let mut text = pass(text, &known, &[secret]);
    for _ in 0..PASSES {
        let next = pass(&text, &known, &RULES);
        if next == text {
            return text;
        }
        text = next;
    }
    SECRET.into()
}

/// Where a table with one column of serial numbers is, as `wmic` and PowerShell print it.
#[derive(Clone, Copy, PartialEq)]
enum Column {
    Outside,
    Header,
    Value,
}

impl Column {
    fn next(self, line: &str) -> Self {
        let header = line.len() < 64 && {
            let line = line.to_lowercase();
            LABELS
                .iter()
                .any(|&(kind, label)| kind == "serial" && label == line)
        };
        match self {
            _ if header => Self::Header,
            Self::Header if line.trim_matches('-').is_empty() => Self::Header,
            Self::Header => Self::Value,
            Self::Value if !line.is_empty() && !line.contains(char::is_whitespace) => Self::Value,
            _ => Self::Outside,
        }
    }
}

fn pass(text: &str, known: &Known, rules: &[Rule]) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut at, mut line_end) = (0, 0);
    let mut column = Column::Outside;
    while let Some(c) = text[at..].chars().next() {
        if at >= line_end {
            line_end = text[at..].find('\n').map_or(text.len(), |n| at + n + 1);
            // A match may have ended in the middle of a line.
            if at == 0 || text[..at].ends_with('\n') {
                let line = &text[at..line_end];
                let value = line.trim();
                column = column.next(value);
                if column == Column::Value && value != SECRET {
                    let (before, after) = line.split_once(value).unwrap_or_default();
                    out.extend([before, SECRET, after]);
                    at = line_end;
                    continue;
                }
            }
        }
        if let Some(tag) = TAGS.iter().find(|tag| text[at..].starts_with(**tag)) {
            out.push_str(tag);
            at += tag.len();
            continue;
        }
        let place = Place {
            before: &text[text.ceil_char_boundary(at.saturating_sub(WINDOW))..at],
            ahead: &text[at..text.floor_char_boundary(at + WINDOW)],
            rest: &text[at..],
            known,
        };
        if let Some((length, tag)) = rules.iter().find_map(|rule| rule(&place)) {
            out.push_str(&tag);
            at += length;
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
    out
}

fn is_slash(c: char) -> bool {
    matches!(c, '\\' | '/')
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

fn data(file: &'static str) -> impl Iterator<Item = &'static str> {
    file.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// Whether a word may start behind this text.
fn starts_word(before: &str) -> bool {
    !before.ends_with(char::is_alphanumeric)
}

/// The length of the longest start of `text` made of such characters.
fn run(text: &str, of: impl Fn(char) -> bool) -> usize {
    text.find(|c| !of(c)).unwrap_or(text.len())
}

/// The last word of `text`, made of such characters.
fn last_word(text: &str, of: impl Fn(char) -> bool) -> &str {
    &text[text.trim_end_matches(of).len()..]
}

/// The length of `name` at the start of `text`, whatever the case, if a word ends there too.
fn name_at(text: &str, name: &str) -> Option<usize> {
    let mut rest = text.chars();
    for expected in name.chars() {
        let c = rest.next()?;
        if c != expected && !c.to_lowercase().eq(expected.to_lowercase()) {
            return None;
        }
    }
    let rest = rest.as_str();
    let cut = name.ends_with(char::is_alphanumeric) && rest.starts_with(char::is_alphanumeric);
    (!cut).then_some(text.len() - rest.len())
}

fn longest(names: &[String], text: &str) -> Option<usize> {
    names.iter().filter_map(|name| name_at(text, name)).max()
}

fn user_tag(name: &str) -> String {
    let cyrillic = |c: char| ('\u{400}'..='\u{52f}').contains(&c);
    let mut tag = String::new();
    if name.contains(cyrillic) {
        tag.push_str(CYRILLIC);
    } else if !name.is_ascii() {
        tag.push_str(NON_ASCII);
    }
    if name.contains(char::is_whitespace) {
        tag.push_str(SPACES);
    }
    if tag.is_empty() {
        tag.push_str(ASCII);
    }
    tag
}

/// A user name with nothing to mark its end. The longer of what the caller knows and a guess is masked,
/// but the tag describes only what is sure: the known name or the first word. A guess that took in the
/// words behind the name would report a cause that is not there.
fn unclosed_user(text: &str, guess: usize, known: &Known) -> Found {
    let sure = longest(&known.users, text);
    let length = guess.max(sure.unwrap_or(0));
    let first = sure.unwrap_or_else(|| run(&text[..guess], |c| !c.is_whitespace()));
    (length > 0).then(|| (length, user_tag(&text[..first])))
}

/// The length of a name without the label of the next value: "Alice Password", "alice Computer".
fn until_label(name: &str) -> usize {
    let label = |&(at, _): &(usize, &str)| {
        let next = &name[at + 1..];
        LABELS
            .iter()
            .any(|(_, label)| name_at(next, label).is_some())
    };
    let end = name.match_indices(' ').find(label);
    end.map_or(name.len(), |(at, _)| name[..at].trim_end().len())
}

/// The length of a word and the capitalised words behind it, up to a label.
fn loose_name(text: &str) -> usize {
    let word = |from: &str| {
        let end = run(from, |c| {
            !c.is_whitespace() && !",;()[]{}<>|\"'`*?:!\\/&=".contains(c)
        });
        from[..end].trim_end_matches('.').len()
    };
    let mut end = word(text);
    while end > 0
        && let Some(next) = text[end..].strip_prefix(' ')
        && next.starts_with(char::is_uppercase)
    {
        end += 1 + word(next);
    }
    until_label(&text[..end])
}

/// The length of a file name that ends for sure: at the same slash that stands before it, or at the
/// quote the whole path began with. Windows allows no longer folder names for users than this.
fn closed_name(before: &str, ahead: &str) -> Option<usize> {
    const LONGEST: usize = 64;
    let quote = opening_quote(before);
    let slash = before.chars().next_back().filter(|&c| is_slash(c));
    let inside =
        |c: char| !is_slash(c) && !c.is_control() && !"<>:\"|?*".contains(c) && Some(c) != quote;
    let end = run(ahead, inside);
    let next = ahead[end..].chars().next()?;
    let name = &ahead[..end];
    let closed = (Some(next) == slash && !name.ends_with(' ')) || Some(next) == quote;
    (closed && name.chars().take(LONGEST + 1).count() <= LONGEST).then_some(end)
}

/// The quote right before the start of the path that `before` ends with.
fn opening_quote(before: &str) -> Option<char> {
    let at = before.rfind(is_quote)?;
    let mut path = before[at..].chars();
    let quote = path.next();
    let path = path.as_str();
    let drive = path.starts_with(|c: char| c.is_ascii_alphabetic()) && path[1..].starts_with(':');
    (drive || path.starts_with(is_slash))
        .then_some(quote)
        .flatten()
}

/// What stands before the slashes that end `text`, or `None` when it does not end with any.
fn before_slashes(text: &str) -> Option<&str> {
    let before = text.trim_end_matches(is_slash);
    (before.len() < text.len()).then_some(before)
}

fn is_user_folder(name: &str) -> bool {
    let name = name.to_lowercase();
    data(USER_FOLDERS).any(|folder| folder == name)
}

fn last_part(path: &str) -> &str {
    path.rsplit(is_slash).next().unwrap_or(path)
}

/// `Jane%20Roe` as it is on the disk, so that the tag tells the truth about it.
fn percent_decoded(name: &str) -> Cow<'_, str> {
    let mut bytes = Vec::with_capacity(name.len());
    let mut rest = name.as_bytes();
    while let Some((&first, more)) = rest.split_first() {
        let pair = more.get(..2).and_then(|pair| str::from_utf8(pair).ok());
        match pair.and_then(|pair| u8::from_str_radix(pair, 16).ok()) {
            Some(byte) if first == b'%' => {
                bytes.push(byte);
                rest = &more[2..];
            }
            _ => {
                bytes.push(first);
                rest = more;
            }
        }
    }
    String::from_utf8(bytes).map_or(Cow::Borrowed(name), Cow::Owned)
}

/// `C:\Users\<name>\`, with either slash, doubled or not.
fn user_folder(place: &Place) -> Found {
    let Place { before, ahead, .. } = *place;
    let parent = before_slashes(before)?;
    let folder = last_part(parent);
    if folder.len() == parent.len() || !is_user_folder(folder) {
        return None;
    }
    // `%USERNAME%` is no name, and neither is `$env:USERNAME`. `%D0%98` is a letter of one.
    let variable = ahead.strip_prefix('%').is_some_and(|name| {
        let end = run(name, |c| c.is_ascii_alphanumeric() || c == '_');
        end > 2 && name[end..].starts_with('%')
    });
    if variable || ahead.starts_with('$') {
        return None;
    }
    let shared = |name: &str| {
        let names = ["public", "default", "default user", "all users"];
        names.contains(&name.to_lowercase().as_str())
    };
    if let Some(end) = closed_name(before, ahead) {
        let name = &ahead[..end];
        return (end > 0 && !shared(name)).then(|| (end, user_tag(&percent_decoded(name))));
    }
    let guess = loose_name(ahead);
    if shared(&ahead[..run(&ahead[..guess], |c| !c.is_whitespace())]) {
        return None;
    }
    unclosed_user(ahead, guess, place.known)
}

/// Whether `text` ends with the slashes that start a network path. In a path with doubled slashes, a
/// drive or a folder stands before them.
fn starts_network_path(text: &str) -> bool {
    let Some(before) = before_slashes(text) else {
        return false;
    };
    if let Some(long_form) = before.strip_suffix("UNC") {
        return before_slashes(long_form).is_some_and(|b| b.ends_with('?'));
    }
    let slashes = &text[before.len()..];
    if !matches!(slashes.len(), 2 | 4) {
        return false;
    }
    if let Some(label) = before.strip_suffix(':') {
        let word = last_word(label, char::is_alphanumeric);
        return if slashes.starts_with('/') {
            matches!(word, "file" | "smb")
        } else {
            word.chars().count() != 1
        };
    }
    !before.ends_with(|c: char| c.is_alphanumeric() || ".?])$%_-".contains(c))
}

/// The computer in `\\computer\share`.
fn server(place: &Place) -> Found {
    let Place { before, ahead, .. } = *place;
    if !starts_network_path(before) {
        return None;
    }
    let end = run(ahead, |c| c.is_alphanumeric() || "-_.$".contains(c));
    let name = &ahead[..end];
    let local = matches!(name, "" | "." | "localhost") || name.parse::<Ipv4Addr>().is_ok();
    // Two forward slashes also start a comment.
    let path = ahead[end..].starts_with(is_slash) || before.ends_with('\\');
    (!local && path).then(|| (end, HOST.into()))
}

/// The share in `\\computer\share`. The hidden ones Windows makes, such as `C$`, name nobody.
fn share(place: &Place) -> Found {
    let Place { before, ahead, .. } = *place;
    let computer = before_slashes(before)?;
    // It may be a tag by now.
    let name = last_word(computer, |c| c.is_alphanumeric() || "-_.$[]".contains(c));
    let start = &computer[..computer.len() - name.len()];
    if matches!(name, "" | ".") || !starts_network_path(start) {
        return None;
    }
    let end = closed_name(before, ahead).unwrap_or_else(|| loose_name(ahead));
    let name = &ahead[..end];
    (end > 0 && !name.ends_with('$') && !is_user_folder(name)).then(|| (end, SHARE.into()))
}

/// `DOMAIN\user`. It looks like a relative path, a registry key or a device id, so the left part has
/// to look like a computer or a domain.
fn domain_user(place: &Place) -> Found {
    let Place {
        before,
        ahead,
        known,
        ..
    } = *place;
    if !starts_word(before) || before.ends_with(['\\', '/', '_', '-', '.', '%', '&']) {
        return None;
    }
    let left = longest(&known.computers, ahead)
        .unwrap_or_else(|| run(ahead, |c| c.is_alphanumeric() || "-_.".contains(c)));
    let slashes = run(&ahead[left..], |c| c == '\\');
    if !matches!(slashes, 1 | 2) {
        return None;
    }
    let (domain, user) = (&ahead[..left], &ahead[left + slashes..]);
    let (end, tag) = unclosed_user(user, loose_name(user), known)?;
    let name = &user[..end];
    if user[end..].starts_with(['\\', '/', '&', '*'])
        || is_file(name)
        || !name.contains(char::is_alphanumeric)
    {
        return None;
    }
    // `C:\Program Files\Some Company\Tool`, where only the last word looks like a domain.
    let folder = last_part(before).trim_end();
    let in_path = folder.len() < before.trim_end().len()
        && !folder.is_empty()
        && !is_file(folder)
        && folder
            .split(' ')
            .all(|word| word.starts_with(|c: char| c.is_uppercase() || c == '('));
    if in_path && domain.contains(char::is_lowercase) && longest(&known.computers, ahead).is_none()
    {
        return None;
    }
    let cloud = ["azuread", "microsoftaccount"].contains(&domain.to_lowercase().as_str());
    if !cloud && !is_domain(domain, known) {
        return None;
    }
    let domain = if cloud { domain } else { HOST };
    let slashes = &ahead[left..left + slashes];
    Some((
        left + slashes.len() + end,
        format!("{domain}{slashes}{tag}"),
    ))
}

fn is_domain(name: &str, known: &Known) -> bool {
    /// Folders, registry keys, device buses and the last word of Windows' own account groups.
    #[rustfmt::skip]
    const NOT_DOMAINS: [&str; 78] = [
        "acpi", "appdata", "apppool", "authority", "bin", "bth", "bthenum", "builtin", "classes",
        "common", "config", "control", "currentcontrolset", "currentversion", "desktop", "device",
        "display", "documents", "downloads", "drivers", "driverstore", "etc", "explorer", "files",
        "fonts", "hardware", "hdaudio", "hid", "hkcc", "hkcr", "hkcu", "hklm", "hku", "host", "inf",
        "local", "locallow", "logs", "machine", "manager", "microsoft", "modules", "music", "pci",
        "pictures", "policies", "prefetch", "program", "programdata", "programs", "registry",
        "roaming", "root", "sam", "scsi", "security", "service", "services", "setup", "shared",
        "software", "storage", "swd", "system", "system32", "systemapps", "syswow64", "tasks",
        "temp", "tmp", "usb", "usbstor", "user", "users", "videos", "windows", "windowsapps",
        "winsxs",
    ];
    let lower = name.to_lowercase();
    if known.computers.iter().any(|c| c.to_lowercase() == lower)
        || ["desktop-", "laptop-", "win-"]
            .iter()
            .any(|p| lower.starts_with(p))
    {
        return true;
    }
    if name.chars().count() < 2
        || NOT_DOMAINS.contains(&lower.as_str())
        || lower.starts_with("hkey_")
        || is_file(name)
        || !name.contains(char::is_alphabetic)
    {
        return false;
    }
    let upper = name.contains(char::is_uppercase);
    // In other alphabets a capital letter more likely starts the name of a folder.
    let shouted = upper && !name.contains(char::is_lowercase);
    shouted || (name.is_ascii() && (upper || name.contains(['_', '.'])))
}

fn is_file(name: &str) -> bool {
    const KINDS: [&str; 22] = [
        "bat", "cab", "cat", "cmd", "dat", "dll", "dmp", "evtx", "exe", "inf", "ini", "json",
        "lnk", "log", "msi", "ps1", "reg", "sys", "tmp", "txt", "xml", "zip",
    ];
    name.rsplit_once('.')
        .is_some_and(|(_, kind)| KINDS.contains(&kind.to_lowercase().as_str()))
}

/// The security identifier of a person. The short well-known ones, such as `S-1-5-18`, stay.
fn account_id(place: &Place) -> Found {
    let personal = ["S-1-5-21-", "S-1-12-1-", "s-1-5-21-", "s-1-12-1-"];
    let found = starts_word(place.before) && personal.iter().any(|p| place.ahead.starts_with(p));
    found.then(|| {
        let digits = run(&place.ahead[1..], |c| c.is_ascii_digit() || c == '-');
        (1 + digits, SECRET.into())
    })
}

/// What the label says about the value that starts behind `before`: "password:", `"token":"`,
/// `<Data Name="TargetUserName">`, `--password `, `DefaultPassword REG_SZ `.
fn label(before: &str) -> Option<&'static str> {
    let around = |c: char| c.is_whitespace() || is_quote(c) || c == '\\';
    let mark = |c: char| matches!(c, ':' | '=');
    if let Some(element) = before.strip_suffix('>') {
        let element = &element[element.rfind('<')? + 1..];
        let name = element
            .split_once("Name=")
            .map_or(element, |(_, name)| name)
            .trim_matches(is_quote)
            .to_lowercase();
        let found = LABELS.iter().find(|(_, label)| name.ends_with(label));
        return found.map(|&(kind, _)| kind);
    }
    let near = before.trim_end_matches(around);
    let spaced = before[near.len()..].contains(char::is_whitespace);
    let upper = last_word(near, |c| c.is_ascii_alphanumeric() || c == '_');
    let registry = matches!(upper, "REG_SZ" | "REG_EXPAND_SZ" | "REG_MULTI_SZ");
    let marked = near.ends_with(mark) || registry;
    if !marked && !spaced {
        return None;
    }
    let name = if registry {
        &near[..near.len() - upper.len()]
    } else {
        near
    };
    // `ipconfig` fills the space before the colon with dots.
    let name = name.trim_end_matches(|c| around(c) || mark(c) || c == '.');
    let from = name.ceil_char_boundary(name.len().saturating_sub(64));
    let name = name[from..].to_lowercase();
    if !marked {
        // Without a mark only an option of a command line and two fixed phrases count.
        if name.ends_with("serial number is") || name.ends_with("bearer") {
            return Some("secret");
        }
        let word = last_word(&name, |c| c.is_alphanumeric() || c == '_');
        let option = name[..name.len() - word.len()].ends_with(['-', '/']);
        let secret = |&&(kind, label): &&(&str, &str)| kind == "secret" && word.ends_with(label);
        let found = LABELS.iter().find(secret).filter(|_| option);
        return found.map(|&(kind, _)| kind);
    }
    // `netsh` numbers the networks it sees.
    let network = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ');
    let line = before.rfind('\n').map_or(0, |n| before.len() - n);
    let same_line = line == 0 || before.len() - near.len() < line;
    let fits = |&&(kind, label): &&(&str, &str)| match kind {
        "secret" | "serial" => name.ends_with(label),
        _ => {
            let name = if kind == "wifi" { network } else { &name };
            same_line && name.strip_suffix(label).is_some_and(starts_word)
        }
    };
    LABELS.iter().find(fits).map(|&(kind, _)| kind)
}

/// The value in quotes, if it starts right behind one. In JSON inside JSON the quotes are `\"`.
fn quoted<'a>(place: &Place<'a>) -> Option<&'a str> {
    let quote = place.before.chars().next_back().filter(|&c| is_quote(c))?;
    let nested = place.before[..place.before.len() - 1].ends_with('\\');
    let mut escaped = false;
    // Never the whole line first: a line may be full of labels with short values.
    for (at, c) in place.rest.char_indices() {
        if c.is_control() {
            break;
        }
        if c == quote && (nested || !escaped) {
            let value = &place.rest[..at];
            return Some(value.strip_suffix('\\').filter(|_| nested).unwrap_or(value));
        }
        escaped = c == '\\' && !escaped;
    }
    None
}

/// The value behind "password:", "serial number =" and the like. Without quotes it is the rest of the
/// line: a phrase may have spaces and any other sign in it.
fn secret(place: &Place) -> Found {
    let rest = place.rest;
    let behind = |c: char| c.is_whitespace() || is_quote(c) || ":=>".contains(c);
    if !place.before.ends_with(behind)
        || rest.starts_with(|c: char| behind(c) && c != '>')
        || rest.starts_with("\\\"")
        || !matches!(label(place.before), Some("secret" | "serial"))
    {
        return None;
    }
    let value = if place.before.ends_with('>') {
        &rest[..run(rest, |c| c != '<')]
    } else {
        quoted(place).unwrap_or_else(|| &rest[..run(rest, |c| !c.is_control())])
    };
    (!value.is_empty()).then(|| (value.len(), SECRET.into()))
}

/// The value behind "Account Name:", "Computer name:", "SSID:" and "Physical address:".
fn labelled_name(place: &Place) -> Found {
    const WINDOWS: [&str; 6] = [
        "ANONYMOUS LOGON",
        "LOCAL SERVICE",
        "NETWORK SERVICE",
        "NT AUTHORITY",
        "SYSTEM",
        "WORKGROUP",
    ];
    let Place { before, ahead, .. } = *place;
    let behind = |c: char| c.is_whitespace() || is_quote(c) || ":=>".contains(c);
    if !before.ends_with(behind)
        || !ahead.starts_with(char::is_alphanumeric)
        || WINDOWS.iter().any(|name| name_at(ahead, name).is_some())
    {
        return None;
    }
    let kind = label(before)?;
    let closed = if before.ends_with('>') {
        Some(&place.rest[..run(place.rest, |c| c != '<')])
    } else {
        quoted(place)
    };
    match kind {
        "user" => {
            if let Some(name) = closed {
                return Some((name.len(), user_tag(name)));
            }
            let end = run(ahead, |c| !c.is_control() && !",;|<>\"()&:=".contains(c));
            let end = ahead[..end].find("  ").unwrap_or(end);
            unclosed_user(ahead, until_label(ahead[..end].trim_end()), place.known)
        }
        "host" => {
            let end = run(ahead, |c| c.is_alphanumeric() || "-_.".contains(c));
            Some((end, HOST.into()))
        }
        "wifi" => {
            let line = || place.rest[..run(place.rest, |c| !c.is_control())].trim_end();
            Some((closed.unwrap_or_else(line).len(), WIFI.into()))
        }
        // The other forms of it need no label.
        "mac" => {
            let end = run(ahead, |c| c.is_ascii_hexdigit());
            let whole = end == 12 && !ahead[end..].starts_with(char::is_alphanumeric);
            whole.then(|| (end, MAC.into()))
        }
        _ => None,
    }
}

/// `https://login:password@host`
fn url_login(place: &Place) -> Found {
    if !place.before.ends_with("://") {
        return None;
    }
    // A token may be longer than the window. No text is read twice: the next "://" ends the run.
    let end = run(place.rest, |c| {
        !c.is_whitespace() && !"/\\\"'<>?#".contains(c)
    });
    let login = place.rest[..end].rfind('@').filter(|&n| n > 0)?;
    Some((login, SECRET.into()))
}

/// Also with the `%40` that stands for the sign inside a web address.
fn email(place: &Place) -> Found {
    let part = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    if place.before.ends_with(part) {
        return None;
    }
    let ahead = place.ahead;
    let name = run(ahead, part);
    let encoded = ahead[..name].find("%40");
    let (name, sign) = encoded.map_or((name, "@"), |at| (at, "%40"));
    let domain = ahead[name..].strip_prefix(sign)?;
    let end = run(domain, |c| c.is_alphanumeric() || ".-".contains(c));
    let end = domain[..end].trim_end_matches(['.', '-']).len();
    (name > 0 && end > 0).then(|| (name + sign.len() + end, SECRET.into()))
}

/// Six pairs or more: `ipconfig` also prints an id that has the address inside.
fn mac(place: &Place) -> Found {
    let ahead = place.ahead;
    if !starts_word(place.before) || !ahead.starts_with(|c: char| c.is_ascii_hexdigit()) {
        return None;
    }
    [('-', 2, 6), (':', 2, 6), ('.', 4, 3)]
        .into_iter()
        .find_map(|(mark, size, least)| {
            // Most places are ruled out here, without a look at the whole window.
            ahead[..run(ahead, |c| c != mark)]
                .len()
                .eq(&size)
                .then_some(())?;
            let whole = run(ahead, |c| c.is_ascii_hexdigit() || c == mark);
            let count = ahead[..whole]
                .split(mark)
                .take_while(|group| group.len() == size)
                .count();
            let end = (count * (size + 1)).saturating_sub(1);
            let ends = !ahead[end..].starts_with(char::is_alphanumeric);
            (count >= least && ends).then(|| (end, MAC.into()))
        })
}

fn ip(place: &Place) -> Found {
    if !starts_word(place.before) {
        return None;
    }
    let (end, tag) = if place.before.ends_with('.') || is_version(place.before) {
        None
    } else {
        // `Some.Package_1.2.3.4_x64`
        let packaged =
            |end: usize| place.before.ends_with('_') && place.ahead[end..].starts_with('_');
        // `router/192.168.1.10`: a version is hardly ever in a range for home networks.
        let driver = |tag| tag == PUBLIC && is_product(place.before);
        v4(place.ahead).filter(|&(end, tag)| !packaged(end) && !driver(tag))
    }
    .or_else(|| v6(place))?;
    Some((end, tag.into()))
}

/// Whether four numbers here belong to a name: `driver/1.2.3.4`, but not in the path of a web address.
fn is_product(before: &str) -> bool {
    before.strip_suffix('/').is_some_and(|start| {
        let name = last_word(start, |c| c.is_alphanumeric() || "-_".contains(c));
        let start = &start[..start.len() - name.len()];
        name.contains(char::is_alphabetic) && !start.ends_with(['/', '.', ':', '@'])
    })
}

/// Whether a word for a version stands before four numbers: "version 1.2.3.4", `jdk-1.2.3.4`,
/// `<Data Name="AppVersion">1.2.3.4`.
fn is_version(before: &str) -> bool {
    let name =
        before.trim_end_matches(|c: char| c.is_whitespace() || is_quote(c) || ":=>/-".contains(c));
    let from = name.ceil_char_boundary(name.len().saturating_sub(64));
    let name = name[from..].to_lowercase();
    data(VERSION_WORDS).any(|known| {
        // `FileVersion`, but not a word that happens to end with "v".
        name.strip_suffix(known)
            .is_some_and(|start| known.len() > 5 || starts_word(start))
    })
}

fn v4(ahead: &str) -> Option<(usize, &'static str)> {
    let end = run(ahead, |c| c.is_ascii_digit() || c == '.');
    let end = ahead[..end].trim_end_matches('.').len();
    if end > 15 || ahead[end..].starts_with(char::is_alphanumeric) {
        return None;
    }
    // Read by hand: `Ipv4Addr` refuses the zeros in 192.168.001.001.
    let parts: Option<Vec<u8>> = ahead[..end].split('.').map(|p| p.parse().ok()).collect();
    let address: [u8; 4] = parts?.try_into().ok()?;
    Some((end, v4_tag(Ipv4Addr::from(address))?))
}

/// `None` for addresses that say nothing about anybody: loopback, "any" and network masks.
fn v4_tag(address: Ipv4Addr) -> Option<&'static str> {
    match address.octets() {
        [127 | 255, ..] | [0, 0, 0, 0] => None,
        [169, 254, ..] => Some(NO_DHCP),
        // The last one is shared by the customers of a provider, and used by Tailscale.
        [10, ..] | [172, 16..=31, ..] | [192, 168, ..] | [100, 64..=127, ..] => Some(LAN),
        _ => Some(PUBLIC),
    }
}

fn v6(place: &Place) -> Option<(usize, &'static str)> {
    const LONGEST: usize = 45;
    let ahead = place.ahead;
    let part = |c: char| c.is_ascii_hexdigit() || c == ':' || c == '.';
    let near = &ahead[..ahead.floor_char_boundary(LONGEST + 5)];
    let whole = run(near, part);
    if whole > LONGEST + 3 && near.starts_with(part) && near.matches(':').count() > 8 {
        // Addresses glued together, or something as long. Nobody can say where one ends.
        return Some((run(place.rest, part), PUBLIC));
    }
    if ahead[..whole].matches(':').count() < 2 || ahead[whole..].starts_with(char::is_alphanumeric)
    {
        return None;
    }
    // A sentence may go on right behind the address: "fe80::1: no answer", "at fe80::1..."
    let (mut end, address) = (0..=3).find_map(|extra| {
        let end = whole.checked_sub(extra)?;
        let mark = ahead[end..whole].chars().all(|c| matches!(c, ':' | '.'));
        let address = ahead[..end].parse::<Ipv6Addr>().ok();
        address.filter(|_| mark).map(|address| (end, address))
    })?;
    let tag = match address.to_ipv4_mapped() {
        Some(inner) => v4_tag(inner)?,
        None if address.is_loopback() || address.is_unspecified() => return None,
        None if address.is_unique_local() || address.is_unicast_link_local() => LAN,
        None => PUBLIC,
    };
    if let Some(zone) = ahead[end..].strip_prefix('%') {
        end += 1 + run(zone, char::is_alphanumeric);
    }
    Some((end, tag))
}

/// Keys that can be told by their look.
fn key(place: &Place) -> Found {
    #[rustfmt::skip]
    const PREFIXES: [&str; 23] = [
        "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "glpat-", "sk-", "sk_live_",
        "rk_live_", "AKIA", "ASIA", "AIza", "ya29.", "xoxb-", "xoxp-", "xoxa-", "xapp-", "hf_",
        "npm_", "pypi-", "shpat_", "eyJ",
    ];
    if !starts_word(place.before) || place.before.ends_with(['_', '-']) {
        return None;
    }
    let Place { ahead, rest, .. } = *place;
    if ahead.starts_with("-----BEGIN ") && ahead.lines().next()?.contains("PRIVATE KEY") {
        let end = rest
            .find("-----END ")
            .map_or(rest.len(), |n| n + run(&rest[n..], |c| !c.is_control()));
        return Some((end, SECRET.into()));
    }
    let token = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
    let seen = run(ahead, token);
    if PREFIXES
        .iter()
        .any(|p| ahead.starts_with(p) && seen >= p.len() + 12)
    {
        let end = rest[..run(rest, token)].trim_end_matches('.').len();
        return Some((end, SECRET.into()));
    }
    // A Windows product key and a BitLocker recovery key.
    let word = &ahead[..run(ahead, |c| c.is_ascii_alphanumeric() || c == '-')];
    let groups = |count: usize, size: usize, fits: fn(char) -> bool| {
        word.split('-').count() == count
            && word
                .split('-')
                .all(|group| group.len() == size && group.chars().all(fits))
    };
    if groups(5, 5, |c| c.is_ascii_uppercase() || c.is_ascii_digit())
        || groups(8, 6, |c| c.is_ascii_digit())
    {
        return Some((word.len(), SECRET.into()));
    }
    let blob = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '=';
    let start = &ahead[..run(ahead, blob)];
    let hex = start.chars().all(|c| c.is_ascii_hexdigit());
    let mixed = start.contains(|c: char| c.is_ascii_uppercase())
        && start.contains(|c: char| c.is_ascii_lowercase());
    let random = start.contains(|c: char| c.is_ascii_digit()) && (hex || mixed);
    (start.len() >= 32 && random).then(|| (run(rest, blob), SECRET.into()))
}

/// A name from the caller anywhere in the text. What stands right behind it may belong to a longer
/// name, so the guess is masked with it.
fn known_name(place: &Place) -> Found {
    /// Account names that name nobody.
    const GENERIC: [&str; 6] = ["admin", "administrator", "guest", "owner", "system", "user"];
    let Place { before, rest, .. } = *place;
    let find = |names: &[String]| {
        names
            .iter()
            .filter(|name| name.chars().count() >= 3)
            .filter(|name| !GENERIC.contains(&name.to_lowercase().as_str()))
            .filter(|name| !name.starts_with(char::is_alphanumeric) || starts_word(before))
            .filter_map(|name| name_at(rest, name))
            .max()
    };
    let user = find(&place.known.users)
        .map(|end| (end.max(loose_name(place.ahead)), user_tag(&rest[..end])));
    let host = run(place.ahead, |c| c.is_alphanumeric() || "-_".contains(c));
    let computer = find(&place.known.computers).map(|end| (end.max(host), HOST.into()));
    let network = find(&place.known.networks).map(|end| (end, WIFI.into()));
    [user, computer, network].into_iter().flatten().max()
}
