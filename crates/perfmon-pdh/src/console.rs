//! Console housekeeping for programs that are both a CLI and a GUI.

use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

/// Closes the console window if it was created just for this process, as
/// happens when a console program is started from Explorer. A console shared
/// with a shell is left alone.
pub fn close_if_unshared() {
    let mut processes = [0u32; 2];
    // SAFETY: the slice is valid for writes of its whole length, and
    // `FreeConsole` only detaches this process from its console.
    unsafe {
        if GetConsoleProcessList(&mut processes) == 1 {
            let _ = FreeConsole();
        }
    }
}
