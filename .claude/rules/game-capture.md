---
paths:
  - "crates/rusplay-gamecap/**"
  - "crates/rusplay-vklayer/**"
  - "crates/rusplay-capture/src/game.rs"
  - "crates/rusplay-capture/src/game/**"
  - "crates/rusplay-host/src/game.rs"
  - "dist/vulkan/**"
  - "xtask/src/vklayer.rs"
---

# Game capture (Vulkan layer)

KWin's screencast (6.8, the portal's PipeWire node) delivers only 8-bit `BGRA`/`BGRx` with no
colour description: it renders the screencast into an sRGB target, and its HDR output encoding is
done by the display pipeline after composition, so neither the portal nor a KMS grab can carry a
game's HDR. Games are therefore captured at the source: an implicit Vulkan layer in the game's
process copies every presented swapchain image into exportable DMA-BUFs and hands them to the
host over a Unix socket, with the swapchain's colour space and `vkSetHdrMetadataEXT` metadata.
Proton games reach Vulkan through DXVK or vkd3d-proton, so this covers D3D9 to D3D12 too. No
compositor is changed. The precision is the game's own: an 8-bit swapchain is captured as 8
bits and deepened by the stream (`eight_bit_source`, `auto.md`), and a 10-bit, FP16 or HDR10
swapchain keeps all of its bits.

## Crates

- **`rusplay-gamecap`** is the wire protocol and socket, shared by both ends: message types with
  their encode/decode (`message.rs`, little-endian, tagged, `MAX_MESSAGE_LEN` 1024), `SurfaceColor`
  (the `VkColorSpaceKHR` values, raw so the host maps them) and `HdrMetadata` in ST 2086 units
  (chromaticity ×50000, luminance ×10000, MaxCLL/MaxFALL nits), `Channel` (a `SOCK_SEQPACKET`
  with one fd per message through `SCM_RIGHTS`, non-blocking sends, `ChannelFull` instead of a
  wait), `Listener` (creates the socket directory 0700, removes a stale socket, refuses a live
  one, removes its file on drop only if the inode is still its own) and `wait_any` (poll over
  several fds). The address is a `SocketAddress`: `$RUSPLAY_GAME_CAPTURE_SOCKET` (or
  `capture.game.socket`), where a leading `@` names an abstract socket and anything else a path,
  else the abstract socket `@rusplay-game-capture-<uid>`. The default is abstract because Steam
  runs games in a pressure-vessel container that mounts only chosen entries of `XDG_RUNTIME_DIR`
  (Wayland, PipeWire, D-Bus), so a file socket there is invisible to the game, while the
  container shares the host's network namespace, where abstract names live. An abstract name has
  no file permissions, so both ends check `SO_PEERCRED`: the host accepts only a layer of its own
  uid and the layer talks only to a host of its own uid (another user could bind the name first).
  A path socket keeps the 0700 directory, stale-file and drop handling; an abstract one is
  `SocketInUse` on `EADDRINUSE` and vanishes with its listener.
- **`rusplay-vklayer`** is the layer, a `cdylib` (`librusplay_vklayer.so`), Linux only
  (`LINUX_ONLY_PACKAGES`). It never panics on a game's thread in practice (release builds abort),
  and any failure leaves the game running uncaptured.
- **`rusplay-capture::game`** (`GameCapture`, Linux) is the host's listener; **`rusplay-host::game`**
  (`GameSwitch`) puts it in front of the desktop.

## Protocol

- Layer to host: `Hello { version, pid, name }`, `Swapchain { generation, width, height, fourcc,
  modifier, color, slots }`, `Buffer { generation, slot, planes }` with the dma-buf fd,
  `Frame { generation, slot, sequence }` with an optional sync-file fd (absent means already
  signalled), `HdrMetadata { generation, metadata }`, `Retire { generation }`.
- Host to layer: `Formats { fourcc, modifiers }` once per format it can import (the GPU's
  `DmaBufImporter::modifiers`, never the implicit modifier), then `Ready`, then
  `Release { generation, slot }` whenever a frame's `BufferLease` drops.
- Every field is written little-endian at a fixed width, never as a struct or a `usize`, so a
  32-bit layer and a 64-bit host agree; tests pin the exact bytes of every message.
- `Swapchain` carries the raw `VkColorSpaceKHR` value and the raw fourcc, so a colour space or a
  format learnt later needs no new `PROTOCOL_VERSION`: a layer that predates it already sends it,
  a host that predates it reads the space as `Other` and refuses it, and never announces the
  format, which the layer reports as `FormatRefused`.
- A generation is one set of export buffers: a swapchain's, rebuilt when its size or format
  changes or the host reconnects with other formats. Slots are `FREE` or `HELD`; the layer copies
  only into a free slot whose fence has signalled. There are eight slots (`SLOTS`, the protocol's
  `MAX_SLOTS`): the host can hold four at once (handoff, capture cadence, mailbox, encode), and
  with four slots the layer found none free and skipped presents, so the stream ran well below
  the game.

## Layer

- Loader interface 2 (`vkNegotiateLoaderLayerInterfaceVersion`), dispatch by the dispatchable
  handle's key, `vkSetDeviceLoaderData` on the command buffers it allocates. It intercepts
  instance and device creation and destruction, `vkGetDeviceQueue(2)`, swapchain creation and
  destruction, `vkQueuePresentKHR` and `vkSetHdrMetadataEXT`. Hooks that need an extension are
  returned only when the next layer has the function.
- Device creation adds `VK_EXT_image_drm_format_modifier`, `VK_EXT_external_memory_dma_buf`,
  `VK_KHR_external_memory_fd`, `VK_KHR_external_semaphore_fd` and, when present,
  `VK_EXT_queue_family_foreign`, on Vulkan 1.2 or later; if the driver refuses the device with
  them it is created as the game asked, uncaptured. Swapchains get `TRANSFER_SRC` added when the
  surface allows it, else the original request.
- Formats (`format.rs`): `B8G8R8A8` (UNORM or SRGB) is `XR24`, `R8G8B8A8` `XB24`,
  `A2R10G10B10` `XR30`, `A2B10G10R10` `XB30`, `R16G16B16A16_UNORM` `XB48`,
  `R16G16B16A16_SFLOAT` `AB4H`. The export image's
  modifier is the first of the device's `TRANSFER_DST` modifiers that the host can import and the
  driver can export.
- Per present: the submit waits the game's semaphores at `TRANSFER`, moves the swapchain image to
  `TRANSFER_SRC`, copies into the slot (which then goes to the foreign queue family), moves the
  image back to `PRESENT_SRC`, and signals two semaphores: one the present waits on instead of the
  game's, and one exported as a sync file that travels with `Frame`. Nothing in the layer waits on
  the GPU; a slot whose previous copy has not finished is skipped, and no frame is sent while the
  host is away or no slot is free.
- The connection is a background thread (`rusplay-gamecap`) that reconnects every second, so the
  host may start before or after the game.
- Enabled per game with `RUSPLAY_GAME_CAPTURE=1` (Steam launch options:
  `RUSPLAY_GAME_CAPTURE=1 %command%`), disabled with `RUSPLAY_GAME_CAPTURE_DISABLE=1`. For HDR
  under Proton the game must use the Wayland driver and HDR must be on in DXVK/vkd3d-proton:
  `PROTON_ENABLE_WAYLAND=1 PROTON_ENABLE_HDR=1` (`DXVK_HDR=1` on older Protons), then HDR in the
  game. KWin's Wayland surfaces offer `HDR10_ST2084`, `EXTENDED_SRGB_LINEAR` and 10-bit sRGB
  formats; an XWayland (X11 WSI) game sees only 8-bit sRGB.
- A 64-bit and a 32-bit (`i686-unknown-linux-gnu`) build, one manifest each:
  `rusplay_game_capture.json` (`VK_LAYER_RUSPLAY_game_capture`, `library_arch` 64) and
  `rusplay_game_capture.x86.json` (`VK_LAYER_RUSPLAY_game_capture_x86`, `library_arch` 32,
  manifest format 1.2.1). The loader skips the manifest of the other word size; a loader too
  old for `library_arch` finds two differently named layers and fails to load the wrong one, as
  with other layers built for both. Both read the same environment variables and speak to the same host.
- Installed by `cargo xtask install-vk-layer` (the libraries under `$XDG_DATA_HOME/rusplay/` and
  `$XDG_DATA_HOME/rusplay/lib32/`, the manifests under
  `$XDG_DATA_HOME/vulkan/implicit_layer.d/`), or by the Arch packages: `rusplay`
  (`/usr/lib/rusplay/`) and, from its own PKGBUILD so that `rusplay` never needs multilib,
  `lib32-rusplay-vklayer` (`dist/arch/lib32`, `/usr/lib32/rusplay/`). A test keeps the manifests in
  `dist/vulkan/` identical to what xtask writes.

## Host

- `GameCapture::listen(GameOptions)` binds the socket and runs `rusplay-game-capture`: it polls the
  listener and the current connection, the newest connection replacing the old one (a restarted
  game). After `Hello` with the right version it sends `Formats` and `Ready`; a message before
  `Hello`, an undecodable one, more than eight buffer sets or a bad slot closes the connection.
  For a `Frame` with a sync file it attaches the fence to the dma-buf as a write fence
  (`attach_write_fence`, `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`), so the host pipeline's
  `gate_on_writes` stages it as a GPU wait and the listener never blocks on the game's GPU work;
  only if the kernel refuses does it wait for the sync file up to
  `capture.dmabuf_fence_timeout_ms` (a timeout still delivers the frame and counts
  `fence_timeouts`). It dups the buffer fd and publishes a
  `FrameBuffer::DmaBuf` whose lease sends `Release` into the `latest` handoff, so a superseded
  frame is released at once. `GameStats` counts connections, frames, refusals and fence
  timeouts, and every five seconds with traffic the listener prints the received frame rate and
  refusals to stderr.
- Colour (`describe`, pure): sRGB → BT.709 sRGB, `BT709_NONLINEAR` → BT.709/BT.709,
  `DISPLAY_P3_NONLINEAR` → Display P3 sRGB, `HDR10_ST2084` → BT.2020 PQ, `HDR10_HLG` → BT.2020
  HLG, all full range; `EXTENDED_SRGB_LINEAR` with `AB4H` → BT.2020 PQ, because the host's
  `ScrgbEncoder` turns scRGB into PQ (as for Windows desktop capture). `BT709_LINEAR`,
  `BT2020_LINEAR` and `DISPLAY_P3_LINEAR` → their own primaries with `TransferFunction::Linear`,
  in every format, and are SDR: 1.0 is the reference white, the same white as an sRGB 1.0, and
  HDR metadata is ignored. The Vulkan spec says only "encoded using a linear transfer function"
  for them and gives no luminance; Mesa tags such a surface `ext_linear` with the protocol's
  default luminances (primary volume maximum and reference white both 80 cd/m²) and no extended
  range, and the compositor anchors reference white to reference white. Values outside 0..1,
  which FP16 can hold, are therefore out of range and clamp when the frame is coded.
  `EXTENDED_SRGB_LINEAR` is the one linear space read as absolute: it is Windows scRGB (Mesa uses
  `create_windows_scrgb` for it), 1.0 is 80 cd/m² and values above 1 are highlights. HDR metadata becomes
  `HdrLevels::mastering`/`content_light` when valid, otherwise the configured levels stay.
  `PASS_THROUGH` is first read by `interpret_pass_through` under `capture.game.pass_through`
  (`wine`, the default, or `refuse`). Wine's Wayland driver (Proton 11, HDR on unless
  `DXVK_NO_HDR`) gives the host Vulkan driver `PASS_THROUGH` and sets the colour itself on the
  Wayland surface through `wp_color_management_v1` (KWin's `windows_bt2100` and `windows_scrgb`
  descriptions), so the layer never sees `HDR10_ST2084`. Under `wine` a 10-bit format reads as
  `HDR10_ST2084`, `AB4H` as `EXTENDED_SRGB_LINEAR` and an 8-bit one as sRGB; `refuse` refuses
  pass-through like any unmodelled space. Witcher 3 (vkd3d-proton) presents `XR30` pass-through
  in HDR. The host prints each connection and each swapchain's format, colour space and outcome
  to stderr. Any other pairing (Adobe RGB, pass-through under `refuse` or in `XB48`,
  whose coding nothing names, scRGB in a UNORM format, FP16 in sRGB) is refused: the frame is released at once and counted in `refused`.
- `GameSwitch` (with the `pipewire` feature) wraps the lead display's PipeWire source in
  `feed_from_session` when `capture.game.enabled` (default on). With `capture.game.fullscreen_only`
  (default on) a game frame counts only when its size equals the latest desktop frame's (the
  output's native size), so a windowed game leaves the desktop streaming; a game frame before
  any desktop frame counts. A fullscreen game rendering below the output's resolution (Wine
  scales it) therefore also streams the desktop, which shows it at 8 bits. A counted game frame
  wins; while
  the last game frame is younger than `capture.game.idle_ms` (default 500, 50 to 10000) desktop
  frames are only kept (the newest), and once the game goes idle that kept frame goes out at once
  so a static desktop shows without waiting for damage. It waits on one `Signal` attached to both
  handoffs, bounded by the idle deadline. Shared-memory fallback, output offer and refresh
  are the desktop's, and so is the cursor, moved onto the game's picture (below). A game's size or colour differs from the desktop's, so each switch reopens
  the encoder with a keyframe through the existing resize and `color_mode = "source"` paths.
- Cursor: the desktop stream of the display stays the only source of the cursor's position and
  shape, in desktop pixels. `GameSwitch` publishes the `Cover` (desktop size and game frame size)
  through `FrameSource::desktop_cover` while its last frame is the game's, and
  `CursorSpace::on_canvas` (`cover.rs`, pure) turns it into the space the message names.
  - Equal sizes, which is every game under `fullscreen_only`, change nothing.
  - A game of another size is taken as fullscreen and scaled by the compositor, by Wine or by the
    game's viewport: fitted into the display with its shape kept and centred between bars. The
    message then names the fitted rectangle in desktop pixels as its space, so the client scales
    the sprite along with the position. A position over a bar falls outside the picture.
  - A windowed game captured with `fullscreen_only` off is placed as if it were fullscreen, so its
    cursor is off: nothing tells a layer or a host where a Wayland window is.
  - A game that draws its own cursor hides the system one, which the capture reports as a hidden
    sprite (`capture.md`), so it is never drawn twice.
- `capture.game.socket` overrides the socket address. A second host on the same socket fails to start
  with `GameListen` (the socket is live); turn `capture.game.enabled` off on one of them.
- `AB4H` imports as `DmaBufFormat::Abgr16161616f` (`Rgba16Float`) and, unless its transfer is
  `Linear`, goes through `ScrgbEncoder` before the route, the fence staged for that submit
  (`fenced_upstream`). `XB48` imports as `DmaBufFormat::Xbgr16161616` (`Rgba16Unorm`).
- A stream that follows its source never carries linear light, which would band in the shadows at
  8 or 10 bits: `follow_source_color` takes `ColorSpace::perceptually_coded`, the same primaries
  with the sRGB transfer, and the ordinary route codes it (no extra pass). A linear BT.709 game
  over an sRGB desktop therefore keeps the encoder open across a switch.

## Limits

- Only the lead display is switched (`game-capture-display`).
- A DMA-BUF import rejection asks the desktop's PipeWire stream for shared memory, which does not
  help game frames; the layer only uses modifiers the host announced, so it should not happen.

## Tests

- `rusplay-gamecap`: protocol round trips, exact bytes, limits, truncation, the socket's stale and live
  handling and descriptor passing.
- `rusplay-capture/src/game/tests.rs`: a fake layer over a real socket (formats then `Ready`,
  leased frames releasing on drop, supersede, refusal, an unsignalled fence, the newest
  connection winning, a frame before `Hello`) and the colour table.
- `rusplay-host/src/game.rs`: the switch with synthetic handoffs. `cover.rs`: the cursor's space
  over a game of the same, a smaller, a larger, a narrower and a wider size, alone and on a canvas.
- `rusplay-vklayer/tests/present.rs` builds the layer with `$CARGO build -p rusplay-vklayer --lib`
  and takes the library path from cargo's JSON artifact message (nextest does not refresh the
  uplifted `target/debug/librusplay_vklayer.so`, so a path search loads a stale layer), then loads it explicitly (a temporary manifest,
  `VK_LAYER_PATH`, implicit layers disabled) into a Vulkan app presenting to a
  `VK_EXT_headless_surface` swapchain, receives the frame through `GameCapture`, imports it with
  `DmaBufImporter` and reads the cleared colour back. The 10-bit, 16-bit, HDR10, scRGB and linear cases skip
  visibly where the surface does not offer them, which Mesa's headless WSI does not (it has 8-bit
  sRGB only); a GPU-less machine skips them all.
- `cargo nextest run -p rusplay-gamecap -p rusplay-vklayer --target i686-unknown-linux-gnu` runs
  the same tests as 32-bit processes, `present.rs` building and loading the 32-bit layer; it needs
  the i686 standard library, a 32-bit linker and a 32-bit Vulkan driver.
