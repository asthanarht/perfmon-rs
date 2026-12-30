//! Builds a copy of `perfmon.msc` that opens with chosen counters.
//!
//! The Performance Monitor snap-in keeps the saved state of its System Monitor
//! control inside the console file. That same control is asked to write a new
//! state here; only the snap-in's small header around it is edited by hand.

use std::{ffi::c_void, fs, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoCreateInstance,
                CoInitializeEx, CoUninitialize, DISPATCH_FLAGS, DISPATCH_METHOD,
                DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, IDispatch,
                IPersistStreamInit, STREAM_SEEK_SET,
            },
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Ole::DISPID_PROPERTYPUT,
            Variant::VARIANT,
        },
        UI::{
            Shell::SHCreateMemStream,
            WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP},
        },
    },
    core::{BSTR, GUID, HSTRING, Interface, PCWSTR, s, w},
};

use crate::{
    Result,
    scenario::{HISTORY, Workload},
};

const SNAP_IN: &str = "{7478EF61-8C46-11D1-8D99-00A0C913CAD4}";
/// The snap-in's header ends with the length of the control's state.
const LENGTH: usize = 0x2E;
const HEADER: usize = LENGTH + 4;
/// Where the control's state holds its sample interval, in seconds.
const INTERVAL: usize = 0x30;
const DEFAULT_INTERVAL: f32 = 1.0;
const LOCALE_US: u32 = 0x409;
const LINE_CHART: i32 = 1;

pub fn write_console(workload: &Workload, path: &Path) -> Result<()> {
    let root = std::env::var("SystemRoot")?;
    let original = fs::read_to_string(Path::new(&root).join(r"System32\perfmon.msc"))?;
    let state = with_com(|| {
        let saved = saved_state(&original)?;
        let (header, control) = split_state(&saved)?;
        let control = control_state(workload, control)?;
        Ok(join_state(header, &control))
    })?;
    let console = replace_state(&original, &STANDARD.encode(state))?;
    fs::write(path, select_graph(&console)?)?;
    Ok(())
}

/// Opens the console on the graph rather than on the overview page, which
/// collects nothing.
fn select_graph(console: &str) -> Result<String> {
    const OVERVIEW: &str = r#"<BookMark Name="SelectedNode" NodeID="2"/>"#;
    const GRAPH: &str = r#"<BookMark Name="SelectedNode" NodeID="2"><DynamicPath><Segment String="Monitoring Tools"/><Segment String="Performance Monitor"/></DynamicPath></BookMark>"#;
    if !console.contains(OVERVIEW) {
        return Err("perfmon.msc does not have the expected layout".into());
    }
    Ok(console.replacen(OVERVIEW, GRAPH, 1))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    Some(rest.split_once(end)?.0)
}

/// The `<Binary>` element that holds the snap-in's state.
fn state_element(console: &str) -> Result<&str> {
    let find = || {
        let marker = format!("<GUID Name=\"Snapin\">{SNAP_IN}</GUID>");
        let (_, rest) = console.split_once(&marker)?;
        let index: usize = between(rest, "<Stream BinaryRefIndex=\"", "\"")?
            .parse()
            .ok()?;
        let storage = between(console, "<BinaryStorage>", "</BinaryStorage>")?;
        storage.split("<Binary").nth(index + 1)
    };
    find().ok_or_else(|| "perfmon.msc does not have the expected layout".into())
}

fn payload(element: &str) -> Result<&str> {
    between(element, ">", "</Binary>").ok_or_else(|| "perfmon.msc has no saved state".into())
}

fn saved_state(console: &str) -> Result<Vec<u8>> {
    let text = payload(state_element(console)?)?;
    let text: String = text.split_whitespace().collect();
    Ok(STANDARD.decode(text)?)
}

fn split_state(state: &[u8]) -> Result<(&[u8], &[u8])> {
    match state.split_at_checked(HEADER) {
        Some((header, control)) if header[LENGTH..] == (control.len() as u32).to_le_bytes() => {
            Ok((header, control))
        }
        _ => Err("perfmon.msc has an unknown saved state format".into()),
    }
}

fn join_state(header: &[u8], control: &[u8]) -> Vec<u8> {
    let length = (control.len() as u32).to_le_bytes();
    [&header[..LENGTH], &length, control].concat()
}

/// A hidden window for the control, which ignores changes until it has one.
struct Host(HWND);

impl Host {
    fn new(control: &IDispatch) -> Result<Self> {
        type Attach = unsafe extern "system" fn(
            *mut c_void,
            HWND,
            *mut *mut c_void,
        ) -> windows::core::HRESULT;
        // SAFETY: AtlAxAttachControl is documented with exactly this
        // signature, atl.dll stays loaded, and the window outlives the call.
        unsafe {
            let atl = LoadLibraryExW(w!("atl.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let attach = GetProcAddress(atl, s!("AtlAxAttachControl"))
                .ok_or("atl.dll has no AtlAxAttachControl")?;
            let attach: Attach = std::mem::transmute(attach);
            let host = Self(CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("Static"),
                None,
                WS_POPUP,
                0,
                0,
                800,
                600,
                None,
                None,
                None,
                None,
            )?);
            attach(control.as_raw(), host.0, std::ptr::null_mut()).ok()?;
            Ok(host)
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: the window was created by `new` on this thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn replace_state(console: &str, state: &str) -> Result<String> {
    Ok(console.replacen(payload(state_element(console)?)?, state, 1))
}

fn with_com<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: balanced by CoUninitialize below, after `work` has released
    // every interface it obtained.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let result = work();
    // SAFETY: see above.
    unsafe { CoUninitialize() };
    result
}

fn control_state(workload: &Workload, initial: &[u8]) -> Result<Vec<u8>> {
    // SAFETY: COM is initialised on this thread, and the interface pointers
    // are owned by `windows` smart pointers that release them on drop.
    let (control, storage) = unsafe {
        let class = CLSIDFromProgID(w!("Sysmon.3"))?;
        let control: IDispatch = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
        let storage: IPersistStreamInit = control.cast()?;
        let stream = SHCreateMemStream(Some(initial)).ok_or("out of memory")?;
        storage.Load(&stream)?;
        (control, storage)
    };
    let _host = Host::new(&control)?;

    let counters = IDispatch::try_from(&get(&control, "Counters")?)?;
    while i32::try_from(&get(&counters, "Count")?)? > 0 {
        call(&counters, "Remove", DISPATCH_METHOD, 1.into())?;
    }
    for path in &workload.counters {
        let path = BSTR::from(path.to_string());
        call(&counters, "Add", DISPATCH_METHOD, path.into())?;
    }
    let count = i32::try_from(&get(&counters, "Count")?)?;
    if count as usize != workload.counters.len() {
        return Err(format!(
            "Performance Monitor accepted {count} of {} counters",
            workload.counters.len()
        )
        .into());
    }
    put(&control, "UpdateInterval", DEFAULT_INTERVAL.into())?;
    put(&control, "DataPointCount", (HISTORY as i32).into())?;
    put(&control, "DisplayType", LINE_CHART.into())?;
    // SAFETY: the stream is live, and `state` is writable for its full length.
    unsafe {
        let stream = SHCreateMemStream(None).ok_or("out of memory")?;
        storage.Save(&stream, true)?;
        let mut length = 0;
        stream.Seek(
            0,
            windows::Win32::System::Com::STREAM_SEEK_CUR,
            Some(&mut length),
        )?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut state = vec![0u8; length as usize];
        let mut read = 0;
        stream
            .Read(state.as_mut_ptr().cast(), length as u32, Some(&mut read))
            .ok()?;
        state.truncate(read as usize);
        set_interval(&mut state, workload.interval_ms as f32 / 1000.0)?;
        Ok(state)
    }
}

/// The control's `UpdateInterval` property refuses anything below a second, so
/// shorter intervals are written into the saved state instead.
fn set_interval(state: &mut [u8], seconds: f32) -> Result<()> {
    match state.get_mut(INTERVAL..INTERVAL + 4) {
        Some(field) if field == DEFAULT_INTERVAL.to_le_bytes() => {
            field.copy_from_slice(&seconds.to_le_bytes());
            Ok(())
        }
        _ => Err("System Monitor saved its interval in an unexpected place".into()),
    }
}

fn get(object: &IDispatch, name: &str) -> Result<VARIANT> {
    invoke(object, name, DISPATCH_PROPERTYGET, &mut [])
}

fn put(object: &IDispatch, name: &str, value: VARIANT) -> Result<()> {
    call(object, name, DISPATCH_PROPERTYPUT, value)
}

fn call(object: &IDispatch, name: &str, kind: DISPATCH_FLAGS, value: VARIANT) -> Result<()> {
    invoke(object, name, kind, &mut [value]).map(drop)
}

fn invoke(
    object: &IDispatch,
    name: &str,
    kind: DISPATCH_FLAGS,
    arguments: &mut [VARIANT],
) -> Result<VARIANT> {
    let wide = HSTRING::from(name);
    let mut id = 0;
    let mut assigned = DISPID_PROPERTYPUT;
    let mut parameters = DISPPARAMS {
        rgvarg: arguments.as_mut_ptr(),
        cArgs: arguments.len() as u32,
        ..Default::default()
    };
    if kind == DISPATCH_PROPERTYPUT {
        parameters.rgdispidNamedArgs = &mut assigned;
        parameters.cNamedArgs = 1;
    }
    let mut result = VARIANT::default();
    // SAFETY: every pointer refers to a local or to `arguments`, all of which
    // outlive both calls, and the counts match the arrays.
    unsafe {
        object
            .GetIDsOfNames(
                &GUID::zeroed(),
                &PCWSTR(wide.as_ptr()),
                1,
                LOCALE_US,
                &mut id,
            )
            .and_then(|()| {
                object.Invoke(
                    id,
                    &GUID::zeroed(),
                    LOCALE_US,
                    kind,
                    &parameters,
                    Some(&mut result),
                    None,
                    None,
                )
            })
            .map_err(|e| format!("System Monitor {name}: {e}"))?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::Scenario;

    #[test]
    fn console_keeps_every_counter() {
        let workload = Workload::new(Scenario::C).unwrap();
        let path = std::env::temp_dir().join(format!("perfmon-bench-{}.msc", std::process::id()));
        write_console(&workload, &path).unwrap();
        let console = fs::read_to_string(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(console.contains(r#"<Segment String="Performance Monitor"/>"#));
        let state = saved_state(&console).unwrap();
        let (_, control) = split_state(&state).unwrap();
        assert_eq!(control[INTERVAL..INTERVAL + 4], 0.1f32.to_le_bytes());
        let units: Vec<u16> = state
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let shifted: Vec<u16> = state[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let text = String::from_utf16_lossy(&units) + &String::from_utf16_lossy(&shifted);
        for counter in &workload.counters {
            assert!(text.contains(&counter.to_string()), "{counter}");
        }
    }
}
