//! Launching, positioning, measuring and stopping the program under test.

use std::{
    mem::size_of,
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{FILETIME, HANDLE, HWND, LPARAM, TRUE, WPARAM},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Power::{
                ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, GetSystemPowerStatus,
                SYSTEM_POWER_STATUS, SetThreadExecutionState,
            },
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2},
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, OpenInputDesktop,
            },
            Threading::{
                GetCurrentThread, GetProcessTimes, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
                WaitForInputIdle,
            },
            WindowsProgramming::QueryProcessCycleTime,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::{
                EnumWindows, GW_OWNER, GetWindow, GetWindowRect, GetWindowTextLengthW,
                GetWindowThreadProcessId, HWND_TOPMOST, IsWindowVisible, SMTO_ABORTIFHUNG,
                SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SendMessageTimeoutW, SetWindowPos, WM_NULL,
            },
        },
    },
    core::{BOOL, PCWSTR},
};

use crate::Result;

const STARTUP_LIMIT: Duration = Duration::from_secs(60);
const WINDOW: (i32, i32, i32, i32) = (40, 40, 1280, 800);

/// Settings that apply to the observer itself.
pub fn prepare_observer() {
    // SAFETY: none of these calls takes a pointer. Failure of any of them only
    // makes the measurements noisier. The environment is changed before any
    // other thread exists.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        // mmc.exe otherwise asks for elevation, which would also make it
        // impossible to observe. perfmon-rs runs unelevated as well.
        std::env::set_var("__COMPAT_LAYER", "RunAsInvoker");
        // Being debugged would otherwise switch on the slow debug heap.
        std::env::set_var("_NO_DEBUG_HEAP", "1");
    }
}

pub fn on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is writable.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.ACLineStatus == 0
}

/// Nothing is drawn while the screen is locked, so results would be wrong.
pub fn check_unlocked() -> Result<()> {
    // SAFETY: the handle is closed once, here.
    unsafe {
        let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
            .map_err(|_| "the screen is locked; keep it unlocked while benchmarking")?;
        CloseDesktop(desktop)?;
    }
    Ok(())
}

/// A job whose processes die with the observer, even if it is interrupted.
pub struct Job(HANDLE);

impl Job {
    pub fn new() -> Result<Self> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the size matches the structure. The handle is deliberately
        // kept until the observer exits.
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())?;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            Ok(Self(job))
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub private_working_set: u64,
    pub working_set: u64,
    pub commit: u64,
    /// Kernel plus user time.
    pub cpu: Duration,
    pub cycles: u64,
}

pub struct Target {
    child: Child,
    pub launched: Instant,
}

impl Target {
    pub fn launch(job: &Job, command: &[String], flags: u32) -> Result<Self> {
        let launched = Instant::now();
        let child = Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", command[0]))?;
        let target = Self { child, launched };
        // SAFETY: both handles are live.
        unsafe { AssignProcessToJobObject(job.0, target.handle()) }?;
        Ok(target)
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.child.as_raw_handle())
    }

    pub fn has_exited(&mut self) -> Result<bool> {
        Ok(self.child.try_wait()?.is_some())
    }

    /// Waits until the main window is visible and answering messages.
    pub fn wait_until_responsive(&mut self) -> Result<(HWND, Duration)> {
        let window = loop {
            if let Some(window) = self.window() {
                break window;
            }
            if self.has_exited()? {
                return Err("the program exited while starting".into());
            }
            if self.launched.elapsed() > STARTUP_LIMIT {
                return Err("the program did not open a window".into());
            }
            sleep(Duration::from_millis(1));
        };
        // SAFETY: the handles are live and WM_NULL carries no pointers. A
        // console program such as perfmon-rs makes WaitForInputIdle fail at
        // once; the message round trip still proves that it responds.
        let answered = unsafe {
            WaitForInputIdle(self.handle(), STARTUP_LIMIT.as_millis() as u32);
            SendMessageTimeoutW(
                window,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                STARTUP_LIMIT.as_millis() as u32,
                None,
            )
        };
        if answered.0 == 0 {
            // WM_NULL returns zero even on success, so check for an error.
            windows::core::Error::from_thread()
                .code()
                .ok()
                .map_err(|e| format!("the main window did not respond: {e}"))?;
        }
        Ok((window, self.launched.elapsed()))
    }

    /// The program's visible, titled, unowned top-level window.
    pub fn window(&self) -> Option<HWND> {
        struct Search {
            pid: u32,
            found: Option<HWND>,
        }
        unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> BOOL {
            // SAFETY: `search` is the pointer passed to EnumWindows below,
            // which does not return until the enumeration has finished.
            unsafe {
                let search = &mut *(search.0 as *mut Search);
                let mut pid = 0;
                GetWindowThreadProcessId(window, Some(&mut pid));
                if pid != search.pid || !IsWindowVisible(window).as_bool() {
                    return TRUE;
                }
                let mut area = Default::default();
                let _ = GetWindowRect(window, &mut area);
                let owned = GetWindow(window, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
                if !owned && area.right - area.left > 200 && GetWindowTextLengthW(window) > 0 {
                    search.found = Some(window);
                }
            }
            TRUE
        }
        let mut search = Search {
            pid: self.child.id(),
            found: None,
        };
        // SAFETY: see `visit`.
        let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
        search.found
    }

    pub fn usage(&self) -> Result<Usage> {
        let mut memory = PROCESS_MEMORY_COUNTERS_EX2::default();
        let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
        let mut cycles = 0;
        // SAFETY: the process handle is live, every out-pointer is writable,
        // and the size matches the structure, which extends the declared type.
        unsafe {
            GetProcessMemoryInfo(
                self.handle(),
                (&raw mut memory).cast(),
                size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            )?;
            GetProcessTimes(
                self.handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )?;
            QueryProcessCycleTime(self.handle(), &mut cycles)?;
        }
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        Ok(Usage {
            private_working_set: memory.PrivateWorkingSetSize as u64,
            working_set: memory.WorkingSetSize as u64,
            commit: memory.PrivateUsage as u64,
            cpu: Duration::from_nanos((ticks(kernel) + ticks(user)) * 100),
            cycles,
        })
    }

    /// Calls `TerminateProcess` and waits for the process to go.
    pub fn terminate(mut self) -> Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }

    /// Requests termination without waiting, for a process being debugged.
    pub fn kill(&mut self) -> Result<()> {
        Ok(self.child.kill()?)
    }
}

/// Puts the window at a fixed place, above others but without taking focus,
/// so both programs draw the same number of pixels.
///
/// This does not wait for the window's thread, which is stopped if the window
/// belongs to a program being debugged by the caller.
pub fn place(window: HWND) -> Result<()> {
    let (x, y, width, height) = WINDOW;
    // SAFETY: no pointers are involved, and a stale handle only fails.
    unsafe {
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )?;
    }
    Ok(())
}
