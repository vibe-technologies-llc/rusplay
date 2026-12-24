---
paths:
  - "xtask/**"
  - ".github/**"
  - ".cargo/config.toml"
  - ".config/nextest.toml"
  - ".claude/hooks/**"
---

# Tooling: `cargo xtask` and CI

- **Every repeated repository task is a `cargo xtask` command**, not a shell script. `xtask/` is a
  workspace member (`members = ["crates/*", "xtask"]`), so clippy, the tests and the style rules
  cover it like any crate. `cargo xtask help` lists the commands; `CLAUDE.md` maps them to tasks.
  A new procedure that is run the same way twice gets a subcommand in `xtask/src/cli.rs`, a
  function in `tasks.rs` (or its own module when it has logic worth testing), and a row in the
  `CLAUDE.md` commands table.
- **The alias builds xtask into `target/xtask`** (`.cargo/config.toml`:
  `run --quiet --package xtask --target-dir target/xtask --`). Its own build directory means
  `cargo xtask` never waits on the lock of a workspace build running at the same time, which the
  edit hook depends on. The alias resolves `target/xtask` against the working directory, so run
  it from the repository root; xtask itself always runs its children from the root it was
  compiled in.
- **xtask has the dependencies of a small tool only**: `lexopt` for arguments, `thiserror` for
  `XtaskError`, `tempfile` for the skip log and the font scratch directory, `zip` for the Windows
  release archive. Child processes go
  through `process::run` (inherits stdio) or `process::capture` (returns the output), both of
  which turn a failed start or a non-zero exit into `Spawn` or `CommandFailed`.
- **Exit codes**: 1 means `cargo xtask comments` found comments (`CommentsFound`); every other
  failure exits 2. The hook relies on the distinction.
- **The comment scanner (`xtask/src/comments.rs`)** is a line-by-line state machine, one per
  language: Rust and WGSL share the Rust one (strings, raw strings with their hashes, char and
  byte literals including `'"'` and `'\u{…}'`, carried across lines), TOML has its own (basic,
  literal and both multi-line strings). It reports `path:line: text` on stdout. With no files it
  walks the tree in sorted order, skipping every directory named `target` or `.git` and the
  root-relative `vendor`, `dist/arch/src`, `dist/arch/pkg`, the same two under
  `dist/arch/lib32` and `.claude/worktrees`.
- **`.claude/hooks/rust-edit.sh`** runs `rust-formatter` on an edited `.rs` file, then
  `cargo xtask comments <file>` on any edited `.rs`, `.wgsl` or `.toml` outside `vendor/`. Exit 1
  blocks the edit with the report; any other failure (xtask not compiling, for one) is a
  non-blocking warning, so a broken xtask never wedges editing.
- **`cargo xtask test`** creates a temporary file, passes it as `RUSPLAY_SKIP_LOG`, runs
  `cargo nextest run` (with the platform's workspace arguments only when no arguments are given)
  and then prints the sorted skips, even when tests failed. `--require-hw` sets
  `RUSPLAY_REQUIRE_HW=1`.
- **Platform sets (`xtask/src/platform.rs`)**: `cargo xtask lint` and the default
  `cargo xtask test` take their workspace arguments from `Platform::current()`. On Linux that is
  `--workspace --all-features`. On Windows it is `--workspace`, `--exclude rusplay-va`
  (`LINUX_ONLY_PACKAGES`) and `--features` with `PORTABLE_FEATURES`, `WINDOWS_CLIENT_FEATURES`
  (the Media Foundation decoder, left off macOS because there its `cros-codecs` dependency would
  be enabled and unused) and `WINDOWS_HOST_FEATURES` (NVENC, Media Foundation, WASAPI, input and
  FLAC for the host crates); on macOS it also excludes
  `HOST_PACKAGES` (`rusplay-capture`, `rusplay-encode`, `rusplay-host`, `rusplay-hostd`) and
  takes `PORTABLE_FEATURES` only. `--all-features`
  would turn on `ffmpeg` (libavcodec headers), `nvdec`, `vaapi` and `fuzzing`, which do not build
  there. Unit tests keep the lists free of excluded crates and Linux-only backends. A crate that
  becomes portable leaves its exclusion list, and a portable feature joins its feature list, in
  the same commit (`platforms.md`).
- **`cargo xtask install-vk-layer`** (`xtask/src/vklayer.rs`) builds `rusplay-vklayer` in release,
  copies the library to `$XDG_DATA_HOME/rusplay/` through a staged rename (a running game keeps
  its mapped copy) and writes the implicit layer manifest to
  `$XDG_DATA_HOME/vulkan/implicit_layer.d/` (`game-capture.md`). It then does the same for the
  32-bit layer when `rustc` has the `i686-unknown-linux-gnu` standard library and links an empty
  library for it; otherwise it says which of the two is missing (`X86Gap`) and still succeeds.
- **`cargo xtask package-windows`** (`xtask/src/package.rs`) builds `rusplay.exe` and
  `rusplay-hostd.exe` for `x86_64-pc-windows-msvc` in release with `WINDOWS_FEATURES` (through
  `cargo xwin` off Windows) and zips them with `LICENSE` and the font licences into
  `target/package/rusplay-<version>-windows-x86_64.zip` with the `zip` crate (deflate through
  zlib-rs, pure Rust). Signing is manual, the
  `release-windows` skill. gpui compiles its D3D11 shaders with `fxc.exe` only on Windows, so off
  Windows `GPUI_SHADERS_DIR` must name the `.cso` files of a Windows build. Before building, xtask
  checks that all sixteen are there and start with the `DXBC` magic (which refuses the empty
  placeholders of a debug cross build) and passes the directory on as an absolute path, since the
  build script runs elsewhere. Natively the variable is optional and checked the same way when
  set. The list mirrors `gpui_renderer_d3d11/build.rs`, and a test fails when the gpui pin moves.
- **CI is `.github/workflows/ci.yml`**: two Linux jobs in parallel on `archlinux:base-devel`
  containers, plus a `client` matrix job on `windows-latest` and `macos-latest`, because the build generates bindings against the system's libva, SVT-AV1, x264,
  x265 and FFmpeg headers and Arch carries the versions the code is written against (the same
  ones `dist/arch/PKGBUILD` builds with). `SYSTEM_PACKAGES` in the workflow is the one list of
  build dependencies; a backend that needs a new system library adds it there and to the
  PKGBUILD in the same commit.
  - `lint` installs nightly `rustfmt` and `rust-formatter` (from its git repository, since it is
    not on crates.io), then runs `cargo xtask fmt --check`, `cargo xtask comments` and
    `cargo xtask lint`.
  - `test` installs `cargo-nextest` from pacman and runs `cargo xtask test` with
    `NEXTEST_PROFILE=ci` (`.config/nextest.toml`: no fail-fast). The runners have no GPU,
    render node, NVIDIA driver or compositor, so the hardware tests skip and the skip list ends
    the log. Mesa still arrives as a dependency of the system packages, and wgpu would take its
    llvmpipe through EGL as an adapter; the GPU tests are not written for a software rasterizer
    (it lacks `rg32float` storage writes, among others), so the step sets
    `__EGL_VENDOR_LIBRARY_FILENAMES=/dev/null` and `VK_DRIVER_FILES=/dev/null` and no adapter is
    found. To reproduce the runner locally, run the tests under
    `bwrap --dev-bind / / --tmpfs /dev/dri` with those two variables; the clipboard `nested`
    tests then fail on the local compositor having no EGL, which the runner, without
    `XDG_RUNTIME_DIR`, skips. A test that panics there instead of skipping is a bug in its
    hardware check.
  - `client` installs stable Rust with clippy, `cargo-nextest` through `taiki-e/install-action`,
    and runs `cargo xtask lint` and `cargo xtask test` (`NEXTEST_PROFILE=ci`) with the portable
    sets above. It needs no system packages. The format check and the comment scan do not depend
    on the platform and stay in the Linux `lint` job. The Windows runner's only adapter is WARP
    (`DeviceType::Cpu`), which the GPU tests count as no adapter. Whatever the macOS runner
    offers is what its GPU tests see.
  - The Linux jobs set `RUSTFLAGS=-C target-cpu=x86-64-v3` (job `env`, not workflow `env`,
    because the flag is invalid on the arm64 macOS runner), replacing the `target-cpu=native` of
    `.cargo/config.toml`: `Swatinem/rust-cache` restores `target/` on whatever CPU the next
    runner has, and native code from a newer CPU would die there with an illegal instruction.
    It also sets `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0` to keep the build within
    the runner's disk and the cache small.
  - `cargo xtask check` locally runs the same steps after formatting, so a tree that passes it
    passes CI.
