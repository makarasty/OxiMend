//! The PC in a few facts. Each has its own function, so that the window can show them as they come.

use std::ptr;

use mend_core::probe::{
    Answer, Limits, Refusal,
    passport::{Build, Disk, Gpu, Memory, PlanKind, PowerPlan, Space, count_cores, pci_id},
};
use windows_sys::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Devices::Properties::{DEVPKEY_Device_DriverVersion, DEVPKEY_Device_Service},
        Foundation::LocalFree,
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
        System::{
            Power::{PowerGetActiveScheme, PowerReadACValueIndex, PowerReadFriendlyName},
            SystemInformation::{
                GetLogicalProcessorInformationEx, GetSystemWindowsDirectoryW, GlobalMemoryStatusEx,
                MEMORYSTATUSEX, OSVERSIONINFOW, RelationProcessorCore,
            },
            SystemServices::{GUID_POWERSCHEME_PERSONALITY, NO_SUBGROUP_GUID},
            WindowsProgramming::DRIVE_FIXED,
        },
    },
    core::GUID,
};

use super::{
    Budget, check,
    devices::{self, Device},
    last_error,
    network::{self, Steps},
    optional,
    reg::{Key, Root},
    run, size_u32, start, wide,
};

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

pub struct Passport {
    pub windows: Answer<Build>,
    pub memory: Answer<Memory>,
    pub cores: Answer<u32>,
    pub gpus: Answer<Vec<Gpu>>,
    pub disks: Answer<Vec<Disk>>,
    pub power_plan: Answer<PowerPlan>,
    pub network: Steps,
}

/// All facts side by side, so the whole takes no longer than one limit.
pub fn passport(limits: Limits) -> Passport {
    let windows = start("Windows build", limits, |_| read_windows());
    let memory = start("memory", limits, |_| read_memory());
    let cores = start("cores", limits, |_| read_cores());
    let gpus = start("GPUs", limits, read_gpus);
    let disks = start("disks", limits, read_disks);
    let power_plan = start("power plan", limits, |_| read_power_plan());
    let network = network::start_steps(limits);
    Passport {
        windows: windows.wait(),
        memory: memory.wait(),
        cores: cores.wait(),
        gpus: gpus.wait(),
        disks: disks.wait(),
        power_plan: power_plan.wait(),
        network: network.wait(),
    }
}

pub fn windows(limits: Limits) -> Answer<Build> {
    run("Windows build", limits, |_| read_windows())
}

pub fn memory(limits: Limits) -> Answer<Memory> {
    run("memory", limits, |_| read_memory())
}

/// Physical cores, not logical processors.
pub fn cores(limits: Limits) -> Answer<u32> {
    run("cores", limits, |_| read_cores())
}

/// Asks the device database, never the card, so a sleeping GPU stays asleep.
pub fn gpus(limits: Limits) -> Answer<Vec<Gpu>> {
    run("GPUs", limits, read_gpus)
}

/// Fixed drives with a letter.
pub fn disks(limits: Limits) -> Answer<Vec<Disk>> {
    run("disks", limits, read_disks)
}

pub fn power_plan(limits: Limits) -> Answer<PowerPlan> {
    run("power plan", limits, |_| read_power_plan())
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

fn read_gpus(budget: Budget) -> Answer<Vec<Gpu>> {
    let ids = match devices::of_class(devices::DISPLAY) {
        Ok(ids) => ids,
        Err(refusal) => return refusal.into(),
    };
    Answer::gather(
        ids.iter().map(|id| {
            if budget.left().is_zero() {
                Err(Refusal::Timeout)
            } else {
                read_gpu(id)
            }
        }),
        budget.items,
    )
}

fn read_gpu(id: &str) -> Result<Gpu, Refusal> {
    let device = Device::find(id)?;
    Ok(Gpu {
        name: device.name()?,
        pci: pci_id(id),
        driver_version: device.text(&DEVPKEY_Device_DriverVersion)?,
        problem: device.problem()?,
        basic_driver: device
            .text(&DEVPKEY_Device_Service)?
            .is_some_and(|service| service.eq_ignore_ascii_case("BasicDisplay")),
    })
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
    let id = format!(
        "{:08x}-{:04x}-{:04x}-{}-{}",
        scheme.data1,
        scheme.data2,
        scheme.data3,
        hex(&scheme.data4[..2]),
        hex(&scheme.data4[2..])
    );
    let name = if PowerPlan::STANDARD.contains(&id.as_str()) {
        None
    } else {
        plan_name(&scheme)
    };
    Ok(PowerPlan { id, name, kind })
}

fn plan_name(scheme: &GUID) -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut bytes = u32::try_from(size_of_val(&buffer)).ok()?;
    // SAFETY: the GUID and the buffer outlive the call, and `bytes` is the size of the buffer. Null stands
    // for the root key, and for "the plan itself" where a group and a setting could be.
    let code = unsafe {
        PowerReadFriendlyName(
            ptr::null_mut(),
            scheme,
            ptr::null(),
            ptr::null(),
            buffer.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    check("PowerReadFriendlyName", code).ok()?;
    let name = buffer.split(|&unit| unit == 0).next()?;
    let name = String::from_utf16_lossy(name).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}
