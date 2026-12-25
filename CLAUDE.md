# Rusplay

Rusplay is a LAN remote play app: one machine hosts (captures, encodes, streams) and another
connects (receives, decodes, presents, forwards input). Hosting runs on Linux and Windows; the
client on Linux, Windows and macOS (`.claude/rules/platforms.md`). On Linux it is Wayland only. It aims for latency
and image quality well beyond the usual streaming look (4:2:2/4:4:4 chroma, 10-bit, proper GPU
scaling filters), and treats every tunable as a configuration option.

## Architecture

A Cargo workspace of `crates/rusplay-*` plus `xtask/` (the repository's task runner, `cargo xtask`,
`.claude/rules/tooling.md`), Rust edition 2024 on the current stable toolchain.

| Crate | Role |
|---|---|
| `rusplay-core` | Shared value types: resolution, frame rate, codecs, chroma, colour, scale filters, timestamps, the `Frame` buffer types (`rusplay-capture` re-exports them) |
| `rusplay-config` | The serde/TOML configuration tree, its defaults and validation |
| `rusplay-protocol` | Versioned wire format, no I/O |
| `rusplay-net` | Raw UDP transport, pacing, FEC, reliable control channel |
| `rusplay-priority` | Frame-thread scheduling: nice value, timer slack, rtkit realtime fallback |
| `rusplay-va` | libva wrappers shared by VAAPI encode and decode: bindgen bindings, display, config, context, buffers, surfaces, images (feature `libva`) |
| `rusplay-cuda` | `libcuda.so.1` loading and the driver symbols shared by NVENC and NVDEC, loaded at run time |
| `rusplay-capture` | xdg ScreenCast portal + PipeWire capture and the game capture listener (Linux), and DXGI Desktop Duplication and Windows Graphics Capture of one window (Windows), into DMA-BUF, shared-texture or shared-memory frames |
| `rusplay-gamecap` | Game capture wire protocol and Unix socket shared by the Vulkan layer and the host |
| `rusplay-vklayer` | Implicit Vulkan layer (`cdylib`, Linux) that copies a game's presented swapchain images into DMA-BUFs for the host |
| `rusplay-scale` | GPU (wgpu compute) resampling with Hermite, Lanczos, EWA and other kernels |
| `rusplay-encode` | Video encoder trait and backends: VAAPI, NVENC, Media Foundation (Windows), x264, x265, SVT-AV1 |
| `rusplay-decode` | Video decoder trait and backends: VAAPI, NVDEC, Media Foundation (Windows, DXVA into shared D3D11 textures), software (rav1d AV1, libavcodec H.264/HEVC) |
| `rusplay-audio` | Opus (opus-rs) and optional FLAC audio codecs, PipeWire, cpal and WASAPI loopback (feature `wasapi`) capture and playback |
| `rusplay-clipboard` | Text clipboard sync: the pure engine, `ClipboardLink`, data-control (ext and wlr), portal and Win32 backends (features `wayland`, `portal`, `win32`) |
| `rusplay-input` | Input event model, host injection, client capture |
| `rusplay-host` | Host session: capture → scale → encode → net, plus input injection |
| `rusplay-client` | Client session: net → decode → scale → present, plus input capture |
| `rusplay-hostd` | Headless host binary |
| `rusplay-app` | The gpui desktop app, binary `rusplay`: connects to hosts and, on Linux and Windows, hosts this machine through `rusplay-host`'s `HostService` |

Dependency direction: `core` sits at the bottom. `config`, `protocol` and `scale` build on it,
`net` builds on `protocol` and `config`, `priority` builds on `config`, `va` and `cuda` build on `core` (`cuda` on nothing else),
`gamecap` builds on nothing of ours and `vklayer` on `gamecap` alone (it is loaded into games, never linked by a crate),
and the media crates (`capture`, `encode`, `decode`, `audio`, `input`) build on `core`/`config` (`capture` also on `gamecap`); `encode` and `decode` also
use `va` and `cuda`, which is how the two share driver code without depending on each other. `clipboard` builds on `config` and `protocol` (its portal backend also on `input`); `host` and `client` compose them and `priority`, and the binaries
depend only on `host`/`client`/`config` (`hostd` on `host`, `app` on both, `host` as a Linux and Windows dependency). No crate depends upward, and no media crate depends on
`net`. `vendor/rav1d` and `vendor/cros-codecs` are patched copies of rav1d and cros-codecs, outside the workspace and outside the style checks (`.claude/rules/dependencies.md`). `fuzz/` is a cargo-fuzz crate outside the workspace (its own `[workspace]`, so `--workspace`
commands skip it) that feeds arbitrary bytes to the `protocol`, `net` and `input` decoders and to
the `decode` bitstream parsers (through its `fuzzing` feature).

## Invariants

- On Linux, Wayland only. No X11 code paths, no XWayland assumptions. Games under Wine/Proton are
  captured through the compositor like any other surface.
- The client builds and runs on Windows and macOS, and the host on Windows
  (`.claude/rules/platform-windows-host.md`); hosting on macOS and `va` are outstanding or
  Linux only (`# Windows and macOS` in `docs/FEATURES.md`). Linux-only code is
  `cfg(target_os = "linux")` and its dependencies sit in Linux target tables, so every portable
  crate lints on all three targets (`.claude/rules/platforms.md`).
- Latency first. Nothing on the frame path blocks on a reliable channel, buffers a frame it could
  send, or copies a frame it could hand over as a DMA-BUF.
- Every tunable lives in `rusplay-config` with a default; nothing is hard-coded that a user could
  reasonably want to change.
- Chroma above 4:2:0 and bit depth above 8 are first-class paths, not fallbacks.
- Scaling is always done with Rusplay's own GPU kernels, never by a driver's built-in scaler.
- Colour is managed end to end: the source's colour description travels with the stream, and the
  client tone maps and gamut maps (perceptually by default) to its display, never clipping per
  channel.
- Stub code never panics: unimplemented paths return a specific error variant.

## Commands

| Task | Command |
|---|---|
| Everything CI checks, after formatting | `cargo xtask check` |
| Build | `cargo build --workspace --all-features` |
| Lint | `cargo xtask lint` (clippy, all targets and features, `-D warnings`) |
| Test | `cargo xtask test` (`--workspace --all-features`; other nextest arguments after `--`) |
| Format | `cargo xtask fmt` (`rust-formatter`; never `cargo fmt`/`rustfmt`) |
| Format check | `cargo xtask fmt --check` |
| Comment scan | `cargo xtask comments` |
| Nested KWin run | `cargo xtask nested` |
| Hardware test run | `cargo xtask test --require-hw` |
| Fuzz a decoder | `cargo xtask fuzz <target>` (`discovery`, `pairing`, `reconnect`, `control`, `clipboard`, `cursor`, `input`, `headers`, `reassembly`, `decode_h264`, `decode_hevc`, `decode_av1`, `decode_software`, `decode_color`); it runs `cargo +nightly fuzz run` in `fuzz/`, with `-O` (release arithmetic) for the `decode_*` targets |
| Release / profiling build | `cargo build --release` / `cargo build --profile profiling` |
| Daemon with encoders and PipeWire | `cargo build --release -p rusplay-hostd --features vaapi,nvenc,software-encoders,pipewire,input,flac` |
| Cross-lint and test the Windows build | `cargo xwin clippy --target x86_64-pc-windows-msvc` with the excludes and features of `xtask/src/platform.rs`; unit tests under Wine with `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine cargo xwin test --target x86_64-pc-windows-msvc -p <crate>` |
| App with decoders and host encoders | `cargo build --release -p rusplay-app --features vaapi,nvdec,software,ffmpeg,input` |
| App on Windows | `cargo build --release -p rusplay-app --features software,mediafoundation` (cpal, flac and wasapi are defaults; `mediafoundation` is the hardware decoder and the host encoder) |
| App on macOS | `cargo build --release -p rusplay-app --features software` (cpal and flac are defaults) |
| Windows release zip | `cargo xtask package-windows` (through `cargo xwin` off Windows; the `release-windows` skill) |
| Cross-lint the portable crates | `cargo clippy --target x86_64-pc-windows-msvc` or `--target aarch64-apple-darwin` with the excludes and features of `xtask/src/platform.rs` |
| Arch package of the working tree | `makepkg -si` in `dist/arch`; the 32-bit game capture layer in `dist/arch/lib32` (multilib) |
| Install the game capture Vulkan layer for this user | `cargo xtask install-vk-layer` (the 32-bit one too where the i686 target links) |
| Draw every app page and state offscreen to PNG files | `cargo xtask gallery [DIR]` (`target/gallery` by default; the `ui-gallery` skill) |
| Regenerate the app's bundled UI font | `cargo xtask app-fonts` (needs fontTools and the Arch `inter-font` package) |
| Regenerate the overlay fonts | `cargo xtask overlay-fonts` (needs fontTools and the Arch `inter-font` and `ttf-jetbrains-mono` packages) |

`cargo xtask` runs from the repository root. CI (`.github/workflows/ci.yml`) runs the format
check, the comment scan, clippy and the tests on every push to `master` and every pull request,
on Linux, plus clippy and the tests of the portable crates on Windows (the host crates included)
and macOS.

Tests run on cargo-nextest, one process per test. `cargo xtask test` passes its arguments to
`cargo nextest run` and prints the tests that skipped at run time after the summary. There is no
`cargo test --doc` step: doc comments are banned, so no doctests exist.

Tests that need a GPU, a VAAPI render node or an NVIDIA driver skip when it is missing, writing
`skipped <test>: <reason>` to stderr and, when `RUSPLAY_SKIP_LOG` names a file, appending it there,
which is how `cargo xtask test` collects them past nextest's output capture. With
`RUSPLAY_REQUIRE_HW=1` a missing device fails the test instead; a device that exists but lacks a
codec, chroma or bit depth still skips visibly. The skip logic is `src/hardware.rs` in each crate
with such tests, included by path from that crate's integration tests.

Profiles: dev builds at `opt-level = 1`. Release uses thin LTO, one codegen unit, stripped
symbols and `panic = "abort"`. `profiling` is release with debug info, no stripping and unwinding
panics. `.cargo/config.toml` builds x86_64 with `target-cpu=native` (CI overrides it, see
`.claude/rules/tooling.md`) and defines the `xtask` alias.

Commits are `type: summary` with `feat`, `bugfix`, `chore`, `refactor`, `perf`, `docs` or `test`,
with no trailers or attribution lines. The full pre-commit procedure is the `check` skill.

## Roadmap

`docs/ROADMAP.md` indexes the work lists (`docs/FEATURES.md`, `docs/BUGS.md`,
`docs/PERFORMANCE.md`, `docs/QUALITY.md`). An item is deleted from its list in the same commit
that implements it. The format is in `.claude/rules/roadmap.md`.

## Rules

| File | Covers |
|---|---|
| `.claude/rules/style.md` | Code style: no comments, layout, imports, sync primitives, hashing |
| `.claude/rules/errors.md` | Error enums |
| `.claude/rules/dependencies.md` | Adding and versioning dependencies, pure-Rust policy, C-backed allowlist |
| `.claude/rules/roadmap.md` | Roadmap file format and upkeep |
| `.claude/rules/config.md` | Configuration tree, defaults, validation |
| `.claude/rules/auto.md` | Automatic settings: `auto` values, config version and migration, backend and device detection, format, frame rate and colour following the source and display |
| `.claude/rules/capture.md` | Portal and PipeWire capture |
| `.claude/rules/game-capture.md` | Game capture: the Vulkan layer, its socket protocol, `GameCapture` and the host's game/desktop switch |
| `.claude/rules/scaling.md` | GPU scaling kernels and pipeline |
| `.claude/rules/color.md` | End-to-end colour management: description, signalling, tone and gamut mapping |
| `.claude/rules/video-encode.md` | Encoder backends, chroma, latency settings, parameter passthrough |
| `.claude/rules/video-decode.md` | Decoder backends and presentation hand-off |
| `.claude/rules/audio.md` | Audio codecs, threads, resampling |
| `.claude/rules/networking.md` | Wire protocol and UDP transport |
| `.claude/rules/priority.md` | Thread scheduling for the host and client frame threads |
| `.claude/rules/driver-wrappers.md` | `rusplay-va` and `rusplay-cuda`: libva and libcuda wrappers shared by encode and decode |
| `.claude/rules/input.md` | Input forwarding and injection |
| `.claude/rules/clipboard.md` | Text clipboard sync: direction, limits, echo suppression, backends |
| `.claude/rules/ui.md` | The gpui desktop app |
| `.claude/rules/ui-design.md` | The app's visual system: palette roles, one accent, no shadows or pills, tabular figures, stable layouts, the contrast test |
| `.claude/rules/hostd.md` | Headless host binary: arguments and config discovery |
| `.claude/rules/client.md` | Client session: stages, feedback, frame hand-off and colour |
| `.claude/rules/host.md` | Host session: accept, stages, keyframes, GPU capture → encode pipeline |
| `.claude/rules/tooling.md` | `cargo xtask` and CI: commands, the comment scanner, the hook, the workflow |
| `.claude/rules/platforms.md` | Linux, Windows and macOS: what builds where, the cfg conventions, the stream window seam, checking |
| `.claude/rules/platform-win32.md` | The Windows stream window: child window, Raw Input capture, pointer lock, shortcut hook |
| `.claude/rules/platform-windows-host.md` | Hosting on Windows: DXGI capture, D3D12 shared textures and the NVENC hand-off, the desktop host, the hostd control endpoint |
| `.claude/rules/platform-appkit.md` | The macOS stream window: child `NSView`, event monitor capture, pointer lock |
| `.claude/rules/quality.md` | PSNR and XPSNR: the FFmpeg-exact XPSNR, its reference sequences, host sampling |

## Skills

`check` (full pre-commit run), `commit`, `add-dependency`, `add-crate`, `add-config-option`,
`xpsnr-reference`, `release-windows`, `ui-gallery`.
