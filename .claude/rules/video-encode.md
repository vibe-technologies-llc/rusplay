---
paths:
  - "crates/rusplay-encode/**"
---

# Video encode

- `VideoEncoder` is the backend-neutral trait (`Send`, so a session can move it to its encode
  thread). `rusplay_encode::open` picks the backend from `VideoEncoderConfig` and returns
  `BackendNotCompiled` for a backend whose cargo feature is off. `reads_planes` says whether the
  encoder takes `encode_planes(&YuvFrame, timestamp)`, a borrowed view of planar samples with
  their own strides that it reads in place (VAAPI, whose `pack` is the only copy, and Media
  Foundation, which packs into its input buffer; the host's readback uses it so no intermediate
  `Frame` is filled); the others return `PlanesUnsupported`
  and take a `Frame`.
- Backend matrix:

  | Backend | Codecs | Chroma / depth | Input |
  |---|---|---|---|
  | VAAPI | H.264, HEVC, AV1 | 4:2:0; 4:2:2/4:4:4 HEVC and 4:4:4 AV1 where the driver exposes it; 10-bit HEVC/AV1, 12-bit HEVC | DMA-BUF import, zero copy; CPU frames uploaded |
  | NVENC | H.264, HEVC, AV1 | 4:2:0; 4:2:2 and 4:4:4 H.264/HEVC (8/10-bit) where the GPU reports it (4:2:2 and 10-bit H.264 on Blackwell); 10-bit HEVC/AV1; no 12-bit, no AV1 above 4:2:0 (SDK 13.0) | linear DMA-BUF or opaque Vulkan fd as CUDA external memory, zero copy; CPU frames uploaded |
  | Media Foundation (Windows) | H.264, HEVC, AV1 | 4:2:0 only; H.264 8-bit (High), HEVC Main/Main10, AV1 Main 8/10-bit where a hardware transform accepts it | CPU frames packed into NV12/P010 memory buffers |
  | x264 | H.264 | 4:2:0, 4:2:2, 4:4:4 (High 4:2:2 / High 4:4:4 Predictive), 8/10-bit | CPU |
  | x265 | HEVC | 4:2:0, 4:2:2, 4:4:4 (RExt), 8/10/12-bit | CPU |
  | SVT-AV1 | AV1 | 4:2:0 (Main profile) | CPU |

  Hardware chroma support is probed at runtime and reported as `ChromaUnsupported`, never
  silently downgraded.
- `rusplay_encode::capabilities(&VideoEncoderConfig)` answers, before any encoder is opened, which
  `(Codec, PixelFormat)` pairs the configured backend can produce, so a session can negotiate the
  stream format with the client. It walks every codec, chroma and depth: VAAPI opens
  `encoder.device` and runs the same profile, entry point and RT format queries as `open`
  (`select` in `src/vaapi/mod.rs`); NVENC loads the driver, opens a CUDA context and encode session
  on `encoder.gpu_index` and runs the same `Probe` as `open` (`src/nvenc/mod.rs`); Media
  Foundation enumerates and configures the adapter's hardware transforms with the same `select` as
  `open` (`src/mediafoundation/mod.rs`); x265 asks `x265_api_query` for each depth; x264 and SVT-AV1
  answer from the same `supports` predicates their `open` checks. A backend whose feature is off
  is `BackendNotCompiled`. Tests hold `capabilities` and `open` to the same answer for every pair.
  `Capabilities::format_set` is the same answer as a `FormatSet`, which the host session
  intersects with the client's decodable set (`host.md`). `Capabilities::packed_chroma` is the
  largest coded size per codec at which it can carry packed 4:4:4 (`auto.md`): VAAPI answers for HEVC
  and AV1 with the driver's `VAConfigAttribMaxPicture*` and the config's surface limits, the same
  `size_limits` the open encoder checks (8192x4352 on an RX 9070 XT, so 3840x2160, coded as
  3840x4336, just fits). Every other backend answers none.
- Defaults are low latency: no B-frames, no lookahead, one frame in flight, infinite GOP, and IDR
  only on explicit request (`request_keyframe`, driven by loss reports). Intra refresh is on by
  default where the backend has it, except in VAAPI HEVC and AV1, where it heals nothing (below).
- Loss recovery against a reference: `VideoEncoder` identifies its outputs by `OutputIndex`, the
  count of `Some` results `encode` returned since the encoder opened, from 0. `acknowledge(index)`
  says the client decoded that output on an unbroken chain (a candidate to keep as a long-term
  reference); `recover(last_good)` asks that the next output reference nothing newer than
  `last_good` and returns `Recovery::Reference(index)` naming the output it will reference
  (at or before `last_good`), after which no output between that one and the recovery frame is
  referenced again. VAAPI AV1 implements it with its long-term slots, VAAPI H.264/HEVC with two
  long-term pictures on the drivers it is verified on (both below), x264 with
  `x264_encoder_invalidate_reference` and SVT-AV1 with managed references (both under Software
  encoders); x265 and NVENC use the default implementation, and x264 and SVT-AV1 do the same when
  their configuration does not allow it: it requests a keyframe and returns `Recovery::Keyframe`, so behaviour stays
  that of a keyframe request; the software backends' tests hold it
  (`check_recovery_falls_back_to_a_keyframe`). A recovery is also a keyframe request while one is
  already pending. Remaining per-backend reference recovery is in `docs/FEATURES.md`
  (`video-ltr-*`).
  Bitrate changes are applied in place with `set_bitrate`, without re-creating the encoder.
- Reconstruction for quality metrics: `capture_reconstruction` arms the next output and returns
  whether the backend can; `take_reconstruction` then returns that output's reconstructed
  picture as a `rusplay_core::SamplePicture` (samples in the low bits, visible size), the
  picture the decoder outputs. A failed read is an error from `take_reconstruction`, never from
  `encode`, so the frame still goes out (`ReconstructionSlot` in `src/reconstruction.rs`). x264
  reads `x264_picture_t::img` of the output (`b_full_recon` set, NV12/NV16 or planar), x265 the
  output picture's planes, VAAPI the frame's reconstructed surface through `vaGetImage` and
  `format::unpack`, the exact inverse of `pack` (round-trip tested for every format). The
  hardware test `reconstruction_is_what_the_decoder_outputs` holds the VAAPI reconstruction
  bit-identical to `VaapiDecoder`'s output for H.264, HEVC and AV1, 8 and 10-bit (radeonsi, RX
  9070). SVT-AV1 reconstructs only with `video.encoder.reconstruction = true` (default off) and
  `low_latency`: it sets `recon_enabled`, which makes the library copy every reconstructed picture
  into an output queue that must be drained or the encoder blocks, so `Session::encode` drains it
  with `svt_av1_get_recon` after every packet into one reused buffer (planar, visible size,
  16-bit little-endian above 8 bits) and reads the last one when armed; that is a frame copy per
  frame inside the library and one more in Rusplay whether or not anything is sampled, which is
  why it is opt-in. Outside low delay the queue's pictures are in decode order with the library's
  own picture numbers, so it stays off there. `the_reconstruction_is_what_the_decoder_outputs`
  holds it bit-identical to rav1d at 8 and 10 bits. NVENC keeps the default, which answers false.
- The software encoders expose every library parameter: typed config fields for the common ones,
  plus `params` passed verbatim (`x264_param_parse`, `x265_param_parse`, SVT-AV1's
  `svt_av1_enc_parse_parameter`). Errors from parameter parsing name the key
  (`UnknownParameter`, `InvalidParameterValue`).
- Default stream chroma is 4:2:2, to avoid the soft look of 4:2:0 on text and UI edges.
- Every backend signals `video.color` in the bitstream: the H.273 codes and range in the VUI or
  AV1 `color_config`, and, when `video.color.hdr` has them, the ST 2086 mastering display colour
  volume and CTA-861.3 content light level as SEI (H.264/HEVC, payload types 137 and 144) or
  metadata OBUs (AV1, types 2 and 1); VAAPI and NVENC H.264 attach them to every keyframe, NVENC
  HEVC/AV1 hand them to the driver's native fields and Media Foundation has them inserted into
  its keyframes (both below). `src/hdr.rs` turns a
  `MasteringDisplay` into `St2086` units (G, B, R, white in 0.00002 steps; luminance in 0.0001
  cd/m²). `src/hdr/payload.rs` converts them to AV1 fixed point with `av1_fixed_point` (0.16
  chromaticities, luminance 24.8 and 18.14) and builds the message bodies: `sei_payload` (ST 2086
  order, big-endian), `av1_payload` (R, G, B, white) and `content_light_payload`.
  `src/hdr/message.rs` wraps them for VAAPI and Media Foundation as one SEI NAL (`sei`) or as
  metadata OBUs (`metadata_obus`), over the NAL and leb128 writers of `src/bitstream.rs`;
  `src/units.rs` is the reading side (start codes, NAL ends, OBU sizes).
  `src/obu.rs` holds the AV1 temporal delimiter and `AccessUnit`, which both backends use to copy
  the driver's output once into a `Vec` and write the delimiter in front of it when the driver's
  first byte is not one, so the delimiter costs no second copy. That `Vec` comes from the
  session's `FramePool` (`src/pool.rs`) and travels in the `EncodedFrame` as a
  `FrameBytes::recycled`, which hands the `Vec` back to the pool when the frame is dropped
  wherever that happens (the host's send stage), so a steady stream reads back into the same few
  buffers and allocates nothing per frame; the pool keeps at most four idle buffers and a clone
  or `into_vec` detaches from it. Each backend
  has a parameter-mapping test and a test that encodes BT.2020 PQ with Display P3 mastering
  metadata (`hdr::fixtures::hdr10_color`) and decodes it with `rusplay-decode` (VAAPI for
  H.264/HEVC, rav1d and VAAPI for AV1), expecting `DecodedFrame::color` to report all of it.

## Software encoders

- Application order of settings: preset and tune, then the low-latency defaults, then the user's
  `params`, then the typed fields. A user param overrides a low-latency default, and a typed field
  (resolution, frame rate, chroma, depth, bitrate, threads, colour description) overrides a param.
  `open` parses every param once, even when the resolution is still unknown, so a bad key fails at
  open and not on the first frame.
- With `video.resolution` unset, the library encoder is opened on the first frame at that frame's
  resolution. A later frame of another size is `FrameResolutionMismatch`.
- HDR metadata is a typed field: x264 fills `mastering_display` and `content_light_level` in
  `x264_param_t` directly; x265 gets `master-display` (`G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)` in
  ST 2086 integers) and `max-cll` (`cll,fall`) through `x265_param_parse`; SVT-AV1 gets
  `mastering-display` (the same shape with chromaticities and nits as decimals) and
  `content-light` through `svt_av1_enc_parse_parameter`, which stores the values big-endian in
  `mastering_display`/`content_light_level` (the test reads them with `from_be`).
- Rate control is CBR-like: the typed bitrate is also the VBV max rate, with a buffer of
  `video.vbv_frames` frames (default 2, at least 1, every backend reads it from `VideoConfig`).
  `set_bitrate` rescales the VBV values the encoder currently runs
  with, so a user override of the buffer keeps its ratio. SVT-AV1's low-latency mode takes the
  same frames as milliseconds at the frame rate, floored at 40 ms with the starting level half
  of it (at least 20 ms), so a one-frame buffer at a high frame rate stays at the floor.
- x264 runs CFR with a frame-counter pts. Variable-frame-rate input makes x264 hold one frame
  back to compute its duration, which breaks the one-in-one-out rule. A ledger maps the counter
  back to the capture `Timestamp`.
- x265 reaches the library through `x265_api_query(bit_depth, X265_BUILD)`, which selects the
  8, 10 or 12-bit build at run time; a library without that depth reports `BitDepthUnsupported`
  and a struct-size mismatch with the headers reports `LibraryIncompatible`. The capture
  timestamp in microseconds is the picture pts. Frame threads are pinned to one so each picture
  comes out of the call that submitted it. Only IDR slices count as `keyframe`.
- SVT-AV1 is 4:2:0 only (other chroma is `ChromaUnsupported`) at 8 or 10 bits. `low_latency`
  selects CBR, the low-delay prediction structure (`pred-struct=1`), no lookahead, no scene-cut
  keyframes, IDR-only random access and `rtc`, and the flat structure where managed references are
  taken (below); with it off the library defaults apply and frames
  may come out several calls late. In low-delay mode `svt_av1_enc_get_packet` blocks until the
  frame just sent is out, which is what keeps one frame in flight; outside it the call is polled
  and any queued packets are returned one per `encode`. A host cannot time that blocking call out,
  so the build requires SVT-AV1 4.3.0 (`atleast_version` in `build.rs`, `dist/arch/PKGBUILD`):
  4.2.0 can wait in it forever at `hierarchical_levels` 0, and it crashes when one process runs
  encoders of different sizes or prediction structures. Forced keyframes are a key picture type
  on the input; the library's `force_key_frames` stays off in both modes, because it is refused
  with VBR (random access could not open at all) and cleared in low delay
  (`tests/svt_random_access.rs`). `set_bitrate` attaches a
  `RATE_CHANGE_EVENT` to the next input picture. `threads` maps to `level_of_parallelism`
  (1 to 6, not a thread count). `svt_av1_enc_parse_parameter` does not tell an unknown key from
  a bad value, so both are `InvalidParameterValue` naming the key and value. The library's
  logging is global and finalised by the first `svt_av1_enc_init_handle`, so `svt_av1/log.rs`
  registers `svt_av1_set_log_callback` once (`parking_lot::Once`) before any handle exists. The
  callback formats the message with `vsnprintf` (the bindgen `va_list` pointer is passed straight
  through) and writes `svt-av1 <level> <tag>: <message>` to stderr when the level is at or below
  `log_level` (`off`, `fatal`, `error`, default `warn`, `info`, `debug`); the banner is an info
  message, so the default drops it. The threshold is process-wide and the last encoder opened
  sets it. The library still applies its own `SVT_LOG` filter before the callback runs, so
  `debug` output needs that variable set by the user. Dropping an initialised handle sends
  EOS and drains the encoder first, because `svt_av1_enc_deinit` logs an error otherwise.
- x264 reference recovery (`x264.rs`): `recover(last_good)` calls
  `x264_encoder_invalidate_reference(pts)` with the pts of the output after `last_good`, which
  makes x264 forget that frame and every later one and reference what is left of its DPB; it
  forces an IDR only when nothing is left, which the encoder avoids by checking first.
  The header says the call is incompatible with B-frames and intra refresh, and recommends
  `i_dpb_size`. The encoder offers it (`recovery_frames`) only when the effective parameters
  have no B-frames, no intra refresh, no lookahead (`rc-lookahead`, `sync-lookahead`) and no
  frame threading (sliced threads or one thread, which the low-latency defaults give), and
  then raises `i_dpb_size` to 8 frames (`RECOVERY_DPB_FRAMES`, fewer when the level's DPB
  limit in macroblocks leaves less, 5.1 when the level is auto, never below `ref`), so the
  reference needs no `ref` above 1 and motion estimation is not slowed. The default
  configuration has intra refresh on, so it keeps the IDR fallback; recovery is turned on with
  `params = { intra-refresh = "0" }`. `ReferenceWindow` mirrors the DPB: the pts of the last
  `frames` outputs and the output index of the last keyframe; `last_good` outside that window
  (older than the DPB, or before an IDR, which empties it) is refused and answered by a
  keyframe. `acknowledge` is a no-op (x264 keeps a sliding window, no long-term slots). The
  hardware test `a_stream_with_dropped_packets_decodes_after_recovery_without_an_idr` drops
  packets after output 14 and 12, decodes the rest through `rusplay-decode`'s VAAPI decoder
  (needs the `vaapi` feature and a render node) and checks 34 dB luma PSNR and no IDR, and
  `the_same_loss_without_recovery_does_not_decode` shows the stream without `recover` fails.
- SVT-AV1 reference recovery (`svt_av1/anchors.rs`, `Anchors`) uses the library's managed
  references: `max_managed_refs` 2 and the `REF_STORE_EVENT`, `REF_CLEAR_EVENT` and
  `REF_USE_EVENT` private-data nodes (`PictureEvents`, chained with the rate change on the input
  picture; the payload's `pic_id` is the `OutputIndex` plus one, because zero is reserved). STORE
  locks the current reconstruction, USE predicts the picture from that anchor only and refreshes
  every unlocked slot, CLEAR releases one, and the library applies CLEAR before STORE, so a
  replaced anchor costs one input. A keyframe releases all, including one the library chose, so
  `commit` takes the output's own `keyframe`.
  - Policy, that of `vaapi/av1.rs`: two anchors, one replaced every 8 outputs
    (`ANCHOR_INTERVAL`), never the newest acknowledged one, and the other only once it is
    acknowledged, no ack has come at all, or it waited 40 outputs (`ANCHOR_STALE`).
    `recover(last_good)` picks the newest anchor at or before `last_good` within 60 outputs
    (`MAX_RECOVERY_DISTANCE`, below half of the library's 7-bit order hint), and the next input
    USEs it and CLEARs the newer anchor. With `last_good` the newest output nothing is sent.
    The library drops an event it cannot apply with an error line and no error code, so `Anchors`
    mirrors its slots, which `random_losses_never_send_the_library_an_event_it_drops` holds.
  - Events count only on base-layer pictures, so this needs `hierarchical_levels` 0
    (`FLAT_STRUCTURE`), set before the user's `params`. A param that raises the levels turns
    managed references off. The flat structure also evens out frame sizes: against the library's
    own 2 levels (FFmpeg's libsvtav1, presets 8 and 10, three synthetic 720p60 clips at 8 Mbps), its
    largest frame after the first ten was 5 to 49% smaller, with luma XPSNR between 0.4 dB lower
    and 0.3 dB higher.
  - `svt_av1_enc_set_parameter` refuses managed references for presets below 9 (more than two
    references) and with switch frames. `Session::open` then opens again without them and
    without the flat default, and `recover` is a keyframe; the library's refusal is one error
    line in the log.
  - Managed references put frame ids in the bitstream, which rav1d and the VAAPI decoder both
    take. `a_stream_with_dropped_packets_decodes_after_recovery_without_a_keyframe` (needs the
    `vaapi` feature for the shared helpers) decodes through both, and
    `repeated_recoveries_decode_to_the_encoders_own_reconstruction` holds rav1d's output
    bit-identical to the encoder's across six losses.
- x265 has no reference recovery. The public API (`x265.h`, 4.3) offers `x265_encoder_intra_refresh`
  (starts a new intra refresh sweep, which needs `bIntraRefresh` and heals the picture over a
  whole sweep rather than at the next frame, so it cannot honour the contract that the next
  output references only frames at or before `last_good`) and no call that invalidates
  references or pins a long-term picture; `x265_get_ref_frame_list` and `x265_set_analysis_data`
  are for analysis reuse. x265 keeps the keyframe fallback.
- Bindings are generated at build time from the system headers (see
  `.claude/rules/dependencies.md`). Each library handle lives in a safe wrapper with a `Drop`
  that closes it, and the only `unsafe` blocks are the FFI calls inside those wrappers.

## VAAPI (`vaapi` feature)

- `VaapiEncoder::new(&VideoConfig, &VaapiConfig)` opens `encoder.device` (the node `auto`
  detected, or `/dev/dri/renderD128` for a pinned VAAPI encoder left at its default, `auto.md`)
  with `vaGetDisplayDRM`. libva is reached through `rusplay-va` (bindgen
  bindings re-exported as `ffi`, and the owning display, config, context, buffer, surface and image
  wrappers shared with `rusplay-decode`); `src/vaapi/va.rs` keeps only what is encode specific:
  the `EncoderContext` extension (misc and packed-header buffers, the coded buffer), `CodedBuffer`
  reading, `PackedHeader`, and the surface constructors that map `SurfaceFormat` and a DMA-BUF
  import onto `rusplay-va`. The only `unsafe` besides `rusplay-va` is the bitfield setters of the
  parameter structs and the coded-buffer segment walk. Errors are `EncodeError::Va(VaError)`,
  transparent over `rusplay-va`. The VA objects share an `Rc<Display>`, all reachable only through
  the encoder, which is why `VaapiEncoder` is `Send` by an `unsafe impl`.
- Profile choice (`select` in `src/vaapi/mod.rs`): H.264 is 4:2:0 8-bit only, High, then Main,
  then Constrained Baseline; HEVC takes the profile of the format (Main, Main10, Main12,
  Main422_10 for 8- and 10-bit 4:2:2, Main422_12, Main444, Main444_10, Main444_12); AV1 is Profile 0
  for 4:2:0 and Profile 1 for 4:4:4, 8 or 10 bits. `low_power` prefers `VAEntrypointEncSliceLP` and
  falls back to `VAEntrypointEncSlice` (the other way round when off). A candidate counts only when
  the driver lists the profile, the entry point and the RT format; otherwise the open fails with
  `ChromaUnsupported` (chroma above 4:2:0), `BitDepthUnsupported` (more than 8 bits) or
  `CodecUnsupported`. A rate-control mode missing from `VAConfigAttribRateControl` is
  `RateControlUnsupported`; a size outside `vaQuerySurfaceAttributes` and
  `VAConfigAttribMaxPicture*` is `ResolutionUnsupported` (radeonsi on RDNA 4: HEVC from 384x128,
  AV1 from 320x128, H.264 from 96x32).
- Chroma siting reaches the encoders through `open_sited(config, siting)` (`open` is `open_sited` with `ChromaSiting::Left`, for capability probes and tests; the host always calls `open_sited` with `scaling.chroma_siting`). `ChromaSiting::vui_chroma_location` (0 left, 1 centre) goes into the VAAPI H.264/HEVC VUI `chroma_loc_info_present_flag` and both field types, NVENC `chroma_sample_location_*`, x265 `chromaloc` and x264 `i_chroma_loc`; `av1_chroma_position` (vertical for left, unknown for centre, which AV1 cannot express) goes into the VAAPI sequence header, NVENC `chromaSamplePosition` and SVT-AV1 `chroma_sample_position`. x264 only writes the location when it is non-zero, so a left-sited x264 stream leaves it unsignalled. Whatever the bitstream cannot say, `StreamDescription::siting` carries.
- Colour codes in the VUI and AV1 `color_config` are the H.273 codes from `rusplay-core`
  (`ColorPrimaries::h273_code`, `TransferFunction::h273_code`, the resolved
  `MatrixCoefficients`); custom primaries have no code and fail at open with
  `ColorPrimariesUnsignalable`.
- Rusplay writes the headers and hands them to the driver as packed headers wherever
  `VAConfigAttribEncPackedHeaders` allows: VPS+SPS and PPS for HEVC, SPS and PPS for H.264, the
  slice header of every picture for both, the AV1 sequence header on keyframes and the frame header
  OBU on every frame. HDR metadata goes as `VAEncPackedHeaderRawData` (`RAW_DATA` is requested
  with the others) on keyframes, in bitstream order (`packed_buffers` takes `(PackedKind, header)`
  pairs and submits them in the order given): one SEI NAL holding both messages after the PPS and
  before the slice header for H.264/HEVC (`src/hdr/message.rs`), and the metadata OBUs between the
  sequence header and the frame header for AV1, converted to AV1 fixed point (0.16 chromaticities
  in R, G, B order, 24.8 and 18.14 luminance). radeonsi writes raw headers into the output
  verbatim. radeonsi depends on it: it emits parameter sets only when a packed slice
  header is present, takes `nal_unit_type`/`nal_ref_idc` from that slice header, and reads VUI
  (colour description, range, timing) and cropping from the packed SPS. The AV1 frame header has a
  two-byte `obu_size` and fills the `bit_offset_*`/`size_in_bits_*` fields for drivers that patch it
  in place (Intel); radeonsi parses it and writes its own. The AV1 render size is always coded,
  because radeonsi pads the coded frame (to 8x2 on VCN 5, 64x16 on VCN 4) and keeps the captured
  size only as the render size.
- Stream structure: P frames with a single active reference (the previous frame, the long-term
  frame right after it was marked or on a recovery frame), over `long_term::RECONSTRUCTED_SURFACES` (4) reconstructed surfaces, each
  picture taking the first one no reference holds (AV1: four, see the AV1 reference slots below); a keyframe on the first frame and on `request_keyframe` only. Intra
  periods in the sequence parameters are `0xffff`, since the picture type of every frame is set by
  Rusplay. H.264 uses POC type 2, a 16-bit `frame_num`, `max_num_reorder_frames` 0 and
  `max_num_ref_frames` = `max_dec_frame_buffering` = 3; HEVC uses 64x64 CTBs, 8x8 minimum CBs,
  `sps_max_dec_pic_buffering_minus1` and `vps_max_dec_pic_buffering_minus1` both
  `long_term::RECONSTRUCTED_SURFACES - 1` (3) with long-term references and 1 without (H.265
  requires the two equal when `vps_base_layer_internal_flag` is set), two SPS short-term RPSs ({-1} and the empty set) and no
  temporal MVP (the VA parameters carry the unwrapped picture order count since the
  last IDR, saturated to `i32`, as libva expects, and only the slice header keeps its 8-bit
  LSB, `log2_max_pic_order_cnt_lsb_minus4` 4); AV1 uses 8-bit order hints, refreshes slot 0 from LAST
  (`primary_ref_frame` 0) and one tile unless the size forces more.
- AV1 reference slots (`vaapi/av1.rs`, `Av1Stream`): slot 0 holds the previous frame, slots 1 and 2
  are long-term slots, and the stream tracks each slot's surface and `OutputIndex`; a keyframe
  fills all three. Every 8 frames (`LONG_TERM_INTERVAL`, counted from the newest long-term slot)
  one long-term slot is refreshed alongside slot 0 (`refresh_frame_flags`): the slot that is not
  the newest acknowledged one, and only when its frame is acknowledged already, no ack has come at
  all, or it waited 60 frames (`LONG_TERM_STALE`) for one. `recover(last_good)` picks the newest
  held slot at or before `last_good` within 120 frames (`MAX_RECOVERY_DISTANCE`, below the 8-bit
  order hint's half range) and codes the next frame with every `ref_frame_idx` on it and only slot
  0 refreshed; slots holding a frame newer than the reference are forgotten. With nothing held it
  returns `None` and the encoder forces a keyframe. Each reconstruction uses the first of four
  surfaces no slot holds, and `reference_frames` lists every held slot, because Mesa's VA frontend
  evicts DPB entries missing from it. Mesa maps `reference_frames`/`ref_frame_idx` and
  `ref_frame_ctrl_l0` onto the VCN DPB, and radeonsi rewrites the frame header with the
  `refresh_frame_flags` and `ref_frame_idx` it parsed from Rusplay's, so the reference structure is
  Rusplay's on radeonsi. The hardware tests (`av1_recovers_*`, checked on Mesa 26.2.5, RX 9070)
  decode through rav1d a stream with the frames between the reference and the recovery frame
  dropped; the same stream without the recovery frame does not decode. A temporal delimiter is
  prepended when the driver output lacks one, so every AV1 packet is a temporal unit.
- H.264/HEVC long-term reference (`vaapi/long_term.rs`, `LongTermReferences`, shared by both
  streams): the stream holds the previous frame and two long-term slots (`LONG_TERM_SLOTS`), four
  reconstructed surfaces counting the current one. A keyframe is long-term in slot 0 at once and
  the first frame after it fills the empty slot 1, as does any frame after a recovery that forgot
  a slot. Otherwise the AV1 rule picks the slot (`marking_slot`): the slot holding the newest
  acknowledged frame is kept while it is within `MAX_RECOVERY_DISTANCE` (older, `recover` could
  not use it), the other is replaced every 8 frames (`LONG_TERM_INTERVAL`, counted
  from the newest slot), when its frame is acknowledged, no ack has come at all, or it waited 60
  frames (`LONG_TERM_STALE`). So nothing is held for more than `MAX_HELD_DISTANCE` (129) frames,
  even when acknowledgements stop (`nothing_held_is_older_than_the_held_distance` drives the
  policy with random acknowledgements, outages and recoveries). The frame after a candidate references the newest slot as long-term,
  and `recover(last_good)` picks the newest slot at or before `last_good` within 120 frames
  (`MAX_RECOVERY_DISTANCE`), so a loss reported while the newest candidate is unacknowledged and
  newer than `last_good` recovers from the older slot. It forgets the previous frame and the slots
  newer than the reference (the reference lists and the RPS no longer name them), and codes the
  next frame against it, not marked unless it refills a forgotten slot; otherwise `None` and the
  encoder forces a keyframe. `recover` also returns `None` when a slot's first frame since the
  keyframe is newer than `last_good`: that frame may be the one the decoder never received, and
  a decoder holding one long-term frame and two short-term ones would be over its DPB when the
  slot is next filled. The H.264 DPB arithmetic: with both slots filled from frame 1 on, a
  candidate only replaces a long-term frame (previous short-term + 2 long-term = 3 =
  `max_num_ref_frames`), and a sliding window frame drops the older short-term one, so no frame
  needs an MMCO 1. Filling an empty slot with a candidate while two short-term frames
  are held makes 4 references; radeonsi VCN decode through `VaapiDecoder` then corrupted every
  later frame (ffmpeg decoded it, discarding one).
  - H.264: the IDR sets `long_term_reference_flag` (so `MaxLongTermFrameIdx` is 0 without an MMCO
    4), a candidate sets `adaptive_ref_pic_marking_mode_flag` with MMCO 4
    (`max_long_term_frame_idx_plus1` 2, which the IDR's `MaxLongTermFrameIdx` 0 needs before slot 1
    exists and which later candidates repeat harmlessly) and MMCO 6 with the slot's index, which
    frees the old long-term frame there, and a frame referencing the long-term frame writes
    `ref_pic_list_modification` idc 2 `long_term_pic_num` = the slot because the initial list starts with
    short-term frames. Non-candidates use the sliding window, which keeps long-term frames.
    `gaps_in_frame_num_value_allowed_flag` is 1 so a recovery frame's `frame_num` jump over the
    lost frames conforms; the numbers keep counting through a loss, so `frame_num` and POC stay
    the encoder's. `max_num_ref_frames` 3 needs MaxDpbFrames 3 at the picture size: every level holds
    it at its largest picture except level 1.1 (900/396 is 2), so `H264Stream::new` steps a picture
    above 300 macroblocks up to level 1.2 (`level::select_if` with `MAX_DPB_MBS`).
  - HEVC: every P slice lists the held long-term slots in `num_long_term_pics` with `poc_lsb_lt`
    (no SPS candidates, `num_long_term_ref_pics_sps` 0, and no `delta_poc_msb`), `used_by_curr_pic_lt_flag` 1 on the one it references
    and 0 on the other, with `short_term_ref_pic_set_idx` 1 (the empty set) when it references a
    long-term frame. A recovery frame lists only the picture it predicts from and drops the other
    slot: a picture named in the set and missing from the decoder makes the frame undecodable
    even when prediction does not use it. A decoder that missed the frames
    after a candidate still finds the one picture that remains, since the long-term lookup
    matches any reference picture.
    A decoded picture buffer of 4 is below the smallest level limit of 6.
  - The HEVC picture order count LSB is 8 bits (`LOG2_MAX_POC_LSB`) because Mesa 26.2 parses the
    packed slice header into `pipe_h265_enc_slice_param`, whose `poc_lsb_lt` is a `uint8_t`
    (`p_video_state.h`), and radeonsi writes it back at the SPS width: with the former 16-bit
    LSB every long-term reference from POC 256 on named a picture the decoder never had
    (`Could not find ref with POC`), corrupting every session after about four seconds at 60 fps.
    An 8-bit LSB is exact through that field. It is safe without `delta_poc_msb` because no two
    pictures the decoder holds are 256 or more apart (`MAX_HELD_DISTANCE`), and a recovery
    frame's POC MSB is derived correctly because it is at most `MAX_RECOVERY_DISTANCE` (120,
    under half the LSB range) after its reference; both are compile-time assertions in
    `vaapi/hevc.rs`. `h26x_long_term_references_survive_past_the_order_count_lsb_range` (1100
    frames, losses past POC 256 and 512 and acknowledgements stopping at 600) decodes clean
    through `VaapiDecoder` and FFmpeg; with the 16-bit LSB it fails at frame 258.
  - The VA parameters list exactly the frames kept (`ReferenceFrames`/`reference_frames`), since
    Mesa evicts the others, with `CurrPic` flagged long-term on a marked frame (H.264 `frame_idx`
    the long-term index).
  - radeonsi follows this: Mesa parses the packed slice header, including MMCO, list modification,
    the long-term RPS and the SPS gaps flag, and rewrites them verbatim except `poc_lsb_lt`, which
    it narrows to 8 bits (above) (`frontends/va/picture_h264_enc.c`, `picture_hevc_enc.c`, `radeon_enc_slice_header*`), and
    the firmware predicts from the `reference_picture_index` Mesa takes from `RefPicList0`; its own
    marking does not get in the way on the encode side. Checked on Mesa 26.2.6, RX 9070 (VCN 5):
    `ffmpeg -bsf:v trace_headers` shows Rusplay's marking in the driver's output, and the
    `h26x_*` hardware tests (`h26x_recovers_from_the_older_slot_while_the_newest_candidate_is_unacknowledged`
    is the two-slot case, recovering from slot 0 with the candidate in slot 1 lost, then
    refilling slot 1; `trace_headers` shows MMCO 4 and 6 and `num_long_term_pics` 2 in the driver's
    output) drop frames, recover and decode the survivors through `VaapiDecoder`
    and through the `ffmpeg` binary (which must report no error) at 34 dB against the source, with
    intra refresh on and off, H.264 High, HEVC Main and Main10, repeated losses and acknowledgements
    included. The recovery frame decodes at 54 dB (H.264) and 61 dB (HEVC); the control stream
    without a recovery frame decodes that frame at 18 dB (H.264), and `VaapiDecoder` refuses the
    HEVC one with `ReferenceMissing`. Not checked: NVDEC as the client
    decoder.
  - `driver_honours_long_term` (the `vaQueryVendorString` text) gates all of it to what was
    verified: radeonsi, `gfx12`, Mesa 26.2 or newer. Another driver, GPU generation or older Mesa
    gets the former stream structure, one short-term reference (`max_num_ref_frames` 1, no
    long-term syntax), and `recover` is a keyframe, so a driver that rewrites or ignores the
    marking cannot produce a silently corrupt stream. `StreamInfo::long_term_references` carries
    the answer into the writers. AV1 is not gated.
- The header writers are tested without a device in `src/vaapi/header_tests/`: every packed header
  (H.264 SPS/PPS/slice, HEVC VPS/SPS/PPS/slice, AV1 sequence and frame header) is parsed back with
  `cros-codecs` across profiles, chroma, depth, resolutions, colour descriptions, frame rates and
  QPs, the VA sequence, picture and slice parameter structs are compared against the parsed
  headers, and the SEI and metadata OBU bytes are checked against hand-derived vectors. A stream
  is driven through `begin`, the header and parameter builders, then `commit`, which `buffers`
  also uses, so the tests walk the same state machine without a VA context.
- Rate control: `Cbr` maps to `VA_RC_CBR`, `Vbr` to `VA_RC_VBR` with the maximum as
  `bits_per_second` and the bitrate as `target_percentage`, `ConstantQuality` to `VA_RC_CQP` (AV1
  `base_qindex` is `qp * 5`). The HRD buffer is `video.vbv_frames` frames at the peak rate
  (`src/rate.rs`, shared with the software encoders) and bit stuffing is off. Rate-control and HRD
  misc buffers go out on every keyframe and on the frame after `set_bitrate`, which is how
  `set_bitrate` applies without re-creating the encoder.
- Intra refresh: when the driver offers rolling rows (preferred) or columns
  (`VAConfigAttribEncIntraRefresh`), a sweep crosses the picture in units of 16 (H.264
  macroblocks) or 64 (HEVC CTBs, AV1 superblocks) once per `intra-refresh-frames` frames. The
  default is the frame rate rounded up (one second) for H.264 and no sweep for HEVC and AV1, whose
  streams do not decode past a lost picture (`decodes_past_a_lost_picture`, below); a value the
  user sets is honoured in every codec
  (`only_h264_sweeps_by_default_and_every_codec_when_asked`). `RefreshCadence` (`vaapi/refresh.rs`) spreads the units
  evenly over the period: `f` frames into a sweep, `f * units / period` units are done. With fewer
  units than frames (17 CTB rows at 1080p against 60 frames) one row is refreshed on 17 of the 60
  frames and the frames between carry no intra region; with more (135 macroblock rows at 4K)
  every frame takes two or three. Any `period` consecutive frames cover every unit exactly once,
  and a keyframe restarts the sweep. A P frame with a region carries `VAEncMiscParameterRIR` with
  its location and size; every other P frame carries it with `rir_flags` 0 and no size
  (`refresh_parameters`, `a_frame_without_a_region_switches_intra_refresh_off`), which both Mesa
  (`handleVAEncMiscParameterTypeRIR`) and Intel's media-driver (`ParseMiscParameterRIR`, read in
  the source, not run) take as no intra refresh. Mesa 26.2 also
  resets the mode at every `vlVaBeginPicture`, so leaving the buffer out would do on radeonsi,
  but the media-driver keeps the last value in its picture parameters. radeonsi adds one unit to
  the region when the loop filter is on, always for AV1
  (`radeon_vcn_enc_get_intra_refresh_param`), so a region of one row is two rows of intra blocks,
  the second coded again by the next region. It does not repeat the parameter sets when a sweep
  restarts (the VA frontend sets `need_sequence_header`, radeonsi does not read it).
  - Why the cadence: the former code sent a region on every P frame, `units.div_ceil(period)`
    units and at least one, whatever the period, so 1080p HEVC and AV1 swept in 17 frames
    instead of 60 and coded two CTB rows of 17 as intra blocks in every P frame. Measured on an
    RX 9070 XT (radeonsi, Mesa 26.2.6, VCN 5) by `vaapi/tests/measure.rs`: CBR at 60 fps, 8-bit
    4:2:0, DMA-BUF input, on 16 looping frames of a noise texture panning on a circle with fine
    detail that varies across the picture, a gradient sky, three textured blocks on their own
    orbits, a half-transparent layer moving the other way, grain, and a static high-contrast
    block. One encoder per configuration takes the same frame, in an order shuffled every round;
    after 30 frames each has 504 timed frames (the `encode` call, import lookup to bitstream) and
    126 scored ones (`capture_reconstruction` against the source through `rusplay_core::measure`,
    not timed). The three cadences
    (`cargo nextest run -p rusplay-encode --all-features --lib --run-ignored only --no-capture
    intra_refresh_cadence_times_and_scores`), luma PSNR / luma XPSNR in dB:

    | CBR at 60 fps | Former sweep | One sweep per 60 frames | No intra refresh |
    |---|---|---|---|
    | AV1 1920x1080, 20 Mbps | 17 frames: 36.46 / 37.19 | 37.65 / 38.27 | 37.57 / 38.28 |
    | HEVC 1920x1080, 20 Mbps | 17 frames: 36.15 / 36.92 | 36.99 / 37.71 | 37.07 / 37.84 |
    | H.264 1920x1080, 20 Mbps | 34 frames: 35.84 / 36.60 | 36.02 / 36.75 | 36.40 / 37.14 |
    | AV1 3840x2160, 80 Mbps | 34 frames: 37.66 / 40.74 | 38.13 / 41.15 | 38.12 / 41.25 |
    | HEVC 3840x2160, 80 Mbps | 34 frames: 37.48 / 40.58 | 37.85 / 40.93 | 37.96 / 41.10 |
    | H.264 3840x2160, 80 Mbps | 45 frames: 36.43 / 39.57 | 36.53 / 39.66 | 36.81 / 39.95 |

    The bitrates of a row are within 2% of each other (the former cadence produced the fewest
    bits) and the encode times are the same.
  - What a sweep heals (same GPU): a lost picture in H.264 only. The hardware tests drop the P
    frame that carries a scene change (14 macroblock rows over 42 frames, textured content) and
    decode the rest with FFmpeg, comparing each picture with the unbroken stream's: the frame
    after the loss is under 30 dB from it, and the pictures are identical to it (the tests ask
    for 50 dB) from the end of the sweep the loss came before
    (`an_h264_frame_lost_before_a_sweep_heals_by_the_end_of_that_sweep`) or, for a loss in the
    middle of a sweep, from the end of the next one
    (`an_h264_frame_lost_in_mid_sweep_heals_by_the_end_of_the_next_sweep`): the rows refreshed
    after such a loss do not come out clean, since intra blocks predict from the broken rows
    above them, so a sweep heals only from its first row on. The former cadence always took
    until the end of the next sweep, because the lost frame itself carried a region. The firmware
    does not keep motion vectors out of the rows not yet refreshed, so the healing is exact only
    where prediction does not reach across them: a still smooth gradient (vertical vectors cost
    nothing there) decoded at 23 dB against its source after its sweep and 42 dB after the next,
    and vertical motion of 4 pixels a frame needed a second sweep to be exact. HEVC and AV1
    streams do not decode past a lost picture at all. Every HEVC P slice's reference picture set
    names the lost picture, so FFmpeg stops (`Could not find ref with POC`) and `VaapiDecoder`
    refuses with `ReferenceMissing`. AV1 P frames take their probabilities from LAST, so rav1d
    refuses one of the next frames (`Error parsing OBU data`).
  - Why HEVC and AV1 do not sweep: nothing would use the healing. After a loss the client skips
    every frame until a recovery frame or a keyframe (`client.md`), and the host answers its
    request with `recover`, or with a keyframe when no reference is left, so a stream is whole
    again one round trip after the loss, sweep or no sweep, in every codec. No part of the
    keyframe pacing, the recovery or the bitrate control reads the sweep. The sweep costs HEVC
    0.1 dB (the table above). AV1 can be made to heal: with `disable_frame_end_update_cdf` on
    every frame rav1d decodes past the loss, and a still picture was identical to the unbroken
    stream's 50 frames later (one sweep per 60 frames), but moving content was only at 30 dB from
    it after 110 frames (Mesa 26.3.3, 400x216), far slower than `recover`, and the flag costs
    0.02 dB of luma at 1080p60 20 Mbps. `primary_ref_frame` none on P frames makes a stream that
    rav1d refuses even without a loss on this driver.
- `params` keys: `intra-refresh-frames` (frames per sweep, `0` turns intra refresh off);
  `quality-level`, the raw `VAEncMiscParameterBufferQualityLevel::quality_level` (`1` up to the
  driver's `VAConfigAttribEncQualityRange`, sent on keyframes), whose meaning is the driver's: a
  level trading speed against quality on Intel, the bits below on radeonsi; and, on radeonsi
  only, `preset` (`speed`, `balanced`, `quality`, `high-quality`), `vbaq` and `pre-encode`
  (`true`/`false`, `1`/`0`, `on`/`off`), which build that value; and, for AV1, `palette` (the same
  switch values, below). A named key on another driver,
  or one whose value is above the driver's range, is `DriverParameterUnsupported`; a named key
  together with `quality-level` is `ConflictingParameters`; another key is `UnknownParameter`, a
  bad value `InvalidParameterValue`; all at open.
- AV1 palette (screen content tools): the encoder codes blocks of few colours, text above all, with
  a palette when the driver reports `support_palette_mode` in `VAConfigAttribEncAV1`
  (`av1::offers_palette`), which radeonsi does. `palette = "off"` turns it off, and `"on"` where
  the driver lacks it is `DriverParameterUnsupported`; the key is ignored for H.264 and HEVC, which
  a negotiated codec can fall back to. The sequence header then forces the tools on
  (`seq_force_screen_content_tools` 1, no integer motion vectors), so no frame header carries the
  choice, a keyframe codes `allow_intrabc` 0, and `VAEncPictureParameterBufferAV1` sets
  `palette_mode_enable` and `allow_screen_content_tools`. Intra block copy is not used: Mesa 26.3.3
  reports it unsupported and always writes `allow_intrabc` 0.
  - Measured on an RX 9070 XT (radeonsi, Mesa 26.3.3, VCN 5) with the harness of the intra refresh
    cadences above, on its scene and on pages of synthetic text that change every four frames, two
    encoders per arm (their scores are identical, their medians both shown), on a machine busy with
    other builds (load 40 to 87, GPU above 90%)
    (`cargo nextest run -p rusplay-encode --all-features --lib --run-ignored only --no-capture
    av1_palette_times_and_scores`). Median ms, kbit/s, luma PSNR / luma XPSNR / chroma XPSNR in dB:

    | AV1, CBR at 60 fps | Palette off | Palette on |
    |---|---|---|
    | Text 1920x1080, 10 Mbps | 2.73, 2.72 ms, 10148: 31.52 / 37.57 / 42.64 | 2.83, 2.75 ms, 11703: 38.92 / 45.02 / 44.60 |
    | Text 1920x1080, 20 Mbps | 2.76, 2.83 ms, 22750: 40.62 / 46.69 / 47.26 | 2.77, 2.80 ms, 21721: 47.09 / 53.28 / 51.03 |
    | Game 1920x1080, 20 Mbps | 2.65, 2.67 ms, 21437: 37.57 / 38.28 / 48.47 | 2.69, 2.66 ms, 21441: 37.57 / 38.29 / 48.47 |
    | Text 3840x2160, 80 Mbps | 6.70, 6.85 ms, 88639: 54.46 / 62.18 / 60.46 | 6.48, 6.66 ms, 66411: 61.13 / 68.87 / 61.90 |
    | Game 3840x2160, 80 Mbps | 5.63, 5.60 ms, 84940: 38.12 / 41.25 / 49.61 | 5.60, 5.76 ms, 84926: 38.12 / 41.25 / 49.61 |

  - The same comparison on an editor and a browser page drawn with real antialiased fonts agrees:
    windows switching every four frames gain 8.4 dB of luma XPSNR at 1080p 10 Mbps, 5.3 dB at
    20 Mbps, 4.5 dB in 10-bit and 5.7 dB at 4K 30 Mbps, and at constant QP 20 take 38% fewer bits
    for 1.1 dB more. A code listing scrolling two lines a frame gains 3.6 dB at 1.5 Mbps. Where the
    bitrate already gives more than 68 dB (typing, scrolling at 5 Mbps and up at 1080p) the palette
    takes 6 to 13% fewer bits and scores 0.4 to 0.7 dB lower. Chroma can lose: the listing at
    constant QP 20 drops from 52.6 to 46.2 dB of chroma XPSNR while its luma gains 1.3 dB.
  - rav1d and `VaapiDecoder` decode these streams bit-identically to the encoder's reconstruction,
    every plane, at 8 and 10 bits
    (`text_takes_fewer_bits_with_the_palette_and_decodes_to_the_reconstruction`). No other driver
    or GPU generation has been measured.
- radeonsi quality modes (`vaapi/radeonsi.rs`): on radeonsi `quality_level` is not a level. Mesa
  reads it as `vlVaQualityBits` (`frontends/va/va_private.h`, `encode.c`): bit 0 marks a setting,
  bits 1 and 2 are the preset (0 speed, 1 balanced, 2 quality, 3 high quality, which is quality
  before VCN 4), bit 3 is pre-encode (a first pass on a 4x smaller picture, fixed by the first
  frame of a context) and bit 4 VBAQ (adaptive quantisation, off under constant QP). 0, or no
  buffer at all, is speed without pre-encode or VBAQ; exactly 1 is Mesa's "suggested" setting,
  balanced with both. `VAConfigAttribEncQualityRange` is 32 for every codec, the range of those
  bits (`vainfo -a`). `QualityModes::quality_level` packs the three named keys laid over the
  driver's default (`QualityOverrides::over`) and gives no value for that default, so no key ever
  becomes the suggested 1; `is_radeonsi` reads the driver name from the `vaQueryVendorString`
  text. `VaapiParams::quality_level` picks what goes out: a raw `quality-level` unchanged on
  every driver, else the named keys, else nothing.
  - The default sends nothing on every driver, radeonsi included: speed, no pre-encode, no VBAQ.
    The rule for changing it was a mode whose median encode time stays within 0.15 ms of the
    default at 1080p and within 0.25 ms at 4K for every codec, and that raises PSNR and XPSNR at
    equal bitrate. Nothing passes both. VBAQ costs no time (at most 0.05 ms) but lowers luma PSNR
    by 0.05 to 0.13 dB in every case and moves luma XPSNR by +0.01 to -0.04 dB (chroma XPSNR by
    -0.04 to +0.15). Pre-encode costs 0.18 to 0.27 ms at 1080p and 0.5 to 0.95 ms at 4K for at
    most 0.05 dB either way (-0.1 dB for AV1 at 1080p, where it also produced 1% fewer bits).
    `balanced` costs 0.16 ms at 1080p and 0.7 to 1.0 ms at 4K on AV1 and HEVC for 0.04 to 0.13 dB
    of luma, loses 0.16 to 0.42 dB of chroma XPSNR on HEVC, and on H.264 gives the bitrate and
    scores of `speed` to the last digit. `quality` gains 0.15 to 0.52 dB for 1.4 to 2.3 ms at
    1080p and 5.3 to 9.0 ms at 4K. `high-quality` takes 33 ms for a 4K frame on AV1 and HEVC,
    two 60 fps frame intervals, and on H.264 gives the bitrate and scores of `quality`. So the
    modes stay opt in.
  - Measured like the intra refresh cadences above (same GPU, scene and method, every codec
    sweeping once per 60 frames, the default at the time) with sixteen encoders in the round: every preset with VBAQ and pre-encode on and
    off. Median ms, then luma PSNR / luma XPSNR in dB; the bitrates of a column are within 1.6%
    of each other and 6 to 10% above the target
    (`cargo nextest run -p rusplay-encode --all-features --lib --run-ignored only --no-capture
    radeonsi_quality_mode_times_and_scores`, 20 minutes):

    | 1920x1080, 20 Mbps | AV1 | HEVC | H.264 |
    |---|---|---|---|
    | `speed` (default) | 1.69 ms, 37.65 / 38.27 | 2.31 ms, 36.99 / 37.71 | 2.68 ms, 36.02 / 36.75 |
    | `speed`, `vbaq` | 1.69 ms, 37.60 / 38.28 | 2.36 ms, 36.92 / 37.72 | 2.63 ms, 35.91 / 36.73 |
    | `speed`, `pre-encode` | 1.95 ms, 37.56 / 38.17 | 2.48 ms, 37.02 / 37.75 | 2.89 ms, 36.03 / 36.75 |
    | `speed`, `vbaq`, `pre-encode` | 1.95 ms, 37.51 / 38.17 | 2.49 ms, 36.92 / 37.73 | 2.83 ms, 35.91 / 36.73 |
    | `balanced` | 1.85 ms, 37.70 / 38.32 | 2.47 ms, 37.12 / 37.83 | 2.65 ms, 36.02 / 36.75 |
    | `balanced`, `vbaq` | 1.85 ms, 37.65 / 38.32 | 2.54 ms, 37.05 / 37.83 | 2.73 ms, 35.91 / 36.73 |
    | `quality` | 3.72 ms, 37.82 / 38.44 | 4.61 ms, 37.51 / 38.18 | 4.06 ms, 36.21 / 36.93 |
    | `high-quality` | 8.88 ms, 37.87 / 38.47 | 9.79 ms, 37.60 / 38.26 | 4.06 ms, 36.21 / 36.93 |

    | 3840x2160, 80 Mbps | AV1 | HEVC | H.264 |
    |---|---|---|---|
    | `speed` (default) | 4.10 ms, 38.13 / 41.15 | 4.25 ms, 37.85 / 40.92 | 5.46 ms, 36.53 / 39.66 |
    | `speed`, `vbaq` | 4.12 ms, 38.06 / 41.14 | 4.17 ms, 37.74 / 40.90 | 5.41 ms, 36.40 / 39.62 |
    | `speed`, `pre-encode` | 4.68 ms, 38.14 / 41.17 | 4.75 ms, 37.88 / 40.97 | 6.41 ms, 36.54 / 39.67 |
    | `speed`, `vbaq`, `pre-encode` | 4.96 ms, 38.07 / 41.15 | 4.93 ms, 37.78 / 40.94 | 6.16 ms, 36.41 / 39.63 |
    | `balanced` | 5.09 ms, 38.17 / 41.19 | 4.95 ms, 37.91 / 40.99 | 5.56 ms, 36.53 / 39.66 |
    | `balanced`, `vbaq` | 5.11 ms, 38.09 / 41.17 | 5.04 ms, 37.82 / 40.97 | 5.54 ms, 36.40 / 39.62 |
    | `quality` | 12.16 ms, 38.27 / 41.29 | 13.23 ms, 38.23 / 41.27 | 10.78 ms, 36.74 / 39.86 |
    | `high-quality` | 32.86 ms, 38.38 / 41.39 | 33.38 ms, 38.41 / 41.43 | 10.76 ms, 36.74 / 39.86 |

    VBAQ and pre-encode shift the other presets the way they shift `speed`. The machine was
    busy with other builds, and absolute times moved by up to 1.5x between runs, so only the
    rows of one column compare.
- Input: a `FrameBuffer::DmaBuf` is imported (`DRM_PRIME_2`, one object) and must be in the
  VA-native layout of `video.pixel_format`: `NV12`, `P010`, `P012` (two planes) for 4:2:0,
  `YUYV`, `Y210`, `Y212` for 4:2:2 and `AYUV`, `Y410`, `Y412` for 4:4:4 (one plane). Another fourcc
  is `FrameFormatMismatch`, a wrong plane count `DmaBufPlaneCount`. Imports are cached, keyed by
  the dma-buf's device and inode, modifier, planes and size (16 entries, least recently used out),
  so the buffers PipeWire recycles are imported once. The surface is created at
  `coded_extent`, not at `Frame::resolution`: the handed-off chroma plane starts after the
  padded luma, and importing the visible size makes the driver read that chroma from the luma
  padding (a shifted, colorful picture on any size that is not a multiple of 16). A
  `FrameBuffer::Shm` follows the CPU input
  contract below and is packed into a `VAImage` and put into one upload surface, as is a
  `YuvFrame` given to `encode_planes`. `format::pack` works per row on slices
  (`chunks_exact` zips the compiler vectorises, a scalar tail for the padding) and is checked
  against the former per-sample implementation, kept in `src/vaapi/format/tests.rs`, over every
  format, odd and padded extents and strides above the row; the ignored `pack_times` test times
  both at 4K. A
  `FrameBuffer::OpaqueFd` is `OpaqueFdUnsupported`. The host's GPU hand-off feeds this path with
  linear `NV12`/`P010`/`P012` exported from RADV (256-byte pitch, chroma after the padded luma);
  radeonsi encodes it bit-identically to the uploaded frame.
- Coded extent: the driver encodes whole blocks and reads the input past the picture, up to
  `device::VAAPI_CODED_ALIGNMENT` (16, also the reconstructed surfaces' alignment). The upload
  image and surface are that padded size (`coded_extent`) and `format::pack` fills the padding by
  repeating the last column and row; a driver-allocated surface's padding is otherwise stale
  memory, which made odd sizes encode nondeterministically. `DeviceInput::extent_alignment`
  carries the same alignment to the host so a handed-off buffer has the same padding (NVENC: 1).
- One frame in flight: `encode` waits for the input surface and reads the coded buffer before it
  returns, so the capture buffer is free again when the call returns. With `video.resolution`
  unset the session opens on the first frame; a later size is `FrameResolutionMismatch`.
  Reconstructed surfaces and the context are 16-aligned (radeonsi derives its padding from the
  context size and the conformance window). The coded buffer holds a raw frame plus 64 KiB;
  more is `CodedBufferOverflow`.
- Tests (`src/vaapi/tests.rs`): headers parse back through the `cros-codecs` parsers without
  hardware; on hardware the output is decoded with `rusplay-decode`'s `VaapiDecoder` (and rav1d for
  AV1), the decoded DMA-BUF is read back with `vaGetImage`, and every frame of a smooth moving
  pattern must reach 34 dB luma PSNR, at 400x216 and at 402x226 for cropping. DMA-BUF input comes
  from exported VA surfaces. `intra_refresh_spends_its_rows_over_the_whole_period` encodes a still
  textured frame at constant QP for two sweeps of three frames a row and requires, for the three
  codecs, that exactly the frames `RefreshCadence` names stand out in size (each larger than
  the frames before and after it, four times the others on average); the two `an_h264_frame_lost_*`
  tests are the healing above, and `radeonsi_quality_modes_encode` decodes streams opened with the
  named keys (skipped visibly on another driver). `vaapi/tests/measure.rs` holds the ignored
  measurements and their scenes (`Content::Game`, `Content::Text`). `src/loss.rs` (encode a run, drop packets, `recover`, check the decoded rest) reuses
  this file's pattern frames, PSNR and VAAPI decode for the x264 recovery tests. Every hardware test skips visibly (`src/hardware.rs`) when the codec or
  the format is missing, and fails under `RUSPLAY_REQUIRE_HW=1` when the render node is missing.

- `eight_bit_source_depth_times_and_scores` (`vaapi/tests/measure.rs`) encodes the same 8-bit
  scene at 8 and at 10 bits (the samples shifted up) at the same CBR rate, scoring both against
  the 10-bit shifted source (an 8-bit reconstruction is shifted the same way, so both compare on
  one scale). `Variant::depth` picks the encoder depth; a run whose variants are all 8-bit scores
  natively as before. RX 9070 XT, radeonsi, Mesa 26.3.1, luma PSNR / luma XPSNR / chroma XPSNR
  in dB:

  | Case | 8-bit | 10-bit |
  |---|---|---|
  | HEVC 1080p 20 Mbit/s | 37.02 / 37.73 / 47.27 | 37.16 / 37.90 / 47.07 |
  | HEVC 2160p 80 Mbit/s | 37.88 / 40.95 / 50.22 | 38.03 / 41.13 / 50.36 |
  | AV1 1080p 20 Mbit/s | 37.68 / 38.30 / 48.40 | 37.58 / 38.29 / 49.27 |
  | AV1 2160p 80 Mbit/s | 38.15 / 41.18 / 50.88 | 38.08 / 41.19 / 52.63 |

  Encode time and rate are the same at both depths (2.1 to 2.5 ms at 1080p, 9.3 to 9.6 ms at
  2160p). HEVC gains about 0.15 dB of luma, AV1 holds luma XPSNR and gains 0.9 to 1.75 dB of
  chroma XPSNR. The scene starts in 8-bit Y'CbCr, so this is only the codec's share; the larger
  gain of a 10-bit stream for an 8-bit RGB source is the conversion's (`auto.md`).
- `vaapi/tests/measure/software.rs` does the same for x265 (default `superfast`, `zerolatency`)
  and SVT-AV1 (default preset 10, low latency), on `Content::Game` and `Content::Text` at the
  same sizes and rates: `cargo nextest run -p rusplay-encode --all-features --run-ignored only
  --no-capture software_eight_bit_source_depth_`, under `taskset -c 0-7`.
  `software_eight_bit_source_depth_times` interleaves both depths frame by frame in three repeats
  of 240 frames (SVT-AV1 without reconstruction, as a session runs it);
  `software_eight_bit_source_depth_scores` scores 126 frames. x265 4.4, SVT-AV1 4.3.0, Ryzen 7
  7700, 8-bit then 10-bit, luma XPSNR / chroma XPSNR in dB, and the median of the three repeats'
  10-bit to 8-bit time ratios with their range:

  | Case | 8-bit | 10-bit | 10-bit time |
  |---|---|---|---|
  | x265 1080p game | 38.22 / 46.46 | 38.62 / 47.33 | 1.17 (1.15 to 1.30) |
  | x265 1080p text | 36.13 / 43.19 | 36.12 / 43.54 | 1.12 (1.12 to 1.17) |
  | x265 2160p game | 41.36 / 47.29 | 41.83 / 50.41 | 1.12 (1.12 to 1.37) |
  | x265 2160p text | 46.07 / 49.12 | 46.22 / 48.67 | 1.14 (1.03 to 1.15) |
  | SVT-AV1 1080p game | 37.67 / 47.27 | 37.86 / 48.48 | 1.27 (1.25 to 1.27) |
  | SVT-AV1 1080p text | 34.40 / 43.14 | 34.22 / 43.12 | 1.38 (1.35 to 1.49) |
  | SVT-AV1 2160p game | 40.39 / 49.04 | 40.57 / 51.05 | 1.30 (1.27 to 1.34) |
  | SVT-AV1 2160p text | 41.37 / 46.88 | 41.13 / 45.35 | 1.60 (1.58 to 1.63) |

  The machine carried other work (load average 28 to 80 on 16 threads), so absolute times are
  not its own: the fastest repeat's medians at 1080p were 8.3 to 10.3 ms for x265 and 8.8 to
  10.1 ms for SVT-AV1 at 8 bits and the slowest 39 ms, and at 2160p no repeat of either fit
  16.7 ms. Only the ratios, taken within one run, are compared. Rates match between depths
  within 5%. `auto` therefore does not deepen software encoders (`auto.md`).
- For a stacked stream the encoder is opened as an ordinary 4:2:0 one: the config it gets names the
  coded resolution and format, and the siting is centred. It never knows about the picture.
- 4:4:4 stacked in a 4:2:0 picture (`PlaneLayout::Stacked`, `scaling.md`) is measured by
  `crates/rusplay-host/src/pipeline/tests/stacked.rs`, through the real VAAPI encoder and decoder:
  `cargo nextest run -p rusplay-host --all-features --run-ignored only --no-capture
  stacked_chroma_scores_and_times`. It runs plain 4:2:0 and stacked in turn on every frame of
  text, UI and game scenes, still, flipping pages every 45 frames and scrolling 13 pixels a frame.
  Both are unpacked with the plain Lanczos3 chroma filter, not the client's guided default.
  RX 9070 XT, Mesa 26.3.3, HEVC Main10, CBR at the same target, 60 fps, mean PSNR in dB, 4:2:0 then
  stacked. "Coded Y" is the decoded luma plane, "shown Y", Cb and Cr are the unpacked picture:

  | Scene | Target | Spent Mbit/s | Coded Y | Shown Y | Cb | Cr |
  |---|---|---|---|---|---|---|
  | Text scroll 1440p | 20 | 16.8 / 17.4 | 55.5 / 50.2 | 51.6 / 49.2 | 37.0 / 39.8 | 39.4 / 41.2 |
  | Text scroll 1440p | 40 | 31.6 / 35.1 | 60.1 / 55.3 | 53.2 / 53.6 | 37.3 / 42.8 | 39.9 / 43.7 |
  | Text scroll 1440p | 80 | 45.6 / 74.4 | 64.2 / 60.3 | 53.8 / 57.9 | 37.4 / 47.0 | 40.0 / 47.1 |
  | Text flip 1440p | 40 | 14.6 / 20.8 | 58.1 / 57.0 | 52.5 / 55.6 | 37.1 / 46.3 | 39.7 / 46.1 |
  | Text static 1440p | 40 | 11.9 / 16.9 | 64.0 / 62.8 | 53.4 / 59.4 | 36.9 / 47.7 | 39.6 / 47.3 |
  | UI scroll 1440p | 40 | 36.2 / 36.9 | 49.8 / 44.7 | 43.8 / 43.1 | 32.4 / 34.5 | 29.2 / 33.1 |
  | UI scroll 1440p | 80 | 71.1 / 74.6 | 55.4 / 49.3 | 44.8 / 47.4 | 32.7 / 37.2 | 29.5 / 36.1 |
  | Game scroll 1440p | 40 | 31.2 / 29.5 | 53.2 / 48.7 | 53.2 / 48.7 | 49.3 / 52.4 | 46.3 / 51.7 |
  | Text scroll 2160p | 40 | 34.8 / 34.5 | 59.0 / 53.8 | 53.6 / 52.3 | 38.8 / 42.2 | 41.5 / 43.2 |
  | Text scroll 2160p | 80 | 60.1 / 72.2 | 63.5 / 59.5 | 54.7 / 57.1 | 39.0 / 46.3 | 41.7 / 46.8 |
  | UI scroll 2160p | 80 | 74.3 / 73.7 | 53.6 / 47.9 | 46.0 / 46.0 | 34.4 / 36.6 | 31.3 / 35.4 |
  | Game scroll 2160p | 80 | 65.0 / 55.9 | 53.7 / 48.7 | 53.7 / 48.7 | 50.3 / 52.8 | 47.7 / 52.1 |

  - The two luma columns disagree, and both are true. The stacked luma plane is coded 4 to 6 dB
    worse at 40 to 80 Mbit/s while a whole screen of text or UI scrolls, because the lower half
    takes its bits, and about 1 dB worse on 1440p pages that flip. On screen that loss is hidden: a 4:2:0 picture's upsampled chroma leaves the
    RGB range around coloured detail and is clipped, which costs it more luma than the coding
    does. Game content has little to clip, so it shows the whole loss.
  - The luma bar was judged on the shown picture. Judged on the coded plane, scrolling text fails it.
  - Against the plain filter it pays from about 40 Mbit/s at 1440p and 80 Mbit/s at 2160p. Below
    that, scrolling text loses 1.4 to 2.4 dB of shown luma for 1.7 to 3.4 dB of chroma.
  - Against a client that guides chroma by luma (`scaling.md`, the default) it mostly does not. The
    test's three arms (plain, guided, stacked) in one later 1440p run, on a later encoder
    (a still picture spends nothing now), so not to be read across the two tables; shown PSNR, plain / guided /
    stacked:

    | Scene | Target | Shown Y | Cb | Cr |
    |---|---|---|---|---|
    | Text static | 40 | 51.7 / 54.4 / 53.0 | 36.6 / 51.9 / 44.4 | 40.0 / 52.0 / 45.0 |
    | Text scroll | 40 | 53.5 / 57.2 / 54.3 | 37.2 / 53.8 / 43.7 | 40.7 / 53.1 / 44.7 |
    | Text scroll | 80 | 53.6 / 57.5 / 56.2 | 37.2 / 53.6 / 47.1 | 40.6 / 52.4 / 47.1 |
    | UI static | 40 | 44.7 / 52.1 / 51.4 | 33.0 / 38.8 / 42.5 | 29.8 / 37.2 / 41.9 |
    | UI scroll | 40 | 44.5 / 51.3 / 43.6 | 32.5 / 37.8 / 35.0 | 29.4 / 36.1 / 33.6 |
    | UI scroll | 80 | 44.9 / 53.4 / 47.3 | 32.7 / 38.6 / 37.5 | 29.5 / 36.8 / 36.4 |
    | Game scroll | 40 | 48.9 / 48.9 / 48.0 | 49.0 / 51.8 / 52.4 | 46.2 / 50.6 / 51.9 |

    By PSNR guided 4:2:0 wins every column on text and scrolling UI at 20, 40 and 80 Mbit/s, on text
    by 5 to 11 dB of chroma; by XPSNR too, but for the chroma of a UI scrolling at 80 (0.5 and
    1.0 dB to stacked). Stacked keeps more chroma on a still UI (1.7 to 5.5 dB) and, from 40 Mbit/s,
    on games (0.4 to 1.8 dB), for 1.3 to 2.8 ms more a frame. 2160p and text with subpixel fringes,
    where the guide gains least, are not compared.
  - The encoder adds 1.0 to 1.8 ms a frame at 1440p and 2.7 to 3.5 ms at 2160p, the decoder 0.6 to
    1.3 ms and 1.0 to 2.2 ms. Packing and unpacking at 1440p took no longer than for 4:2:0. The sum went from 5.9
    to 7.8 ms a frame at 1440p in the quietest run. Other work loaded the machine throughout (load
    average 28 to 100), and with the GPU busy the shader times are mostly queueing.
  - Rejected: raw samples below (every other chroma sample as it is), which gave text scroll 1440p
    at 40 Mbit/s 48.5 shown Y and 45.2 / 45.4 chroma, 5 dB of luma for 2 dB of chroma. The
    differences at a gain of 0.5 gave 51.7 and 43.8 / 44.1 there. Of eight gain pairs tried on the
    1440p scenes, 0.25 for both and 0.35 for the horizontal with 0.25 for the vertical scored within
    0.2 dB of each other in scrolling luma, and 0.18 lost more chroma than it returned in luma.
    The gain was picked on those scenes; the 2160p runs came after it.
- `vaapi/tests/compare.rs` compares HEVC 8-bit and 10-bit motion and long-term reference
  recovery byte-for-byte against FFmpeg software decoding, including both chroma planes.
  `pipeline/tests/handoff/hevc.rs` in the host compares GPU handoff and readback streams
  through FFmpeg at 1280x720 and at 402x226 (off the 16-pixel coded grid) for 64 frames per
  depth. Setting `RUSPLAY_HEVC_FIXTURE_DIR` on
  the encoder comparisons writes portable packet-indexed fixtures with software reference
  plane checksums for client-side decode testing.

## NVENC (`nvenc` feature)

- Nothing is linked at build time. `src/nvenc/driver.rs` loads `libcuda.so.1` through
  `rusplay-cuda`'s `Driver` (which owns `cuInit`, device lookup and the context push and pop, and
  resolves the symbols NVENC adds on top: `cuCtxCreate_v2`, the external-memory calls and
  `cuMemFree_v2`) and `libnvidia-encode.so.1` through its `open_library` and `symbol`, on every
  `open` and `capabilities` call (a missing library is `CudaError::LibraryNotFound`, a missing
  symbol `CudaError::SymbolMissing`, both inside `EncodeError::Cuda`), refuses a driver whose
  `NvEncodeAPIGetMaxSupportedVersion` is below 13.0 (`DriverTooOld`; driver R570 or newer), fills
  the function list from `NvEncodeAPICreateInstance` and requires every entry it uses
  (`DriverFunctionMissing`). The structs in `src/nvenc/ffi.rs` are hand written for SDK 13.0; their
  sizes, offsets and versions, the `NV_ENC_CAPS` positions and the bit-field positions are tested
  against the header (see `dependencies.md`). `NV_ENC_CAPS` values are positions in the header's
  enum, not documented numbers, so a new SDK means recounting them. Bit fields are `BitField` offsets into the
  `u32` that holds them. Errors are `EncodeError::Cuda(CudaError)`, transparent over
  `rusplay-cuda`, and `EncodeError::Nvenc { call, status }`.
- Ownership: `Driver` (libraries and function pointers) → `CudaContext` (created with
  `cuCtxCreate` on `encoder.gpu_index`, else `CudaError::DeviceMissing`, then popped so no thread keeps
  it current) → `Encoder` (the `nvEncOpenEncodeSessionEx` handle) → input buffers, bitstream
  buffer, registrations and imported CUDA memory, each an `Rc` owner whose `Drop` frees it. Every
  entry point pushes the context for its duration (`CudaContext::enter`) and pops it after, so the
  encoder can move threads; `NvencEncoder` is `Send` by an `unsafe impl`, like VAAPI.
- Selection (`Probe`): the profile is a pure function of codec and format (`config::profile`):
  H.264 High (4:2:0 8-bit), High 10 (4:2:0 10-bit), High 4:2:2 (4:2:2 8/10-bit) and High 4:4:4
  (4:4:4 8/10-bit); HEVC Main, Main10, and FRExt for 4:2:2 and 4:4:4 8/10-bit; AV1 Main for 4:2:0
  8/10-bit. A pair counts when that profile exists, the codec GUID is listed, the NVENC buffer
  format is among `nvEncGetInputFormats`, and the caps agree: `NV_ENC_CAPS_SUPPORT_YUV422_ENCODE`
  for 4:2:2, `_YUV444_ENCODE` for 4:4:4, `_10BIT_ENCODE` for 10-bit, each asked of that codec. No
  GPU generation is assumed: 4:2:2 and 10-bit H.264 appear exactly where the driver reports them. A missing codec is
  `CodecUnsupported`, any other refusal `ChromaUnsupported` (above 4:2:0) or `BitDepthUnsupported`.
  `NV_ENC_CAPS_SUPPORTED_RATECONTROL_MODES` gates the rate control (`RateControlUnsupported`) and
  `WIDTH/HEIGHT_MIN/MAX` the resolution (`ResolutionUnsupported`).
- Configuration: `nvEncGetEncodePresetConfigEx` with `preset` (P1 to P7) and `tuning`
  (`ultra-low-latency` by default, `low-latency`, `high-quality`) gives the base `NV_ENC_CONFIG`;
  `config::configure` then forces the low-latency structure over it: infinite GOP and IDR period,
  `frameIntervalP` 1 (no B-frames), no lookahead, zero reorder delay, one reference, parameter sets
  (or the AV1 sequence header) repeated on every IDR, no AUD. The encoder is synchronous
  (`enableEncodeAsync` 0) with picture-type decision on (`enablePTD` 1), so each `encode` returns the
  frame it submitted. Chroma goes in `chromaFormatIDC` (1, 2 or 3), depth in `inputBitDepth` and
  `outputBitDepth`; the colour description fills the H.264/HEVC VUI (signal type and colour
  description present, H.273 codes, full-range flag) or the AV1 `colorPrimaries`,
  `transferCharacteristics`, `matrixCoefficients` and `colorRange`; custom primaries fail at open
  with `ColorPrimariesUnsignalable`.
- Rate control: `Cbr` is `NV_ENC_PARAMS_RC_CBR`, `Vbr` is `_VBR` with the maximum as `maxBitRate`,
  `ConstantQuality` is `_CONSTQP` with the QP on every picture type (AV1 `qp * 5`, at most 255).
  The VBV buffer and initial delay are `video.vbv_frames` frames at the peak rate (`src/rate.rs`).
  `set_bitrate` marks the rate dirty and the next `encode` applies it with `nvEncReconfigureEncoder`
  on the same session, without an IDR.
- Intra refresh is on when the GPU reports `NV_ENC_CAPS_SUPPORT_INTRA_REFRESH`: one sweep over
  `intra-refresh-frames` frames (default the frame rate rounded up, one second) as
  `intraRefreshCnt`, with `intraRefreshPeriod` one frame longer, as the SDK requires the count to
  be smaller.
- `params` keys: `intra-refresh-frames` (`0` turns it off), `spatial-aq` and `temporal-aq`
  (`true`/`false`, `1`/`0`, `on`/`off`; temporal AQ only where the caps report it), `aq-strength`
  (1 to 15), `multipass` (`disabled`, `quarter-resolution`, `full-resolution`) and `split-encode`
  (`auto`, `auto-forced`, `two`, `three`, `four`, `disabled`). Another key is `UnknownParameter`, a bad value
  `InvalidParameterValue`, both at open before the driver loads. Lookahead is not offered, since it
  holds frames back.
- HDR metadata. HEVC and AV1 use SDK 13's native fields: `configure` sets `outputMasteringDisplay`
  and `outputMaxCll` in `NV_ENC_CONFIG_HEVC`/`_AV1` for whichever of the two `video.color.hdr`
  has, and every picture points `pMasteringDisplay`/`pMaxCll` of `NV_ENC_PIC_PARAMS_HEVC`/`_AV1`
  at a `MASTERING_DISPLAY_INFO`/`CONTENT_LIGHT_LEVEL` built once at open (`config::native_hdr`,
  kept in `NvencEncoder`): HEVC in ST 2086 units, AV1 in AV1 fixed point (`St2086::av1_fixed_point`),
  as FFmpeg does; the driver writes the SEI or metadata OBUs. The header gives H.264 no native
  fields, so H.264 keeps the fallback: the SEI payload array of `NV_ENC_PIC_PARAMS_H264` (types 137
  and 144, bodies from `src/hdr.rs`; NVENC wraps them in one SEI NAL) on keyframes
  (`config::sei_payloads`).
- Input. CPU frames follow the CPU input contract and are packed (`layout::pack`) into one
  NVENC-allocated input buffer per session (`nvEncCreateInputBuffer`, locked for the write):
  `NV12` and `YUV420_10BIT` (P010, samples moved to the top 10 bits) for 4:2:0, `NV16` and `P210`
  (interleaved chroma at full height, same MSB alignment) for 4:2:2, `YUV444` and `YUV444_10BIT`
  (three planes, same MSB alignment) for 4:4:4, chroma right after the luma at `pitch * height`.
  DMA-BUF frames must be linear (`DmaBufModifierUnsupported` otherwise) and in `NV12`, `P010`,
  `NV16`, `P210`, `YU24` or `Q410` (`FrameFormatMismatch`), laid out the way NVENC addresses a
  CUDA pointer: one pitch for every plane, a multiple of 4, and plane `i` at
  `offset₀ + i * pitch * height` (`DmaBufPlaneCount`, `DmaBufPlaneStride`, `DmaBufPlaneOffset`,
  `DmaBufStrideUnaligned`, `DmaBufTooShort`; `layout::dma_buf_layout`, unit tested). The fd is
  duplicated and imported with `cuImportExternalMemory` (`OPAQUE_FD`, which takes ownership of the
  fd), mapped whole with `cuExternalMemoryGetMappedBuffer`, and the luma pointer is registered as
  `NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR` with that pitch; each frame maps the registration,
  encodes and unmaps it. Imports are cached like VAAPI's (device and inode, resolution, planes;
  16 entries, least recently used out).
- A `FrameBuffer::OpaqueFd { fd, allocation, size, dedicated, planes }` (the host's GPU hand-off,
  Vulkan memory exported as `OPAQUE_FD`, which is the handle type CUDA documents for Vulkan
  interop) takes the same format and plane checks (`import_request`, unit tested) and is imported
  with `size` as the allocation size (`OpaqueFdTooShort` below the planes) and
  `CUDA_EXTERNAL_MEMORY_DEDICATED` when `dedicated` (`ExternalMemory::handle_desc`, unit tested);
  its cache key is the exporter's `allocation` id, because every opaque fd of a driver may share
  one inode. Not run on NVIDIA hardware.
- Output: the bitstream buffer is locked after every picture; `keyframe` is the forced IDR or a
  reported `NV_ENC_PIC_TYPE_IDR`. A keyframe is forced (`FORCEIDR | OUTPUT_SPSPPS`) on the first
  frame and on `request_keyframe`. With `video.resolution` unset the session is initialised on the
  first frame; a later size is `FrameResolutionMismatch`.
- Tests: `ffi.rs` checks every struct size, the offsets the backend writes and every field SDK
  13.0 added, the struct versions, the caps positions, the new buffer formats and profile GUIDs and
  the HDR output bits against the SDK 13.0 header; `config.rs` the profile, preset, tuning,
  rate-control, low-latency, intra refresh, chroma/depth, VUI/AV1 colour, params, H.264 SEI
  fallback and native HDR mapping on zeroed configs;
  `layout.rs` the packing and the DMA-BUF layout checks; `driver.rs` and `tests.rs` the
  missing-library path (`CudaError::LibraryNotFound` from both `open` and `capabilities`, and parameter and
  colour errors before any library loads). The hardware tests in `tests.rs` (capabilities against
  `open`, keyframes on start and request with the bitstream agreeing, every rate-control mode,
  first-frame resolution, AV1 HDR10 through rav1d) skip visibly without the driver (a failure under `RUSPLAY_REQUIRE_HW=1`); none has run
  on NVIDIA hardware yet.

## Media Foundation (`mediafoundation` feature)

- Windows only: the module compiles under `all(feature = "mediafoundation", windows)`, and the
  feature is inert elsewhere. `rusplay-host`, `rusplay-hostd` and `rusplay-app` forward it like
  `nvenc`. Config: `[video.encoder] backend = "media-foundation"` with `adapter` (`"auto"`, a DXGI
  enumeration index such as `"1"`, or `"luid:<16 hex digits>"`; LUIDs change across reboots, so a
  hand-written config uses the index), `rate_control` and `params`.
- COM lifetime (`src/mediafoundation/com.rs`): every entry point (`new`, `capabilities`, `encode`,
  `encode_planes`, `set_bitrate`, `Drop`) joins the multithreaded apartment with
  `CoInitializeEx(COINIT_MULTITHREADED)` for its duration (`Apartment`, which leaves without
  `CoUninitialize` when the thread already sits in a single-threaded apartment), and the encoder
  holds an `MFStartup(MF_VERSION, MFSTARTUP_LITE)` reference (`Runtime`, `MFShutdown` on drop;
  both are reference counted by the system). The transform is dropped before the runtime. Hardware
  transforms are free-threaded objects created in the MTA and only ever called from an MTA thread,
  which is why `MediaFoundationEncoder` is `Send` by an `unsafe impl` although the `windows`
  interface types are not. All `unsafe` is the COM calls inside `com.rs`'s small wrappers
  (`Transform`, `Locked` buffer, the sample builders); the rest of the module is safe.
- Adapter: `auto` is the first non-software DXGI adapter (`IDXGIFactory1::EnumAdapters1`), which
  is the primary display adapter, or no filter at all when DXGI cannot list; an index or LUID must
  name a listed adapter (`AdapterMissing`, DXGI failures are `AdapterEnumeration`). The LUID goes
  to `MFTEnum2` as `MFT_ENUM_ADAPTER_LUID` (8 bytes, low part first), with
  `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER` and the codec subtype as the output
  type. `resolve` fills an `auto` adapter with the host's `Gpu::luid` (`auto.md`).
- Selection (`select`, shared by `capabilities` and `open`): a pair counts only at 4:2:0 and at a
  depth the module has a profile for (H.264 High 8-bit, HEVC Main/Main10, AV1 Main 8/10-bit),
  otherwise `ChromaUnsupported`/`BitDepthUnsupported` before any COM call. Then every hardware
  transform of the codec is tried in the order `MFTEnum2` sorted them: activate, check
  `MF_TRANSFORM_ASYNC` (`MftNotAsync`), set `MF_TRANSFORM_ASYNC_UNLOCK` and `MF_LOW_LATENCY`, take
  `ICodecAPI` and `IMFMediaEventGenerator`, and configure (below). The first that accepts wins; a
  transform that refuses is shut down and the next is tried. No transform for the codec is
  `CodecUnsupported`, a refused media type at 10 bits is `BitDepthUnsupported`, otherwise the last
  refusal is returned. `capabilities` probes every pair at 1280x720 with the default video config
  and the configured adapter, rate control and params, so the hardware tests hold it equal to
  `open` (`capabilities_match_what_opens`).
- Configuration order: the `ICodecAPI` values from `codec_api::stream_settings` (low latency, no
  B-frames, an infinite GOP, then the user's `params`, then the rate control), the output type
  (codec subtype, size, frame rate, square pixels, progressive, `MF_MT_AVG_BITRATE`, the profile
  in `MF_MT_MPEG2_PROFILE`, primaries, transfer, matrix, nominal range and chroma siting),
  then the input type (the transform's own NV12 or P010 offer with the same size, rate and colour laid over it, or a type built from scratch when it lists none; an offer
  without that subtype is `MediaTypeRejected`), then `MFT_MESSAGE_NOTIFY_BEGIN_STREAMING` and
  `START_OF_STREAM`. Display P3 and custom primaries have no `MFVideoPrimaries` code and fail at
  open with `ColorPrimariesUnsignalable`.
- HDR levels. Media Foundation has no attribute for the mastering display primaries, so
  `insert_hdr` (`src/hdr/insert.rs`) writes both messages into the transform's keyframes
  (`stream::complete`); other frames are not touched.
  - The media type carries none of the four luminance attributes (`MF_MT_MAX_MASTERING_LUMINANCE`,
    `MF_MT_MIN_MASTERING_LUMINANCE`, `MF_MT_MAX_LUMINANCE_LEVEL`,
    `MF_MT_MAX_FRAME_AVERAGE_LUMINANCE_LEVEL`). A transform that turned them into an ST 2086
    message could only write one without the primaries, and since a message already in the stream
    is never repeated, that one would win over the complete one.
  - The place is after the last header or metadata unit in front of the first picture unit, found
    by walking only that far: AUD, parameter sets and SEI for H.264 and HEVC, temporal delimiter,
    sequence header and metadata for AV1. So the SEI comes after a buffering period SEI, which
    H.264 wants first, and before an H.264 prefix NAL, which must touch its slice. Zeros before a
    start code stay with the NAL they precede, and the new SEI has a four-byte start code, since
    it may open the access unit.
  - A message the transform wrote is kept, whatever its values, and only a missing one is added.
    A unit without a picture, or with an OBU size that runs past its end, is left alone.
  - The messages are spliced into the pooled buffer: the picture data moves once, on keyframes.
- `ICodecAPI` values and their refusal: the low-latency three (`CODECAPI_AVLowLatencyMode`,
  `CODECAPI_AVEncMPVDefaultBPictureCount` 0, `CODECAPI_AVEncMPVGOPSize` `u32::MAX`) are skipped
  when refused; the rate-control mode (`Cbr` is `eAVEncCommonRateControlMode_CBR`, `Vbr`
  `PeakConstrainedVBR` with the maximum as `CODECAPI_AVEncCommonMaxBitRate`, `ConstantQuality`
  `Quality` with `CODECAPI_AVEncVideoEncodeQP`, AV1 `qp * 5` up to 255) is
  `RateControlUnsupported` when refused; `CODECAPI_AVEncCommonMeanBitRate` (bits per second) is
  `CodecApiValue`; the buffer size (`video.vbv_frames` frames at the peak rate, `src/rate.rs`) is
  skipped when refused. Every value is set without asking `IsSupported` first, which some vendors
  do not implement.
- `params` keys, all `u32`: `quality-vs-speed` (`CODECAPI_AVEncCommonQualityVsSpeed`, 0 to 100),
  `gop-size`, `min-qp`, `max-qp` (`CODECAPI_AVEncVideoMinQP`/`MaxQP`). Another key is
  `UnknownParameter`, a bad value `InvalidParameterValue`, both at open before COM; a value the
  transform refuses is `DriverParameterUnsupported` naming the key.
- Input follows the CPU input contract: `reads_planes` is true, and `encode_planes` packs the
  `YuvFrame` straight into a new `MFCreateMemoryBuffer` per frame (`pack.rs`: NV12, or P010 with
  the samples in the top 10 bits, little-endian; rows of the width rounded up to even, the odd
  column repeated; chroma after the luma), so there is one copy. `encode(&Frame)` takes a
  `FrameBuffer::Shm` through `YuvFrame::from_frame`; anything else is `CpuFrameRequired`. The
  sample time is the capture timestamp in 100 ns units and the duration one frame at the stream
  rate. Zero-copy D3D11 input is `host-windows-encode-d3d11` in `docs/FEATURES.md`.
- Events (`Session::exchange`): `METransformNeedInput` grants one input credit, and a frame is
  submitted with `ProcessInput` only against a credit, so one frame is in flight;
  `METransformHaveOutput` calls `ProcessOutput` once (with a sample the module allocates, of the
  stream's `cbSize` or the raw frame size, unless the transform provides its own);
  `MF_E_TRANSFORM_STREAM_CHANGE` renegotiates the output type from the transform's first offer;
  `MEError` or a failed event status is `MftFailed`. The call waits on `GetEvent` until its frame's
  output arrives. A transform that asks for the next input before it emits the current output
  (pipelined) makes the wait switch to polling (`MF_EVENT_FLAG_NO_WAIT` every 250 µs) for at most
  50 ms, after which `encode` returns `None` and the output comes out of a later call; outputs are
  queued and returned one per call in order.
- Output: the sample is read with `ConvertToContiguousBuffer` into a `FramePool` buffer through
  `AccessUnit` (an AV1 temporal delimiter is prepended when missing), the timestamp is the
  output's sample time (else the oldest submitted one), and `keyframe` is
  `MFSampleExtension_CleanPoint` or, failing that, the bitstream (`stream.rs`: an H.264 IDR slice,
  an HEVC IRAP, an AV1 sequence header). `request_keyframe` sets
  `CODECAPI_AVEncVideoForceKeyFrame` before the next input; `set_bitrate` sets
  `CODECAPI_AVEncCommonMeanBitRate` on the running transform (a no-op under constant QP, and
  stored for a session not yet open). With `video.resolution` unset, `new` validates the choice at
  1280x720 and the session opens on the first frame; a later size is `FrameResolutionMismatch`.
- Tests (`src/mediafoundation/tests.rs` and each module's own): the codec API mapping, params,
  media type attributes (colour codes, profiles, no HDR levels), packing, keyframe detection and
  its HDR insertion, adapter choice, refusals and time units are pure and run under Wine
  (`CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine WINEDEBUG=-all cargo xwin test --target
  x86_64-pc-windows-msvc -p rusplay-encode --features mediafoundation`); `capabilities` against
  `open`, keyframes on start and on request, HDR levels on every keyframe, every rate control and
  first-frame resolution need a hardware transform and skip visibly without one (failing under
  `RUSPLAY_REQUIRE_HW=1`). None has run on Windows hardware yet, so what a real transform writes
  around the inserted messages is unseen. The insertion itself builds in tests on every platform:
  `src/hdr/insert/tests.rs` holds hand-made awkward units, and `src/hdr/insert/encoded_tests.rs`
  (Linux) inserts into x264, x265, SVT-AV1 and VAAPI streams and decodes them through libavcodec,
  rav1d and VAAPI, expecting the levels and unchanged samples. x265 writes a zero content light
  level beside a mastering display given alone, and libavcodec reports H.264 levels only on the
  keyframe that carries them; the tests name both.

## Device input

- `rusplay_encode::device` says what GPU memory a hardware backend takes, always compiled so the
  host can plan without the backend feature: `device_input(backend, format)` gives the
  `DeviceMemory` (`DmaBuf` for VAAPI, `OpaqueFd` for NVENC), the `DevicePlanes` (`SemiPlanar` for
  4:2:0, `Planar` for NVENC 4:4:4; samples above 8 bits sit in the high bits in both) and the
  fourcc, or `None` (software backends, Media Foundation, which takes CPU frames only, VAAPI above
  4:2:0, whose DMA-BUF formats are packed, and NVENC 12-bit). NVENC 4:2:2 is `SemiPlanar` `NV16`/`P210`. `check_device_layout` checks a plane layout against it: the plane
  count for VAAPI, `nvenc::layout::dma_buf_layout` for NVENC (`BackendNotCompiled` without the
  feature). Tests hold both tables to `vaapi::format` and `nvenc::layout`.

## CPU input contract

Software encoders take a `rusplay_core::Frame` whose buffer is `FrameBuffer::Shm`. A
`FrameBuffer::DmaBuf` or `OpaqueFd` is `CpuFrameRequired`. The planar layout is fixed by the configured
`video.pixel_format`, and `format` must match it exactly or the frame is `FrameFormatMismatch`
(never converted):

| Chroma | 8-bit | 10-bit | 12-bit |
|---|---|---|---|
| 4:2:0 | `YU12` | `I010` | `I012` |
| 4:2:2 | `YU16` | `I210` | `I212` |
| 4:4:4 | `YU24` | `I410` | `I412` |

- `YU12`, `YU16` and `YU24` are the DRM fourccs of the 8-bit planar formats. The 10/12-bit codes
  are a Rusplay convention (the kernel has no 3-plane 16-bit DRM formats): planar, little-endian
  16-bit samples, value in the low bits (10-bit maxes at 1023).
- `Shm { data, stride }` (`data` is a `ShmBytes`, a `Vec<u8>` that may return to a pool on drop): `stride` is the luma row pitch in bytes and must be at least
  `width * bytes_per_sample`. The three planes follow each other in `data`, Y then U then V, each
  plane `rows * pitch` bytes. The chroma pitch is `ceil(stride / 2)` where chroma is
  horizontally subsampled (4:2:0, 4:2:2) and `stride` for 4:4:4. Chroma rows are `ceil(height / 2)`
  for 4:2:0 and `height` otherwise. A shorter buffer is `FrameBufferTooShort`. The luma stride
  must be at least `width * bytes_per_sample` and the derived chroma pitch at least
  `chroma_width * bytes_per_sample`, else `FrameStrideTooSmall` (an odd width at minimum stride
  with 10/12-bit 4:2:0 or 4:2:2 trips the chroma check); either pitch not a multiple of the sample
  size is `FrameStrideMisaligned`, since the backends read `u16` samples.
- Samples follow `video.color`: range, matrix and transfer are signalled in the stream, never
  applied by the encoder.
- `rusplay_encode::input` holds the contract in code: `fourcc_for`, `pixel_format_of` and
  `YuvFrame::from_frame`, which every software backend and the VAAPI and NVENC uploads use and which a
  colour-convert stage can call to produce frames.
