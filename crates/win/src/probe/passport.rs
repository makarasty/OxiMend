//! The PC in a few facts. Each has its own function, so that the window can show them as they come.

use std::ptr;

use mend_core::probe::{
    Answer, Limits, Refusal,
    passport::{Build, Disk, Gpu, Memory, PlanKind, PowerPlan, Space, count_cores, pci_id},
    utf16_list, utf16_text, utf16_units,
};
use windows_sys::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
                CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
                CM_Locate_DevNodeW, CM_MapCrToWin32Err, CR_BUFFER_SMALL, CR_NO_SUCH_VALUE,
            },
            Properties::{
                DEVPKEY_Device_DriverDesc, DEVPKEY_Device_DriverVersion,
                DEVPKEY_Device_ProblemCode, DEVPKEY_Device_Service,
            },
        },
        Foundation::{DEVPROPKEY, ERROR_GEN_FAILURE, LocalFree},
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
        System::{
            Power::{PowerGetActiveScheme, PowerReadACValueIndex},
            SystemInformation::{
                GetLogicalProcessorInformationEx, GetSystemWindowsDirectoryW, GlobalMemoryStatusEx,
                MEMORYSTATUSEX, OSVERSIONINFOW, RelationProcessorCore,
            },
            SystemServices::{GUID_POWERSCHEME_PERSONALITY, NO_SUBGROUP_GUID},
            WindowsProgramming::DRIVE_FIXED,
        },
    },
};

use super::{
    Budget, check, last_error, optional,
    reg::{Key, Root},
    run, size_u32, start, wide,
};

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
/// `GUID_DEVCLASS_DISPLAY` as text: graphics adapters, without monitors.
const DISPLAY_CLASS: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";

pub struct Passport {
    pub windows: Answer<Build>,
    pub memory: Answer<Memory>,
    pub cores: Answer<u32>,
    pub gpus: Answer<Vec<Gpu>>,
    pub disks: Answer<Vec<Disk>>,
    pub power_plan: Answer<PowerPlan>,
}

/// All facts side by side, so the whole takes no longer than one limit.
pub fn passport(limits: Limits) -> Passport {
    let windows = start(limits, |_| read_windows());
    let memory = start(limits, |_| read_memory());
    let cores = start(limits, |_| read_cores());
    let gpus = start(limits, read_gpus);
    let disks = start(limits, read_disks);
    let power_plan = start(limits, |_| read_power_plan());
    Passport {
        windows: windows.wait(),
        memory: memory.wait(),
        cores: cores.wait(),
        gpus: gpus.wait(),
        disks: disks.wait(),
        power_plan: power_plan.wait(),
    }
}

pub fn windows(limits: Limits) -> Answer<Build> {
    run(limits, |_| read_windows())
}

pub fn memory(limits: Limits) -> Answer<Memory> {
    run(limits, |_| read_memory())
}

/// Physical cores, not logical processors.
pub fn cores(limits: Limits) -> Answer<u32> {
    run(limits, |_| read_cores())
}

/// Asks the device database, never the card, so a sleeping GPU stays asleep.
pub fn gpus(limits: Limits) -> Answer<Vec<Gpu>> {
    run(limits, read_gpus)
}

/// Fixed drives with a letter.
pub fn disks(limits: Limits) -> Answer<Vec<Disk>> {
    run(limits, read_disks)
}

pub fn power_plan(limits: Limits) -> Answer<PowerPlan> {
    run(limits, |_| read_power_plan())
}

fn read_windows() -> Result<Build, Refusal> {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_u32::<OSVERSIONINFOW>(),
        ..Default::default()
    };
    // GetVersionEx reports an older Windows to a program without a manifest; this one does not.
    // SAFETY: the struct carries its own size. The call always succeeds.
    unsafe { RtlGetVersion(&raw mut version) };
    let key = Key::open(Root::Machine, CURRENT_VERSION)?;
    Ok(Build {
        major: version.dwMajorVersion,
        minor: version.dwMinorVersion,
        build: version.dwBuildNumber,
        revision: optional(key.value("UBR"))?.and_then(|value| value.number()),
        release: optional(key.value("DisplayVersion"))?.and_then(|value| value.text()),
    })
}

fn read_memory() -> Result<Memory, Refusal> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_u32::<MEMORYSTATUSEX>(),
        ..Default::default()
    };
    // SAFETY: the struct carries its own size.
    if unsafe { GlobalMemoryStatusEx(&raw mut status) } == 0 {
        return Err(last_error("GlobalMemoryStatusEx"));
    }
    Ok(Memory {
        total_bytes: status.ullTotalPhys,
        free_bytes: status.ullAvailPhys,
    })
}

fn read_cores() -> Result<u32, Refusal> {
    let mut size = 0;
    // SAFETY: with no buffer the call only writes the size it needs.
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, ptr::null_mut(), &raw mut size);
    }
    // The records hold pointer-sized masks, hence u64.
    let mut buffer = vec![0_u64; (size as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `size` bytes and aligned for the records.
    let done = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buffer.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if done == 0 {
        return Err(last_error("GetLogicalProcessorInformationEx"));
    }
    let bytes: Vec<u8> = buffer.iter().flat_map(|word| word.to_ne_bytes()).collect();
    bytes
        .get(..size as usize)
        .and_then(count_cores)
        .ok_or_else(|| Refusal::Failed("the processor list does not add up".into()))
}

fn check_device(call: &str, code: u32) -> Result<(), Refusal> {
    // SAFETY: maps one number to another.
    check(call, unsafe { CM_MapCrToWin32Err(code, ERROR_GEN_FAILURE) })
}

fn read_gpus(budget: Budget) -> Answer<Vec<Gpu>> {
    let ids = match display_devices() {
        Ok(ids) => ids,
        Err(refusal) => return refusal.into(),
    };
    let mut gpus = Vec::new();
    for id in &ids {
        if gpus.len() == budget.items || budget.left().is_zero() {
            return Answer::list(gpus, true);
        }
        match read_gpu(id) {
            Ok(gpu) => gpus.push(gpu),
            Err(refusal) => return refusal.into(),
        }
    }
    Answer::list(gpus, false)
}

fn display_devices() -> Result<Vec<String>, Refusal> {
    let class = wide(DISPLAY_CLASS);
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    loop {
        let mut size = 0;
        // SAFETY: the filter is zero-terminated and `size` is ours.
        let code = unsafe { CM_Get_Device_ID_List_SizeW(&raw mut size, class.as_ptr(), flags) };
        check_device("CM_Get_Device_ID_List_Size", code)?;
        let mut list = vec![0; size as usize];
        // SAFETY: `size` is the true length of `list`.
        let code =
            unsafe { CM_Get_Device_ID_ListW(class.as_ptr(), list.as_mut_ptr(), size, flags) };
        // A device may appear between the two calls.
        if code != CR_BUFFER_SMALL {
            check_device("CM_Get_Device_ID_List", code)?;
            return Ok(utf16_list(&list));
        }
    }
}

fn read_gpu(id: &str) -> Result<Gpu, Refusal> {
    let mut node = 0;
    let wide_id = wide(id);
    // SAFETY: the id is zero-terminated and `node` is ours.
    let code =
        unsafe { CM_Locate_DevNodeW(&raw mut node, wide_id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    check_device("CM_Locate_DevNode", code)?;
    let text = |key| Ok(property(node, key)?.map(|bytes| utf16_text(&utf16_units(&bytes))));
    let problem = property(node, &DEVPKEY_Device_ProblemCode)?
        .and_then(|bytes| Some(u32::from_le_bytes(bytes.try_into().ok()?)));
    Ok(Gpu {
        name: text(&DEVPKEY_Device_DriverDesc)?.unwrap_or_default(),
        pci: pci_id(id),
        driver_version: text(&DEVPKEY_Device_DriverVersion)?,
        problem: problem.filter(|&code| code != 0),
        basic_driver: text(&DEVPKEY_Device_Service)?
            .is_some_and(|service| service.eq_ignore_ascii_case("BasicDisplay")),
    })
}

fn property(node: u32, key: &DEVPROPKEY) -> Result<Option<Vec<u8>>, Refusal> {
    // Each of these is a number or a short name.
    let mut bytes = vec![0; 2048];
    let (mut size, mut kind) = (2048, 0);
    // SAFETY: `size` is the true length of `bytes`; the other pointers are to locals.
    let code = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            key,
            &raw mut kind,
            bytes.as_mut_ptr(),
            &raw mut size,
            0,
        )
    };
    if code == CR_NO_SUCH_VALUE {
        return Ok(None);
    }
    check_device("CM_Get_DevNode_Property", code)?;
    bytes.truncate(size as usize);
    Ok(Some(bytes))
}

fn read_disks(budget: Budget) -> Answer<Vec<Disk>> {
    let mut windows = [0; 260];
    // SAFETY: the length passed is that of the buffer.
    if unsafe { GetSystemWindowsDirectoryW(windows.as_mut_ptr(), 260) } == 0 {
        return last_error("GetSystemWindowsDirectory").into();
    }
    // SAFETY: takes nothing and returns a bit per letter.
    let letters = unsafe { GetLogicalDrives() };
    if letters == 0 {
        return last_error("GetLogicalDrives").into();
    }
    let mut disks = Vec::new();
    for letter in (b'A'..=b'Z').filter(|letter| letters >> (letter - b'A') & 1 == 1) {
        let root = format!("{}:\\", char::from(letter));
        let wide_root = wide(&root);
        // SAFETY: the path is zero-terminated.
        if unsafe { GetDriveTypeW(wide_root.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        if disks.len() == budget.items || budget.left().is_zero() {
            return Answer::list(disks, true);
        }
        disks.push(Disk {
            root,
            system: windows[0] == u16::from(letter),
            space: read_space(&wide_root).into(),
        });
    }
    Answer::list(disks, false)
}

fn read_space(root: &[u16]) -> Result<Space, Refusal> {
    let (mut free, mut total) = (0, 0);
    // SAFETY: the path is zero-terminated, the numbers are ours, the last pointer may be null.
    let done = unsafe {
        GetDiskFreeSpaceExW(
            root.as_ptr(),
            &raw mut free,
            &raw mut total,
            ptr::null_mut(),
        )
    };
    if done == 0 {
        return Err(last_error("GetDiskFreeSpaceEx"));
    }
    Ok(Space {
        total_bytes: total,
        free_bytes: free,
    })
}

fn read_power_plan() -> Result<PowerPlan, Refusal> {
    let mut active = ptr::null_mut();
    // SAFETY: the root key must be null; `active` receives a pointer we free below.
    let code = unsafe { PowerGetActiveScheme(ptr::null_mut(), &raw mut active) };
    check("PowerGetActiveScheme", code)?;
    // SAFETY: the call succeeded, so `active` points to a GUID allocated for us with LocalAlloc.
    let scheme = unsafe { *active };
    // SAFETY: freed once and not used again.
    unsafe { LocalFree(active.cast()) };

    let mut index = 0;
    // SAFETY: the GUIDs and `index` outlive the call; the root key must be null.
    let code = unsafe {
        PowerReadACValueIndex(
            ptr::null_mut(),
            &raw const scheme,
            &NO_SUBGROUP_GUID,
            &GUID_POWERSCHEME_PERSONALITY,
            &raw mut index,
        )
    };
    let kind =
        optional(check("PowerReadACValueIndex", code))?.and_then(|()| PlanKind::from_index(index));
    Ok(PowerPlan {
        id: format!(
            "{:08x}-{:04x}-{:04x}-{}-{}",
            scheme.data1,
            scheme.data2,
            scheme.data3,
            hex(&scheme.data4[..2]),
            hex(&scheme.data4[2..])
        ),
        kind,
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}
