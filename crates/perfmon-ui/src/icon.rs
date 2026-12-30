//! The application's icon, which `build.rs` embeds in the executable.

use windows::{
    Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            GetSystemMetrics, HICON, IMAGE_ICON, LR_SHARED, LoadImageW, SYSTEM_METRICS_INDEX,
        },
    },
    core::PCWSTR,
};

/// The number `build.rs` gives the icon.
const ID: usize = 1;

/// Loads the icon in the size of a system metric, such as `SM_CXICON`.
pub fn load(size: SYSTEM_METRICS_INDEX) -> windows::core::Result<HICON> {
    // SAFETY: a small number in place of a name is how Windows takes resource
    // identifiers. Shared icons are never freed, so the handle stays valid.
    unsafe {
        let size = GetSystemMetrics(size);
        let module = GetModuleHandleW(None)?.into();
        let name = PCWSTR(ID as *const u16);
        LoadImageW(Some(module), name, IMAGE_ICON, size, size, LR_SHARED).map(|h| HICON(h.0))
    }
}
