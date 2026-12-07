---
paths:
  - "crates/rusplay-capture/src/dxgi/**"
  - "crates/rusplay-capture/src/desktop.rs"
  - "crates/rusplay-scale/src/d3d12*"
  - "crates/rusplay-scale/src/export/d3d12.rs"
  - "crates/rusplay-scale/src/scrgb*"
  - "crates/rusplay-host/src/windows.rs"
  - "crates/rusplay-host/src/desktop.rs"
  - "crates/rusplay-host/src/gpu.rs"
  - "crates/rusplay-hostd/src/endpoint/**"
  - "crates/rusplay-encode/src/nvenc/**"
---

# Hosting on Windows

The Windows host runs the same `HostService`, sessions, negotiation and stages as Linux
(`host.md`); only the desktop source, the GPU hand-offs and the daemon's control endpoint differ.
On a real Windows 11 machine (a VM without a GPU) only `rusplay-hostd`'s start, discovery and PIN
pairing from a Linux client have run; the rest has not (`host-windows-live-check` in
`docs/FEATURES.md`). The unit tests run under Wine and the code cross-lints with `cargo xwin`.

## Capture (`rusplay-capture`, `dxgi` module, `cfg(windows)`)

- DXGI Desktop Duplication, not Windows Graphics Capture: it needs no WinRT, hands out the
  desktop image with dirty and pointer metadata, and duplicates in FP16 when the output is HDR.
  `capture.source` must be `monitor` (`check_source`, `SourceUnavailable` otherwise).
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
- Input (`input` feature): an `InputFeed` over `SplitSink<SendInputInjector, ViGEmGamepads>`
  built on the injector thread (neither is `Send`, `input.md`). A `DisplaySet::follow` listener
  sets the injector's `AbsoluteArea` to the selected output's desktop rectangle, or every
  output's for `All` (`area_for`, unit tested), so absolute pointer and touch land on the display
  the client sees. Without the feature `input.accept_remote` is `InputNotCompiled`.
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
