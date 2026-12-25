---
paths:
  - "crates/rusplay-app/**"
---

# Desktop app

- The UI is gpui from its standalone repository, `zed-industries/gpui` (git dependency pinned to
  a `rev`), running on its
  Wayland backend on Linux and its own backends on Windows and macOS (`platforms.md`). The root `Cargo.toml` declares `gpui` and `gpui_platform` once at the
  same `rev` with `default-features = false`, and `rusplay-app` enables `gpui_platform/wayland`.
  The X11 features stay off, which keeps `x11rb` and `xim` out of the tree. The gpui workspace
  applies no `[patch.crates-io]`, so the root carries none for it; moving the `rev` means
  re-reading its root manifest and the `gpui_platform_linux` features.
- The app is a thin shell over `rusplay-client` and `rusplay-host`. Session logic stays in those
  crates so `rusplay-hostd` and the app behave the same. To stream, the app builds the config,
  attaches a `rusplay_client::StreamWindow` to its own window, runs `ClientSession::connect` with
  that window's `Gpu` and `WindowSink` on gpui's background executor, and shows any error as text.
  To host, the `hosting` module loads `host.toml`, opens the paired-client store and starts a
  `rusplay_host::HostService`, on the background executor too (see Host page).
- Every setting in `rusplay-config` is reachable from the UI, and the UI writes the same TOML the
  headless host reads.
- The stream never goes through gpui's renderer: on Linux gpui exposes neither its wgpu device nor
  a way to draw a foreign texture (`paint_surface` is macOS only). `StreamWindow` (`rusplay-client`, `window`
  feature, `client.md`) puts a Wayland subsurface over the picture rectangle and presents into it
  with its own wgpu device, the same one the client's present stage and `rusplay-scale` use, so
  the scaled texture is composed straight into the swapchain with no copy and no wait on gpui's
  frame loop. The workspace `wgpu` is the same release gpui uses, so the app links one
  wgpu crate (`dependencies.md`); the stream's device and gpui's still share no handle.
- The app gets the raw window and display handles from gpui's `Window` through
  `raw-window-handle` (`HasWindowHandle::window_handle` explicitly, since `Window` has an inherent
  method of the same name) and passes them as a `WindowTarget`, whatever the OS (`session.rs`,
  `attach_window`; a window without handles is `SessionError::WindowHandleUnavailable`). Their validity is the one `unsafe` contract: the `StreamWindow` lives
  in the `StreamView` of the same window, and the root ends the stream on `Quit` and in
  `on_window_should_close`, before gpui destroys the surface.
- Features: `cpal`, `pipewire`, `flac` and `wasapi` are on by default (audio playback through
  cpal on Windows and macOS or PipeWire on Linux, FLAC on the client, screen capture and audio
  capture on the Linux host, loopback capture and the virtual microphone on the Windows host); the decoders and encoders are opt-in. `vaapi` forwards to
  `rusplay-client` and `rusplay-host` (decode and encode), `nvdec`, `software` and `software-asm`
  to the client, `ffmpeg` to the client (libavcodec H.264 and HEVC on the software decoder), and
  `mediafoundation` to both (the Windows hardware decoder on the client, the Media Foundation
  encoder on the host; inert off Windows), `nvenc`, `software-encoders` (`x264`, `x265`,
  `svt-av1`) and `input` (host input injection) to the host, with the names and meaning `rusplay-hostd` uses. A build that can
  stream and host is `cargo build --release -p rusplay-app --features vaapi,nvdec,software,ffmpeg,input`;
  a host config selecting an encoder whose feature is off fails at start with
  `BackendNotCompiled`, shown as a notice.

## Structure

| Module | Role |
|---|---|
| `cli` | `lexopt` argument parsing for `rusplay` (`Launch`), pure and unit tested |
| `app` | Root view: the sidebar and page while browsing, the stream bar and picture while streaming, the notice toast, global focus and quit actions |
| `chrome` | Client-side window decorations: the resize frame, resize-edge hit testing and the minimize/maximize/close controls |
| `hosts` | `HostList` model (address parsing, selection, remembered pairings, discovery merge, no UI types), `link_test.rs` (the link test state and its lines, no gpui types) and `HostsView`, which scans, runs the link test and emits `ConnectRequested` and `ClientBitrateSaved` |
| `session` | Loads the client config, attaches the `StreamWindow` and connects, runs the link test and saves its bitrate; the only place the app calls into `ClientSession` and `LinkTest` |
| `hosting` | Loads `host.toml`, opens the paired-client store (`PairedClients`) and starts the `HostService` (`HostHandle`); the only place the app calls into `rusplay-host` |
| `host_page` | `HostModel` (phase, pairing window, connected client, rates; no gpui types) and `HostPageView`, the Host this PC page |
| `stream` | `StreamView`: the stream page, owning the `ClientStream` and `StreamWindow` from connect to teardown; `stream/readout.rs` builds the details panel's content (no gpui types) |
| `stats` | `TimingSink` (wraps the window's sink and records `PresentedFrame` timings), `StatsSampler`, `StreamRates` and `stats/history.rs` (`StatsHistory`, the sparkline samples, and `headline_latency`); no gpui types |
| `notice` | `Notice` and the `NoticeRaised` event views emit; the root shows the latest one as a toast |
| `widgets` | `TextField` (single-line input with IME, selection, clipboard) and stateless controls (buttons, navigation rows, underline tabs, segments, the page column and title, panels and their headings, state text, status dots, keycaps, value rows, dropdown parts) |
| `theme` | The palette as role functions, the bundled font, radii, tabular figures and the window shadow; the visual rules are in `ui-design.md` |
| `gallery` | Tests only, Linux: every scene of the app drawn headless (see Gallery) |

- Arguments (`cli.rs`): `--connect <NAME|ADDRESS>` looks the host up in the host book
  (`HostList::find`: a case-insensitive unique name first, then an address, with the configured
  port when none is given) once the window exists (`Context::defer_in`) and goes through the same
  `HostsView::connect` as the Connect button, so the host's profile applies and an unpaired host
  gives the usual "Pair first" notice; an unknown or ambiguous target is a failure notice and the
  app stays open on the Hosts page. `--exit-on-disconnect` quits on any `StreamEvent::Ended` (a
  failed connect included, whose message goes to stderr) and when the stream view cannot be
  opened. A usage error exits with status 2.
- On Linux and Windows the app also hosts; on macOS it is a client only: `hosting`,
  `host_page`, `HostJsonLog`, `Page::Hosting`, the Host role of the settings page
  (`settings/role.rs` `ROLES`), the encoder probe (`probe_encoder` answers that hosting is
  unavailable elsewhere) and the helpers only they use are
  `cfg(any(target_os = "linux", windows))`, and `rusplay-host` is a dependency of those two
  targets only. `Choose display` exists only on Linux (`SCREEN_CHOOSER`), since the Windows host
  captures the outputs `capture.multiple_displays` selects, or the window `capture.window` names, with
  no chooser. The Capture section's `Window to capture` row says how a window is named, and stays
  visible for every source because a hidden row's value is dropped by a save; a name that matches nothing
  is the start failure's notice. The clipboard opener
  is `Win32Clipboard` on Windows and goes straight to the focus fallback on macOS, and off Linux
  the display defaults of the colour target rows come from `rusplay_client::current_display`, which
  is `None` there. `cpal` is a default feature beside `flac`, `pipewire` and `wasapi` (each inert where
  its backend does not exist), and `gpui_platform` enables `font-kit` (macOS text) and
  `runtime_shaders` (Metal shaders compiled at start, so building needs no Metal toolchain). On
  Windows `main.rs` sets `GPUI_DISABLE_DIRECT_COMPOSITION=1` before gpui starts (unless already
  set), because gpui's DirectComposition visual is topmost over child windows and would hide the
  stream window (`platform-win32.md`).
- On Linux the window asks for client-side decorations (`WindowDecorations::Client`; Windows and
  macOS use native decorations through `WINDOW_DECORATIONS` in `main.rs`, so `Frame::is_client`
  is false there and the window controls do not show) and draws its own window controls at
  the top right. Every 44px top strip (`render_drag_strip`: the sidebar's, the page's, the stream
  bar) moves the window when dragged (`start_window_move` on the first mouse
  move after a press; control groups inside a strip `occlude` it), a double click
  maximizes and a right click opens the compositor's window menu. `chrome::frame` pads the root by
  `RESIZE_INSET` on every untiled side, starts a resize from that band and rounds the corners
  while the window floats. With server-side decorations the page
  strip is left out and the other strips neither drag nor carry controls.
- While no stream exists the window is a 232px sidebar and one page. The sidebar holds the wordmark,
  the host list itself (`HostsView::render_sidebar`: name and state word per host, `Refresh` or
  `Scanning…`, then `Add host…`) and, pinned below, `Host this PC` with its state word
  (`HostPageView::summary`) and `Settings`. A click on a host or on `Add host…` emits `HostOpened`,
  which makes the root show the Hosts page. The window has a minimum size of 820×560.
- Views never show a notice themselves: they emit `NoticeRaised` and the root's `raise` keeps the
  latest one. It shows as a toast at the bottom right with `Dismiss`; an info notice goes away after
  5 s, a failure stays until dismissed or replaced. The picture is a surface above gpui's, so a toast
  must never lie over it: while streaming it is as wide as the details panel allows and sits on that
  panel, and with the panel hidden the notice takes the hint's place in the stream bar
  (`toast_hides`).
- The client config is `client.toml` under `$XDG_CONFIG_HOME/rusplay/`, or `$HOME/.config/rusplay/`
  when the XDG file does not exist, resolved by `ConfigEnvironment` in `rusplay-config` (the same
  resolver `rusplay-hostd` uses for `host.toml`). It is read again on every connect so a save
  from the settings page takes effect without a restart. A missing file means defaults; a malformed
  one is reported in a notice and defaults are used.
- Discovery: `HostsView::refresh` runs `session::discover` on gpui's background executor (the
  scan blocks for `network.discovery_scan_ms`) when the app starts, on each switch to the Hosts
  page and from the Refresh button, one scan at a time. The options come from the client config
  re-read for that scan (`network.discovery_port`, `discovery_group`). `HostList::merge_discovered`
  matches announces to entries in three passes: by the announced `HostId` (an entry's `host_id`;
  the id wins over everything, so a rename or a new address keeps the saved entry, which follows
  the announce to its new address unless another entry holds that address), then by address (an
  entry without an id learns the announced one; an entry with a different id is a different
  host and is not matched), then, for an announce still unplaced, by a unique display name among
  saved entries that have no id yet (a book from before ids, or a host that announces none).
  It keeps a saved entry's own name, adds the rest as `HostOrigin::Discovered` entries carrying
  the announced id, and drops them again when a later scan misses them. Each scan also sets
  `HostEntry::busy` from the announce (cleared for hosts not seen), which shows as the state
  word `Busy` and, in the heading, "in a session with another client". The announce is
  unauthenticated, so the id is a hint; pairing authenticates the host. Learning an id is a
  change to `saved_hosts`, so the scan is persisted. Changing the address clears the entry's id: the
  next scan learns whichever host answers at the new address. Selection is kept by entry id.
- Saved hosts live in the client host book (`rusplay_client::HostBook`, `client.md`), opened once
  at startup from the config's `peers` section; a change to `peers.client_file` applies at the
  next start. `HostList` maps between entries and `SavedHost`s: `from_saved` at startup and
  `saved_hosts` (the `HostOrigin::Added` entries) after every change, and `HostsView::persist`
  saves the book after each add, remove, rename, address change, forget and pairing, and after a
  scan that moved a saved host. A failed save is a failure notice and the in-memory list stays
  usable. If the book cannot be opened (unreadable or corrupt) the app starts with an empty list
  and no book, says so in a notice, and never overwrites the file.
- Link test (`client.md`): the selected host's heading has `Test link` beside `Connect`, on
  paired hosts only, enabled while no test runs and this app streams from no host (the root
  hands `HostsView::set_streamed` the hosts of its stream and of any abandoned connect, and a
  stream that starts cancels a running test, since the two would share the link).
  `session::test_link` reads `client.toml` afresh and runs `LinkTest` with the entry's
  `Credentials::Peer` on the background executor; `progress` writes the latest
  `LinkTestProgress` into a shared slot that a 100 ms poller copies into the view. While it runs,
  the page shows a `Link test` panel under the heading with the step rate (`Testing 160.0
  Mbit/s`) and where the plan is (`Step 4 of at most 11, ramping up · clean so far 80.0
  Mbit/s`), and a `Cancel` that raises the test's flag (the section says it is cancelling until
  the run returns); `Connect` for that host is disabled and its row's state word is `Testing
  link`. When it is done the same panel, rows unchanged, shows `Clean up to 640.0 Mbit/s ·
  suggested 512.0 Mbit/s` (with `the test maximum` for `Ceiling`, and `Lossy from the first
  step` with the goodput for `BelowStart`), the step count and round trip, a primary `Use 512.0
  Mbit/s` and `Dismiss`; while the result is shown `Connect` drops to secondary, so the page has
  one accent. `Use` loads `client.toml` (a malformed file is a failure notice and is not
  overwritten), sets `video.bitrate_kbps`, saves it with `Config::save` and says so in a notice,
  and emits `ClientBitrateSaved`, which the root hands to `SettingsView::note_client_bitrate` so
  the client form shows the new value and a later save from the settings page does not write
  the old one back, and to `StreamView::apply_saved_bitrate`, so a stream running from another
  host switches to the new preferred bitrate at once. A finished test is an info notice with the headline, a cancelled one says
  it was cancelled, and any other error is a failure notice with the cause chain. The helpers
  that build the lines are unit tested in `hosts/link_test.rs`, the save in `session.rs`.
- Per-host client overrides (`HostProfile`, `client.md`) belong to the saved host: the Hosts page
  shows, for the selected host, one row per overridable option (`hosts/profile.rs`, no gpui
  types) as one segmented control: `Global · <value>`, which names what `client.toml` gives, then one
  segment per value. An overridden row carries the accent `selection_bar`. Choosing a value or `Global` changes that one field;
  `Reset all to global`, shown while anything is overridden, clears the profile. `HostsView` keeps the client config it last read
  (at start and on every refresh) as the global side, rejects a choice whose merged config fails
  `Config::validate` with a notice, and saves the book on every change. Setting a profile on a
  discovered host saves the host. At connect the root merges the selected host's profile over the
  freshly read `client.toml` before the window is attached, so `video.present_mode` takes
  effect, and a merge that fails validation aborts the connect with a notice
  (`SessionError::HostProfile`).
- A host without a remembered pairing needs the PIN the host shows; a successful PIN connect
  hands back `ClientStream::paired_secret`, which `StreamView` turns into a `PeerRecord` (named
  after the host entry) and the root stores on the entry, found by its stable `HostId` (not the
  address, which a discovery merge can change), so later connects use `Credentials::Peer`, also
  after a restart. A host that left the list meanwhile gives a failure notice instead of losing
  the pairing silently. Disconnecting while the connect still runs emits `StreamEvent::Abandoned`:
  the window is stopped at once but the root keeps the view in `abandoned` until the connect
  returns, so a pairing the host already stored is still reported (`Paired`) before the new
  stream is stopped and the view ends. The `Name and address` panel holds the selected
  entry's values and one `Save changes` for whichever differ (the pairing is kept, it is keyed by the
  secret and not the address), with `Forget pairing` and `Remove`. `HostsView::settle` runs after
  every change of the list or the selection: it selects the first host when none is, clears the PIN
  when the host changed and reloads the two fields unless the user has edited them, so a scan never
  overwrites typing. Adding a host is its own form with its own fields (`Add host…`), and it is also
  what an empty list shows; renaming or re-addressing a discovered entry saves
  it. Names follow `MAX_PEER_NAME_BYTES` and carry no control characters, since they are written
  to the book and become the `PeerRecord` name.

## Stream page

- While a stream exists the root shows only the stream bar, the window's one 44px top bar
  (`StreamView::render_header` with the window controls after it), and below it `StreamView`: a black
  area holding a `canvas`, and the details panel. The canvas's prepaint
  turns its bounds and `Window::scale_factor` into `WindowLayout::letterbox` against the
  stream description's resolution, calls `ClientStream::set_target` with the device size and
  `StreamWindow::set_layout` with the rectangle, and `ClientStream::announce_display` with the
  canvas area in device pixels (`area_size`, only when it changed), so the host's virtual output
  follows the window (`client.md`). The first measurement, once both axes are at least one logical
  pixel, is the handshake `Display`: connect waits for it instead of announcing the whole window,
  so the host does not resize when the picture turns out to be the area below the header. Doing it
  in prepaint means the subsurface position (applied on the parent's commit) lands with the frame
  gpui is drawing.
- Clipboard: the client library's data-control backend (`Win32Clipboard` on Windows) does the
  work, because gpui has no clipboard change notification (only `read_from_clipboard`, which the
  `TextField` uses for paste). `clipboard::session_opener` wraps it (`native_clipboard`): where it
  cannot open (GNOME, macOS) it falls back to the
  focus backend of `clipboard.md`, and `StreamView` reads gpui's clipboard on a window focus gain
  and writes incoming text from `poll`. After connecting, `StreamView::report_clipboard` shows an
  info notice (`clipboard::notice_text`) when `ClientStream::clipboard()` is `Unavailable` or the
  focus fallback, and the notice says the fallback is focus based. The host page shows
  `HostEvent::ClipboardUnavailable` the same way. The `input.clipboard` direction and size limit
  are in Settings, Input, Clipboard.
- Input: once connected, `StreamView` calls `StreamWindow::capture_input` with the config's
  `input` section; a failure there is reported as a notice and the stream continues without
  input. A click on the picture or the release chord engages, the chord releases again; the
  header (state dot, host name, a state word in the dot's tone, `Connecting…`,
  `Streaming`, `Input captured` or `Session ended`, and a muted hint) shows which, the hint naming
  the ways out while engaged (`chord_label`). The header's right side is the display picker when
  there is one, then `Details`, `Settings` and `Fullscreen`, then `Disconnect`. While engaged the
  picker is left out to give the hint room, since the pointer cannot reach it; below 1000px the
  picker loses its label and the idle hint is dropped. While connecting, the picture area shows one
  muted line `Connecting to <host> at <address>…` in its top-left corner, which the subsurface covers
  once the picture is mapped. The pointer mode is a segmented control in the Stream settings block
  (`StreamWindow::set_pointer_mode`, for this session), with the pointer in use under it. When the
  host captures several displays (`ClientStream::displays` has more than one), a faint `Display`
  label and a segmented control (`1`, `2`, ..., `All`; `display_segments`, unit tested) sit
  in the header, and the same control is the first row of the details
  panel's Stream settings block, the host's active selection shown as the selected segment in
  both; a click calls
  `ClientStream::select_display`, and the segment moves only when the host's next `DisplayList`
  says so. The next display hotkey (`ClientAction::NextDisplay`) cycles `DisplaySelection::next`
  through each display then `All`. The
  client hotkeys are not repeated in the header; the details panel lists them under Shortcuts. Losing window activation
  (`observe_window_activation`) releases. `Quit` (`Ctrl+Q`), `F11`, `Tab` and `Shift+Tab` (focus movement)
  are ignored while input is engaged (`RusplayApp::input_engaged`, which asks
  `StreamWindow::is_engaged` directly rather than the state the 50 ms poll last copied, so a key
  pressed right after a click on the picture is already held back), because the keyboard also reaches gpui and those keys
  belong to the game then, and engaging moves gpui focus to the stream view, so a text field of
  the details panel focused before never receives the game's keys; the
  client hotkeys (`input.md`) are the way to act on the client from there.
- Fullscreen: the header's `Fullscreen` button, `F11` while not engaged (root action
  `ToggleFullscreen`) and the fullscreen hotkey all call gpui's `Window::toggle_fullscreen`. The
  root omits the stream bar while the window is
  fullscreen and a stream exists, so notices are invisible then; the stats toggle and the disconnect hotkey
  are the controls that remain. Holding Esc (`input.md`) leaves fullscreen, and while input is engaged also
  releases it, (`ClientAction::ExitFullscreen`, a toggle only when the window is fullscreen:
  `toggles_fullscreen` in `stream.rs`, unit tested for both states), and the engaged header names
  it beside the release chord. Entering fullscreen draws a hint in the picture's overlay for
  `input.fullscreen_hint_ms` (default 3000, 0 turns it off), above any statistics lines, listing
  each way out that is turned on (`fullscreen_hint`: hold Esc, the fullscreen hotkey, the next
  display hotkey when the host has several displays, the release chord); `Screen` in `stream.rs` tracks the window state and the hint's deadline from the 50 ms
  poll. The same poll shows the Esc hold countdown (`sync_hold_indicator`): it hands
  `hold_indicator(StreamWindow::escape_hold(), fullscreen)` to `StreamWindow::set_hold_indicator`
  (which ignores an unchanged value), labelled `ExitFullscreen` while the window is fullscreen,
  `ReleaseInput` while windowed and engaged, and nothing for a hold that would do nothing (windowed
  and released); the indicator goes away on the first poll after Esc is released, the hold
  completes or another key flushes the withheld Esc, because `escape_hold` is `None` then, and
  when input is released while windowed, because the hold then does nothing. It appears only after
  `input.escape_hold_indicator_delay_ms`, so an Esc tapped for the game never shows it. A fullscreen switch changes no focus: engagement lives in the
  capture's `CaptureCore`, the pointer lock and shortcuts inhibitor are bound to the surface, and
  the layout follows through the canvas prepaint's `set_region`. Engagement is dropped only if the
  compositor itself moves keyboard focus off the surface (`wl_keyboard.leave`, an inhibitor
  `inactive` event, or gpui's activation observer), which an `xdg_toplevel.set_fullscreen` does
  not do on the compositors this was written against; it has not been exercised on a live
  compositor from this repository.
- A 50 ms poll on the foreground executor (`spawn_in`, so it can reach the `Window`) runs the
  client actions queued by the hotkeys, ends the session when any client stage, the window's
  presenter or a layout update failed, and re-renders when a newer stream description arrives so
  the letterbox follows the stream's aspect, and when the engaged state changes. Teardown stops the window's input capture first (`StreamWindow::stop_input`, so its key
  and button releases still reach the client input stage), then the stream, then the window, and
  emits `StreamEvent::Ended` with the notice.
- Statistics: the same poll feeds `StatsSampler` with `ClientStream::stats()` and the
  `FrameTimings` that `TimingSink` fills from each `PresentedFrame`. Every 500 ms it turns the
  counter deltas into per-second rates and the timing deltas into average and peak client latency
  (`received_at` to `submitted_at`, split at `decoded_at`). Each sample is also pushed into
  `StatsHistory`, a ring of the last 60 samples (30 s) of the headline latency, presented fps and
  round trip. The connection details panel beside the picture shows its content from
  `stream/readout.rs` (`Sources::readout`, pure and unit tested). On top, outside the scroll, the
  headline latency (`headline_latency`: capture to display, then capture to present, then client
  total) in large figures with the window's peak and a sparkline, then two cells, presented fps and
  round trip, each with a smaller sparkline. `StatsHistory::bars` scales each sparkline to its
  window, from its low minus its span (at least 2 ms or 2 fps, never below 0) to its high, so a
  steady series still shows its jitter and a dip or spike stands out; slots without data are
  empty and the strip keeps its size. Below scroll the Stream settings block and the sections Connection (host,
  address, round trip), Stream (codec with depth and chroma, followed by `packed` for packed 4:4:4, the picture's resolution, colour, the configured
  format on fallback, decoder and frame transfer, preferred bitrate, host limit
  (`constant quality` for a host without a bitrate to steer) and adaptive target),
  Latency, Delivery, Audio, Encode quality and Shortcuts, each under a hairline. Latency starts
  with the stage bar (`Readout::stages`, `latency_stages`): capture to display split into host
  and network (capture to receive), decode, present and display, a missing intermediate mark
  folding into the next stage, drawn as one stacked bar and a legend of the four stages with their
  times. Shortcuts render as keycaps (`Reading::Keys`, the chord split on `+`, `hold` before Esc).
  Every section and row is present from
  the start, a value not known yet reads `waiting`, so nothing moves as data arrives. The header's
  `Details` toggle and the stats hotkey show and hide it. The panel is omitted in fullscreen,
  where the existing optional overlay remains.
- Live stream settings: the top of the details panel's scroll area is a "Stream settings" block
  (`render_stream_controls` in `stream/details.rs`, above the readout sections, the place for
  further live controls). It starts collapsed (`Disclosure`, per stream view): a one-line
  heading with a chevron, the title and a muted summary of the request (`resolution_summary` and
  the preferred bitrate, `Native · 80 Mbit/s`); a click on the heading opens it, and closing it
  moves focus back to the stream view so a hidden field keeps no keys. Open, it shows the Display
  segments when the host has several displays, then Resolution as one full-width row of equal
  segments, Native (the host's own size) and the `RESOLUTION_PRESETS` (3840×2160, 2560×1440,
  1920×1080, 1280×720) labelled by height (`preset_label`, `2160p`), a text field for a custom
  size applied on Enter (`stream/live.rs` `parse_resolution`, `WIDTHxHEIGHT` with `x`, `X` or
  `×`; empty means Native), then Preferred bitrate, a text field applied on Enter and parsed by
  `units::parse_bitrate_kbps` (written back with `bitrate_input_text`), and under it a `Host
  limit` line that reads `waiting` until the host's ceiling arrives, so the open block never
  changes height, then the pointer mode. They call `ClientStream::request_resolution` and `set_preferred_bitrate` (`client.md`);
  a value set while still connecting is applied when the stream arrives. A bad entry marks the
  field invalid and raises a notice; a host `ResolutionRejected` raises a failure notice naming
  the size and puts the choice back to what the client asked for before.
- Settings during a stream: the header's `Settings` button releases input, unmaps the picture
  (`StreamWindow::set_layout(None)`) and emits `StreamEvent::OpenSettings`; `RusplayApp` then
  shows the settings page, without the sidebar, under a bar with `Back to stream` (`ActiveStream::settings_open`) while
  the session, its poll and the window keep running. Back to stream renders the stream view
  again and its canvas prepaint maps the picture at the same layout. A client save emits
  `ClientSettingsSaved { previous, saved }`, which `RusplayApp` forwards to
  `StreamView::apply_live`: both are merged with the host's profile, and `stream/live.rs`
  `live_changes` (pure, unit tested) pushes `video.bitrate_kbps` and `video.resolution` only when
  the save changed them and they differ from what the stream runs, and raises a notice naming
  what applied now, adding that other changes apply on the next connect only when some did.
  The capture-to-present figure
  (`ClientStats::capture_to_present`, with `capture_to_receive` and `capture_to_decode` as its
  stages, from the host clock offset; absent until the first clock pong) appears alongside the client
  side latency measured from `PresentedFrame`. When the window has presentation feedback,
  `StreamRates::with_presentation(&StreamWindow::presentation())` adds `DisplayTiming`: the
  panel shows submit-to-display latency, display refresh (`variable` without a fixed one, `no feedback` without feedback) and the
  capture-to-display figure, the overlay a `Display +x ms <n> Hz|VRR` line and an `E2E` line under
  it.
  The panel's Encode quality section shows `stats::quality_rows` (the state, PSNR Y/U/V and
  overall, XPSNR Y/U/V, the sampled frame and the sample's age) and has a
  `Measure` / `Stop measuring` button in that section's heading that calls
  `ClientStream::set_quality_metrics` for the session (`video.quality_metrics` is only the
  initial state). While a report is in hand the overlay adds a `PSNR <overall> dB XPSNR Y <luma>`
  line.
  With `video.stats_overlay` (default off) the same rates are also drawn over the picture, for
  when the header is hidden, as two aligned columns (label padded to 8 cells, value right-aligned
  in 6, then the unit; `overlay_row` in `stats.rs`), one blank line below the fullscreen hint: `StreamRates::overlay` makes an `OverlayText` and `sync_overlay`
  hands it to `StreamWindow::set_overlay` on every new sample and on the toggle. The overlay
  follows the same details toggle and stats hotkey as the panel, so
  it is the control that remains in fullscreen.
  With `network.stats_json` the same poll also writes the raw `ClientStats` to stdout as JSON
  lines (`JsonReporter` in `stats.rs`, formatting in `rusplay-client`): one every
  `network.stats_log_interval_ms` (`0` turns the periodic ones off) with `"phase":"interval"`, and
  one with `"final"` read just before the session is stopped, so two runs can be compared without
  scraping the UI. The Host this PC page does the same for its own host when `host.toml` has
  `network.stats_json` (`HostJsonLog` in `stats.rs`, read from `HostHandle::network` at start):
  from `ClientAdmitted` on, a `HostStats` line every `network.stats_log_interval_ms` from the
  250 ms poll, and on `ClientLeft` a final one from `HostHandle::ended_stream`, in
  `rusplay-hostd`'s shape (`rusplay_host::host_stats_json_line`) but with
  `"event":"host_stats"`, so an app that is host and client at once writes lines a reader can
  tell apart. Beyond `--version` and these lines, nothing else in the app writes to stdout.

## Host page

- The Host this PC page is `HostPageView`, one column: the heading with its state and buttons, one
  panel for the session (what starting does, the PIN, or the connected client), the launch toggle
  and the paired clients. `Start hosting` runs `hosting::start` on gpui's
  background executor: it reads `host.toml` through `ConfigEnvironment` (`ConfigRole::Host`, the
  resolver `rusplay-hostd` and the Host settings use, so all three read the same file; a missing
  file means defaults, a malformed one is a notice and nothing starts), opens the peer store and
  calls `HostService::start`, which opens the GPU and the portal (the permission dialog, with
  `input.accept_remote` a second permission dialog for the input session; the capture token skips the
  screen chooser, and the input token skips the permission dialog only when its grant still
  includes the requested input), binds, starts the discovery
  responder and spawns the accept and serve thread. The config is read at start. A host settings
  save restarts a host that is starting, running or stopping, so the new file is what the next
  session uses and a connected client is dropped; a stopped host reads the file on the next start.
  The headless daemon still reads `host.toml` only when that process starts. Any failure is a
  failure notice and the page goes back to `Stopped`.
- `Choose display` (enabled while the host runs) stops the host and starts it again through
  `hosting::start_choosing_display`, which calls `HostService::start_choosing_display`: the portal
  screen chooser is shown even when a restore token exists (`host.md`). A connected client is dropped, as
  with a settings save. The wish lives in `choose_display_on_start` and is cleared when the stop
  fails, so a later plain `Start hosting` keeps using the remembered display. The chooser takes
  several monitors at once (`capture.multiple_displays`), and a connected client switches among
  them itself, so `Choose display` is only needed to change which displays are captured.
- `rusplay_host::HostService` (`host.md`) is the one accept and serve loop the app runs. The page
  polls it every 250 ms on the foreground executor: `poll_events` yields `HostEvent`s
  (`PairingOpened` with the PIN and window length, `ClientAdmitted`, `ClientLeft`,
  `PairingLocked`, `InputForwardingDisabled`, `SessionFailed`, `Stopped`) that `HostModel::apply` folds into the page state
  and, where they matter, into a `NoticeRaised`, and `snapshot` gives the live `HostStats` and
  negotiated format, from which `HostModel::observe` derives per-second rates over 500 ms
  windows. The countdown is computed from the window length and the time the event was seen.
  `HostModel` has no gpui types and is unit tested; the view only renders it.
- `Start hosting when the app opens` writes `peers.host_on_launch` in
  `host.toml` at once. The app reads that flag when it opens and starts the host
  (`HostPageView::start_if_requested`). The headless daemon ignores the flag. Saving host settings
  reloads the toggle. The same flag is the Hosting row in Host settings, and a change on this page
  updates that form so a later save does not put the old value back.
- The page shows the PIN in groups of three while a pairing window is open, with a bar and the
  seconds left (`HostModel::remaining_fraction` and `seconds_left`, from the window length the
  event carried) and `New PIN` (`HostService::renew_pin`, which ends the open window so the loop issues the next
  PIN at once); no PIN is shown while a client streams. The connected client takes the PIN's place: its name,
  whether it just paired or reconnected, the stream format (and that it is a fallback when
  it is) and the rates (sent and encoded frame rate, round trip, dropped frames, lost packets,
  keyframes, bitrate target) and a `Disconnect` button (`HostService::disconnect`), which ends the
  streaming client without stopping the host, so the loop opens the next pairing window. The paired clients card lists the host peer store with `Revoke`.
- Revoking edits the store file through the same `Arc<RwLock<PeerStore>>` the running host uses
  (refreshed first when stale, like `rusplay-hostd peers forget`), so the host refuses the client
  at its next reconnect; a client already streaming stays until it leaves, and the notice says so.
  While stopped the page opens its own handle on the same file. The list is re-read on every poll
  when the file changed, so a pairing made while hosting appears at once, and again on each switch
  to the page while stopped (a changed `peers.host_file` applies then).
- `Stop hosting`, `Quit` and closing the window stop the service (`HostService::stop` joins the
  stages and the responder, so the button does it on the background executor and the window
  closes synchronously). A service that ends by itself (a capture or encoder failure, which
  `HostError::is_session_failure` says is not one client's) ends with `HostEvent::Stopped` carrying
  the error and the page returns to `Stopped` with a failure notice; a session failure only ends
  that client and the next pairing window opens.
- Not covered here: the discovery announce of the app host name is `peers.host_name` or the kernel
  hostname like the daemon; there is no control socket or PIN file in the app, since the page is
  the control surface.

## Settings

- The settings page is data-driven. `settings/schema.rs` is one static `FIELDS` table with a row
  per option: dotted TOML path, label, unit, `Kind` (flag, bounded integer, decimal, bitrate,
  size, choice, multi-choice, primaries, text, IP address, resolution, frame rate, key/value
  pairs), whether it is optional, `when` conditions, an optional note, an optional word a stored 0
  reads as, and whether the row applies live. `settings/form.rs` (`FormModel`, no gpui types) holds one
  `Value` per row, converts a `Config` into rows and rows back into a TOML table that is
  deserialized into `Config` and then `validate()`d. `settings/view.rs` renders rows by `Kind`:
  toggles for flags, one segmented control for a closed set of at most four short choices,
  dropdowns for longer sets and for optional choices (the empty choice is `(none)`, or the
  display's reported value for an unset colour target), chips for multi-choices, `TextField` for
  numbers and text, and an editable list for `params`. Choice text comes from `choice_label` in
  `settings/labels.rs`, a readable name; the value stored in the form stays the serde name. The
  search field filters every visible row by its label, group, path, unit, section and
  choice name, and lists matches from every section until the search is cleared or a section is
  chosen. The sections are tabs across the top. A section with a field error carries a mark, and the footer names how many settings
  need attention.
- `Reset to defaults` at the top of a section puts every row of that section the active role
  owns back to the config crate's defaults, the rows a backend or rate-control choice currently
  hides included (`FormModel::adopt_section` from `FormModel::defaults(role)`, which the view
  keeps per role). It is an edit like any other: nothing is written until `Save`, `Revert`
  undoes it, and field errors in other sections stay marked. The button is enabled only while
  the section differs from the defaults (`section_matches`) and is absent while searching,
  where the list spans sections. Resetting Capture also clears a stored restore token.
- Bitrates and sizes are typed with their unit, through the pure parsers in `src/units.rs`
  (table-tested). `Kind::Bitrate { stored, min_kbps, max_kbps }`
  takes a decimal number with an optional, case-insensitive unit and optional spaces:
  `k`/`kb`/`kbps`/`kbit`/`kbit/s`/`kb/s`, the same with `m` and `g`; `mb` is megabits here, as
  in "80 MB" said of a link. A bare number is Mbit/s. A sub-kbit/s fraction rounds to the
  nearest kbit/s. The row shows the stored value exactly in Mbit/s with up to three decimals and
  no trailing zeros (`80 Mbit/s`, `123.456 Mbit/s`), or in kbit/s below 1 Mbit/s
  (`256 kbit/s`), so opening and saving never changes a value. Bitrates are stored in kbit/s
  except the `_mbps` options (`RateUnit::Mbps`), which reject a rate that is not whole Mbit/s.
  `Kind::Bytes { min, max }` takes bytes with `b`/`byte`/`bytes`, binary `k`/`ki`/`kib`,
  `m`/`mi`/`mib`, `g`/`gi`/`gib`, or decimal `kb`/`mb`/`gb`; a bare number is bytes. It shows
  the largest binary unit that is exact (`8 MiB`, `1536 KiB`), else bytes. A field's
  `zero_reads` word (`off` for `network.pacing_max_mbps`, `kernel default` for
  `network.socket_buffer_bytes`) is what a stored 0 shows and is accepted back, as is `0`.
  These rows show no unit beside the label, since the text carries it; the placeholder gives the
  grammar. Each failure has its own `FieldError` (`NotABitrate(UnitError)`,
  `BitrateOutOfRange`, `BitrateNotWholeMbit`, `NotASize(UnitError)`, `SizeOutOfRange`) whose
  text says what to type instead.
- A row is its label (with the unit and any live tag) and note at the left, its control at the right.
  Chips, parameter lists, custom primaries and long segmented controls go below the label
  (`stacks_control`).
- A row's `note` is a sentence under its label, `text_xs` in `text_muted`, used only where the
  label alone is ambiguous: which end a value belongs to, what an empty value or 0 means, a
  setting named after an encoder or kernel term. `labels::tests` checks that notes are
  sentences.
- `Kind::Primaries` (`settings/primaries.rs`) is one text value: a named set, or
  `custom RX,RY GX,GY BX,BY WX,WY` for a `primaries.custom` table. The view shows a dropdown of
  the names plus `custom` (choosing it seeds the BT.709 points, or keeps the edited ones) and,
  while the value is custom, a text input for the points. Parsing builds the TOML table and
  checks it by deserializing a `ColorPrimaries`, so a degenerate gamut is a field error
  (`PrimariesRejected`) before the config is assembled. The coverage tests include a config with
  `ColorPrimaries::Custom` in all three primaries rows.
- A new `rusplay-config` option needs a row in `FIELDS`; tests fail until it has one:
  `every_serialized_option_has_a_form_field` walks populated configs for every encoder and decoder
  backend and `every_choice_option_is_accepted_by_the_config` feeds each listed choice through
  serde. Choice strings are the serde names, never display labels.
- `when` only gates the tagged-enum selectors (`video.encoder.backend`,
  `video.encoder.rate_control.mode` and `video.decoder.backend`), because those decide which keys
  exist at all and the structs are `deny_unknown_fields`. Everything else is always written when
  the row belongs to the role being edited, so a value that does not apply to the current codec is
  never lost on save. A test pins the `when` paths.
- Each row also has an audience (`settings/schema.rs`, `audience`): host, client or shared.
  The Host tab shows the encoder, capture, stream format, downscale and the host's peers and
  input. The Client tab shows the decoder, presentation, display target, upscale and the client's
  capture and peers. Shared rows (frame rate, audio, most network options, tone and gamut mapping,
  and the devices both ends enable) stay on both. A path both ends read with different meanings
  has one row per role on the same path, with its own label and note: `video.bitrate_kbps` is
  the host's "Bitrate limit" (the most a client may ask for, and the rate for one that asks for
  none) and the client's "Preferred bitrate" (sent to the host), and `video.resolution` is the
  host's "Resolution" and the client's "Requested resolution" (empty keeps the host's choice).
  Options only one end reads belong to that end: `network.adaptive_bitrate*` to the client,
  `network.bitrate_hint_min_kbps` ("Lowest rate a client may ask for") to the host.
  `no_role_writes_a_path_twice` keys rows on path and role: two rows on one path may both be
  visible to a role only if their `when` conditions exclude each other. A row the role does not show is left out of the
  saved file, so it returns to its default there; the other role's own file is untouched. A
  section with no rows for the role has no tab.
- The lines at the top of the Video section say what this machine will actually use; one that needs
  attention shows in every section. The probe first resolves an
  `auto` backend (`rusplay_host::resolve_encoder`, `rusplay_client::resolve_decoder`) and names the
  detected backend and device. For the host it probes `encoder_formats` and names the format
  `FormatOffer::best_for` would send (saying so when it packs 4:4:4 into 4:2:0, which counts only while
  `Pack 4:4:4 into 4:2:0` is on), both for an 8-bit and a 10-bit or HDR source when the depth is
  automatic, and the fallback when a pinned codec, chroma or depth does not exist (12-bit with no 12-bit encoder becomes the nearest format
  the encoder can send). For the client it probes `decoder_formats` and names a missing bit depth,
  chroma or codec, including the deepest depth and widest chroma that remain. A backend that is
  not compiled, or a device that cannot be opened, is that error. FLAC selected in a build without
  it says audio will not start. The probe runs off the UI thread and again when the encoder or
  decoder configuration changes.
- Switching backend or rate-control mode reveals rows that were absent from the loaded file; their
  initial values come from the config crate's defaults (`RateControl::DEFAULT_VBR`,
  `DEFAULT_CONSTANT_QUALITY` and each encoder and decoder backend's `Default`), never from the UI.
- Errors are per field. Typed parsing reports on the edited field as the user types; `Save` runs
  every visible row, collects all type errors, and only when there are none runs
  `Config::validate`, whose `ConfigError::field()` names the row to mark. A rejected save clears
  the search, jumps to the section of the first marked row and scrolls that row's group to the
  top. Changing section, role or the search text also returns the list to the top.
- The page edits one config role at a time, chosen by the `Client` and `Host` segments beside the page title
  (`settings/role.rs`): `client.toml`, which the app itself loads, or `host.toml`, which
  `rusplay-hostd` discovers. Each role has its own baseline: the first visit to the host tab reads
  `host.toml` (defaults when it is missing, an error notice and no switch when it is malformed),
  never the client values. The inactive role's form, saved config and unsaved flag are parked in
  `SettingsView::parked`, so switching keeps unsaved edits and a mark on the tab shows which role
  has them.
  `Save` and `Revert` act on the active role only. Both go through `Config::save` (validate, then
  write a sibling temporary file and rename it over the target). Save is enabled only while the
  form differs from the saved config: an unchanged form, including one edited and then put back,
  does not write and does not say that it saved. The client config is read again at connect, so a
  client save takes effect without a restart. A host save that writes the file restarts the in-app
  host when it is not stopped (`HostPageView::apply_saved_settings`). Unset `color.target` fields
  show the compositor's display, queried once when the page is created, as their empty choice and
  their number placeholder, labelled `(display)`.
  While a stream is connected (`RusplayApp` calls `SettingsView::set_streaming` when its stream
  starts, ends or is abandoned), every row on the Client tab carries a `text_xs` tag beside its
  label (`labels::live_tag`): `applies now` on the rows marked `live`
  (the preferred bitrate and the requested resolution), `next connect` on the others. The tag
  sits inside the existing line, so rows do not change height when a stream starts. The stored value stays unset, so a save does not
  pin it and the client keeps following the display. A compositor that reports nothing leaves those
  fields unset.
- gpui's own transitive dependencies are C-backed on Linux (`xkbcommon`, `freetype` and
  `fontconfig` through `zed-font-kit`); that is accepted for gpui, see `dependencies.md`.

## Gallery

- `gallery.rs` (tests, Linux) opens the real `RusplayApp` in gpui's `HeadlessAppContext`, with the
  real text system and no compositor, on a temporary config directory, and puts it in each `Scene`.
  gpui's test dispatcher never runs the background tasks, so there is no scan, probe or session:
  the state comes from `stage_*` methods in the `stage.rs` module of each view, and a stream's from
  `Live::staged`, which `Live::observed` returns in place of a running stream's numbers.
- `every_scene_draws` lays out every scene in the normal test run, without a GPU.
  `capture_every_scene` is ignored there; `cargo xtask gallery [DIR]` runs it, renders each scene at
  scale 2 through gpui's headless wgpu renderer and writes `<scene>.png`. `WAYLAND_DISPLAY` is
  removed first so the display's colour defaults are not queried and pictures do not depend on the
  machine; only the temporary path in the settings footer changes between runs.
