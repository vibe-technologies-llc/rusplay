---
paths:
  - "crates/rusplay-input/**"
  - "crates/rusplay-client/src/input.rs"
---

# Input

- `InputEvent` is the wire-neutral model: keys by evdev keycode, pointer motion (relative) and
  position (absolute, normalised to the stream), buttons by evdev button code (`BTN_LEFT` is
  `0x110`), scroll in wheel notches (1.0 is one detent, positive is down and right),
  gamepads by slot (buttons and axes, plus gyro and accelerometer samples and touchpad
  contacts, below), and touches by slot (`Touch { slot, event }`; `TouchEvent` is `Down` and
  `Motion` with positions normalised to the stream like `PointerAbsolute`, `Up` and `Cancel`;
  slots are below `MAX_TOUCHES`, 16, and a larger one is `TouchSlotOutOfRange` on decode).
- `InputError` carries typed data and is not `Copy`. Backend failures are their own variants
  (`Portal { step, source }`, `EiIo`, `EiProtocol`, `Wayland*`, `Uinput*`, `Uhid*`, `PhysicalGamepad*`),
  never a message string.
- Platform backends sit behind cargo features of `rusplay-input` and are off by default, so the
  default build pulls in none of them. The host enables the ones it uses when it wires the sinks.
- The client captures input from its gpui window (`wayland` feature, below) and from physical
  gamepads (`gamepad` feature), with the pointer locked in relative mode or absolute inside the
  stream rectangle (`input.pointer_mode`: `absolute`, `relative` or `auto`, switchable while
  streaming).
- Input goes out the moment it is captured, sent by the capturing thread (`client.md`) and never
  batched with media. The only merging is the `EventCoalescer` sum of motion deltas that were
  captured in one pass or piled up while the previous send was in progress.
- `wire` gives `InputEvent` a byte encoding for the protocol to carry: one tag byte, then
  little-endian fields, floats as raw IEEE bits, booleans as 0 or 1 (`encode_into` appends to a
  caller-owned buffer, `encoded_len` sizes it, `decode` takes exactly one event). Any other length,
  tag or boolean value is its own `Wire*` error. Gamepad events nest a second tag (0 connected, 1
  disconnected, 2 button, 3 axis, 4 sensor, 5 to 7 touchpad down, motion and up). The protocol
  crate wraps these bytes in a message and owns versioning; the layout changes only together with
  a protocol version bump. `record` adds the state records of the snapshot (below) and
  `InputRecord`, the decoder for either.

## Host injection (`libei` feature)

- The host injects through the RemoteDesktop portal and libei, the Wayland way: no X11 XTest, and
  no uinput for keyboard and pointer. `ashpd` (`remote_desktop`, `async-io`) opens the session and
  `ConnectToEIS` hands over the socket; the pure-Rust `reis` crate speaks the EI protocol, so no
  libei C library is linked.
- `libei::mapping` is pure and unit-tested: `translate` turns an `InputEvent` into an `EiRequest`
  (keycodes at or above `KeySet::CAPACITY` are `KeycodeOutOfRange` and buttons outside
  `0x110..0x120` are `ButtonOutOfRange`, so nothing is injected that the held-state repair
  cannot release),
  and `AbsoluteMapper` turns normalised stream coordinates into the logical pixels of the regions
  the EIS server advertises. `LibeiInjector` only holds the connection state around them.
- `LibeiInjector::connect` performs the EI handshake with a blocking read (the portal socket
  answers at once), then everything is non-blocking: `inject` drains the socket, tracks seats and
  devices, binds the capabilities `input.keyboard` and `input.pointer` allow, and sends. It
  answers pings through the `reis` event converter, so it must be called regularly or the server
  may drop the client; `service` runs that pass without an event, and the host calls it from its
  input loop. Once the compositor has closed the connection `pump` returns `SinkClosed` without
  reading the socket again.
- Devices start paused. `wait_ready` blocks until the compositor resumes one (the portal dialog
  may still be open). An event with no resumed device offering its capability returns
  `DeviceUnavailable`, and a device paused mid-session simply stops matching until resumed. A
  closed socket or `Disconnected` makes every later `inject` return `SinkClosed`.
- Each device is put in emulating state lazily (`start_emulating` with an increasing sequence)
  and every injected event is followed by its own `frame` with a `CLOCK_MONOTONIC` microsecond
  timestamp. Emulation is stopped when the injector drops.
  `InputSink::inject_batch` (default: `inject` per event, one result each) is overridden by
  `LibeiInjector`, which drains the socket once and flushes once for the whole batch, and by
  `SplitSink`, which routes each half's events to its own sink and returns the results in the
  original order. Each event still gets its own `frame`.
- Keys are sent as evdev keycodes, which are layout independent, so the host's own layout decides
  the symbols. The keymap the EIS server offers is read only for the lock masks below.
- Lock sync (`input.sync_locks`, default on, needs `input.keyboard`): `inject(InputEvent::Locks)`
  records the client's Caps and Num Lock state as `LockSync`'s desire instead of translating it.
  `EiEvent::KeyboardModifiers` reports the server's locked mask, which `LockMasks` (from the
  device's xkb keymap, read once at `DeviceAdded`) turns into a `LockState`. When the two differ,
  `sync_locks` taps `KEY_CAPSLOCK` / `KEY_NUMLOCK` (press and release) for the differing locks and
  consumes the desire; it runs from `service` and right after a `Locks` inject. Nothing is tapped
  before the first report, within `LOCK_SETTLE` of an injected lock key (the server's report of
  that key may still be on its way, and a tap would undo it), or again before the report that
  answers the last tap. Because the desire is consumed, a person pressing Caps Lock on the host
  is not fought. `LockSync` is pure and unit-tested.
- Absolute motion maps onto the bounding box of the regions selected by `AbsoluteTarget`:
  `Bounds` takes every region of the device, `Mapping(id)` only those whose mapping id equals the
  id the ScreenCast stream reported (`PortalStream::mapping_id`), `Regions(ids)` those whose id is
  in the list (the union of several captured displays, which is what the host's composite of all
  displays covers when every portal position is known); `Mapping` and `Regions` fall back to
  `Bounds` when nothing matches. The upper edge maps just inside the region, because a point on the
  far edge lies outside it. The target can change while the injector runs: `TargetHandle` (a
  cloneable target and a generation counter, bumped only by a real change) is followed with
  `LibeiInjector::follow_target`, and before each send the injector compares the generation and,
  on a change, rebuilds every device's mapper from the regions it kept when the device was added.
- Touch (`input.touch`, default on): the portal request adds `DeviceType::TOUCHSCREEN`
  (`PortalInputOptions::touch`, `StartedPortal::touch`) and the injector binds `Touch`. A touchscreen
  device gets the same `AbsoluteMapper` as an absolute pointer, selected by the same
  `AbsoluteTarget`, and `Capability::Touch` needs both. The slot goes out as the EI touch id. The
  injector keeps a `TouchSet` of touches it put down and drops a `Down` for a held slot and a
  motion, up or cancel for one that is not down (libeis may disconnect a client for those); the set
  is cleared when a touch device pauses or is removed.
- Scroll goes out as `ei_scroll.scroll_discrete` in value120 units (`notches * 120`), so wheel
  notches reach games as real wheel steps while fractional notches stay high resolution.

### Sharing one portal session with ScreenCast

`LibeiInjector::attach_session` takes `impl Into<Arc<RemoteDesktopSession>>`, because the portal
clipboard backend (`clipboard.md`) uses the same session object from its own threads; the host
wraps the session in an `Arc` after `start_selected`. The clipboard is requested on the session
before `Start` (`rusplay_clipboard::request_clipboard`), in the same permission dialog, and only
when clipboard sync is on and the compositor offers no data-control protocol.

The RemoteDesktop session type also implements ashpd's `IsScreencastSession`, so a host can ask
for screen and input in a single portal session and a single permission dialog. Rusplay's host
does not (see below), because that dialog has no display choice; the steps are kept for callers
that want it (`SharedScreencast`):

1. `RemoteDesktopSession::create()`.
2. Hand `session.session()` to `Screencast::select_sources` (and `open_pipe_wire_remote` later)
   in place of a ScreenCast-owned session.
3. `session.start(&PortalInputOptions::from_config(..))` selects the devices, starts the session
   and returns `StartedPortal`: the granted devices, the streams with node id, size and
   `mapping_id`, and the restore token covering both.
4. `session.connect_to_eis()` gives the fd for `LibeiInjector::connect`, then
   `injector.attach_session(session)` keeps the session alive for as long as the injector.

`LibeiInjector::open_standalone` runs steps 1, 3 and 4 for a host that wants input without a
ScreenCast session of its own. The host (`rusplay-host/src/portal.rs`, `open`) runs the two
sessions apart: the capture is a plain ScreenCast session whose screen chooser decides the display
(`host.md`), and the input is a RemoteDesktop session with `select_devices`, `start_selected` and
`connect_to_eis`, whose restore token is stored beside the capture one as `input-restore-token`.
A restore token from before the split (one file covering both) is just stale for the ScreenCast
session, so the first start after an update shows the chooser and the input dialog once. The
absolute pointer maps onto the `mapping_id` of the display the client is viewing, or onto every
captured display's for the composite (the host sets the `TargetHandle`, `host.md`), and onto the
bounds of every region when no region carries that id (`AbsoluteMapper::new_or_bounds`).

Live tests need a Wayland session with the portal and a person to confirm its dialog, so they are
`#[ignore]`d.

## Virtual gamepads (`gamepad` feature)

- Gamepads are virtual devices on the host so games see a native controller. They go through
  uinput with the pure-Rust `evdev` crate (`VirtualDevice`), not a portal: no portal exposes
  gamepad injection.
- Each connected slot is one uinput device imitating a wired Xbox 360 pad as the kernel `xpad`
  driver presents it: name `Microsoft X-Box 360 pad`, USB bus, vendor `045e`, product `028e`,
  version `0110`, so SDL, Steam and Proton apply their stock Xbox 360 mappings. Buttons are
  `BTN_SOUTH`, `BTN_EAST`, `BTN_NORTH` (the Xbox X), `BTN_WEST` (the Xbox Y), `BTN_TL`, `BTN_TR`,
  `BTN_SELECT`, `BTN_START`, `BTN_MODE`, `BTN_THUMBL`, `BTN_THUMBR`; axes are `ABS_X/Y/RX/RY`
  (-32768..32767, fuzz 16, flat 128), `ABS_Z/RZ` triggers (0..255) and `ABS_HAT0X/Y` (-1..1).
- `GamepadButton` and `GamepadAxis` carry fixed neutral ids, SDL's gamepad order, as associated
  constants (`GamepadButton::SOUTH`, `GamepadAxis::LEFT_X`, ...). The client maps its source
  (SDL, gilrs) onto them; unknown ids are `GamepadButtonUnknown` / `GamepadAxisUnknown`. Sticks
  are -1.0..1.0 with positive Y down, triggers 0.0..1.0, and values are clamped. The d-pad is four
  buttons that the mapper folds into the two hat axes, remembering which are held.
- `xbox360::Xbox360Mapper` (event to evdev `Report`) and `GamepadPool` (`pool.rs` at the crate
  root, shared with the Windows `ViGEmGamepads`: slot bookkeeping over a
  `GamepadFactory` of `GamepadDevice`s, which take a `GamepadEvent` themselves) are pure and tested
  with fakes; only `uinput` and `uhid` touch the kernel.
  `GamepadPool::handle` enforces the slot limit (`GamepadSlotOutOfRange`, limit
  `input.max_gamepads`, default 4, valid 1..=16), creates the device on `Connected` (ignored for a slot that is already connected, so a failed
  re-creation cannot leave a held pad without a device), drops it on
  `Disconnected` (the kernel removes the pad) and rejects button and axis events for a slot that
  is not connected (`GamepadNotConnected`).
- The pad type is `input.gamepad_personality` (`xbox360`, the default, `dualsense` or
  `dualshock4`), applied to every pad the host creates: `PersonalityFactory` makes a
  `UinputGamepad` or a `UhidGamepad` (`UhidGamepad::dualsense` or `::dualshock4`) and
  `VirtualGamepad` is the enum of the three.
- Pads also carry motion and a touchpad, which the Xbox 360 personality cannot show.
  `GamepadEvent::Sensor { sensor, x, y, z }` is a gyroscope (`SensorKind::Gyro`, radians per
  second) or accelerometer (`SensorKind::Accel`, metres per second squared) sample in the axes
  the kernel reports for the source node, SI units after the client divided out the device's
  evdev resolution. `TouchpadDown`, `TouchpadMotion` and `TouchpadUp` carry a finger below
  `MAX_PAD_FINGERS` (4) with positions normalised 0.0..=1.0 over the pad, and the click is
  `GamepadButton::TOUCHPAD` (15). Decoding rejects a finger at or above the limit
  (`PadFingerOutOfRange`), an unknown sensor kind (`WireUnknownSensorKind`) and any non-finite
  value (`NonFiniteValue`). `Xbox360Mapper` and so `GamepadPool` accept all of them and inject
  nothing, rather than erroring on every sample a DualSense sends.
- DualSense personality (`gamepad/dualsense.rs` pure, `gamepad/uhid.rs` the `/dev/uhid` side): the
  pad is a USB DualSense (`054c:0ce6`, bus USB) created with `UHID_CREATE2`, so the kernel
  `hid-playstation` driver binds it and creates the pad, `Motion Sensors` and `Touchpad` evdev
  nodes itself. The `uhid_event` is built and parsed by hand over a 4376-byte buffer (`rustix`
  `read` and `write`, no unsafe, no extra crate); every write is a whole event and every read
  buffer a whole event. The report descriptor (`REPORT_DESCRIPTOR`, checked by a test that sums
  its report sizes) declares input report 1 (64 bytes with the id), output report 2 (63) and
  feature reports 5, 9 and 32. `hid_add_device` runs in a kernel worker after `CREATE2`, so the
  driver's probe asks for the feature reports while the host keeps calling `poll_feedback`, whose
  `UhidDevice::service` answers each `UHID_GET_REPORT` at once (the kernel waits 5 seconds per
  request) and acknowledges `UHID_SET_REPORT`. The answers: 0x05 calibration, 41 bytes, with every
  denominator the driver divides by non-zero and chosen so calibrated values equal the raw counts
  (accelerometer 8192 per g, gyroscope 16 per degree per second, bias 0); 0x09 pairing info, 20
  bytes, whose MAC is unique per slot and process because the driver refuses a duplicate; 0x20
  firmware info, 64 bytes, hardware version at 24, firmware at 28 and update version at 44
  (0x0224, which selects the second vibration flag). Anything else is an `EIO` reply.
- `gamepad/model.rs` `PadModel` (`DualSense`, `DualShock4`) is everything `uhid.rs` needs to know
  about the pad it presents: name, vendor, product, version, report descriptor, the shared
  `PadReportState` (`pad_report.rs`, shared with the ViGEm DS4 target: the held buttons, sticks, triggers, sensors and two touch
  contacts, with the touchpad height as its only per-model parameter), the input report builder,
  the feature report answers and the output report parser. `UhidDevice::service` takes the model
  to answer `UHID_GET_REPORT`; `descriptor_walk` (test only) sums report sizes for both
  descriptors.
- DualShock 4 personality (`gamepad/dualshock4.rs`, pure, with the input report builder in
  `pad_report/dualshock4.rs` because ViGEm's DS4 target takes the same bytes): a USB DS4 v2 (`054c:09cc`, name `Sony
  Interactive Entertainment Wireless Controller`). Input report `0x01`, 64 bytes: sticks at 1 to
  4, buttons at 5 to 7 (the same bits as the DualSense: hat and face, shoulders and
  create/options/L3/R3, PS and touchpad click, with a 6-bit report counter in the top bits of byte
  7), the triggers at 8 and 9 (after the buttons, unlike the DualSense), a `u16` sensor
  timestamp at 10 (3 units per 16 microseconds), gyroscope at 13 and accelerometer at 19 (the same
  `i16` counts as the DualSense, so its calibration numbers are reused), status at 30 (cable
  connected, battery full), one touch report at 33 (count 1, a byte of timestamp, two 4-byte
  contact points encoded like the DualSense's) over a 1920 by 942 pad. Output report `0x05`, 32
  bytes: flag byte 1 bit 0 for the motors (right and weak at 4, left and strong at 5) and bit 1
  for the lightbar (6 to 8); there are no player LEDs or adaptive triggers, so those feedback
  variants never appear. Feature reports: `0x02` calibration (37 bytes, the DualSense's field
  layout), `0x12` pairing info (16, the MAC at 1) and `0xa3` firmware info (49, hardware version
  at 35 and firmware at 41). The 138-byte descriptor declares those five reports. Like the
  DualSense one it was written from the driver's semantics and never bound by the real driver.
- Presenting as USB means no CRC32 anywhere: input reports are `0x01`, 64 bytes, and the driver's
  output reports are `0x02`, 63 bytes, sent as `UHID_OUTPUT`. `DualSenseState::apply` folds a
  `GamepadEvent` into the state and says whether the report changed; the host writes the whole
  64-byte report after each change. Layout: sticks (0 to 255, positive Y down) at 1 to 4, triggers
  at 5 and 6, a sequence byte at 7, buttons at 8 to 10 (hat in the low nibble of byte 8 with 8 as
  neutral, square, cross, circle, triangle in the high nibble; L1, R1, L2, R2, create, options, L3,
  R3 in byte 9; PS and the touchpad click in byte 10, L2 and R2 also set from the trigger past 32),
  the gyroscope at 16 and accelerometer at 22 (little-endian `i16`, saturated), the sensor timestamp
  at 28 (3 units per microsecond), two touch points at 33 (contact id with bit 7 meaning no touch,
  then 12-bit x and y over 1920 by 1080) and a full battery at 53. Fingers 2 and 3 have no
  contact point and are dropped. The output report's rumble is read when either vibration
  flag (flag byte 1 bit 0, flag byte 39 bit 2) is set and becomes a `RumbleCommand` with
  `duration_ms` 0 (the client's `input.rumble_max_ms` ends it), the left motor strong and the right
  weak, each byte times 257. The same report's lightbar colour (flag byte 2 bit 2, bytes 45 to 47),
  player LEDs (bit 4, low five bits of byte 44) and adaptive trigger effects (flag byte 1 bits 2
  and 3, 11 bytes at 11 for the right trigger and 22 for the left) become the other
  `PadFeedback` variants; the lightbar brightness and setup bytes and the audio and mute fields are
  ignored.
- `PadFeedback` (`Rumble(RumbleCommand)`, `Lightbar`, `PlayerLeds`, `TriggerEffect`, each with its
  slot) is what `GamepadDevice::poll_feedback` yields and what the host turns into control
  messages and the client applies. `UinputGamepad` only yields rumble. `PhysicalGamepads::apply`
  routes it: rumble to `rumble` (above); the lightbar and player LEDs through the kernel LED class
  that `hid-playstation` registers per pad, found from the pad's `/sys/class/input/eventN/device`
  link (`inputM`): `/sys/class/leds/inputM:rgb:indicator/multi_intensity` gets `r g b` and
  `brightness` 255 (0 for black), and `inputM:white:player-1` to `-5` get 1 or 0 from mask bits 0
  to 4. A pad without those LEDs (an Xbox pad, a DS4, which registers separate
  `red`/`green`/`blue` LEDs instead, a slot with no pad) drops the message with no error, so
  does a client without `sysfs`. A write that fails on an LED that exists, normally because the
  LED files are root-only, is `PhysicalGamepadLed` and counts in the client's `feedback_failures`;
  a udev rule that gives the desktop user write access to `brightness` and `multi_intensity` of
  `SUBSYSTEM=="leds"` Sony pads is needed.
- Adaptive trigger effects have no evdev or LED class API (`hid-playstation` exposes none), so
  `PhysicalGamepads::apply` writes a raw output report to the pad's hidraw node
  (`gamepad/hidraw.rs`, pure builders tested without a pad). The node is found, never guessed,
  from the sysfs parent of the pad's `eventN` node (the HID device, `0003:054C:0CE6.0005`): the
  directory name gives the bus (`0003` USB, `0005` Bluetooth) and must be a DualSense
  (`054c:0ce6`) or an Edge (`054c:0df2`), and `<hid device>/hidraw/hidrawN` names the node, joined
  to the device root (`/dev`, `with_hidraw_root` for tests). One message is one report with the
  valid flag of that side only (flag byte 0 bit 2 for the right trigger, bit 3 for the left; the
  11 effect bytes at 10 and 21 of the common block), so the other trigger and every other
  output field are left alone. USB sends `0x02`, 63 bytes, the common block at 1. Bluetooth sends
  `0x31`, 78 bytes: a sequence byte (a per-pad counter, low four bits, shifted left by four), tag
  `0x10`, the common block at 3 and a little-endian CRC-32 (the standard reflected polynomial
  `0xedb88320`, `hidraw::crc32`, a small function tested against the `123456789` check value
  rather than a crate) over `0xA2` followed by the first 74 bytes. `apply` returns
  `FeedbackOutcome`: a pad with no sysfs parent, another model, or no hidraw node, a slot with no
  pad or a client without `sysfs` is `Dropped` with no error (as for LEDs), a written report is
  `Applied`, and a node that exists but cannot be opened or written, normally because hidraw is
  root-only, is `PhysicalGamepadTrigger` and counts in `feedback_failures`. The client's
  `feedback_commands` counts only `Applied` feedback (rumble keeps `rumble_commands`), a
  `Dropped` one counts in `feedback_dropped`. Needs a udev rule that gives the desktop user write
  access to the pad's hidraw, for example `SUBSYSTEM=="hidraw", ATTRS{idVendor}=="054c",
  TAG+="uaccess"` for USB and `SUBSYSTEM=="hidraw", KERNELS=="0005:054C:*", TAG+="uaccess"` for
  Bluetooth. Nothing here has run against a real pad; the tests write to a fake node.
- A failure to open `/dev/uhid` is `UhidPermissionDenied` (carrying the `PermissionDenied`
  source, and a message naming the udev rule) or `UhidOpen`, and the host handles it exactly like a
  uinput one: the `Connected` injection fails and counts in `input_failures`, with no fallback to
  the 360 pad. `InputError::is_device_access_denied` covers both, and the host's input stage prints
  the first such error of a session to stderr, so a missing udev rule is not silent.
- `/dev/uhid` is root-only on a stock system, so it needs a rule next to the uinput one, for example
  `KERNEL=="uhid", SUBSYSTEM=="misc", OPTIONS+="static_node=uhid", TAG+="uaccess"`, and the `uhid`
  module. The report layouts come from the kernel driver's semantics and were never bound by the
  real `hid-playstation` driver or SDL on the machine that wrote them; the live test
  (`gamepad::uhid::tests`, `src/hardware.rs` skip) checks the driver's three feature requests
  and skips visibly without `/dev/uhid` access or the `hid_playstation` module (a failure under
  `RUSPLAY_REQUIRE_HW=1`).
- `SplitSink` routes `InputEvent::Gamepad` to the gamepad sink and everything else to the
  desktop sink, so the host holds one `InputSink` made of `LibeiInjector` and `VirtualGamepads`.
- Permissions: creating Xbox 360 devices needs write access to `/dev/uinput`, and the `uinput` kernel
  module must be loaded (`modules-load.d` entry `uinput`). Do not run the host as root; grant the
  desktop user access with a udev rule such as
  `KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess"`
  (logged-in seat users), or a group (`GROUP="input", MODE="0660"`) the user belongs to. Without
  it `Connected` fails with `UinputCreate` carrying the `PermissionDenied` source. The live tests
  are `#[ignore]`d and need that access.
- Each virtual pad advertises `FF_RUMBLE` only (like `xpad`) and `ff_effects_max` of
  `MAX_RUMBLE_EFFECTS` (16). The uinput fd is non-blocking. `GamepadPool::poll_feedback` (also
  `VirtualGamepads::poll_feedback`) drains every connected pad's fd and appends `RumbleCommand`s; the
  host calls it from its input loop every few milliseconds, because the kernel blocks the game's
  `EVIOCSFF` upload until the owner answers it (30 s timeout, then the game sees an error).
- `RumbleTracker` (pure, one per pad, tested without hardware) holds the uploaded effects by the
  id the kernel assigned (`UI_FF_UPLOAD`), forgets them on `UI_FF_ERASE`, and turns `EV_FF` play
  events into commands: count `n > 0` starts the effect, `0` stops it. Only one effect is active
  per pad, the latest play wins, and stopping or erasing an effect that is not the active one
  emits nothing. Uploading over the active effect restarts it with the new strength. Unknown ids
  and non-rumble effect kinds are rejected to the game with `EINVAL`, or ignored for plays and
  erases, as the kernel would.
- `RumbleCommand { slot, strong, weak, delay_ms, duration_ms }` is what a rumble leaves `rusplay-input`
  as, wrapped in `PadFeedback::Rumble` (below):
  magnitudes are the kernel's `u16`, `duration_ms` is the effect length times the play count
  saturated at `u16::MAX`, and `0` means "until the next command for this slot" (the kernel's
  length `0`). A command with both magnitudes `0` is a stop (`RumbleCommand::stop`). FF gain and
  autocenter requests are not forwarded.

## Host injection on Windows (`win32` feature)

- `rusplay_input::win32` (`all(feature = "win32", windows)`, `windows-sys` only) is the Windows
  counterpart of `LibeiInjector` and `VirtualGamepads`: `SendInputInjector` for keyboard, pointer
  and touch, `ViGEmGamepads` for pads, combined as `SplitSink<SendInputInjector, ViGEmGamepads>`
  like on Linux. Neither needs a message loop, and neither is `Send` (touch injection buffers hold
  a `HANDLE`, the bus is an `Rc`): they are built on the thread that drives them, which is what
  `InputFeed::spawn`'s build closure does.
- Public API: `SendInputInjector::new(&InputConfig)`, `follow_area(AbsoluteArea)`, `area()`,
  `service()` and `InputSink`; `AbsoluteArea::new(Vec<DesktopRect>)`, `set`, `current`,
  `generation`; `DesktopRect::new(left, top, right, bottom)`, `width`, `height`, `is_empty`,
  `bounding`; `ViGEmGamepads::new(&InputConfig)`, `target()`, `substituted()`, `is_connected`,
  `poll_feedback` and `InputSink`; `ViGEmTarget` (`Xbox360`, `DualShock4`,
  `for_personality`) and `ViGEmRequest` (the request a `ViGEm` error names).
- `input.keyboard`, `input.pointer` and `input.touch` gate the classes exactly as libei's bound
  capabilities do: a disabled class is `DeviceUnavailable { capability }`, a gamepad event is
  `GamepadUnsupported`, a non-finite coordinate `NonFiniteValue`.
- `inject_batch` turns the whole batch into one `SendInput` call (lock syncs and touch frames,
  which are other calls, flush what is staged first). Each event owns a range of the `INPUT`
  array; when `SendInput` injects fewer than it was given (UIPI, a secure desktop), the events
  past the count are `InjectionBlocked { code }` with `GetLastError`, the others succeed, and an
  event that produced no input (a sub-pixel motion) succeeds.
- Keys go out as set-1 scancodes (`KEYEVENTF_SCANCODE`, `KEYEVENTF_EXTENDEDKEY` for E0 keys), so the
  host's layout decides the symbol, as with libei's evdev codes. The table is `scancode`, a
  portable pure module (`key_stroke`, `evdev_code`, `Scancode`, `KeyStroke`) that the Windows
  client capture (`win32_mapping.rs`) reads in the other direction. Pause has no scancode
  `SendInput` can replay (E1 1D 45), so it is the `VK_PAUSE` virtual key with scan 0x45;
  PrintScreen is E0 37 and NumLock E0 45, as Raw Input reports them. A keycode at or above
  `KeySet::CAPACITY` is `KeycodeOutOfRange`, one with no scancode `KeycodeUnmapped`.
- Relative motion is `MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE` in whole pixels with the
  fraction carried to the next delta (`Accumulator`), and the pointer speed and acceleration of
  the host apply, as they do to a real mouse. Buttons `0x110` to `0x114` are left, right, middle,
  `XBUTTON1` and `XBUTTON2`; anything else is `ButtonOutOfRange`. Scroll is wheel units of
  `notches * 120` (vertical negated, Windows' positive is up) with the remainder carried, so
  fractional notches reach high-resolution wheel consumers.
- Absolute motion maps onto the bounding box of the `AbsoluteArea`'s `DesktopRect`s (physical
  virtual-desktop pixels, the captured displays' positions) and is sent
  `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` normalised over the virtual screen, at each
  pixel's centre so either rounding Windows applies lands on it; the far edge maps just inside.
  With an empty area it maps onto the primary monitor. The area is a shared handle with a
  generation counter, like `TargetHandle`, so the host's display switch moves it without a round
  trip to the injector thread. `GetSystemMetrics` runs inside a per-monitor-aware v2 DPI scope
  (`SetThreadDpiAwarenessContext`), so a DPI-unaware host process still sees physical pixels.
- Touch is `InitializeTouchInjection` (lazily, up to `MAX_TOUCHES` contacts) and
  `InjectTouchInput`, with the semantics of libei's `TouchSet`: a `Down` for a held slot and a
  motion, up or cancel for a free one are dropped. Every frame carries every held contact (down
  `INRANGE|INCONTACT|DOWN`, held `INRANGE|INCONTACT|UPDATE`, up `UP` at its last position, cancel
  `UP|CANCELED`), and `service` re-sends held contacts every 50 ms because Windows cancels a
  contact that goes quiet. `ERROR_NOT_READY` is retried four times 200 microseconds apart; any
  other failure forgets the contacts and is `TouchInjection`. When the system has no touch
  injection, only touch events fail (`TouchInjectionUnavailable`).
- Lock sync uses the same `LockSync` and `LOCK_SETTLE` as libei: the host's Caps and Num Lock
  state comes from `GetKeyState` (toggle bit) on every `service` and `Locks` inject, and a tap is
  one `SendInput` of press and release.
- ViGEmBus (`win32/vigem/`): the bus is found through SetupAPI by its interface GUID
  (`{96E42B22-F5E9-42F8-B043-ED0F932F014F}`) and opened overlapped, lazily on the first
  `Connected`; its absence is `ViGEmBusMissing` (also `is_device_access_denied`), so a host
  without the driver keeps keyboard and mouse, only `Connected` fails. `CHECK_VERSION` must accept
  `COMMON_VERSION` 1 (`ViGEmBusVersion`). A `Connected` plugs a target (`PLUGIN_TARGET` with
  `045e:028e` for the 360 pad or `054c:05c4` for the DS4) under a serial walked from a per-host
  counter, waits on `WAIT_DEVICE_READY` (a pre-1.17 bus answers `ERROR_INVALID_PARAMETER`, which
  is taken as ready) and starts its notification request; `Disconnected` and drop unplug it.
  Failures are `ViGEm { slot, request, source }`.
- Reports: the 360 target takes `XUSB_SUBMIT_REPORT` from `XusbState` (buttons in the XInput
  bit order, sticks `i16` with Y up, triggers 0 to 255); motion and touchpad events are dropped.
  The DS4 target takes `DS4_SUBMIT_REPORT_EX`, whose 63 bytes are bytes 1 to 63 of the same
  input report the uhid DS4 builds (`pad_report::dualshock4::input_report` over
  `PadReportState`), so gyro, accelerometer and touchpad reach games; a bus that refuses the
  extended report gets the basic 9-byte one. The personality `dualsense` has no ViGEm target and
  becomes a DS4 (`substituted()` says so, for the host to tell the user).
- Feedback: one overlapped `XUSB_REQUEST_NOTIFICATION` or `DS4_REQUEST_NOTIFICATION` per pad is
  kept in flight and polled without waiting (`GetOverlappedResult` with `bWait` false) from
  `poll_feedback`, then reissued. The 360 answer is `PadFeedback::Rumble` (large motor strong,
  small weak, each byte times 257, duration 0); the DS4 answer is that rumble plus
  `PadFeedback::Lightbar` when the colour changed. A pending request is cancelled
  (`CancelIoEx`) and waited for before its buffer is freed.
- Every IOCTL code, struct size and field offset is asserted against the header
  (`protocol.rs` tests, source and version in `dependencies.md`); the mappings, the pool rules,
  the desktop mapping, touch frames and the injector's `INPUT` layouts are unit tests that run
  under Wine. The live bus test plugs, reports and unplugs both targets and skips visibly through
  `hardware.rs` without the driver. Nothing here has run on a real Windows machine.

## Client capture

- `capture` is pure and always compiled. `CaptureCore` is the state machine every platform
  backend feeds with raw events (`key`, `pointer_button`, `pointer_motion`, `pointer_position`,
  `scroll`) and that appends `InputEvent`s to a caller-owned buffer. Nothing is forwarded until it
  is engaged: a button press while released engages (and the click is swallowed, its release too),
  and so does the release chord. Neither engages while no `StreamRegion` is set, which is the case
  while the app shows its settings over the stream, and a press engages only inside the region
  (`CaptureCore::pointer_button_at` on Wayland, the platform captures' own hit test elsewhere), so
  the header, the details panel and the settings page keep their clicks. `release` (chord, window focus lost, shutdown) first emits key and
  button releases for everything it had forwarded as held, so the host never keeps a stuck key.
  Keys that were already down when it engaged are swallowed until released. `focus_lost` (keyboard
  leave) clears the physical-key set before releasing, because keys released while unfocused
  are never reported.
- The release chord is `input.release_chord`, any left or right modifier of each member
  (`ctrl-alt-shift` by default), detected on the press that completes it, which is not forwarded.
  Pressing it again re-engages.
- Client hotkeys are a chord-plus-key layer in `CaptureCore::key`, active only while engaged and
  gated by `input.hotkeys` (default on). With every modifier of `input.hotkey_chord` down
  (`ctrl-alt` by default), the press of `input.hotkey_fullscreen`, `hotkey_stats`,
  `hotkey_disconnect`, `hotkey_pointer_mode` or `hotkey_next_display` (`f`, `s`, `d`, `p`, `n`) is
  consumed: it is not
  forwarded, and its release is not either because it never entered `held_keys`. The chord's
  own modifiers were forwarded as they were pressed and are released with the user's fingers, so
  the host briefly sees Ctrl+Alt held with no key. The pointer key cycles the mode inside the core
  (the wayland handler re-syncs the pointer lock after every key); the others queue a
  `ClientAction` (`ToggleFullscreen`, `ToggleStats`, `Disconnect`, `NextDisplay`, at most eight
  pending) that the
  owner drains with `WaylandCapture::take_actions` / `StreamWindow::take_actions`; the app does it
  in its 50 ms poll. `HotkeyKey` is a closed set of letters and F1 to F12, mapped to evdev codes in
  `core.rs`. The release chord is checked first, so `validate` rejects a hotkey chord holding every
  modifier of the release chord (`HotkeyChordShadowsRelease`), and rejects one key bound to two
  actions (`HotkeyKeyReused`). Function keys are not defaults because Ctrl+Alt+Fn is the compositor's
  VT switch, which no client can inhibit.
- Holding Esc is the way out that needs no chord: an Esc held for `input.escape_hold_ms`
  (default 1000, 0 turns it off) queues `ClientAction::ExitFullscreen`, which the app applies only
  when the window is fullscreen, and while engaged it also releases input. It works while
  released too, so an uncaptured fullscreen window is left the same way. While engaged and the
  hold is on, the Esc press is withheld from the host: released before the hold time it goes out
  as a press when the key comes up and a release `input.escape_tap_ms` later (default 50, timed by
  the capture-thread `tick` like the hold; 0 sends both at once), because a game that polls key
  state once per frame never sees a press and release injected in the same instant. Held to the
  end the game never sees it, so a game menu does not open on the way out. Another Esc press
  during the replayed tap, or a release of input, sends its release first. Any other key or button
  pressed while Esc is withheld sends the Esc press first and cancels the hold, so Esc combinations
  and an Esc held as a game key still work. With the hold off Esc is forwarded as it happens.
  `CaptureCore::hold_escape(now, out)` keeps the timer, started by the first capture-thread `tick`
  (which calls `CaptureCore::advance`, the pending auto switch and the hold together, so the tests
  drive the same step) that sees Esc down and restarted by every Esc press or release, so the core stays clock free; a
  hold fires once per press, and an Esc already down when input engaged (suppressed) never counts.
- The hold shows its countdown only once it is clearly a hold: `CaptureCore::escape_hold(now)` is
  pure and returns `EscapeHold { since, hold, effect }` only while the hold is counting (the same
  test `hold_escape` uses, with the timer already started by a tick) and `now - since` has reached
  `input.escape_hold_indicator_delay_ms` (default 250, validated below `escape_hold_ms`), so a
  normal Esc tap to the host never shows it. It is `None` before the delay, after a release, once
  the hold is spent and once another key or button has flushed the withheld Esc. `HoldEffect` is
  what completion does as far as the core knows: `ReleaseInput` while engaged (it also queues
  `ExitFullscreen`), `ExitFullscreen` while released. The core does not know whether the window
  is fullscreen; the app picks the label from that (`ui.md`). `WaylandCapture::escape_hold` (and
  `StreamWindow::escape_hold`) evaluate it against the shared core at `Instant::now()`, like
  `is_engaged`, so the 10 ms capture tick that starts the timer is all the publishing needed.
- Touch (`input.touch`): `CaptureCore::touch_down/motion/up/cancel` take the compositor's touch
  ids and hand out the lowest free slot below `MAX_TOUCHES`, so the wire only ever sees small
  slots. A touch never engages (unlike a click): a touch that goes down while released, outside the
  `StreamRegion`, or with every slot taken is swallowed until it lifts, which also covers fingers
  that were down when the pointer or chord engaged. Positions are normalised through the region
  and clamped after the down. `release` lifts held touches with `Up` after the keys and buttons,
  and `wl_touch.cancel` sends `Cancel` for each. `EventCoalescer` keeps only the latest consecutive
  motion of one slot.
- Relative mode forwards `relative_pointer` deltas times `input.pointer_sensitivity` as
  `PointerMotion`. Absolute mode maps surface coordinates through the `StreamRegion` (the
  letterboxed picture rectangle in surface coordinates, set by the app) to `0.0..=1.0`, clamped,
  and drops positions while no valid region is set. `input.keyboard` and `input.pointer` gate each
  device.
- Which of the two is live is `ActivePointer`, separate from the selected `PointerMode`.
  `absolute` and `relative` pin it; `auto` follows the host cursor: `observe_host_cursor(visible,
  now)` (fed from `CursorState::visible`) targets absolute while the host cursor is visible and
  relative while it is hidden (a game that hides it wants deltas), and `tick(now)` commits the
  target only after it has held for `input.pointer_auto_delay_ms` (default 250), so a cursor that
  flickers never switches; repeated observations of the same target keep the first deadline.
  `auto` starts absolute and stays there while no cursor message has arrived (host
  `capture.cursor` set to `hidden` or `embedded` sends none). `set_mode` is the manual
  override: it pins the mode at once and cancels a pending switch, and returning to `auto`
  adopts the last observed cursor without the delay. `cycle_mode` walks absolute, relative,
  auto, skipping relative when the compositor lacks the relative-pointer globals
  (`set_relative_available`), where a request for relative is refused and auto never targets it.
  `wants_pointer_lock` (engaged and relative active) is the single source for the lock below.
- `EventCoalescer` merges consecutive `PointerMotion` and `Scroll` deltas, keeps only the latest
  `PointerAbsolute`, and keeps one value per (slot, axis) for pad axes, never across a key,
  button or pad connect or disconnect. Keys and buttons are never merged or reordered.
- `PadTranslator` turns raw evdev key and abs events of a physical pad into gamepad events: the
  inverse of `Xbox360Mapper` (`FaceLayout::Xpad`, evdev `BTN_NORTH` is the Xbox X) except for
  Sony pads (`FaceLayout::Positional`), sticks and triggers normalised through the device's own
  `RawAxis` range, `input.gamepad_deadzone` rescaled per stick axis, the hat folded into the four
  d-pad buttons, `BTN_TL2`/`BTN_TR2` turned into full trigger swings only on pads without
  `ABS_Z`/`ABS_RZ`, and unchanged axis values dropped. `PadSlots` hands out the lowest free slot
  below `input.max_gamepads` and keeps it for as long as the device stays.

### Physical gamepads (`gamepad` feature)

- `PhysicalGamepads` scans `/dev/input` for `event*` nodes once a second (opening only new
  ones, remembering nodes that are neither pads nor siblings, and dropping pads whose node
  vanished), accepts devices with `BTN_SOUTH`, `ABS_X` and `ABS_Y`, and `poll`s all pad fds
  and sibling fds together with `rustix::event::poll`, appending `Connected`, translated events
  and `Disconnected`. A read error removes the pad.
  `disconnect_all` removes every pad on shutdown. A host and a client on the same machine would
  capture the host's own virtual pads.
- Sibling nodes: a DualSense, DS4 or Switch Pro pad is up to three evdev nodes, the pad itself,
  a motion node (`INPUT_PROP_ACCELEROMETER`, `ABS_X/Y/Z` accelerometer and `ABS_RX/RY/RZ`
  gyroscope, no `BTN_SOUTH`) and a touchpad node (multitouch `ABS_MT_POSITION_X/Y`). The scan
  classifies every node (`NodeCaps::role`, pure) and keeps the pad, motion and touchpad ones with a
  `NodeIdentity` (vendor, product, `uniq`, `phys` and the sysfs parent of
  `/sys/class/input/eventN/device`, the HID device). `pair_siblings` (pure, tested with fake
  descriptions) pairs a motion and a touchpad node with a pad in path order, each sibling to one pad:
  vendor and product must match, a known parent on both sides decides alone, otherwise every
  known one of `uniq` and `phys` must agree and at least one must be known on both sides, so two
  identical pads, a laptop touchpad or a node with nothing in common never pair. Siblings
  attach on any scan after their pad connected, because the nodes appear one after another, and
  are dropped on their own when their node vanishes or fails to read (their held fingers and
  click are lifted) while the pad stays. `PhysicalGamepads::in_directory` takes no sysfs root, so
  tests pair on `uniq` and `phys` only.
- `MotionTranslator` turns the motion node's `ABS_*` events into `Sensor` events on `SYN_REPORT`,
  only once all three axes of a sensor reported, scaling by the node's evdev resolution (units
  per g for the accelerometer, per degree per second for the gyroscope, as `hid-playstation` and
  `hid-nintendo` declare) to metres per second squared and radians per second; a sensor whose
  resolution is zero or absent is never reported. `TouchpadTranslator` follows the multitouch
  slot protocol (`ABS_MT_SLOT`, `ABS_MT_TRACKING_ID`, position axes), reports a contact `Down`
  once both coordinates are known, `Motion` on later changes and `Up` on a lift or a new tracking
  id in the slot, ignores slots at or above `MAX_PAD_FINGERS`, normalises positions over the node's
  axis range, and maps the node's `BTN_LEFT` click to `GamepadButton::TOUCHPAD`.
- Rumble: `PhysicalGamepads::rumble` uploads one `FF_RUMBLE` effect per pad on first use, updates
  it in place afterwards and plays it once. `duration_ms == 0` and anything above
  `input.rumble_max_ms` are capped to that limit, so an infinite effect whose stop was lost ends
  by itself. `input.rumble_max_ms = 0`, a slot without a pad or a pad without `FF_RUMBLE` make the
  command a no-op; a failed ioctl is `PhysicalGamepadRumble`. Dropping the pad erases the effect,
  which stops the motors.
- Reading `/dev/input/event*` needs the usual device ACL (`uaccess` on gamepads) or the `input`
  group; without it the pad is simply not found. The motion and touchpad nodes are not
  joysticks to udev, so systemd's stock `uaccess` rule does not cover them: without a rule for
  them (for example `KERNEL=="event*", SUBSYSTEM=="input", ATTRS{name}=="*Motion Sensors",
  TAG+="uaccess"` and the same for `*Touchpad`) or the `input` group the pad works and its
  siblings are never opened or paired, and the next scan tries again.
- Live tests (`#[ignore]`, need `/dev/uinput`) create a virtual pad, read it back through
  `PhysicalGamepads` and round-trip a rumble effect through the host side, and create a pad with
  a motion and a touchpad node under a fake sysfs parent and check both pair and report. It
  skips visibly (`skipped <test>: ...` on stderr) when udev leaves those virtual nodes unreadable,
  which it does on a stock setup, so the pairing wiring is exercised only where the ACL exists.

### Wayland capture (`wayland` feature)

- `wayland::WaylandCapture::attach(WaylandTarget { display, surface }, CaptureOptions, sink)` is
  `unsafe` because the pointers must stay valid: it wraps gpui's own `wl_display` with
  `Backend::from_foreign_display` (a second event queue on the same connection, so gpui keeps
  working), binds `wl_seat`, `zwp_pointer_constraints_v1` and `zwp_relative_pointer_manager_v1`
  (the last two always when offered, required only when `input.pointer_mode` is `relative`) and
  runs a thread that reads through
  `prepare_read` with a 10 ms poll, so it can be stopped. `WaylandTarget` takes the raw pointers
  so `rusplay-input` does not depend on gpui; the app gets them from gpui's raw window handles.
  The connection must outlive the capture: stop or drop it before the window.
  `attach_with_thread_start` is `attach` with an `FnOnce() + Send` hook that runs first on the
  capture thread (`spawn_capture`, unit tested): every input event crosses that thread, and
  `rusplay-input` builds on `rusplay-config` only, so the client passes the hook that applies
  its `rusplay-priority` tuning (`priority.md`) instead of this crate depending on it.
- It makes its own `wl_pointer`, `wl_keyboard`, `wl_touch` (only with `input.touch` and a touch
  seat; downs count only on the target surface) and relative pointer on the shared seat. Keyboard
  keys arrive as raw evdev codes (layout independent, no xkb library); pointer buttons likewise.
  Lock state comes from `wl_keyboard.keymap` and `.modifiers`: the keymap text is read
  (`locks::read_keymap`, a positional read of the fd) only to find which real modifier the
  `Caps_Lock` and `Num_Lock` keys map to (`LockMasks::from_keymap` scans the `key <..>` blocks for
  the keysym and the `modifier_map` lines for the key, no xkb parser), falling back to the standard
  `Lock` (bit 1) and `Mod2` (bit 4) when the keymap is missing or says nothing; `mods_locked` then
  gives a `LockState`, which `CaptureCore::set_locks` forwards as `InputEvent::Locks` while engaged
  (also once on every engage, and again only when it changes; a release forgets what was sent).
  Events
  count only while the pointer or keyboard focus is on the target surface; keyboard leave
  releases. Scroll uses `axis_value120` when the compositor sends it, else `axis` divided by 10
  per notch, flushed on `frame`.
- The pointer lock follows `wants_pointer_lock` through one function, `sync_pointer_lock`, run
  after every engage, release, mode command and committed auto switch: it requests `lock_pointer`
  with persistent lifetime when the lock is wanted and none exists, and destroys it when it is
  not (never two at once: a second constraint on one pointer is a fatal protocol error for the
  whole connection). The relative pointer object exists in every mode and its motion is dropped
  unless relative is active. `engage`, `release`, `set_pointer_mode`, `cycle_pointer_mode` and
  the `HostCursorObserver` handed out by `host_cursor_observer` are commands to the capture
  thread, applied within one poll interval, which also calls `tick` each pass.
  `StreamWindow::capture_input` registers a cursor watcher that feeds the observer on every host
  cursor change; the app's stream header shows the mode and cycles it on click.
- Engaging also creates a `zwp_keyboard_shortcuts_inhibitor_v1` on the surface and seat when
  `input.inhibit_shortcuts` (default on) and `input.keyboard` are set and the compositor offers
  `zwp_keyboard_shortcuts_inhibit_manager_v1`, so Super, Alt+Tab and similar reach the host.
  Releasing destroys it (one inhibitor per surface and seat: a second is a protocol error). The
  compositor's `inactive` event means the user took its shortcuts back through the compositor's
  own escape combo, and the capture treats it as a release; clicking or the release chord engages
  again with a fresh inhibitor. The compositor may keep that escape combo, so the release chord
  stays the documented way out.
- The local cursor is hidden while engaged, by the capture itself, since gpui offers no hidden
  cursor style: on engage and on every pointer enter while engaged it calls
  `wl_pointer.set_cursor(enter serial, null)` on its own pointer object (the cursor belongs to the
  seat, so this hides gpui's cursor too). On release it sets the `default` shape through
  `wp_cursor_shape_manager_v1` (bound when offered, versions 1 to 2); without that protocol the
  cursor stays hidden until gpui next changes its style or the pointer re-enters. gpui may also
  set its cursor on an enter it handles after ours, which shows the cursor again until the next
  enter.
- Handlers collect events in `State::captured`, and the capture thread hands the `sink` closure
  one slice per pass, after every message already read has been dispatched (`State::deliver`), so
  motion that waited in the socket while the sink was sending is merged. The client's sink is
  `ClientStream::input()`'s `InputHandle::send_all`, which sends from this thread. In the app that wiring is
  `StreamWindow::capture_input` (`client.md`): the capture attaches to gpui's own `wl_surface`
  (the stream subsurface has an empty input region, so all pointer and keyboard events land
  there), and `set_layout` keeps `set_region` on the letterboxed picture rectangle in that
  surface's logical coordinates.
- Live tests (`#[ignore]`, need a compositor) attach to a plain `wl_surface` of a second
  connection on the same display.

## Wire contract between client and host

- Client input travels on `StreamKind::Input` datagrams (`rusplay_protocol::InputPacket`): the
  header `sequence` counts datagrams, the payload is a `current` section followed by a
  `previous` section, each a run of `[len u8][InputEvent::encode_into bytes]` records
  (`push_input_record`, `InputRecords`). `previous` repeats the preceding datagram's `current`.
- A host applies a datagram like this: `InputPacket::read`, then `InputSequence::admit(sequence)`:
  `Stale` is dropped, `Current` applies `current`, `PreviousAndCurrent` applies `previous` first
  and then `current` (one lost datagram is recovered, and the very first datagram recovers the
  lost sequence 0). Records decode with `InputEvent::decode`; a malformed one is dropped and
  counted. `InputSequence::reset` when a new client session starts. Events then go to the
  `SplitSink`, which routes gamepad events to `VirtualGamepads` and the rest to `LibeiInjector`.
- The client sends one extra datagram with an empty `current` `input.resend_delay_ms` (default
  2) after any datagram that changed key, button or pad-button state (`0` disables), so a lost
  final release is recovered even when nothing follows. The delay is short because it is how
  late a lost press or release arrives; a loss burst longer than it is the snapshot's to repair.
- Two datagrams lost in a row would still lose events, so the client also sends its held state
  as `StateRecord`s in an ordinary datagram of the same sequence, repeated by the next
  datagram's `previous` section like any other: every `input.snapshot_interval_ms` (default
  1000, `0` disables all snapshots), and sooner after a state change (`SnapshotSchedule` in
  `rusplay-client/src/input.rs`, pure and unit tested). A change pulls the next snapshot to 4
  resend delays after it, and each snapshot sent quadruples the gap to the next (8, 32, 128,
  512 ms at the default) until it reaches the interval, so a press or release lost with
  its repeat in a burst is repaired a few times the burst's length later instead of up to a
  second later, at the cost of a few datagrams per change. A later change restarts the back-off
  and never postpones a snapshot already due; a resend delay of 0 leaves only the interval. A record decodes through `InputRecord::decode`, which tells events from state by the
  tag byte (events use 0 to 10, state records 16 to 23). Each state record replaces one whole
  scope, so a snapshot split across datagrams, or a lost half of it, never undoes the other half:
  `Keys` and `Buttons` carry a `KeySet` bitset (96 bytes over evdev codes below 768), `Pads`
  the mask of connected slots (disconnect the others, connect the missing) and one `Pad` per
  connected slot its button mask and six axes (`PAD_AXES`), then for a pad that has reported them
  a `PadSensor` (tag 22: slot, kind, three `f32`) per sensor kind and a `PadTouchpad` (tag 23:
  slot, finger mask, then x and y per set finger). `PadState` holds them as `Option`s, and the
  touchpad's `fingers` is `Some` from the first contact on, so an all-lifted `PadTouchpad` still
  goes out and repairs a lost `TouchpadUp`. `reconcile` replays a differing sensor sample, lifts
  held fingers the record lacks, puts down the ones it adds and moves the ones that differ, and
  ignores both records for a slot that is not connected. Sensor and touchpad `Motion` events do
  not ask for the extra repeat datagram, and the coalescer keeps the latest sample per slot and
  sensor kind and the latest motion per slot and finger. `HeldInput::snapshot` writes them,
  from the events the client's input lane sent. The host applies a state record with
  `HeldInput::reconcile`, which turns the difference from what the host injected into events,
  releases before presses, and injects them like any other event (`input_events_repaired`
  counts them), so a lost release or press is repaired within one interval and a snapshot that
  agrees with the host injects nothing. State records with a pad slot of 16 or more, or a
  non-finite axis, are malformed. Keys and buttons above evdev code 767 cannot be held-tracked.
  `Locks` carries one byte, bit 0 Caps Lock and bit 1 Num Lock (any other bit is
  `WireInvalidLockBits`); `HeldInput` keeps it as `Option<LockState>`, unknown until the client's
  capture first reports, and a snapshot only names it once known. The same state also travels as
  `InputEvent::Locks` (tag 6) on every change, so the snapshot is its repair like for keys;
  `reconcile` turns a differing `Locks` record into that event, and `release_all` leaves locks
  alone because a lock is not a stuck key. `Touches` carries the `TouchSet` mask of held slots as
  a `u16`: `reconcile` lifts the held touches the record lacks and never invents a `Down` (the
  position is gone), so a lost `Up` is repaired. `ProtocolVersion::CURRENT` 16 added the lock and
  touch records and events, 22 the pad sensor and touchpad events and records, 23 the frame acknowledgement, the recovery request and the recovery flag and reference in the video frame header.
- Gamepad `Connected` and `Disconnected` events create and drop the host's virtual pads, so the
  client only starts sending after the handshake.
- Rumble goes back on the control channel as `ControlMessage::Rumble { slot, strong, weak,
  delay_ms, duration_ms }`, a one-to-one copy of `RumbleCommand`, reliable and acknowledged so
  a stop is not lost. The host sends one per `PadFeedback::Rumble` that `poll_feedback` yields. Messages are unordered, which
  is why the client caps every effect at `input.rumble_max_ms`.
- The host applies this in its input stage (`host.md`): one `HostSession` input stage per client
  session, fed the `StreamKind::Input` datagrams the control stage routes to it once the `Hello`
  is answered. Its target is the `SplitSink` of `LibeiInjector` and `VirtualGamepads`, whose
  `service` drives the injector's connection and `VirtualGamepads::poll_feedback` every 4 ms, and
  every `PadFeedback` leaves as one `ControlMessage`. `HeldInput` tracks what the host
  injected successfully (the client's input lane tracks what it sent the same way; keys and
  buttons are `KeySet` bitsets over evdev codes below 768, pads are `PadState`, touches a
  `TouchSet`), so that when the session ends for any reason `HeldInput::release_all` lifts every
  key, button and touch and disconnects every pad the client left held.

### Physical gamepads off Linux (`gamepad` feature, `gamepad/system.rs`)

- On Windows and macOS `PhysicalGamepads` has the same public surface (`new`, `connected`,
  `poll`, `rumble`, `apply`, `disconnect_all`) over gilrs (Windows.Gaming.Input and XInput on
  Windows, IOKit on macOS), with its default filters off so the raw values reach `PadTranslator`'s
  deadzones. `poll` blocks for the first event up to the timeout, then drains. Connected pads take
  `PadSlots` like the evdev pads; gilrs buttons and axes map to `GamepadButton`/`GamepadAxis`, with
  the analog triggers as axes. A backend gilrs has not implemented is a dummy that sees no pads;
  a failure to start it is `GamepadBackend` or `GamepadBackendSettings`.
- Rumble is a gilrs force-feedback effect with a strong and a weak component on pads that report
  force feedback, played for the command's duration and replaced by the next command. Lightbar,
  player LEDs and trigger effects have no gilrs equivalent and answer `FeedbackOutcome::Dropped`.
