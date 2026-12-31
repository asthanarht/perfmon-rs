# Installation

Get it free from the [Microsoft Store](https://apps.microsoft.com/detail/9N4567CW19SB). The Store picks the right version for your processor and keeps it up to date.

Or use the zip, with nothing to install: download the one for your processor from the [latest release](https://github.com/asthanarht/perfmon-rs/releases/latest), unpack it and run `perfmon-rs.exe`.

Neither needs administrator rights. Collector sets made in one version do not appear in the other.

- `windows-x64` is for Intel and AMD processors, `windows-arm64` for ARM.
- The executables in the zip are not signed, so Windows may warn you the first time. `SHA256SUMS.txt` in the release has the checksums.

## Check the download

```powershell
Get-FileHash .\perfmon-rs-v0.1.0-windows-x64.zip -Algorithm SHA256
```

Compare the result with the line for that file in `SHA256SUMS.txt`.

## Use it from any folder

The Store version adds the `perfmon-rs` command for you. With the zip, copy `perfmon-rs.exe` to a folder on your `PATH`. The examples in this wiki assume you have; otherwise write `.\perfmon-rs` in the folder that holds it.

```powershell
perfmon-rs --version
```

## Remove it

**Store version:** delete any schedules in the window first, then uninstall it from Windows Settings. Uninstalling also deletes its collector sets and recordings.

**Zip version:** delete `perfmon-rs.exe`. If you made data collector sets, first delete any schedules in the window, then delete `%LOCALAPPDATA%\perfmon-rs`, which holds the sets and their recordings.

## Build from source

You need Windows 10 or later, Rust 1.92 or later, and a linker: either the Visual Studio C++ Build Tools (for the default `msvc` toolchain), or [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) on `PATH` (for the `gnullvm` toolchains).

```powershell
cargo build --release
.\target\release\perfmon-rs.exe
```

The result is one executable with no extra DLLs to ship. It is developed and tested on ARM64 with the `gnullvm` toolchain. The x64 build has had only a brief check, under emulation on an ARM64 computer.
