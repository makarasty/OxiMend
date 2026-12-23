//! Health of the drives, as they report it.

use std::ptr;

use mend_core::probe::{
    Answer, Limits, Refusal,
    drive::{
        Bus, Drive, Health, Model, SataAttribute, SataHealth, parse_model, parse_nvme,
        parse_prediction, parse_smart_reply,
    },
    utf16_list,
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
        CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL,
    },
    Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE},
    Storage::{
        FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        Nvme::NVME_LOG_PAGE_HEALTH_INFO,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_PREDICT_FAILURE, IOCTL_STORAGE_QUERY_PROPERTY,
            NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme, SMART_RCV_DRIVE_DATA,
            StorageDeviceProperty, StorageDeviceProtocolSpecificProperty,
        },
        Power::GetDevicePowerState,
    },
};

use super::{Budget, Pending, devices::check_device, last_error, run, start, wide};

/// Every drive on its own: a dying one times out alone.
pub fn drives(limits: Limits) -> Answer<Vec<Drive>> {
    run("drives", limits, read_drives)
}

fn read_drives(budget: Budget) -> Answer<Vec<Drive>> {
    let mut paths = match disk_paths() {
        Ok(paths) => paths,
        Err(refusal) => return refusal.into(),
    };
    let cut = paths.len() > budget.items;
    paths.truncate(budget.items);
    let limits = budget.limits();
    let reads: Vec<(Pending<Model>, Pending<Health>)> = paths
        .into_iter()
        .map(|path| {
            let same = path.clone();
            (
                start(format!("model of {path}"), limits, move |_| {
                    Disk::open(&path, 0).and_then(|disk| disk.model())
                }),
                start(format!("health of {same}"), limits, move |_| {
                    read_health(&same)
                }),
            )
        })
        .collect();
    let drives = reads
        .into_iter()
        .map(|(model, health)| Drive {
            model: model.wait(),
            health: health.wait(),
        })
        .collect();
    Answer::list(drives, cut)
}

fn disk_paths() -> Result<Vec<String>, Refusal> {
    let class = &GUID_DEVINTERFACE_DISK;
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    loop {
        let mut size = 0;
        // SAFETY: no device id means every device; `size` is ours.
        let code =
            unsafe { CM_Get_Device_Interface_List_SizeW(&raw mut size, class, ptr::null(), flags) };
        check_device("CM_Get_Device_Interface_List_Size", code)?;
        let mut list = vec![0; size as usize];
        // SAFETY: `size` is the true length of `list`.
        let code = unsafe {
            CM_Get_Device_Interface_ListW(class, ptr::null(), list.as_mut_ptr(), size, flags)
        };
        // A drive may appear between the two calls.
        if code != CR_BUFFER_SMALL {
            check_device("CM_Get_Device_Interface_List", code)?;
            return Ok(utf16_list(&list));
        }
    }
}

struct Disk(HANDLE);

impl Drop for Disk {
    fn drop(&mut self) {
        // SAFETY: opened below and closed once, here.
        unsafe { CloseHandle(self.0) };
    }
}

fn read_health(path: &str) -> Result<Health, Refusal> {
    // No access rights: enough for most questions, and any user may open a drive like this.
    let disk = Disk::open(path, 0)?;
    match disk.model()?.bus {
        Bus::Nvme => nvme_health(&disk, path),
        // The SMART question spins a sleeping disk up.
        Bus::Sata | Bus::Raid if !disk.is_awake() => Ok(Health::Asleep),
        Bus::Sata => sata_health(&disk, path),
        // The RAID driver answers for one kind and rejects the other.
        Bus::Raid => nvme_health(&disk, path).or_else(|refused| {
            sata_health(&disk, path).map_err(|other| match other {
                Refusal::AccessDenied => other,
                _ => refused,
            })
        }),
        // Most USB bridges hide the drive's health, and some hang when asked.
        Bus::Usb | Bus::Other => Err(Refusal::Unsupported),
    }
}

fn nvme_health(disk: &Disk, path: &str) -> Result<Health, Refusal> {
    let answer = match disk.nvme_log() {
        Err(Refusal::AccessDenied) => Disk::open(path, GENERIC_READ | GENERIC_WRITE)?.nvme_log()?,
        answer => answer?,
    };
    // A virtual drive may accept the request and leave the log behind the 48 bytes of headers blank.
    if answer.len() > 48 && answer[48..].iter().all(|&byte| byte == 0) {
        return Err(Refusal::Unsupported);
    }
    parse_nvme(&answer)
        .map(Health::Nvme)
        .ok_or_else(|| Refusal::Failed("the NVMe health log does not add up".into()))
}

fn sata_health(disk: &Disk, path: &str) -> Result<Health, Refusal> {
    let cut_short = || Refusal::Failed("the failure prediction is cut short".into());
    let prediction = disk
        .control(IOCTL_STORAGE_PREDICT_FAILURE, &[], 516)
        .and_then(|answer| parse_prediction(&answer).ok_or_else(cut_short));
    let (verdict, attributes) = match prediction {
        Ok((verdict, Some(attributes))) => (Ok(verdict), Ok(attributes)),
        Ok((verdict, None)) => (Ok(verdict), smart_attributes(path)),
        Err(refusal) => (Err(refusal), smart_attributes(path)),
    };
    match (verdict, attributes) {
        // Rights are the one refusal the user can do something about.
        (Err(_), Err(Refusal::AccessDenied)) => Err(Refusal::AccessDenied),
        (Err(refusal), Err(_)) => Err(refusal),
        (verdict, attributes) => Ok(Health::Sata(SataHealth {
            predicts_failure: verdict.into(),
            attributes: attributes.into(),
        })),
    }
}

/// Asks the drive itself. Windows lets only administrators do that.
fn smart_attributes(path: &str) -> Result<Vec<SataAttribute>, Refusal> {
    let disk = Disk::open(path, GENERIC_READ | GENERIC_WRITE)?;
    // SENDCMDINPARAMS: answer size, then the registers of SMART READ DATA (features D0h, command
    // B0h, signature 4Fh C2h), then a drive number that Windows ignores.
    let mut request = [0; 33];
    request[..4].copy_from_slice(&512_u32.to_le_bytes());
    request[4..12].copy_from_slice(&[0xD0, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0, 0]);
    let answer = disk.control(SMART_RCV_DRIVE_DATA, &request, 16 + 512)?;
    parse_smart_reply(&answer)
        .ok_or_else(|| Refusal::Failed("the SMART data does not add up".into()))
}

impl Disk {
    /// `false` when Windows has switched the drive off. A driver that does not say so counts as
    /// awake: its drive is asked, at the worst for a spin-up.
    fn is_awake(&self) -> bool {
        let mut on = 1;
        // SAFETY: the handle is open and `on` is ours.
        let known = unsafe { GetDevicePowerState(self.0, &raw mut on) } != 0;
        !known || on != 0
    }

    fn open(path: &str, access: u32) -> Result<Self, Refusal> {
        let path = wide(path);
        // SAFETY: the path is zero-terminated; optional pointers are null.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_error("CreateFile"));
        }
        Ok(Self(handle))
    }

    /// Sends one request that only reads. Returns what came back, no longer than `most` bytes.
    fn control(&self, code: u32, request: &[u8], most: usize) -> Result<Vec<u8>, Refusal> {
        // Some drivers expect aligned buffers, hence u64.
        let mut answer = vec![0_u64; most.div_ceil(8)];
        let mut input = vec![0_u64; request.len().div_ceil(8)];
        for (word, bytes) in input.iter_mut().zip(request.chunks(8)) {
            let mut whole = [0; 8];
            whole[..bytes.len()].copy_from_slice(bytes);
            *word = u64::from_ne_bytes(whole);
        }
        let length = |bytes: usize| u32::try_from(bytes).unwrap_or(0);
        let mut returned = 0;
        // SAFETY: both lengths are within their buffers, and without an OVERLAPPED the call is
        // over when it returns.
        let done = unsafe {
            DeviceIoControl(
                self.0,
                code,
                input.as_ptr().cast(),
                length(request.len()),
                answer.as_mut_ptr().cast(),
                length(most),
                &raw mut returned,
                ptr::null_mut(),
            )
        };
        if done == 0 {
            return Err(last_error("DeviceIoControl"));
        }
        let mut bytes: Vec<u8> = answer.iter().flat_map(|word| word.to_ne_bytes()).collect();
        bytes.truncate(most.min(returned as usize));
        Ok(bytes)
    }

    fn query(&self, fields: &[i32], most: usize) -> Result<Vec<u8>, Refusal> {
        let request: Vec<u8> = fields
            .iter()
            .flat_map(|field| field.to_ne_bytes())
            .collect();
        self.control(IOCTL_STORAGE_QUERY_PROPERTY, &request, most)
    }

    fn model(&self) -> Result<Model, Refusal> {
        // A STORAGE_PROPERTY_QUERY with one unused parameter.
        let answer = self.query(&[StorageDeviceProperty, PropertyStandardQuery, 0], 1024)?;
        parse_model(&answer)
            .ok_or_else(|| Refusal::Failed("the drive description is cut short".into()))
    }

    /// The request of learn.microsoft.com/windows/win32/fileio/working-with-nvme-devices: a
    /// `STORAGE_PROPERTY_QUERY` that carries a `STORAGE_PROTOCOL_SPECIFIC_DATA` of 40 bytes,
    /// answered in the same layout.
    fn nvme_log(&self) -> Result<Vec<u8>, Refusal> {
        let fields = [
            StorageDeviceProtocolSpecificProperty,
            PropertyStandardQuery,
            ProtocolTypeNvme,
            NVMeDataTypeLogPage,
            NVME_LOG_PAGE_HEALTH_INFO,
            0,
            40,
            512,
            0,
            0,
            0,
            0,
        ];
        self.query(&fields, 48 + 512)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_nvme_drive_that_hands_out_its_log_has_a_health_answer() {
        for path in disk_paths().unwrap() {
            let disk = Disk::open(&path, 0).unwrap();
            if disk.model().unwrap().bus != Bus::Nvme {
                continue;
            }
            let health = read_health(&path);
            let has_log = disk
                .nvme_log()
                .is_ok_and(|answer| answer.iter().skip(48).any(|&byte| byte != 0));
            if has_log {
                assert!(matches!(health, Ok(Health::Nvme(_))), "{health:?}");
            } else {
                assert_eq!(health, Err(Refusal::Unsupported));
            }
        }
    }

    #[test]
    fn a_drive_in_use_is_awake() {
        let paths = disk_paths().unwrap();
        // One of them holds this program.
        assert!(
            paths
                .iter()
                .any(|path| Disk::open(path, 0).unwrap().is_awake())
        );
    }
}
