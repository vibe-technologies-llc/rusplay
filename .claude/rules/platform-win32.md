---
paths:
  - "crates/rusplay-client/src/window/platform/win32*"
---

# Windows stream window and input capture

`window/platform/win32.rs` is the Windows side of the platform seam in `window/platform.rs`
(`Capture`, `CursorObserver`, `Follower`, `Surface`, `attach_capture`, `display_image`,
`start_follower`, `stop_capture`), built on `windows-sys` behind the `window` feature. The
behaviour it mirrors is the Wayland one in `client.md` ("Window") and `input.md` ("Client
capture"); this file records only what differs on Windows and why.

## Modules

| File | Role |
|---|---|
| `win32.rs` | Re-exports, `attach_capture`/`stop_capture`, `display_image` (the colour description of the monitor the child window is on, `display::window_display`) and `start_follower` |
| `win32/follow.rs` | `Follower`, the `rusplay-client-output` thread that follows the window's monitor and its advanced colour state |
| `win32/handle.rs` | `Window` (an `HWND` that is `Send + Sync`: window handles are process-wide identifiers), DPI scale, client rectangle and cursor queries, class and message registration, `Win32Call` errors |
| `win32/surface.rs` | `ChildSurface`, the child window the swapchain presents into |
| `win32/subclass.rs` | `AppSubclass` on gpui's window: cursor hiding and lock state |
| `win32/capture.rs` | `Capture`, the commands and the capture thread's start-up |
| `win32/worker.rs` | The capture thread: message-only window, Raw Input, focus, pointer lock |
| `win32/hook.rs` | The `WH_KEYBOARD_LL` hook and the thread-local that reaches the worker from it |
| `win32_mapping.rs` | Pure and unit tested on every OS (`#[cfg(any(windows, test))]`, declared in `platform.rs` so the Linux CI runs it): scan code to evdev table, the `KeyDecoder`, the system-shortcut rule, mouse button and wheel mapping, DPI and rectangle arithmetic |

## Surface

- `attach` takes `RawWindowHandle::Win32` (anything else is `WindowHandleUnsupported`) and creates
  a child of gpui's `HWND` on the calling thread, which is gpui's UI thread and pumps its
  messages: class `rusplay-stream-surface` (no background brush, no cursor, `WM_ERASEBKGND`
  answered as erased), `WS_CHILD | WS_VISIBLE | WS_DISABLED | WS_CLIPSIBLINGS`,
  `WS_EX_NOPARENTNOTIFY`, at 0,0 with no size until the first draw.
- Mouse input passes through to gpui because the child is disabled: the system's hit testing
  skips disabled child windows (as `WindowFromPoint` documents), so clicks, moves and
  `WM_SETCURSOR` go to the parent, which is what the Wayland subsurface's empty input region
  does. The class also answers `WM_NCHITTEST` with `HTTRANSPARENT`, which only matters if the
  window is ever enabled.
- `surface_target` is a `RawHandle` with the child `HWND`, the module `HINSTANCE` and a Windows
  display handle; wgpu presents there with DX12 (or Vulkan, whichever adapter `adapter::choose`
  takes).
- `set_position` and `set_destination` take whole logical pixels of the parent and convert with
  `GetDpiForWindow(parent) / 96`, rounding like `WindowLayout::letterbox`, so the window's device
  size equals `layout.pixels` and the swapchain maps 1:1. Every `SetWindowPos` carries
  `SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS` and visibility changes
  use `ShowWindowAsync`: the presenter thread resizes a window owned by the UI thread, and the
  UI thread may be blocked joining the presenter (`StreamWindow::stop`), so a synchronous
  cross-thread call could deadlock. Asynchronous requests are posted to the owner thread in order.
- Mapping follows the Wayland semantics of `window.rs`: `unmap` hides the window
  (`SW_HIDE`), and the next draw shows it again through whichever of `set_destination`
  (`SWP_SHOWWINDOW`) or `request_feedback` (`SW_SHOWNA`) runs first, both before the present.
  The previous picture can be seen for the moment between the show and the present.
- No presentation feedback: `has_presentation_feedback` is `false` and `take_feedback` is empty,
  so pacing submits on arrival. `dispatch` has nothing to do.
- Drop destroys the window on its owner thread; from any other thread it posts `WM_CLOSE`, whose
  default handling destroys it there (`DestroyWindow` refuses windows of other threads).

## Capture

- `attach_capture` runs on gpui's UI thread (it must: the subclass below can only be installed
  by the window's thread, so another thread gets `WindowSubclass`). It spawns
  `rusplay-win32-input`, which runs `on_thread_start` first like `spawn_capture`, creates a
  message-only window (`HWND_MESSAGE`, class `rusplay-input-sink`) and registers Raw Input for
  the generic-desktop mouse and keyboard with `RIDEV_INPUTSINK`. `attach` waits until that
  succeeded; a setup failure comes back as its error, a thread that died before reporting as
  `StagePanicked`/`StageNotReady` with `Stage::Input`, a failed spawn as `SpawnStage`.
- Raw Input is per process and per device class: registering moves the class to this window, and
  stopping removes it (`RIDEV_REMOVE`). gpui does not use Raw Input; it keeps its legacy mouse and
  keyboard messages because `RIDEV_NOLEGACY` is not set.
- The thread waits in `MsgWaitForMultipleObjectsEx` (`QS_ALLINPUT`, `MWMO_INPUTAVAILABLE`) for at
  most the 10 ms tick, drains its queue, applies commands, ticks the core (`set_locks`, then
  `advance`: auto pointer switch and the Esc hold) and then `sync`s the OS state. Events collect in
  `Worker::captured` and go to the sink as one slice after the queue is drained, at the end of the
  pass and at the end of a hook call (`Worker::deliver`); the sink sends them from this thread
  (`InputHandle::send_all`, `client.md`). Commands
  (`Release`, `SetMode`, `CycleMode`, `HostCursor`) and `CursorObserver::observe` go over a
  channel exactly like `HostCursorObserver`.
- Input counts only while gpui's top-level window (`GetAncestor(GA_ROOT)`) is the foreground
  window. Losing the foreground is `focus_lost`, checked on every Raw Input message, every tick
  and every sync.
- Keys come from `RAWKEYBOARD.MakeCode` and `Flags` through `KeyDecoder`: `RI_KEY_E0` selects the
  extended table, `E1 1D` is Pause and the `45` that follows it is dropped (the keyboard sends
  Pause as `E1 1D 45`, make and break together), the fake shifts (`E0 2A`, `E0 36`) around
  PrintScreen and the navigation keys map to nothing, `E0 46` (Ctrl+Break) is `KEY_PAUSE`, and both
  `E0 37` and `54` (Alt+PrintScreen) are `KEY_SYSRQ`, Linux's PrintScreen. Plain set-1 codes
  `01` to `53` equal their evdev codes. The flag constants are asserted equal to the SDK's at
  compile time on Windows.
- Mouse: `RI_MOUSE_*_DOWN/UP` become `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`, `BTN_SIDE` (button 4,
  back) and `BTN_EXTRA` (button 5, forward); `RI_MOUSE_WHEEL` and `RI_MOUSE_HWHEEL` give
  `usButtonData / 120` notches, the vertical one negated so positive is down and right as in
  `input.md`. Relative motion is `lLastX/lLastY` when `MOUSE_MOVE_ABSOLUTE` is clear
  (unaccelerated device counts, like `dx_unaccel`); absolute devices give no deltas. The
  absolute position is `GetCursorPos`, `ScreenToClient` on gpui's window and division by the DPI
  scale, so it is in the same logical pixels as the `StreamRegion`, sent only when it changed.
- The cursor counts as over the app when the window under it (`WindowFromPoint`) has gpui's root
  and it is inside the client rectangle. Released, only a press over the picture rectangle
  engages (the press is swallowed by the core as on Wayland); engaged, presses count while over
  the app or locked, releases always, and wheels while over the app or locked.
- Pointer lock follows `wants_pointer_lock` (and the foreground) in `sync`: `ClipCursor` to the
  picture rectangle on screen (the client rectangle while no region is set), re-applied whenever
  it moves or `GetClipCursor` shows the system dropped it, and the cursor is put back in the
  rectangle's centre with `SetCursorPos` after relative motion, so it never rests on an edge and
  stays over gpui's window. Raw Input deltas do not stop at screen edges anyway; the centring keeps
  clicks on the window. While locked no cursor queries are made per mouse message.
- Cursor hiding: gpui answers `WM_SETCURSOR` itself and has no hidden style the capture can
  select, so `AppSubclass` subclasses gpui's `HWND` with `SetWindowSubclass` (comctl32 v6, which a
  gpui app already needs for gpui's own `TaskDialogIndirect`) and answers `WM_SETCURSOR` for
  `HTCLIENT` with `SetCursor(NULL)` while the shared `CursorGate` says hidden (engaged and
  foreground). The capture thread cannot change another thread's cursor, so a change of the gate
  posts a registered refresh message; the subclass then sends gpui's window a `WM_SETCURSOR` for
  `HTCLIENT` when the cursor is over it, which either hides the cursor or lets gpui put its own
  back. Classic `GWLP_WNDPROC` subclassing was rejected because it cannot be undone safely when
  another subclass sits above it.
- The subclass is removed by a registered detach message (sent from `stop`, normally on the UI
  thread, so it runs at once) or on `WM_NCDESTROY`, whichever comes first; each removes it with
  `RemoveWindowSubclass` and only then frees the gate's reference it held.
- Lock state: `GetKeyState` is per thread and only current on a thread that reads keyboard
  messages, which the capture thread never does. The subclass reads Caps and Num Lock on gpui's
  thread on every key message, focus and activation and on each refresh, and stores them in the
  gate; every tick and every engage pass them to `CaptureCore::set_locks`, which forwards only
  changes while engaged.
- Shortcut inhibition: while engaged, in the foreground, with `input.keyboard` and
  `input.inhibit_shortcuts`, a `WH_KEYBOARD_LL` hook is installed on the capture thread (removed on
  release, focus loss and stop; if installing fails it is not retried until the next engage). It
  swallows the Windows keys, Alt+Tab, Alt+Esc, Ctrl+Esc, Alt+F4 and Alt+Space
  (`system_shortcut`), and the releases of whatever it swallowed. Alt+F4 and Alt+Space are on the
  list because the default window procedure would close gpui's window or open its system menu.
  A swallowed key produces no Raw Input, so the hook feeds it to the core itself; first it drains
  the `WM_INPUT` messages already queued, which are older, so Alt reaches the host before the Tab
  of an Alt+Tab. Everything else passes on and arrives through Raw Input. The hook reaches the
  worker through a thread-local `Rc<RefCell<Worker>>` with `try_borrow_mut`, because hooks run
  inside the thread's own message retrieval; no hook or subclass change is made from inside the
  hook, `sync` does them after the queue is drained.
- `stop_capture` sets the stop flag, joins the thread (which releases everything held through
  `CaptureCore::release`, unhooks, unclips, unhides and removes the Raw Input registration and
  its window) and then detaches the subclass; it returns the thread's error. Touch input is not
  captured on Windows.

## Known limits and what is untested

- Nothing here has run on Windows: it is checked by `cargo clippy --target
  x86_64-pc-windows-msvc` and the `win32_mapping` unit tests only. Unverified on hardware: Raw
  Input on a message-only window with `RIDEV_INPUTSINK`, that hook-swallowed keys produce no
  Raw Input, the Pause and PrintScreen sequences as Raw Input reports them, the DX12 swapchain on
  a disabled child window, and cursor hiding through the subclass.
- gpui (at the pinned rev) presents through DirectComposition with
  `CreateTargetForHwnd(hwnd, topmost = true)`, so its own content is composed above child
  windows. The app therefore sets `GPUI_DISABLE_DIRECT_COMPOSITION=1` at start unless the
  environment already names it (`rusplay-app` `main.rs`), so gpui presents a flip-model swapchain
  to its `HWND` and the DWM composes the child above it. Whether that holds on a real machine has
  not been checked; a user value of `0` brings the occlusion back.
- The swapchain presents with no feedback, so `latency` and `smooth` pacing degrade to
  submit-on-arrival.
- The display is queried and followed (`color.output.query_display`, on by default):
  `display_image` reads the monitor the child `HWND` is on (`MonitorFromWindow`, nearest) through
  DXGI, which makes the window `Display::Managed` (`color.md`). The follower thread re-reads it
  every 250 ms (`MonitorFromWindow` and `IDXGIOutput6::GetDesc1` on a fresh factory, so a moved
  window, a toggled HDR switch or a changed SDR brightness all show up) and publishes a
  `DisplayImage` only when it differs; the presenter swaps the swapchain through `OutputChoice` as
  on Wayland. Polling, rather than `WM_DISPLAYCHANGE` on the subclassed window, keeps the follower
  off the app's window procedure and also sees SDR white level changes, which send no message.
  `stop` drops its channel and joins it. Unverified on hardware.
