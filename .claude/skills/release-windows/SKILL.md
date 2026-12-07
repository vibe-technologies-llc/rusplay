---
name: release-windows
description: Build the Windows release zip of rusplay.exe and rusplay-hostd.exe, from Linux through cargo-xwin or natively on Windows, and sign it. Use when asked for a Windows build, package, release or installer.
---

# Windows release

`cargo xtask package-windows` (`xtask/src/package.rs`) builds both binaries for
`x86_64-pc-windows-msvc` in release with `WINDOWS_FEATURES` and writes
`target/package/rusplay-<version>-windows-x86_64.zip`, one folder holding `rusplay.exe`,
`rusplay-hostd.exe`, `LICENSE` and the overlay fonts' OFL licences. The version is the workspace
`version`.

1. Bring the branch up to date and run the `check` skill first; a release is cut from a tree that
   passes it.
2. Off Windows the build goes through `cargo xwin`, which needs `cargo install cargo-xwin` and the
   `x86_64-pc-windows-msvc` target (`rustup target add x86_64-pc-windows-msvc`). On first use it
   downloads the MSVC CRT and Windows SDK into its cache, which means accepting Microsoft's
   licence for them. On Windows the build is a plain `cargo build` with the MSVC toolchain.
3. Run `cargo xtask package-windows`. It prints the zip's path.
4. Sign both executables before handing the zip out. Signing needs a code-signing certificate,
   which the repository does not hold, so it is a manual step:
   - on Windows, `signtool sign /fd sha256 /tr <timestamp url> /td sha256 /f <cert.pfx> rusplay.exe rusplay-hostd.exe`
     on the unzipped folder, then zip it again;
   - on Linux, `osslsigncode sign -pkcs12 <cert.pfx> -h sha256 -ts <timestamp url> -in <exe> -out <signed exe>`
     for each executable.
   An unsigned build runs, but SmartScreen warns on first start.
5. Write the release notes with what a Windows user installs separately: the ViGEmBus driver for
   virtual gamepads on the host (`input.md`), a virtual audio cable such as VB-Audio's for the
   client's microphone on the host (`audio.md`), and an NVIDIA driver R570 or newer for NVENC.

The release build reads no `.cargo/config.toml` CPU flag for this target (only the Linux target
sets `target-cpu=native`), so the binaries run on any x86-64 Windows machine.
