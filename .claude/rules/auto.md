---
paths:
  - "crates/rusplay-config/**"
  - "crates/rusplay-core/src/format.rs"
  - "crates/rusplay-va/src/nodes.rs"
  - "crates/rusplay-cuda/**"
  - "crates/rusplay-encode/src/resolve.rs"
  - "crates/rusplay-decode/src/resolve.rs"
  - "crates/rusplay-capture/**"
  - "crates/rusplay-host/**"
  - "crates/rusplay-client/**"
  - "crates/rusplay-app/**"
---

# Automatic settings

A fresh install streams well without touching a setting: every value that depends on the machine,
the display or the source is `auto` by default and is worked out when it is needed. A pinned value
always wins over detection, and a pinned axis always outranks an automatic one.

## Config and migration

- `video.encoder.backend`, `video.decoder.backend`, `video.frame_rate`, `video.codec`,
  `video.pixel_format.chroma`, `video.pixel_format.depth` and
  `video.pixel_format.eight_bit_source` take `"auto"` (the default), and
  `video.color_mode` is `"source"` (default) or `"configured"`. The types are
  `rusplay-config/src/choice.rs` (`CodecChoice`, `ChromaChoice`, `DepthChoice`,
  `PixelFormatChoice`, `FrameRateChoice` written as `"auto"` or the usual table, `StreamColorMode`)
  plus `VideoEncoderConfig::Auto(AutoEncoderConfig { rate_control, params })` and
  `VideoDecoderConfig::Auto`. Code that needs a concrete value before negotiation reads
  `VideoConfig::stream_codec`/`stream_pixel_format`/`stream_frame_rate`, which give the pinned
  value or the documented placeholder (`UNNEGOTIATED_CODEC`, `UNNEGOTIATED_PIXEL_FORMAT`,
  `UNDETECTED_FRAME_RATE`); the host pins the negotiated values (`VideoConfig::pin_stream`,
  `use_frame_rate`) before it builds the encoder, so encoders never see `auto`.
- Config files carry `version = 6` as their first line (`CONFIG_VERSION`, written by
  `Config::to_toml_string`, removed before deserializing). A file without it is version 1, the
  shape the Settings page used to write in full, so its old shipped defaults cannot be told from a
  choice: `migrate::unpin_legacy_defaults` turns exactly those values into `auto` (a 60 fps rate,
  HEVC, 4:2:2, 8-bit, a VAAPI encoder on `/dev/dri/renderD128` with low power on, a VAAPI decoder on
  that node without CPU copy) and sets `color_mode` to `source` when `video.color` is the default,
  `configured` otherwise. Any changed value stays pinned. From version 2 on those values are read
  as written, so a value the user picks in the new UI is never unpinned. A file older than
  version 3 was written when debanding shipped with thresholds of 3.0 and no bound:
  `migrate::retune_legacy_deband` turns a `scaling.deband.threshold` or `chroma_threshold` of
  exactly 3.0 into the current default (the Settings page writes every field, so the old
  default sits in the file even if it was never touched), and `limit` takes its default as
  any absent key does. A file older than version 4 was written when the input repeat waited
  8 ms: `migrate::retune_legacy_resend_delay` turns an `input.resend_delay_ms` of exactly 8
  into the current default, for the same reason, and `migrate::drop_retired_keys` removes
  `network.bitrate_hint_max_kbps` from the parsed table before it is deserialized, since the
  option is gone (the host's configured bitrate is the hint ceiling, `host.md`) and an unknown
  key is otherwise an error. A file older than version 5 was written when chroma was upsampled with
  Lanczos3 by default: `migrate::guide_legacy_chroma_filter` turns a `scaling.upscale.chroma_filter`
  of exactly `lanczos3` into `luma-guided`, whose base filter defaults to the same Lanczos3
  (`scaling.md`). A file older than version 6 was written when luma anti-ringing was 0 for every
  display: `migrate::unpin_legacy_antiringing` removes a `scaling.upscale.antiringing` of exactly 0,
  which leaves it automatic (full for HDR, still 0 for SDR); from version 6 on a 0 is read as
  written. A newer version is `VersionUnsupported`.
  The Settings form converts through serde directly and never sees the version key.
- `video.auto_detect_wait_ms` (default 500, 0 to 10000) bounds how long the host waits for the
  first captured frame before it answers a client while the format or colour follows the source.

## Backends and devices

- `rusplay_encode::resolve(&VideoEncoderConfig, PreferredGpu { pci_bus_id, luid })` and
  `rusplay_decode::resolve(&VideoDecoderConfig, presenting_gpu)` turn `auto` into the first
  candidate whose `capabilities` answer a non-empty format set; a pinned config is returned as is,
  except a pinned Media Foundation encoder left at `adapter = "auto"`, which takes the preferred
  LUID so it encodes on the host's adapter.
  If nothing answers, the config stays `auto` and opening it is `NoEncoderAvailable` /
  `NoDecoderAvailable`. `open` and `capabilities` resolve an `auto` config themselves, so nothing
  panics or guesses.
- Candidates come from `rusplay_va::render_nodes()` (every `/dev/dri/renderD*` with its PCI address
  from `/sys/class/drm/<node>/device`, available without libva) and from CUDA
  (`Driver::device_count`, `Driver::pci_bus_id` through `cuDeviceGetPCIBusId`), and on Windows
  from DXGI (every non-software adapter's LUID and vendor, one Media Foundation candidate per
  adapter, pinned to it by LUID).
- Encoder order: hardware candidates on the host's wgpu adapter first (`Gpu::pci_bus_id`, matched
  case-insensitively, or `Gpu::luid` for Media Foundation), the rest in enumeration order (VAAPI
  nodes, then CUDA devices, then DXGI adapters), then SVT-AV1, x265, x264; the auto
  `rate_control` and `params` carry over. A Media Foundation candidate on an NVIDIA adapter
  (vendor `0x10de`) that would come before an NVENC candidate moves to just after the last NVENC
  one, since NVENC drives the same hardware with zero-copy input and more control; on AMD and
  Intel adapters Media Foundation on the host's adapter comes first. An NVIDIA node whose VAAPI
  driver only decodes answers an empty set and is skipped. `HostService::start` resolves once,
  after `Gpu::open`, so every session and the GPU hand-off plan see a concrete backend.
- Decoder order with a window: VAAPI nodes on the presenting GPU (no CPU copy), NVDEC on that GPU,
  Media Foundation on the presenting adapter (matched by LUID; other adapters are left out, since
  their shared textures cannot be opened on the presenting device), NVDEC elsewhere, VAAPI nodes on
  other or unknown GPUs with `copy_output` (their frames cross GPUs through the CPU), then
  software. Without a window: every VAAPI node in order, then NVDEC, then Media Foundation on every
  DXGI adapter in order (pinned by LUID), then software. A candidate is kept when its
  `capabilities` are not empty, which is how a Windows client with a DXVA decoder starts on the
  hardware and one without falls back to software. `StreamWindow::attach` resolves against the adapter it presents with and exposes
  the result as `StreamWindow::decoder`, which the app writes into the config it connects with, so
  the adapter check, the capability probe and every decoder open agree. `ClientSession` resolves
  once per connect for callers without a window.

## Stream format

- `FormatSet::best_for(FormatPreference)` ranks lexicographically: pinned codec, pinned chroma,
  pinned depth (each as `closest_to` always did), then the automatic depth, then the widest
  automatic chroma, then the automatic codec in AV1, HEVC, H.264 order, then the automatic depth's
  precision. An automatic depth is an `AutoDepth { source, deeper }`: for HEVC and AV1 every depth
  from `source` to `deeper` ranks as on target and the last key prefers `deeper`; H.264 (whose
  High 10 no GPU decodes) and any depth outside the span rank by distance as before. So a deeper
  depth never costs a wider chroma or a better codec, and with `deeper == source` the order is the
  old one. A fully pinned preference ranks exactly like `closest_to` (tested over many sets).
  `FormatPreference::configured(chosen)` fills the automatic axes from the choice, so an automatic
  axis never makes a stream a fallback.
- `rusplay_config::format_preference(codec, pixel_format, source_depth, hardware_encoder)` is the
  one mapping from config to preference, used by the host's negotiation (`StreamChoice`, with
  `VideoEncoderConfig::is_hardware` of the resolved encoder) and the Settings outlook (with the
  probed backend). An automatic depth targets the source: 10-bit when the latest captured frame is
  a 10-bit fourcc or carries PQ/HLG, 8-bit otherwise or before any frame (`SourceTraits` on the
  `CaptureFeed`, updated by the capture stage on every frame, so it survives sessions; an `All`
  composite counts as its canvas colour and its deepest display, `host.md`). With an
  automatic depth the capture offers its 10-bit formats first.
- `video.pixel_format.packed_chroma` (default false, host only) lets a host whose encoder has no
  4:4:4 send it packed in 4:2:0 (`PlaneLayout::Stacked`, `scaling.md`). Off, the host's `Hello`
  offers no packing and nothing else changes. `FormatOffer::best_for` (`rusplay-core`,
  `packing.rs`) is the ranking, shared by the negotiation and the Settings outlook:
  - A best native format that is 4:4:4 wins outright, so packing never replaces the real thing.
  - Otherwise every shared 8 or 10-bit 4:2:0 format whose codec both ends can pack competes as the
    4:4:4 it carries, in the usual order. Automatic chroma and a pinned 4:4:4 therefore pack, a
    pinned 4:2:0 never does.
  - What is agreed is a limit, the smaller of both ends' largest coded sizes per axis, not a yes for
    every size: the host packs a picture only while its coded size fits (`host.md`).
  - VAAPI hosts and VAAPI clients offer it. A decoder with planar output (software, NVDEC, VAAPI
    with `copy_output`) does not, and neither does Media Foundation, whose largest size is not
    probed (`video-packed-444-tuning` in `docs/FEATURES.md`).
  - It is off by default because it is a trade, and one that a client guiding chroma by luma
    (`scaling.md`) mostly wins at plain 4:2:0: `video-encode.md` has the numbers.
- An 8-bit source is deepened to `video.pixel_format.eight_bit_source` (`EightBitSourceDepth`:
  `auto` default, `eight`, `ten`); `auto` is 10-bit on a hardware encoder (VAAPI, NVENC, Media
  Foundation and an unresolved `auto` backend) and 8-bit on a software one. The reasons, measured on an RX 9070 XT:
  an 8-bit RGB source converted to 8-bit limited-range Y'CbCr cannot come back for 84% of RGB
  colours even through a lossless codec (up to 1.6 codes off, 52.9 dB), while at 10 bits every
  one round-trips (64.9 dB); the encoders do as well or better at 10 bits at the same bitrate
  (`video-encode.md`); and the GPU hand-off costs the same at both depths (`host.md`). On a
  software encoder the measured trade does not clear the bar, so `auto` leaves it at 8
  (`video-encode.md`, the software table): SVT-AV1 takes 25 to 63% longer at 10 bits, and x265,
  at 3 to 37% longer (typically 15%), loses 0.45 dB of chroma XPSNR on text at 2160p. x264 is
  unmeasured. The bar is a median 10-bit encode at most 25% above 8-bit at 1080p and 2160p,
  still within a 60 fps frame at 1080p when 8-bit is, and a luma or chroma XPSNR gain of at
  least 0.3 dB on some scene with no loss on another.
- While `StreamChoice::follows_source` and no frame has been seen, the control stage holds its
  `Hello` answer until the first frame or `video.auto_detect_wait_ms` after the session started.

## Frame rate

- The client announces the refresh of the display its window is on (gpui's
  `Window::refresh_interval`, converted to millihertz; `UNDETECTED_FRAME_RATE` when gpui knows
  none) and announces again when it changes; a pinned `video.frame_rate` is announced as is.
- With an automatic rate the host also waits for the client's `Display` before answering a monitor
  source, and sets `Shared::set_stream_rate` to `virtual_output::stream_rate`: the client's refresh
  capped at `capture.virtual_max_refresh_hz`, lowered to the source's refresh when that is slower.
  The source refresh is the negotiated PipeWire `framerate`, or `maxFramerate` when the stream is
  variable (KWin), published by the capture worker through `SourceRefresh`. Capture cadence,
  send pacing, the quality sampler and the encoder (`PipelineFactory::use_frame_rate`, before
  `build`) all read `Shared::frame_rate`, which is the virtual output's rate, else this stream
  rate, else the configured one. The rate is fixed for the session; a virtual output still follows
  live `Display` changes as before.

## Colour

- `video.color_mode = "source"` makes the stream colour the source's: `GpuPipeline` adopts each
  frame's `ColorSpace` (`follow_source_color`), drops the cached route so it is replanned (usually
  to the encoded path with no mapping) and reopens the encoder when the colour differs from the one
  it was opened with, which starts on a keyframe and announces a new `StreamFormat`. The client maps
  to its display as `color.md` describes. The capture then offers no colour preference, so a
  producer that can describe several encodings sends its own. `"configured"` keeps the previous
  behaviour: every source is converted to `video.color`, which is also the capture's preference.
