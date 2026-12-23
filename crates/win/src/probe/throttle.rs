//! Processor speed, load and temperature from the performance counters.

use std::{
    ffi::c_void,
    ptr, slice,
    sync::mpsc::{Sender, channel},
    thread,
    time::Duration,
};

use mend_core::probe::{
    Answer, Limits, Refusal,
    throttle::{PowerMode, PowerSource, ThrottleFacts, join_zones},
};
use windows_sys::Win32::System::{
    Performance::{
        PDH_ACCESS_DENIED, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_NO_COUNTER, PDH_CSTATUS_NO_INSTANCE,
        PDH_CSTATUS_NO_OBJECT, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_LONG,
        PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PDH_NO_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
        PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    },
    Power::{
        EFFECTIVE_POWER_MODE, EFFECTIVE_POWER_MODE_V1, GetSystemPowerStatus,
        PowerRegisterForEffectivePowerModeNotifications,
        PowerUnregisterFromEffectivePowerModeNotifications, SYSTEM_POWER_STATUS,
    },
};

use super::{Budget, from_wide, last_error, run, wide};

/// Load and speed are averages between two readings this far apart.
const BETWEEN: Duration = Duration::from_millis(500);

/// Takes half a second longer than the counters need, or less when the limit is short.
pub fn throttle(limits: Limits) -> Answer<ThrottleFacts> {
    run("throttle", limits, |budget| {
        read_throttle(budget).map_or_else(Into::into, Answer::Data)
    })
}

fn read_throttle(budget: Budget) -> Result<ThrottleFacts, Refusal> {
    let mut query = Query::open()?;
    let processor = |name| format!(r"\Processor Information(_Total)\{name}");
    let zone = |name| format!(r"\Thermal Zone Information(*)\{name}");
    let load = query.add(&processor("% Processor Time"));
    let clock = query.add(&processor("% Processor Performance"));
    let limit = query.add(&processor("% Performance Limit"));
    let flags = query.add(&processor("Performance Limit Flags"));
    let kelvin = query.add(&zone("Temperature"));
    let passive = query.add(&zone("% Passive Limit"));
    let reasons = query.add(&zone("Throttle Reasons"));

    query.collect()?;
    thread::sleep(BETWEEN.min(budget.left() / 2));
    query.collect()?;

    let one = |counter: Result<Counter, Refusal>| -> Answer<u32> {
        counter
            .and_then(|counter| counter.values())
            .and_then(|values| {
                values
                    .first()
                    .map(|(_, value)| *value)
                    .ok_or(Refusal::Unsupported)
            })
            .into()
    };
    let all = |counter: Result<Counter, Refusal>| counter.and_then(|counter| counter.values());
    Ok(ThrottleFacts {
        power: read_power().into(),
        mode: read_mode(budget).into(),
        load_percent: one(load),
        clock_percent: one(clock),
        limit_percent: one(limit),
        limit_flags: one(flags),
        zones: join_zones(all(kelvin), all(passive), all(reasons), budget.items),
    })
}

fn read_power() -> Result<PowerSource, Refusal> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: the struct is ours to fill.
    if unsafe { GetSystemPowerStatus(&raw mut status) } == 0 {
        return Err(last_error("GetSystemPowerStatus"));
    }
    Ok(PowerSource {
        // 255 means unknown.
        mains: match status.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        battery_saver: status.SystemStatusFlag == 1,
    })
}

/// Hands the mode over. Called once at registration and again if the mode changes meanwhile.
unsafe extern "system" fn on_mode(mode: EFFECTIVE_POWER_MODE, context: *const c_void) {
    // SAFETY: `context` is the sender of `read_mode`, which outlives the registration.
    let send = unsafe { &*context.cast::<Sender<i32>>() };
    let _ = send.send(mode);
}

/// The documented way to the mode is to subscribe to it: Windows tells the current one at once.
fn read_mode(budget: Budget) -> Result<PowerMode, Refusal> {
    let (send, modes) = channel::<i32>();
    let mut registration = ptr::null_mut();
    // SAFETY: `send` lives until after the registration ends below.
    let result = unsafe {
        PowerRegisterForEffectivePowerModeNotifications(
            EFFECTIVE_POWER_MODE_V1,
            Some(on_mode),
            (&raw const send).cast(),
            &raw mut registration,
        )
    };
    if result != 0 {
        return Err(Refusal::from_hresult(
            "PowerRegisterForEffectivePowerModeNotifications",
            result,
        ));
    }
    let mode = modes.recv_timeout(budget.left());
    // SAFETY: registered above and ended once. The call waits for a callback under way.
    unsafe { PowerUnregisterFromEffectivePowerModeNotifications(registration) };
    mode.map(PowerMode::from_number)
        .map_err(|_| Refusal::Timeout)
}

struct Query(PDH_HQUERY);

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: opened below and closed once, here. Its counters go with it.
        unsafe { PdhCloseQuery(self.0) };
    }
}

struct Counter(PDH_HCOUNTER);

fn check_counter(call: &str, code: u32) -> Result<(), Refusal> {
    match code {
        PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA => Ok(()),
        PDH_ACCESS_DENIED => Err(Refusal::AccessDenied),
        // A virtual machine has no thermal zones; an old Windows lacks some counters.
        PDH_CSTATUS_NO_OBJECT | PDH_CSTATUS_NO_COUNTER | PDH_CSTATUS_NO_INSTANCE | PDH_NO_DATA => {
            Err(Refusal::Unsupported)
        }
        _ => Err(Refusal::Failed(format!("{call}: PDH error {code:#010x}"))),
    }
}

impl Query {
    fn open() -> Result<Self, Refusal> {
        let mut query = ptr::null_mut();
        // SAFETY: no source means live data; `query` is ours.
        let code = unsafe { PdhOpenQueryW(ptr::null(), 0, &raw mut query) };
        check_counter("PdhOpenQuery", code)?;
        Ok(Self(query))
    }

    fn add(&mut self, path: &str) -> Result<Counter, Refusal> {
        let path = wide(path);
        let mut counter = ptr::null_mut();
        // SAFETY: the query is open and the path zero-terminated. English names work on every
        // Windows language.
        let code = unsafe { PdhAddEnglishCounterW(self.0, path.as_ptr(), 0, &raw mut counter) };
        check_counter("PdhAddEnglishCounter", code)?;
        Ok(Counter(counter))
    }

    fn collect(&mut self) -> Result<(), Refusal> {
        // SAFETY: the query is open.
        check_counter("PdhCollectQueryData", unsafe {
            PdhCollectQueryData(self.0)
        })
    }
}

impl Counter {
    /// The value of each instance. Call it while the query is open.
    fn values(&self) -> Result<Vec<(String, u32)>, Refusal> {
        let (mut size, mut count) = (0, 0);
        // The items hold pointers, hence u64.
        let mut buffer: Vec<u64> = Vec::new();
        loop {
            // SAFETY: `size` is within the buffer; at 0 the call only tells the size.
            let code = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.0,
                    PDH_FMT_LONG,
                    &raw mut size,
                    &raw mut count,
                    if size == 0 {
                        ptr::null_mut()
                    } else {
                        buffer.as_mut_ptr().cast()
                    },
                )
            };
            if code == PDH_MORE_DATA {
                buffer = vec![0; (size as usize).div_ceil(8)];
                continue;
            }
            check_counter("PdhGetFormattedCounterArray", code)?;
            break;
        }
        // SAFETY: Windows wrote `count` items at the start of the buffer. Their names lie behind
        // them, and the buffer lives to the end of this function.
        let items: &[PDH_FMT_COUNTERVALUE_ITEM_W] =
            unsafe { slice::from_raw_parts(buffer.as_ptr().cast(), count as usize) };
        let mut values = Vec::new();
        for item in items {
            if matches!(
                item.FmtValue.CStatus,
                PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
            ) {
                // SAFETY: PDH_FMT_LONG fills longValue.
                let value = unsafe { item.FmtValue.Anonymous.longValue };
                // SAFETY: as above.
                let name = unsafe { from_wide(item.szName) };
                values.push((name, u32::try_from(value).unwrap_or(0)));
            }
        }
        Ok(values)
    }
}
