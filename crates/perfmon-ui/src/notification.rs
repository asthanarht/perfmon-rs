//! Windows notifications, for whichever thread wants to show some.

use windows::{
    Win32::{
        Foundation::HWND,
        UI::{
            Shell::{
                NIF_ICON, NIF_INFO, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, HWND_MESSAGE, SM_CXSMICON, WINDOW_EX_STYLE,
                WINDOW_STYLE,
            },
        },
    },
    core::w,
};

use crate::icon;

/// An icon beside the clock, which notifications need to come from. It goes
/// away when this is dropped, and any notification still showing with it.
pub struct Notifier {
    icon: NOTIFYICONDATAW,
}

impl Notifier {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: "STATIC" is a system class. A message-only window belongs
        // to this thread and gets no broadcasts, so nobody waits for it.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("perfmon-rs"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?
        };
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP,
            hIcon: icon::load(SM_CXSMICON).unwrap_or_default(),
            ..Default::default()
        };
        copy(&mut icon.szTip, "perfmon-rs alerts");
        // SAFETY: `icon` is complete and its size is set.
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &icon) }.as_bool() {
            let error = windows::core::Error::from_thread();
            // SAFETY: the window was created above, on this thread.
            let _ = unsafe { DestroyWindow(window) };
            return Err(error);
        }
        Ok(Self { icon })
    }

    /// Shows a notification, replacing the previous one.
    pub fn show(&mut self, title: &str, text: &str) {
        self.icon.uFlags = NIF_INFO;
        self.icon.dwInfoFlags = NIIF_WARNING;
        copy(&mut self.icon.szInfoTitle, title);
        copy(&mut self.icon.szInfo, text);
        // SAFETY: `icon` is complete and its size is set.
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.icon) };
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        // SAFETY: both were created by `new`. The type is not `Send`, so this
        // is still the thread that owns the window.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.icon);
            let _ = DestroyWindow(self.icon.hWnd as HWND);
        }
    }
}

/// Copies as much of `text` as fits, and terminates it.
fn copy(target: &mut [u16], text: &str) {
    target.fill(0);
    let mut end = 0;
    for character in text.chars() {
        let next = end + character.len_utf16();
        if next >= target.len() {
            break;
        }
        character.encode_utf16(&mut target[end..next]);
        end = next;
    }
}
