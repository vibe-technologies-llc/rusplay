---
paths:
  - "crates/rusplay-client/src/window/platform/appkit*"
  - "crates/rusplay-client/src/window/platform/appkit/**"
---

# macOS stream window (`window/platform/appkit`)

The macOS side of the `window/platform` seam: the same items as `platform/wayland.rs` (`Surface`,
`Capture`, `CursorObserver`, `Follower`, `attach_capture`, `stop_capture`, `display_image`,
`start_follower`), built on the `objc2` family. gpui hands over
`RawWindowHandle::AppKit { ns_view }`, its own `GPUIView`; any other handle is
`WindowHandleUnsupported`.

## Modules

| File | Holds |
|---|---|
| `appkit.rs` | Module list and re-exports. `platform.rs` compiles it on macOS and in every test build, so the pure modules below are unit tested on Linux CI |
| `appkit/keys.rs` | Pure: `kVK_*` virtual key → evdev table, mouse button numbers, scroll notches, `ModifierKeys` (flags-changed → press/release) |
| `appkit/geometry.rs` | Pure: child frame from top-left logical points, view ↔ top-left points, region hit test, CG global display points |
| `appkit/main_thread.rs` | `MainOnly<T>` and `on_main` |
| `appkit/view.rs` | `StreamView`, the `NSView` subclass (`define_class!`); its module carries the one `disallowed_types` allow, because the macro expands a `std::sync::Once` |
| `appkit/surface.rs` | `Surface` |
| `appkit/capture.rs` | `Capture`, `CursorObserver`, the event monitor, the tick thread |
| `appkit/follow.rs` | `Follower` (uninhabited), `display_image` and `start_follower` (always `None`) |

## Main thread

- AppKit objects are touched only on the main thread. `Surface::attach`, `surface_target` and
  `attach_capture` refuse elsewhere with `NotOnMainThread { call }` (raw-window-metal, which wgpu
  uses to make the Metal surface, would panic off it), and `window.rs` calls all three from the
  app's main thread.
- `MainOnly<T>` holds a main-thread-only value (`Retained<NSView>`, the monitor tokens) inside a
  `Send + Sync` owner and hands it out only against a `MainThreadMarker`. Dropping it off the main
  thread sends the value to the main queue (`dispatch2`, `exec_async`) instead of dropping it in
  place. `dispatch2::MainThreadBound` is not used because its drop runs `exec_sync`, which
  deadlocks when the main thread is joining the dropping thread (the capture tick thread at stop).
- `on_main(&Arc<T>, work)` runs `work` at once on the main thread and otherwise queues it
  asynchronously with a clone of the `Arc`. Nothing off the main thread ever waits for the main
  thread, so the presenter thread never blocks on it.

## Surface

- `StreamView` is a layer-backed child view added as a subview of gpui's view, so it draws above
  gpui's own Metal layer. `hitTest:` returns nil, so every mouse event (and the cursor rects)
  stays with gpui's view, which is where input capture listens; it never becomes first responder.
  `makeBackingLayer` returns a `CAMetalLayer`, so wgpu's Metal backend (raw-window-metal's
  `Layer::from_ns_view`) finds a pre-existing `CAMetalLayer` and presents straight into the
  view's own layer, with no observer sublayer. `wantsUpdateLayer` with an empty `updateLayer`
  keeps AppKit from drawing contents into it, and `isOpaque` is set.
- `set_position(x, y)` takes whole logical points of gpui's view with a top-left origin. The
  frame is computed in `geometry::child_frame` from the parent's `bounds` and `isFlipped`, read
  each time it is applied (gpui's `GPUIView` is not flipped at the pinned revision, but nothing
  assumes it). The autoresizing mask keeps the top-left distance fixed when gpui's view resizes
  (`MaxXMargin` plus the bottom margin: `MinYMargin` unflipped, `MaxYMargin` flipped).
- `set_destination(width, height)` is the logical size: it sets the frame size and the layer's
  `contentsScale` to the window's `backingScaleFactor`; wgpu's `configure` sets the drawable to
  the device size. `viewDidChangeBackingProperties` updates `contentsScale` when the window
  changes screens.
- Mapping mirrors the Wayland subsurface: the view starts hidden, `unmap` hides it, and
  `set_destination` or the next `request_feedback` (called before every present) shows it
  again. `window.rs` only calls `set_destination` when the logical size changes, so the
  present hook is what remaps after an unmap at an unchanged size.
- All placement state (position, size, mapped) lives in one `Mutex<Placement>`; every change
  queues `Views::place`, which applies the latest whole state, so the order in which the
  main-thread `set_position` and the presenter-thread `set_destination`/`unmap` land does not
  matter. The frame and the swapchain size are not changed atomically: for at most one frame
  after a resize the layer may scale the drawable to the old frame.
- There is no presentation feedback (`has_presentation_feedback` is false, `take_feedback` is
  empty, `dispatch` is a no-op), so `video.present_pacing` submits on arrival. Dropping the
  surface removes the view from gpui's view on the main thread.
- `display_image` and `start_follower` are `None`: EDR/HDR output description and display
  following are a later roadmap item, so the window composes for the configured target.

## Capture

- An `NSEvent` local monitor (key down/up, flags changed, left/right/other mouse buttons and
  drags, mouse moved, scroll wheel) feeds `CaptureCore`; a `rusplay-appkit-input` thread runs
  `on_thread_start` first and then `CaptureCore::advance` every 10 ms (pending auto switch, Esc
  hold and tap). Both share the core behind a `parking_lot::Mutex`; `Shared::run` takes the sink
  lock before releasing the core lock, so events reach the sink in the order the core produced
  them, whichever thread produced them. The sink therefore runs under that lock, and usually on
  the app's main thread, so on macOS it only queues the events and wakes the client's input stage
  to send them (`InputHandle::leave_to_stage`, `client.md`), where Wayland and Windows send from the
  capture thread.
- Only events whose `window` is gpui's window, while that window is key, are looked at. A
  `NSWindowDidResignKeyNotification` observer is `focus_lost` (release, held modifier state
  forgotten). While engaged (before or after the event) the monitor returns nil, so gpui never
  sees the events that went to the host; while released they pass through.
- Keys: `keyCode` through `keys::evdev_key` (layout independent, like the Wayland raw codes).
  Auto-repeat key downs are dropped: the host repeats. Modifiers arrive as `flagsChanged` with
  the modifier's key code; `ModifierKeys` derives press and release from the device-dependent
  flag bits (left/right Shift, Control, Option, Command), falls back to toggling when an event
  carries no device bits, and is cleared on focus loss. Command is `KEY_LEFTMETA`/`RIGHTMETA`,
  Option is Alt, the Function key is ignored. Caps Lock reports a `flagsChanged` only when the
  lock toggles, so it is forwarded as a press and release, and its lock bit goes to
  `CaptureCore::set_locks` after it; macOS has no Num Lock, so `num` is always off (keypad Clear
  maps to `KEY_NUMLOCK` as a key).
- Buttons: `buttonNumber` 0 to 4 are `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`, `BTN_SIDE`,
  `BTN_EXTRA`; higher numbers are ignored. A press while released engages only inside the
  `StreamRegion`; outside it the click goes to gpui (the header and its buttons keep working).
- Positions: `locationInWindow` converted to gpui's view and then to top-left logical points,
  the space the app's `StreamRegion` is in. Relative motion is `deltaX`/`deltaY`, which macOS
  reports after its pointer acceleration (there is no unaccelerated delta in `NSEvent`).
- Scroll: `scrollingDeltaX/Y`, in lines without precise deltas (one line is one notch) and in
  points with them (`POINTS_PER_NOTCH`, 10, matching the Wayland continuous divisor). The sign is
  taken in the device direction (`isDirectionInvertedFromDevice` undoes natural scrolling) and
  flipped to positive down and right.
- Pointer and cursor follow the core in `Shared::sync_pointer`, on the main thread, after every
  monitored event and after every engage, release, mode command and committed auto switch:
  engaged hides the cursor (`NSCursor::hide`, balanced by one `unhide`), and
  `wants_pointer_lock` dissociates it (`CGAssociateMouseAndMouseCursorPosition(false)`), first
  warping it (`CGWarpMouseCursorPosition`) to the centre of the stream region when it is outside
  it, so clicks keep landing on gpui's window. Release and stop restore both.
- Commands (`release`, `set_pointer_mode`, `cycle_pointer_mode`) are applied to the core
  directly from the calling thread, and the pointer sync is queued on the main thread.
  `CursorObserver` holds the core alone and records the host cursor for the next tick.
- `stop_capture` removes the monitor and the observer, stops and joins the tick thread
  (`InputCapturePanicked` if it panicked), releases everything held and restores the cursor.
- Not captured: Cmd+Tab, Mission Control and other system shortcuts never reach an app without
  an accessibility-gated `CGEventTap` (roadmap `client-macos-shortcut-hold`); touch is out of
  scope; `input.inhibit_shortcuts` has no effect.

## Dependencies

`objc2` 0.6, `objc2-foundation`, `objc2-app-kit`, `objc2-quartz-core`, `objc2-core-graphics`
0.3, `block2` 0.6 and `dispatch2` 0.3, the same lines gpui and wgpu already lock, so no
duplicate appears. They are macOS-only optional dependencies of `rusplay-client`, switched on by
its `window` feature, with `default-features = false` and only the framework classes used. They
bind system frameworks; nothing is built from C.

## Untested

Nothing here has run on a Mac: only the pure modules are unit tested, and the rest is checked by
clippy for `aarch64-apple-darwin`. Unverified assumptions to check on hardware: that the local
monitor sees the mouse-moved events gpui's tracking area generates (and with the cursor
dissociated); that the first click on an inactive window, which is not key yet, only activates
it and does not engage; the ISO keyboards where macOS swaps `kVK_ISO_Section` and
`kVK_ANSI_Grave`; that the hidden cursor stays hidden outside the window in absolute mode until
release; the one-frame stretch on resize.
