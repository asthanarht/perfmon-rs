use chrono::{DateTime, Local};
use perfmon_pdh::{ProcessUsage, Resource};

/// A counter value with thousands separators and sensible precision.
pub fn number(value: f64) -> String {
    let magnitude = value.abs();
    if !value.is_finite() || magnitude >= 1e15 {
        return format!("{value:.3e}");
    }
    let decimals = match magnitude {
        m if m >= 10_000.0 => 0,
        m if m >= 100.0 => 1,
        m if m == 0.0 || m >= 0.01 => 3,
        _ => 6,
    };
    grouped(value, decimals)
}

fn grouped(value: f64, decimals: usize) -> String {
    let text = format!("{:.decimals$}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::from(if value < 0.0 { "-" } else { "" });
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

/// A compact axis label no more precise than the spacing between labels.
pub fn axis_number(value: f64, step: f64) -> String {
    let step = step.abs().max(1e-9);
    if value.abs() < step / 1000.0 {
        return "0".into();
    }
    // Scaling can leave a round number just short of the next unit.
    let (unit, suffix) = match value.abs() * (1.0 + 1e-9) {
        v if v >= 1e9 => (1e9, "G"),
        v if v >= 1e6 => (1e6, "M"),
        v if v >= 1e4 => (1e3, "K"),
        _ => (1.0, ""),
    };
    let decimals = (-(step / unit).log10().floor()).clamp(0.0, 9.0) as usize;
    let mut text = grouped(value / unit, decimals);
    if text.contains('.') {
        text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
    }
    text + suffix
}

/// A number as short as it can be, for limits people typed.
pub fn plain(value: f64) -> String {
    grouped_plain(&value.to_string())
}

fn grouped_plain(text: &str) -> String {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    match whole.parse() {
        Ok(whole) if !text.starts_with("-0") => {
            let dot = if fraction.is_empty() { "" } else { "." };
            grouped(whole, 0) + dot + fraction
        }
        _ => text.to_owned(),
    }
}

pub fn optional(value: Option<f64>) -> String {
    value.map_or_else(|| "–".into(), number)
}

pub fn bytes(value: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = value.max(0.0);
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = usize::from(unit > 0 && value < 100.0);
    format!("{value:.decimals$} {}", UNITS[unit])
}

pub fn usage(process: &ProcessUsage, resource: Resource) -> String {
    match resource {
        Resource::Cpu => format!("{:.1}%", process.cpu_percent),
        Resource::Memory => bytes(process.working_set_bytes as f64),
        Resource::Io => format!("{}/s", bytes(process.io_bytes_per_sec)),
    }
}

pub fn resource(resource: Resource) -> &'static str {
    match resource {
        Resource::Cpu => "CPU",
        Resource::Memory => "Memory",
        Resource::Io => "I/O",
    }
}

fn local(t: f64) -> DateTime<Local> {
    let millis = (t * 1000.0).round() as i64;
    DateTime::from_timestamp_millis(millis)
        .unwrap_or_default()
        .with_timezone(&Local)
}

/// Seconds to add to a UTC timestamp to get local wall-clock time.
pub fn utc_offset(t: f64) -> f64 {
    f64::from(local(t).offset().local_minus_utc())
}

pub fn time(t: f64) -> String {
    local(t).format("%H:%M:%S").to_string()
}

pub fn date_time(t: f64) -> String {
    local(t).format("%Y-%m-%d %H:%M:%S").to_string()
}

/// An axis label no more precise than the spacing between labels.
pub fn axis_time(t: f64, step: f64) -> String {
    let pattern = match step {
        s if s < 1.0 => "%H:%M:%S%.1f",
        s if s < 60.0 => "%H:%M:%S",
        s if s < 86_400.0 => "%H:%M",
        _ => "%d %b",
    };
    if step < 1.0 {
        let text = local(t).format("%H:%M:%S%.3f").to_string();
        return text[..text.len() - 2].to_owned();
    }
    local(t).format(pattern).to_string()
}

pub fn file_stamp() -> String {
    Local::now().format("%Y%m%d-%H%M%S").to_string()
}

pub fn duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers() {
        assert_eq!(number(0.0), "0.000");
        assert_eq!(number(12.3456), "12.346");
        assert_eq!(number(999.96), "1,000.0");
        assert_eq!(number(-1234567.0), "-1,234,567");
        assert_eq!(number(0.00012), "0.000120");
        assert_eq!(axis_number(-0.25, 0.05), "-0.25");
        assert_eq!(axis_number(20.0, 10.0), "20");
        assert_eq!(axis_number(1_500_000.0, 500_000.0), "1.5M");
        assert_eq!(axis_number(10.0 / 1e-5, 10.0 / 1e-5), "1M");
        assert_eq!(axis_number(999_999.999_999_9, 1e6), "1M");
        assert_eq!(axis_number(0.0, 1e6), "0");
        assert_eq!(bytes(1536.0), "1.5 KB");
        assert_eq!(duration(3725.0), "1:02:05");
    }
}
