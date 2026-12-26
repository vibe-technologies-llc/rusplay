use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use rusplay_config::{ChordModifiers, HotkeyKey, InputConfig, PointerMode, ReleaseChord};

use crate::{InputEvent, LockState, MAX_TOUCHES, TouchEvent};

const KEY_ESC: u32 = 1;
const KEY_LEFT_CTRL: u32 = 29;
const KEY_LEFT_SHIFT: u32 = 42;
const KEY_RIGHT_SHIFT: u32 = 54;
const KEY_LEFT_ALT: u32 = 56;
const KEY_RIGHT_CTRL: u32 = 97;
const KEY_RIGHT_ALT: u32 = 100;

const PENDING_ACTION_LIMIT: usize = 8;

const CTRL: [u32; 2] = [KEY_LEFT_CTRL, KEY_RIGHT_CTRL];
const SHIFT: [u32; 2] = [KEY_LEFT_SHIFT, KEY_RIGHT_SHIFT];
const ALT: [u32; 2] = [KEY_LEFT_ALT, KEY_RIGHT_ALT];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamRegion {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl StreamRegion {
    fn normalise(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (x, y) = self.fraction(x, y)?;

        Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
    }

    fn normalise_inside(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (x, y) = self.fraction(x, y)?;

        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
    }

    fn fraction(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.width <= 0.0 || self.height <= 0.0 {
            return None;
        }

        Some(((x - self.x) / self.width, (y - self.y) / self.height))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkeys {
    pub chord: ChordModifiers,
    pub fullscreen: u32,
    pub stats: u32,
    pub disconnect: u32,
    pub pointer_mode: u32,
    pub next_display: u32,
}

impl From<&InputConfig> for Hotkeys {
    fn from(config: &InputConfig) -> Self {
        Self {
            chord: config.hotkey_chord.modifiers(),
            fullscreen: keycode(config.hotkey_fullscreen),
            stats: keycode(config.hotkey_stats),
            disconnect: keycode(config.hotkey_disconnect),
            pointer_mode: keycode(config.hotkey_pointer_mode),
            next_display: keycode(config.hotkey_next_display),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientAction {
    ToggleFullscreen,
    ExitFullscreen,
    ToggleStats,
    Disconnect,
    NextDisplay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hotkey {
    Client(ClientAction),
    CyclePointerMode,
}

const fn keycode(key: HotkeyKey) -> u32 {
    match key {
        HotkeyKey::A => 30,
        HotkeyKey::B => 48,
        HotkeyKey::C => 46,
        HotkeyKey::D => 32,
        HotkeyKey::E => 18,
        HotkeyKey::F => 33,
        HotkeyKey::G => 34,
        HotkeyKey::H => 35,
        HotkeyKey::I => 23,
        HotkeyKey::J => 36,
        HotkeyKey::K => 37,
        HotkeyKey::L => 38,
        HotkeyKey::M => 50,
        HotkeyKey::N => 49,
        HotkeyKey::O => 24,
        HotkeyKey::P => 25,
        HotkeyKey::Q => 16,
        HotkeyKey::R => 19,
        HotkeyKey::S => 31,
        HotkeyKey::T => 20,
        HotkeyKey::U => 22,
        HotkeyKey::V => 47,
        HotkeyKey::W => 17,
        HotkeyKey::X => 45,
        HotkeyKey::Y => 21,
        HotkeyKey::Z => 44,
        HotkeyKey::F1 => 59,
        HotkeyKey::F2 => 60,
        HotkeyKey::F3 => 61,
        HotkeyKey::F4 => 62,
        HotkeyKey::F5 => 63,
        HotkeyKey::F6 => 64,
        HotkeyKey::F7 => 65,
        HotkeyKey::F8 => 66,
        HotkeyKey::F9 => 67,
        HotkeyKey::F10 => 68,
        HotkeyKey::F11 => 87,
        HotkeyKey::F12 => 88,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct CaptureOptions {
    pub keyboard: bool,
    pub pointer: bool,
    pub pointer_mode: PointerMode,
    pub sensitivity: f64,
    pub chord: ReleaseChord,
    pub hotkeys: Option<Hotkeys>,
    pub inhibit_shortcuts: bool,
    pub sync_locks: bool,
    pub touch: bool,
    pub auto_delay: Duration,
    pub escape_hold: Option<Duration>,
    pub escape_tap: Duration,
    pub escape_hold_indicator_delay: Duration,
}

impl From<&InputConfig> for CaptureOptions {
    fn from(config: &InputConfig) -> Self {
        Self {
            keyboard: config.keyboard,
            pointer: config.pointer,
            pointer_mode: config.pointer_mode,
            sensitivity: f64::from(config.pointer_sensitivity),
            chord: config.release_chord,
            hotkeys: config.hotkeys.then(|| Hotkeys::from(config)),
            inhibit_shortcuts: config.inhibit_shortcuts,
            sync_locks: config.sync_locks,
            touch: config.touch,
            auto_delay: Duration::from_millis(u64::from(config.pointer_auto_delay_ms)),
            escape_hold: (config.escape_hold_ms != 0)
                .then(|| Duration::from_millis(u64::from(config.escape_hold_ms))),
            escape_tap: Duration::from_millis(u64::from(config.escape_tap_ms)),
            escape_hold_indicator_delay: Duration::from_millis(u64::from(
                config.escape_hold_indicator_delay_ms,
            )),
        }
    }
}

fn touch_event(slot: u8, event: TouchEvent) -> InputEvent {
    InputEvent::Touch { slot, event }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Unchanged,
    Engaged,
    Released,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Advance {
    pub switched: bool,
    pub transition: Transition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivePointer {
    Absolute,
    Relative,
}

#[derive(Clone, Copy, Debug)]
struct PendingSwitch {
    target: ActivePointer,
    since: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldEffect {
    ExitFullscreen,
    ReleaseInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EscapeHold {
    pub since: Instant,
    pub hold: Duration,
    pub effect: HoldEffect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscapeState {
    Free,
    Withheld,
    Tapping { since: Option<Instant> },
    Spent,
}

#[derive(Clone, Debug)]
pub struct CaptureCore {
    options: CaptureOptions,
    mode: PointerMode,
    active: ActivePointer,
    relative_available: bool,
    host_cursor_visible: Option<bool>,
    pending: Option<PendingSwitch>,
    engaged: bool,
    region: Option<StreamRegion>,
    down: BTreeSet<u32>,
    held_keys: BTreeSet<u32>,
    held_buttons: BTreeSet<u32>,
    suppressed_keys: BTreeSet<u32>,
    suppressed_buttons: BTreeSet<u32>,
    actions: Vec<ClientAction>,
    escape_since: Option<Instant>,
    escape: EscapeState,
    locks: Option<LockState>,
    locks_sent: Option<LockState>,
    touches: BTreeMap<i32, u8>,
    suppressed_touches: BTreeSet<i32>,
}

impl CaptureCore {
    pub fn new(options: CaptureOptions) -> Self {
        let active = match options.pointer_mode {
            PointerMode::Relative => ActivePointer::Relative,
            PointerMode::Absolute | PointerMode::Auto => ActivePointer::Absolute,
        };

        Self {
            options,
            mode: options.pointer_mode,
            active,
            relative_available: true,
            host_cursor_visible: None,
            pending: None,
            engaged: false,
            region: None,
            down: BTreeSet::new(),
            held_keys: BTreeSet::new(),
            held_buttons: BTreeSet::new(),
            suppressed_keys: BTreeSet::new(),
            suppressed_buttons: BTreeSet::new(),
            actions: Vec::new(),
            escape_since: None,
            escape: EscapeState::Free,
            locks: None,
            locks_sent: None,
            touches: BTreeMap::new(),
            suppressed_touches: BTreeSet::new(),
        }
    }

    pub fn options(&self) -> CaptureOptions {
        self.options
    }

    pub fn is_engaged(&self) -> bool {
        self.engaged
    }

    pub fn mode(&self) -> PointerMode {
        self.mode
    }

    pub fn active_pointer(&self) -> ActivePointer {
        self.active
    }

    pub fn take_actions(&mut self) -> Vec<ClientAction> {
        std::mem::take(&mut self.actions)
    }

    pub fn wants_pointer_lock(&self) -> bool {
        self.engaged && self.active == ActivePointer::Relative
    }

    pub fn set_region(&mut self, region: Option<StreamRegion>) {
        self.region = region;
    }

    pub fn set_relative_available(&mut self, available: bool) {
        self.relative_available = available;

        if !available && self.active == ActivePointer::Relative {
            self.active = ActivePointer::Absolute;
        }

        if !available && self.mode == PointerMode::Relative {
            self.mode = PointerMode::Absolute;
        }
    }

    pub fn set_mode(&mut self, mode: PointerMode) -> bool {
        if mode == PointerMode::Relative && !self.relative_available {
            return false;
        }

        self.mode = mode;
        self.pending = None;

        match mode {
            PointerMode::Absolute => self.active = ActivePointer::Absolute,
            PointerMode::Relative => self.active = ActivePointer::Relative,

            PointerMode::Auto => {
                if let Some(visible) = self.host_cursor_visible {
                    self.active = self.pointer_for_host_cursor(visible);
                }
            }
        }

        true
    }

    pub fn cycle_mode(&mut self) {
        let next = match (self.mode, self.relative_available) {
            (PointerMode::Absolute, true) => PointerMode::Relative,
            (PointerMode::Absolute, false) | (PointerMode::Relative, _) => PointerMode::Auto,
            (PointerMode::Auto, _) => PointerMode::Absolute,
        };

        self.set_mode(next);
    }

    pub fn observe_host_cursor(&mut self, visible: bool, now: Instant) {
        self.host_cursor_visible = Some(visible);

        if self.mode != PointerMode::Auto {
            return;
        }

        let target = self.pointer_for_host_cursor(visible);
        if target == self.active {
            self.pending = None;
        } else if self.pending.is_none_or(|pending| pending.target != target) {
            self.pending = Some(PendingSwitch { target, since: now });
        }
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(pending) = self.pending else {
            return false;
        };

        if now.saturating_duration_since(pending.since) < self.options.auto_delay {
            return false;
        }

        self.pending = None;
        self.active = pending.target;

        true
    }

    pub fn advance(&mut self, now: Instant, out: &mut Vec<InputEvent>) -> Advance {
        Advance {
            switched: self.tick(now),
            transition: self.hold_escape(now, out),
        }
    }

    pub fn hold_escape(&mut self, now: Instant, out: &mut Vec<InputEvent>) -> Transition {
        self.advance_escape_tap(now, out);

        let Some(hold) = self.options.escape_hold else {
            return Transition::Unchanged;
        };

        if !self.counts_escape_hold() {
            self.escape_since = None;
            return Transition::Unchanged;
        }

        let since = *self.escape_since.get_or_insert(now);

        if now.saturating_duration_since(since) < hold {
            return Transition::Unchanged;
        }

        self.escape_since = None;
        self.escape = EscapeState::Spent;
        self.run(Hotkey::Client(ClientAction::ExitFullscreen));
        self.release(out)
    }

    pub fn escape_hold(&self, now: Instant) -> Option<EscapeHold> {
        let hold = self.options.escape_hold?;
        let since = self.escape_since.filter(|_| self.counts_escape_hold())?;

        let shown =
            now.saturating_duration_since(since) >= self.options.escape_hold_indicator_delay;
        let effect = if self.engaged {
            HoldEffect::ReleaseInput
        } else {
            HoldEffect::ExitFullscreen
        };

        shown.then_some(EscapeHold {
            since,
            hold,
            effect,
        })
    }

    fn counts_escape_hold(&self) -> bool {
        let forwarding_keys = self.engaged && self.options.keyboard;

        self.down.contains(&KEY_ESC)
            && !self.suppressed_keys.contains(&KEY_ESC)
            && self.escape != EscapeState::Spent
            && (self.escape == EscapeState::Withheld || !forwarding_keys)
    }

    fn withholds_escape(&self) -> bool {
        self.options.escape_hold.is_some()
    }

    fn advance_escape_tap(&mut self, now: Instant, out: &mut Vec<InputEvent>) {
        let EscapeState::Tapping { since } = self.escape else {
            return;
        };

        let since = since.unwrap_or(now);
        if now.saturating_duration_since(since) < self.options.escape_tap {
            self.escape = EscapeState::Tapping { since: Some(since) };
        } else {
            self.end_escape_tap(out);
        }
    }

    fn replay_withheld_escape_tap(&mut self, out: &mut Vec<InputEvent>) {
        self.held_keys.insert(KEY_ESC);
        out.push(InputEvent::Key {
            keycode: KEY_ESC,
            pressed: true,
        });

        self.escape = EscapeState::Tapping { since: None };

        if self.options.escape_tap.is_zero() {
            self.end_escape_tap(out);
        }
    }

    fn end_escape_tap(&mut self, out: &mut Vec<InputEvent>) {
        if !matches!(self.escape, EscapeState::Tapping { .. }) {
            return;
        }

        self.escape = EscapeState::Free;

        if self.held_keys.remove(&KEY_ESC) {
            out.push(InputEvent::Key {
                keycode: KEY_ESC,
                pressed: false,
            });
        }
    }

    fn flush_withheld_escape(&mut self, out: &mut Vec<InputEvent>) {
        if self.escape != EscapeState::Withheld {
            return;
        }

        self.escape = EscapeState::Free;
        self.escape_since = None;
        self.held_keys.insert(KEY_ESC);
        out.push(InputEvent::Key {
            keycode: KEY_ESC,
            pressed: true,
        });
    }

    fn pointer_for_host_cursor(&self, visible: bool) -> ActivePointer {
        if visible || !self.relative_available {
            ActivePointer::Absolute
        } else {
            ActivePointer::Relative
        }
    }

    pub fn engage(&mut self) -> Transition {
        if self.engaged {
            return Transition::Unchanged;
        }

        self.engaged = true;
        self.suppressed_keys.clone_from(&self.down);

        Transition::Engaged
    }

    pub fn focus_lost(&mut self, out: &mut Vec<InputEvent>) -> Transition {
        self.down.clear();

        self.release(out)
    }

    pub fn release(&mut self, out: &mut Vec<InputEvent>) -> Transition {
        if !self.engaged {
            return Transition::Unchanged;
        }

        self.engaged = false;

        if matches!(
            self.escape,
            EscapeState::Withheld | EscapeState::Tapping { .. }
        ) {
            self.escape = EscapeState::Free;
        }

        out.extend(
            std::mem::take(&mut self.held_keys)
                .into_iter()
                .map(|keycode| InputEvent::Key {
                    keycode,
                    pressed: false,
                }),
        );
        out.extend(
            std::mem::take(&mut self.held_buttons)
                .into_iter()
                .map(|button| InputEvent::PointerButton {
                    button,
                    pressed: false,
                }),
        );
        out.extend(
            std::mem::take(&mut self.touches)
                .into_values()
                .map(|slot| touch_event(slot, TouchEvent::Up)),
        );
        self.suppressed_keys.clear();
        self.suppressed_buttons.clear();
        self.suppressed_touches.clear();
        self.locks_sent = None;

        Transition::Released
    }

    pub fn set_locks(&mut self, locks: LockState, out: &mut Vec<InputEvent>) {
        self.locks = Some(locks);
        self.publish_locks(out);
    }

    pub fn publish_locks(&mut self, out: &mut Vec<InputEvent>) {
        let forwards = self.engaged && self.options.keyboard && self.options.sync_locks;
        let Some(locks) = self
            .locks
            .filter(|locks| forwards && Some(*locks) != self.locks_sent)
        else {
            return;
        };

        self.locks_sent = Some(locks);
        out.push(InputEvent::Locks(locks));
    }

    pub fn key(&mut self, keycode: u32, pressed: bool, out: &mut Vec<InputEvent>) -> Transition {
        if pressed {
            self.down.insert(keycode);
        } else {
            self.down.remove(&keycode);
        }

        if keycode == KEY_ESC {
            self.escape_since = None;

            if pressed {
                self.end_escape_tap(out);
            }

            if self.escape == EscapeState::Spent {
                self.escape = EscapeState::Free;
            }
        }

        if pressed && self.completes_chord(keycode) {
            return match (self.engaged, self.region) {
                (true, _) => self.release(out),
                (false, Some(_)) => self.engage(),
                (false, None) => Transition::Unchanged,
            };
        }

        if !self.engaged {
            return Transition::Unchanged;
        }

        if pressed && let Some(hotkey) = self.hotkey_for(keycode) {
            self.run(hotkey);

            return Transition::Unchanged;
        }

        if !self.options.keyboard {
            return Transition::Unchanged;
        }

        if keycode == KEY_ESC && self.withholds_escape() {
            if pressed && !self.suppressed_keys.contains(&KEY_ESC) {
                self.escape = EscapeState::Withheld;
                return Transition::Unchanged;
            }

            if !pressed && self.escape == EscapeState::Withheld {
                self.replay_withheld_escape_tap(out);
                return Transition::Unchanged;
            }
        }

        if pressed {
            self.flush_withheld_escape(out);
            self.held_keys.insert(keycode);
            out.push(InputEvent::Key {
                keycode,
                pressed: true,
            });
        } else if !self.suppressed_keys.remove(&keycode) && self.held_keys.remove(&keycode) {
            out.push(InputEvent::Key {
                keycode,
                pressed: false,
            });
        }

        Transition::Unchanged
    }

    pub fn pointer_button_at(
        &mut self,
        (x, y): (f64, f64),
        button: u32,
        pressed: bool,
        out: &mut Vec<InputEvent>,
    ) -> Transition {
        let on_picture = self
            .region
            .is_some_and(|region| region.normalise_inside(x, y).is_some());

        if !self.engaged && !on_picture {
            return Transition::Unchanged;
        }

        self.pointer_button(button, pressed, out)
    }

    pub fn pointer_button(
        &mut self,
        button: u32,
        pressed: bool,
        out: &mut Vec<InputEvent>,
    ) -> Transition {
        if !self.engaged {
            if !pressed {
                return Transition::Unchanged;
            }

            self.engage();
            self.suppressed_buttons.insert(button);

            return Transition::Engaged;
        }

        if !self.options.pointer {
            return Transition::Unchanged;
        }

        if pressed {
            self.flush_withheld_escape(out);
            self.held_buttons.insert(button);
            out.push(InputEvent::PointerButton {
                button,
                pressed: true,
            });
        } else if !self.suppressed_buttons.remove(&button) && self.held_buttons.remove(&button) {
            out.push(InputEvent::PointerButton {
                button,
                pressed: false,
            });
        }

        Transition::Unchanged
    }

    pub fn pointer_motion(&mut self, dx: f64, dy: f64, out: &mut Vec<InputEvent>) {
        if !self.forwards_pointer(ActivePointer::Relative) || !dx.is_finite() || !dy.is_finite() {
            return;
        }

        out.push(InputEvent::PointerMotion {
            dx: dx * self.options.sensitivity,
            dy: dy * self.options.sensitivity,
        });
    }

    pub fn pointer_position(&mut self, x: f64, y: f64, out: &mut Vec<InputEvent>) {
        if !self.forwards_pointer(ActivePointer::Absolute) || !x.is_finite() || !y.is_finite() {
            return;
        }

        if let Some((x, y)) = self.region.and_then(|region| region.normalise(x, y)) {
            out.push(InputEvent::PointerAbsolute { x, y });
        }
    }

    pub fn scroll(&mut self, dx: f64, dy: f64, out: &mut Vec<InputEvent>) {
        if !self.engaged || !self.options.pointer || !dx.is_finite() || !dy.is_finite() {
            return;
        }

        out.push(InputEvent::Scroll { dx, dy });
    }

    pub fn touch_down(&mut self, id: i32, x: f64, y: f64, out: &mut Vec<InputEvent>) {
        if !self.options.touch || self.touches.contains_key(&id) {
            return;
        }

        let inside = self
            .region
            .and_then(|region| region.normalise_inside(x, y))
            .filter(|_| x.is_finite() && y.is_finite());
        let slot = self.free_touch_slot();

        match (self.engaged, inside, slot) {
            (true, Some((x, y)), Some(slot)) => {
                self.touches.insert(id, slot);
                out.push(touch_event(slot, TouchEvent::Down { x, y }));
            }

            _ => {
                self.suppressed_touches.insert(id);
            }
        }
    }

    pub fn touch_motion(&mut self, id: i32, x: f64, y: f64, out: &mut Vec<InputEvent>) {
        let Some(slot) = self.touches.get(&id).copied() else {
            return;
        };

        if !x.is_finite() || !y.is_finite() {
            return;
        }

        if let Some((x, y)) = self.region.and_then(|region| region.normalise(x, y)) {
            out.push(touch_event(slot, TouchEvent::Motion { x, y }));
        }
    }

    pub fn touch_up(&mut self, id: i32, out: &mut Vec<InputEvent>) {
        self.suppressed_touches.remove(&id);

        if let Some(slot) = self.touches.remove(&id) {
            out.push(touch_event(slot, TouchEvent::Up));
        }
    }

    pub fn touch_cancel(&mut self, out: &mut Vec<InputEvent>) {
        self.suppressed_touches.clear();
        out.extend(
            std::mem::take(&mut self.touches)
                .into_values()
                .map(|slot| touch_event(slot, TouchEvent::Cancel)),
        );
    }

    fn free_touch_slot(&self) -> Option<u8> {
        (0u8..)
            .take(MAX_TOUCHES)
            .find(|slot| !self.touches.values().any(|taken| taken == slot))
    }

    fn forwards_pointer(&self, pointer: ActivePointer) -> bool {
        self.engaged && self.options.pointer && self.active == pointer
    }

    fn hotkey_for(&self, keycode: u32) -> Option<Hotkey> {
        let hotkeys = self.options.hotkeys?;

        if !self.holds(hotkeys.chord) {
            return None;
        }

        match keycode {
            key if key == hotkeys.fullscreen => {
                Some(Hotkey::Client(ClientAction::ToggleFullscreen))
            }

            key if key == hotkeys.stats => Some(Hotkey::Client(ClientAction::ToggleStats)),
            key if key == hotkeys.disconnect => Some(Hotkey::Client(ClientAction::Disconnect)),
            key if key == hotkeys.pointer_mode => Some(Hotkey::CyclePointerMode),
            key if key == hotkeys.next_display => Some(Hotkey::Client(ClientAction::NextDisplay)),
            _ => None,
        }
    }

    fn run(&mut self, hotkey: Hotkey) {
        match hotkey {
            Hotkey::Client(action) => {
                if self.actions.len() < PENDING_ACTION_LIMIT {
                    self.actions.push(action);
                }
            }

            Hotkey::CyclePointerMode => self.cycle_mode(),
        }
    }

    fn holds(&self, modifiers: ChordModifiers) -> bool {
        let groups = [
            (modifiers.ctrl, CTRL),
            (modifiers.shift, SHIFT),
            (modifiers.alt, ALT),
        ];

        groups
            .iter()
            .filter(|(required, _)| *required)
            .all(|(_, keys)| keys.iter().any(|key| self.down.contains(key)))
    }

    fn completes_chord(&self, keycode: u32) -> bool {
        let modifiers = self.options.chord.modifiers();
        let completing = [
            (modifiers.ctrl, CTRL),
            (modifiers.shift, SHIFT),
            (modifiers.alt, ALT),
        ]
        .iter()
        .any(|(required, keys)| *required && keys.contains(&keycode));

        completing && self.holds(modifiers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: u32 = 30;
    const KEY_S: u32 = 31;
    const KEY_D: u32 = 32;
    const KEY_F: u32 = 33;
    const KEY_P: u32 = 25;
    const KEY_N: u32 = 49;
    const BTN_LEFT: u32 = 0x110;

    fn options() -> CaptureOptions {
        CaptureOptions {
            keyboard: true,
            pointer: true,
            pointer_mode: PointerMode::Relative,
            sensitivity: 2.0,
            chord: ReleaseChord::CtrlAlt,
            hotkeys: None,
            inhibit_shortcuts: true,
            sync_locks: true,
            touch: true,
            auto_delay: Duration::from_millis(100),
            escape_hold: Some(Duration::from_millis(1000)),
            escape_tap: Duration::from_millis(50),
            escape_hold_indicator_delay: Duration::from_millis(250),
        }
    }

    fn engaged(options: CaptureOptions) -> CaptureCore {
        let mut core = CaptureCore::new(options);

        core.engage();
        core
    }

    fn key(keycode: u32, pressed: bool) -> InputEvent {
        InputEvent::Key { keycode, pressed }
    }

    #[test]
    fn nothing_is_forwarded_until_engaged() {
        let mut core = CaptureCore::new(options());
        let mut out = Vec::new();

        core.key(KEY_A, true, &mut out);
        core.pointer_motion(1.0, 1.0, &mut out);
        core.scroll(0.0, 1.0, &mut out);

        assert_eq!(out, Vec::new());
    }

    #[test]
    fn clicking_engages_and_swallows_the_click() {
        let mut core = CaptureCore::new(options());
        let mut out = Vec::new();

        let press = core.pointer_button(BTN_LEFT, true, &mut out);
        let release = core.pointer_button(BTN_LEFT, false, &mut out);

        core.pointer_motion(1.0, -1.0, &mut out);

        assert_eq!(press, Transition::Engaged);
        assert_eq!(release, Transition::Unchanged);
        assert!(core.is_engaged());
        assert_eq!(out, vec![InputEvent::PointerMotion { dx: 2.0, dy: -2.0 }]);
    }

    #[test]
    fn keys_and_buttons_are_forwarded_while_engaged() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.key(KEY_A, true, &mut out);
        core.key(KEY_A, false, &mut out);
        core.pointer_button(BTN_LEFT, true, &mut out);
        core.pointer_button(BTN_LEFT, false, &mut out);
        core.scroll(0.0, 1.5, &mut out);

        assert_eq!(
            out,
            vec![
                key(KEY_A, true),
                key(KEY_A, false),
                InputEvent::PointerButton {
                    button: BTN_LEFT,
                    pressed: true
                },
                InputEvent::PointerButton {
                    button: BTN_LEFT,
                    pressed: false
                },
                InputEvent::Scroll { dx: 0.0, dy: 1.5 },
            ]
        );
    }

    #[test]
    fn the_chord_releases_and_lets_go_of_everything_held() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.key(KEY_A, true, &mut out);
        core.key(KEY_LEFT_CTRL, true, &mut out);
        core.pointer_button(BTN_LEFT, true, &mut out);
        out.clear();

        let transition = core.key(KEY_LEFT_ALT, true, &mut out);

        assert_eq!(transition, Transition::Released);
        assert!(!core.is_engaged());
        assert_eq!(
            out,
            vec![
                key(KEY_LEFT_CTRL, false),
                key(KEY_A, false),
                InputEvent::PointerButton {
                    button: BTN_LEFT,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn keys_released_while_unfocused_do_not_linger_in_the_down_set() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.key(KEY_LEFT_ALT, true, &mut out);
        core.focus_lost(&mut out);
        out.clear();

        core.engage();
        core.key(KEY_LEFT_ALT, true, &mut out);
        core.key(KEY_LEFT_ALT, false, &mut out);

        assert_eq!(out, vec![key(KEY_LEFT_ALT, true), key(KEY_LEFT_ALT, false)]);
    }

    #[test]
    fn losing_focus_releases_everything_held_and_forgets_the_down_keys() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.key(KEY_A, true, &mut out);
        out.clear();

        let transition = core.focus_lost(&mut out);

        assert_eq!(transition, Transition::Released);
        assert_eq!(out, vec![key(KEY_A, false)]);
        assert!(core.down.is_empty());
    }

    fn locked(caps: bool, num: bool) -> LockState {
        LockState { caps, num }
    }

    #[test]
    fn lock_state_is_published_on_engage_and_on_change_but_not_while_released() {
        let mut core = CaptureCore::new(options());
        let mut out = Vec::new();

        core.set_locks(locked(true, false), &mut out);

        assert_eq!(out, Vec::new());

        core.engage();
        core.publish_locks(&mut out);
        core.publish_locks(&mut out);
        core.set_locks(locked(true, false), &mut out);
        core.set_locks(locked(true, true), &mut out);

        assert_eq!(
            out,
            vec![
                InputEvent::Locks(locked(true, false)),
                InputEvent::Locks(locked(true, true)),
            ]
        );
    }

    #[test]
    fn lock_state_is_published_again_after_a_release_and_re_engage() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.set_locks(locked(false, true), &mut out);
        core.release(&mut out);
        out.clear();

        core.engage();
        core.publish_locks(&mut out);

        assert_eq!(out, vec![InputEvent::Locks(locked(false, true))]);
    }

    #[test]
    fn lock_state_stays_home_when_syncing_or_the_keyboard_is_off() {
        let mut out = Vec::new();

        for options in [
            CaptureOptions {
                sync_locks: false,
                ..options()
            },
            CaptureOptions {
                keyboard: false,
                ..options()
            },
        ] {
            let mut core = engaged(options);

            core.set_locks(locked(true, true), &mut out);
        }

        assert_eq!(out, Vec::new());
    }

    fn with_region(options: CaptureOptions) -> CaptureCore {
        let mut core = CaptureCore::new(options);

        core.set_region(Some(StreamRegion {
            x: 100.0,
            y: 50.0,
            width: 200.0,
            height: 100.0,
        }));

        core
    }

    fn touch(slot: u8, event: TouchEvent) -> InputEvent {
        InputEvent::Touch { slot, event }
    }

    #[test]
    fn a_click_engages_only_on_the_picture() {
        let mut core = with_region(options());
        let mut out = Vec::new();

        let beside = core.pointer_button_at((10.0, 10.0), BTN_LEFT, true, &mut out);
        let on_picture = core.pointer_button_at((150.0, 100.0), BTN_LEFT, true, &mut out);

        assert_eq!(beside, Transition::Unchanged);
        assert_eq!(on_picture, Transition::Engaged);
        assert_eq!(out, Vec::new());
    }

    #[test]
    fn neither_a_click_nor_the_chord_engages_while_the_picture_is_hidden() {
        let mut core = with_region(options());
        let mut out = Vec::new();

        core.set_region(None);

        let click = core.pointer_button_at((150.0, 100.0), BTN_LEFT, true, &mut out);

        core.key(KEY_LEFT_CTRL, true, &mut out);

        let chord = core.key(KEY_LEFT_ALT, true, &mut out);

        assert_eq!(click, Transition::Unchanged);
        assert_eq!(chord, Transition::Unchanged);
        assert!(!core.is_engaged());
        assert_eq!(out, Vec::new());
    }

    #[test]
    fn an_engaged_button_is_forwarded_wherever_the_pointer_is() {
        let mut core = with_region(options());
        let mut out = Vec::new();

        core.engage();
        core.pointer_button_at((10.0, 10.0), BTN_LEFT, true, &mut out);

        assert_eq!(
            out,
            vec![InputEvent::PointerButton {
                button: BTN_LEFT,
                pressed: true,
            }]
        );
    }

    #[test]
    fn touching_never_engages_and_nothing_is_forwarded_while_released() {
        let mut core = with_region(options());
        let mut out = Vec::new();

        core.touch_down(1, 150.0, 100.0, &mut out);
        core.touch_motion(1, 160.0, 100.0, &mut out);
        core.touch_up(1, &mut out);

        assert!(!core.is_engaged());
        assert_eq!(out, Vec::new());
    }

    #[test]
    fn touches_map_to_the_lowest_free_slot_and_normalise_through_the_region() {
        let mut core = with_region(options());

        core.engage();

        let mut out = Vec::new();

        core.touch_down(40, 200.0, 100.0, &mut out);
        core.touch_down(41, 100.0, 50.0, &mut out);
        core.touch_motion(40, 300.0, 400.0, &mut out);
        core.touch_up(40, &mut out);
        core.touch_down(42, 300.0, 150.0, &mut out);

        assert_eq!(
            out,
            vec![
                touch(0, TouchEvent::Down { x: 0.5, y: 0.5 }),
                touch(1, TouchEvent::Down { x: 0.0, y: 0.0 }),
                touch(0, TouchEvent::Motion { x: 1.0, y: 1.0 }),
                touch(0, TouchEvent::Up),
                touch(0, TouchEvent::Down { x: 1.0, y: 1.0 }),
            ]
        );
    }

    #[test]
    fn touches_that_began_before_engaging_or_outside_the_picture_stay_swallowed() {
        let mut core = with_region(options());
        let mut out = Vec::new();

        core.touch_down(1, 150.0, 100.0, &mut out);
        core.engage();

        core.touch_motion(1, 160.0, 100.0, &mut out);
        core.touch_down(2, 10.0, 10.0, &mut out);
        core.touch_motion(2, 150.0, 100.0, &mut out);
        core.touch_up(1, &mut out);
        core.touch_up(2, &mut out);
        core.touch_down(1, 150.0, 100.0, &mut out);

        assert_eq!(out, vec![touch(0, TouchEvent::Down { x: 0.25, y: 0.5 })]);
    }

    #[test]
    fn releasing_lifts_held_touches_after_keys_and_buttons() {
        let mut core = with_region(options());

        core.engage();

        let mut out = Vec::new();

        core.key(KEY_A, true, &mut out);
        core.touch_down(7, 150.0, 100.0, &mut out);
        out.clear();

        core.release(&mut out);

        assert_eq!(out, vec![key(KEY_A, false), touch(0, TouchEvent::Up)]);
    }

    #[test]
    fn a_cancel_cancels_every_held_touch() {
        let mut core = with_region(options());

        core.engage();

        let mut out = Vec::new();

        core.touch_down(7, 150.0, 100.0, &mut out);
        core.touch_down(8, 160.0, 100.0, &mut out);
        out.clear();

        core.touch_cancel(&mut out);
        core.touch_up(7, &mut out);

        assert_eq!(
            out,
            vec![touch(0, TouchEvent::Cancel), touch(1, TouchEvent::Cancel)]
        );
    }

    #[test]
    fn touch_is_ignored_when_switched_off_or_out_of_slots() {
        let mut off = with_region(CaptureOptions {
            touch: false,
            ..options()
        });

        off.engage();

        let mut crowded = with_region(options());

        crowded.engage();

        let mut out = Vec::new();

        off.touch_down(1, 150.0, 100.0, &mut out);

        assert_eq!(out, Vec::new());

        for id in 0..20 {
            crowded.touch_down(id, 150.0, 100.0, &mut out);
        }

        assert_eq!(out.len(), MAX_TOUCHES);
    }

    #[test]
    fn the_chord_completes_with_either_side_in_any_order() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.key(KEY_RIGHT_ALT, true, &mut out);

        let transition = core.key(KEY_RIGHT_CTRL, true, &mut out);

        assert_eq!(transition, Transition::Released);
    }

    #[test]
    fn a_partial_chord_does_not_release() {
        let mut core = engaged(CaptureOptions {
            chord: ReleaseChord::CtrlAltShift,
            ..options()
        });
        let mut out = Vec::new();

        core.key(KEY_LEFT_CTRL, true, &mut out);

        let transition = core.key(KEY_LEFT_ALT, true, &mut out);

        assert_eq!(transition, Transition::Unchanged);
        assert!(core.is_engaged());
    }

    #[test]
    fn a_non_modifier_key_never_completes_the_chord() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.key(KEY_LEFT_CTRL, true, &mut out);
        core.key(KEY_LEFT_ALT, true, &mut out);
        core.release(&mut out);
        out.clear();

        let transition = core.key(KEY_A, true, &mut out);

        assert_eq!(transition, Transition::Unchanged);
        assert_eq!(out, Vec::new());
    }

    #[test]
    fn the_chord_engages_again_and_swallows_the_keys_still_held() {
        let mut core = with_region(options());
        let mut out = Vec::new();

        core.engage();
        core.key(KEY_LEFT_CTRL, true, &mut out);
        core.key(KEY_LEFT_ALT, true, &mut out);
        core.key(KEY_LEFT_CTRL, false, &mut out);
        core.key(KEY_LEFT_ALT, false, &mut out);
        out.clear();

        core.key(KEY_LEFT_CTRL, true, &mut out);

        let transition = core.key(KEY_LEFT_ALT, true, &mut out);

        core.key(KEY_LEFT_ALT, false, &mut out);
        core.key(KEY_LEFT_CTRL, false, &mut out);
        core.key(KEY_A, true, &mut out);

        assert_eq!(transition, Transition::Engaged);
        assert_eq!(out, vec![key(KEY_A, true)]);
    }

    #[test]
    fn absolute_mode_maps_the_pointer_into_the_stream_region() {
        let mut core = engaged(CaptureOptions {
            pointer_mode: PointerMode::Absolute,
            ..options()
        });

        core.set_region(Some(StreamRegion {
            x: 100.0,
            y: 50.0,
            width: 200.0,
            height: 100.0,
        }));

        let mut out = Vec::new();

        core.pointer_position(200.0, 100.0, &mut out);
        core.pointer_position(0.0, 400.0, &mut out);
        core.pointer_motion(5.0, 5.0, &mut out);

        assert_eq!(
            out,
            vec![
                InputEvent::PointerAbsolute { x: 0.5, y: 0.5 },
                InputEvent::PointerAbsolute { x: 0.0, y: 1.0 },
            ]
        );
    }

    #[test]
    fn absolute_motion_needs_a_usable_region() {
        let mut core = engaged(CaptureOptions {
            pointer_mode: PointerMode::Absolute,
            ..options()
        });
        let mut out = Vec::new();

        core.pointer_position(1.0, 1.0, &mut out);
        core.set_region(Some(StreamRegion {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 10.0,
        }));
        core.pointer_position(1.0, 1.0, &mut out);

        assert_eq!(out, Vec::new());
    }

    #[test]
    fn disabled_devices_are_not_forwarded() {
        let mut core = engaged(CaptureOptions {
            keyboard: false,
            pointer: false,
            ..options()
        });
        let mut out = Vec::new();

        core.key(KEY_A, true, &mut out);
        core.pointer_button(BTN_LEFT, true, &mut out);
        core.pointer_motion(1.0, 1.0, &mut out);
        core.scroll(1.0, 1.0, &mut out);

        assert_eq!(out, Vec::new());
    }

    #[test]
    fn non_finite_motion_is_dropped() {
        let mut core = engaged(options());
        let mut out = Vec::new();

        core.pointer_motion(f64::NAN, 1.0, &mut out);
        core.scroll(0.0, f64::INFINITY, &mut out);

        assert_eq!(out, Vec::new());
    }

    #[test]
    fn options_follow_the_config() {
        let config = InputConfig {
            pointer_sensitivity: 1.5,
            pointer_mode: PointerMode::Absolute,
            ..InputConfig::default()
        };

        let options = CaptureOptions::from(&config);

        assert_eq!(
            options,
            CaptureOptions {
                keyboard: true,
                pointer: true,
                pointer_mode: PointerMode::Absolute,
                sensitivity: 1.5,
                chord: ReleaseChord::CtrlAltShift,
                hotkeys: Some(Hotkeys::from(&config)),
                sync_locks: true,
                touch: true,
                inhibit_shortcuts: true,
                auto_delay: Duration::from_millis(250),
                escape_hold: Some(Duration::from_secs(1)),
                escape_tap: Duration::from_millis(50),
                escape_hold_indicator_delay: Duration::from_millis(250),
            }
        );
    }

    #[test]
    fn hotkeys_are_absent_when_the_config_turns_them_off() {
        let config = InputConfig {
            hotkeys: false,
            ..InputConfig::default()
        };

        assert_eq!(CaptureOptions::from(&config).hotkeys, None);
    }

    #[test]
    fn the_default_hotkeys_map_to_evdev_codes() {
        let hotkeys = Hotkeys::from(&InputConfig::default());

        assert_eq!(hotkeys.fullscreen, KEY_F);
        assert_eq!(hotkeys.stats, KEY_S);
        assert_eq!(hotkeys.disconnect, KEY_D);
        assert_eq!(hotkeys.pointer_mode, KEY_P);
        assert_eq!(hotkeys.next_display, KEY_N);
        assert_eq!(keycode(HotkeyKey::F11), 87);
        assert_eq!(keycode(HotkeyKey::A), KEY_A);
    }

    fn hotkey_options() -> CaptureOptions {
        CaptureOptions {
            chord: ReleaseChord::CtrlShift,
            hotkeys: Some(Hotkeys::from(&InputConfig::default())),
            ..options()
        }
    }

    fn hotkey_core() -> CaptureCore {
        engaged(hotkey_options())
    }

    #[test]
    fn a_hotkey_queues_its_action_and_never_reaches_the_host() {
        let mut core = hotkey_core();
        let mut out = Vec::new();

        core.key(KEY_LEFT_CTRL, true, &mut out);
        core.key(KEY_LEFT_ALT, true, &mut out);
        out.clear();

        core.key(KEY_F, true, &mut out);
        core.key(KEY_F, false, &mut out);
        core.key(KEY_S, true, &mut out);
        core.key(KEY_D, true, &mut out);
        core.key(KEY_N, true, &mut out);

        assert_eq!(out, Vec::new());
        assert_eq!(
            core.take_actions(),
            vec![
                ClientAction::ToggleFullscreen,
                ClientAction::ToggleStats,
                ClientAction::Disconnect,
                ClientAction::NextDisplay,
            ]
        );
        assert_eq!(core.take_actions(), Vec::new());
        assert!(core.is_engaged());
    }

    #[test]
    fn the_pointer_hotkey_cycles_the_mode_inside_the_core() {
        let mut core = hotkey_core();
        let mut out = Vec::new();

        core.key(KEY_RIGHT_CTRL, true, &mut out);
        core.key(KEY_RIGHT_ALT, true, &mut out);

        core.key(KEY_P, true, &mut out);

        assert_eq!(core.mode(), PointerMode::Auto);
        assert_eq!(core.take_actions(), Vec::new());
    }

    #[test]
    fn without_the_whole_chord_the_key_is_forwarded() {
        let mut core = hotkey_core();
        let mut out = Vec::new();

        core.key(KEY_F, true, &mut out);
        core.key(KEY_F, false, &mut out);
        core.key(KEY_LEFT_CTRL, true, &mut out);
        out.clear();
        core.key(KEY_S, true, &mut out);

        assert_eq!(out, vec![key(KEY_S, true)]);
        assert_eq!(core.take_actions(), Vec::new());
    }

    #[test]
    fn hotkeys_do_nothing_while_released_or_when_turned_off() {
        let mut released = CaptureCore::new(hotkey_options());
        let mut off = engaged(CaptureOptions {
            hotkeys: None,
            ..hotkey_options()
        });
        let mut out = Vec::new();

        for core in [&mut released, &mut off] {
            core.key(KEY_LEFT_CTRL, true, &mut out);
            core.key(KEY_LEFT_ALT, true, &mut out);
            core.key(KEY_F, true, &mut out);
        }

        assert_eq!(released.take_actions(), Vec::new());
        assert_eq!(off.take_actions(), Vec::new());
        assert!(out.contains(&key(KEY_F, true)));
    }

    #[test]
    fn hotkeys_work_while_keyboard_forwarding_is_off() {
        let mut core = engaged(CaptureOptions {
            keyboard: false,
            ..hotkey_options()
        });
        let mut out = Vec::new();

        core.key(KEY_LEFT_CTRL, true, &mut out);
        core.key(KEY_LEFT_ALT, true, &mut out);
        core.key(KEY_S, true, &mut out);

        assert_eq!(core.take_actions(), vec![ClientAction::ToggleStats]);
        assert_eq!(out, Vec::new());
    }

    #[test]
    fn unanswered_actions_stop_queueing_at_the_limit() {
        let mut core = hotkey_core();
        let mut out = Vec::new();

        core.key(KEY_LEFT_CTRL, true, &mut out);
        core.key(KEY_LEFT_ALT, true, &mut out);

        for _ in 0..PENDING_ACTION_LIMIT * 2 {
            core.key(KEY_S, true, &mut out);
            core.key(KEY_S, false, &mut out);
        }

        assert_eq!(core.take_actions().len(), PENDING_ACTION_LIMIT);
    }

    fn auto_core() -> CaptureCore {
        engaged(CaptureOptions {
            pointer_mode: PointerMode::Auto,
            ..options()
        })
    }

    fn forwarded_after_motion_and_position(core: &mut CaptureCore) -> Vec<InputEvent> {
        let mut out = Vec::new();

        core.pointer_motion(1.0, 1.0, &mut out);
        core.pointer_position(10.0, 10.0, &mut out);

        out
    }

    #[test]
    fn auto_starts_absolute_and_waits_out_the_delay_before_switching() {
        let mut core = auto_core();

        core.set_region(Some(StreamRegion {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        }));

        let start = Instant::now();

        core.observe_host_cursor(false, start);

        let early = core.tick(start + Duration::from_millis(99));
        let early_pointer = core.active_pointer();
        let switched = core.tick(start + Duration::from_millis(100));

        assert_eq!(core.mode(), PointerMode::Auto);
        assert!(!early);
        assert_eq!(early_pointer, ActivePointer::Absolute);
        assert!(switched);
        assert_eq!(core.active_pointer(), ActivePointer::Relative);
        assert_eq!(
            forwarded_after_motion_and_position(&mut core),
            vec![InputEvent::PointerMotion { dx: 2.0, dy: 2.0 }]
        );
    }

    #[test]
    fn a_flicker_shorter_than_the_delay_never_switches() {
        let mut core = auto_core();
        let start = Instant::now();

        core.observe_host_cursor(false, start);
        core.observe_host_cursor(true, start + Duration::from_millis(40));

        let switched = core.tick(start + Duration::from_millis(500));

        assert!(!switched);
        assert_eq!(core.active_pointer(), ActivePointer::Absolute);
    }

    #[test]
    fn repeated_observations_keep_the_first_deadline() {
        let mut core = auto_core();
        let start = Instant::now();

        core.observe_host_cursor(false, start);
        core.observe_host_cursor(false, start + Duration::from_millis(80));

        let switched = core.tick(start + Duration::from_millis(100));

        assert!(switched);
        assert_eq!(core.active_pointer(), ActivePointer::Relative);
    }

    #[test]
    fn a_manual_mode_overrides_auto_and_ignores_the_host_cursor() {
        let mut core = auto_core();
        let start = Instant::now();

        core.set_mode(PointerMode::Absolute);
        core.observe_host_cursor(false, start);

        let switched = core.tick(start + Duration::from_secs(5));

        assert!(!switched);
        assert_eq!(core.mode(), PointerMode::Absolute);
        assert_eq!(core.active_pointer(), ActivePointer::Absolute);
    }

    #[test]
    fn returning_to_auto_adopts_the_last_host_cursor_at_once() {
        let mut core = engaged(options());

        core.observe_host_cursor(true, Instant::now());

        core.set_mode(PointerMode::Auto);

        assert_eq!(core.active_pointer(), ActivePointer::Absolute);
    }

    #[test]
    fn cycling_walks_absolute_relative_auto() {
        let mut core = engaged(CaptureOptions {
            pointer_mode: PointerMode::Absolute,
            ..options()
        });
        let mut seen = Vec::new();

        for _ in 0..4 {
            core.cycle_mode();
            seen.push((core.mode(), core.active_pointer()));
        }

        assert_eq!(
            seen,
            vec![
                (PointerMode::Relative, ActivePointer::Relative),
                (PointerMode::Auto, ActivePointer::Relative),
                (PointerMode::Absolute, ActivePointer::Absolute),
                (PointerMode::Relative, ActivePointer::Relative),
            ]
        );
    }

    #[test]
    fn cycling_skips_relative_when_it_is_unavailable() {
        let mut core = engaged(CaptureOptions {
            pointer_mode: PointerMode::Absolute,
            ..options()
        });

        core.set_relative_available(false);

        let mut seen = Vec::new();

        for _ in 0..3 {
            core.cycle_mode();
            seen.push(core.mode());
        }

        assert_eq!(
            seen,
            vec![PointerMode::Auto, PointerMode::Absolute, PointerMode::Auto]
        );
    }

    #[test]
    fn without_relative_globals_relative_is_refused_and_auto_stays_absolute() {
        let mut core = auto_core();

        core.set_relative_available(false);

        let start = Instant::now();

        let accepted = core.set_mode(PointerMode::Relative);

        core.observe_host_cursor(false, start);

        let switched = core.tick(start + Duration::from_secs(5));

        assert!(!accepted);
        assert!(!switched);
        assert_eq!(core.active_pointer(), ActivePointer::Absolute);
    }

    #[test]
    fn the_pointer_lock_is_wanted_only_while_engaged_and_relative() {
        let mut core = CaptureCore::new(options());
        let mut out = Vec::new();
        let idle = core.wants_pointer_lock();

        core.engage();

        let relative = core.wants_pointer_lock();

        core.set_mode(PointerMode::Absolute);

        let absolute = core.wants_pointer_lock();

        core.set_mode(PointerMode::Relative);
        core.release(&mut out);

        let released = core.wants_pointer_lock();

        assert!(!idle);
        assert!(relative);
        assert!(!absolute);
        assert!(!released);
    }

    #[test]
    fn a_tapped_escape_reaches_the_host_held_for_the_tap_length() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);

        let early = core.hold_escape(start, &mut out);

        core.key(KEY_ESC, false, &mut out);

        let on_release = out.clone();

        core.hold_escape(start + Duration::from_millis(100), &mut out);
        core.hold_escape(start + Duration::from_millis(149), &mut out);

        let within_tap = out.clone();
        let after = core.hold_escape(start + Duration::from_millis(150), &mut out);

        core.hold_escape(start + Duration::from_secs(5), &mut out);

        assert_eq!(
            (early, after),
            (Transition::Unchanged, Transition::Unchanged)
        );
        assert_eq!(on_release, vec![key(KEY_ESC, true)]);
        assert_eq!(within_tap, vec![key(KEY_ESC, true)]);
        assert_eq!(out, vec![key(KEY_ESC, true), key(KEY_ESC, false)]);
        assert!(core.is_engaged());
        assert_eq!(core.take_actions(), Vec::new());
    }

    #[test]
    fn a_zero_tap_length_sends_the_tapped_escape_at_once() {
        let mut core = engaged(CaptureOptions {
            escape_tap: Duration::ZERO,
            ..options()
        });
        let mut out = Vec::new();

        core.key(KEY_ESC, true, &mut out);
        core.key(KEY_ESC, false, &mut out);

        assert_eq!(out, vec![key(KEY_ESC, true), key(KEY_ESC, false)]);
    }

    #[test]
    fn pressing_escape_during_a_replayed_tap_ends_it_first() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.key(KEY_ESC, false, &mut out);
        core.hold_escape(start, &mut out);
        core.key(KEY_ESC, true, &mut out);

        let second_press = out.clone();

        core.key(KEY_ESC, false, &mut out);
        core.hold_escape(start + Duration::from_millis(10), &mut out);
        core.hold_escape(start + Duration::from_millis(60), &mut out);

        assert_eq!(second_press, vec![key(KEY_ESC, true), key(KEY_ESC, false)]);
        assert_eq!(
            out,
            vec![
                key(KEY_ESC, true),
                key(KEY_ESC, false),
                key(KEY_ESC, true),
                key(KEY_ESC, false)
            ]
        );
    }

    #[test]
    fn releasing_input_during_a_replayed_tap_lifts_escape_once() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.key(KEY_ESC, false, &mut out);
        core.hold_escape(start, &mut out);

        let transition = core.focus_lost(&mut out);

        core.hold_escape(start + Duration::from_secs(1), &mut out);

        assert_eq!(transition, Transition::Released);
        assert_eq!(out, vec![key(KEY_ESC, true), key(KEY_ESC, false)]);
    }

    #[test]
    fn holding_escape_releases_input_and_leaves_fullscreen_without_reaching_the_host() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);

        let short = core.hold_escape(start + Duration::from_millis(999), &mut out);
        let held = core.hold_escape(start + Duration::from_millis(1000), &mut out);
        let again = core.hold_escape(start + Duration::from_millis(3000), &mut out);

        core.key(KEY_ESC, false, &mut out);

        assert_eq!(short, Transition::Unchanged);
        assert_eq!(held, Transition::Released);
        assert_eq!(again, Transition::Unchanged);
        assert!(!core.is_engaged());
        assert_eq!(out, Vec::new());
        assert_eq!(core.take_actions(), vec![ClientAction::ExitFullscreen]);
    }

    #[test]
    fn the_periodic_advance_releases_a_held_escape_and_leaves_fullscreen() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);

        let first = core.advance(start, &mut out);
        let short = core.advance(start + Duration::from_millis(999), &mut out);
        let held = core.advance(start + Duration::from_millis(1000), &mut out);
        let after = core.advance(start + Duration::from_millis(1100), &mut out);

        assert_eq!(first.transition, Transition::Unchanged);
        assert_eq!(short.transition, Transition::Unchanged);
        assert_eq!(held.transition, Transition::Released);
        assert_eq!(after.transition, Transition::Unchanged);
        assert!(!core.is_engaged());
        assert_eq!(out, Vec::new());
        assert_eq!(core.take_actions(), vec![ClientAction::ExitFullscreen]);
    }

    #[test]
    fn the_periodic_advance_leaves_fullscreen_on_a_hold_while_released() {
        let mut core = CaptureCore::new(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.advance(start, &mut out);

        let held = core.advance(start + Duration::from_millis(1000), &mut out);

        assert_eq!(held.transition, Transition::Unchanged);
        assert_eq!(out, Vec::new());
        assert_eq!(core.take_actions(), vec![ClientAction::ExitFullscreen]);
    }

    #[test]
    fn holding_escape_while_released_leaves_fullscreen() {
        let mut core = CaptureCore::new(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);

        let held = core.hold_escape(start + Duration::from_millis(1000), &mut out);

        assert_eq!(held, Transition::Unchanged);
        assert_eq!(out, Vec::new());
        assert_eq!(core.take_actions(), vec![ClientAction::ExitFullscreen]);
    }

    #[test]
    fn another_key_during_a_withheld_escape_sends_it_and_cancels_the_hold() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);
        core.key(KEY_LEFT_SHIFT, true, &mut out);

        let held = core.hold_escape(start + Duration::from_secs(5), &mut out);

        core.key(KEY_ESC, false, &mut out);

        assert_eq!(held, Transition::Unchanged);
        assert!(core.is_engaged());
        assert_eq!(
            out,
            vec![
                key(KEY_ESC, true),
                key(KEY_LEFT_SHIFT, true),
                key(KEY_ESC, false)
            ]
        );
        assert_eq!(core.take_actions(), Vec::new());
    }

    #[test]
    fn pressing_escape_again_restarts_the_hold() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);
        core.key(KEY_ESC, false, &mut out);
        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start + Duration::from_millis(600), &mut out);

        let restarted = core.hold_escape(start + Duration::from_millis(1200), &mut out);
        let held = core.hold_escape(start + Duration::from_millis(1600), &mut out);

        assert_eq!(restarted, Transition::Unchanged);
        assert_eq!(held, Transition::Released);
    }

    #[test]
    fn an_escape_held_since_before_engaging_or_a_disabled_hold_never_leaves() {
        let mut out = Vec::new();
        let start = Instant::now();
        let mut early = CaptureCore::new(options());
        let mut off = engaged(CaptureOptions {
            escape_hold: None,
            ..options()
        });

        early.key(KEY_ESC, true, &mut out);
        early.engage();
        early.hold_escape(start, &mut out);

        let held_early = early.hold_escape(start + Duration::from_secs(5), &mut out);

        off.key(KEY_ESC, true, &mut out);
        off.hold_escape(start, &mut out);

        let held_off = off.hold_escape(start + Duration::from_secs(5), &mut out);

        assert_eq!(held_early, Transition::Unchanged);
        assert_eq!(held_off, Transition::Unchanged);
        assert!(early.is_engaged() && off.is_engaged());
    }

    #[test]
    fn the_escape_hold_follows_the_config() {
        let default = CaptureOptions::from(&InputConfig::default());
        let off = CaptureOptions::from(&InputConfig {
            escape_hold_ms: 0,
            ..InputConfig::default()
        });

        assert_eq!(default.escape_hold, Some(Duration::from_secs(1)));
        assert_eq!(default.escape_tap, Duration::from_millis(50));
        assert_eq!(off.escape_hold, None);
        assert_eq!(
            default.escape_hold_indicator_delay,
            Duration::from_millis(250)
        );
    }

    #[test]
    fn the_hold_indicator_shows_only_once_the_delay_has_passed() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);

        let before_tick = core.escape_hold(start + Duration::from_millis(500));

        core.hold_escape(start, &mut out);

        let early = core.escape_hold(start + Duration::from_millis(249));
        let shown = core.escape_hold(start + Duration::from_millis(250));

        assert_eq!(before_tick, None);
        assert_eq!(early, None);
        assert_eq!(
            shown,
            Some(EscapeHold {
                since: start,
                hold: Duration::from_secs(1),
                effect: HoldEffect::ReleaseInput,
            })
        );
    }

    #[test]
    fn a_tapped_escape_never_shows_the_hold_indicator() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);

        let while_down = core.escape_hold(start + Duration::from_millis(100));

        core.key(KEY_ESC, false, &mut out);
        core.hold_escape(start + Duration::from_millis(100), &mut out);

        let after_release = core.escape_hold(start + Duration::from_millis(400));

        assert_eq!(while_down, None);
        assert_eq!(after_release, None);
        assert_eq!(out, vec![key(KEY_ESC, true)]);
    }

    #[test]
    fn the_hold_indicator_is_gone_once_the_hold_is_spent() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);

        let counting = core.escape_hold(start + Duration::from_millis(900));

        core.hold_escape(start + Duration::from_millis(1000), &mut out);

        let spent = core.escape_hold(start + Duration::from_millis(1000));
        let later = core.escape_hold(start + Duration::from_secs(5));

        assert!(counting.is_some());
        assert_eq!(spent, None);
        assert_eq!(later, None);
    }

    #[test]
    fn another_key_flushing_the_withheld_escape_hides_the_hold_indicator() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);

        let counting = core.escape_hold(start + Duration::from_millis(300));

        core.key(KEY_A, true, &mut out);

        let flushed = core.escape_hold(start + Duration::from_millis(300));

        core.hold_escape(start + Duration::from_millis(400), &mut out);

        let after_tick = core.escape_hold(start + Duration::from_millis(800));

        assert!(counting.is_some());
        assert_eq!(flushed, None);
        assert_eq!(after_tick, None);
    }

    #[test]
    fn releasing_escape_hides_the_hold_indicator() {
        let mut core = engaged(options());
        let mut out = Vec::new();
        let start = Instant::now();

        core.key(KEY_ESC, true, &mut out);
        core.hold_escape(start, &mut out);

        let counting = core.escape_hold(start + Duration::from_millis(600));

        core.key(KEY_ESC, false, &mut out);

        let released = core.escape_hold(start + Duration::from_millis(600));

        assert!(counting.is_some());
        assert_eq!(released, None);
    }

    #[test]
    fn a_hold_while_released_only_leaves_fullscreen_and_a_disabled_hold_shows_nothing() {
        let mut out = Vec::new();
        let start = Instant::now();
        let mut released = CaptureCore::new(options());
        let mut off = engaged(CaptureOptions {
            escape_hold: None,
            ..options()
        });

        released.key(KEY_ESC, true, &mut out);
        released.hold_escape(start, &mut out);
        off.key(KEY_ESC, true, &mut out);
        off.hold_escape(start, &mut out);

        let effect = released
            .escape_hold(start + Duration::from_millis(500))
            .map(|hold| hold.effect);
        let disabled = off.escape_hold(start + Duration::from_millis(500));

        assert_eq!(effect, Some(HoldEffect::ExitFullscreen));
        assert_eq!(disabled, None);
    }
}
