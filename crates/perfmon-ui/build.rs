//! Embeds the icon in the executable, as a compiled resource written here so
//! that no resource compiler is needed.

use std::{env, error::Error, fs, path::Path};

const ICON: &str = "assets/perfmon-rs.ico";
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    // GNU ld, unlike the linkers of MSVC and LLVM, does not read .res files.
    let gnu_ld = env::var("CARGO_CFG_TARGET_ENV")? == "gnu"
        && env::var("CARGO_CFG_TARGET_ABI").as_deref() != Ok("llvm");
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" || gnu_ld {
        return Ok(());
    }
    let output = Path::new(&env::var("OUT_DIR")?).join("icon.res");
    fs::write(&output, resources(&fs::read(ICON)?))?;
    println!("cargo:rustc-link-arg-bins={}", output.display());
    Ok(())
}

/// Converts an .ico file: each image becomes a resource, and its directory a
/// group that refers to them by number.
fn resources(ico: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let mut file = Vec::new();
    append(&mut file, 0, 0, &[]);
    let mut group = ico[..6].to_vec();
    for id in 1..=u16::from_le_bytes([ico[4], ico[5]]) {
        let entry = 6 + 16 * (usize::from(id) - 1);
        let (size, offset) = (number(entry + 8), number(entry + 12));
        append(&mut file, RT_ICON, id, &ico[offset..offset + size]);
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    append(&mut file, RT_GROUP_ICON, 1, &group);
    file
}

fn append(file: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    const HEADER_SIZE: u32 = 32;
    const MOVEABLE_PURE_DISCARDABLE: u16 = 0x1030;
    const US_ENGLISH: u16 = 0x0409;
    let (flags, language) = match kind {
        0 => (0, 0),
        _ => (MOVEABLE_PURE_DISCARDABLE, US_ENGLISH),
    };
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(HEADER_SIZE.to_le_bytes());
    // The type and name are numbers, the next four bytes the data version, and
    // the last eight a version and characteristics, all unused.
    for word in [0xffff, kind, 0xffff, id, 0, 0, flags, language, 0, 0, 0, 0] {
        file.extend(word.to_le_bytes());
    }
    file.extend(data);
    file.resize(file.len().next_multiple_of(4), 0);
}
