//! Times counter collections from outside the program under test.
//!
//! The observer attaches as a debugger and puts a breakpoint on the two PDH
//! functions that collect data. This treats both programs alike and needs no
//! help from either. It runs in a launch of its own, so that it cannot affect
//! the CPU and memory figures.

use std::{collections::HashMap, ffi::c_void, time::Duration};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, EXCEPTION_BREAKPOINT,
            EXCEPTION_SINGLE_STEP, HANDLE, HMODULE, NTSTATUS,
        },
        Storage::FileSystem::{GETFINALPATHNAMEBYHANDLE_FLAGS, GetFinalPathNameByHandleW},
        System::{
            Diagnostics::Debug::{
                CONTEXT, CREATE_PROCESS_DEBUG_EVENT, ContinueDebugEvent, DEBUG_EVENT,
                EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT, FlushInstructionCache,
                GetThreadContext, LOAD_DLL_DEBUG_EVENT, ReadProcessMemory, SetThreadContext,
                WaitForDebugEvent, WriteProcessMemory,
            },
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Threading::{
                DEBUG_ONLY_THIS_PROCESS, OpenThread, THREAD_GET_CONTEXT, THREAD_SET_CONTEXT,
            },
        },
    },
    core::{PCSTR, s, w},
};

use crate::{
    Result,
    target::{self, Job, Target},
};

const COLLECTORS: [PCSTR; 2] = [s!("PdhCollectQueryData"), s!("PdhCollectQueryDataWithTime")];

#[cfg(target_arch = "aarch64")]
mod arch {
    use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_FLAGS, CONTEXT_FULL_ARM64};

    pub const BREAKPOINT: [u8; 4] = 0xD43E_0000u32.to_le_bytes();
    pub const FLAGS: CONTEXT_FLAGS = CONTEXT_FULL_ARM64;
    const SINGLE_STEP: u32 = 1 << 21;

    /// Rewinds to `address`, asks for one instruction, and returns the first
    /// argument of the call.
    pub fn step_over(context: &mut CONTEXT, address: u64) -> u64 {
        context.Pc = address;
        context.Cpsr |= SINGLE_STEP;
        // SAFETY: every bit pattern is valid for these integer registers.
        unsafe { context.Anonymous.X[0] }
    }
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_FLAGS, CONTEXT_FULL_AMD64};

    pub const BREAKPOINT: [u8; 1] = [0xCC];
    pub const FLAGS: CONTEXT_FLAGS = CONTEXT_FULL_AMD64;
    const TRAP: u32 = 1 << 8;

    /// Rewinds to `address`, asks for one instruction, and returns the first
    /// argument of the call.
    pub fn step_over(context: &mut CONTEXT, address: u64) -> u64 {
        context.Rip = address;
        context.EFlags |= TRAP;
        context.Rcx
    }
}

type Code = [u8; arch::BREAKPOINT.len()];

/// One call to a collection function.
#[derive(Clone, Copy, Debug)]
struct Collection {
    at: Duration,
    /// The function's index and the query, which tell a program's queries apart.
    source: (usize, u64),
}

pub struct Trace {
    /// Collections of the graph's query inside the measured window.
    pub graph: Vec<Duration>,
    /// When the graph's query was first collected.
    pub first: Duration,
}

impl Trace {
    fn new(all: &[Collection], start: Duration, end: Duration) -> Self {
        let inside = |c: &&Collection| (start..end).contains(&c.at);
        let mut counts: HashMap<_, usize> = HashMap::new();
        for collection in all.iter().filter(inside) {
            *counts.entry(collection.source).or_default() += 1;
        }
        // Performance Monitor also runs a query of its own every second, which
        // is as busy as the graph's when that has the same interval. The
        // graph's always starts first.
        let most = counts.values().copied().max().unwrap_or(0);
        let graph_source = all
            .iter()
            .map(|c| c.source)
            .find(|s| counts.get(s).is_some_and(|n| n * 5 >= most * 4));
        let graph = || all.iter().filter(|c| Some(c.source) == graph_source);
        Self {
            graph: graph().filter(inside).map(|c| c.at).collect(),
            first: graph().map(|c| c.at).next().unwrap_or_default(),
        }
    }
}

/// Launches the program and records its collections for `duration`, starting
/// `warmup` after its window appears.
pub fn record(
    job: &Job,
    command: &[String],
    warmup: Duration,
    duration: Duration,
) -> Result<Trace> {
    let offsets = collector_offsets()?;
    let mut target = Target::launch(job, command, DEBUG_ONLY_THIS_PROCESS.0)?;
    let mut tracer = Tracer {
        process: target.handle(),
        offsets,
        originals: HashMap::new(),
        stepping: HashMap::new(),
        collections: Vec::new(),
    };
    let mut start = None;
    let mut killed = false;
    loop {
        let mut event = DEBUG_EVENT::default();
        // SAFETY: `event` is writable. An error is the normal timeout.
        if unsafe { WaitForDebugEvent(&mut event, 10) }.is_ok() {
            let now = target.launched.elapsed();
            let status = tracer.handle(&event, now);
            // SAFETY: this thread launched the process as its debugger, and
            // the event has not been continued yet.
            unsafe {
                ContinueDebugEvent(
                    event.dwProcessId,
                    event.dwThreadId,
                    *status.as_ref().unwrap_or(&DBG_CONTINUE),
                )?;
            }
            let _ = status?;
            if event.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT {
                break;
            }
        }
        match start {
            None => {
                if let Some(window) = target.window() {
                    target::place(window)?;
                    start = Some(target.launched.elapsed() + warmup);
                } else if target.launched.elapsed() > Duration::from_secs(120) {
                    return Err("the traced program did not open a window".into());
                }
            }
            Some(start) if !killed && target.launched.elapsed() > start + duration => {
                target.kill()?;
                killed = true;
            }
            Some(_) => {}
        }
    }
    let Some(start) = start.filter(|_| killed) else {
        return Err("the program exited while being traced".into());
    };
    target.terminate()?;
    Ok(Trace::new(&tracer.collections, start, start + duration))
}

/// Where each collection function lies within pdh.dll.
fn collector_offsets() -> Result<Vec<usize>> {
    // SAFETY: the library stays loaded, and only addresses are used.
    unsafe {
        let pdh: HMODULE = LoadLibraryExW(w!("pdh.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        COLLECTORS
            .iter()
            .map(|name| {
                let address = GetProcAddress(pdh, *name).ok_or("pdh.dll lacks a function")?;
                Ok(address as usize - pdh.0 as usize)
            })
            .collect()
    }
}

struct Tracer {
    process: HANDLE,
    offsets: Vec<usize>,
    /// Breakpoint address to its function's index and the code it replaced.
    originals: HashMap<usize, (usize, Code)>,
    /// Threads that are stepping over a breakpoint.
    stepping: HashMap<u32, usize>,
    collections: Vec<Collection>,
}

impl Tracer {
    fn handle(&mut self, event: &DEBUG_EVENT, at: Duration) -> Result<NTSTATUS> {
        match event.dwDebugEventCode {
            CREATE_PROCESS_DEBUG_EVENT => {
                // SAFETY: the event code selects this union member, whose
                // file handle belongs to the debugger.
                close(unsafe { event.u.CreateProcessInfo.hFile });
            }
            LOAD_DLL_DEBUG_EVENT => {
                // SAFETY: as above.
                let dll = unsafe { event.u.LoadDll };
                if is_pdh(dll.hFile) {
                    for (index, offset) in self.offsets.clone().into_iter().enumerate() {
                        let address = dll.lpBaseOfDll as usize + offset;
                        let original = self.read(address)?;
                        self.originals.insert(address, (index, original));
                        self.write(address, arch::BREAKPOINT)?;
                    }
                }
                close(dll.hFile);
            }
            EXCEPTION_DEBUG_EVENT => {
                // SAFETY: the event code selects this union member.
                let record = unsafe { event.u.Exception.ExceptionRecord };
                return self.exception(
                    event.dwThreadId,
                    record.ExceptionCode,
                    record.ExceptionAddress as usize,
                    at,
                );
            }
            _ => {}
        }
        Ok(DBG_CONTINUE)
    }

    fn exception(
        &mut self,
        thread: u32,
        code: NTSTATUS,
        address: usize,
        at: Duration,
    ) -> Result<NTSTATUS> {
        if code == EXCEPTION_BREAKPOINT {
            if let Some(&(function, original)) = self.originals.get(&address) {
                self.write(address, original)?;
                let query = step_over(thread, address)?;
                self.stepping.insert(thread, address);
                self.collections.push(Collection {
                    at,
                    source: (function, query),
                });
            }
            // The loader's own initial breakpoint also ends up here.
            return Ok(DBG_CONTINUE);
        }
        if code == EXCEPTION_SINGLE_STEP
            && let Some(address) = self.stepping.remove(&thread)
        {
            self.write(address, arch::BREAKPOINT)?;
            return Ok(DBG_CONTINUE);
        }
        Ok(DBG_EXCEPTION_NOT_HANDLED)
    }

    fn read(&self, address: usize) -> Result<Code> {
        let mut code = Code::default();
        // SAFETY: `code` is writable for the size given.
        unsafe {
            ReadProcessMemory(
                self.process,
                address as *const c_void,
                code.as_mut_ptr().cast(),
                code.len(),
                None,
            )?;
        }
        Ok(code)
    }

    fn write(&self, address: usize, code: Code) -> Result<()> {
        let address = address as *const c_void;
        // SAFETY: `code` is readable for the size given. The address is the
        // start of a function in the debuggee, which is stopped.
        unsafe {
            WriteProcessMemory(
                self.process,
                address,
                code.as_ptr().cast(),
                code.len(),
                None,
            )?;
            FlushInstructionCache(self.process, Some(address), code.len())?;
        }
        Ok(())
    }
}

fn step_over(thread: u32, address: usize) -> Result<u64> {
    /// Windows requires this alignment, which the bindings do not declare.
    #[repr(align(16))]
    struct Aligned(CONTEXT);

    let mut context = Aligned(CONTEXT {
        ContextFlags: arch::FLAGS,
        ..Default::default()
    });
    // SAFETY: the thread is stopped at our breakpoint, the context is aligned
    // and writable, and the handle is closed once.
    unsafe {
        let thread = OpenThread(THREAD_GET_CONTEXT | THREAD_SET_CONTEXT, false, thread)?;
        let result = GetThreadContext(thread, &mut context.0).and_then(|()| {
            let query = arch::step_over(&mut context.0, address as u64);
            SetThreadContext(thread, &context.0).map(|()| query)
        });
        close(thread);
        Ok(result?)
    }
}

fn close(handle: HANDLE) {
    if !handle.is_invalid() {
        // SAFETY: callers pass a handle they own and do not use it again.
        let _ = unsafe { CloseHandle(handle) };
    }
}

fn is_pdh(file: HANDLE) -> bool {
    let mut path = [0u16; 512];
    // SAFETY: the handle came from the debug event and is still open.
    let length =
        unsafe { GetFinalPathNameByHandleW(file, &mut path, GETFINALPATHNAMEBYHANDLE_FLAGS(0)) };
    path.get(..length as usize).is_some_and(|p| {
        String::from_utf16_lossy(p)
            .to_lowercase()
            .ends_with(r"\pdh.dll")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collections(source: u64, start: u64, interval: u64) -> impl Iterator<Item = Collection> {
        (0..10).map(move |n| Collection {
            at: Duration::from_millis(start + n * interval),
            source: (0, source),
        })
    }

    fn trace(mut all: Vec<Collection>) -> Trace {
        all.sort_by_key(|c| c.at);
        Trace::new(&all, Duration::from_millis(1000), Duration::from_secs(5))
    }

    #[test]
    fn graph_is_the_first_of_the_busiest_queries() {
        let tied = trace(
            collections(1, 700, 1000)
                .chain(collections(2, 300, 1000))
                .collect(),
        );
        assert_eq!(tied.first, Duration::from_millis(300));
        assert_eq!(tied.graph.len(), 4);
        let slower_first = trace(
            collections(1, 0, 1000)
                .chain(collections(2, 300, 500))
                .collect(),
        );
        assert_eq!(slower_first.first, Duration::from_millis(300));
    }
}
