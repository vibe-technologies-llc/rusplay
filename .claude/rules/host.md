---
paths:
  - "crates/rusplay-host/**"
---

# Host session

- `HostSession::bind(Config, PeerStore)` binds one `Transport` on `network.bind_address` and
  `network.port` for the life of the host and shares it (`Arc`) with every session; the paired
  clients live in `peers()`, an `Arc<RwLock<PeerStore>>`, so a `forget` applies to the next
  attempt. Sessions run one at a time: `accept`, then `serve`, then `accept` again.
- `accept(Option<Pin>)` drives `PairingResponder` (only when a PIN is given) and
  `ReconnectResponder` side by side on the same socket, by `StreamKind`, until one completes or
  `network.pairing_timeout_ms` passes (`AcceptTimeout`). `accept_cancellable(Option<Pin>, &AtomicBool)` is the same loop, receiving in slices of at most
  100 ms and returning `AcceptCancelled` as soon as the flag is raised, so `HostService` can end a window early (`renew_pin`, the
  hostd control socket's `new-pin`). A spent PIN budget is
  `Net(PairingLocked)`. A PIN pairing is remembered in the store under the name the client announced in
  `Start` (`client at <ip>` when it announced none) before the `Done` goes out. The session keys are installed before the final reply is sent, so the client's
  sealed `Hello` can never arrive first. Instead of `pair_as_host`'s linger, the session keeps
  the client's final handshake datagram (`Confirm` or `Proof`) and its reply (`Replay`), and the
  control stage answers a byte-identical retransmit from it. A pairing
  datagram from the client during a session is ignored, and a `Start` or a `Hello` for another
  peer from any other address is answered `Rejected(Busy)` (`networking.md`).
  - Takeover: a reconnect `Hello` for the session's own peer, from any address, runs through
    the control stage's `SessionTakeover` (the peer store is refreshed first, like `accept`; a refresh that fails refuses the takeover with
    `Rejected(Busy)` and leaves the session as it is, never falling back to the old list).
    Only on the authenticated `Accepted` the stage installs the new session keys, answers, and
    restarts the session for the new client: `Shared::suspend` (streaming flag off, mailbox held
    and a keyframe forced, its suspension count raised; every `Delivery` and `Outgoing` carries
    that count, so the send stage drops what was encoded before the switch instead of handing the
    new client a delta frame, and reads the client address before comparing it), `ClientLink::switch` (the shared client address every stage reads,
    plus an epoch), `ControlOutbox::reset` (a fresh `ControlChannel`), the `Replay` replaced by
    the takeover's `Proof` and `Accepted`, pending control events dropped, and the handshake timer
    and peer timer restarted. The new client then says `Hello` like a fresh one: the control stage
    answers, announces the `BitrateCeiling` again and
    resends the latest `StreamFormat` before `Shared::start`, so the description precedes the forced
    keyframe. When the epoch changes the input stage lifts everything the old client held
    (`release_all`), starts a fresh `HeldInput` and `InputSequence`, and the cursor stage resends
    the image. `HostStats::sessions_taken_over` counts them. The old client is simply
    dropped: its datagrams no longer unseal. The microphone stage, which numbers nothing itself but
    follows the client's numbering, starts a fresh `Reassembler` and calls
    `ConcealingPlayer::restart` when the epoch changes, since a new client numbers packets from 0.
- `HostSession::bind_shared(Config, Arc<RwLock<PeerStore>>)` is `bind` with a store the caller
  keeps a handle on, so a UI can list and revoke pairings through the very store the session
  pairs into.
- `HostService` (`src/service.rs`) is the whole host as a handle, for a caller that has no loop of
  its own (the desktop app, `ui.md`, and `rusplay-hostd`, `hostd.md`). `start(Config, &Arc<RwLock<PeerStore>>)` blocks (host id file
  next to the store, `Gpu::open`, `open_desktop` (the portal on Linux, DXGI on Windows,
  `platform-windows-host.md`), `HostSession::bind_shared`, `with_input`, the
  discovery `Responder` carrying the busy flag) and then spawns the thread
  `rusplay-host-service`, which runs the accept and serve loop: a fresh `Pin::generate` per
  `network.pairing_timeout_ms` window, `accept_cancellable`, `serve`, then watch the stream every
  100 ms (publishing a `StreamSnapshot` of `HostStats` and the negotiated format) until it ends or
  a stop is requested. Everything the thread learns goes out as `HostEvent`s on a channel the
  owner drains with `poll_events`: `PairingOpened { pin, window }`, `PairingLocked`,
  `ClientAdmitted { address, peer, name, admission }`, `ClientLeft`, `SessionFailed(HostError)`
  (a `HostError::is_session_failure`, after which the next window opens) and `Stopped(Option<HostError>)`
  for any other error, which ends the loop. `renew_pin` raises the cancel flag `accept` polls, and
  the flag is cleared again when the next window opens, so a request made while a client streams
  is dropped and never cancels a window it was not meant for. `disconnect` ends the streaming client
  without stopping the host: the watch loop sees the flag (cleared when a watch starts, so a request
  made while no client streams does nothing), stops the `HostStream` (the client gets a `Goodbye`),
  and the loop emits `ClientLeft` and opens the next pairing window as when a client leaves.
  `rusplay-hostd` runs on the same service (`hostd.md`) and needs two more things of it:
  `pin_renewer` hands out a cloneable `PinRenewer` whose `renew(Pin)` sets the PIN the next
  window opens with and cancels the open one, refused with `HostError::StreamActive` while a client
  streams (the request and the streaming flag share one lock, and a window takes the requested PIN
  when it opens), and `ended_stream` is the last `StreamSnapshot` of the stream that just ended,
  read before the stages are joined and set before `ClientLeft` is emitted (cleared when the next
  client is admitted). `stop` raises the stop flag and the
  cancel flag, joins the thread (which stops the `HostStream` and drops the responder), and
  returns the events still queued, with `Stopped(Some(ServicePanicked))` added if the thread
  panicked; dropping the service does the same. The loop is generic over the `serve` call so
  its tests (`service::tests`) run it over loopback with no GPU and no portal; they cover the
  window events, timeout renewal, `renew_pin` and `stop`; `src/tests/service.rs` drives a paired
  client through a service whose `serve` is `serve_with` over the loopback test host (the
  disconnect and the reconnect after it).
- `HostService::start_choosing_display(Config, peers)` is `start` with the display forgotten first
  (`display.rs`, `RememberedDisplay`): the config's `capture.restore_token` is dropped and, with
  `capture.persist_session`, the stored capture restore token is cleared, so the portal shows its
  screen chooser and the new choice is stored. The input session's own token is untouched, so
  the input permission is not asked again. The old token is written back if the start fails (a
  cancelled chooser), so a cancel keeps the previous display. The desktop app's `Choose display` button uses it.
  It is the host-side re-pick of which displays are captured at all; switching among the displays
  picked there is the client's, live, through `SelectDisplay` (below), with no restart.
- Displays (`displays.rs`, `picture.rs`): the `CaptureFeed` holds one `FrameSource` per captured
  display and a `DisplaySet` of their `DisplayEntry`s (portal size, position and mapping id), the
  latest size seen of each, and the active `DisplaySelection` behind a mutex. The feed lives as
  long as the `HostService`, so the selection persists across sessions; it starts from
  `capture.initial_display` (`first`, or `all` when there are several). At most
  `HostDisplays::MAX_DISPLAYS` (8) are kept. `select` refuses an index past the count
  (`DisplayOutOfRange`) and `All` with a single display (`CompositeNeedsDisplays`), tells every
  `follow` listener (the input target) and raises the feed's `Signal` so the capture stage wakes.
  A feed with one display (`CaptureFeed::new`, every test source, a single pick in the chooser)
  takes exactly the one-display paths below and never sends a `DisplayList`.
  - Layout (`lay_out`, pure and unit tested): with every position known, the canvas is the
    bounding box of the portal positions scaled by the largest native-to-logical width ratio of
    the displays (so a scaled output never overlaps its neighbour; a lower-scaled one leaves a
    gap), moved so the top-left display sits at the origin (negative positions included). Without
    every position the displays go left to right in portal order, top aligned. Each display keeps
    its native size, never resampled, and the canvas is rounded up to even on both axes; gaps
    are black.
  - Capture stage with several displays (`DisplayCapture` in `capture.rs`): it keeps the newest
    frame of every display as an `Arc<Frame>` (`LatestFrames`, put back on the feed at the end of
    a session so the next one can show a static display at once), waits on the feed's `Signal`
    (every PipeWire source raises it; a source that cannot falls back to polling the first
    active source in 2 ms slices) and then takes, without waiting, a frame from each active
    source only: the selected display, or all of them for `All`. Unselected sources are left to
    supersede in their own handoff. A new frame makes a `Picture`: `Single` for one display,
    `Composite` (every display's latest frame with its layout origin) for `All`, built only once
    every display has delivered a frame. The cadence and the pending slot are the one-display
    ones. A selection change rebuilds the pending picture from the cache at once and puts the
    first picture of the new selection with `Mailbox::put_forcing_keyframe`, so the switch is a
    keyframe and never waits for the old display's last frame to be repeated as one. The size a
    display last delivered is what `DisplaySet::list` reports, falling back to the portal size.
  - Control stage: once the `Hello` is answered (after the `BitrateCeiling`), and again whenever
    `DisplaySet::list` differs from the last one delivered, it sends `ControlMessage::DisplayList`
    (sizes, positions and the active selection); a full window retries on the next pass, an
    undeliverable list that is still current is sent again, and a takeover sends it to the new
    client. A `SelectDisplay` goes to `DisplaySet::select` (`display_switches` counts the real
    changes); a refused one counts `display_selections_refused` and resends the list so the client
    resyncs. Nothing on the frame path waits for it.
  - Encode and GPU: `Captured` carries the `Picture`; `VideoPipeline::encode_composite` takes a
    `Composite` (the default refuses with `CompositeUnsupported`). `GpuPipeline` uploads or
    imports each frame into its own slot (`uploads`), runs each through a `Lineariser` with that
    display's own description (`route::linearise_settings`) into a per-display linear texture, and
    the `place` compute pass (`pipeline/place.rs`, `place.wgsl`) writes each into an `rgba16float`
    canvas at its origin, converted into the canvas's colour where it differs (below). A render
    pass clears the canvas to black whenever the origins or size change.
    The route then starts from the canvas (`Route::plan_linear`: scale, map, convert in linear
    light; a gamma-space downscale setting does not apply to a composite), described with the
    canvas colour. The canvas size is the capture size, so a switch changes the stream through the existing encoder reopen, keyframe and
    new `StreamFormat` generation. A client's `RequestResolution` (`StreamSize::Requested`) scales whatever picture is
    selected, the composite included (`GpuPipeline::resize` drops the cached composite route as
    well), and with the host's own size the stream follows the selected display's or the canvas's
    size. Fence waits staged for any display bound the following poll
    like a single frame's. One extra copy per display is the cost of `All`; the single path is
    unchanged. Each frame stays leased while any picture holding it lives: per display the handoff
    slot, the cached latest frame (also the one in the mailbox) and the picture being encoded or
    retained, within the four buffers a stream asks for.
  - Canvas colour (`canvas.rs`, pure and unit tested): `canvas_color(held, displays)` describes the
    canvas so that it holds every display and nothing is clipped. Displays with one description give
    exactly that description. Otherwise it is HDR if any display is, PQ unless the HDR displays all
    share one HLG description, with the `HdrLevels` of the HDR display with the most headroom
    (content peak over reference white), so every other display's peak fits. Its primaries are those
    of the first display whose gamut holds the others (`ColorPrimaries::fits_within`), else Display
    P3, else BT.2020. Custom primaries are taken only when every display has them, since no encoder
    can signal them.
    - It is kept for the life of the pipeline (one session): `GpuPipeline::canvas_color` goes back in as
      `held`, so the canvas only ever widens. A display that leaves HDR, a game that goes idle or a
      lower MaxCLL does not reopen the encoder. The next session starts from the displays again.
    - Light is relative to reference white on every display, so SDR white lands on the canvas's
      reference white and no luminance gain is ever applied. A second HDR display with another
      reference white is aligned by white, not by absolute cd/m².
    - `DisplayConversion::plan` picks the step per display, cached until its primaries or the canvas
      change: equal primaries take the plain `place` copy (bit-identical, no extra pass or
      pipeline); a gamut inside the canvas takes `place_converted`, the Bradford matrix of
      `ColorPlan` in the same single dispatch; a gamut that reaches past it goes through a
      `ColorMapper` pass first, always perceptual with `color.gamut_mapping.knee` and never the
      configured mode, because the canvas must reproduce the display rather than render it.
      Display P3 beside BT.2020 is such a case: its red leaves BT.2020 by 0.1%, and full P3 red moves
      by about 1% of white while the other tested colours stay within `rgba16float` precision. The
      gamut volume reaches to the PQ limit (10000 cd/m²) or the HLG peak, so light above the
      declared content peak passes.
    - `SourceTraits` of a composite are the canvas colour and the deepest display's depth (10-bit when
      the canvas is HDR), so an automatic stream depth does not depend on which display is first.
    - A stream with a configured SDR colour tone maps the finished canvas as a whole, so an SDR
      display beside an HDR one is tone mapped with it.
  - Cursor stage: it reads every display's cursor handoff (one `Signal` for all, made once on the
    feed when more than one has a cursor) and keeps a state per display (on the feed between
    sessions). For one display it sends that display's cursor in its own capture space; for `All`
    the cursor of the display it is visible on (the most recently moved visible one first), moved
    by that display's canvas origin (`CaptureFeed::layout`, set when a composite is observed), in
    the canvas space. A display whose picture is a captured game of another size names a scaled
    space instead (`cover.rs`, `game-capture.md`). A selection change or a move to another display
    resends the image.
- `serve(&Client, Gpu, &Arc<CaptureFeed>)` returns a `HostStream` at once. The session's
  `ControlChannel` lives in a `ControlOutbox` (`src/outbox.rs`) behind a `parking_lot::Mutex`,
  shared by the control and encode stages; each lock is held for one channel call, never across
  a socket wait. Four to six named threads, each returning `Result<(), HostError>`, share
  `Shared` (stop flag, the streaming flag, `Counters`, the capture mailbox). Any stage that ends
  stops the others, and so does a panic (every thread body runs inside a `StopOnDrop` guard, so
  an unwinding build never leaves control sending keepalives); `wait`/`stop` join all of them and return the first error, and dropping the
  stream stops it. `HostError::is_session_failure` tells the
  failures that belong to one client (network, handshake, timeouts) from those that will fail
  every session (capture, GPU, encoder).
  - `HostSession::busy_flag()` is an `Arc<AtomicBool>` that every `HostStream` raises when it
    is created and lowers when it is dropped (`BusyGuard`), for the discovery responder
    (`rusplay-hostd`) to announce; accepting and pairing alone do not raise it.
  - Every stage but cursor and input (whose thread only waits for the injector, below) applies `rusplay_priority::ThreadTuning`
    (`.claude/rules/priority.md`) as the first thing it does (`thread_role` in `session.rs`):
    encode and control as `ThreadRole::Frame`; capture, send, audio and microphone as
    `ThreadRole::TimerDriven`, so only those also lower their timer slack, a busy encode thread
    cannot starve the audio capture or the virtual microphone, and neither a captured frame nor
    an input datagram waits at the default nice behind the encoder and a game that uses every
    core. A refused request leaves the thread at its default and is counted in
    `HostStats::thread_priority_failures`.
  - Two threads on those paths outlive the session and are tuned where they are spawned, as
    `ThreadRole::Frame`: the PipeWire capture loop (one for every display), through the
    thread-start hook `feed_from_session` passes to `PipeWireCapture::from_portal_streams`
    (`capture.md`), and the injector thread in `InputFeed::spawn(&NetworkConfig, build)`, before
    it builds its target. Each keeps what it was refused in a `TuningRefusals` (`tuning.rs`) on
    its feed, and `serve_with` adds both tallies to the new stream's
    `thread_priority_failures`, so every session's stats show them.
  - `rusplay-host-capture` locks the `CaptureFeed`'s sources for the session; with one display it polls
    `next_frame` with a 20 ms timeout so it sees the stop flag. It stamps each frame with the
    session's `StreamClock` the moment `next_frame` returns (`Captured`), and that stamp travels
    with the frame through the mailbox and `Outgoing` to the send stage; a keyframe repeat is
    stamped when it is produced. It first re-offers the feed's
    retained frame, so a client joining a static screen still gets a picture. Frames are capped at
    the frame rate before the mailbox (`Cadence` in `capture.rs`): `Shared::frame_rate`, the
    virtual output's refresh once `Shared::output` is set, else the automatic stream rate, else
    `video.frame_rate` (`auto.md`). The cap bounds the rate, it never
    retimes frames: slots sit one interval apart (a stall restarts them instead of releasing a
    burst) and a frame that arrives at or after its slot goes out at once. One that arrives
    before its slot goes out at once too when no newer frame is due before the slot (its arrival
    plus the shortest of the last 8 arrival gaps, at most one interval and the interval itself
    before any gap is known, reaches the slot); it borrows the slot, so the rate still holds.
    Otherwise it is held as pending and a newer one replaces it (`frames_superseded`). The
    pending frame goes out at its slot when the longest recent gap says its successor would
    already have come, and an eighth of an interval after the slot when the successor may still
    land around it, so the last frame of a burst is never lost and a successor arriving just
    after the slot goes out instead, unheld. Holding every early frame until its slot would
    delay each frame by the phase between the source and a grid fixed at session start: a
    constant up to one interval once the retained frame anchors it, and a sawtooth from nothing
    to a whole interval for a source a few ppm faster than its nominal rate, which is any
    monitor (simulated over 20000 frames with 1 to 1.5 ms of arrival jitter: a mean hold of
    7.9 ms for a 60 Hz source 400 ppm fast, 2.7 ms at 20 ppm, 3.5 ms for 144 Hz capped to 60,
    5.8 ms for an irregular 90 fps, against 0, 0, 0.01 and 3.1 ms here with the same number of
    frames sent). The unit tests in `capture.rs` run those arrival patterns through
    the stage's own loop logic. `src/tests.rs`'s `host_config` sets a 1000 Hz cap,
    well above its 100 Hz synthetic source, because the tests count every frame they feed.
  - `rusplay-host-encode` runs the `PipelineFactory` on its own thread: `encodable` first
    (`GpuPipelineFactory` runs `rusplay_encode::capabilities` for `video.encoder` and builds the
    `ScalePipelines` while the handshake is still in flight) and offers the set on
    `Shared::negotiation`, then waits for the control stage's `NegotiatedFormat` and `build`s the
    `VideoPipeline` for the chosen codec and pixel format (the encoder is opened there, lazily on
    the first frame), and waits on the mailbox. The mailbox is latest-wins: a newer frame replaces an
    unconsumed one (`frames_superseded`), and nothing is delivered before the client's `Hello`,
    so the first encoded frame is a keyframe the client will see. Each consumed frame is moved
    into the feed as the retained frame, never copied.
  - With a virtual source the first encode is held (`FirstFrameHold` in `encode.rs`, pure and unit
    tested): until a captured frame has the size `Shared::output` offered, the newest frame is kept
    in the stage instead of encoded (a newer one replaces it, which drops its capture buffer lease),
    so the client never receives and decodes a keyframe at the compositor's initial size that it
    would throw away when the offered size arrives (KWin first delivers 1920x1080, `capture.md`).
    The clock starts at the first frame that is not the offered size and runs for
    `capture.virtual_first_frame_timeout_ms` (default 500, 0 turns the hold off, up to 10000), after
    which whatever frame is held is encoded at its own size, so a compositor that ignores the offer
    or an output that delivered one stale frame and nothing more costs the timeout once and never
    blocks. The wait is the mailbox wait cut to the deadline, so it neither spins nor delays a
    keyframe request past it, and the hold ends for good at the first release; a monitor host has
    no offer and never holds.
  - After every encode it compares `VideoPipeline::stream_format` (codec, the encoder's
    resolution, pixel format and colour) with the last one announced; on a change (the first
    frame, a reopen after a capture resize) it bumps the generation and calls
    `ControlOutbox::announce`, which sends `ControlMessage::StreamFormat` and flushes it on the
    encode thread before the frame is handed to the send stage, so on an ordered path the
    description reaches the client ahead of the keyframe it describes. A full control window
    leaves the announcement pending and the control stage sends it on its next pass; an
    undeliverable announcement that is still the latest is sent again.
  - `rusplay-host-send` passes each encoded frame's `VideoFrameHeader` to the packetizer as a
    prefix (`begin_frame`, one reused 17-byte buffer, the frame is not joined) into one reused
    `DatagramArena`, owns the video `Packetizer` (created after the keys are installed, FEC
    blocks of up to 32 data shards with `network.fec_overhead_percent` parity) and sends each
    frame with `send_arena`, which seals the datagrams in place. The first burst leaves before any parity exists:
    `encode_parity_until` encodes FEC blocks in the waits between bursts instead of sleeping, and
    a burst that reaches parity still missing sends the datagrams that are ready, then encodes the
    rest it needs. `BurstPlan` is computed from the whole frame's datagram count and bytes, parity
    included, so the pacing is that of a frame packetized up front. A frame that fits one burst and
    one `sendmmsg` (`MAX_DATAGRAMS_PER_CALL`, 64) is encoded first and leaves whole, because a
    second call would cost about 1 µs on every small frame. `network.pacing = false` is one burst
    of everything, data first. With `network.pacing` a frame is sent at
    `network.pacing_bitrate_multiple` times the bitrate in force (`Counters::bitrate_target`,
    read per frame, so a hint changes the pacing with the encoder), in bursts at least 250 µs
    apart, and never over more than `network.pacing_window_percent` of the frame interval, the
    shorter of the agreed or configured frame interval and the smoothed spacing of the frames'
    capture stamps (so a faster capture never overlaps its own pacing), so a frame never waits
    behind the previous one's pacing for long. `network.pacing_max_mbps` above 0 caps that rate,
    or sets it when the multiple is 0 or the encoder runs without a bitrate; with neither rate
    a frame takes the whole window (`Pacing::rate_kbps`, `networking.md` has the reasoning).
  - `rusplay-host-control` owns the `ControlChannel` and is the only reader of the socket. It
    keeps the client's `Hello` (another version is `VersionMismatch`, after a `Goodbye`) until the
    encode stage has offered its encodable set and packed 4:4:4 limits (`FormatOffer`), then answers
    with its own `Hello` carrying them and negotiates (`src/negotiate.rs`, the order in `networking.md`): the agreed
    `NegotiatedFormat` goes to `Shared::negotiation` before the mailbox starts, and
    `HostStream::format` exposes it (`rusplay-hostd` logs it when it changes, naming both formats on
    a fallback). No shared format answers the `Hello`, says `Goodbye` and ends the session with
    `NoCommonFormat`, a session failure. After a session takeover the format is never
    renegotiated, since the encoder is already built for it: the new client's `Hello` must list the
    agreed format (`resume_after_takeover`), otherwise the session ends with `NoCommonFormat`, and
    its packed limit must cover the agreed one, otherwise it ends with `TakeoverCannotUnpack`.
    With `capture.source = "virtual"` it also keeps the client's `ControlMessage::Display` and does
    not answer the `Hello` until it has both (a client that never sends one ends in
    `HandshakeTimeout`, an older client is refused by the protocol version before that). The
    selection is `virtual_output::select_output`, pure: the display's size fitted into
    `capture.virtual_max_resolution` keeping its aspect ratio and its refresh capped at
    `capture.virtual_max_refresh_hz` (defaults 7680x4320 and 240), so a hostile client's
    16384x16384 at 1000 Hz becomes a bounded request, never an allocation. The request goes to the
    capture through `CaptureFeed::output_offer` (`FrameSource::output_offer`, `capture.md`) and into
    `Shared::output`, before the negotiation is agreed and the mailbox opens. A session takeover
    keeps the encoder it built, but the new client's `Display` resizes the output like any later
    one (below). The colour volume is received and range-checked but unused.
    `HostStream::virtual_output` exposes the request.
    A `Display` that arrives once the negotiation is agreed resizes the output live
    (`ResizeGate` in `virtual_output.rs`): it replaces the one pending (`display_updates_coalesced`
    counts the replaced, `display_updates_received` every one), so a flood is held in one slot,
    and `due` releases the newest at most once per `capture.virtual_resize_min_interval_ms`
    (default 250, validated 10 to 60000, so there is no unlimited setting). A released display
    goes through the same `select_output`, so the maximum resolution, maximum refresh and the
    minimum below still apply; a request equal to the one in force offers nothing. A new request is
    offered through `OutputOffer` and set on `Shared::output` (`virtual_resizes`), which the send
    stage's pacing reads; the encode stage's pipeline follows the size the compositor then
    delivers through the existing reopen, and announces the new `StreamFormat` before the new
    keyframe. A takeover resets the gate, so the new client's `Display` is applied at once rather
    than after the interval. The control loop wakes for the gate's deadline and nothing on the
    frame path waits for it. `select_output` first grows a display below
    `capture.virtual_min_resolution` (default 200x200, KWin's `EnumFormat` minimum) to it keeping
    the aspect ratio, then fits it into the maximum, then clamps each axis up to the minimum, so
    the offer is always inside both limits; the client scales a stream whose aspect differs.
    `RequestKeyframe`, `RequestRecovery`, `AcknowledgeFrame`, `BitrateHint`, `RequestResolution`
    and `ReportLoss` go to the mailbox or the counters without blocking; a `ClockPing` is answered at once with a
    `ClockPong` carrying the stream clock; a client `Goodbye` ends the session cleanly.
    The host's `video.bitrate_kbps` is the limit, not the rate: the client picks its preferred
    bitrate and the host caps it. The client's connect hint usually arrives before the `Hello` is
    answered; `take_hint` applies it at once (the mailbox holds the rate until `Shared::start`, and
    the pipeline keeps the last `set_bitrate` for `open_encoder`), so the first keyframe is
    already encoded at it, which `a_bitrate_hint_sent_with_the_hello_opens_the_encoder_at_it`
    checks. Without any hint the host streams at the limit.
    A `BitrateHint` goes through `HintPolicy` (`HintPolicy::from_config`): it is clamped
    (`bitrate_hints_clamped`) to a range whose top, the session's ceiling
    (`HintPolicy::ceiling_kbps`), is the host's own `video.bitrate_kbps` and whose bottom is
    `network.bitrate_hint_min_kbps`, lowered to the ceiling when it is above it. The configured
    bitrate is therefore a real ceiling: a client configured for more can only steer the host
    below what the host was told to send, never above it, and a stream that was cut can always
    climb back to it. There is no separate hint maximum: above the bitrate it could never
    apply, and below it it would keep a cut stream from returning to the configured bitrate.
    A hint is ignored
    (`bitrate_hints_ignored`) when the encoder runs `RateControl::ConstantQuality`, which has no
    bitrate to steer. The client cannot read the host's config, so the control stage tells it:
    right after every `Hello` answer, ahead of anything else that answer sends (the `StreamFormat`
    resend of a takeover included), it sends `ControlMessage::BitrateCeiling` (`networking.md`)
    with that ceiling, or 0 under constant quality. A new client after a session takeover says
    `Hello` like a fresh one and so gets it too. A full control window leaves the message owed
    (`ceiling_owed`) for the next pass, an undeliverable one is sent again, and a takeover drops
    what was owed to the old client. `HostStats::bitrate_target_kbps` is the bitrate in force:
    `video.bitrate_kbps` at session start, then the last applied hint; `None` under constant
    quality. The ceiling lives in the `HintPolicy` and is never written to that counter.
    A `RequestResolution` (`resolution_requests`) is turned into a `StreamSize` by
    `stream_size`: `None` is `Configured`, a size has odd sides rounded down to even (4:2:0 and
    4:2:2 need it) and one that rounds an axis to 0 is answered at once with `ResolutionRejected`
    through `ControlOutbox::reject_resolution`. The size goes to the mailbox
    (`Mailbox::request_resize`, latest wins, held until the stream starts like a hint), and the
    encode stage calls `VideoPipeline::resize`. `GpuPipeline` keeps the size it was built with
    (`configured_resolution`: `video.resolution`, or none for a virtual source, whose
    `use_output` clears it) and sets `config.video.resolution` to the request or back to that,
    resetting the cached route; the scaler, conversion target and `open_encoder` then follow the
    new size, so the stream reopens with a keyframe and a newer `StreamFormat`. For a virtual
    source the request changes only the scaled stream size; the virtual output still follows the
    client's `Display`. On a static screen the stage re-encodes the retained frame
    (`EncodeStage::hold_retained`) so the change does not wait for damage. The size the stream had
    is kept until a frame encodes at the new one; if that frame fails the stage resizes back,
    counts `resolution_rejections`, sends `ResolutionRejected` for a requested size and encodes the
    frame again as a keyframe at the kept size. A pending rejection rides `send_announcement`, so a
    full control window only delays it. A session takeover requests `Configured`, so the new client
    starts from the host's size and asks again for its own.
    The `Hello` answer calls `Shared::start`, which opens the mailbox and sets the streaming flag
    the audio and cursor stages wait for. `StreamKind::Microphone` datagrams, and `Fec` datagrams
    that protect it, are forwarded after `Hello` with `try_send` (tagged with the `ClientLink` epoch,
    and the stage drops one from an earlier epoch) to the microphone stage's bounded
    channel (`audio.decode_queue_packets` datagrams; a full channel counts
    `microphone_packets_dropped`), so the control stage stays the only socket reader.
    Every `network.keepalive_interval_ms` it sends `Keepalive`, whose acknowledgement is the
    client's proof of life and which keeps the client's own `HostSilent` timer quiet on a static
    screen. No `Hello` within `network.handshake_timeout_ms` is `HandshakeTimeout`; nothing from
    the client for `network.peer_timeout_ms` is `ClientSilent`. On stop it sends `Goodbye` and
    lingers up to four retransmit intervals for its acknowledgement.
  - Link test (`src/probe.rs`, wire behaviour in `networking.md`): a `LinkTestStep` before any
    `Hello` makes the session a link test. The control stage spawns `rusplay-host-probe`
    (`Stage::Probe`, `ThreadRole::TimerDriven`, its refusals in `thread_priority_failures`) on the
    first step and queues each step to it with `try_send` (up to 4 waiting), the rate clamped to
    the host's own `network.link_test_max_mbps`, so the control loop never waits on a step. The
    thread sends the step as `ProbePlan` lays it out: the datagram count the rate fills over the
    duration (rounded up to whole `max_datagram_len` datagrams), in bursts at least 250 µs apart
    whose start times follow `Pacer` at the asked rate, each burst built in one reused
    `DatagramArena` with zeroed padding and sent with `send_arena` (a short count retries after
    `SEND_RETRY_WAIT`). It stops at the step's end even when its socket could not keep up, and
    reports how many it sent; the control stage sends that as `LinkTestSent` within one loop pass
    (at most 20 ms) and keeps an undeliverable or window-blocked report owed until it goes out.
    `HostStats::link_test_steps` and `probe_datagrams_sent` count them. A link test session sends
    keepalives like a stream (the client's acknowledgements hold its peer timer, whatever the
    step length) and is exempt from `HandshakeTimeout`; `ClientSilent` and a client `Goodbye`
    end it as they end a stream. A step after the `Hello` is ignored, and a `Hello` during the
    test stops the probe thread, restarts the handshake timer and is answered as usual. A
    takeover drops the probe thread before switching the client, so no probe ever reaches the
    new address. Nothing is encoded for a link test: the stages start as for any session, but the
    mailbox delivers no captured frame and the audio and cursor stages send nothing before the
    `Hello` that never comes, so the encode stage only runs its one-off capability probe and
    scale pipeline build. The service sees an
    ordinary session, so the Host page lists the testing client as connected while it runs.
    `src/tests/link_test.rs` runs `rusplay_client::LinkTest` against a real host session over
    loopback (the ramp to the maximum, a host cap the client bisects below, cancellation, a
    session that outlives the handshake timeout and then streams, a step after the `Hello`), and
    `probe.rs` holds a 500 ms step within 5% of its bytes and its duration on loopback.
  - `rusplay-host-audio` (only when the session has an audio source) opens the encoder from
    `audio.codec` (Opus, or FLAC with the `flac` feature; FLAC without it is
    `AudioCodecNotCompiled`) and the source on its own thread, which runs on a
    `CODEC_THREAD_STACK_BYTES` stack. It reads one codec frame at a time with a 20 ms timeout so
    it sees the stop flag, drops frames until the streaming flag is set (so the first packet is
    number 0 and no stale audio queues up before the client's `Hello`), then encodes, sends each
    packet through its own `Packetizer` on `StreamKind::Audio` (`audio.fec_overhead_percent`,
    0 by default since Opus carries in-band FEC) and counts up by one per packet, which is the
    contract `client.md` describes. It shares nothing with the video path but the stop flag, the
    counters and the socket, so a slow or starved source never delays a video frame. The source
    runs behind `rusplay_audio::RecoveringInput` (`audio.md`): a missing output, a stream error or the
    audio server going away leaves the session streaming without sound (`audio_interruptions`
    counts it) and the source is opened again until it delivers. The packet number does not move
    while there is no sound, so the client sees an underrun and no lost packets. Only an error no
    retry can mend, such as a refused codec, ends the session.
  - `rusplay-host-microphone` (only when `audio.microphone.enabled`) runs on a
    `CODEC_THREAD_STACK_BYTES` stack. It opens an Opus decoder and the output from
    `AudioConfig::microphone_stream`, reassembles the forwarded datagrams (`Reassembler` for
    `StreamKind::Microphone`, `network.reassembly_timeout_ms`) and feeds each packet to a
    `rusplay_audio::ConcealingPlayer` whose output is the virtual `Audio/Source` node (see
    `audio.md`). Loss, late packets, concealment, decode errors, underruns and overflows are the
    `microphone_*` counters. The default output is a `RecoveringOutput` whose first open is done by
    the factory, so a missing virtual cable still fails the session at once while a device lost
    later is opened again; any error it does return ends the session. Enabled
    with no output (no `pipewire` feature, or `without_microphone`) fails the session with
    `MicrophoneNotCompiled`; disabled, the stage never starts and the datagrams are ignored.
  - `rusplay-host-cursor` (only when the feed has a cursor subscriber) drains the feed's
    `Subscriber<CursorUpdate>`, merging updates with `CursorUpdate::absorb`, and sends each change
    as a `CursorMessage` on `StreamKind::Cursor` through a `Packetizer` without FEC. Messages are
    latest-wins: updates that arrive while one is being sent merge into the next, so a burst
    collapses to the newest position. The merged state lives on the `CaptureFeed` between
    sessions, so the first message of a session always carries the current image, even when the
    capture reported the shape before the client arrived. A message carries the image when the
    shape changed, when the session's first message goes out, and again every
    `network.cursor_image_repeat_ms` (0 turns repetition off), which repairs a lost image
    message because the client cannot ask for one; the repeat also fires on an idle cursor. A
    bitmap wider or taller than 65535 pixels is `CursorImageTooLarge`. Position, hotspot and
    bitmap stay in capture pixels, never resampled on the host; every message names that space
    (`CursorMessage::space`, the size of the latest captured frame, published by the capture
    stage on the `CaptureFeed` so it survives sessions) and the client scales to the stream. The
    stage sends nothing until a frame has been captured, and a capture resize counts as a
    change, so it sends a message even while the cursor sits still.
- Encode → send is a `sync_channel` of one encoded frame filled with `try_send` (a deeper queue
  only adds latency behind a frame still being paced).
- `src/tests/displays.rs` drives two signalling synthetic displays through the loopback harness:
  the `DisplayList` after the `Hello`, a switch to the second display arriving as a keyframe of its
  frames, `All` arriving as a keyframe of the composite (the fake pipeline encodes the sum of the
  fills), a refused index resending the list, a requested resolution scaling the composite while the host's
  own size follows the canvas and then the single display, and a one-display host sending no list. The GPU
  place pass is covered in `src/pipeline/tests.rs` (two displays side by side and swapped, and the
  black gap of a lower display) and `src/pipeline/tests/composite.rs` (sRGB beside BT.2020 PQ in both
  orders and beside Display P3 against an f64 reference, Display P3 beside BT.2020 PQ mapped without
  clipping, matching displays bit-identical to their linear texture, SDR white coded at the canvas's
  white, and the canvas kept once a display leaves HDR). A full queue
  drops the frame without consuming a frame number and forces the next frame to be a keyframe,
  because later frames would reference the dropped one.
- Keyframes: a `RequestKeyframe { frame }` forces the next encode to be a keyframe unless a
  keyframe numbered after `frame` was already sent (`keyframe_requests_ignored`), since the
  client repeats its request until one arrives. Requests coalesce to the earliest frame. With no
  new capture frame pending, the pipeline re-encodes its last encoder input as a keyframe
  (`frames_repeated`), so a static screen still answers. The forced flag is cleared only once a frame reached the send queue, so a
  pipeline that produced nothing (an import that fell back to shared memory, a repeat with no
  input yet) or a full queue leaves the next frame a keyframe.
- A frame dropped by a full queue is owed to the client, because it may be the last one before the
  screen goes static and, as it took no frame number, the client cannot see that it is missing.
  The encode stage sets `resend_dropped_at` two frame intervals (`Shared::frame_rate`) after the
  drop. A frame that reaches the queue before then clears it, so under a steady overload the next
  capture is the keyframe and no stale repeat takes its slot. Otherwise the stage calls
  `Mailbox::force_keyframe`, which repeats the last encoder input as a keyframe and, going through
  the mailbox, waits for the new client's `Hello` after a takeover. A repeat dropped in turn is
  owed again, so the retry rate never exceeds half the frame rate. `src/tests/dropped_frames.rs`
  runs the encode stage against a send queue the test drains by hand.
- A frame whose import failed for a passing reason (`dmabuf_import_failures` in the notices of an
  encode without output) is owed too, the first one of a stream included, but it never became the
  encoder input, so repeating cannot send it. The stage keeps a `RetainedRetry`: two frame intervals
  after the failure it asks the mailbox for `encode_retained`, which delivers after a new client's
  `Hello` and gives way to a capture that arrived meanwhile, and encodes the feed's retained
  picture again. Each retry of the same picture that fails doubles the wait, up to 250 ms (or the
  two intervals when those are longer), so a static screen takes about 14 s at 60 Hz to reach the
  60 failures in a row that end the session; a new capture starts over. While the picture is owed
  nothing older is repeated: a dropped frame's resend is cancelled, and a keyframe or recovery
  request stays pending until a retry or the next capture answers it. The fallback to shared memory
  is not retried, because the same buffer would be rejected again; it relies on the frame the
  renegotiated capture delivers.
- Recovery against a reference (`encode.rs`): the encode stage keeps the last 256 sent frames as
  `(number, OutputRef)` (`References`), where `OutputRef` is the encoder epoch (bumped by
  `GpuPipeline` whenever it opens an encoder) and the `OutputIndex` the pipeline reports through
  `VideoPipeline::last_output`. `AcknowledgeFrame` (newest wins in the mailbox, which it does not
  wake) maps to `VideoPipeline::acknowledge`. `RequestRecovery { frame, last_good }` (coalesced to
  the earliest of each) is ignored when a keyframe or recovery frame numbered after `frame` was
  already sent (`recovery_requests_ignored`), and otherwise calls `VideoPipeline::recover` on the
  output of `last_good`; a `Reference` the history can map back to a frame number at or before
  `last_good` makes the next frame (a repeat of the last input on a static screen) a recovery
  frame whose `Outgoing::recovers_from` names that number (`reference_recoveries`). Everything
  else forces a keyframe: an unknown or too old `last_good`, one before the last keyframe, an
  output of an older encoder epoch, or an encoder that answers `Recovery::Keyframe` (the default).
  A pending keyframe wins over a recovery, and a full queue drops a pending recovery for a
  keyframe.
- Quality sampling (`quality.rs`, `pipeline/sample.rs`): a `QualityRequest { enabled }` from
  the client sets `Shared::request_quality`, and while it is set the encode stage's
  `QualitySampler` measures one frame every `video.quality_interval_ms` (default 1000; 0 answers
  every request `QualityUnavailable { HostDisabled }`, once per request). A sample is the
  encoder input of consecutive new frames: the luma of the `TemporalOrder::for_rate(rate)` frames
  before it (one below 32 fps, two from 32, the rate being the virtual output's or
  `video.frame_rate`), then the whole picture of the measured frame with
  `VideoEncoder::capture_reconstruction` armed for it. The stage asks with
  `VideoPipeline::sample_next(SampleKind)` right before `encode` and takes the result with
  `take_sample` right after; a repeat, a dropped frame, a frame without output, a size change or
  a missing reconstruction restarts the collection, and a frame of a full queue is not measured.
  `GpuPipeline` reads the input through the converter's `FrameLayout` (visible size, sample shift
  undone, semi-planar chroma split): on the planes path from the mapped readback before
  `encode_planes`, on the repacked path from the same mapped view, and on the hand-off path by
  copying the exported buffer into a `MAP_READ` buffer after the conversion finished and before
  the encoder sees it (only on sampled frames; a test holds it identical to the readback's). An
  encoder that answers `false` is reported `EncoderUnsupported` once and never sampled again for
  that request; a read that fails is `MeasurementFailed`, never a frame error. The measured
  source, reconstruction and history go to the `rusplay-host-quality` thread through a queue of
  one (a busy thread skips the sample), which runs `rusplay_core::measure` off the frame path
  (after `rusplay_scale::unstack` on both pictures of a stacked stream, so the scores are of the
  4:4:4 picture and history stays the picture's luma) and
  sends the `QualityReport` (numbered as the frame went out) or `QualityUnavailable` through
  `ControlOutbox`'s `QualitySink`, best effort: a full control window drops it. The thread ends
  with the encode stage.
- `GpuPipeline` (one per session) does capture → GPU → encoder:
  - DMA-BUF frames are the default path and are never copied: `GpuPipeline` imports them with its
    own `DmaBufImporter` (created on the first DMA-BUF frame, its cache keeping a capture
    swapchain's imports) and binds the imported view, or its sRGB `linear_view`, as the first
    stage's source. The route's `UploadFormat` comes from the import (texture format, sRGB view if
    the modifier kept one, `DmaBufTexture::channels`), so swizzled formats such as `BX24` go
    through the `Lineariser` like any other channel order. `Gpu::open` creates the device with
    `rusplay_scale::device_descriptor`, which is what makes import possible.
  - wgpu's default error handler panics, which `panic = "abort"` makes a dead daemon, so `Gpu::open`
    installs `rusplay_scale::GpuFaults` as the device's uncaptured-error handler and
    `GpuPipeline::encode` runs each frame inside `Gpu::guard`: error scopes for validation,
    out-of-memory and internal errors, then a check of anything the handler recorded. Each comes out as
    `HostError::Gpu(GpuFault)`, which ends the session like any stage error; `repeat` checks the
    recorded faults too. A capture or stream resolution beyond the device's
    `max_texture_dimension_2d` is refused up front with `GpuFault::TextureTooLarge`. A `Gpu` built
    some other way needs its own `GpuFaults::install`.
  - `feed_from_session(session, config, gpu)`, behind both `open_portal_capture(config, gpu)` and
    the combined input session of the portal's `open` (`portal.rs`), connects every portal stream on the one PipeWire
    connection (a `DisplayEntry` and a source each, `CaptureFeed::with_displays`), keeps the capture's own format order (10-bit
    first above 8 bits) restricted to `UPLOAD_FORMATS`, and offers for each one the modifiers
    `DmaBufImporter::modifiers` says the device imports (`capture_options`, unit tested), never
    the implicit one. With no importer or no importable modifier at all, `prefer_dmabuf` is turned
    off and the capture asks for shared memory.
  - With `capture.game.enabled` every display's source is a `GameSwitch` over its PipeWire
    source and one shared `GameRouter`, so a game presenting through the Vulkan layer replaces the
    desktop of the display it is on while it presents (`game-capture.md`).
  - A DMA-BUF frame that fails to import (importer unavailable, unsupported format or modifier)
    makes the pipeline call the feed's `ShmFallback::request` (`FrameSource::shm_fallback`, which
    `PipeWireCapture` forwards) and skip the frame, so PipeWire renegotiates to shared memory and
    the session keeps going; a source without a fallback returns the import error. Only a
    rejection of the buffer itself (`rejects_dmabuf`: importer unavailable, unsupported format or
    modifier, plane layout or extent) asks for it, once per stream (`dmabuf_fallbacks`), since
    the capture keeps `prefer_dmabuf` off for good. Any other import error (importer creation,
    memory import, fence syscalls) is taken as transient: the frame is dropped
    (`dmabuf_import_failures`) and the next one, or the encode stage's retry of the same picture on
    a static screen, tries DMA-BUF again, until 60 failures in a row end the session with the error.
    The encode stage reads these counts from `VideoPipeline::take_notices` after every encode and
    `rusplay-hostd` prints them with the other stats.
  - Before the GPU reads a DMA-BUF the pipeline waits for its write fences (`gate_on_writes`).
    A buffer whose fences have already signalled (a zero-timeout `wait_for_writes`) is read
    straight away. Otherwise, with `capture.dmabuf_gpu_fence_wait` on (default) and a
    `GpuFenceWaiter` (the host's device from `Gpu::open` carries `VK_KHR_external_semaphore_fd`
    where the driver has it), the fence is staged as a queue wait semaphore, held in
    `Source::fence` and released right after `convert` submits, so the host thread never blocks
    on the producer. Without a waiter, or when staging fails (a kernel without
    `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`), it falls back to `rusplay_scale::wait_for_writes` for up to
    `capture.dmabuf_fence_timeout_ms` (default 100, 0 only checks); a timeout reads the buffer
    as it is rather than dropping the frame, so on this path a producer whose fences never signal
    still streams. A staged GPU wait cannot be abandoned that way, so the device poll that follows
    the submission (hand-off wait or readback) is bounded by `capture.dmabuf_fence_timeout_ms` plus
    a fixed 500 ms allowance for the GPU work; a producer whose fence never signals ends the
    session with `GpuFenceTimeout` (never retried as a hand-off failure). Polls with no staged fence
    are not bounded.
  - The frame, and so its PipeWire buffer lease, is held until the readback or hand-off wait has
    seen the GPU finish, and then as the feed's retained frame; the encode stage drops the previous retained
    frame before encoding the next, so a session holds at most three capture buffers.
  - Shared-memory `XR24`/`AR24`/`XB24`/`AB24` and 10-bit `XR30`/`AR30`/`XB30`/`AB30` frames are
    accepted (`UPLOAD_FORMATS` in `src/upload.rs`): they upload with `write_texture` straight into a
    `Bgra8Unorm`/`Rgba8Unorm` texture (which also has an sRGB view) or an `Rgb10a2Unorm` one, the
    copy the CPU path cannot avoid. `XR30`/`AR30` hold blue in the low bits, so their
    `SourceChannels` say `ChannelOrder::Bgra`. Another fourcc is `CaptureFormatUnsupported`.
  - Each frame is read by its own `Frame::color`. `Route::plan` (`src/route.rs`, pure and unit
    tested) turns the upload format, the description and the capture size into the stages to run,
    and the pipeline replans only when that `RouteKey` changes, so a renegotiated description
    reconfigures the `Lineariser`s and `ColorMapper` in place (`configure`) from the next frame.
    The mapper (`ColorMapSettings` from `ColorVolume::of_content` of the source and of
    `video.color`, which with `video.color_mode = "source"` is the source's own description, so
    nothing is mapped (`auto.md`), with `color.tone_mapping` and `color.gamut_mapping`) runs unless
    `ColorPlan::is_identity` says it changes nothing.
  - Routes. Encoded: when no mapping is needed, the source transfer is the stream's (and for PQ and
    HLG the `HdrLevels` match too) and there is no linear-light scaling, the encoded image goes
    straight to `ColorConverter` with `InputLight::Encoded`, through a `Lineariser` with
    `OutputLight::Encoded` first only when the channels are not plain RGBA. Gamma-space scaling:
    when `scaling.downscale.linear_light` is off and the stream is smaller, the encoded image is
    scaled, then linearised by a second `Lineariser` at the stream size, then mapped. Linear: an
    sRGB source in a format with an sRGB view is read through that view; anything else is
    linearised by a `Lineariser` at the capture size (PQ and HLG as display light relative to the
    source's reference white); then scale, map and convert with `InputLight::Linear`. Upscaling is
    always from linear light, since both light curves need it: the sigmoid, or the PQ curve with
    anti-ringing when the source transfer is PQ or HLG, whose linear light runs above reference white
    (`scaling.md`).
  - For a virtual source the encode stage tells the factory the session's `OutputRequest`
    (`PipelineFactory::use_output`) before `build`: `video.frame_rate` becomes the client's refresh
    (the send stage's pacing interval follows `Shared::output` too) and `video.resolution` is cleared,
    so the stream is whatever size the compositor actually delivered and the scaler never runs, on
    the host or, when it equals the client's swapchain, on the client. The size offered is only an
    offer; if the compositor ignores it the stream is sent at its own size and the client scales.
  - The stream resolution is `video.resolution`, or the capture size when unset. A different size
    runs `Scaler` into an `rgba16float` target (downscale settings, or the upscale ones when either
    axis grows). Scaling runs before mapping. `ColorConverter` (`video.color`,
    `video.pixel_format`, `scaling.downscale.chroma_filter`, `scaling.chroma_siting`) writes the `YuvFrame`
    into one of two targets (`Target` in `src/pipeline.rs`): exported memory handed to the encoder
    on the GPU, or a buffer read back to shared memory.
  - Packed 4:4:4 (`auto.md`): `NegotiatedFormat::chosen` is the coded 4:2:0 format, which is what
    the pipeline's config is pinned to, and `packed` the agreed limit. `CodedPicture` in
    `src/pipeline.rs` is the one place that turns a picture size into a packing and a coded size:
    a picture whose stacked size fits the limit (`packing_for`) is converted with
    `PlaneLayout::Stacked`, and any other goes out as plain 4:2:0. The choice is made per frame, so
    a resize or display switch past the limit falls back and a smaller one packs again, each with the
    encoder reopen any size change costs, and the session never fails over it. The encoder,
    `Handoff` and the readback see the coded size and format; `StreamFormat`, `StreamDescription` and
    the stats see the picture's. `Negotiation::carry` keeps what is streamed now, so
    `HostStream::format` shows the fallback. Each `Outgoing` frame carries its picture size
    into the `VideoFrameHeader`.
  - GPU hand-off (`src/handoff.rs`): with `video.encoder_gpu_handoff` on (default),
    `Handoff::plan` takes `rusplay_encode::device::device_input` for the backend and format (VAAPI
    4:2:0 as a DMA-BUF in `NV12`/`P010`/`P012`; NVENC 4:2:0 `NV12`/`P010`, 4:2:2 `NV16`/`P210` and 4:4:4 `YU24`/`Q410`
    as an opaque fd), and `GpuPipeline::new` keeps it only when `rusplay_scale::can_export` says the
    device exports that handle type. The converter then writes semi-planar, or `PlanarHigh` (MSB
    samples) for 4:4:4, with 256-byte rows (`HANDOFF_ROW_ALIGNMENT`), padded to the device input's
    `extent_alignment` with repeated edges (`ConvertSettings::extent_alignment`), straight into memory from
    `ColorConverter::create_exported_frame`, once `check_device_layout` has accepted the planes
    (`Handoff::accepts`; a unit test runs every hardware format at several sizes through it).
    After the submit the encode thread waits for that submission alone (`PollType::Wait` with its
    index) and hands the encoder a `Frame` holding a dup of the exported fd: `FrameBuffer::DmaBuf`
    with the linear modifier and a detached lease, or `FrameBuffer::OpaqueFd` with the
    allocation's id, size and dedicated flag. That wait is the only CPU stall and it is needed:
    neither VAAPI nor NVENC's CUDA-pointer input takes a fence, and RADV allocates exported memory
    explicitly synchronised, so implicit sync on the dma-buf would not hold the VCN back. Outside
    overlapping conversions (below) one frame is in flight: the encoder returns only after reading its input, so the next conversion reuses
    the same buffer and `repeat` re-encodes it. The exported buffer survives a converter
    reconfiguration that keeps the layout; VAAPI imports it once (its cache keys by inode), NVENC
    keys it by the allocation id.
  - Overlapping conversions (`VideoPipeline::begin`, `accepts_more`, `finish`). The game capture
    layer hands a frame over when the game submits it, one to three game frames before the GPU has
    drawn it, so waiting for each frame before taking the next one encoded about a third of a
    GPU-bound game's frames. The encode stage submits a game frame's conversion as soon as it arrives, into an
    exported target of its own, and encodes the oldest one when its submission completes, checking the
    mailbox every 500 µs in between.
    - Only frames whose `BufferLease::pool_slots` leaves room take it (`convert_queue_limit`): the
      layer's eight slots minus the four the other stages and the game need, at most
      `video.convert_queue_frames` (default 4, 1 to 8, 1 turns it off). PipeWire frames carry no
      pool size and stay one at a time, because a stream has only about four buffers.
    - `begin` refuses, and the stage finishes everything queued and encodes the frame the ordinary
      way, until the hand-off is `Proven` and the encoder open, and when the picture size or colour
      changes, for composites and without a `GpuFenceWaiter`. A resize or a retained picture also
      finishes the queue first. A keyframe or recovery request applies to the next frame that finishes.
    - With three or more converted frames waiting the encoder is behind, and the oldest is dropped
      (`frames_superseded`).
    - `game_frame_rates_with_and_without_overlapping_conversions` (`#[ignore]`d,
      `pipeline/tests/handoff/game_rate.rs`) measures it beside a simulated game that keeps the
      GPU busy.
  - Fallback: the readback path runs for software encoders, for formats without a device input
    (VAAPI 4:2:2/4:4:4 would need the packed `YUYV`/`AYUV` family, which the converter does not
    write), with `video.encoder_gpu_handoff` off, and when the device cannot export. The hand-off
    starts as `HandoffState::Trying`: an export, layout or encode failure before the first
    handed-off frame has encoded turns it `Off` for the pipeline, and that same frame is converted
    again into the readback target and encoded from shared memory by a freshly reopened encoder (the
    failed one may hold state from the discarded frame), so a driver that refuses the import costs
    one extra conversion and one encoder reopen; `HostStats::handoff_disabled` counts it. Once a frame has encoded (`Proven`), errors end the session
    like any other encoder error.
  - Readback: the converter writes planar with 4-byte rows and the frame is copied into a
    `MAP_READ` buffer in the same submission. An encoder whose `VideoEncoder::reads_planes` is
    true (VAAPI, which packs into a `VAImage` anyway) is handed the mapped buffer in place:
    `encode_mapped` maps it, builds a `rusplay_encode::input::YuvFrame` over the converter's planes
    with their own offsets and strides (`EncoderPlanes::view`) and calls `encode_planes`, so the
    frame is read once, by the packer, and never copied into a `Frame`; `repeat` maps the same
    buffer again (`readback_held`). Any other encoder gets the planes repacked row by row into the
    reused buffer of its input `Frame` in the CPU input contract layout (`EncoderPlanes`: luma
    pitch of the width rounded up to even, chroma pitch half of it when subsampled), the one copy
    out of the GPU. A stacked readback is semi-planar with its samples in the high bits, so it always
    takes this path, through `EncoderPlanes::repack_semi_planar`. One frame is in flight: upload, convert, read back and encode run back to
    back.
  - Measured at 3840x2160 on an RX 9070 XT (radeonsi, VCN 5) from a DMA-BUF `XR24` capture,
    `GpuPipeline::encode` from import to encoded frame, median of 240 frames with both paths run
    round robin (`cargo nextest run --release -p rusplay-host --all-features --lib --run-ignored only
    --no-capture handoff_frame_times`): 8-bit AV1 and HEVC take 5.4 to 5.5 ms handed off against
    7.6 to 8.0 ms read back, 10-bit (`P010`) 5.3 to 5.4 ms against 9.6 ms, where the readback also
    pays the CPU shift into `P010`. `handoff_depth_frame_times` runs the 8-bit and the 10-bit
    hand-off of the same 8-bit capture round robin: AV1 5.49 against 5.44 ms, HEVC 5.35 against
    5.28 ms, so a deeper stream costs the hand-off nothing (`auto.md`). GPU clocks swing a whole
    run by up to 2x (one run gave 8-bit AV1 10.9 against 17.1 ms, and an older one 10-bit at
    10.6 ms), so only paths timed in the same run compare. `software_readback_depth_times` times
    the path a software encoder takes up to the encoder (import, convert, read back, repack into
    its `Frame`) at both depths, with an encoder that discards the frame. On the same GPU under
    other load (dev profile) 2160p 10-bit cost 2 to 7 ms more than 8-bit (3.4 against 5.7 ms in
    the quietest run, 52 to 79 ms in the loaded ones); the 1080p runs swung too far to compare.
  - The host's queue runs at the default (medium) global priority, because an unprivileged process
    cannot have more. RADV (Mesa 26.3.3, kernel 7.4, RX 9070 XT) advertises only low and medium
    and fails device creation with `VK_ERROR_NOT_PERMITTED_KHR` for high and realtime on every
    queue family, through both `VK_KHR_global_priority` and the EXT. The kernel decides it:
    amdgpu (`amdgpu_ctx_priority_permit`), i915 and xe all want `CAP_SYS_NICE` above normal
    (amdgpu also lets the DRM master through). NVIDIA is unchecked. So nothing requests it and there is
    no option for it. High itself is unmeasured (`host-gpu-queue-priority` in `docs/PERFORMANCE.md`).
  - What a busy GPU costs, measured with the 4K 8-bit AV1 hand-off paced at 60 Hz beside another
    process that keeps two compute submissions queued on the graphics queue, that load's queue at
    medium (as the host's) and at low in alternating blocks, 540 frames per arm, median / p95 /
    worst in ms:

    | Load | Idle | Load at medium | Load at low |
    |---|---|---|---|
    | 10 ms submissions | 8.45 / 13.49 / 30.22 | 22.19 / 26.10 / 35.86 | 16.20 / 23.77 / 30.02 |
    | 10 ms, second run | 11.50 / 11.76 / 14.26 | 21.89 / 25.20 / 29.31 | 21.89 / 22.12 / 24.63 |
    | 5 ms submissions | 11.67 / 14.10 / 22.05 | 15.59 / 20.28 / 69.95 | 14.10 / 17.78 / 34.31 |

    One step of priority takes 9 to 12% off the p95 and between nothing and 27% off the median, and
    a loaded frame stays well above an idle one. Moving the work to the compute-only queue family is worse:
    a small compute job beside the 10 ms load took 42.6 ms there against 17.4 ms on the graphics queue
    (medians of 240).
  - The encoder is opened on the first frame and reopened when the stream resolution changes
    (a capture resize with `video.resolution` unset); the new encoder starts with a keyframe and
    keeps the last bitrate hint.
- `FrameSource` (`next_frame(timeout)`, and `signal_frames(&Signal)`, false by default, for a
  source that can wake the multi-display wait) is the capture seam: `PipeWireCapture` implements it
  behind the `pipewire` feature, tests feed synthetic frames. `open_portal_capture(config, gpu)`
  opens the portal on the calling thread (`pollster`, restore token as configured) and returns the
  feed;
  without the `pipewire` feature it is `CaptureNotCompiled`.
- `rusplay_audio::AudioInput` (`read_frame(&mut [f32], timeout)`, `overruns`) is the audio capture
  seam, built by an `AudioSourceFactory` (`Arc<dyn Fn(&AudioConfig) -> Result<Box<dyn AudioInput>,
  AudioError>>`), which is called again after every loss, on the opening thread of
  `RecoveringInput`. `HostSession::bind` installs `rusplay_audio::AudioCapture` behind the
  `pipewire` feature and no source without it; `with_audio_source` replaces it and
  `without_audio` removes it. Tests that bind a session under `--all-features` must do one of
  the two, or they open the real PipeWire monitor. `FrameSource::cursor_feed` is the matching
  cursor seam (`PipeWireCapture` forwards its `cursor_feed`); `rusplay_capture::latest` builds a
  feed for tests.
- `MicrophoneOutputFactory` (`Arc<dyn Fn(&AudioConfig) -> Result<Box<dyn AudioOutput>>>`, called
  on the microphone thread with the derived mono config) is the microphone seam.
  `HostSession::bind` installs the virtual-source `AudioPlayback` behind the `pipewire` feature
  and nothing without it; `with_microphone_output` replaces it and `without_microphone` removes
  it. Tests that enable the microphone must replace it or they publish a real PipeWire node.
- Clipboard: `HostSession::with_clipboard(ClipboardOpener)` replaces the default opener (data-control
  with the `input` feature, none without) and `without_clipboard` removes it. `serve_with` opens a
  `ClipboardLink` per session when `input.clipboard` is not `off` (`clipboard::open_link`); the
  link lives in `ControlStage`, which hands received `ControlMessage::Clipboard` chunks to it while
  streaming and calls `service` once per loop pass (so within `IDLE_WAKE`, 20 ms, of a local copy),
  sending through the shared `ControlOutbox` channel and leaving chunks queued when the control
  window is full. A takeover resets the link's engine. `HostStream::clipboard()` is the
  `ClipboardState`; an unavailable backend becomes `HostEvent::ClipboardUnavailable` once per
  session and the session streams on. In `portal.rs`, `open` requests the portal clipboard
  on the shared RemoteDesktop session only when `input.clipboard` is on and
  `probe_data_control` fails, and returns the matching `ClipboardOpener` in `DesktopHost::clipboard`
  for `HostService::start` to install. See `clipboard.md`.
- Input: `HostSession::with_input(Arc<InputFeed>)` turns it on; without a feed the host drops
  `StreamKind::Input` datagrams. `InputFeed::spawn(&NetworkConfig, build)` builds an `InputTarget`
  (`inject(InputEvent)` and `inject_batch`, which defaults to `inject` per event, and
  `service(&mut Vec<PadFeedback>)`) on the dedicated `rusplay-host-injector` thread, tuned first
  from the `NetworkConfig` it is given. The target never leaves that thread, so it need not be
  `Send` (`LibeiInjector` holds non-`Send` callbacks), and tests hand in a recording target with
  no portal involved. Between sessions the thread services the target every 50 ms so the
  compositor's pings are answered, and it ends when the feed drops.
  - **The session's input stage runs on the injector thread itself** (`InputStage` in
    `input.rs`), so an event wakes two host threads, control and the injector, and no reply has to
    travel back. `InputFeed::serve(InputLinks)` queues the session for the thread. The
    `rusplay-host-input` stage thread only waits there for the outcome, which keeps the session's
    stages one uniform list to join; it touches no event and is not tuned. One session is served
    after another.
  - A target that blocks delays only the injector thread: control keeps running because it
    forwards with `try_send` (below). A session whose injector is still blocked 250 to 500 ms
    (`STALLED_INJECTOR_WAIT`, polled) after its stop ends without it, counting one
    `input_failures`. The stage is still on the injector thread then: once the target returns it
    sends no feedback any more (`Shared::stopped`), lifts what was held and moves on to the next
    session.
  - The stage (only with a feed) receives the datagrams the control stage forwards
    once the `Hello` is answered (earlier ones are dropped) over a bounded `sync_channel` of
    `INPUT_QUEUE_DATAGRAMS` (256) filled with `try_send` (a full channel counts
    `input_packets_dropped`, so a stalled compositor never queues input to replay late as a
    burst). Each datagram carries the `ClientLink` epoch it was forwarded under and the stage drops
    one from an earlier epoch (`input_packets_stale`) so a takeover never lets the old client's
    datagrams raise the new sequence. It reads them with `InputPacket::read`
    and `InputSequence::admit` (a fresh sequence per session), decodes each record with
    `InputRecord::decode` and queues the events of a section whole, in order. The queue is
    injected as one `inject_batch` (one result per
    event, each recorded in `HeldInput` only on success) once every datagram that was already
    waiting has been read, so datagrams that piled up behind an injection cost one more
    injection, not one each, and a datagram that arrives alone is injected at once. A section is never
    split: the queue is also flushed at a section boundary once it holds `MAX_BATCH_EVENTS`
    (128, which bounds what one libei flush writes), before a takeover lifts the held input, and
    before a state record, which is then turned into the events
    that bring the host to the client's held state (`HeldInput::reconcile`,
    `input_events_repaired`), injected as a batch too, so a state record always sees the outcome
    of the events before it. A failed injection
    is not recorded as held, so the next snapshot tries again. A malformed datagram or record
    counts in `malformed_datagrams`, a stale one in `input_packets_stale`, and a failed injection
    in `input_failures` without ending the session, since a paused device or a closed compositor
    seat must not take the video down. Every `SERVICE_INTERVAL` (4 ms, from the start of the
    previous one, `ServiceCadence`) it calls `InputTarget::service` and sends each
    `PadFeedback` as a `ControlMessage` (`Rumble`, `Lightbar`, `PlayerLeds`, `TriggerEffect`)
    through the `ControlOutbox`; a full control window drops the message (`rumble_dropped` for
    rumble, `feedback_dropped` for the rest; `rumble_sent` and `feedback_sent` count the sent
    ones), because the client caps every effect length. A datagram wake alone never services:
    `service` reads the compositor's socket and polls every pad while the next datagram waits, and
    a 1 kHz mouse would make it a thousand a second. The receive
    wait ends when the next service is due, and reading waiting datagrams stops there too, so a
    flood cannot starve rumble or the compositor's pings; an overdue service still admits one
    datagram per pass. On
    the way out it releases whatever `HeldInput` says the client still held.
    The portal's `InputTarget::service` always polls both halves, the libei connection and the
    virtual pads' rumble, and returns the first error, so a compositor that dropped EIS never leaves
    a pad's force-feedback upload undrained.
  - `open_desktop(&Config, &Gpu)` (`desktop.rs`) returns a `DesktopHost { feed, input, clipboard,
    input_unavailable, keepalive }`; on Linux it is `portal::open`, described here, and on Windows
    `windows::open` (`platform-windows-host.md`);
    the GPU is needed for the capture's importable modifiers, so the GPU is opened before the portal.
    The capture is always its own ScreenCast session (`open_capture_session`, the portal's screen
    chooser, remembered in the capture restore token), because a RemoteDesktop session's dialog
    is a permission prompt that offers no choice of display. With `input.accept_remote` a second,
    RemoteDesktop session carries the input (`input.md`) and an `InputFeed` over
    `SplitSink<LibeiInjector, VirtualGamepads>`; its restore token is the file
    `input-restore-token` next to the capture one (`RestoreTokenStore::sibling`). A restore token that comes
    back without the requested keyboard, pointer or touch (or whose EIS connection is refused) is
    discarded and the session is started again without it, which is what makes the portal show its
    permission dialog; a token that still grants those devices keeps skipping the dialog. After that
    prompt, if the session grants no keyboard, pointer or touch, or connecting to EIS
    fails because input permission was denied (`InputError::denies_input_permission`: a portal
    `NotAllowed`, or a failure whose text says permission), the capture is kept and `input` stays
    empty. The remote desktop session stays alive for
    the host (`DesktopHost::keepalive`, held by the serve closure) so the clipboard and the injector
    keep it. The absolute pointer maps onto the selected displays: `target_for` (pure, unit tested)
    gives `AbsoluteTarget::Mapping` of the selected stream's `mapping_id`, `Regions` of every
    stream's id for `All`, and `Bounds` when an id is missing; a `TargetHandle` the injector
    follows (`LibeiInjector::follow_target`) is set by a `DisplaySet::follow` listener, so a
    switch moves the pointer's area with no round trip to the injector thread
    (`AbsoluteMapper::new_or_bounds` falls back to the bounds of every region when the compositor's
    regions carry no such id, so the pointer still works but spans all outputs). Either way `input_unavailable` is set when a requested device was not granted,
    and `HostService` emits `InputForwardingDisabled` once before
    the first pairing window. A cancelled dialog or any other portal error still fails the host. A
    build without the `input` feature (or without `pipewire`) fails with `InputNotCompiled`
    (`CaptureNotCompiled`), and `input.accept_remote = false` opens the plain ScreenCast session
    with no feed and does not report input as unavailable. `open_portal_capture` stays for callers
    that want capture only.
- `tests/input_latency.rs` (`#[ignore]`d) measures the input path: 1000 Hz motion from
  `InputHandle::send` through the real client and host over loopback to a recording target on the
  injector thread, printing latency percentiles and the blocking waits of all threads per 1000
  events, once as is and once with a spinning thread on every core. Compare two builds by copying
  their test binaries and running them in turns; the wait count is the figure that stays steady on
  a machine doing other work.
- `src/pipeline/tests.rs` runs `GpuPipeline` up to the encoder input (no encoder) and reads luma
  codes back: a 10-bit PQ capture into a PQ stream keeps its codes and channel order, a PQ
  capture into the default SDR stream lands on the BT.709 code of its luminance, a description
  change mid-stream reconfigures and changing back gives identical codes, and a black/white
  stripe downscale gives the linear-light or the gamma-light average as configured. DMA-BUF tests
  build udmabuf frames: imported `XR24` and `XR30` give the same codes as the same shared-memory
  frames, `XB24` and `BX24` read their channel order, and an unimportable frame requests the
  shared-memory fallback (or fails without one). It skips visibly (`src/hardware.rs`, a failure
  under `RUSPLAY_REQUIRE_HW=1`) without a GPU adapter, and the DMA-BUF tests also without
  `/dev/udmabuf` or the import feature. `src/pipeline/tests/handoff.rs`
  encodes a moving pattern with VAAPI AV1 (8 and 10-bit, at 640x360 and at 402x226, off the coded block grid) once through the
  hand-off and once through the readback, decodes both with rav1d and requires identical samples
  (the hand-off must also have stayed on), checks that a failing encoder turns the hand-off off,
  and holds the ignored 4K timing test; each skips visibly without the backend and format.
- Tests: `src/tests.rs` drives the network side without a GPU, over loopback, against a client
  built from `rusplay-net` primitives (its synthetic source produces nothing until the client has
  received the host's `Hello`, after which the mailbox is open), with a `FakePipeline` behind the internal `serve_with`
  (pairing, reconnect, session takeover with its wrong-proof and `Busy` cases, `Hello` gating, format negotiation with fallback and with no overlap, keyframe repeat and suppression, recovery against a reference and its keyframe fallbacks, bitrate hints, the `BitrateCeiling` after the `Hello` (again for a takeover's new client, 0 under constant quality) and hints held under it, `Goodbye`
  both ways, keepalives, handshake and peer timeouts, the stream format announced before the
  first frame and again with a newer generation after a resize). `src/tests/input.rs` drives the
  input stage over loopback with a recording `InputTarget` on a spawned injector thread (delivery in order, nothing before the
  `Hello`, a snapshot repairing a stuck key, rumble back as control messages, held input released
  when the session ends, failing injections counted, no feed ignores input) and `src/input.rs`
  unit-tests the datagram handling, the batching of datagrams read in one pass (up to a state
  record, the event limit and a takeover), the service cadence (no service on a datagram wake,
  one every interval while idle and while flooded)
  and the injector thread (its nice value, a refused request counted, sessions served in turn, a
  session ending past a stalled target, a panicking target). `src/tests/priority.rs`
  reads the nice value of the capture stage and the injector from inside a source and a target
  and checks that a session adds the feeds' tallies; a refusal is provoked with nice -20 and
  compared with what `ThreadTuning::apply` reports on a probe thread, so the tests hold with or
  without `RLIMIT_NICE` headroom. `src/tests/media.rs` covers the
  audio and cursor stages with synthetic sources (numbering from 0 after the `Hello`, Opus
  decodes, a starved source, one missing at the start, one lost midway, a prompt stop while it is
  missing, a source error no retry can mend, cursor image on the first message, burst coalescing,
  image repeat, the image surviving into the next session). `tests/loopback.rs` streams a
  synthetic moving box (described as sRGB, as capture describes an undescribed surface), a tone and a moving cursor through `GpuPipeline` with SVT-AV1 (readback) and with
  VAAPI AV1 (GPU hand-off) into the real `rusplay_client::ClientSession` (software decode, a test-only
  dev-dependency, configured for H.264 so only the host's `StreamFormat` can make it decode AV1)
  with a capturing `AudioOutput`, and checks the decoded grey in linear light, the tone's
  amplitude and the final cursor position and image. Two (VAAPI) cover the bitrate ceiling end to end: a host configured above the real client ends at the client's bitrate with no hint clamped, and a host configured below it is never raised. The rest cover negotiation end to end:
  SVT-AV1 configured for 4:4:4 falls back to 4:2:0 and the client's description shows it;
  VAAPI HEVC and AV1 with `packed_chroma` on keep single-pixel red and blue columns apart in the VAAPI client, through a live resize, while the option off streams plain 4:2:0; and
  an x265 host against a software client that cannot decode HEVC fails with `NoCommonFormat` on both ends. With the `ffmpeg` feature compiled in, that client decodes HEVC, so the test returns before opening a session. Each skips visibly without a GPU adapter or
  without the encoder backend and format. The assertions hold on a loaded machine: the client's
  decode queue is raised to its maximum so the warm-up cannot overflow it, and "the first
  presented frame is a keyframe" is written as "or it was superseded", since the latest-wins
  slot may drop the opening keyframe. The same holds for `src/tests.rs` on a starved machine: the
  send thread can fall behind and the full queue drops a frame, which forces a keyframe by design,
  so a keyframe after the first is only asserted to be covered by a counted drop. A capture can also
  be superseded, so a test that needs a static screen waits for the source's last picture
  (`TestClient::pump_until_static`) and counts from its frame number, never for a number of frames.
  The loopback
  test also sends a key through the client's `InputHandle` (with a short
  `input.snapshot_interval_ms`) and checks it reaches the host's recording target, that snapshots
  arrive, and that the host releases the key when the stream ends.
