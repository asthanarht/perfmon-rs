//! The only module that talks to PDH. Callers see owned strings and `f64`s.

mod binary_log;

pub use binary_log::BinaryLog;

use std::{
    collections::HashMap,
    ptr,
    sync::{PoisonError, RwLock, RwLockReadGuard},
};

use windows::{
    Win32::System::Performance::*,
    core::{HSTRING, PCWSTR, PWSTR},
};

use crate::path::CounterPath;

const SUCCESS: u32 = 0;
/// Lets per-process percentages exceed 100 on multi-core machines.
const NO_CAP_100: u32 = 0x8000;
/// Lists can grow between the sizing call and the fetch, so retry a few times.
const MAX_RESIZE_ATTEMPTS: usize = 8;

/// Rescanning closes handles that PDH shares between all queries in the
/// process, and a collection caught by that fails with an invalid handle.
/// Rescans take this for writing; calls that read counter data, for reading.
static RESCAN: RwLock<()> = RwLock::new(());

fn no_rescan() -> RwLockReadGuard<'static, ()> {
    RESCAN.read().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{operation} failed: {} (0x{code:08X})", describe_status(*.code))]
pub struct PdhError {
    pub operation: &'static str,
    pub code: u32,
}

fn describe_status(code: u32) -> &'static str {
    match code {
        PDH_CSTATUS_NO_OBJECT => "the performance object does not exist",
        PDH_CSTATUS_NO_COUNTER => "the counter does not exist",
        PDH_CSTATUS_NO_INSTANCE => "the instance does not exist",
        PDH_CSTATUS_NO_MACHINE => "the computer could not be reached",
        PDH_CSTATUS_BAD_COUNTERNAME => "the counter path is malformed",
        PDH_NO_DATA => "no data is available",
        PDH_ACCESS_DENIED => "access denied",
        PDH_INVALID_DATA | PDH_CSTATUS_INVALID_DATA => "the counter data is not valid",
        PDH_FILE_NOT_FOUND => "the file does not exist",
        PDH_LOG_FILE_OPEN_ERROR => "the file could not be opened",
        PDH_INVALID_ARGUMENT | PDH_LOG_TYPE_NOT_FOUND | PDH_UNABLE_READ_LOG_HEADER => {
            "the file is not a performance log"
        }
        _ => "PDH error",
    }
}

fn check(operation: &'static str, code: u32) -> Result<(), PdhError> {
    if code == SUCCESS {
        Ok(())
    } else {
        Err(PdhError { operation, code })
    }
}

/// Windows credits idle time in lumps, so over a short interval it can exceed
/// the elapsed time. For an inverse counter that means "not busy", not "no data".
fn is_negative(code: u32) -> bool {
    matches!(
        code,
        PDH_CALC_NEGATIVE_DENOMINATOR | PDH_CALC_NEGATIVE_VALUE
    )
}

fn is_transient(code: u32) -> bool {
    matches!(
        code,
        PDH_INVALID_DATA
            | PDH_CSTATUS_INVALID_DATA
            | PDH_NO_DATA
            | PDH_CSTATUS_NO_INSTANCE
            | PDH_CALC_NEGATIVE_DENOMINATOR
            | PDH_CALC_NEGATIVE_TIMEBASE
            | PDH_CALC_NEGATIVE_VALUE
    )
}

/// Splits a double-NUL-terminated `MULTI_SZ` buffer.
fn split_multi_sz(buffer: &[u16]) -> Vec<String> {
    buffer
        .split(|c| *c == 0)
        .take_while(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn pwstr(buffer: &mut [u16]) -> Option<PWSTR> {
    (!buffer.is_empty()).then_some(PWSTR(buffer.as_mut_ptr()))
}

/// Lists every performance object on this machine. `refresh` rescans
/// providers, which can take seconds.
pub fn enum_objects(refresh: bool) -> Result<Vec<String>, PdhError> {
    const OP: &str = "PdhEnumObjectsW";
    let mut len = 0u32;
    let mut buffer = Vec::new();
    for attempt in 0..MAX_RESIZE_ATTEMPTS {
        let rescan = refresh && attempt == 0;
        let _exclusive = rescan.then(|| RESCAN.write().unwrap_or_else(PoisonError::into_inner));
        let _shared = (!rescan).then(no_rescan);
        // SAFETY: `buffer` is either absent with `len` 0 or holds exactly
        // `len` writable UTF-16 units; null names select the local machine.
        let code = unsafe {
            PdhEnumObjectsW(
                PCWSTR::null(),
                PCWSTR::null(),
                pwstr(&mut buffer),
                &mut len,
                PERF_DETAIL_WIZARD,
                rescan,
            )
        };
        match code {
            PDH_MORE_DATA => buffer.resize(len as usize, 0),
            SUCCESS if buffer.is_empty() && len > 0 => buffer.resize(len as usize, 0),
            _ => {
                check(OP, code)?;
                let mut names = split_multi_sz(&buffer);
                names.sort_by_key(|n| n.to_lowercase());
                names.dedup();
                return Ok(names);
            }
        }
    }
    Err(PdhError {
        operation: OP,
        code: PDH_MORE_DATA,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectItems {
    pub counters: Vec<String>,
    pub instances: Vec<String>,
}

/// Lists the counters and current instances of one object.
pub fn enum_object_items(object: &str) -> Result<ObjectItems, PdhError> {
    const OP: &str = "PdhEnumObjectItemsW";
    let name = HSTRING::from(object);
    let (mut counter_len, mut instance_len) = (0u32, 0u32);
    let (mut counters, mut instances) = (Vec::new(), Vec::new());
    let _shared = no_rescan();
    for _ in 0..MAX_RESIZE_ATTEMPTS {
        // SAFETY: each buffer is absent with length 0 or has exactly the
        // advertised number of writable units; `name` outlives the call.
        let code = unsafe {
            PdhEnumObjectItemsW(
                PCWSTR::null(),
                PCWSTR::null(),
                &name,
                pwstr(&mut counters),
                &mut counter_len,
                pwstr(&mut instances),
                &mut instance_len,
                PERF_DETAIL_WIZARD,
                0,
            )
        };
        let needs_buffer = code == SUCCESS && counters.is_empty() && counter_len > 0;
        if code == PDH_MORE_DATA || needs_buffer {
            counters.resize(counter_len as usize, 0);
            instances.resize(instance_len as usize, 0);
            continue;
        }
        check(OP, code)?;
        let mut items = ObjectItems {
            counters: split_multi_sz(&counters),
            instances: split_multi_sz(&instances),
        };
        items.counters.sort_by_key(|n| n.to_lowercase());
        items.counters.dedup();
        number_duplicates(&mut items.instances);
        items.instances.sort_by_key(|n| n.to_lowercase());
        return Ok(items);
    }
    Err(PdhError {
        operation: OP,
        code: PDH_MORE_DATA,
    })
}

/// PDH lists same-named instances (several `svchost`s) without the `#n`
/// suffix that is needed to address them.
fn number_duplicates(names: &mut [String]) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for name in names {
        let count = seen.entry(name.clone()).or_default();
        if *count > 0 {
            *name = format!("{name}#{count}");
        }
        *count += 1;
    }
}

struct QueryHandle(PDH_HQUERY);

impl Drop for QueryHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from PdhOpenQueryW and is closed only here.
        unsafe { PdhCloseQuery(self.0) };
    }
}

struct CounterHandle(PDH_HCOUNTER);

struct Counter {
    handle: CounterHandle,
    /// Measures busy time as "not idle" (`% Processor Time`, for example).
    inverse: bool,
}

impl Drop for CounterHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from PdhAdd*CounterW, is removed only here,
        // and `PdhQuery` drops its counters before closing the query.
        unsafe { PdhRemoveCounter(self.0) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CounterId(u64);

/// An open PDH query and the counters attached to it.
pub struct PdhQuery {
    // Declared before `handle` so counters are removed before the query closes.
    counters: HashMap<CounterId, Counter>,
    handle: QueryHandle,
    next_id: u64,
}

impl PdhQuery {
    pub fn open() -> Result<Self, PdhError> {
        let mut handle = PDH_HQUERY(ptr::null_mut());
        // SAFETY: a null data source selects live data; `handle` is writable.
        let code = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) };
        check("PdhOpenQueryW", code)?;
        Ok(Self {
            counters: HashMap::new(),
            handle: QueryHandle(handle),
            next_id: 0,
        })
    }

    /// Adds a counter, trying locale-neutral English names first and then
    /// localized names as returned by enumeration.
    pub fn add(&mut self, path: &CounterPath) -> Result<CounterId, PdhError> {
        let text = HSTRING::from(path.to_string());
        let mut handle = PDH_HCOUNTER(ptr::null_mut());
        let _shared = no_rescan();
        // SAFETY: the query handle is live, `text` is NUL-terminated and
        // outlives both calls, and `handle` is writable.
        let english = unsafe { PdhAddEnglishCounterW(self.handle.0, &text, 0, &mut handle) };
        if english != SUCCESS {
            // SAFETY: as above.
            let localized = unsafe { PdhAddCounterW(self.handle.0, &text, 0, &mut handle) };
            if localized != SUCCESS {
                return check("PdhAddEnglishCounterW", english).map(|()| unreachable!());
            }
        }
        Ok(self.adopt(handle))
    }

    /// Takes over a counter that was just added to this query.
    fn adopt(&mut self, handle: PDH_HCOUNTER) -> CounterId {
        let id = CounterId(self.next_id);
        self.next_id += 1;
        let handle = CounterHandle(handle);
        let inverse = counter_info(handle.0).is_ok_and(|i| i.kind & PERF_INVERSE_COUNTER != 0);
        self.counters.insert(id, Counter { handle, inverse });
        id
    }

    pub fn remove(&mut self, id: CounterId) {
        self.counters.remove(&id);
    }

    pub fn is_empty(&self) -> bool {
        self.counters.is_empty()
    }

    /// Takes one raw sample of every counter. Rate counters need two.
    pub fn collect(&mut self) -> Result<(), PdhError> {
        let _shared = no_rescan();
        // SAFETY: the query handle is live for the lifetime of `self`.
        let code = unsafe { PdhCollectQueryData(self.handle.0) };
        if is_transient(code) {
            return Ok(());
        }
        check("PdhCollectQueryData", code)
    }

    fn counter(&self, id: CounterId, operation: &'static str) -> Result<&Counter, PdhError> {
        let invalid = PdhError {
            operation,
            code: PDH_INVALID_HANDLE,
        };
        self.counters.get(&id).ok_or(invalid)
    }

    /// Formats the latest sample. `Ok(None)` means no value is available yet.
    pub fn value(&self, id: CounterId) -> Result<Option<f64>, PdhError> {
        const OP: &str = "PdhGetFormattedCounterValue";
        let counter = self.counter(id, OP)?;
        let mut value = PDH_FMT_COUNTERVALUE::default();
        let format = PDH_FMT(PDH_FMT_DOUBLE.0 | NO_CAP_100);
        // SAFETY: `counter` is live and `value` is writable.
        let code =
            unsafe { PdhGetFormattedCounterValue(counter.handle.0, format, None, &mut value) };
        if counter.inverse && is_negative(code) {
            return Ok(Some(0.0));
        }
        if is_transient(code) {
            return Ok(None);
        }
        check(OP, code)?;
        Ok(read_double(&value, counter.inverse))
    }

    /// Formats every instance matched by a wildcard counter.
    pub fn values(&self, id: CounterId) -> Result<Vec<(String, Option<f64>)>, PdhError> {
        const OP: &str = "PdhGetFormattedCounterArrayW";
        type Item = PDH_FMT_COUNTERVALUE_ITEM_W;
        let counter = self.counter(id, OP)?;
        let format = PDH_FMT(PDH_FMT_DOUBLE.0 | NO_CAP_100);
        let (mut bytes, mut count) = (0u32, 0u32);
        // `Item` elements give the alignment PDH expects; PDH stores the
        // names after the items, inside the same allocation.
        let mut buffer: Vec<Item> = Vec::new();
        for _ in 0..MAX_RESIZE_ATTEMPTS {
            let target = (!buffer.is_empty()).then_some(buffer.as_mut_ptr());
            // SAFETY: `target` is absent with `bytes` 0, or points to an
            // allocation of at least `bytes` bytes.
            let code = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter.handle.0,
                    format,
                    &mut bytes,
                    &mut count,
                    target,
                )
            };
            if code == PDH_MORE_DATA {
                let len = (bytes as usize).div_ceil(size_of::<Item>());
                buffer.resize(len, Item::default());
                bytes = (len * size_of::<Item>()) as u32;
                continue;
            }
            if is_transient(code) || (code == SUCCESS && buffer.is_empty()) {
                return Ok(Vec::new());
            }
            check(OP, code)?;
            let items = &buffer[..(count as usize).min(buffer.len())];
            let mut names: Vec<String> = items
                .iter()
                // SAFETY: PDH set each name to a NUL-terminated string within
                // `buffer`, which is still alive and unmodified.
                .map(|item| unsafe { item.szName.to_string() }.unwrap_or_default())
                .collect();
            number_duplicates(&mut names);
            return Ok(names
                .into_iter()
                .zip(
                    items
                        .iter()
                        .map(|item| read_double(&item.FmtValue, counter.inverse)),
                )
                .collect());
        }
        Err(PdhError {
            operation: OP,
            code: PDH_MORE_DATA,
        })
    }

    /// Returns the provider's explanation of a counter.
    pub fn description(&self, id: CounterId) -> Result<String, PdhError> {
        let counter = self.counter(id, "PdhGetCounterInfoW")?;
        Ok(counter_info(counter.handle.0)?.description)
    }
}

struct CounterDetails {
    kind: u32,
    description: String,
}

fn counter_info(counter: PDH_HCOUNTER) -> Result<CounterDetails, PdhError> {
    const OP: &str = "PdhGetCounterInfoW";
    let mut bytes = 0u32;
    // u64 elements satisfy PDH_COUNTER_INFO_W's pointer alignment.
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..MAX_RESIZE_ATTEMPTS {
        let target = (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast());
        // SAFETY: callers pass a live counter; `target` is absent with `bytes`
        // 0, or points to an aligned allocation of at least `bytes` bytes.
        let code = unsafe { PdhGetCounterInfoW(counter, true, &mut bytes, target) };
        if code == PDH_MORE_DATA || (code == SUCCESS && buffer.is_empty()) {
            let needed = (bytes as usize).max(size_of::<PDH_COUNTER_INFO_W>());
            buffer.resize(needed.div_ceil(8), 0);
            bytes = (buffer.len() * 8) as u32;
            continue;
        }
        check(OP, code)?;
        // SAFETY: on success PDH initialised a PDH_COUNTER_INFO_W at the
        // start of the buffer, which is large enough and aligned.
        let info = unsafe { &*buffer.as_ptr().cast::<PDH_COUNTER_INFO_W>() };
        let description = if info.szExplainText.is_null() {
            String::new()
        } else {
            // SAFETY: non-null explain text is NUL-terminated inside `buffer`.
            unsafe { info.szExplainText.to_string() }.unwrap_or_default()
        };
        return Ok(CounterDetails {
            kind: info.dwType,
            description: description.trim().to_owned(),
        });
    }
    Err(PdhError {
        operation: OP,
        code: PDH_MORE_DATA,
    })
}
fn read_double(value: &PDH_FMT_COUNTERVALUE, inverse: bool) -> Option<f64> {
    if inverse && is_negative(value.CStatus) {
        return Some(0.0);
    }
    if !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
        return None;
    }
    // SAFETY: values are only requested as PDH_FMT_DOUBLE, and a valid status
    // means that union member was written.
    let double = unsafe { value.Anonymous.doubleValue };
    double.is_finite().then_some(double)
}

#[cfg(test)]
mod tests {
    use std::{thread::sleep, time::Duration};

    use super::*;

    fn path(text: &str) -> CounterPath {
        text.parse().unwrap()
    }

    #[test]
    fn enumerates_objects_and_items() {
        let objects = enum_objects(true).unwrap();
        println!("{} objects", objects.len());
        assert!(objects.iter().any(|o| o == "Processor"));
        assert!(objects.iter().any(|o| o == "Memory"));
        let cpu = enum_object_items("Processor").unwrap();
        assert!(cpu.counters.iter().any(|c| c == "% Processor Time"));
        assert!(cpu.instances.iter().any(|i| i == "_Total"));
        assert!(enum_object_items("Memory").unwrap().instances.is_empty());
        assert!(enum_object_items("No Such Object").is_err());
    }

    #[test]
    fn rate_counter_needs_two_samples() {
        let mut query = PdhQuery::open().unwrap();
        let id = query
            .add(&path(r"\Processor(_Total)\% Processor Time"))
            .unwrap();
        query.collect().unwrap();
        assert_eq!(query.value(id).unwrap(), None);
        sleep(Duration::from_millis(500));
        query.collect().unwrap();
        let value = query
            .value(id)
            .unwrap()
            .expect("second sample yields a value");
        println!("CPU {value:.2}%");
        assert!((0.0..=100.5).contains(&value), "{value}");
    }

    #[test]
    fn rescanning_does_not_disturb_a_query() {
        let mut query = PdhQuery::open().unwrap();
        let id = query.add(&path(r"\Memory\Available MBytes")).unwrap();
        std::thread::scope(|scope| {
            let rescans = scope.spawn(|| (0..15).for_each(|_| drop(enum_objects(true).unwrap())));
            while !rescans.is_finished() {
                query.collect().unwrap();
                assert!(query.value(id).unwrap().is_some());
            }
        });
    }

    #[test]
    fn counters_change_while_query_is_active() {
        let mut query = PdhQuery::open().unwrap();
        let cpu = query.add(&path(r"\Processor(*)\% Processor Time")).unwrap();
        query.collect().unwrap();
        let memory = query.add(&path(r"\Memory\Available MBytes")).unwrap();
        sleep(Duration::from_millis(300));
        query.collect().unwrap();
        let cores = query.values(cpu).unwrap();
        assert!(
            cores
                .iter()
                .any(|(name, v)| name == "_Total" && v.is_some())
        );
        assert!(cores.len() > 1);
        assert!(query.value(memory).unwrap().unwrap() > 0.0);
        assert!(!query.description(memory).unwrap().is_empty());
        query.remove(cpu);
        query.collect().unwrap();
        assert!(query.value(cpu).is_err());
        assert!(query.value(memory).unwrap().is_some());
        let error = query.add(&path(r"\Nope\Nada")).unwrap_err();
        assert_eq!(error.code, PDH_CSTATUS_NO_OBJECT);
    }

    #[test]
    fn excess_idle_time_reads_as_zero_only_for_inverse_counters() {
        let value = PDH_FMT_COUNTERVALUE {
            CStatus: PDH_CALC_NEGATIVE_DENOMINATOR,
            ..Default::default()
        };
        assert_eq!(read_double(&value, true), Some(0.0));
        assert_eq!(read_double(&value, false), None);
        let mut query = PdhQuery::open().unwrap();
        let cpu = query
            .add(&path(r"\Processor(_Total)\% Processor Time"))
            .unwrap();
        let memory = query.add(&path(r"\Memory\Available MBytes")).unwrap();
        assert!(query.counters[&cpu].inverse);
        assert!(!query.counters[&memory].inverse);
    }

    #[test]
    fn duplicate_instances_get_pdh_suffixes() {
        let mut names = ["a", "b", "a", "a"].map(String::from);
        number_duplicates(&mut names);
        assert_eq!(names, ["a", "b", "a#1", "a#2"]);
    }
}
