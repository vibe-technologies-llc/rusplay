# Platforms

Rusplay is Linux first. On Linux it is Wayland only and both ends run there. The client also builds
and runs on Windows and macOS, and the host on Windows (`platform-windows-host.md`). Hosting on
macOS is outstanding work, listed under `# Windows and macOS` in `docs/FEATURES.md`.

## What builds where

- **Linux-only crates**: `rusplay-va` and `rusplay-vklayer` (the game capture layer). `rusplay-gamecap`
  is portable except its socket (`Channel`, `Listener`), which is `cfg(target_os = "linux")`, as is
  `rusplay-capture`'s `game` module.
- **Host crates**: `rusplay-capture`, `rusplay-encode`, `rusplay-host` and `rusplay-hostd` build
  on Linux and Windows, not on macOS. Nothing portable depends on them. The app takes
  `rusplay-host` only as a `[target.'cfg(any(target_os = "linux", windows))'.dependencies]` entry.
  Their Windows parts are `cfg(windows)`: DXGI capture, the D3D12 import and export in
  `rusplay-scale`, NVENC over D3D12 memory, `rusplay-host/src/windows.rs` and the hostd endpoint.
  `rusplay-encode` has a Windows-only backend, `mediafoundation`
  (`all(feature = "mediafoundation", windows)`, its `windows` dependency in a `cfg(windows)`
  table), forwarded by `rusplay-host`, `rusplay-hostd` and `rusplay-app` like `nvenc`
  (`video-encode.md`).
- **Portable crates**: every other crate builds on all three. Their Linux-only pieces are under
  `cfg(target_os = "linux")`, and a fallback or a specific error variant covers the gap.
- **Linux-only dependencies** sit in `[target.'cfg(target_os = "linux")'.dependencies]` tables.
  Resolver 3 ignores features enabled on a dependency of another target, so `pipewire`, `flac`,
  `wayland` and the host features stay valid names everywhere and are inert off Linux.
- **Gating a Linux-only feature**: write `all(feature = "X", target_os = "linux")`, never the
  feature alone, so `--features X` on Windows compiles nothing that needs it. The app's default
  `pipewire` turns `rusplay-capture/pipewire` on in a Windows build too, so an integration test
  needing PipeWire is `#![cfg(all(feature = "pipewire", target_os = "linux"))]`. A Windows-only
  feature (`wasapi`, `win32`) is gated `all(feature = "X", windows)` the same way. `unix` is used only
  where macOS shares the code (file modes, `O_NOFOLLOW`, `uname`-style calls).

## Per crate

- **`rusplay-core`**: `private_file` sets owner-only modes and `O_NOFOLLOW` on unix. On Windows
  it opens with `FILE_FLAG_OPEN_REPARSE_POINT` and relies on the per-user profile ACL.
- **`rusplay-config`**: `ConfigEnvironment` tries `XDG_CONFIG_HOME` first everywhere, then the
  native directory: `~/.config` on Linux, `~/Library/Application Support` on macOS, `%APPDATA%`
  on Windows, each followed by `rusplay/`. The Linux paths are unchanged.
- **`rusplay-net`**:
  - The batch path is split. `batch/linux.rs` keeps `recvmmsg`/`sendmmsg`, and
    `batch/portable.rs` loops `recv_from` (a blocking first read with the timeout, then a
    non-blocking drain) and `send_to` behind the same `RecvBatch`/`send_batch` API.
  - Socket options go through `socket2`, and randomness through `getrandom`.
  - The peer store's state directory is `XDG_STATE_HOME`, then `~/.local/state` (Linux),
    `~/Library/Application Support` (macOS) or `%LOCALAPPDATA%` (Windows).
  - The ownership and mode checks are `cfg(unix)`. On Windows the profile ACL is the protection.
- **`rusplay-priority`**:
  - Linux keeps nice, timer slack and rtkit.
  - macOS maps a negative nice to `QOS_CLASS_USER_INTERACTIVE` and a positive one to
    `QOS_CLASS_UTILITY` with `pthread_set_qos_class_self_np` (`QosClass` on refusal).
  - Windows maps nice to `SetThreadPriority` (highest at -10 or below, above normal, below
    normal), and a timer-driven thread's slack to `timeBeginPeriod` in whole milliseconds
    (`ThreadPriority`, `TimerResolution`).
- **`rusplay-scale`**: wgpu runs Vulkan on Linux, Metal on macOS and DX12 on Windows (per-target
  wgpu features). `ash`, `rustix`, DMA-BUF import and export, `udmabuf` and the Vulkan error
  variants are Linux-only. `request_fence_wait_device` asks for a plain device elsewhere. GPU
  test helpers treat a `DeviceType::Cpu` adapter (WARP, llvmpipe) as no adapter.
- **`rusplay-decode`**: `DecodedBuffer::DmaBuf` and the `DmaBuf*` types are Linux-only, and
  `DecodedBuffer::SharedTexture` is Windows-only. On Windows `mediafoundation` adds the Media
  Foundation (DXVA) decoder, H.264, HEVC and AV1 into shared D3D11 textures (`video-decode.md`),
  which `auto` tries on the presenting adapter before software; elsewhere it is inert. Off Linux
  the other decoders are `software` (rav1d AV1) and `ffmpeg` where libavcodec exists, and `auto`
  resolves to software on macOS.
- **`rusplay-cuda`**: it loads `nvcuda.dll` on Windows and `libcuda.so.1` elsewhere. NVDEC itself
  is not built for Windows: its declarations are checked against LP64 only, and Media Foundation
  covers NVIDIA adapters through DXVA.
- **`rusplay-audio`**:
  - The playout logic (`playout.rs`: `Playout`, `JitterPolicy`, `ClockRecovery`, `Feed`), the
    ring and the sample source are shared.
  - PipeWire (`pipewire` feature) is the Linux backend. `cpal` (`system.rs`, `cpal` feature) is
    the Windows and macOS one, WASAPI and CoreAudio (`audio.md`), including the host's virtual
    microphone into a virtual cable (`PlaybackTarget::VirtualSource`).
  - `wasapi` (`wasapi.rs`, Windows only, the `windows` crate) is the host's loopback capture of
    the default output (`LoopbackCapture`). It is inert elsewhere; its pure parts (`mixdown.rs`,
    `silence.rs`) also build in tests on every platform.
- **`rusplay-input`**:
  - `gamepad` is evdev, uinput, uhid and hidraw on Linux, and gilrs (`gamepad/system.rs`,
    Windows.Gaming.Input on Windows, IOKit on macOS) elsewhere, behind the same
    `PhysicalGamepads` (`input.md`).
  - `libei` and `wayland` are Linux-only. `win32` (`rusplay_input::win32`: `SendInput`, touch
    injection and ViGEmBus pads for a Windows host, `input.md`) is Windows-only and inert
    elsewhere, so it is in `PORTABLE_FEATURES`.
  - `scancode` (the evdev to set-1 scancode table) is portable and shared by the Windows client
    capture (`win32_mapping.rs`) and the `win32` injector.
- **`rusplay-clipboard`**: `wayland` (data-control) and `portal` are Linux-only. `win32`
  (`Win32Clipboard`) is Windows-only and inert elsewhere; the host and the client on Windows use
  it (`rusplay-client/window` enables it). On macOS the app's client uses the focus backend.
- **`rusplay-client`**:
  - The `display` module's Wayland query (`display/wayland.rs`, `display/wire.rs`) is Linux-only.
    On Windows `display/dxgi.rs` reads the output's advanced colour state through
    `IDXGIOutput6::GetDesc1` and the SDR white level through DisplayConfig, converted by the pure
    `display/advanced.rs` (unit tested everywhere, `color.md`). `current_display()` is the
    compositor's first output on Linux, the primary monitor on Windows and `None` on macOS, so
    the target resolves to the overrides over sRGB there.
  - `mediafoundation` forwards to `rusplay-decode`; the app's `mediafoundation` (Windows release
    builds, `cargo xtask package-windows`) turns on both the decoder and the host's encoder.
  - The hostname comes from `/proc` on Linux, `COMPUTERNAME` on Windows and `gethostname` on macOS.
  - `default_audio_output` and `default_microphone` pick PipeWire or cpal.
  - The default clipboard opener is data-control on Linux, `Win32Clipboard` on Windows and none
    on macOS.
- **`rusplay-app`**:
  - The Host this PC page, `hosting`, `HostJsonLog`, the Host settings role, the encoder probe
    and their helpers are `cfg(any(target_os = "linux", windows))`; `Choose display` is Linux
    only (`ui.md`).
  - Windows and macOS use native window decorations (`WINDOW_DECORATIONS`), so the custom window
    controls do not show.
  - `gpui_platform` gets `font-kit`, which macOS needs to draw text at all, and
    `runtime_shaders`, which compiles the Metal shaders at start instead of needing the Metal
    toolchain at build time.
  - `cpal` and `wasapi` (the Windows host's loopback capture) are default features.

## The stream window seam

- **`WindowTarget`.** `StreamWindow::attach(WindowTarget, &Config)` takes
  `WindowTarget { window: RawWindowHandle, display: RawDisplayHandle }`, which the app fills from
  gpui's `raw-window-handle` handles.
- **Platform modules.** `rusplay-client/src/window/platform.rs` re-exports one module per OS:
  `wayland` (Linux), `win32` (Windows) and `appkit` (macOS). Each provides:
  - `Surface`, the child surface the presenter draws into: `attach`, `surface_target` for wgpu,
    `set_position`, `set_destination`, `unmap`, `dispatch`, and presentation feedback.
  - `Capture`, `attach_capture` and `stop_capture`, input capture feeding
    `rusplay_input::capture::CaptureCore`.
  - `CursorObserver`, `Follower`/`start_follower` (display following) and `display_image`.
- **A handle of the wrong kind** is `ClientError::WindowHandleUnsupported`.
- **`display_image(&Surface)`** queries the display the surface is on at attach: the
  compositor's first output on Wayland, the monitor of the child `HWND` on Windows, `None` on
  macOS.
- **Following the display** exists on Wayland (`wl_surface.enter`) and Windows (a polling
  thread, `platform-win32.md`). Presentation feedback exists only on Wayland. On macOS the
  follower is uninhabited and `display_image` is `None`; elsewhere than Wayland pacing submits on
  arrival. `client-macos-hdr` is the follow-up.
- **The platform files** are described in `platform-win32.md` and `platform-appkit.md`.

## Checking

- **`cargo xtask lint` and `cargo xtask test`** use `xtask/src/platform.rs`. On Linux they run
  `--workspace --all-features`. On Windows they run `--workspace` without `rusplay-va`, with
  `PORTABLE_FEATURES`, `WINDOWS_CLIENT_FEATURES` and `WINDOWS_HOST_FEATURES`; on macOS without `rusplay-va` and the host
  crates, with `PORTABLE_FEATURES`. Its unit tests keep each set free of excluded crates and of
  Linux-only backends.
- **CI's `client` job** runs both on `windows-latest` and `macos-latest` (`tooling.md`).
- **Cross-checking locally** works for every portable crate, with both targets installed:
  `cargo clippy --target x86_64-pc-windows-msvc` or `--target aarch64-apple-darwin`, with the
  same excludes and features.
  - On Windows the app and the host crates also lint this way, through `cargo xwin clippy`
    (the MSVC target needs the Windows SDK, which cargo-xwin downloads), and their unit tests run
    under Wine with `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine cargo xwin test`.
  - On macOS the app cannot be cross-checked from Linux, because gpui's Metal shader build
    script only runs on a Mac.
- **Nothing here has run on a real Windows or macOS machine**: `client-windows-macos-hardware-run`
  and `host-windows-live-check` in `docs/FEATURES.md`.
