---
paths:
  - "crates/rusplay-capture/src/dxgi/**"
  - "crates/rusplay-capture/src/desktop.rs"
  - "crates/rusplay-capture/src/window.rs"
  - "crates/rusplay-scale/src/d3d12*"
  - "crates/rusplay-scale/src/export/d3d12.rs"
  - "crates/rusplay-scale/src/scrgb*"
  - "crates/rusplay-host/src/windows.rs"
  - "crates/rusplay-host/src/desktop.rs"
  - "crates/rusplay-host/src/gpu.rs"
  - "crates/rusplay-hostd/src/endpoint/**"
  - "crates/rusplay-hostd/src/autostart*"
  - "crates/rusplay-hostd/src/autostart/**"
  - "crates/rusplay-encode/src/nvenc/**"
---

# Hosting on Windows

The Windows host runs the same `HostService`, sessions, negotiation and stages as Linux
(`host.md`); only the desktop source, the GPU hand-offs and the daemon's control endpoint differ.
On a real Windows 11 machine (a VM without a GPU) only `rusplay-hostd`'s start, discovery and PIN
pairing from a Linux client have run; the rest has not. The unit tests run
under Wine and the code cross-lints with `cargo xwin`.

## Capture (`rusplay-capture`, `dxgi` module, `cfg(windows)`)

- `capture.source` is `monitor` (Desktop Duplication, this section) or `window` (Windows Graphics
  Capture, the next one); `any` and `virtual` are `SourceUnavailable` (`check_source`).
- A display is captured with DXGI Desktop Duplication, not Windows Graphics Capture: it needs no
  WinRT, hands out the desktop image with dirty and pointer metadata, and duplicates in FP16 when
  the output is HDR.
- Both captures are a `DxgiCapture`: `DxgiCapture::spawn` starts the thread, `Feeds` (`feeds.rs`)
  holds its frame and cursor handoffs, failure, refresh and clock, and `FrameBuffers`
  (`buffers.rs`) copies a D3D11 texture, whole or from an origin, into the shared-texture pool or
  the read back bytes described below. A `FrameBuffers` has one size and format; a change of either
  makes a new one.
- `desktop_outputs()` lists every output attached to the desktop (`IDXGIOutput6::GetDesc1`):
  GDI device name, adapter name and LUID, desktop position and size, and an `OutputColor`
  (HDR when the colour space is `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`, the primaries,
  white point and luminances, and the SDR white level read through `QueryDisplayConfig` and `DisplayConfigGetDeviceInfo`,
  80 cd/m² per 1000 units, 80 when unknown). `OutputColor::describe` (`desktop.rs`, pure and unit
  tested) turns it into the frames' `ColorSpace`: SDR is sRGB/BT.709 full range; HDR is
  BT.2020 PQ with the SDR white level as reference white, the output's peak (when above it,
  else `video.color.hdr.peak_nits`) and the output's primaries and luminances as the mastering
  display.
- `DxgiCapture::open(output, DxgiOptions, hook)` runs the duplication on its own `rusplay-dxgi`
  thread (the hook runs first, as for PipeWire, so the host tunes it), on a D3D11 device of the
  output's own adapter. The process is made per-monitor DPI aware V2 first, since duplication
  needs it. Each acquired frame (50 ms acquire timeout, so the stop flag is seen) becomes a
  `Frame` in the usual single-slot `latest` handoff: `XR24` for an 8-bit desktop and `AB4H`
  (`SCRGB_FOURCC`, FP16 scRGB) for an HDR one, with the output's refresh published through
  `SourceRefresh`. A frame with `LastPresentTime == 0` is pointer-only and produces no frame.
- Two buffer paths, chosen by `ShmFallback` exactly like DMA-BUF and shared memory on Linux.
  Shared textures (default with `capture.prefer_dmabuf`): the frame is copied into one of four
  pooled shared textures created with `D3D11_RESOURCE_MISC_SHARED_NTHANDLE`, the device is
  flushed and waited, and the frame carries `FrameBuffer::SharedTexture { handle, allocation,
  lease }`, a duplicated NT handle, the pool slot's id and a lease that frees the slot when the
  frame drops; no free slot drops the frame. Read back: copy to a staging texture, map and copy
  the rows into a recycled `ShmBytes`.
- Access lost (a mode change, a UAC prompt, the secure desktop, a full-screen exclusive game)
  is `DuplicationLost`; the worker reopens the duplication every 200 ms, up to 50 times in a row,
  before failing the stream.
- The pointer comes from the duplication's pointer metadata (`PointerShape::bitmap` converts
  colour, masked colour and monochrome shapes to RGBA) into the same `CursorTracker` and cursor
  feed as PipeWire metadata, when `capture.cursor` is not `hidden`.

## Capturing one window (`dxgi/window/`, `window.rs`)

No Windows Graphics Capture session has run: Wine has none, so those calls are only cross-linted.
The pure decisions (`window.rs`, built and tested on every platform) are tested, and so are the window
listing, geometry and cursor reading, against a real window under Wine (skipped where none can be
opened). `host-windows-window-live-check` is the real run.

- Which window: `capture.window`, because Windows has no chooser. `choose_window` takes the frontmost
  window whose program's file name is that text (`.exe` optional), else the frontmost whose title
  contains it, ignoring case. `find_window` offers it the visible top-level windows that are not tool
  windows, not cloaked and not this process's own. A Store app's program is
  `ApplicationFrameHost.exe`, so it is named by title. No name is `CapturedWindowUnnamed` and no
  match `CapturedWindowNotFound`, both when the host starts.
- `DxgiCapture::open_window(WindowOptions, hook)` runs on its own `rusplay-window` thread, on a D3D11
  device of the adapter whose output shows the window (`output_showing`), with shared textures only
  when that is the host GPU (`gpu_luid`). `session.rs` holds the whole WinRT part: the item from
  `IGraphicsCaptureItemInterop::CreateForWindow`, a free-threaded frame pool of two frames, and one
  event that its `FrameArrived` and `Closed` handlers set. The process keeps the multithreaded
  apartment for good (`CoIncrementMTAUsage`), because the `windows` crate caches activation factories
  that would dangle once it is gone. A Windows without the API is `WindowCaptureUnsupported`.
- The picture is the client area, without title bar and borders (`WindowGeometry::picture`): the
  client rectangle's place inside `DWMWA_EXTENDED_FRAME_BOUNDS`, which is what the capture covers,
  clipped to the captured content and rounded down to even sides. So a client pixel is a picture
  pixel, and the pointer and `AbsoluteArea` need no other mapping. The geometry is read after the
  frame, so a frame can only be older than it, and then a newer frame follows. A side under 160 pixels gives no
  picture, since encoders refuse such sizes and that would end the host.
- Size following: a frame's `ContentSize` decides. The pool's surface is at least the output's size
  (`surface_for`), so resizing a window never touches the pool unless it outgrows its output; then the
  frame that shows it is still sent and the pool is recreated. The new picture size reaches the
  encoder like any capture resize (`host.md`).
- HDR: the pool is FP16 when the window's output is HDR and `B8G8R8A8` otherwise, with the colour
  description of `OutputColor::describe`, the same as for a display. `follow_output` looks the output
  up again when the window is on another monitor or `IDXGIFactory1::IsCurrent` says the displays
  changed, and recreates the pool when the format differs; a frame still in the old format is
  dropped. The device stays the first one when the window moves to a display on another adapter.
- Cursor (`CursorDelivery`): `hidden` captures none, `embedded` lets Windows draw it into the picture
  (`IsCursorCaptureEnabled`), and `metadata` sends separate updates, polled with `GetCursorInfo` on
  every frame and at least every 4 ms, positions relative to the client area. A pointer outside the
  window is still reported visible, so the client's `auto` pointer mode stays absolute and can bring
  it in; only a pointer the system hides is invisible. Before Windows 10 2004 the switch does not
  exist: the pointer is always in the picture and no updates are sent.
- The yellow border is switched off with `IsBorderRequired` (Windows 11; older ones keep it), and
  `MinUpdateInterval` is set to 1 ms so its default does not hold back a fast display. Both are
  ignored where the property does not exist.
- A minimised window delivers nothing and has no geometry: the last picture, area and pointer stay
  and the capture goes on when it is restored. If it is minimised when the host starts, the first
  picture comes when it is restored.
- A closed window is treated like a lost duplication: the worker looks for a match every 200 ms, up
  to 50 times, and goes on with the new window (a launcher followed by its game, a game that makes
  its window again), then fails the stream with `CapturedWindowClosed`, which stops the host.
- `open_window` also returns a `SourceArea`, which tells its follower the client area in desktop
  pixels whenever it changes.

## GPU (`rusplay-scale`, `rusplay-host`)

- `Gpu::request` on Windows takes the DX12 adapter whose LUID (`rusplay_scale::adapter_luid`)
  is the adapter of the output at desktop position (0, 0), and only then falls back to the
  high-performance request, so capture and encode normally share one GPU. `Gpu::luid` keeps the
  LUID; an output on another adapter is opened with `shared_textures` off and reads back.
- `SharedTextureImporter` (`d3d12.rs`) opens a capture's NT handle on wgpu's D3D12 device
  (`ID3D12Device::OpenSharedHandle`) and wraps it with `create_texture_from_hal`, cached by the
  frame's allocation id like the DMA-BUF importer. `XR24` imports as `Bgra8Unorm` with an sRGB
  view, so it takes the same routes as a Linux `XR24` DMA-BUF. `import_planes` does the same for
  a decoded `NV12`/`P010` texture from the client's Media Foundation decoder (`SharedPlanarFormat`,
  usage `TEXTURE_BINDING`, initial state common), returning `SharedPlanes` with its two plane
  views as `NormalizedPlanes` (`scaling.md`) and `release`, which records the transition back to
  common state at the end of the frame's command buffer.
- `ScrgbEncoder` (`scrgb.rs`, `scrgb.wgsl`) turns an FP16 scRGB texture into BT.2020 PQ in one
  compute pass (BT.709 to BT.2020 without adaptation, 1.0 = 80 cd/m², `scrgb_to_bt2020_nits`), the
  encoding the frame's `ColorSpace` already names, so the rest of the pipeline sees an ordinary
  PQ source. Shared-memory `AB4H` frames upload to an `Rgba16Float` texture and take the same pass.
- The NVENC hand-off on Windows exports D3D12 committed buffers with a shared NT handle
  (`export/d3d12.rs`, `MemoryHandle::SharedMemory`, `FrameBuffer::SharedMemory`), which NVENC
  imports into CUDA with `cuImportExternalMemory` as a `D3D12_RESOURCE` handle (dedicated); the layout, alignment and
  single-frame-in-flight rules are the Linux opaque-fd ones (`host.md`). NVENC loads
  `nvcuda.dll` and `nvEncodeAPI64.dll`. A capture `SharedTexture` handed to an encoder directly
  is `SharedTextureUnsupported`: frames always go through the GPU pipeline first.
- The other Windows hardware encoder is Media Foundation (`mediafoundation` feature,
  `video-encode.md`), for AMD and Intel and as NVIDIA's fallback; it takes CPU frames, so the
  pipeline reads back for it (`host-windows-encode-d3d11`).

## Host (`rusplay-host/src/windows.rs`)

- `open_desktop` (`desktop.rs`) is the platform entry the service calls: the portal on Linux,
  `windows::open` here. It captures the output at (0, 0) first, then the others in their order
  (`primary_first`), all of them with `capture.multiple_displays` and only the first otherwise,
  each a `DisplayEntry` with its desktop position and GDI name as the mapping id.
  There is no screen chooser and no restore token on Windows, so the app hides `Choose display`.
  With `capture.source = "window"` (`open_window`) the feed has the window as its only display, and
  `capture.multiple_displays` and `initial_display` do nothing.
- Input (`input` feature): an `InputFeed` over `SplitSink<SendInputInjector, ViGEmGamepads>`
  built on the injector thread (neither is `Send`, `input.md`). A `DisplaySet::follow` listener
  sets the injector's `AbsoluteArea` to the selected output's desktop rectangle, or every
  output's for `All` (`area_for`, unit tested), so absolute pointer and touch land on the display
  the client sees. For a captured window the area follows its client rectangle (`PointerArea::Window`,
  `SourceArea::follow`); before the first one (minimised at start) it is the primary display. Input
  goes to the desktop, not to the window: whatever is in front of the window gets the clicks, and the
  focused window gets the keys. Without the feature `input.accept_remote` is `InputNotCompiled`.
- Audio is `LoopbackCapture` (`wasapi` feature), the microphone the cpal virtual-cable output,
  the clipboard `Win32Clipboard` (`input` feature), and the discovery host name `COMPUTERNAME`.

## Daemon (`rusplay-hostd/src/endpoint/`)

- Windows has no `SO_PEERCRED`, so the control endpoint is a loopback TCP listener on
  `127.0.0.1:0` plus an owner-only file (`control.endpoint`, in place of `control.sock`) holding
  `<port> <token>`, the token 32 random bytes in hex. A client reads the file and sends the token
  line first; the server compares it in constant time before reading the request, and refuses a
  peer that is not loopback. The per-user profile ACL is what keeps the file private. A stale
  file is replaced only when its port refuses a connection (`AlreadyRunning` otherwise,
  `NotASocket` when it does not parse). The rest of the protocol is `hostd.md`'s.
- The runtime directory for the PIN file and the endpoint is `XDG_RUNTIME_DIR` when absolute,
  else `%LOCALAPPDATA%`, each followed by `rusplay/`.

## Start at logon (`rusplay-hostd/src/autostart/`)

- `rusplay-hostd autostart install|status|remove` manages one value, `rusplay-hostd`, under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, through the registry API: per user, no
  administrator rights, nothing enabled unless asked. A Run key over a scheduled task: it needs no
  COM and runs in the interactive session capture needs, and gives up restarting a daemon that
  failed.
- The value is `"<this exe>" --background [--config "<path>"]`, quoted by the
  `CommandLineToArgvW` rules (`command_line`, pure and unit tested on every platform). `install`
  makes the config path absolute and loads it first, and refuses a command over the 260 characters
  Windows documents for a Run value (`CommandTooLong`). Installing again replaces the value.
- `--background` points stdout and stderr at `%LOCALAPPDATA%\rusplay\hostd.log` (the runtime
  directory of the PIN file; emptied at each start, then appended to) and calls `FreeConsole`, so
  no console window stays. The program is a console one, so a window can show for an instant at
  logon. The log takes the place of journald and holds the pairing PINs the daemon prints, under
  the same per-user ACL as the control endpoint; `new-pin` prints one without reading it.
- `remove` deletes the value, the `StartupApproved\Run` value Task Manager writes beside it when
  the entry is switched off there, and the log. `status` does not read that switch, and neither
  does `install` clear it. A running daemon is left running.
- Only cross-linted and run under Wine: the registry round trip, the three commands, and the
  stored command line started by `wineboot` with spaces in both paths, its error reaching the log.
  Not seen on real Windows: the logon start itself, the console flash, and whether Windows
  Terminal as the default terminal closes its tab on `FreeConsole`.
