//! The Win32 side: the main window, its message loop, and system dialogs.
//!
//! Nothing is drawn unless something happened. The loop sleeps in
//! `GetMessageW` until there is input, a timer a view asked for, or a wakeup
//! posted by a worker thread.

use std::{cell::RefCell, error::Error, path::PathBuf, time::Duration};

use windows::{
    Win32::{
        Foundation::{
            COLORREF, ERROR_SUCCESS, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT,
            RECT, WPARAM,
        },
        Graphics::{
            Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::{GetUpdateRect, InvalidateRect, ScreenToClient, UpdateWindow, ValidateRect},
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{
                GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
                HEAP_INFORMATION_CLASS, HeapSetInformation,
            },
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            Controls::{
                Dialogs::{CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW},
                WM_MOUSELEAVE,
            },
            HiDpi::{
                AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VK_CONTROL, VK_SHIFT,
            },
            Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FileOpenDialog, FileSaveDialog,
                IFileDialog, SIGDN_FILESYSPATH, ShellExecuteW,
            },
            WindowsAndMessaging::{
                CS_DBLCLKS, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW,
                GetMessageW, HTCLIENT, IDC_ARROW, IDC_IBEAM, IDC_SIZENS, IDC_SIZEWE, KillTimer,
                LoadCursorW, MINMAXINFO, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
                SHOW_WINDOW_CMD, SM_CXICON, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor,
                SetTimer, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
                WM_CHAR, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
                WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
                WM_PAINT, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW,
                WS_OVERLAPPEDWINDOW,
            },
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

use crate::icon;
use crate::ui::{
    Options,
    app::{App, FIGURES_GAP, Stale},
    canvas::Canvas,
    geometry::{Color, Rect, pt},
    theme,
    widgets::{Cursor, Ui},
};

/// Posted by the collector after each sample.
const WM_APP_NEW_SAMPLE: u32 = WM_APP + 1;
/// Posted when the graphics device was lost.
const WM_APP_NEW_DEVICE: u32 = WM_APP + 2;
/// Posted by other workers when there is something new to show.
const WM_APP_NEWS: u32 = WM_APP + 3;
const TIMER: usize = 1;
/// Brings the figures up to date when no sample follows that would.
const FIGURES_TIMER: usize = 2;
/// Gives back memory that was needed only for a moment.
const TRIM_TIMER: usize = 3;
const TRIM_INTERVAL_MS: u32 = 1_000;
const SIZE: (i32, i32) = (1280, 800);
const MIN_SIZE: (i32, i32) = (760, 480);

struct State {
    ui: Ui,
    app: App,
    tracking: bool,
    /// The only part of the window known to be out of date, if any.
    stale: Option<Rect>,
    /// Whether anything was drawn since memory was last trimmed.
    painted: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Wakes the window from any thread. Handles are kept as numbers because raw
/// pointers may not cross threads; window handles themselves may.
#[derive(Clone, Copy)]
pub struct Waker(isize);

impl Waker {
    /// Asks for the whole window to be brought up to date.
    pub fn wake(self) {
        self.post(WM_APP_NEWS);
    }

    /// Reports a new sample, for which the graph alone may do.
    pub fn sampled(self) {
        self.post(WM_APP_NEW_SAMPLE);
    }

    fn post(self, message: u32) {
        let window = HWND(self.0 as _);
        // SAFETY: posting to a window that has gone merely fails.
        let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
    }
}

pub fn run(options: Options) -> Result<(), Box<dyn Error>> {
    // SAFETY: called before any window exists. Fails harmlessly if a manifest
    // already decided.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let class = w!("perfmon-rs");
    // SAFETY: the class name is a literal and `procedure` has the signature
    // Windows expects.
    let window = unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let registered = RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: icon::load(SM_CXICON)?,
            lpszClassName: class,
            ..Default::default()
        });
        if registered == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        let (width, height) = outer_size(SIZE, GetDpiForSystem());
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("perfmon-rs"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )?
    };
    let hardware = options.hardware;
    let app = App::new(Waker(window.0 as isize), options)?;
    // SAFETY: `window` was just created on this thread.
    let dpi = unsafe { GetDpiForWindow(window) };
    let mut ui = Ui::new(Canvas::new(window, hardware, dpi)?);
    ui.system_dark = system_is_dark();
    ui.dark = app.wants_dark(ui.system_dark);
    set_title_bar(window, ui.dark);
    STATE.set(Some(State {
        ui,
        app,
        tracking: false,
        stale: None,
        painted: false,
    }));
    // SAFETY: a standard message loop; `message` is valid for writes.
    unsafe {
        let _ = ShowWindow(window, SHOW_WINDOW_CMD(SW_SHOWNORMAL.0));
        SetTimer(Some(window), TRIM_TIMER, TRIM_INTERVAL_MS, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn outer_size((width, height): (i32, i32), dpi: u32) -> (i32, i32) {
    let scale = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: scale(width),
        bottom: scale(height),
    };
    // SAFETY: `rect` is valid for reads and writes.
    let _ = unsafe {
        AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPEDWINDOW,
            false,
            WINDOW_EX_STYLE(0),
            dpi,
        )
    };
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// Lets go of memory that the heaps keep in case it is needed again.
fn trim_heaps() {
    const OPTIMIZE_RESOURCES: HEAP_INFORMATION_CLASS = HEAP_INFORMATION_CLASS(3);
    // HEAP_OPTIMIZE_RESOURCES_INFORMATION: the version, then flags.
    let request = [1u32, 0];
    // SAFETY: `request` has the layout and size that this class asks for, and
    // no heap means all of them. Only free memory is affected.
    let _ = unsafe {
        HeapSetInformation(
            None,
            OPTIMIZE_RESOURCES,
            Some(request.as_ptr().cast()),
            size_of_val(&request),
        )
    };
}

fn invalidate(window: HWND) {
    // SAFETY: asks for a repaint; no memory is passed.
    let _ = unsafe { InvalidateRect(Some(window), None, false) };
}

/// `area` in pixels.
fn pixels(area: Rect, scale: f32) -> RECT {
    let pixel = |v: f32| (v * scale).round() as i32;
    RECT {
        left: pixel(area.left),
        top: pixel(area.top),
        right: pixel(area.right),
        bottom: pixel(area.bottom),
    }
}

/// Repaints for a new sample: just the graph, unless the figures are due too.
fn show_sample(window: HWND) {
    let alone = with_state(|state| {
        let stale = state.app.stale(&state.ui);
        state.stale = None;
        match stale {
            Stale::Nothing => return,
            Stale::All => return invalidate(window),
            Stale::Later => {}
            Stale::Part(area) => {
                state.stale = Some(area);
                let area = pixels(area, state.ui.canvas.scale());
                // SAFETY: `area` is valid during the call.
                let _ = unsafe { InvalidateRect(Some(window), Some(&area), false) };
            }
        }
        let gap = FIGURES_GAP.as_millis() as u32;
        // SAFETY: the timer is this window's own.
        unsafe { SetTimer(Some(window), FIGURES_TIMER, gap, None) };
    });
    if !alone {
        invalidate(window);
    }
}

/// Runs `change` on the window's state. Returns false when there is none, or
/// when Windows calls back while the state is already in use.
fn with_state(change: impl FnOnce(&mut State)) -> bool {
    STATE.with(|state| match state.try_borrow_mut() {
        Ok(mut state) => state.as_mut().map(change).is_some(),
        Err(_) => false,
    })
}

/// Handles a click or key press at once, so that none is merged with the next.
fn act(window: HWND, change: impl FnOnce(&mut State)) -> LRESULT {
    let changed = with_state(|state| {
        // SAFETY: reads the keyboard state of this thread.
        let down = |key: u16| unsafe { GetKeyState(i32::from(key)) } < 0;
        state.ui.input.ctrl = down(VK_CONTROL.0);
        state.ui.input.shift = down(VK_SHIFT.0);
        change(state);
    });
    if changed {
        invalidate(window);
        // SAFETY: paints synchronously, once `with_state` has let go.
        let _ = unsafe { UpdateWindow(window) };
        // What the input changed may affect views drawn before it was handled.
        invalidate(window);
    }
    LRESULT(0)
}

fn paint(window: HWND) {
    let mut update = RECT::default();
    // SAFETY: `update` is valid for writes. Everything out of date is painted
    // below, so nothing stays invalid.
    unsafe {
        let _ = GetUpdateRect(window, Some(&mut update), false);
        let _ = ValidateRect(Some(window), None);
    }
    with_state(|state| {
        state.painted = true;
        let State { ui, app, stale, .. } = state;
        if !ui.canvas.is_ready() {
            return;
        }
        // Anything else that happened since invalidated more than the graph.
        if let Some(area) = stale.take()
            && pixels(area, ui.canvas.scale()) == update
        {
            if !app.refresh_graph(ui, area) {
                post_new_device(window);
            }
            return;
        }
        // SAFETY: stops this window's own timer; its work is done here.
        let _ = unsafe { KillTimer(Some(window), FIGURES_TIMER) };
        let dark = app.wants_dark(ui.system_dark);
        if dark != ui.dark {
            ui.dark = dark;
            set_title_bar(window, dark);
        }
        ui.begin();
        app.frame(ui, window.0 as isize);
        let outcome = ui.end();
        // SAFETY: timer and message calls on this thread's own window.
        unsafe {
            match outcome.wake {
                Some(delay) => {
                    let delay = delay.max(Duration::from_millis(10)).as_millis() as u32;
                    SetTimer(Some(window), TIMER, delay, None);
                }
                None => {
                    let _ = KillTimer(Some(window), TIMER);
                }
            }
        }
        if !outcome.shown {
            post_new_device(window);
        }
        if outcome.again {
            invalidate(window);
        }
    });
}

fn post_new_device(window: HWND) {
    // SAFETY: posts to this thread's own window.
    let _ = unsafe { PostMessageW(Some(window), WM_APP_NEW_DEVICE, WPARAM(0), LPARAM(0)) };
}

fn position(lparam: LPARAM) -> (i32, i32) {
    let low = lparam.0 as u32;
    (
        i32::from(low as u16 as i16),
        i32::from((low >> 16) as u16 as i16),
    )
}

/// # Safety
/// Called by Windows with arguments that match `message`.
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwards exactly what Windows passed in.
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    let pointer = |ui: &Ui| {
        let (x, y) = position(lparam);
        Some(pt(
            x as f32 / ui.canvas.scale(),
            y as f32 / ui.canvas.scale(),
        ))
    };
    match message {
        WM_PAINT => {
            paint(window);
            LRESULT(0)
        }
        // Direct2D covers every pixel; erasing first would flicker.
        WM_ERASEBKGND => LRESULT(1),
        WM_APP_NEW_SAMPLE => {
            show_sample(window);
            LRESULT(0)
        }
        WM_APP_NEWS => {
            invalidate(window);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TRIM_TIMER => {
            with_state(|state| {
                if std::mem::take(&mut state.painted) {
                    trim_heaps();
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            // SAFETY: stops this window's own timer.
            let _ = unsafe { KillTimer(Some(window), wparam.0) };
            invalidate(window);
            LRESULT(0)
        }
        WM_APP_NEW_DEVICE => {
            with_state(|state| {
                // Without a device there is nothing to draw on; the next
                // resize tries again.
                if state.ui.canvas.recreate().is_ok() {
                    invalidate(window);
                }
            });
            LRESULT(0)
        }
        WM_SIZE => {
            with_state(|state| {
                // SAFETY: a query about this window.
                state.ui.canvas.resize(unsafe { GetDpiForWindow(window) });
                if !state.ui.canvas.is_ready() {
                    let _ = state.ui.canvas.recreate();
                }
            });
            invalidate(window);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // SAFETY: for this message `lparam` points to the suggested
            // rectangle.
            unsafe {
                let r = *(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    window,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            // The size in pixels may be unchanged, in which case WM_SIZE is
            // not sent.
            with_state(|state| state.ui.canvas.resize((wparam.0 & 0xffff) as u32));
            invalidate(window);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            // SAFETY: for this message `lparam` points to a MINMAXINFO.
            unsafe {
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                let (x, y) = outer_size(MIN_SIZE, GetDpiForWindow(window).max(96));
                info.ptMinTrackSize = POINT { x, y };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_state(|state| {
                state.ui.input.pointer = pointer(&state.ui);
                if !state.tracking {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    // SAFETY: `track` is valid and its size is set.
                    state.tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }
            });
            invalidate(window);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_state(|state| {
                state.tracking = false;
                state.ui.input.pointer = None;
            });
            invalidate(window);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            // SAFETY: keeps mouse messages coming during a drag.
            unsafe { SetCapture(window) };
            act(window, |state| {
                state.ui.input.pointer = pointer(&state.ui);
                state.ui.input.pressed = true;
                state.ui.input.down = true;
                state.ui.input.double = message == WM_LBUTTONDBLCLK;
            })
        }
        WM_LBUTTONUP => {
            // SAFETY: undoes the SetCapture above.
            let _ = unsafe { ReleaseCapture() };
            act(window, |state| {
                state.ui.input.pointer = pointer(&state.ui);
                state.ui.input.released = true;
                state.ui.input.down = false;
            })
        }
        WM_MOUSEWHEEL => {
            let (x, y) = position(lparam);
            let mut at = POINT { x, y };
            // SAFETY: `at` is valid for reads and writes.
            let _ = unsafe { ScreenToClient(window, &mut at) };
            with_state(|state| {
                let scale = state.ui.canvas.scale();
                state.ui.input.pointer = Some(pt(at.x as f32 / scale, at.y as f32 / scale));
                state.ui.input.wheel += f32::from((wparam.0 >> 16) as u16 as i16) / 120.0;
            });
            invalidate(window);
            LRESULT(0)
        }
        WM_KEYDOWN => act(window, |state| {
            state.ui.input.key = Some(wparam.0 as u16);
        }),
        WM_CHAR => {
            let unit = wparam.0 as u16;
            // Control characters arrive as key presses too.
            if unit < 0x20 || unit == 0x7f {
                return LRESULT(0);
            }
            act(window, |state| state.ui.input.push_unit(unit))
        }
        WM_SETCURSOR if (lparam.0 as u32 & 0xffff) == HTCLIENT => {
            with_state(|state| {
                let cursor = match state.ui.cursor {
                    Cursor::Arrow => IDC_ARROW,
                    Cursor::Text => IDC_IBEAM,
                    Cursor::Vertical => IDC_SIZENS,
                    Cursor::Horizontal => IDC_SIZEWE,
                };
                // SAFETY: loads a shared system cursor.
                unsafe { SetCursor(LoadCursorW(None, cursor).ok()) };
            });
            LRESULT(1)
        }
        WM_SETTINGCHANGE => {
            with_state(|state| state.ui.system_dark = system_is_dark());
            invalidate(window);
            default()
        }
        WM_DESTROY => {
            // Stops the collector before the process goes.
            drop(STATE.with(|state| state.try_borrow_mut().ok().and_then(|mut s| s.take())));
            // SAFETY: ends the message loop of this thread.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => default(),
    }
}

/// Whether Windows asks apps to be dark.
pub fn system_is_dark() -> bool {
    let mut light = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the buffer is a u32 of the size given, for a DWORD value.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
    };
    result == ERROR_SUCCESS && light == 0
}

fn set_title_bar(window: HWND, dark: bool) {
    let value = i32::from(dark);
    // SAFETY: the attribute takes a BOOL, which is what `value` is. Older
    // versions of Windows reject it, which only affects looks.
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        )
    };
}

const UNICODE_TEXT: u32 = 13;

pub fn copy_text(text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the allocation holds `wide`, which is written while locked. On
    // success the clipboard takes ownership; otherwise it is freed here.
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let target = GlobalLock(memory).cast::<u16>();
            if !target.is_null() {
                target.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
                let _ = GlobalUnlock(memory);
            }
            if target.is_null() || SetClipboardData(UNICODE_TEXT, Some(HANDLE(memory.0))).is_err() {
                let _ = GlobalFree(Some(memory));
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn paste_text() -> Option<String> {
    // SAFETY: the data stays valid while the clipboard is open, and is read
    // only up to its allocated size.
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(UNICODE_TEXT).ok().and_then(|data| {
            let memory = HGLOBAL(data.0);
            let start = GlobalLock(memory).cast::<u16>();
            if start.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(start, GlobalSize(memory) / 2);
            let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..end]);
            let _ = GlobalUnlock(memory);
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

/// Opens a web address in the default browser.
pub fn open_url(url: &str) {
    let url = HSTRING::from(url);
    // SAFETY: the strings are terminated and outlive the call.
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &url,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// What to ask for in a file dialog.
pub struct FileRequest {
    pub title: &'static str,
    /// Descriptions and patterns such as "*.csv;*.json".
    pub filters: &'static [(&'static str, &'static str)],
    /// The suggested name when saving; `None` opens an existing file.
    pub save_as: Option<String>,
}

/// Shows a file dialog and waits, so call it from a worker thread. `Ok(None)`
/// means the user cancelled.
pub fn pick_file(owner: isize, request: &FileRequest) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: COM is initialised for this thread first and released last, and
    // every string outlives the calls that read it.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let picked = show_file_dialog(HWND(owner as _), request);
        CoUninitialize();
        picked
    }
}

/// # Safety
/// COM must be initialised on this thread.
unsafe fn show_file_dialog(
    owner: HWND,
    request: &FileRequest,
) -> windows::core::Result<Option<PathBuf>> {
    let class = if request.save_as.is_some() {
        FileSaveDialog
    } else {
        FileOpenDialog
    };
    let texts: Vec<_> = request
        .filters
        .iter()
        .map(|(name, pattern)| (HSTRING::from(*name), HSTRING::from(*pattern)))
        .collect();
    let filters: Vec<_> = texts
        .iter()
        .map(|(name, pattern)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        })
        .collect();
    // SAFETY: the caller initialised COM; the filters and strings outlive the
    // calls; the returned path is freed after being copied.
    unsafe {
        let dialog: IFileDialog = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(&HSTRING::from(request.title))?;
        dialog.SetFileTypes(&filters)?;
        if let Some(name) = &request.save_as {
            dialog.SetFileName(&HSTRING::from(name.as_str()))?;
            if let Some((_, extension)) = name.rsplit_once('.') {
                dialog.SetDefaultExtension(&HSTRING::from(extension))?;
            }
        }
        if dialog.Show(Some(owner)).is_err() {
            return Ok(None);
        }
        let path: PWSTR = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let copied = PathBuf::from(path.to_hstring().to_os_string());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(copied))
    }
}

/// Shows the system colour dialog and waits, so call it from a worker thread.
pub fn pick_color(owner: isize, current: Color) -> Option<Color> {
    let pack = |c: Color| COLORREF(u32::from_le_bytes([c.r, c.g, c.b, 0]));
    let mut custom = [COLORREF(0x00ff_ffff); 16];
    for (slot, color) in custom.iter_mut().zip(theme::SERIES) {
        *slot = pack(color);
    }
    let mut request = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: HWND(owner as _),
        rgbResult: pack(current),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        ..Default::default()
    };
    // SAFETY: the structure is complete and `custom` holds the 16 colours the
    // dialog expects; both outlive the call.
    let chosen = unsafe { ChooseColorW(&mut request) }.as_bool();
    let [r, g, b, _] = request.rgbResult.0.to_le_bytes();
    chosen.then_some(Color { r, g, b, a: 255 })
}
