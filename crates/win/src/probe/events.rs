//! Event logs, newest record first.

use std::{collections::HashMap, ptr, slice};

use mend_core::probe::{
    Answer, Limits, LogEvent, Refusal,
    events::{Channel, hardware_query, level_query, unix_ms},
    utf16_text,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_EVT_MAX_INSERTS_REACHED, ERROR_EVT_UNRESOLVED_PARAMETER_INSERT,
        ERROR_EVT_UNRESOLVED_VALUE_INSERT, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS,
    },
    System::EventLog::{
        EVT_HANDLE, EVT_VARIANT, EvtClose, EvtCreateRenderContext, EvtFormatMessage,
        EvtFormatMessageEvent, EvtNext, EvtOpenPublisherMetadata, EvtQuery, EvtQueryChannelPath,
        EvtQueryReverseDirection, EvtRender, EvtRenderContextSystem, EvtRenderContextUser,
        EvtRenderEventValues, EvtSystemEventID, EvtSystemLevel, EvtSystemProviderName,
        EvtSystemTimeCreated, EvtVarTypeByte, EvtVarTypeFileTime, EvtVarTypeInt32,
        EvtVarTypeString, EvtVarTypeUInt16, EvtVarTypeUInt32,
    },
};

use super::{Budget, from_wide, last_code, last_error, run, wide};

/// Longest message kept, in characters. A cut one makes the answer `Partial`.
const LONGEST_MESSAGE: usize = 4096;
/// Longest message read, in UTF-16 units.
const LARGEST_TEXT: u32 = 1 << 20;

/// Records of the given levels, `DEFAULT_LEVELS` for critical and error.
pub fn by_level(limits: Limits, channel: Channel, levels: &[u8]) -> Answer<Vec<LogEvent>> {
    match level_query(levels) {
        Some(query) => search(limits, channel.name(), query),
        None => Answer::Failed("no level to look for".into()),
    }
}

/// What the PC logged about failing hardware and a hung display driver, at any level.
pub fn hardware(limits: Limits) -> Answer<Vec<LogEvent>> {
    search(limits, Channel::System.name(), hardware_query())
}

/// Any log and any `XPath` query. For the program's own use: neither may come from a user, a model
/// or another process.
pub fn search(limits: Limits, channel: &'static str, query: String) -> Answer<Vec<LogEvent>> {
    let source = format!("log {channel} {query}");
    run(source, limits, move |budget| {
        read(channel, &query, budget).unwrap_or_else(Into::into)
    })
}

struct Handle(EVT_HANDLE);

impl Handle {
    fn new(call: &str, raw: EVT_HANDLE) -> Result<Self, Refusal> {
        if raw == 0 {
            Err(last_error(call))
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: made by the event log API and closed once, here.
        unsafe { EvtClose(self.0) };
    }
}

struct Reader {
    system: Handle,
    user: Handle,
    /// `None` for a provider whose texts are not on this PC.
    providers: HashMap<String, Option<Handle>>,
    values: Vec<u64>,
    text: Vec<u16>,
}

fn read(channel: &str, query: &str, budget: Budget) -> Result<Answer<Vec<LogEvent>>, Refusal> {
    let (channel, query) = (wide(channel), wide(query));
    // SAFETY: both strings are zero-terminated; no session means this PC.
    let results = Handle::new("EvtQuery", unsafe {
        EvtQuery(
            0,
            channel.as_ptr(),
            query.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        )
    })?;
    // SAFETY: no paths are given, so the pointer may be null.
    let context = |flags| unsafe { EvtCreateRenderContext(0, ptr::null(), flags) };
    let mut reader = Reader {
        system: Handle::new("EvtCreateRenderContext", context(EvtRenderContextSystem))?,
        user: Handle::new("EvtCreateRenderContext", context(EvtRenderContextUser))?,
        providers: HashMap::new(),
        values: vec![0; 256],
        text: vec![0; LONGEST_MESSAGE],
    };
    let (mut events, mut cut, mut refused) = (Vec::new(), false, None);
    loop {
        let left = u32::try_from(budget.left().as_millis()).unwrap_or(u32::MAX);
        let (mut raw, mut count) = (0, 0);
        // SAFETY: room for one handle, as said.
        let done = unsafe { EvtNext(results.0, 1, &raw mut raw, left, 0, &raw mut count) };
        if done == 0 {
            let code = last_code();
            if code == ERROR_NO_MORE_ITEMS {
                return match refused {
                    Some(refusal) if events.is_empty() => Err(refusal),
                    _ => Ok(Answer::list(events, cut)),
                };
            }
            // Time ran out, or the log was cleared under way: what is here is still true.
            return if events.is_empty() {
                Err(Refusal::from_win32("EvtNext", code))
            } else {
                Ok(Answer::Partial(events))
            };
        }
        let record = Handle(raw);
        if events.len() == budget.items {
            return Ok(Answer::Partial(events));
        }
        match reader.event(&record) {
            Ok((event, whole)) => {
                cut |= !whole;
                events.push(event);
            }
            // One damaged record must not hide the others.
            Err(refusal) => {
                cut = true;
                refused.get_or_insert(refusal);
            }
        }
        if left == 0 {
            return Ok(Answer::Partial(events));
        }
    }
}

impl Reader {
    /// The record, and whether its message fitted.
    fn event(&mut self, record: &Handle) -> Result<(LogEvent, bool), Refusal> {
        let context = self.system.0;
        let values = render(context, record, &mut self.values)?;
        let mut event = LogEvent {
            provider: text(values, EvtSystemProviderName).unwrap_or_default(),
            // SAFETY: the type says which field is set.
            id: at(values, EvtSystemEventID, EvtVarTypeUInt16)
                .map_or(0, |value| unsafe { value.Anonymous.UInt16Val }),
            // SAFETY: as above.
            level: at(values, EvtSystemLevel, EvtVarTypeByte)
                .map_or(0, |value| unsafe { value.Anonymous.ByteVal }),
            unix_ms: time(values, EvtSystemTimeCreated).map_or(0, unix_ms),
            message: String::new(),
        };
        let (message, whole) = match self.message(&event.provider, record) {
            Some(found) => found,
            None => self.inserts(record)?,
        };
        event.message = message;
        Ok((event, whole))
    }

    /// The text Event Viewer shows, in the language of Windows.
    fn message(&mut self, provider: &str, record: &Handle) -> Option<(String, bool)> {
        let metadata = self
            .providers
            .entry(provider.into())
            .or_insert_with(|| {
                let name = wide(provider);
                // SAFETY: the name is zero-terminated; no session and no file mean this PC.
                let raw = unsafe { EvtOpenPublisherMetadata(0, name.as_ptr(), ptr::null(), 0, 0) };
                Handle::new("EvtOpenPublisherMetadata", raw).ok()
            })
            .as_ref()?
            .0;
        loop {
            let size = u32::try_from(self.text.len()).unwrap_or(u32::MAX);
            let mut used = 0;
            // The buffer still holds the text of the record before.
            self.text.fill(0);
            // SAFETY: `size` is the length of the buffer; no values are passed.
            let done = unsafe {
                EvtFormatMessage(
                    metadata,
                    record.0,
                    0,
                    0,
                    ptr::null(),
                    EvtFormatMessageEvent,
                    size,
                    self.text.as_mut_ptr(),
                    &raw mut used,
                )
            };
            let code = if done == 0 { last_code() } else { 0 };
            match code {
                // After the last three Windows leaves the text with a gap in it, or none at all.
                0
                | ERROR_EVT_UNRESOLVED_VALUE_INSERT
                | ERROR_EVT_UNRESOLVED_PARAMETER_INSERT
                | ERROR_EVT_MAX_INSERTS_REACHED => break,
                // Windows fills the buffer wholly or not at all.
                ERROR_INSUFFICIENT_BUFFER if used > size && used <= LARGEST_TEXT => {
                    self.text.resize(used as usize, 0);
                }
                _ => return None,
            }
        }
        let text = utf16_text(&self.text);
        let text = text.trim();
        (!text.is_empty()).then(|| shorten(text))
    }

    /// The record's own values, for a provider without texts.
    fn inserts(&mut self, record: &Handle) -> Result<(String, bool), Refusal> {
        let context = self.user.0;
        let values = render(context, record, &mut self.values)?;
        let parts: Vec<String> = values
            .iter()
            .filter_map(value_text)
            .filter(|part| !part.trim().is_empty())
            .collect();
        Ok(shorten(&format!("(no message text) {}", parts.join("; "))))
    }
}

/// The values of a record. They point into `buffer` and live as long as it is not reused.
fn render<'a>(
    context: EVT_HANDLE,
    record: &Handle,
    buffer: &'a mut Vec<u64>,
) -> Result<&'a [EVT_VARIANT], Refusal> {
    loop {
        let size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
        let (mut used, mut count) = (0, 0);
        // SAFETY: `size` is the length of `buffer` in bytes, and u64 is aligned for the values.
        let done = unsafe {
            EvtRender(
                context,
                record.0,
                EvtRenderEventValues,
                size,
                buffer.as_mut_ptr().cast(),
                &raw mut used,
                &raw mut count,
            )
        };
        if done != 0 {
            // SAFETY: Windows wrote `count` values at the start of the buffer.
            return Ok(unsafe { slice::from_raw_parts(buffer.as_ptr().cast(), count as usize) });
        }
        let code = last_code();
        if code != ERROR_INSUFFICIENT_BUFFER || used <= size {
            return Err(Refusal::from_win32("EvtRender", code));
        }
        buffer.resize((used as usize).div_ceil(8), 0);
    }
}

/// The text at its longest allowed, and whether that is all of it.
fn shorten(text: &str) -> (String, bool) {
    match text.char_indices().nth(LONGEST_MESSAGE) {
        Some((end, _)) => (text[..end].into(), false),
        None => (text.into(), true),
    }
}

fn at(values: &[EVT_VARIANT], index: i32, kind: i32) -> Option<&EVT_VARIANT> {
    let value = values.get(usize::try_from(index).ok()?)?;
    (value.Type == kind.cast_unsigned()).then_some(value)
}

fn text(values: &[EVT_VARIANT], index: i32) -> Option<String> {
    let value = at(values, index, EvtVarTypeString)?;
    // SAFETY: the type says it is a zero-terminated string inside the rendered buffer.
    Some(unsafe { from_wide(value.Anonymous.StringVal) })
}

fn time(values: &[EVT_VARIANT], index: i32) -> Option<u64> {
    let value = at(values, index, EvtVarTypeFileTime)?;
    // SAFETY: the type says which field is set.
    Some(unsafe { value.Anonymous.FileTimeVal })
}

fn value_text(value: &EVT_VARIANT) -> Option<String> {
    let kind = value.Type.cast_signed();
    // SAFETY: the type says which field is set; a string is as in `text`.
    unsafe {
        if kind == EvtVarTypeString {
            Some(from_wide(value.Anonymous.StringVal))
        } else if kind == EvtVarTypeInt32 {
            Some(value.Anonymous.Int32Val.to_string())
        } else if kind == EvtVarTypeUInt32 {
            Some(value.Anonymous.UInt32Val.to_string())
        } else {
            None
        }
    }
}
