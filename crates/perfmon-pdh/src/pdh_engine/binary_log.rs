//! Reads the binary logs (`.blg`) of Windows Performance Monitor.

use std::{collections::HashSet, path::Path};

use super::*;

struct LogHandle(PDH_HLOG);

impl Drop for LogHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from PdhBindInputDataSourceW and is closed
        // only here, after the query that reads from it.
        unsafe { PdhCloseLog(self.0, 0) };
    }
}

/// A binary log, read from its first record to its last.
pub struct BinaryLog {
    // Declared before `_source` so that the query closes first.
    query: PdhQuery,
    counters: Vec<(CounterPath, CounterId)>,
    _source: LogHandle,
}

pub struct Record {
    /// Seconds since 1970 by the clock on the wall where it was recorded.
    pub local_time: f64,
    /// One for each of [`BinaryLog::counters`].
    pub values: Vec<Option<f64>>,
}

impl BinaryLog {
    pub fn open(path: &Path) -> Result<Self, PdhError> {
        // An empty name ends the list of files.
        let mut names = path.as_os_str().to_owned();
        names.push("\0");
        let names = HSTRING::from(names.as_os_str());
        let mut source = PDH_HLOG::default();
        // SAFETY: `names` is a doubly terminated list that outlives the call,
        // and `source` is writable.
        let code = unsafe { PdhBindInputDataSourceW(&mut source, &names) };
        check("PdhBindInputDataSourceW", code)?;
        let source = LogHandle(source);

        let mut handle = PDH_HQUERY(ptr::null_mut());
        // SAFETY: `source` is live, and `handle` is writable.
        let code = unsafe { PdhOpenQueryH(Some(source.0), 0, &mut handle) };
        check("PdhOpenQueryH", code)?;
        let mut query = PdhQuery {
            counters: HashMap::new(),
            handle: QueryHandle(handle),
            next_id: 0,
        };
        let mut counters = Vec::new();
        for text in list_paths(&source)? {
            // A log can list counters that it holds no data for.
            if let Ok(path) = text.parse()
                && let Ok(id) = query.add_logged(&text)
            {
                counters.push((path, id));
            }
        }
        Ok(Self {
            query,
            counters,
            _source: source,
        })
    }

    pub fn counters(&self) -> impl Iterator<Item = &CounterPath> {
        self.counters.iter().map(|(path, _)| path)
    }

    /// Reads the next record, or `None` at the end of the log.
    pub fn next_record(&mut self) -> Result<Option<Record>, PdhError> {
        let mut time = 0i64;
        // SAFETY: the query is live and `time` is writable.
        let code = unsafe { PdhCollectQueryDataWithTime(self.query.handle.0, &mut time) };
        if matches!(code, PDH_NO_MORE_DATA | PDH_END_OF_LOG_FILE) {
            return Ok(None);
        }
        check("PdhCollectQueryDataWithTime", code)?;
        let value = |(_, id): &(_, CounterId)| self.query.value(*id).ok().flatten();
        Ok(Some(Record {
            local_time: file_time_to_unix(time),
            values: self.counters.iter().map(value).collect(),
        }))
    }
}

/// Converts 100 ns steps since 1601 to seconds since 1970.
fn file_time_to_unix(time: i64) -> f64 {
    const EPOCHS_APART: i64 = 11_644_473_600;
    let seconds = time.div_euclid(10_000_000) - EPOCHS_APART;
    seconds as f64 + time.rem_euclid(10_000_000) as f64 / 1e7
}

/// Lists every counter in a log, with and without instances.
fn list_paths(source: &LogHandle) -> Result<Vec<String>, PdhError> {
    let mut paths = expand(source, r"\*(*)\*")?;
    paths.extend(expand(source, r"\*\*")?);
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.to_lowercase()));
    Ok(paths)
}

fn expand(source: &LogHandle, pattern: &str) -> Result<Vec<String>, PdhError> {
    const OP: &str = "PdhExpandWildCardPathHW";
    let pattern = HSTRING::from(pattern);
    let mut len = 0u32;
    let mut buffer = Vec::new();
    for _ in 0..MAX_RESIZE_ATTEMPTS {
        let target = pwstr(&mut buffer);
        // SAFETY: `source` is live, `pattern` outlives the call, and `buffer`
        // is either absent with `len` 0 or holds `len` writable units.
        let code =
            unsafe { PdhExpandWildCardPathHW(Some(source.0), &pattern, target, &mut len, 0) };
        match code {
            PDH_MORE_DATA => buffer.resize(len as usize, 0),
            SUCCESS => return Ok(split_multi_sz(&buffer)),
            // Nothing matches. A log that has only counters with instances, or
            // only counters without, calls the other pattern an invalid path.
            PDH_CSTATUS_NO_OBJECT
            | PDH_CSTATUS_NO_COUNTER
            | PDH_CSTATUS_NO_INSTANCE
            | PDH_INVALID_PATH => return Ok(Vec::new()),
            _ => check(OP, code)?,
        }
    }
    Err(PdhError {
        operation: OP,
        code: PDH_MORE_DATA,
    })
}

impl PdhQuery {
    /// Adds a counter by the name it has in a log.
    fn add_logged(&mut self, path: &str) -> Result<CounterId, PdhError> {
        let text = HSTRING::from(path);
        let mut handle = PDH_HCOUNTER(ptr::null_mut());
        // SAFETY: the query handle is live, `text` outlives the call, and
        // `handle` is writable.
        let code = unsafe { PdhAddCounterW(self.handle.0, &text, 0, &mut handle) };
        check("PdhAddCounterW", code)?;
        Ok(self.adopt(handle))
    }
}
