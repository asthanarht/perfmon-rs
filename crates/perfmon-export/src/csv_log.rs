//! The PDH CSV layout shared with `perfmon.exe`, `typeperf` and `relog`.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
};

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, Offset, TimeZone};
use perfmon_pdh::CounterPath;

use crate::log::{Builder, Log, LogError};

const SIGNATURE: &str = "(PDH-CSV 4.0)";
const TIME_FORMAT: &str = "%m/%d/%Y %H:%M:%S%.3f";

/// Writes rows as they arrive. Columns are fixed up front.
pub struct CsvRecorder<W: Write> {
    writer: csv::Writer<W>,
    offset: FixedOffset,
}

impl<W: Write> CsvRecorder<W> {
    /// `start` (Unix seconds) fixes the UTC offset for the whole file, so a
    /// daylight-saving change cannot make timestamps run backwards.
    pub fn new(out: W, start: f64, columns: &[CounterPath]) -> Result<Self, LogError> {
        let offset = DateTime::from_timestamp_millis(to_millis(start))
            .map_or(Local::now().offset().fix(), |utc| {
                Local.from_utc_datetime(&utc.naive_utc()).offset().fix()
            });
        let mut writer = csv::WriterBuilder::new()
            .quote_style(csv::QuoteStyle::Always)
            .terminator(csv::Terminator::CRLF)
            .from_writer(out);
        let bias = -offset.local_minus_utc() / 60;
        let host = host_name();
        writer.write_field(format!("{SIGNATURE} (UTC{offset})({bias})"))?;
        for path in columns {
            let mut path = path.clone();
            path.machine = path.machine.or_else(|| host.clone());
            writer.write_field(path.to_string())?;
        }
        writer.write_record(None::<&[u8]>)?;
        Ok(Self { writer, offset })
    }

    pub fn write_row(
        &mut self,
        t: f64,
        values: impl IntoIterator<Item = Option<f64>>,
    ) -> Result<(), LogError> {
        self.write_millis(to_millis(t), values)
    }

    fn write_millis(
        &mut self,
        millis: i64,
        values: impl IntoIterator<Item = Option<f64>>,
    ) -> Result<(), LogError> {
        let time = DateTime::from_timestamp_millis(millis)
            .ok_or_else(|| LogError::Format("a timestamp is out of range".into()))?
            .with_timezone(&self.offset);
        self.writer
            .write_field(time.format(TIME_FORMAT).to_string())?;
        for value in values {
            // perfmon writes a single space where there is no data.
            self.writer
                .write_field(value.map_or(" ".to_owned(), |v| v.to_string()))?;
        }
        self.writer.write_record(None::<&[u8]>)?;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), LogError> {
        Ok(self.writer.flush()?)
    }
}

fn to_millis(t: f64) -> i64 {
    (t * 1000.0).round() as i64
}

fn host_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.is_empty())
}

/// Leaves out the computer's name if it is this one.
pub(crate) fn localize(mut path: CounterPath) -> CounterPath {
    let host = host_name();
    let is_local = |m: &String| host.as_ref().is_some_and(|h| h.eq_ignore_ascii_case(m));
    path.machine = path.machine.filter(|m| !is_local(m));
    path
}

pub(crate) fn write(log: &Log, out: impl Write) -> Result<(), LogError> {
    let mut rows: BTreeMap<i64, Vec<Option<f64>>> = BTreeMap::new();
    for (column, counter) in log.counters.iter().enumerate() {
        for sample in &counter.samples {
            let row = rows
                .entry(to_millis(sample.t))
                .or_insert_with(|| vec![None; log.counters.len()]);
            row[column] = sample.value;
        }
    }
    let paths: Vec<_> = log.counters.iter().map(|c| c.path.clone()).collect();
    let start = log.time_range().map_or(0.0, |r| r.0);
    let mut recorder = CsvRecorder::new(out, start, &paths)?;
    for (millis, values) in rows {
        recorder.write_millis(millis, values)?;
    }
    recorder.flush()
}

pub(crate) fn read(input: impl Read) -> Result<Log, LogError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(input);
    // perfmon may write names in the ANSI code page, so do not insist on UTF-8.
    let mut records = reader.byte_records();
    let text = |field: &[u8]| String::from_utf8_lossy(field).trim().to_owned();
    let header = records
        .next()
        .ok_or_else(|| LogError::Format("the file is empty".into()))??;
    let signature = header.get(0).map(text).unwrap_or_default();
    if !signature.contains("(PDH-CSV") {
        let reason = format!("the first column should start with {SIGNATURE}");
        return Err(LogError::Format(reason));
    }
    let offset = header_offset(&signature);
    // perfmon appends columns that are not counters, such as comments.
    let (columns, paths): (Vec<usize>, Vec<CounterPath>) = header
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(i, field)| Some((i, localize(text(field).parse().ok()?))))
        .unzip();
    let mut log = Builder::new(paths)?;
    for (index, record) in records.enumerate() {
        let record = record?;
        let stamp = record.get(0).map(text).unwrap_or_default();
        if stamp.is_empty() {
            continue;
        }
        let t = parse_time(&stamp, offset).ok_or_else(|| {
            LogError::Format(format!("row {} has a bad timestamp `{stamp}`", index + 2))
        })?;
        let value = |&column: &usize| {
            let value = text(record.get(column)?).parse::<f64>().ok()?;
            value.is_finite().then_some(value)
        };
        log.push(t, columns.iter().map(value));
    }
    Ok(log.finish())
}

/// Reads a time by this computer's clock on the wall.
pub(crate) fn local_time(naive: NaiveDateTime) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&naive).earliest()
}

/// Reads the trailing `(480)`: minutes to add to local time to reach UTC.
fn header_offset(signature: &str) -> Option<FixedOffset> {
    let bias = signature.strip_suffix(')')?.rsplit_once('(')?.1;
    FixedOffset::west_opt(bias.parse::<i32>().ok()?.checked_mul(60)?)
}

fn parse_time(text: &str, offset: Option<FixedOffset>) -> Option<f64> {
    let naive = NaiveDateTime::parse_from_str(text, "%m/%d/%Y %H:%M:%S%.f").ok()?;
    let millis = match offset {
        Some(offset) => offset
            .from_local_datetime(&naive)
            .single()?
            .timestamp_millis(),
        None => local_time(naive)?.timestamp_millis(),
    };
    Some(millis as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_perfmon_output() {
        let csv = "\"(PDH-CSV 4.0) (Pacific Standard Time)(480)\",\"\\\\PC\\Memory\\Available MBytes\",\"\"\r\n\
                   \"01/02/2026 03:04:05.678\",\" \"\r\n\
                   \"01/02/2026 03:04:06.678\",\"1234.5\"\r\n";
        let log = read(csv.as_bytes()).unwrap();
        assert_eq!(log.counters.len(), 1);
        assert_eq!(log.interval_ms, 1000);
        let counter = &log.counters[0];
        assert_eq!(counter.path.machine.as_deref(), Some("PC"));
        assert_eq!(counter.samples[0].value, None);
        assert_eq!(counter.samples[1].value, Some(1234.5));
        // 03:04:05.678 at UTC-8.
        assert_eq!(counter.samples[0].t, 1_767_351_845.678);
    }

    #[test]
    fn rejects_other_csv_files() {
        for text in ["", "a,b\n1,2\n", "(PDH-CSV 4.0) (X)(0)\n"] {
            assert!(matches!(read(text.as_bytes()), Err(LogError::Format(_))));
        }
    }
}
