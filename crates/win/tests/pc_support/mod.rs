//! Permission to change this PC, and registry values that come back exactly as they were.
#![allow(dead_code, reason = "each test file uses a part")]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

use std::{env, ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr};

use windows_sys::Win32::{
    Foundation::ERROR_FILE_NOT_FOUND,
    Networking::WinInet::{
        INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_REFRESH,
        INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_OPTION_LISTW,
        INTERNET_PER_CONN_OPTIONW, INTERNET_PER_CONN_OPTIONW_0, INTERNET_PER_CONN_PROXY_SERVER,
        InternetSetOptionW, PROXY_TYPE_DIRECT, PROXY_TYPE_PROXY,
    },
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    },
    System::{
        SystemInformation::IMAGE_FILE_MACHINE_AMD64,
        Threading::{GetCurrentProcess, IsWow64Process2},
    },
};

/// Tests that change Windows start with this. One variable alone may be left over in the shell of a
/// developer. In CI a missing one is a mistake, not a reason to skip.
pub fn is_disposable() -> bool {
    let ci = env::var_os("CI").is_some();
    let yes = env::var_os("OXIMEND_DISPOSABLE").is_some_and(|value| value == "1");
    assert!(yes || !ci, "CI must set OXIMEND_DISPOSABLE");
    if !(yes && ci) {
        eprintln!("skipped: this changes Windows");
    }
    yes && ci
}

/// Whether this x64 program runs on a processor of another kind. Then Windows translates it, which takes
/// memory of its own and generated code.
pub fn is_emulated() -> bool {
    let (mut process, mut machine) = (0, 0);
    // SAFETY: the process pseudo-handle is always valid, and both pointers are live.
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &raw mut process, &raw mut machine) };
    assert!(ok != 0, "{}", io::Error::last_os_error());
    machine != IMAGE_FILE_MACHINE_AMD64
}

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Type and bytes of a registry value, or `None` when there is none.
pub type Content = Option<(u32, Vec<u8>)>;

/// Remembers a value and puts it back exactly, or deletes it when there was none.
pub struct Saved {
    root: HKEY,
    path: String,
    name: String,
    pub before: Content,
}

impl Saved {
    pub fn user(path: &str, name: &str) -> Self {
        Self::new(HKEY_CURRENT_USER, path, name)
    }

    pub fn machine(path: &str, name: &str) -> Self {
        Self::new(HKEY_LOCAL_MACHINE, path, name)
    }

    fn new(root: HKEY, path: &str, name: &str) -> Self {
        // Before there is a guard: one without the old value would delete it.
        let before = Self::read(root, path, name);
        Self {
            root,
            path: path.into(),
            name: name.into(),
            before,
        }
    }

    pub fn now(&self) -> Content {
        Self::read(self.root, &self.path, &self.name)
    }

    fn read(root: HKEY, path: &str, name: &str) -> Content {
        let (mut bytes, mut size, mut kind) = (vec![0; 65_536], 65_536, 0);
        let mut key = ptr::null_mut();
        // SAFETY: zero-terminated texts, live out pointers, a buffer of the given size, and a key that
        // is closed once.
        let code = unsafe {
            match RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ, &raw mut key) {
                0 => {
                    let code = RegQueryValueExW(
                        key,
                        wide(name).as_ptr(),
                        ptr::null(),
                        &raw mut kind,
                        bytes.as_mut_ptr(),
                        &raw mut size,
                    );
                    RegCloseKey(key);
                    code
                }
                code => code,
            }
        };
        if code == ERROR_FILE_NOT_FOUND {
            return None;
        }
        assert_eq!(code, 0, "{name}");
        bytes.truncate(size as usize);
        Some((kind, bytes))
    }

    /// Writes the value, the way another program would.
    pub fn put(&self, content: &Content) {
        let (name, mut key) = (wide(&self.name), ptr::null_mut());
        // SAFETY: as in `now`; the data is as long as said.
        let code = unsafe {
            let code = RegCreateKeyExW(
                self.root,
                wide(&self.path).as_ptr(),
                0,
                ptr::null(),
                0,
                KEY_SET_VALUE,
                ptr::null(),
                &raw mut key,
                ptr::null_mut(),
            );
            assert_eq!(code, 0, "{}", self.path);
            let code = match content {
                Some((kind, bytes)) => RegSetValueExW(
                    key,
                    name.as_ptr(),
                    0,
                    *kind,
                    bytes.as_ptr(),
                    u32::try_from(bytes.len()).unwrap(),
                ),
                None => RegDeleteValueW(key, name.as_ptr()),
            };
            RegCloseKey(key);
            code
        };
        assert!(
            code == 0 || (code == ERROR_FILE_NOT_FOUND && content.is_none()),
            "{}: {code}",
            self.name
        );
    }

    pub fn put_text(&self, text: &str) {
        let bytes = wide(text).iter().flat_map(|u| u.to_le_bytes()).collect();
        self.put(&Some((REG_SZ, bytes)));
    }

    pub fn put_number(&self, number: u32) {
        self.put(&Some((REG_DWORD, number.to_le_bytes().to_vec())));
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.put(&self.before);
    }
}

pub const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

/// The proxy settings of this user, put back at the end.
pub fn user_proxy() -> impl Drop {
    struct All(Vec<Saved>);
    impl Drop for All {
        fn drop(&mut self) {
            self.0.clear();
            for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
                // SAFETY: neither option takes a handle or a buffer.
                let ok = unsafe { InternetSetOptionW(ptr::null(), option, ptr::null(), 0) };
                assert!(ok != 0, "{}", io::Error::last_os_error());
            }
        }
    }
    let connections = format!(r"{INTERNET_SETTINGS}\Connections");
    let own = [
        "ProxyEnable",
        "ProxyServer",
        "ProxyOverride",
        "AutoConfigURL",
        "AutoDetect",
    ];
    let both = ["DefaultConnectionSettings", "SavedLegacySettings"];
    let own = own.map(|name| Saved::user(INTERNET_SETTINGS, name));
    let both = both.map(|name| Saved::user(&connections, name));
    All(own.into_iter().chain(both).collect())
}

/// Sets a proxy for this user, or none, the way the settings page of Windows does it.
pub fn set_user_proxy(server: Option<&str>) {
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
    assert_ne!(done, 0, "{}", io::Error::last_os_error());
}

/// The proxy of Windows services, for programs of 64 and of 32 bits.
pub fn winhttp_proxy() -> [Saved; 2] {
    [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Internet Settings\Connections",
    ]
    .map(|path| Saved::machine(path, "WinHttpSettings"))
}

/// Where Windows looks for the hosts file.
pub fn hosts_folder() -> Saved {
    let path = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters";
    Saved::machine(path, "DataBasePath")
}
