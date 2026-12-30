//! Where things are when the program was installed from the Microsoft Store.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{Foundation::ERROR_SUCCESS, Storage::Packaging::Appx::GetCurrentPackageFamilyName},
    core::PWSTR,
};

/// The longest package family name, with its terminator.
const MAX_FAMILY_NAME: usize = 65;

/// The family name of the package this process runs from, if any.
fn family_name() -> Option<String> {
    let mut buffer = [0u16; MAX_FAMILY_NAME];
    let mut length = buffer.len() as u32;
    // SAFETY: `length` is the size of the buffer, which outlives the call.
    let result =
        unsafe { GetCurrentPackageFamilyName(&mut length, Some(PWSTR(buffer.as_mut_ptr()))) };
    // The length includes the terminator.
    let name = buffer.get(..(length as usize).checked_sub(1)?)?;
    (result == ERROR_SUCCESS).then(|| String::from_utf16_lossy(name))
}

/// The folder for this program's data. Windows redirects what a package writes
/// to `local` into a folder of its own. Naming that folder directly gives
/// paths that other programs can open too.
pub fn data_folder(local: &Path) -> PathBuf {
    data_folder_of(family_name().as_deref(), local)
}

/// The path to start this program by later. The folder of a package changes
/// with every update, but its execution alias stays.
pub fn stable_program(local: &Path) -> std::io::Result<PathBuf> {
    match family_name() {
        Some(family) => Ok(alias_of(&family, local)),
        None => std::env::current_exe(),
    }
}

fn data_folder_of(family: Option<&str>, local: &Path) -> PathBuf {
    let local = match family {
        Some(family) => local
            .join("Packages")
            .join(family)
            .join(r"LocalCache\Local"),
        None => local.to_owned(),
    };
    local.join("perfmon-rs")
}

fn alias_of(family: &str, local: &Path) -> PathBuf {
    let aliases = local.join(r"Microsoft\WindowsApps");
    aliases.join(family).join("perfmon-rs.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_folders_of_the_package_only_inside_one() {
        let local = Path::new(r"C:\Local");
        assert_eq!(family_name(), None);
        assert_eq!(data_folder(local), Path::new(r"C:\Local\perfmon-rs"));
        assert_eq!(
            data_folder_of(Some("App_123"), local),
            Path::new(r"C:\Local\Packages\App_123\LocalCache\Local\perfmon-rs")
        );
        assert_eq!(
            alias_of("App_123", local),
            Path::new(r"C:\Local\Microsoft\WindowsApps\App_123\perfmon-rs.exe")
        );
    }
}
