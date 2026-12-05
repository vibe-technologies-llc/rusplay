# Platforms

Rusplay is Linux first. On Linux it is Wayland only and both ends run there. The client also builds
and runs on Windows and macOS. Hosting on those two is outstanding work, listed under
`# Windows and macOS` in `docs/FEATURES.md`.

## What builds where

- **Linux-only crates**: `rusplay-capture`, `rusplay-encode`, `rusplay-host`, `rusplay-hostd`
  and `rusplay-va`. Nothing portable depends on them. The app takes `rusplay-host` only as a
  `[target.'cfg(target_os = "linux")'.dependencies]` entry.
- **Portable crates**: every other crate builds on all three. Their Linux-only pieces are under
  `cfg(target_os = "linux")`, and a fallback or a specific error variant covers the gap.
- **Linux-only dependencies** sit in `[target.'cfg(target_os = "linux")'.dependencies]` tables.
  Resolver 3 ignores features enabled on a dependency of another target, so `pipewire`, `flac`,
  `wayland` and the host features stay valid names everywhere and are inert off Linux.
- **Gating a Linux-only feature**: write `all(feature = "X", target_os = "linux")`, never the
  feature alone, so `--features X` on Windows compiles nothing that needs it. `unix` is used only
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
- **`rusplay-decode`**: `DecodedBuffer::DmaBuf` and the `DmaBuf*` types are Linux-only. Off
  Linux the decoders are `software` (rav1d AV1) and `ffmpeg` where libavcodec exists. `auto`
  resolves to software there.
- **`rusplay-cuda`**: it loads `nvcuda.dll` on Windows and `libcuda.so.1` elsewhere, ready for
  `client-windows-hw-decode`.
- **`rusplay-audio`**:
  - The playout logic (`playout.rs`: `Playout`, `JitterPolicy`, `ClockRecovery`, `Feed`), the
    ring and the sample source are shared.
  - PipeWire (`pipewire` feature) is the Linux backend. `cpal` (`system.rs`, `cpal` feature) is
    the Windows and macOS one, WASAPI and CoreAudio (`audio.md`).
- **`rusplay-input`**:
  - `gamepad` is evdev, uinput, uhid and hidraw on Linux, and gilrs (`gamepad/system.rs`,
    Windows.Gaming.Input on Windows, IOKit on macOS) elsewhere, behind the same
    `PhysicalGamepads` (`input.md`).
  - `libei` and `wayland` are Linux-only.
- **`rusplay-clipboard`**: `wayland` (data-control) and `portal` are Linux-only. Off Linux the app
  uses the focus backend.
- **`rusplay-client`**:
  - The `display` module's Wayland query (`display/wayland.rs`, `display/wire.rs`) is Linux-only.
    `current_display()` is portable and returns `None` elsewhere, so the target resolves to the
    overrides over sRGB.
  - The hostname comes from `/proc` on Linux, `COMPUTERNAME` on Windows and `gethostname` on macOS.
  - `default_audio_output` and `default_microphone` pick PipeWire or cpal.
  - The default clipboard opener is data-control on Linux and none elsewhere.
- **`rusplay-app`**:
  - The Host this PC page, `hosting`, `HostJsonLog`, the Host settings role, the encoder probe
    and their helpers are `cfg(target_os = "linux")`.
  - Windows and macOS use native window decorations (`WINDOW_DECORATIONS`), so the custom window
    controls do not show.
  - `gpui_platform` gets `font-kit`, which macOS needs to draw text at all, and
    `runtime_shaders`, which compiles the Metal shaders at start instead of needing the Metal
    toolchain at build time.
  - `cpal` is a default feature.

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
- **Following the display and presentation feedback** exist only on Wayland. On Windows and
  macOS the follower is uninhabited, `display_image` is `None` and pacing submits on arrival.
  `client-windows-hdr` and `client-macos-hdr` are the follow-ups.
- **The platform files** are described in `platform-win32.md` and `platform-appkit.md`.

## Checking

- **`cargo xtask lint` and `cargo xtask test`** use `xtask/src/platform.rs`. On Linux they run
  `--workspace --all-features`. Elsewhere they run `--workspace`, excluding the Linux-only crates,
  with `PORTABLE_FEATURES`. Its unit tests keep that list free of Linux-only crates and backends.
- **CI's `client` job** runs both on `windows-latest` and `macos-latest` (`tooling.md`).
- **Cross-checking locally** works for every portable crate, with both targets installed:
  `cargo clippy --target x86_64-pc-windows-msvc` or `--target aarch64-apple-darwin`, with the
  same excludes and features.
  - On Windows the app also lints this way.
  - On macOS the app cannot be cross-checked from Linux, because gpui's Metal shader build
    script only runs on a Mac.
- **Nothing here has run on a real Windows or macOS machine**: `client-windows-macos-hardware-run`
  in `docs/FEATURES.md`.
