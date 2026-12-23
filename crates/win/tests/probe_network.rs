//! One test, because the steps read the settings that the later parts change.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers of a test")]

use std::{
    env, fs,
    net::TcpListener,
    path::PathBuf,
    process::Command,
    ptr,
    time::{Duration, Instant},
};

use mend_core::probe::{
    Answer, Limits,
    network::{
        AdapterKind, AddressKind, CertificateFault, Https, Lookup, Origin, dns_origin, proxy_origin,
    },
};
use mend_win::probe::network::{self, PUBLIC_DNS, Route};
use windows_sys::{
    Win32::{
        NetworkManagement::IpHelper::{
            DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS_VERSION1,
            DNS_SETTING_PROFILE_NAMESERVER, SetInterfaceDnsSettings,
        },
        Networking::WinInet::{
            INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_PER_CONN_FLAGS,
            INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_OPTIONW, INTERNET_PER_CONN_OPTIONW_0,
            INTERNET_PER_CONN_PROXY_SERVER, InternetSetOptionW, PROXY_TYPE_DIRECT,
            PROXY_TYPE_PROXY,
        },
        System::Registry::{
            HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
            RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        },
    },
    core::GUID,
};

const LIMITS: Limits = Limits {
    time: Duration::from_secs(20),
    items: 64,
};

/// Runs its action when the test ends, failed or not.
struct Undo<F: FnMut()>(F);

impl<F: FnMut()> Drop for Undo<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn set_user_proxy(server: Option<&str>) {
    let mut text: Vec<u16> = server.unwrap_or("").encode_utf16().chain([0]).collect();
    let flags = if server.is_some() {
        PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY
    } else {
        PROXY_TYPE_DIRECT
    };
    let mut options = [
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS,
            Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: flags },
        },
        INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_PROXY_SERVER,
            Value: INTERNET_PER_CONN_OPTIONW_0 {
                pszValue: text.as_mut_ptr(),
            },
        },
    ];
    let size = u32::try_from(size_of::<INTERNET_PER_CONN_OPTION_LISTW>()).unwrap();
    let list = INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size,
        pszConnection: ptr::null_mut(),
        dwOptionCount: 2,
        dwOptionError: 0,
        pOptions: options.as_mut_ptr(),
    };
    // SAFETY: the list, its options and the text outlive the call.
    let done = unsafe {
        InternetSetOptionW(
            ptr::null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            (&raw const list).cast(),
            size,
        )
    };
    assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
}

fn reg(arguments: &[&str]) {
    let output = Command::new("reg").args(arguments).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// A registry value of the machine: its type and bytes, or `None` when there is none.
type Content = Option<(u32, Vec<u8>)>;

/// Remembers a value and puts it back exactly, or deletes it when there was none.
struct Saved {
    path: String,
    name: &'static str,
    before: Content,
}

impl Saved {
    fn new(path: String, name: &'static str) -> Self {
        let before = Self::content(&path, name);
        Self { path, name, before }
    }

    fn with_key<T>(path: &str, access: u32, act: impl FnOnce(*mut std::ffi::c_void) -> T) -> T {
        let mut key = ptr::null_mut();
        // SAFETY: the path is zero-terminated, and the key is closed once after its use.
        unsafe {
            let path = wide(path);
            let code = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, access, &raw mut key);
            assert_eq!(code, 0);
            let result = act(key);
            RegCloseKey(key);
            result
        }
    }

    fn content(path: &str, name: &str) -> Content {
        let (mut bytes, mut size, mut kind) = (vec![0; 65_536], 65_536, 0);
        let code = Self::with_key(path, KEY_READ, |key| {
            // SAFETY: the name is zero-terminated and `size` is that of the buffer.
            unsafe {
                RegQueryValueExW(
                    key,
                    wide(name).as_ptr(),
                    ptr::null(),
                    &raw mut kind,
                    bytes.as_mut_ptr(),
                    &raw mut size,
                )
            }
        });
        // ERROR_FILE_NOT_FOUND
        if code == 2 {
            return None;
        }
        assert_eq!(code, 0);
        bytes.truncate(size as usize);
        Some((kind, bytes))
    }

    fn put(&self, content: &Content) {
        let name = wide(self.name);
        // SAFETY: the name is zero-terminated and the data as long as said.
        let code = Self::with_key(&self.path, KEY_SET_VALUE, |key| unsafe {
            match content {
                Some((kind, bytes)) => RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    *kind,
                    bytes.as_ptr(),
                    u32::try_from(bytes.len()).unwrap(),
                ),
                None => RegDeleteValueW(key, name.as_ptr()),
            }
        });
        assert!(code == 0 || (code == 2 && content.is_none()), "{code}");
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.put(&self.before);
    }
}

#[test]
fn network_steps_and_settings() {
    steps_work_on_a_healthy_pc();
    a_silent_dns_server_is_a_timeout();
    let managed = network::management(LIMITS).data().unwrap().managed();
    assert_eq!(managed, Some(false));

    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        eprintln!("the rest changes Windows and was skipped");
        return;
    }
    a_dead_proxy_is_told_from_a_living_one(managed);
    a_new_hosts_line_is_seen();
    a_fixed_dns_server_is_seen(managed);
}

fn steps_work_on_a_healthy_pc() {
    let steps = network::steps(LIMITS);

    let links = steps.link.data().expect("links");
    assert!(
        links
            .iter()
            .any(|link| link.up && link.kind == AdapterKind::Ethernet)
    );
    let addresses = steps.addresses.data().expect("addresses");
    assert!(
        addresses
            .iter()
            .any(|a| a.ip.is_ipv4() && a.kind == AddressKind::Private)
    );
    let gateways = steps.gateways.data().expect("gateways");
    assert!(
        gateways.iter().any(|gateway| gateway.answers == Some(true)),
        "{gateways:?}"
    );

    for lookup in [&steps.system_dns, &steps.other_dns] {
        assert!(
            matches!(lookup, Answer::Data(Lookup::Resolved(ips)) if !ips.is_empty()),
            "{lookup:?}"
        );
    }
    assert!(
        matches!(steps.https, Answer::Data(Https::Answered(_))),
        "{:?}",
        steps.https
    );

    let none = Limits { items: 0, ..LIMITS };
    assert_eq!(network::link(none), Answer::Partial(vec![]));
    assert_eq!(network::addresses(none), Answer::Partial(vec![]));
    assert_eq!(network::gateways(none), Answer::Partial(vec![]));
}

fn a_silent_dns_server_is_a_timeout() {
    // Reserved for documentation, so nobody answers there.
    let nobody = "192.0.2.1".parse().unwrap();
    let short = Limits {
        time: Duration::from_secs(3),
        ..LIMITS
    };
    assert_eq!(network::other_dns(short, nobody), Answer::Timeout);
    assert!(network::other_dns(LIMITS, PUBLIC_DNS).data().is_some());
}

fn a_dead_proxy_is_told_from_a_living_one(managed: Option<bool>) {
    let free = network::proxy(LIMITS);
    let free = free.data().expect("proxy");
    assert_eq!(free.user.data().expect("user proxy").server, None);
    assert_eq!(free.services, Answer::Empty);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = listener.local_addr().unwrap().to_string();
    let _undo = Undo(|| set_user_proxy(None));
    set_user_proxy(Some(&server));

    let origin = || {
        let settings = network::proxy(LIMITS);
        let settings = settings.data().expect("proxy");
        let set = settings.user.data().and_then(|user| user.server.clone());
        assert_eq!(set.as_deref(), Some(server.as_str()));
        proxy_origin(&server, settings, managed)
    };
    assert_eq!(origin(), Origin::OnPurpose);

    // The listener takes the connection and never says a word.
    let short = Limits {
        time: Duration::from_secs(4),
        ..LIMITS
    };
    let begun = Instant::now();
    let silent = network::https(short, Route::AsConfigured);
    assert_eq!(silent, Answer::Timeout);
    assert!(begun.elapsed() < Duration::from_secs(5));
    drop(listener);
    assert_eq!(origin(), Origin::Leftover);

    let through = network::https(LIMITS, Route::AsConfigured);
    assert!(
        !matches!(
            through,
            Answer::Data(Https::Answered(_) | Https::Certificate(CertificateFault::Date))
        ),
        "{through:?}"
    );
    // Neither silence nor a name nobody knows proves that a proxy is gone.
    for unproven in ["192.0.2.1:3128", "oximend.invalid:3128"] {
        set_user_proxy(Some(unproven));
        let settings = network::proxy(LIMITS);
        let settings = settings.data().expect("proxy");
        assert_eq!(settings.endpoints.len(), 1);
        assert_eq!(settings.endpoints[0].answers, None, "{unproven}");
    }
    let none = Limits { items: 0, ..LIMITS };
    assert_eq!(network::proxy(none).status(), "partial");

    let past = network::https(LIMITS, Route::Direct);
    assert!(matches!(past, Answer::Data(Https::Answered(_))), "{past:?}");
}

fn a_new_hosts_line_is_seen() {
    let path =
        PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"System32\drivers\etc\hosts");
    let before = fs::read(&path).unwrap();
    let _undo = Undo(|| fs::write(&path, &before).unwrap());
    let count = network::hosts(LIMITS)
        .data()
        .map_or(0, |hosts| hosts.entries.len());

    let mut changed = before.clone();
    changed.extend(b"\r\n192.0.2.7 shop.example.com\r\n");
    fs::write(&path, changed).unwrap();
    let hosts = network::hosts(LIMITS);
    let hosts = hosts.data().expect("hosts");
    assert_eq!(hosts.entries.len(), count + 1);
    let last = hosts.entries.last().unwrap();
    assert!(!last.blocks());
    assert_eq!(last.names, ["shop.example.com"]);

    fs::remove_file(&path).unwrap();
    assert_eq!(network::hosts(LIMITS), Answer::Unsupported);
}

/// What the network page of the Windows 11 settings does for one network.
fn set_profile_dns(guid: &str, servers: &str) -> u32 {
    let digits: String = guid.chars().filter(char::is_ascii_hexdigit).collect();
    let mut servers = wide(servers);
    let settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: u64::from(DNS_SETTING_PROFILE_NAMESERVER),
        ProfileNameServer: servers.as_mut_ptr(),
        ..Default::default()
    };
    let interface = GUID::from_u128(u128::from_str_radix(&digits, 16).unwrap());
    // SAFETY: the settings and the zero-terminated text outlive the call.
    unsafe { SetInterfaceDnsSettings(interface, &raw const settings) }
}

fn a_fixed_dns_server_is_seen(managed: Option<bool>) {
    let settings = network::dns_settings(LIMITS);
    let settings = settings.data().expect("DNS settings");
    assert!(settings.adapters.iter().all(|adapter| !adapter.fixed));
    assert_eq!(settings.policy_servers, None);

    let interfaces = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
    let listed = Command::new("reg")
        .args(["query", &format!(r"HKLM\{interfaces}")])
        .output()
        .unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    let guids: Vec<&str> = listed
        .split_whitespace()
        .filter(|key| key.ends_with('}'))
        .map(|key| &key[key.rfind('{').unwrap()..])
        .collect();
    let save = |name| -> Vec<Saved> {
        let path = |guid| format!(r"{interfaces}\{guid}");
        guids
            .iter()
            .map(|guid| Saved::new(path(guid), name))
            .collect()
    };

    let saved = save("NameServer");
    let local = wide("127.0.0.1")
        .iter()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let local = Some((REG_SZ, local));
    // Windows takes a value written like this only when the adapter restarts.
    for value in &saved {
        value.put(&local);
    }
    let fixed = network::dns_settings(LIMITS);
    let before: Vec<Content> = saved.iter().map(|value| value.before.clone()).collect();
    drop(saved);
    let after: Vec<Content> = save("NameServer")
        .iter()
        .map(|value| value.before.clone())
        .collect();
    assert_eq!(after, before);
    let fixed = fixed.data().expect("DNS settings");
    assert!(
        fixed.adapters.iter().all(|adapter| adapter.fixed),
        "{fixed:?}"
    );

    // Set by Windows itself, to prove where it keeps such servers.
    let saved = save("ProfileNameServer");
    let undo = Undo(|| {
        for guid in &guids {
            set_profile_dns(guid, "");
        }
    });
    let taken = guids
        .iter()
        .filter(|guid| set_profile_dns(guid, "1.1.1.1") == 0)
        .count();
    let fixed = network::dns_settings(LIMITS);
    drop(undo);
    drop(saved);
    assert_ne!(taken, 0);
    let fixed = fixed.data().expect("DNS settings");
    assert!(
        fixed.adapters.iter().any(|adapter| adapter.fixed),
        "{fixed:?}"
    );

    let key = r"HKLM\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient";
    let _undo = Undo(|| reg(&["delete", key, "/v", "NameServer", "/f"]));
    reg(&["add", key, "/v", "NameServer", "/d", "192.0.2.1", "/f"]);
    let settings = network::dns_settings(LIMITS);
    let settings = settings.data().expect("DNS settings");
    assert_eq!(settings.policy_servers.as_deref(), Some("192.0.2.1"));
    assert_eq!(
        dns_origin(&settings.adapters[0], settings, managed, None),
        Origin::Policy
    );
}
