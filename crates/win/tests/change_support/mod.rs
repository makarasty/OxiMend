//! Things that the tests of changes break on purpose, each put back at the end.
#![allow(dead_code, reason = "each test file uses a part")]

use std::{
    env, fs, io,
    path::PathBuf,
    process::Command,
    ptr, thread,
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            DICD_GENERATE_ID, DICS_FLAG_GLOBAL, DIF_REGISTERDEVICE, DIF_REMOVE, DIREG_DRV,
            GUID_DEVCLASS_NET, HDEVINFO, INSTALLFLAG_FORCE, SP_DEVINFO_DATA, SPDRP_HARDWAREID,
            SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW,
            SetupDiDestroyDeviceInfoList, SetupDiOpenDevRegKey, SetupDiSetDeviceRegistryPropertyW,
            UpdateDriverForPlugAndPlayDevicesW,
        },
        System::Registry::{KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW},
    },
    core::w,
};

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
    AtEnd(move || fs::write(hosts(), &before).unwrap())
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
        let inf = super::worker_support::wide(inf);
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

pub fn wait_until(what: &str, mut is: impl FnMut() -> bool) {
    let started = Instant::now();
    while !is() {
        assert!(started.elapsed() < Duration::from_secs(30), "{what}");
        thread::sleep(Duration::from_millis(100));
    }
}
