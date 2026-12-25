---
paths:
  - "crates/rusplay-app/**"
---

# Desktop app visual design

The app is meant to read like an instrument (OBS, a DAW, a grading tool), not like a SaaS
template: flat neutral graphite surfaces, one accent used sparingly, hairlines instead of shadows, state
written as words, and numbers that hold still.

- **Palette** (`theme.rs`, one function per role, never a literal colour in a view): `canvas`
  (page), `chrome` (sidebar, stream bar, footer, details panel), `surface` (panels), `raised`
  (hover, selected rows and segments, secondary buttons), `inset` (inputs, tracks), `rule` and
  `rule_strong` (hairlines, control borders), `text`, `text_muted`, `text_faint`. The neutrals are
  near-neutral graphite with only a faint cool cast, never warm or yellow. Status colours are `live`, `warning` and `danger`.
- **One accent, blue** (`accent`, `accent_hover`, with `accent_ink` as the text on it). It
  marks only the primary action, a selection bar, a toggle that is on, focus, the caret and an
  override. `accent_quiet` is the fill of a chosen option button and the base of the text
  selection colour. Selected rows use `raised` with the 2px accent `selection_bar`, not a tinted
  fill.
- **No gradients, glows or card shadows.** Panels are `surface` with a 1px `rule` border and an
  8px radius; controls have a 6px radius. Only what floats casts a shadow: the window
  (`window_shadow`), the dropdown list and the notice toast (`floating_shadow`).
- **No logo tile, avatars or taglines.** The sidebar's top strip shows the wordmark. Navigation
  rows are `nav_row`; the settings sections are underline tabs.
- **One font everywhere**: `theme::FONT_FAMILY` ("Rusplay UI") is Inter in three static weights
  (400, 500, 600), built by `cargo xtask app-fonts` into `rusplay-app/assets/fonts` and loaded by
  `theme::load_fonts` before the first window. Static, because gpui's Linux text system ignores the
  weight of a variable font, so medium and semibold drew as regular; bundled, so the app does not
  depend on what is installed. The subset covers Latin, Greek and Cyrillic, and other scripts fall
  back to system fonts. A new symbol in the UI must be in `APP_UNICODES` (`xtask/src/fonts.rs`).
- **One column per page**, left aligned, at most `CONTENT_WIDTH` wide (`page_column`), so a wide
  window never stretches a label away from its value. In a settings or override row the label and
  its note are on the left and the control ends at the right edge.
- **Sentence case everywhere.** Group headings are `group_heading` (muted, semibold, no rule) and
  never uppercase. The stream overlay follows it too (`Hold Esc to exit fullscreen`, `ms`, `Hz`,
  `dB`); acronyms such as `FPS`, `E2E` and `VRR` stay capitals.
- **State is a word, not a pill.** `state_text(label, Tone)` is coloured text; `status_dot` is a
  plain 6px dot used only beside the state in a page or stream heading. At most one state word
  per row.
- **Headings carry an action, not a subtitle.** `panel_heading(title, action)` puts a button or a
  count on the right. A line under a heading is there only when it says something the controls
  do not.
- **Empty states are one left-aligned muted line**, not a centred box.
- **Numbers use tabular figures** (`.font_features(theme::tabular())`) wherever they update or
  line up. Units come from the shared helpers in `stats.rs`: `millis_text` (ms), `fps_text`,
  `rate_text` (/s) and `bitrate_text` (Mbit/s), one decimal. Editable bitrates and sizes use
  `units.rs` instead (`bitrate_input_text`, `bytes_input_text`), which is exact rather than
  rounded, so a value survives being shown and saved.
- **Layouts do not jump as data arrives.** The connection details panel always shows the same
  sections and rows (`stream/readout.rs`); a value not known yet is a faint `waiting`, and once
  rates exist a missing presentation feedback says `no feedback`. Non-zero loss, decode-error
  and underrun rates are `warning`.
- **Meters are neutral.** Sparklines are fixed-size strips of bars in `meter`, the newest bar in
  `text_muted`, over a `rule` baseline; the latency stage bar is a stacked bar on `inset` in the
  graphite `meter_ramp`, with a swatch legend. Neither uses the accent or a status colour, and
  neither changes size as data arrives. Key chords are `keycap`s (`inset`, `rule_strong` border
  with a heavier bottom edge).
- **Disabled controls**: a disabled primary button turns neutral (`raised`, `text_faint`)
  instead of a dimmed accent; other buttons fade to 40%.
- **Destructive actions rest quiet**: `ButtonStyle::Danger` is `text_muted` and turns `danger` on
  hover, so a list of `Revoke` buttons is not a column of red.
- **Type scale**: `text_xl` for page titles (`page_title`), `text_sm` for body and controls,
  `text_xs` for meta, field labels and the details panel.
- **Contrast is checked**: `theme::tests` requires 4.5:1 for `text` and `text_muted` on every
  surface, for `text_faint` on `canvas` and `chrome` (where it is used), for the status colours
  and the accent on the panels, and for `accent_ink` on the accent. A palette change that breaks
  it fails the test.
- **Checking the look**: `cargo xtask gallery [DIR]` draws every scene of `gallery.rs` to a PNG,
  without a compositor (`ui.md`, Gallery). Look at the pictures before and after a visual change,
  the `-compact` ones included.
