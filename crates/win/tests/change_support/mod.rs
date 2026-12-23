//! Things that the tests of changes break on purpose, each put back at the end.
#![allow(dead_code, reason = "each test file uses a part")]
#![allow(clippy::panic, reason = "a test stops at the first surprise")]

use std::{
    env, fs, io,
    path::PathBuf,
    process::Command,
    ptr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use mend_core::{
    catalogue,
    contract::{
        EntryId, Failure, IpFamily, Language, Offer, Plan, Reply, Request, Step, Value, Verdict,
    },
    journal::{ChangeId, SessionId, State},
};
use mend_win::{
    change::serve,
    worker::{
        client::Link,
        host::{Limits, Start},
        pipe::Event,
    },
};

use windows_sys::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            DICD_GENERATE_ID, DICS_FLAG_GLOBAL, DIF_REGISTERDEVICE, DIF_REMOVE, DIREG_DRV,
            GUID_DEVCLASS_NET, HDEVINFO, INSTALLFLAG_FORCE, SP_DEVINFO_DATA, SPDRP_HARDWAREID,
            SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW,
            SetupDiDestroyDeviceInfoList, SetupDiGetDeviceInstanceIdW, SetupDiOpenDevRegKey,
            SetupDiSetDeviceRegistryPropertyW, UpdateDriverForPlugAndPlayDevicesW,
        },
        Foundation::ERROR_SHARING_VIOLATION,
        NetworkManagement::IpHelper::{
            DNS_DOH_SERVER_SETTINGS, DNS_DOH_SERVER_SETTINGS_ENABLE, DNS_INTERFACE_SETTINGS,
            DNS_INTERFACE_SETTINGS_VERSION1, DNS_INTERFACE_SETTINGS_VERSION3,
            DNS_INTERFACE_SETTINGS3, DNS_SERVER_PROPERTY, DNS_SERVER_PROPERTY_TYPES,
            DNS_SERVER_PROPERTY_VERSION1, DNS_SETTING_DOH, DNS_SETTING_IPV6,
            DNS_SETTING_NAMESERVER, DNS_SETTING_PROFILE_NAMESERVER, DnsServerDohProperty,
            SetInterfaceDnsSettings,
        },
        Networking::WinSock::{
            AF_INET, SOCK_STREAM, WSAPROTOCOL_INFOW, WSCDeinstallProvider, WSCInstallProvider,
            XP1_GUARANTEED_DELIVERY,
        },
        System::Registry::{
            HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW,
        },
    },
    core::{GUID, w},
};

use super::worker_support::{Place, READY, ask, myself, wide};

/// An app and a worker on two threads of this process, with a pipe and a real journal between them. The
/// user agrees to everything.
pub struct App {
    link: Option<Link>,
    worker: Option<thread::JoinHandle<io::Result<()>>>,
    during: Arc<Mutex<Option<Meddling>>>,
    /// What the dialog has shown so far.
    pub shown: Arc<Mutex<Vec<String>>>,
}

type Meddling = Box<dyn FnOnce() + Send>;

impl App {
    pub fn new(place: &Place) -> Self {
        const LIMIT: Duration = Duration::from_secs(20);
        let start = Start::new().unwrap();
        let during: Arc<Mutex<Option<Meddling>>> = Arc::default();
        let shown: Arc<Mutex<Vec<String>>> = Arc::default();
        let worker = {
            let (start, base) = (start.clone(), place.base());
            let (during, shown) = (Arc::clone(&during), Arc::clone(&shown));
            thread::spawn(move || {
                let consent = |_, changes: &[String], _: &dyn Fn() -> bool| {
                    shown.lock().unwrap().extend_from_slice(changes);
                    if let Some(meddle) = during.lock().unwrap().take() {
                        meddle();
                    }
                    Ok(true)
                };
                serve(&start, &base, Limits::default(), &consent)
            })
        };
        let stop = Arc::new(Event::new().unwrap());
        let mut link = Link::open(&start, &myself(), LIMIT, stop).unwrap();
        assert_eq!(link.hello(Language::En, LIMIT).unwrap(), READY);
        Self {
            link: Some(link),
            worker: Some(worker),
            during,
            shown,
        }
    }

    /// Lets somebody else act while the next question is on the screen.
    pub fn meddle(&self, act: impl FnOnce() + Send + 'static) {
        *self.during.lock().unwrap() = Some(Box::new(act));
    }

    pub fn link(&mut self) -> &mut Link {
        self.link.as_mut().unwrap()
    }

    /// How many lines the dialogs have shown so far.
    pub fn asked(&self) -> usize {
        self.shown.lock().unwrap().len()
    }

    pub fn ask(&mut self, request: &Request) -> Vec<Reply> {
        ask(self.link.as_mut().unwrap(), request).unwrap()
    }

    /// What the worker has found at its start.
    pub fn news(&mut self) -> Vec<Reply> {
        let nothing = Request::Checked {
            change: ChangeId(u64::MAX),
            verdict: Verdict::Verified,
        };
        let mut news = self.ask(&nothing);
        assert_eq!(news.pop(), Some(Reply::Failed(Failure::NotWaiting)));
        news
    }

    pub fn offers(&mut self, entry: &str) -> Vec<Offer> {
        let replies = self.ask(&Request::Targets {
            entry: EntryId(entry.into()),
        });
        let mut offers = Vec::new();
        for reply in replies {
            let Reply::Targets { offers: part, .. } = reply else {
                panic!("{reply:?}")
            };
            offers.extend(part);
        }
        offers
    }

    /// Applies an entry to what `offer` names, or to its one fixed target.
    pub fn apply(&mut self, entry: &str, offer: Option<&Offer>) -> Vec<Reply> {
        let known = catalogue::find(entry).unwrap();
        let value = match (offer, known.can_be_undone()) {
            (Some(offer), _) => known.new_value(&offer.present).unwrap(),
            (None, true) => Value::Absent,
            (None, false) => Value::Done,
        };
        let step = Step {
            entry: EntryId(entry.into()),
            token: offer.map(|offer| offer.token),
            value,
        };
        self.ask(&Request::Apply {
            plan: Plan { steps: vec![step] },
        })
    }

    /// The same, when it has to work.
    pub fn applied(&mut self, entry: &str, offer: Option<&Offer>) -> (SessionId, ChangeId) {
        let replies = self.apply(entry, offer);
        let [
            Reply::Progress { step: 0, of: 1 },
            Reply::Result {
                session,
                change,
                state,
                fault: None,
            },
        ] = replies[..]
        else {
            panic!("{entry}: {replies:?}")
        };
        assert_eq!(state, State::Applied, "{entry}");
        (session, change)
    }

    pub fn undo(&mut self, session: SessionId) -> Vec<Reply> {
        self.ask(&Request::Undo {
            session,
            keep: Vec::new(),
        })
    }

    pub fn undone(&mut self, (session, change): (SessionId, ChangeId)) {
        let state = State::Undone;
        let expected = [Reply::Result {
            session,
            change,
            state,
            fault: None,
        }];
        assert_eq!(self.undo(session), expected);
    }
}

impl App {
    /// Goes away in the middle of a request, and waits until the worker is gone too. The worker may have
    /// failed to send its reply.
    pub fn close(mut self) {
        drop(self.link.take());
        let _ = self.worker.take().unwrap().join().unwrap();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        drop(self.link.take());
        let Some(worker) = self.worker.take() else {
            return;
        };
        let ended = worker.join();
        if !thread::panicking() {
            ended.unwrap().unwrap();
        }
    }
}

/// Runs its action when the test ends, failed or not.
pub struct AtEnd<F: FnMut()>(pub F);

impl<F: FnMut()> Drop for AtEnd<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// What a command prints, whether it succeeds or not.
pub fn output(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    String::from_utf8_lossy(&text).trim().into()
}

pub fn hosts() -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"System32\drivers\etc\hosts")
}

/// The hosts file with this content until the end of the test.
pub fn hosts_with(text: &[u8]) -> impl Drop {
    let before = fs::read(hosts()).unwrap();
    fs::write(hosts(), text).unwrap();
    AtEnd(move || {
        // Windows reads a changed hosts file at once, and a large one long enough to be in the way.
        wait_until("the hosts file stays in use", || {
            match fs::write(hosts(), &before) {
                Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) => false,
                other => {
                    other.unwrap();
                    true
                }
            }
        });
    })
}

/// A network adapter with nothing behind it, made for the test: the loopback adapter of Windows. The
/// one that carries the job stays untouched. Its creator holds `alone()`.
pub struct Loopback {
    list: HDEVINFO,
    device: SP_DEVINFO_DATA,
    /// Its GUID in braces.
    pub guid: String,
}

impl Loopback {
    pub fn new() -> Self {
        let inf = PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"INF\netloop.inf");
        let inf = wide(inf);
        let id: Vec<u8> = "*MSLOOP\0\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut device = SP_DEVINFO_DATA {
            cbSize: u32::try_from(size_of::<SP_DEVINFO_DATA>()).unwrap(),
            ..SP_DEVINFO_DATA::default()
        };
        // SAFETY: live structs, zero-terminated texts and a list that lives as long as the device.
        let list = unsafe { SetupDiCreateDeviceInfoList(&GUID_DEVCLASS_NET, ptr::null_mut()) };
        let done = |ok: i32| assert!(ok != 0, "{}", io::Error::last_os_error());
        // SAFETY: as above.
        unsafe {
            done(SetupDiCreateDeviceInfoW(
                list,
                w!("NET"),
                &GUID_DEVCLASS_NET,
                ptr::null(),
                ptr::null_mut(),
                DICD_GENERATE_ID,
                &raw mut device,
            ));
            done(SetupDiSetDeviceRegistryPropertyW(
                list,
                &raw mut device,
                SPDRP_HARDWAREID,
                id.as_ptr(),
                u32::try_from(id.len()).unwrap(),
            ));
            done(SetupDiCallClassInstaller(
                DIF_REGISTERDEVICE,
                list,
                &raw const device,
            ));
        }
        let mut loopback = Self {
            list,
            device,
            guid: String::new(),
        };
        // SAFETY: as above.
        unsafe {
            done(UpdateDriverForPlugAndPlayDevicesW(
                ptr::null_mut(),
                w!("*MSLOOP"),
                inf.as_ptr(),
                INSTALLFLAG_FORCE,
                ptr::null_mut(),
            ));
        }
        loopback.guid = loopback.read_guid();
        loopback
    }

    /// The name that the user knows, from the place where the settings of Windows keep it.
    pub fn name(&self) -> String {
        const NETWORK: &str =
            r"SYSTEM\CurrentControlSet\Control\Network\{4D36E972-E325-11CE-BFC1-08002BE10318}";
        let path = format!(r"{NETWORK}\{}\Connection", self.guid);
        let mut text = [0u16; 256];
        let mut size = 512;
        // SAFETY: zero-terminated texts and a buffer of the given size.
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(path).as_ptr(),
                w!("Name"),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                text.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        assert_eq!(code, 0);
        String::from_utf16_lossy(&text)
            .trim_end_matches('\0')
            .into()
    }

    pub fn device_id(&self) -> String {
        let mut id = [0u16; 200];
        // SAFETY: a device of ours and a buffer of the given length.
        let ok = unsafe {
            SetupDiGetDeviceInstanceIdW(
                self.list,
                &raw const self.device,
                id.as_mut_ptr(),
                200,
                ptr::null_mut(),
            )
        };
        assert!(ok != 0, "{}", io::Error::last_os_error());
        String::from_utf16_lossy(&id).trim_end_matches('\0').into()
    }

    fn read_guid(&self) -> String {
        let mut text = [0u16; 64];
        let mut size = 128;
        // SAFETY: a device of ours, a buffer of the given size, and a key that is closed once.
        unsafe {
            let key = SetupDiOpenDevRegKey(
                self.list,
                &raw const self.device,
                DICS_FLAG_GLOBAL,
                0,
                DIREG_DRV,
                KEY_READ,
            );
            let code = RegGetValueW(
                key,
                ptr::null(),
                w!("NetCfgInstanceId"),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                text.as_mut_ptr().cast(),
                &raw mut size,
            );
            RegCloseKey(key);
            assert_eq!(code, 0);
        }
        String::from_utf16_lossy(&text)
            .trim_end_matches('\0')
            .into()
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        // SAFETY: a device and a list of ours, not used again.
        unsafe {
            SetupDiCallClassInstaller(DIF_REMOVE, self.list, &raw const self.device);
            SetupDiDestroyDeviceInfoList(self.list);
        }
    }
}

/// Sets the DNS servers of an adapter for one address family, the way the settings of Windows do it.
pub fn set_dns(guid: &str, family: IpFamily, servers: &str) {
    let ipv6 = if family == IpFamily::V6 {
        DNS_SETTING_IPV6
    } else {
        0
    };
    set_dns_field(guid, servers, u64::from(ipv6 | DNS_SETTING_NAMESERVER));
}

/// The same for the servers of one network only.
pub fn set_profile_dns(guid: &str, servers: &str) {
    set_dns_field(guid, servers, DNS_SETTING_PROFILE_NAMESERVER.into());
}

fn interface(guid: &str) -> GUID {
    let digits: String = guid.chars().filter(char::is_ascii_hexdigit).collect();
    GUID::from_u128(u128::from_str_radix(&digits, 16).unwrap())
}

/// One server that is asked through HTTPS.
pub fn set_encrypted_dns(guid: &str, server: &str) {
    let (mut servers, mut template) = (wide(server), wide(format!("https://{server}/dns-query")));
    let mut https = DNS_DOH_SERVER_SETTINGS {
        Template: template.as_mut_ptr(),
        Flags: DNS_DOH_SERVER_SETTINGS_ENABLE.into(),
    };
    let mut property = DNS_SERVER_PROPERTY {
        Version: DNS_SERVER_PROPERTY_VERSION1,
        ServerIndex: 0,
        Type: DnsServerDohProperty,
        Property: DNS_SERVER_PROPERTY_TYPES {
            DohSettings: &raw mut https,
        },
    };
    let settings = DNS_INTERFACE_SETTINGS3 {
        Version: DNS_INTERFACE_SETTINGS_VERSION3,
        Flags: u64::from(DNS_SETTING_NAMESERVER | DNS_SETTING_DOH),
        NameServer: servers.as_mut_ptr(),
        cServerProperties: 1,
        ServerProperties: &raw mut property,
        ..DNS_INTERFACE_SETTINGS3::default()
    };
    // SAFETY: a live struct that names its version; everything it points to outlives the call.
    let code = unsafe { SetInterfaceDnsSettings(interface(guid), (&raw const settings).cast()) };
    assert_eq!(code, 0);
}

fn set_dns_field(guid: &str, servers: &str, flags: u64) {
    let interface = interface(guid);
    let mut servers = wide(servers);
    let mut settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: flags,
        ..DNS_INTERFACE_SETTINGS::default()
    };
    if flags & u64::from(DNS_SETTING_NAMESERVER) == 0 {
        settings.ProfileNameServer = servers.as_mut_ptr();
    } else {
        settings.NameServer = servers.as_mut_ptr();
    }
    // SAFETY: a live struct and a zero-terminated text.
    let code = unsafe { SetInterfaceDnsSettings(interface, &raw const settings) };
    assert_eq!(code, 0);
}

/// What the registry holds for the DNS servers of an adapter, type included.
pub fn ipv4_dns(guid: &str) -> String {
    dns_of("Tcpip", guid)
}

pub fn ipv6_dns(guid: &str) -> String {
    dns_of("Tcpip6", guid)
}

fn dns_of(service: &str, guid: &str) -> String {
    let key =
        format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{service}\Parameters\Interfaces\{guid}");
    output("reg", &["query", &key, "/v", "NameServer"])
}

pub const FOREIGN: &str = "OxiMend test provider";

/// Registers a Winsock provider like the ones of other programs. No connection goes through it: it is a
/// layer that no chain uses.
pub fn foreign_provider() -> impl Drop {
    const ID: GUID = GUID::from_u128(0x6f78_696d_656e_4000_8000_7465_7374_0001);
    let mut info = WSAPROTOCOL_INFOW {
        dwServiceFlags1: XP1_GUARANTEED_DELIVERY,
        ProviderId: ID,
        iVersion: 2,
        iAddressFamily: AF_INET.into(),
        iMaxSockAddr: 16,
        iMinSockAddr: 16,
        iSocketType: SOCK_STREAM,
        ..WSAPROTOCOL_INFOW::default()
    };
    info.ProtocolChain.ChainLen = 0;
    for (to, from) in info.szProtocol.iter_mut().zip(FOREIGN.encode_utf16()) {
        *to = from;
    }
    let mut error = 0;
    let path = w!(r"%SystemRoot%\system32\mswsock.dll");
    // SAFETY: live structs and a zero-terminated path.
    let failed = unsafe { WSCInstallProvider(&ID, path, &raw const info, 1, &raw mut error) };
    assert_eq!((failed, error), (0, 0));
    AtEnd(|| {
        // SAFETY: a live id and a live out pointer. It fails when a reset has removed the provider.
        unsafe { WSCDeinstallProvider(&ID, &mut 0) };
        let key = r"HKLM\SYSTEM\CurrentControlSet\Services\WinSock2\Parameters";
        // Where Windows keeps the list from before a reset.
        output(
            "reg",
            &[
                "delete",
                &format!(r"{key}\Protocol_Catalog_Before_Reset"),
                "/f",
            ],
        );
    })
}

pub fn wait_until(what: &str, mut is: impl FnMut() -> bool) {
    let started = Instant::now();
    while !is() {
        assert!(started.elapsed() < Duration::from_secs(30), "{what}");
        thread::sleep(Duration::from_millis(100));
    }
}
