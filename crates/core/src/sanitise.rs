//! Takes identity out of text that is about to leave the PC and keeps the clue.
//!
//! Every rule looks at one place in the text and may replace what starts there by a tag. Tags are never
//! looked into, so each pass leaves less to find, and the passes stop when one changes nothing. That is
//! also why running the sanitiser on its own output changes nothing.

use std::net::{Ipv4Addr, Ipv6Addr};

const LABELS: &str = include_str!("../data/sanitise-labels.txt");
const USER_FOLDERS: &str = include_str!("../data/user-folders.txt");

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

/// The end of the match and what to put in its place.
type Found = Option<(usize, String)>;
type Rule = fn(&str, usize, &Known) -> Found;

/// The first rule that matches wins.
const RULES: [Rule; 13] = [
    user_folder,
    server,
    share,
    domain_user,
    account_id,
    labelled,
    labelled_name,
    url_login,
    email,
    mac,
    ip,
    key,
    known_name,
];

pub fn sanitise(text: &str, known: &Known) -> String {
    let mut text = text.to_owned();
    loop {
        let next = pass(&text, known);
        if next == text {
            return text;
        }
        text = next;
    }
}

fn pass(text: &str, known: &Known) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(tag) = TAGS.iter().find(|tag| text[at..].starts_with(**tag)) {
            out.push_str(tag);
            at += tag.len();
        } else if let Some((end, tag)) = RULES.iter().find_map(|rule| rule(text, at, known)) {
            out.push_str(&tag);
            at = end;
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

fn data(file: &'static str) -> impl Iterator<Item = &'static str> {
    file.lines().filter(|line| !line.starts_with('#'))
}

/// Whether a word may start here.
fn starts_word(text: &str, at: usize) -> bool {
    !text[..at].ends_with(char::is_alphanumeric)
}

/// The length of the longest start of `text` made of such characters.
fn run(text: &str, of: impl Fn(char) -> bool) -> usize {
    text.find(|c| !of(c)).unwrap_or(text.len())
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

/// The length of a name whose end nothing marks: a word and the capitalised words behind it.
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
    end
}

/// The length of a file name that may have spaces in it. Only a slash or a quote says for sure where
/// it ends; without one, a name the caller knows is the better guess.
fn path_part(text: &str, known: &[String]) -> usize {
    let stop = run(text, |c| {
        !is_slash(c) && !c.is_control() && !"<>:\"|?*".contains(c)
    });
    if stop <= 64 && text[stop..].starts_with(['\\', '/', '"']) {
        stop
    } else {
        longest(known, text).unwrap_or_else(|| loose_name(text))
    }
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

/// `C:\Users\<name>\`, with either slash, doubled or not.
fn user_folder(text: &str, at: usize, known: &Known) -> Found {
    let parent = before_slashes(&text[..at])?;
    let folder = last_part(parent);
    if folder.len() == parent.len() || !is_user_folder(folder) {
        return None;
    }
    let rest = &text[at..];
    if rest.starts_with(['%', '$']) {
        return None;
    }
    let end = path_part(rest, &known.users);
    let name = &rest[..end];
    let shared = ["public", "default", "default user", "all users"];
    if end == 0 || shared.contains(&name.to_lowercase().as_str()) {
        return None;
    }
    Some((at + end, user_tag(name)))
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
    if text.len() - before.len() == 2 && (before.ends_with("file:") || before.ends_with("smb:")) {
        return true;
    }
    matches!(text.len() - before.len(), 2 | 4)
        && !before.ends_with(|c: char| c.is_alphanumeric() || ":.?])$%_-".contains(c))
}

/// The computer in `\\computer\share`.
fn server(text: &str, at: usize, _: &Known) -> Found {
    if !starts_network_path(&text[..at]) {
        return None;
    }
    let rest = &text[at..];
    let end = run(rest, |c| c.is_alphanumeric() || "-_.$".contains(c));
    let name = &rest[..end];
    let local = matches!(name, "" | "." | "localhost") || name.parse::<Ipv4Addr>().is_ok();
    // Two forward slashes also start a comment.
    let path = rest[end..].starts_with(is_slash) || text[..at].ends_with('\\');
    (!local && path).then(|| (at + end, HOST.into()))
}

/// The share in `\\computer\share`. The hidden ones Windows makes, such as `C$`, name nobody.
fn share(text: &str, at: usize, _: &Known) -> Found {
    let computer = before_slashes(&text[..at])?;
    let name = last_part(computer);
    if matches!(name, "" | "." | "?")
        || !starts_network_path(&computer[..computer.len() - name.len()])
    {
        return None;
    }
    let end = path_part(&text[at..], &[]);
    let name = &text[at..at + end];
    (end > 0 && !name.ends_with('$') && !is_user_folder(name)).then(|| (at + end, SHARE.into()))
}

/// `DOMAIN\user`. It looks like a relative path, a registry key or a device id, so the left part has
/// to look like a computer or a domain.
fn domain_user(text: &str, at: usize, known: &Known) -> Found {
    if !starts_word(text, at) || text[..at].ends_with(['\\', '/', '_', '-', '.', '%', '&']) {
        return None;
    }
    let rest = &text[at..];
    let left = longest(&known.computers, rest)
        .unwrap_or_else(|| run(rest, |c| c.is_alphanumeric() || c == '-'));
    let slashes = run(&rest[left..], |c| c == '\\');
    if !matches!(slashes, 1 | 2) {
        return None;
    }
    let (domain, slashes, user) = (
        &rest[..left],
        &rest[left..left + slashes],
        &rest[left + slashes..],
    );
    let end = longest(&known.users, user).unwrap_or_else(|| loose_name(user));
    if end == 0 || user[end..].starts_with(['\\', '/', '&', '*']) || is_file(&user[..end]) {
        return None;
    }
    let cloud = ["azuread", "microsoftaccount"].contains(&domain.to_lowercase().as_str());
    if !cloud && !is_domain(domain, known) {
        return None;
    }
    let domain = if cloud { domain } else { HOST };
    Some((
        at + left + slashes.len() + end,
        format!("{domain}{slashes}{}", user_tag(&user[..end])),
    ))
}

fn is_domain(name: &str, known: &Known) -> bool {
    /// Registry roots, device buses and the last word of Windows' own account groups.
    const WINDOWS: [&str; 35] = [
        "ACPI",
        "APPPOOL",
        "AUTHORITY",
        "BTH",
        "BTHENUM",
        "BUILTIN",
        "DEVICE",
        "DISPLAY",
        "HARDWARE",
        "HDAUDIO",
        "HID",
        "HKCC",
        "HKCR",
        "HKCU",
        "HKLM",
        "HKU",
        "HOST",
        "MACHINE",
        "MANAGER",
        "PCI",
        "REGISTRY",
        "ROOT",
        "SAM",
        "SCSI",
        "SECURITY",
        "SERVICE",
        "SOFTWARE",
        "STORAGE",
        "SWD",
        "SYSTEM",
        "SYSTEM32",
        "USB",
        "USBSTOR",
        "USER",
        "WINDOWS",
    ];
    let lower = name.to_lowercase();
    known.computers.iter().any(|c| c.to_lowercase() == lower)
        || ["desktop-", "laptop-", "win-"]
            .iter()
            .any(|p| lower.starts_with(p))
        || (name.chars().count() > 1
            && name.contains(char::is_uppercase)
            && !name.contains(char::is_lowercase)
            && !WINDOWS.contains(&name))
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
fn account_id(text: &str, at: usize, _: &Known) -> Found {
    let rest = &text[at..];
    let personal = ["S-1-5-21-", "S-1-12-1-", "s-1-5-21-", "s-1-12-1-"];
    (starts_word(text, at) && personal.iter().any(|p| rest.starts_with(p))).then(|| {
        let digits = run(&rest[1..], |c| c.is_ascii_digit() || c == '-');
        (at + 1 + digits, SECRET.into())
    })
}

/// Whether `text` ends with a label of this kind and a `:` or `=`.
fn has_label(text: &str, kind: &str) -> bool {
    let around = |c: char| c.is_whitespace() || "\"'`".contains(c);
    let Some(label) = text.trim_end_matches(around).strip_suffix([':', '=']) else {
        return false;
    };
    // `ipconfig` fills the space before the colon with dots.
    let label = label.trim_end_matches(|c| around(c) || c == '.');
    // Longer than any label.
    let from = label.floor_char_boundary(label.len().saturating_sub(64));
    let label = label[from..].to_lowercase();
    data(LABELS)
        .filter_map(|line| line.strip_prefix(kind))
        .any(|known| label.ends_with(known))
}

/// The value behind "Account Name:" and "Computer name:", as Windows events print them.
fn labelled_name(text: &str, at: usize, _: &Known) -> Found {
    const WINDOWS: [&str; 6] = [
        "ANONYMOUS LOGON",
        "LOCAL SERVICE",
        "NETWORK SERVICE",
        "NT AUTHORITY",
        "SYSTEM",
        "WORKGROUP",
    ];
    let rest = &text[at..];
    if !rest.starts_with(char::is_alphanumeric)
        || text[..at].ends_with(char::is_alphanumeric)
        || WINDOWS.iter().any(|name| name_at(rest, name).is_some())
    {
        return None;
    }
    if has_label(&text[..at], "user ") {
        let end = loose_name(rest);
        return (end > 0).then(|| (at + end, user_tag(&rest[..end])));
    }
    let end = run(rest, |c| c.is_alphanumeric() || "-_.".contains(c));
    has_label(&text[..at], "host ").then(|| (at + end, HOST.into()))
}

/// The value behind "password:", "serial number =" and the like.
fn labelled(text: &str, at: usize, _: &Known) -> Found {
    /// These need no colon.
    const DIRECT: [&str; 5] = [
        "bearer ",
        "authorization: basic ",
        "serial number is ",
        "--password ",
        "--token ",
    ];
    let rest = &text[at..];
    if rest.starts_with(|c: char| c.is_whitespace() || "\"'`:=".contains(c)) {
        return None;
    }
    let before = &text[..at];
    let named = has_label(before, "secret ");
    let direct = |label: &&str| {
        let from = at.checked_sub(label.len());
        from.and_then(|from| before.get(from..))
            .is_some_and(|end| end.eq_ignore_ascii_case(label))
    };
    if !named && !DIRECT.iter().any(direct) {
        return None;
    }
    let quote = before.chars().next_back().filter(|c| "\"'`".contains(*c));
    let end = match quote {
        Some(quote) => run(rest, |c| c != quote && !c.is_control()),
        None => run(rest, |c| !c.is_whitespace() && !"\"'`,;&<>()".contains(c)),
    };
    (end > 0).then(|| (at + end, SECRET.into()))
}

/// `https://login:password@host`
fn url_login(text: &str, at: usize, _: &Known) -> Found {
    if !text[..at].ends_with("://") {
        return None;
    }
    let rest = &text[at..];
    let end = run(rest, |c| !c.is_whitespace() && !"/\\\"'<>?#".contains(c));
    let login = rest[..end].rfind('@').filter(|&n| n > 0)?;
    Some((at + login, SECRET.into()))
}

fn email(text: &str, at: usize, _: &Known) -> Found {
    let part = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    if text[..at].ends_with(part) {
        return None;
    }
    let rest = &text[at..];
    let name = run(rest, part);
    let domain = rest[name..].strip_prefix('@')?;
    let end = run(domain, |c| c.is_alphanumeric() || ".-".contains(c));
    let end = domain[..end].trim_end_matches(['.', '-']).len();
    (name > 0 && end > 0).then(|| (at + name + 1 + end, SECRET.into()))
}

/// Six pairs or more: `ipconfig` also prints an id that has the address inside.
fn mac(text: &str, at: usize, _: &Known) -> Found {
    let rest = &text[at..];
    if !starts_word(text, at) || !rest.starts_with(|c: char| c.is_ascii_hexdigit()) {
        return None;
    }
    [('-', 2, 6), (':', 2, 6), ('.', 4, 3)]
        .into_iter()
        .find_map(|(mark, size, least)| {
            let whole = run(rest, |c| c.is_ascii_hexdigit() || c == mark);
            let count = rest[..whole]
                .split(mark)
                .take_while(|group| group.len() == size)
                .count();
            let end = (count * (size + 1)).saturating_sub(1);
            let ends = !rest[end..].starts_with(char::is_alphanumeric);
            (count >= least && ends).then(|| (at + end, MAC.into()))
        })
}

fn ip(text: &str, at: usize, _: &Known) -> Found {
    if !starts_word(text, at) {
        return None;
    }
    let rest = &text[at..];
    let (end, tag) = if text[..at].ends_with('.') {
        None
    } else {
        v4(rest)
    }
    .or_else(|| v6(rest))?;
    Some((at + end, tag.into()))
}

fn v4(rest: &str) -> Option<(usize, &'static str)> {
    let end = run(rest, |c| c.is_ascii_digit() || c == '.');
    let end = rest[..end].trim_end_matches('.').len();
    if rest[end..].starts_with(char::is_alphanumeric) {
        return None;
    }
    // Read by hand: `Ipv4Addr` refuses the zeros in 192.168.001.001.
    let parts: Option<Vec<u8>> = rest[..end].split('.').map(|p| p.parse().ok()).collect();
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

fn v6(rest: &str) -> Option<(usize, &'static str)> {
    let mut end = run(rest, |c| c.is_ascii_hexdigit() || c == ':' || c == '.');
    if rest[..end].matches(':').count() < 2 || rest[end..].starts_with(char::is_alphanumeric) {
        return None;
    }
    // A sentence may go on right behind the address.
    let address = loop {
        if let Ok(address) = rest[..end].parse::<Ipv6Addr>() {
            break address;
        }
        end = rest[..end].strip_suffix([':', '.'])?.len();
    };
    let tag = match address.to_ipv4_mapped() {
        Some(inner) => v4_tag(inner)?,
        None if address.is_loopback() || address.is_unspecified() => return None,
        None if address.is_unique_local() || address.is_unicast_link_local() => LAN,
        None => PUBLIC,
    };
    if let Some(zone) = rest[end..].strip_prefix('%') {
        end += 1 + run(zone, char::is_alphanumeric);
    }
    Some((end, tag))
}

/// Keys that can be told by their look.
fn key(text: &str, at: usize, _: &Known) -> Found {
    const PREFIXES: [&str; 23] = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "sk-",
        "sk_live_",
        "rk_live_",
        "AKIA",
        "ASIA",
        "AIza",
        "ya29.",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xapp-",
        "hf_",
        "npm_",
        "pypi-",
        "shpat_",
        "eyJ",
    ];
    if !starts_word(text, at) || text[..at].ends_with(['_', '-']) {
        return None;
    }
    let rest = &text[at..];
    if rest.starts_with("-----BEGIN ") && rest.lines().next()?.contains("PRIVATE KEY") {
        let end = rest
            .find("-----END ")
            .map_or(rest.len(), |n| n + run(&rest[n..], |c| !c.is_control()));
        return Some((at + end, SECRET.into()));
    }
    let token = run(rest, |c| c.is_ascii_alphanumeric() || "_-.".contains(c));
    let token = rest[..token].trim_end_matches('.').len();
    let prefixed = |p: &&str| rest.starts_with(*p) && token >= p.len() + 12;
    if PREFIXES.iter().any(prefixed) {
        return Some((at + token, SECRET.into()));
    }
    // A Windows product key and a BitLocker recovery key.
    let word = run(rest, |c| c.is_ascii_alphanumeric() || c == '-');
    let groups = |count: usize, size: usize, fits: fn(char) -> bool| {
        rest[..word].split('-').count() == count
            && rest[..word]
                .split('-')
                .all(|group| group.len() == size && group.chars().all(fits))
    };
    if groups(5, 5, |c| c.is_ascii_uppercase() || c.is_ascii_digit())
        || groups(8, 6, |c| c.is_ascii_digit())
    {
        return Some((at + word, SECRET.into()));
    }
    let blob = &rest[..run(rest, |c| c.is_ascii_alphanumeric() || c == '+' || c == '=')];
    let hex = blob.chars().all(|c| c.is_ascii_hexdigit());
    let mixed = blob.contains(|c: char| c.is_ascii_uppercase())
        && blob.contains(|c: char| c.is_ascii_lowercase());
    let random = blob.contains(|c: char| c.is_ascii_digit()) && (hex || mixed);
    (blob.len() >= 32 && random).then(|| (at + blob.len(), SECRET.into()))
}

fn known_name(text: &str, at: usize, known: &Known) -> Found {
    /// Account names that name nobody.
    const GENERIC: [&str; 6] = ["admin", "administrator", "guest", "owner", "system", "user"];
    let find = |names: &[String]| {
        names
            .iter()
            .filter(|name| name.trim().chars().count() >= 3)
            .filter(|name| !GENERIC.contains(&name.to_lowercase().as_str()))
            .filter(|name| !name.starts_with(char::is_alphanumeric) || starts_word(text, at))
            .filter_map(|name| name_at(&text[at..], name))
            .max()
    };
    let user = find(&known.users).map(|end| (end, user_tag(&text[at..at + end])));
    let computer = find(&known.computers).map(|end| (end, HOST.into()));
    let network = find(&known.networks).map(|end| (end, WIFI.into()));
    let (end, tag) = [user, computer, network].into_iter().flatten().max()?;
    Some((at + end, tag))
}
