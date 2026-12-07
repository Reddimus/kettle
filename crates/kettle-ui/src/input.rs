//! Translate winit keyboard and mouse events into PTY byte sequences
//! (xterm-compatible, honoring application-cursor-key and mouse modes).

use kettle_core::TermMode;
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

/// Which mouse-tracking mode the application has requested.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MouseTracking {
    /// No tracking — kettle does local selection/scroll.
    Off,
    /// Report press/release only.
    Click,
    /// Report press/release + drag (button held).
    Drag,
    /// Report all motion.
    Motion,
}

/// Whether a pointer-motion event produces a report under `track`.
///
/// Stated per mode rather than as a negated special case. The negated form
/// ("not 1003, and no button held") would let 1000 report drags while a button
/// is down, but 1000 is press-and-release only. `vim` with `ttymouse=xterm`
/// enables 1000 alone and would hit exactly that.
pub fn motion_is_reported(track: MouseTracking, button_held: bool) -> bool {
    match track {
        // 1003 — all motion, button or not.
        MouseTracking::Motion => true,
        // 1002 — motion only while a button is down.
        MouseTracking::Drag => button_held,
        // 1000 — press and release only.
        MouseTracking::Click | MouseTracking::Off => false,
    }
}

/// xterm's "no button" code.
///
/// A release reports it in place of the real button, and a motion report with
/// no button held reports it plus the motion bit — `3 + 32 = 35`, the
/// `CSI < 35 ; x ; y M` that DEC 1003 delivers while the pointer merely
/// hovers.
pub const MOUSE_NO_BUTTON: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEncoding {
    Legacy,
    Utf8,
    Sgr,
}

pub fn mouse_tracking(mode: TermMode) -> (MouseTracking, MouseEncoding) {
    let encoding = if mode.contains(TermMode::SGR_MOUSE) {
        MouseEncoding::Sgr
    } else if mode.contains(TermMode::UTF8_MOUSE) {
        MouseEncoding::Utf8
    } else {
        MouseEncoding::Legacy
    };
    let t = if mode.contains(TermMode::MOUSE_MOTION) {
        MouseTracking::Motion
    } else if mode.contains(TermMode::MOUSE_DRAG) {
        MouseTracking::Drag
    } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
        MouseTracking::Click
    } else {
        MouseTracking::Off
    };
    (t, encoding)
}

/// Scrollback lines per physical wheel detent at `scroll-multiplier = 1.0`.
pub(crate) const LINES_PER_NOTCH: f32 = 3.0;

/// Physical pixels per detent for backends that report `PixelDelta` (macOS
/// trackpads, Wayland/libinput). At 3 lines per detent, that is one scrollback
/// line per 20 px at `scroll-multiplier = 1.0`.
pub(crate) const PIXELS_PER_NOTCH: f32 = 60.0;

/// Physical pixels of trackpad travel per wheel report to a mouse-reporting
/// program: one scrollback line's worth at `scroll-multiplier = 1.0`.
pub(crate) const PIXELS_PER_REPORT: f32 = PIXELS_PER_NOTCH / LINES_PER_NOTCH;

/// Most wheel reports, or alternate-scroll arrow keys, one wheel event sends
/// per axis, so a burst of motion cannot bury the program's other input.
const MAX_WHEEL_REPEAT: u32 = 8;

/// Ceiling on retained residue. A device streaming deltas faster than they are
/// drained — or a hostile synthetic feed over the ctl socket — cannot grow the
/// accumulator without bound. 10k notches is orders of magnitude more motion
/// than any real gesture.
const MAX_WHEEL_RESIDUAL: f32 = 10_000.0;

/// Whole steps drained out of a [`WheelAccum`] by one wheel event.
///
/// The wheel drives three kinds of consumer: *discrete* ones that must move
/// exactly one step per physical detent (tab cycling, Ctrl+wheel font zoom,
/// context-menu rows), *continuous* ones that scale with `scroll-multiplier`
/// (scrollback, search viewport, alternate-scroll arrow keys), and wheel
/// reports to a mouse-reporting program, which decides itself how far a
/// report scrolls. Deriving them from one number would cycle three tabs per
/// detent, or scroll Neovim nine lines per detent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelSteps {
    /// Whole detents, ignoring `scroll-multiplier`. Positive = wheel up.
    pub notches: i32,
    /// Scrollback lines, scaled by `scroll-multiplier`. Positive = scroll back
    /// toward older output (matches `Scroll::Delta`'s sign convention).
    pub lines: i32,
    /// Whole horizontal detents. Positive = wheel/swipe right.
    pub cols: i32,
    /// Vertical wheel reports for a mouse-reporting program: one per detent,
    /// or one per [`PIXELS_PER_REPORT`] of trackpad travel. A slow classic
    /// macOS wheel click can report before reaching a detent. Positive = up.
    pub report_lines: i32,
    /// Horizontal wheel reports, counted as `report_lines` is. Signed as
    /// `cols`.
    pub report_cols: i32,
}

impl WheelSteps {
    pub fn is_zero(self) -> bool {
        self.notches == 0
            && self.lines == 0
            && self.cols == 0
            && self.report_lines == 0
            && self.report_cols == 0
    }
}

/// Sub-detent wheel residue.
///
/// Windows Precision Touchpads and high-resolution wheels deliver
/// `WM_MOUSEWHEEL` deltas far smaller than `WHEEL_DELTA` (120) — MSDN requires
/// that applications "accumulate the delta values until `WHEEL_DELTA` is
/// reached". winit divides by 120 and, on Windows, *always* reports
/// `LineDelta` (never `PixelDelta`), so one touchpad gesture arrives as a
/// stream of ~0.07–0.3 notch events.
///
/// Rounding each event in isolation rounds every one of them to zero, which
/// kills touchpad scrolling outright, kills the mouse wheel at
/// `scroll-multiplier = 0.1`, and swallows slow macOS/Wayland trackpad motion.
/// Carrying the fraction forward is what makes sub-detent input work at all.
#[derive(Clone, Copy, Debug, Default)]
pub struct WheelAccum {
    notches: f32,
    lines: f32,
    cols: f32,
    report_lines: f32,
    report_cols: f32,
}

impl WheelAccum {
    /// Drop all residue. Called on `TouchPhase::Ended`/`Cancelled` so momentum
    /// scrolling on macOS doesn't leak a partial step into the next gesture.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Accumulate wheel motion, including fractional detents from synthetic input.
    pub fn feed(&mut self, delta: &winit::event::MouseScrollDelta, multiplier: f32) -> WheelSteps {
        self.feed_with_platform(delta, multiplier, false)
    }

    pub(crate) fn feed_with_platform(
        &mut self,
        delta: &winit::event::MouseScrollDelta,
        multiplier: f32,
        macos: bool,
    ) -> WheelSteps {
        use winit::event::MouseScrollDelta;
        // Detents, and wheel reports: a wheel's detent is one report, and
        // trackpad travel is one report per line it would scroll at 1.0.
        let ((dx, dy), (rx, ry)) = match delta {
            MouseScrollDelta::LineDelta(x, y) => ((*x, *y), (*x, *y)),
            MouseScrollDelta::PixelDelta(p) => {
                let (x, y) = (p.x as f32, p.y as f32);
                (
                    (x / PIXELS_PER_NOTCH, y / PIXELS_PER_NOTCH),
                    (x / PIXELS_PER_REPORT, y / PIXELS_PER_REPORT),
                )
            }
        };
        // A NaN or infinite delta would poison the residue permanently: every
        // later `trunc()` would yield NaN and the wheel would stay dead for the
        // life of the window. Drop the event instead of persisting the damage.
        if ![dx, dy, rx, ry].iter().all(|v| v.is_finite()) {
            return WheelSteps::default();
        }
        // Reversing direction abandons the residue rather than spending it
        // against the new direction, so an up-then-down flick doesn't lose its
        // first step to leftovers from the previous one. The axes are
        // independent — a diagonal gesture reversing horizontally must not
        // discard vertical progress.
        if wheel_reverses(dy, self.notches) {
            self.notches = 0.0;
        }
        if wheel_reverses(dy, self.lines) {
            self.lines = 0.0;
        }
        if wheel_reverses(dx, self.cols) {
            self.cols = 0.0;
        }
        self.notches = clamp_residual(self.notches + dy);
        self.lines = clamp_residual(self.lines + dy * LINES_PER_NOTCH * multiplier.max(0.0));
        self.cols = clamp_residual(self.cols + dx);
        let macos_line_delta = macos && matches!(delta, MouseScrollDelta::LineDelta(..));
        let (report_lines, line_residue) = wheel_reports(ry, self.report_lines, macos_line_delta);
        let (report_cols, col_residue) = wheel_reports(rx, self.report_cols, macos_line_delta);
        self.report_lines = line_residue;
        self.report_cols = col_residue;
        WheelSteps {
            notches: drain_residual(&mut self.notches),
            lines: drain_residual(&mut self.lines),
            cols: drain_residual(&mut self.cols),
            report_lines,
            report_cols,
        }
    }
}

/// Where a wheel step goes in the pane under the pointer, once Kettle's own
/// surfaces (menus, the tab bar, Ctrl+wheel zoom) have passed on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WheelRoute {
    /// Wheel buttons to report, in order, to a program with mouse reporting
    /// on: 64/65 (up/down), then 66/67 (left/right). Empty while motion is
    /// still short of a whole report; the program owns the wheel either way.
    Report(Vec<u8>),
    /// Arrow keys for alternate scroll (DEC 1007) on the alternate screen.
    Keys(Vec<u8>),
    /// Lines of Kettle's own scrollback, signed as [`WheelSteps::lines`].
    Scrollback(i32),
}

/// Route `steps` for a pane in `mode`. Shift, or a read-only pane, keeps the
/// wheel in Kettle's scrollback (the xterm convention, and VTE's for input
/// that is off).
///
/// A program with mouse reporting on gets [`WheelSteps::report_lines`]: one
/// report per detent, as xterm, VTE, kitty, WezTerm and Alacritty send, so it
/// scrolls by its own setting (Neovim's `mousescroll`). `scroll-multiplier`
/// sets how far Kettle's scrollback and alternate-scroll arrow keys move per
/// detent, as each of those terminals moves its arrow keys by the amount it
/// scrolls its own history.
pub fn wheel_route(steps: WheelSteps, mode: TermMode, shift: bool, read_only: bool) -> WheelRoute {
    if !shift && !read_only && mouse_tracking(mode).0 != MouseTracking::Off {
        let mut buttons = Vec::new();
        for (count, positive, negative) in
            [(steps.report_lines, 64, 65), (steps.report_cols, 66, 67)]
        {
            let button = if count > 0 { positive } else { negative };
            let repeat = count.unsigned_abs().min(MAX_WHEEL_REPEAT) as usize;
            buttons.extend(std::iter::repeat_n(button, repeat));
        }
        return WheelRoute::Report(buttons);
    }
    if !shift && let Some(keys) = alternate_scroll_key(steps.lines, mode) {
        return WheelRoute::Keys(keys);
    }
    WheelRoute::Scrollback(steps.lines)
}

/// True when `delta` pushes against non-zero residue of the opposite sign.
fn wheel_reverses(delta: f32, residual: f32) -> bool {
    delta != 0.0 && residual != 0.0 && (delta < 0.0) != (residual < 0.0)
}

fn wheel_reports(delta: f32, mut residual: f32, macos_line_delta: bool) -> (i32, f32) {
    if wheel_reverses(delta, residual) {
        residual = 0.0;
    }
    // macOS can scale a single classic wheel click below one detent. Count
    // that click once and leave no residue to count it again.
    if macos_line_delta && residual == 0.0 && delta != 0.0 && delta.abs() < 1.0 {
        return (delta.signum() as i32, 0.0);
    }
    residual = clamp_residual(residual + delta);
    (drain_residual(&mut residual), residual)
}

fn clamp_residual(v: f32) -> f32 {
    v.clamp(-MAX_WHEEL_RESIDUAL, MAX_WHEEL_RESIDUAL)
}

/// Take the whole part, leave the fraction behind for the next event.
fn drain_residual(residual: &mut f32) -> i32 {
    let whole = residual.trunc();
    *residual -= whole;
    whole as i32
}

/// xterm alternate-scroll behavior (DEC private mode 1007): when the focused
/// app is on the alternate screen and has NOT enabled mouse tracking, wheel
/// notches are delivered as Up/Down cursor keys instead of scrolling terminal
/// history. This is what makes `less`, `man`, and vim scroll with a wheel before
/// they opt into mouse reports.
///
/// Gated on `ALTERNATE_SCROLL` as well as `ALT_SCREEN`, matching upstream
/// Alacritty and xterm. The flag is *set by default*. An app that opts out
/// with `CSI ?1007 l` (to let the wheel reach kettle's own scrollback, or to
/// handle scrolling some other way) gets no synthetic arrow keys.
pub fn alternate_scroll_key(lines: i32, mode: TermMode) -> Option<Vec<u8>> {
    if lines == 0
        || !mode.contains(TermMode::ALT_SCREEN)
        || !mode.contains(TermMode::ALTERNATE_SCROLL)
        || mouse_tracking(mode).0 != MouseTracking::Off
    {
        return None;
    }

    let key = if lines > 0 {
        Key::Named(NamedKey::ArrowUp)
    } else {
        Key::Named(NamedKey::ArrowDown)
    };
    let bytes = encode(&key, None, ModifiersState::empty(), mode)?;
    Some(bytes.repeat(lines.unsigned_abs().min(MAX_WHEEL_REPEAT) as usize))
}

/// Encode a mouse event. `btn`: 0=left,1=middle,2=right,64=wheel-up,
/// 65=wheel-down. `col`/`row` are 0-based grid coordinates.
#[allow(clippy::too_many_arguments)]
pub fn mouse_encode(
    encoding: MouseEncoding,
    btn: u8,
    pressed: bool,
    motion: bool,
    col: usize,
    row: usize,
    mods: ModifiersState,
) -> Vec<u8> {
    let x = col.saturating_add(1);
    let y = row.saturating_add(1);
    // Build the modifier/motion bitfield onto a per-mode button base. SGR
    // always reports the real button and marks press/release with the M/m
    // final byte. Legacy X10 has no release final byte, so a release replaces
    // the button code with the sentinel `3`. Wheel/extended buttons
    // (`btn >= 64`) have no release, so they keep their real code.
    let base = |sentinel: bool| -> u32 {
        if sentinel && !pressed && btn < 64 {
            3
        } else {
            btn as u32
        }
    };
    let bits = |b: u32| -> u32 {
        let mut cb = b;
        if motion {
            cb += 32;
        }
        if mods.shift_key() {
            cb += 4;
        }
        if mods.alt_key() {
            cb += 8;
        }
        if mods.control_key() {
            cb += 16;
        }
        cb
    };
    if encoding == MouseEncoding::Sgr {
        let cb = bits(base(false));
        let kind = if pressed { 'M' } else { 'm' };
        format!("\x1b[<{cb};{x};{y}{kind}").into_bytes()
    } else if encoding == MouseEncoding::Utf8 {
        // DEC 1005 extends each biased X10 field to a two-byte UTF-8 scalar.
        let mut report = String::from("\x1b[M");
        for value in [bits(base(true)) as usize, x, y] {
            let scalar = value.min(2015) as u32 + 32;
            report.push(char::from_u32(scalar).unwrap());
        }
        report.into_bytes()
    } else {
        // Legacy X10: clamp to the 1..223 representable range.
        let cb = bits(base(true));
        let enc = |v: usize| (v.min(223) as u8).wrapping_add(32);
        let b = (cb.min(223) as u8).wrapping_add(32);
        vec![0x1b, b'[', b'M', b, enc(x), enc(y)]
    }
}

/// Whether the legacy xterm/DEC encodings can represent this chord's
/// modifiers at all.
///
/// Legacy parameterized sequences carry `1 + shift + 2*alt + 4*ctrl`. Bit 8 is
/// xterm's *Meta*, a distinct X11 modifier Kettle has no key for — it is not
/// macOS Command or the Windows/Linux Super key. Reporting Super as bit 8
/// produced `CSI 1;9D` / `CSI 1;11A` parameters that no line editor decodes, so
/// an unbound Command chord left literal `1D` / `1A` on the user's command line
/// instead of doing nothing. Super reaches applications only through the Kitty
/// keyboard protocol, which defines a real super bit (see `kitty_modifier_bits`).
pub fn legacy_encodes_modifiers(mods: ModifiersState) -> bool {
    !mods.super_key()
}

/// Legacy xterm "modifyOtherKeys" / "modifyCursorKeys" modifier code: `1` for
/// no modifiers, otherwise `1 + shift + 2*alt + 4*ctrl`. This is the value apps
/// see in `CSI 1;<m>A`-style cursor reports, `CSI 5;<m>~` page-up, and
/// `CSI 1;<m>P` modified F1. [`legacy_encodes_modifiers`] filters Super before
/// this legacy-only helper is called.
pub(crate) fn legacy_xterm_modifier(mods: ModifiersState) -> u32 {
    let mut m = 1;
    if mods.shift_key() {
        m += 1;
    }
    if mods.alt_key() {
        m += 2;
    }
    if mods.control_key() {
        m += 4;
    }
    m
}

/// Encode xterm's `CSI 27` form when the active level covers this exact chord.
///
/// Level one cannot be represented by a blanket gate: it preserves aliases
/// such as Ctrl+I and Shift+Return while encoding Alt+Return and Ctrl+Tab.
fn modify_other_keys_sequence(
    code: u8,
    mods: ModifiersState,
    mode: TermMode,
    level_one_encodes: bool,
    level_two_encodes: bool,
) -> Option<Vec<u8>> {
    let modifier = legacy_xterm_modifier(mods);
    if modifier == 1 {
        return None;
    }

    let encodes = if mode.contains(TermMode::MODIFY_OTHER_KEYS_2) {
        level_two_encodes
    } else if mode.contains(TermMode::MODIFY_OTHER_KEYS_1) {
        level_one_encodes
    } else {
        false
    };

    encodes.then(|| format!("\x1b[27;{modifier};{code}~").into_bytes())
}

fn modify_other_keys_was_negotiated(mode: TermMode) -> bool {
    mode.contains(TermMode::MODIFY_OTHER_KEYS_NEGOTIATED)
        || mode.intersects(TermMode::MODIFY_OTHER_KEYS)
}

fn legacy_event_modifiers(
    logical_key: &Key,
    key_without_modifiers: &Key,
    text: Option<&str>,
    mods: ModifiersState,
    windows: bool,
) -> ModifiersState {
    if windows
        && mods.control_key()
        && mods.alt_key()
        && let (Key::Character(logical), Key::Character(base), Some(text)) =
            (logical_key, key_without_modifiers, text)
        && text == logical.as_str()
        && !text.eq_ignore_ascii_case(base.as_str())
        && !text.is_empty()
        && !text.chars().any(char::is_control)
    {
        return mods - (ModifiersState::CONTROL | ModifiersState::ALT);
    }
    mods
}

fn legacy_control_code(c: char) -> Option<u8> {
    let c = c.to_ascii_lowercase();
    match c {
        'a'..='z' => Some((c as u8) - b'a' + 1),
        '@' | '`' | '2' | ' ' => Some(0x00),
        '[' | '{' | '3' => Some(0x1b),
        '\\' | '|' | '4' => Some(0x1c),
        ']' | '}' | '5' => Some(0x1d),
        '^' | '~' | '6' => Some(0x1e),
        '_' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn level_one_encodes_ascii(c: char, mods: ModifiersState) -> bool {
    if mods.alt_key() {
        return true;
    }
    if !mods.control_key() {
        return false;
    }

    let code = c as u8;
    // Level one keeps Control/Shift behavior for the printable control-input
    // range and for aliases outside it; replacing either would reintroduce
    // collisions that this compatibility level intentionally retains.
    !(64..=127).contains(&code) && legacy_control_code(c).is_none()
}

/// Application-keypad (DECKPAM) encoding for a **numpad** key, or `None` when it
/// doesn't apply (mode off, not a numpad key, or an unsupported modifier is
/// held).
///
/// The engine sets `TermMode::APP_KEYPAD` on DECKPAM (`ESC =`) and clears it
/// on DECKPNM (`ESC >`). In that mode the numpad sends the xterm SS3 keypad
/// sequences instead of plain ASCII (`ESC O p`..`ESC O y` for 0-9, `ESC O M`
/// for keypad-Enter, `k`/`m`/`j`/`o`/`n`/`X` for `+ - * / . =`). curses apps,
/// gnuplot, BBS/serial clients, and TUI calculators rely on these. Only
/// `event.location` tells the numpad from the main number row, and the main
/// encoder ignores location, so this runs first.
pub fn encode_app_keypad(
    key: &Key,
    location: KeyLocation,
    mods: ModifiersState,
    mode: TermMode,
) -> Option<Vec<u8>> {
    // Shift intentionally remains accepted here. Xterm reports keypad
    // modifiers only when its separate modifyKeypadKeys resource is enabled,
    // and Kettle does not model that resource. DECKPAM alone therefore keeps
    // the traditional SS3 sequence instead of inventing a modified form.
    if !mode.contains(TermMode::APP_KEYPAD)
        || location != KeyLocation::Numpad
        || mods.control_key()
        || mods.alt_key()
        || !legacy_encodes_modifiers(mods)
    {
        return None;
    }
    let c = match key {
        Key::Named(NamedKey::Enter) => b'M',
        Key::Named(NamedKey::Insert) => b'p',
        Key::Named(NamedKey::End) => b'q',
        Key::Named(NamedKey::ArrowDown) => b'r',
        Key::Named(NamedKey::PageDown) => b's',
        Key::Named(NamedKey::ArrowLeft) => b't',
        Key::Named(NamedKey::Clear) => b'u',
        Key::Named(NamedKey::ArrowRight) => b'v',
        Key::Named(NamedKey::Home) => b'w',
        Key::Named(NamedKey::ArrowUp) => b'x',
        Key::Named(NamedKey::PageUp) => b'y',
        Key::Named(NamedKey::Delete) => b'n',
        Key::Character(s) => match s.chars().next()? {
            '0' => b'p',
            '1' => b'q',
            '2' => b'r',
            '3' => b's',
            '4' => b't',
            '5' => b'u',
            '6' => b'v',
            '7' => b'w',
            '8' => b'x',
            '9' => b'y',
            '.' => b'n',
            '+' => b'k',
            '-' => b'm',
            '*' => b'j',
            '/' => b'o',
            '=' => b'X',
            _ => return None,
        },
        _ => return None,
    };
    Some(vec![0x1b, b'O', c])
}

/// Encode a key press to the bytes that should be written to the PTY.
/// Returns `None` if the key produces no output.
pub fn encode(
    key: &Key,
    text: Option<&str>,
    mods: ModifiersState,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !legacy_encodes_modifiers(mods) {
        return None;
    }

    let ctrl = mods.control_key();
    let alt = mods.alt_key();
    let shift = mods.shift_key();
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let m = legacy_xterm_modifier(mods);
    let modded = m > 1;

    // Cursor / navigation keys. Unmodified honors `app-cursor` mode (vim,
    // less, readline all rely on this so arrow keys produce `\x1bOA` after
    // they request DECCKM); modified always uses CSI with a modifier
    // parameter (`CSI 1;<m>A`), which xterm/Alacritty/WezTerm all do —
    // there is no `SS3`-style modified form.
    let csi = |c: char| {
        if modded {
            return Some(format!("\x1b[1;{m}{c}").into_bytes());
        }
        let intro = if app_cursor { b"\x1bO" } else { b"\x1b[" };
        let mut v = intro.to_vec();
        v.push(c as u8);
        Some(v)
    };

    // `~`-terminated function/nav keys: unmodified is `\x1b[<n>~`, modified
    // is `\x1b[<n>;<m>~` (Insert, Delete, PageUp, PageDown, F5..F12).
    let tilde = |n: u32| {
        Some(if modded {
            format!("\x1b[{n};{m}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        })
    };

    // F1..F4: unmodified is the legacy `\x1bOP..S` (SS3); modified switches
    // to `CSI 1;<m>P..S` per xterm. F5..F12 reuse the tilde form above.
    let fkey_ss3 = |c: char| {
        Some(if modded {
            format!("\x1b[1;{m}{c}").into_bytes()
        } else {
            format!("\x1bO{c}").into_bytes()
        })
    };

    if let Key::Named(n) = key {
        match n {
            NamedKey::Enter => {
                let level_one_encodes = alt || ctrl;
                if let Some(sequence) =
                    modify_other_keys_sequence(13, mods, mode, level_one_encodes, true)
                {
                    return Some(sequence);
                }

                // The fallback preserves Kettle's shipped multiline chord for
                // clients which negotiate nothing, but cannot raise or imitate
                // the level reported to applications.
                let fallback = mode.contains(TermMode::UNNEGOTIATED_MODIFIED_ENTER)
                    && !modify_other_keys_was_negotiated(mode);
                return Some(if modded && fallback {
                    format!("\x1b[27;{m};13~").into_bytes()
                } else if alt {
                    // Alt as ESC, as for every other legacy key: zsh, fish,
                    // Claude Code and Codex read ESC CR as "insert a newline".
                    b"\x1b\r".to_vec()
                } else if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
                    // LNM (mode 20): Return sends CR LF, as in xterm.
                    b"\r\n".to_vec()
                } else {
                    vec![b'\r']
                });
            }
            NamedKey::Backspace => {
                if let Some(sequence) = modify_other_keys_sequence(
                    8,
                    mods,
                    mode,
                    false,
                    mods != ModifiersState::CONTROL,
                ) {
                    return Some(sequence);
                }
                // The three flavors every modern terminal emits:
                //   plain Backspace  → DEL (0x7F)  — xterm convention,
                //     what readline's `backward-delete-char` reads.
                //   Alt+Backspace    → ESC+DEL    — readline's standard
                //     `backward-kill-word` (a.k.a. M-DEL).
                //   Ctrl+Backspace   → BS  (0x08) — alacritty/xterm
                //     convention; users coming from VS Code / browsers
                //     expect this to be "delete word back," and bash can
                //     be told so with `bind '"\C-h":backward-kill-word'`.
                let code = if ctrl || mode.contains(TermMode::BACKARROW) {
                    0x08
                } else {
                    0x7f
                };
                return Some(if alt { vec![0x1b, code] } else { vec![code] });
            }
            // Shift+Tab is the standard "back-tab" (`CSI Z`) used by
            // readline, fzf, and every TUI form for reverse field nav.
            NamedKey::Tab => {
                // Plain Shift+Tab keeps the established CSI Z form. Additional
                // modifiers must still reach modifyOtherKeys so xterm levels
                // one and two can distinguish the chord.
                if (!shift || ctrl || alt)
                    && let Some(sequence) = modify_other_keys_sequence(9, mods, mode, true, true)
                {
                    return Some(sequence);
                }
                return Some(if shift {
                    b"\x1b[Z".to_vec()
                } else if alt {
                    b"\x1b\t".to_vec()
                } else {
                    vec![b'\t']
                });
            }
            NamedKey::Escape => {
                let level_one_encodes = alt;
                if let Some(sequence) =
                    modify_other_keys_sequence(27, mods, mode, level_one_encodes, true)
                {
                    return Some(sequence);
                }
                return Some(if alt { vec![0x1b, 0x1b] } else { vec![0x1b] });
            }
            // The space bar arrives as NamedKey::Space, so it never reaches
            // the Key::Character arm, where `legacy_control_code` maps `' '`
            // to NUL. This arm applies modifiers itself. As in xterm,
            // Ctrl+Space sends NUL (0x00) for emacs/readline set-mark and
            // tmux/vim C-SPC bindings, and Alt+Space sends ESC+space.
            NamedKey::Space => {
                let level_one_encodes = alt;
                if let Some(sequence) =
                    modify_other_keys_sequence(32, mods, mode, level_one_encodes, true)
                {
                    return Some(sequence);
                }
                return Some(if ctrl {
                    if alt { vec![0x1b, 0x00] } else { vec![0x00] }
                } else if alt {
                    vec![0x1b, b' ']
                } else {
                    vec![b' ']
                });
            }
            NamedKey::ArrowUp => return csi('A'),
            NamedKey::ArrowDown => return csi('B'),
            NamedKey::ArrowRight => return csi('C'),
            NamedKey::ArrowLeft => return csi('D'),
            NamedKey::Home => return csi('H'),
            NamedKey::End => return csi('F'),
            NamedKey::Delete => return tilde(3),
            NamedKey::Insert => return tilde(2),
            NamedKey::PageUp => return tilde(5),
            NamedKey::PageDown => return tilde(6),
            NamedKey::F1 => return fkey_ss3('P'),
            NamedKey::F2 => return fkey_ss3('Q'),
            NamedKey::F3 => return fkey_ss3('R'),
            NamedKey::F4 => return fkey_ss3('S'),
            NamedKey::F5 => return tilde(15),
            NamedKey::F6 => return tilde(17),
            NamedKey::F7 => return tilde(18),
            NamedKey::F8 => return tilde(19),
            NamedKey::F9 => return tilde(20),
            NamedKey::F10 => return tilde(21),
            NamedKey::F11 => return tilde(23),
            NamedKey::F12 => return tilde(24),
            _ => {}
        }
    }

    // Character keys.
    if let Key::Character(s) = key {
        let c = s.chars().next()?;
        if c.is_ascii()
            && s.len() == 1
            && let Some(sequence) = modify_other_keys_sequence(
                c as u8,
                mods,
                mode,
                level_one_encodes_ascii(c, mods),
                true,
            )
        {
            // The sequence carries the key's ASCII identity before Control
            // collapses it, which is why Ctrl+I reports 105 rather than 9.
            return Some(sequence);
        }
        if ctrl && let Some(code) = legacy_control_code(c) {
            // Seven-bit C0 aliases for Ctrl+punctuation:
            //   Ctrl+@ / Ctrl+Space = NUL (0x00)
            //   Ctrl+[              = ESC (0x1B)
            //   Ctrl+\              = FS  (0x1C, SIGQUIT in cooked tty)
            //   Ctrl+]              = GS  (0x1D, telnet/screen escape)
            //   Ctrl+^              = RS  (0x1E, vim alt-buffer, tmux)
            //   Ctrl+_ / Ctrl+/     = US  (0x1F, tmux/nano "undo")
            // Shifted partners keep the same aliases. Alt adds an ESC prefix,
            // except when the platform text differs from the logical key:
            // that signals an AltGr composition which must reach the PTY as
            // text. On X11 and Wayland AltGr is Mod5, not Alt.
            let composed_a_character = alt
                && text.is_some_and(|t| {
                    !t.is_empty()
                        && !t.eq_ignore_ascii_case(s.as_str())
                        && !t.chars().any(char::is_control)
                });
            if !composed_a_character {
                return Some(if alt { vec![0x1b, code] } else { vec![code] });
            }
            return text.map(|t| t.as_bytes().to_vec());
        }
        let mut out = Vec::new();
        if alt {
            out.push(0x1b);
        }
        out.extend_from_slice(text.unwrap_or(s.as_str()).as_bytes());
        return Some(out);
    }

    // Fallback to committed text (handles IME / dead keys).
    if let Some(t) = text
        && !t.is_empty()
    {
        let mut out = Vec::new();
        if alt {
            out.push(0x1b);
        }
        out.extend_from_slice(t.as_bytes());
        return Some(out);
    }
    None
}

/// Encode a complete winit key event, including Kitty keyboard protocol modes.
///
/// The terminal engine owns negotiation and exposes the active progressive-
/// enhancement flags through [`TermMode`]. With no negotiated flags this is a
/// strict compatibility wrapper around Kettle's legacy xterm encoder. Once an
/// application opts into Kitty keyboard reporting, press/repeat/release events
/// are encoded according to the negotiated flags instead of being guessed from
/// modifiers alone.
pub fn encode_key_event(event: &KeyEvent, mods: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    let kitty = mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL);
    if !kitty {
        if event.state == ElementState::Released {
            return None;
        }
        let mods = legacy_event_modifiers(
            &event.logical_key,
            &event.key_without_modifiers(),
            event.text.as_deref(),
            mods,
            cfg!(target_os = "windows"),
        );
        return encode_app_keypad(&event.logical_key, event.location, mods, mode)
            .or_else(|| encode(&event.logical_key, event.text.as_deref(), mods, mode));
    }

    let event = KittyKeyEvent::from(event);
    encode_kitty_key_event(&event, mods, mode)
}

/// Encode a synthetic key press, such as an agent-server `send_keys` token.
///
/// Synthetic input has no platform [`KeyEvent`], but it must still honor the
/// focused application's Kitty keyboard negotiation. In particular, Neovim
/// requests disambiguated Escape (`CSI 27 u`); sending a legacy bare Escape
/// after that negotiation leaves agent-driven editor commands stuck.
pub fn encode_key_press(key: &Key, mods: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) {
        return encode(key, None, mods, mode);
    }

    encode_kitty_key_event(&synthetic_key_event(key, mods), mods, mode)
}

/// Encode the negotiated release for a synthetic key token.
pub fn encode_key_release(key: &Key, mods: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) {
        return None;
    }
    let mut event = synthetic_key_event(key, mods);
    event.state = ElementState::Released;
    encode_kitty_key_event(&event, mods, mode)
}

/// Whether [`encode_key_press`] uses a Kitty sequence instead of the legacy
/// xterm encoding. Callers use this to avoid applying legacy Backspace/Delete
/// byte remaps to an already encoded CSI-u sequence.
pub fn key_press_uses_kitty_sequence(key: &Key, mods: ModifiersState, mode: TermMode) -> bool {
    kitty_event_uses_sequence(&synthetic_key_event(key, mods), mods, mode)
}

/// Whether this event is represented by Kitty CSI-u rather than Kettle's
/// legacy xterm encoder. Pure enhancement flags and legacy-compatible keys can
/// keep downstream compatibility behavior such as Backspace/Delete remaps.
pub fn uses_kitty_sequence(event: &KeyEvent, mods: ModifiersState, mode: TermMode) -> bool {
    let event = KittyKeyEvent::from(event);
    let mods = kitty_event_modifiers(&event, mods, cfg!(target_os = "windows"));
    kitty_event_uses_sequence(&event, mods, mode)
}

fn kitty_event_modifiers(
    event: &KittyKeyEvent,
    mods: ModifiersState,
    windows: bool,
) -> ModifiersState {
    legacy_event_modifiers(
        &event.logical_key,
        &event.key_without_modifiers,
        event.text.as_deref(),
        mods,
        windows && event.has_layout_identity,
    )
}

fn kitty_event_uses_sequence(event: &KittyKeyEvent, mods: ModifiersState, mode: TermMode) -> bool {
    if !mode.intersects(
        TermMode::DISAMBIGUATE_ESC_CODES
            | TermMode::REPORT_EVENT_TYPES
            | TermMode::REPORT_ALL_KEYS_AS_ESC,
    ) {
        return false;
    }

    should_build_kitty_sequence(event, mods, mode)
}

fn encode_kitty_key_event(
    event: &KittyKeyEvent,
    mods: ModifiersState,
    mode: TermMode,
) -> Option<Vec<u8>> {
    encode_kitty_key_event_for_platform(event, mods, mode, cfg!(target_os = "windows"))
}

fn encode_kitty_key_event_for_platform(
    event: &KittyKeyEvent,
    mods: ModifiersState,
    mode: TermMode,
    windows: bool,
) -> Option<Vec<u8>> {
    let mods = kitty_event_modifiers(event, mods, windows);
    if !kitty_event_uses_sequence(event, mods, mode) {
        if event.state == ElementState::Released {
            return None;
        }
        return encode_app_keypad(&event.logical_key, event.location, mods, mode)
            .or_else(|| encode(&event.logical_key, event.text.as_deref(), mods, mode));
    }

    if event.state == ElementState::Released {
        if !mode.contains(TermMode::REPORT_EVENT_TYPES) {
            return None;
        }
        if !mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::Enter | NamedKey::Tab | NamedKey::Backspace)
            )
        {
            return None;
        }
    }

    build_kitty_sequence(event, mods, mode)
}

struct KittyKeyEvent {
    has_layout_identity: bool,
    logical_key: Key,
    key_without_modifiers: Key,
    text: Option<String>,
    text_with_all_modifiers: String,
    location: KeyLocation,
    state: ElementState,
    repeat: bool,
}

impl From<&KeyEvent> for KittyKeyEvent {
    fn from(event: &KeyEvent) -> Self {
        Self {
            has_layout_identity: true,
            logical_key: event.logical_key.clone(),
            key_without_modifiers: event.key_without_modifiers(),
            text: event.text.as_deref().map(str::to_owned),
            text_with_all_modifiers: event
                .text_with_all_modifiers()
                .unwrap_or_default()
                .to_owned(),
            location: event.location,
            state: event.state,
            repeat: event.repeat,
        }
    }
}

fn synthetic_key_event(key: &Key, mods: ModifiersState) -> KittyKeyEvent {
    let text = match key {
        Key::Character(text) => Some(text.to_string()),
        Key::Named(NamedKey::Space) => Some(" ".to_owned()),
        Key::Named(NamedKey::Enter) => Some("\r".to_owned()),
        Key::Named(NamedKey::Tab) => Some("\t".to_owned()),
        Key::Named(NamedKey::Backspace) => Some("\u{8}".to_owned()),
        Key::Named(NamedKey::Escape) => Some("\u{1b}".to_owned()),
        _ => None,
    };
    // A synthetic token has no platform text event. Control-modified key text
    // is either a forbidden C0 code (Ctrl+C, Ctrl+Space, Ctrl+Enter) or
    // layout-dependent AltGr text. Omitting associated text is the only honest
    // portable representation; the CSI-u key code + modifier field still
    // carries the complete chord. Unmodified/Shift/Alt tokens have the literal
    // text supplied by the token itself.
    let text_with_all_modifiers = if mods.control_key() {
        String::new()
    } else {
        text.clone().unwrap_or_default()
    };

    KittyKeyEvent {
        has_layout_identity: false,
        logical_key: key.clone(),
        // Agent tokens describe logical keys rather than a physical keyboard
        // position, so no layout-derived alternate key is available.
        key_without_modifiers: key.clone(),
        text,
        text_with_all_modifiers,
        location: KeyLocation::Standard,
        state: ElementState::Pressed,
        repeat: false,
    }
}

fn should_build_kitty_sequence(
    event: &KittyKeyEvent,
    mods: ModifiersState,
    mode: TermMode,
) -> bool {
    if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC) || event.state == ElementState::Released {
        return true;
    }

    let disambiguate = mode.contains(TermMode::DISAMBIGUATE_ESC_CODES)
        && (event.logical_key == Key::Named(NamedKey::Escape)
            || event.location == KeyLocation::Numpad
            || (!mods.is_empty()
                && (mods != ModifiersState::SHIFT
                    || matches!(
                        event.logical_key,
                        Key::Named(NamedKey::Tab | NamedKey::Enter | NamedKey::Backspace)
                    ))));

    if disambiguate {
        return true;
    }

    match event.logical_key {
        Key::Named(named) => named.to_text().is_none(),
        _ => event.text_with_all_modifiers.is_empty(),
    }
}

fn build_kitty_sequence(
    event: &KittyKeyEvent,
    mods: ModifiersState,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let encode_all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let event_type = mode.contains(TermMode::REPORT_EVENT_TYPES)
        && (event.repeat || event.state == ElementState::Released);
    // A named key that types nothing (an arrow, Home, an F-key) has no
    // associated text, whatever the platform reports: AppKit gives such keys
    // private-use `characters` such as U+F702 for Left.
    let types_text = match &event.logical_key {
        Key::Named(named) => named.to_text().is_some(),
        _ => true,
    };
    let associated_text = mode
        .contains(TermMode::REPORT_ASSOCIATED_TEXT)
        .then_some(event.text_with_all_modifiers.as_str())
        .filter(|text| {
            types_text
                && event.state != ElementState::Released
                && !text.is_empty()
                && !is_control_character(text)
        });

    let mut modifier_bits = kitty_modifier_bits(mods);
    let (base, terminator) = kitty_numpad_base(event)
        .or_else(|| kitty_extended_named_base(event))
        .or_else(|| {
            kitty_functional_base(event, modifier_bits, event_type, associated_text.is_some())
        })
        .or_else(|| {
            kitty_control_or_modifier_base(event, encode_all, &mut modifier_bits)
                .map(|base| (base, 'u'))
        })
        .or_else(|| {
            kitty_textual_base(event, mods, mode, associated_text).map(|base| (base, 'u'))
        })?;

    let mut payload = format!("\x1b[{base}");
    if event_type || modifier_bits != 0 || associated_text.is_some() {
        payload.push(';');
        payload.push_str(&(modifier_bits + 1).to_string());
    }
    if event_type {
        payload.push(':');
        payload.push(match event.state {
            _ if event.repeat => '2',
            ElementState::Pressed => '1',
            ElementState::Released => '3',
        });
    }
    if let Some(text) = associated_text {
        payload.push(';');
        let mut codepoints = text.chars().map(u32::from);
        payload.push_str(&codepoints.next()?.to_string());
        for codepoint in codepoints {
            payload.push(':');
            payload.push_str(&codepoint.to_string());
        }
    }
    payload.push(terminator);
    Some(payload.into_bytes())
}

fn kitty_modifier_bits(mods: ModifiersState) -> u8 {
    u8::from(mods.shift_key())
        | (u8::from(mods.alt_key()) << 1)
        | (u8::from(mods.control_key()) << 2)
        | (u8::from(mods.super_key()) << 3)
}

fn kitty_numpad_base(event: &KittyKeyEvent) -> Option<(String, char)> {
    if event.location != KeyLocation::Numpad {
        return None;
    }
    let code = match event.logical_key.as_ref() {
        Key::Character("0") => 57399,
        Key::Character("1") => 57400,
        Key::Character("2") => 57401,
        Key::Character("3") => 57402,
        Key::Character("4") => 57403,
        Key::Character("5") => 57404,
        Key::Character("6") => 57405,
        Key::Character("7") => 57406,
        Key::Character("8") => 57407,
        Key::Character("9") => 57408,
        Key::Character(".") => 57409,
        Key::Character("/") => 57410,
        Key::Character("*") => 57411,
        Key::Character("-") => 57412,
        Key::Character("+") => 57413,
        Key::Character("=") => 57415,
        Key::Named(NamedKey::Enter) => 57414,
        Key::Named(NamedKey::ArrowLeft) => 57417,
        Key::Named(NamedKey::ArrowRight) => 57418,
        Key::Named(NamedKey::ArrowUp) => 57419,
        Key::Named(NamedKey::ArrowDown) => 57420,
        Key::Named(NamedKey::PageUp) => 57421,
        Key::Named(NamedKey::PageDown) => 57422,
        Key::Named(NamedKey::Home) => 57423,
        Key::Named(NamedKey::End) => 57424,
        Key::Named(NamedKey::Insert) => 57425,
        Key::Named(NamedKey::Delete) => 57426,
        Key::Named(NamedKey::Clear) => 57427,
        _ => return None,
    };
    Some((code.to_string(), 'u'))
}

fn kitty_extended_named_base(event: &KittyKeyEvent) -> Option<(String, char)> {
    let named = match event.logical_key {
        Key::Named(named) => named,
        _ => return None,
    };
    let code = match named {
        NamedKey::F13 => 57376,
        NamedKey::F14 => 57377,
        NamedKey::F15 => 57378,
        NamedKey::F16 => 57379,
        NamedKey::F17 => 57380,
        NamedKey::F18 => 57381,
        NamedKey::F19 => 57382,
        NamedKey::F20 => 57383,
        NamedKey::F21 => 57384,
        NamedKey::F22 => 57385,
        NamedKey::F23 => 57386,
        NamedKey::F24 => 57387,
        NamedKey::F25 => 57388,
        NamedKey::F26 => 57389,
        NamedKey::F27 => 57390,
        NamedKey::F28 => 57391,
        NamedKey::F29 => 57392,
        NamedKey::F30 => 57393,
        NamedKey::F31 => 57394,
        NamedKey::F32 => 57395,
        NamedKey::F33 => 57396,
        NamedKey::F34 => 57397,
        NamedKey::F35 => 57398,
        NamedKey::ScrollLock => 57359,
        NamedKey::PrintScreen => 57361,
        NamedKey::Pause => 57362,
        NamedKey::ContextMenu => 57363,
        NamedKey::MediaPlay => 57428,
        NamedKey::MediaPause => 57429,
        NamedKey::MediaPlayPause => 57430,
        NamedKey::MediaStop => 57432,
        NamedKey::MediaFastForward => 57433,
        NamedKey::MediaRewind => 57434,
        NamedKey::MediaTrackNext => 57435,
        NamedKey::MediaTrackPrevious => 57436,
        NamedKey::MediaRecord => 57437,
        NamedKey::AudioVolumeDown => 57438,
        NamedKey::AudioVolumeUp => 57439,
        NamedKey::AudioVolumeMute => 57440,
        _ => return None,
    };
    Some((code.to_string(), 'u'))
}

fn kitty_functional_base(
    event: &KittyKeyEvent,
    modifier_bits: u8,
    event_type: bool,
    associated_text: bool,
) -> Option<(String, char)> {
    let named = match event.logical_key {
        Key::Named(named) => named,
        _ => return None,
    };
    let one = if modifier_bits == 0 && !event_type && !associated_text {
        ""
    } else {
        "1"
    };
    let (base, terminator) = match named {
        NamedKey::PageUp => ("5", '~'),
        NamedKey::PageDown => ("6", '~'),
        NamedKey::Insert => ("2", '~'),
        NamedKey::Delete => ("3", '~'),
        NamedKey::Home => (one, 'H'),
        NamedKey::End => (one, 'F'),
        NamedKey::ArrowLeft => (one, 'D'),
        NamedKey::ArrowRight => (one, 'C'),
        NamedKey::ArrowUp => (one, 'A'),
        NamedKey::ArrowDown => (one, 'B'),
        NamedKey::F1 => (one, 'P'),
        NamedKey::F2 => (one, 'Q'),
        // Kitty reserves CSI 13~ for F3 while legacy xterm uses CSI R.
        NamedKey::F3 => ("13", '~'),
        NamedKey::F4 => (one, 'S'),
        NamedKey::F5 => ("15", '~'),
        NamedKey::F6 => ("17", '~'),
        NamedKey::F7 => ("18", '~'),
        NamedKey::F8 => ("19", '~'),
        NamedKey::F9 => ("20", '~'),
        NamedKey::F10 => ("21", '~'),
        NamedKey::F11 => ("23", '~'),
        NamedKey::F12 => ("24", '~'),
        _ => return None,
    };
    Some((base.to_string(), terminator))
}

fn kitty_control_or_modifier_base(
    event: &KittyKeyEvent,
    encode_all: bool,
    modifier_bits: &mut u8,
) -> Option<String> {
    let named = match event.logical_key {
        Key::Named(named) => named,
        _ => return None,
    };
    let control = match named {
        NamedKey::Tab => "9",
        NamedKey::Enter => "13",
        NamedKey::Escape => "27",
        NamedKey::Space => "32",
        NamedKey::Backspace => "127",
        _ => "",
    };
    if !encode_all && control.is_empty() {
        return None;
    }

    let base = match (named, event.location) {
        (NamedKey::Shift, KeyLocation::Left) => "57441",
        (NamedKey::Control, KeyLocation::Left) => "57442",
        (NamedKey::Alt, KeyLocation::Left) => "57443",
        (NamedKey::Super, KeyLocation::Left) => "57444",
        (NamedKey::Hyper, KeyLocation::Left) => "57445",
        (NamedKey::Meta, KeyLocation::Left) => "57446",
        (NamedKey::Shift, _) => "57447",
        (NamedKey::Control, _) => "57448",
        (NamedKey::Alt, _) => "57449",
        (NamedKey::Super, _) => "57450",
        (NamedKey::Hyper, _) => "57451",
        (NamedKey::Meta, _) => "57452",
        (NamedKey::CapsLock, _) => "57358",
        (NamedKey::NumLock, _) => "57360",
        _ => control,
    };

    let pressed = event.state == ElementState::Pressed;
    let bit = match named {
        NamedKey::Shift => Some(0),
        NamedKey::Alt => Some(1),
        NamedKey::Control => Some(2),
        NamedKey::Super => Some(3),
        _ => None,
    };
    if let Some(bit) = bit {
        if pressed {
            *modifier_bits |= 1 << bit;
        } else {
            *modifier_bits &= !(1 << bit);
        }
    }

    (!base.is_empty()).then(|| base.to_string())
}

fn kitty_textual_base(
    event: &KittyKeyEvent,
    mods: ModifiersState,
    mode: TermMode,
    associated_text: Option<&str>,
) -> Option<String> {
    let character = match event.logical_key.as_ref() {
        Key::Character(character) => character,
        _ => return None,
    };
    if character.chars().count() == 1 {
        let shifted = character.chars().next()?;
        let unshifted = if mods.shift_key() {
            match event.key_without_modifiers.as_ref() {
                Key::Character(base) if event.has_layout_identity && base.chars().count() == 1 => {
                    base.chars().next()?
                }
                _ => shifted.to_lowercase().next().unwrap_or(shifted),
            }
        } else {
            shifted
        };
        let primary = u32::from(unshifted);
        let alternate = u32::from(shifted);
        if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) && primary != alternate {
            Some(format!("{primary}:{alternate}"))
        } else {
            Some(primary.to_string())
        }
    } else if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC) && associated_text.is_some() {
        Some("0".to_string())
    } else {
        None
    }
}

fn is_control_character(text: &str) -> bool {
    let Some(codepoint) = text.chars().next() else {
        return false;
    };
    text.chars().count() == 1
        && (codepoint <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&codepoint))
}

/// Build the bytes for a clipboard paste.
///
/// In **bracketed-paste** mode the receiving application (vim, IPython, node,
/// $EDITOR, …) is explicitly opting in to handle multi-line content itself, so
/// line endings must be preserved as `\n` — rewriting them to CR garbles a
/// multi-line paste (the app sees a bare carriage return between lines instead
/// of a newline, collapsing or mangling rows). We only collapse `\r\n`→`\n` for
/// consistency and wrap the body in the `\x1b[200~` … `\x1b[201~` markers, with
/// any embedded markers stripped (paste-injection guard).
///
/// In the **non-bracketed** path the bytes go straight to the shell's line
/// discipline, so every newline is normalized to CR — a trailing newline would
/// otherwise auto-run the pasted command unexpectedly (and each interior `\n`
/// would submit a line). This CR normalization is correct ONLY here; it must
/// never touch the bracketed body above.
pub fn paste_payload(text: &str, bracketed: bool) -> Vec<u8> {
    paste_payload_for(text, bracketed, cfg!(target_os = "macos"))
}

/// Both bracketed-paste markers, in their 7-bit form and in the C1 form whose
/// introducer is U+009B (CSI) encoded as UTF-8. All four are six bytes long.
const PASTE_MARKERS: [&[u8]; 4] = [b"\x1b[200~", b"\x1b[201~", b"\xc2\x9b200~", b"\xc2\x9b201~"];

/// Push `byte`, then drop every bracketed-paste marker the push completed.
///
/// A stack-style single pass reaches the same fixpoint as repeated whole-text
/// replacement without rescanning and reallocating the entire clipboard.
/// Truncation can expose a marker across a splice seam, so recheck the bounded
/// six-byte suffix; each successful check removes six bytes and total work
/// remains linear. A marker is a run of whole code points, so removing one
/// keeps the buffer valid UTF-8.
fn push_without_paste_markers(safe: &mut Vec<u8>, byte: u8, floor: usize) {
    safe.push(byte);
    while safe.len() >= floor + PASTE_MARKERS[0].len()
        && PASTE_MARKERS.iter().any(|marker| safe.ends_with(marker))
    {
        safe.truncate(safe.len() - PASTE_MARKERS[0].len());
    }
}

/// Whether the encoder drops `byte` from the body of a bracketed paste: ESC,
/// and the bytes the kernel's terminal layer turns into a signal before the
/// program reads them. 0x03 (interrupt), 0x1A (suspend) and 0x1C (quit)
/// everywhere, and 0x19 where the platform has a delayed suspend (macOS).
/// The Confirm paste dialog asks this same function which findings a
/// bracketed paste removes.
pub(crate) fn bracketed_paste_drops(byte: u8, delayed_suspend: bool) -> bool {
    matches!(byte, 0x1b | 0x03 | 0x1a | 0x1c) || (delayed_suspend && byte == 0x19)
}

/// [`paste_payload`] with the platform's delayed-suspend byte made explicit,
/// so every platform's encoding is tested on every platform.
///
/// Every marker ends in `~`, so only a `~` can complete one: runs of other
/// bytes that need no rewriting are copied whole, which keeps a paste of
/// many megabytes to a few milliseconds. The result is byte for byte what
/// pushing each byte through [`push_without_paste_markers`] gives.
pub(crate) fn paste_payload_for(text: &str, bracketed: bool, delayed_suspend: bool) -> Vec<u8> {
    // Strip *both* bracketed-paste markers from a body, in every mode. The
    // closing marker is the well-known injection target (close the bracket
    // early to make the shell auto-run the remainder); the opening marker is
    // the same class of bug going the other way — a paste containing
    // `\x1b[200~` can confuse some shells into treating our genuine closer as
    // "still pasted text" and never leaving paste mode, swallowing further
    // input. Alacritty/iTerm2/WezTerm all strip both. The C1 forms go too: a
    // program that accepts 8-bit controls would read them as the same marker.
    //
    // The bracketed opener goes in first, and nothing below it is removed
    // (`floor`), so the body is built in the buffer that is sent.
    let header: &[u8] = if bracketed { b"\x1b[200~" } else { b"" };
    let floor = header.len();
    let mut safe = Vec::with_capacity(text.len() + 2 * floor);
    safe.extend_from_slice(header);
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        // Copy up to the next byte that is rewritten or may end a marker.
        let rest = &bytes[index..];
        let plain = rest
            .iter()
            .position(|&byte| byte == b'\r' || byte == b'~' || (!bracketed && byte == b'\n'))
            .unwrap_or(rest.len());
        safe.extend_from_slice(&rest[..plain]);
        index += plain;
        if index == bytes.len() {
            break;
        }
        let byte = if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 2;
            if bracketed { b'\n' } else { b'\r' }
        } else {
            let byte = bytes[index];
            index += 1;
            if !bracketed && byte == b'\n' {
                b'\r'
            } else {
                byte
            }
        };
        push_without_paste_markers(&mut safe, byte, floor);
    }
    if bracketed {
        // No ESC from the clipboard may reach the bracketed body, including
        // sequences other than the markers removed above. Neither may the
        // bytes the kernel's terminal layer turns into a signal before the
        // program reads them: 0x03 (interrupt), 0x1A (suspend), 0x1C (quit)
        // and, where the platform has a delayed suspend (macOS), 0x19. A
        // shell that is interrupted mid-paste leaves bracketed mode and runs
        // the rest as typed input. Alacritty removes ESC and 0x03 in bracketed
        // mode for this reason, Ghostty replaces these and other termios
        // characters with spaces in every mode, and VTE replaces every C0
        // control but NUL, HT, CR and LF with a control picture. All four are
        // single bytes below 0x80, so no UTF-8 sequence is split.
        // Dropping a byte can join the halves of a C1 marker (an ESC marker
        // cannot survive: every ESC is gone), so strip markers once more.
        // Preserve `\n` line endings; only CRLF was normalized, to LF.
        //
        // The second pass runs in place: it writes no faster than it reads,
        // and the stack it rebuilds is `safe[..write]`.
        let first = safe[floor..]
            .iter()
            .position(|&byte| byte == b'~' || bracketed_paste_drops(byte, delayed_suspend))
            .map_or(safe.len(), |at| floor + at);
        let mut write = first;
        for read in first..safe.len() {
            let byte = safe[read];
            if bracketed_paste_drops(byte, delayed_suspend) {
                continue;
            }
            safe[write] = byte;
            write += 1;
            if byte == b'~' {
                while write >= floor + PASTE_MARKERS[0].len()
                    && PASTE_MARKERS
                        .iter()
                        .any(|marker| safe[..write].ends_with(marker))
                {
                    write -= PASTE_MARKERS[0].len();
                }
            }
        }
        safe.truncate(write);
        safe.extend_from_slice(b"\x1b[201~");
        safe
    } else {
        // Every newline was normalized to CR so a trailing/interior newline
        // can't auto-run a command via the shell's line discipline.
        safe
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The production source of this file, excluding test-only items.
    fn production_source() -> String {
        let production = kettle_test_support::production_source(include_str!("input.rs"));
        assert!(
            !production.contains("fn production_source()"),
            "the production slice retained its own helper"
        );
        assert!(
            !production.contains("#[test]"),
            "the production slice retained a test function"
        );
        assert!(
            !production.contains("#[cfg(test)]"),
            "the production slice retained a test-only item"
        );
        production
    }

    fn negotiated_modify_other_keys(level: u8) -> TermMode {
        TermMode::MODIFY_OTHER_KEYS_NEGOTIATED
            | match level {
                0 => TermMode::empty(),
                1 => TermMode::MODIFY_OTHER_KEYS_1,
                2 => TermMode::MODIFY_OTHER_KEYS_2,
                _ => panic!("unsupported test level {level}"),
            }
    }

    fn protocol_event(
        logical_key: Key,
        key_without_modifiers: Key,
        text: Option<&str>,
        text_with_all_modifiers: &str,
        location: KeyLocation,
        state: ElementState,
        repeat: bool,
    ) -> KittyKeyEvent {
        KittyKeyEvent {
            has_layout_identity: true,
            logical_key,
            key_without_modifiers,
            text: text.map(str::to_owned),
            text_with_all_modifiers: text_with_all_modifiers.to_owned(),
            location,
            state,
            repeat,
        }
    }

    fn character_event(
        logical: &str,
        unmodified: &str,
        text: &str,
        state: ElementState,
        repeat: bool,
    ) -> KittyKeyEvent {
        protocol_event(
            Key::Character(logical.into()),
            Key::Character(unmodified.into()),
            Some(text),
            text,
            KeyLocation::Standard,
            state,
            repeat,
        )
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Payload {
        Text,
        Meta,
        Ss3,
        Csi,
    }

    fn classify(bytes: &[u8]) -> Result<Payload, String> {
        if !bytes.contains(&0x1b) {
            return std::str::from_utf8(bytes)
                .map(|_| Payload::Text)
                .map_err(|error| format!("non-UTF-8 text payload: {error}"));
        }
        if bytes.first() != Some(&0x1b) {
            return Err("escape byte appears outside the allowed prefix".into());
        }
        if bytes.len() <= 2 {
            return std::str::from_utf8(&bytes[1..])
                .map(|_| Payload::Meta)
                .map_err(|error| format!("non-UTF-8 Meta payload: {error}"));
        }
        if bytes[1..].contains(&0x1b) {
            return Err("escape byte appears outside the allowed Meta payload".into());
        }
        match bytes[1] {
            b'O' => {
                if bytes.len() == 3 && (0x40..=0x7e).contains(&bytes[2]) {
                    Ok(Payload::Ss3)
                } else {
                    Err("malformed SS3 payload".into())
                }
            }
            b'[' => {
                let Some((&final_byte, params)) = bytes[2..].split_last() else {
                    return Err("CSI payload has no final byte".into());
                };
                if !(0x40..=0x7e).contains(&final_byte) {
                    return Err(format!("CSI final byte {final_byte:#04x} is out of range"));
                }
                if !params
                    .iter()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b';' | b':'))
                {
                    return Err("CSI parameter bytes contain a non-digit separator".into());
                }
                Ok(Payload::Csi)
            }
            _ => std::str::from_utf8(&bytes[1..])
                .map(|_| Payload::Meta)
                .map_err(|error| format!("non-UTF-8 Meta payload: {error}")),
        }
    }

    fn legacy_modifier_param(bytes: &[u8]) -> Option<u32> {
        if classify(bytes).ok()? != Payload::Csi {
            return None;
        }
        let (&final_byte, params) = bytes[2..].split_last()?;
        let params = std::str::from_utf8(params).ok()?;
        let fields: Vec<&str> = params.split(';').collect();
        match final_byte {
            b'A' | b'B' | b'C' | b'D' | b'H' | b'F' | b'P' | b'Q' | b'R' | b'S'
                if fields.len() == 2 && fields[0] == "1" =>
            {
                fields[1].parse().ok()
            }
            b'~' if fields.len() == 2 && fields[0] != "27" => fields[1].parse().ok(),
            b'~' if fields.len() == 3 && fields[0] == "27" => fields[1].parse().ok(),
            _ => None,
        }
    }

    fn kitty_modifier_param(bytes: &[u8]) -> Option<u32> {
        if classify(bytes).ok()? != Payload::Csi {
            return None;
        }
        let (_, params) = bytes[2..].split_last()?;
        let params = std::str::from_utf8(params).ok()?;
        let Some((_, modifier_and_rest)) = params.split_once(';') else {
            return Some(1);
        };
        modifier_and_rest.split([';', ':']).next()?.parse().ok()
    }

    fn escaped_bytes(bytes: Option<&[u8]>) -> String {
        match bytes {
            None => "None".into(),
            Some(bytes) => {
                let escaped: String = bytes
                    .iter()
                    .flat_map(|byte| std::ascii::escape_default(*byte).map(char::from))
                    .collect();
                format!("b\"{escaped}\"")
            }
        }
    }

    fn modifier_chord(mods: ModifiersState, key_name: &str) -> String {
        let mut parts = Vec::new();
        if mods.control_key() {
            parts.push("Ctrl");
        }
        if mods.alt_key() {
            parts.push("Alt");
        }
        if mods.shift_key() {
            parts.push("Shift");
        }
        if mods.super_key() {
            parts.push("Super");
        }
        parts.push(key_name);
        parts.join("+")
    }

    fn assert_well_formed(
        entry_point: &str,
        bytes: Option<&[u8]>,
        chord: &str,
        key_name: &str,
        mode: TermMode,
    ) {
        if let Some(bytes) = bytes
            && let Err(reason) = classify(bytes)
        {
            panic!(
                "{entry_point} emitted malformed bytes: {reason}; chord={chord}, key={key_name}, mode_bits={:#010x}, bytes={}",
                mode.bits(),
                escaped_bytes(Some(bytes))
            );
        }
    }

    #[test]
    fn every_legacy_entry_point_consults_the_super_guard() {
        let src = production_source();
        for signature in ["pub fn encode(", "pub fn encode_app_keypad("] {
            let body = src
                .split(signature)
                .nth(1)
                .and_then(|rest| rest.split("\n}").next())
                .unwrap_or_else(|| panic!("missing production body for {signature}"));
            assert!(
                body.contains("legacy_encodes_modifiers(mods)"),
                "{signature} must reject Super before emitting a legacy sequence"
            );
        }

        let kitty_body = src
            .split("fn kitty_modifier_bits(")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .expect("kitty_modifier_bits production body");
        assert!(
            kitty_body.contains("mods.super_key()"),
            "Kitty CSI-u must retain its real Super modifier bit"
        );

        // The two public event entry points are guarded by DELEGATION rather
        // than by their own Super check: they hand off to `encode` /
        // `encode_app_keypad`, which do check. That only holds while they build
        // no sequence of their own, so pin exactly that. Without this, an early
        // return added at the top of `encode_key_event` would leak a
        // Super-bearing legacy sequence from real GUI input while every guard
        // and the modifier sweep — which drives `encode_key_press` — stayed
        // green.
        for signature in [
            "pub fn encode_key_event(",
            "fn encode_kitty_key_event(",
            "fn encode_kitty_key_event_for_platform(",
        ] {
            let body = src
                .split(signature)
                .nth(1)
                .and_then(|rest| rest.split("\n}").next())
                .unwrap_or_else(|| panic!("missing production body for {signature}"));
            let introducer = ["\\x1b", "["].concat();
            assert!(
                !body.contains(&introducer) && !body.contains("\\x1bO"),
                "{signature} must delegate to the guarded encoders instead of \
                 building a legacy sequence itself"
            );
            assert!(
                body.contains("encode_app_keypad(")
                    || body.contains("encode(")
                    || (signature == "fn encode_kitty_key_event("
                        && body.contains("encode_kitty_key_event_for_platform(")),
                "{signature} must reach a guarded encoder"
            );
        }
    }

    #[test]
    fn legacy_encoding_is_well_formed_for_every_modifier_combination() {
        #[derive(Clone)]
        struct SweepKey {
            name: &'static str,
            key: Key,
            location: KeyLocation,
        }

        let named = |name, key| SweepKey {
            name,
            key: Key::Named(key),
            location: KeyLocation::Standard,
        };
        let character = |name, value: &'static str| SweepKey {
            name,
            key: Key::Character(value.into()),
            location: KeyLocation::Standard,
        };
        let numpad_character = |name, value: &'static str| SweepKey {
            name,
            key: Key::Character(value.into()),
            location: KeyLocation::Numpad,
        };
        let numpad_named = |name, key| SweepKey {
            name,
            key: Key::Named(key),
            location: KeyLocation::Numpad,
        };

        let keys = vec![
            named("ArrowUp", NamedKey::ArrowUp),
            named("ArrowDown", NamedKey::ArrowDown),
            named("ArrowLeft", NamedKey::ArrowLeft),
            named("ArrowRight", NamedKey::ArrowRight),
            named("Home", NamedKey::Home),
            named("End", NamedKey::End),
            named("PageUp", NamedKey::PageUp),
            named("PageDown", NamedKey::PageDown),
            named("Insert", NamedKey::Insert),
            named("Delete", NamedKey::Delete),
            named("F1", NamedKey::F1),
            named("F2", NamedKey::F2),
            named("F3", NamedKey::F3),
            named("F4", NamedKey::F4),
            named("F5", NamedKey::F5),
            named("F6", NamedKey::F6),
            named("F7", NamedKey::F7),
            named("F8", NamedKey::F8),
            named("F9", NamedKey::F9),
            named("F10", NamedKey::F10),
            named("F11", NamedKey::F11),
            named("F12", NamedKey::F12),
            named("Tab", NamedKey::Tab),
            named("Enter", NamedKey::Enter),
            named("Backspace", NamedKey::Backspace),
            named("Escape", NamedKey::Escape),
            named("Space", NamedKey::Space),
            character("a", "a"),
            character("i", "i"),
            character("z", "z"),
            character("G", "G"),
            character("1", "1"),
            character("2", "2"),
            character("8", "8"),
            character("0", "0"),
            character("[", "["),
            character("backslash", "\\"),
            character("]", "]"),
            character("^", "^"),
            character("_", "_"),
            character("/", "/"),
            character("?", "?"),
            character("@", "@"),
            character(",", ","),
            character("=", "="),
            character("é", "é"),
            numpad_character("Numpad0", "0"),
            numpad_character("Numpad1", "1"),
            numpad_character("Numpad2", "2"),
            numpad_character("Numpad3", "3"),
            numpad_character("Numpad4", "4"),
            numpad_character("Numpad5", "5"),
            numpad_character("Numpad6", "6"),
            numpad_character("Numpad7", "7"),
            numpad_character("Numpad8", "8"),
            numpad_character("Numpad9", "9"),
            numpad_character("Numpad+", "+"),
            numpad_character("Numpad-", "-"),
            numpad_character("Numpad*", "*"),
            numpad_character("Numpad/", "/"),
            numpad_character("Numpad.", "."),
            numpad_character("Numpad=", "="),
            numpad_named("NumpadEnter", NamedKey::Enter),
            numpad_named("NumpadArrowLeft", NamedKey::ArrowLeft),
            numpad_named("NumpadHome", NamedKey::Home),
            numpad_named("NumpadDelete", NamedKey::Delete),
        ];
        let legacy_modes = [
            TermMode::empty(),
            TermMode::APP_CURSOR,
            TermMode::APP_KEYPAD,
            TermMode::APP_CURSOR | TermMode::APP_KEYPAD,
            negotiated_modify_other_keys(0),
            negotiated_modify_other_keys(1),
            negotiated_modify_other_keys(2),
            TermMode::UNNEGOTIATED_MODIFIED_ENTER,
            TermMode::UNNEGOTIATED_MODIFIED_ENTER | negotiated_modify_other_keys(0),
        ];
        let kitty_modes = [
            TermMode::DISAMBIGUATE_ESC_CODES,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES,
            TermMode::REPORT_ALL_KEYS_AS_ESC,
            TermMode::REPORT_ALL_KEYS_AS_ESC
                | TermMode::REPORT_ALTERNATE_KEYS
                | TermMode::REPORT_ASSOCIATED_TEXT,
            TermMode::REPORT_EVENT_TYPES,
        ];

        for mask in 0..16 {
            let mut mods = ModifiersState::empty();
            if mask & 1 != 0 {
                mods |= ModifiersState::SHIFT;
            }
            if mask & 2 != 0 {
                mods |= ModifiersState::ALT;
            }
            if mask & 4 != 0 {
                mods |= ModifiersState::CONTROL;
            }
            if mask & 8 != 0 {
                mods |= ModifiersState::SUPER;
            }
            let expected_legacy_modifier = 1
                + u32::from(mods.shift_key())
                + 2 * u32::from(mods.alt_key())
                + 4 * u32::from(mods.control_key());

            for key in &keys {
                let chord = modifier_chord(mods, key.name);
                for mode in legacy_modes {
                    let outputs = [
                        ("encode", encode(&key.key, key.key.to_text(), mods, mode)),
                        (
                            "encode_app_keypad",
                            encode_app_keypad(&key.key, key.location, mods, mode),
                        ),
                        ("encode_key_press", encode_key_press(&key.key, mods, mode)),
                    ];

                    for (entry_point, output) in &outputs {
                        let bytes = output.as_deref();
                        assert_well_formed(entry_point, bytes, &chord, key.name, mode);
                        if mods.super_key() {
                            assert!(
                                output.is_none(),
                                "Super reached legacy {entry_point}; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(bytes)
                            );
                        }
                        // Every emitted Alt chord, Enter included, uses
                        // Kettle's xterm altSendsEscape-on policy.
                        if mods.alt_key()
                            && !mods.super_key()
                            && let Some(bytes) = bytes
                        {
                            assert_eq!(
                                bytes.first(),
                                Some(&0x1b),
                                "Alt output lacked its ESC prefix from {entry_point}; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(Some(bytes))
                            );
                        }
                        if let Some(param) = bytes.and_then(legacy_modifier_param) {
                            assert_eq!(
                                param,
                                expected_legacy_modifier,
                                "wrong legacy modifier parameter from {entry_point}; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(bytes)
                            );
                            assert!(
                                (1..=8).contains(&param),
                                "legacy modifier parameter out of range from {entry_point}; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(bytes)
                            );
                            assert_eq!(
                                (param - 1) & 8,
                                0,
                                "legacy modifier offset set xterm's Meta bit from {entry_point}; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(bytes)
                            );
                        }
                    }
                }

                for mode in kitty_modes {
                    let event = match &key.key {
                        Key::Character(text) if key.location == KeyLocation::Standard => {
                            character_event(
                                text.as_str(),
                                text.as_str(),
                                text.as_str(),
                                ElementState::Pressed,
                                false,
                            )
                        }
                        _ => {
                            let text = key.key.to_text().map(str::to_owned);
                            protocol_event(
                                key.key.clone(),
                                key.key.clone(),
                                text.as_deref(),
                                text.as_deref().unwrap_or_default(),
                                key.location,
                                ElementState::Pressed,
                                false,
                            )
                        }
                    };
                    let uses_kitty = kitty_event_uses_sequence(&event, mods, mode);
                    let output = encode_kitty_key_event(&event, mods, mode);
                    let bytes = output.as_deref();
                    assert_well_formed("encode_kitty_key_event", bytes, &chord, key.name, mode);

                    if uses_kitty {
                        let Some(bytes) = bytes else {
                            panic!(
                                "Kitty selected CSI-u but emitted nothing; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(None)
                            );
                        };
                        let Some(param) = kitty_modifier_param(bytes) else {
                            panic!(
                                "Kitty sequence has no effective modifier parameter; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                                key.name,
                                mode.bits(),
                                escaped_bytes(Some(bytes))
                            );
                        };
                        assert_eq!(
                            param - 1,
                            u32::from(kitty_modifier_bits(mods)),
                            "wrong Kitty modifier parameter; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                            key.name,
                            mode.bits(),
                            escaped_bytes(Some(bytes))
                        );
                    } else if mods.super_key() {
                        assert!(
                            output.is_none(),
                            "Kitty fallback leaked Super into legacy encoding; chord={chord}, key={}, mode_bits={:#010x}, bytes={}",
                            key.name,
                            mode.bits(),
                            escaped_bytes(bytes)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn kitty_shifted_turkish_i_uses_the_layout_identity() {
        let event = protocol_event(
            Key::Character("I".into()),
            Key::Character("\u{131}".into()),
            Some("I"),
            "I",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(
                &event,
                ModifiersState::SHIFT,
                TermMode::REPORT_ALL_KEYS_AS_ESC
            ),
            Some(b"\x1b[305;2u".to_vec()),
            "the primary code must be the layout's dotless i"
        );
    }

    #[test]
    fn kitty_disambiguates_control_and_escape_without_changing_plain_text() {
        let mode = TermMode::DISAMBIGUATE_ESC_CODES;
        let plain = character_event("a", "a", "a", ElementState::Pressed, false);
        assert_eq!(
            encode_kitty_key_event(&plain, ModifiersState::empty(), mode),
            Some(b"a".to_vec())
        );

        let control = protocol_event(
            Key::Character("a".into()),
            Key::Character("a".into()),
            Some("a"),
            "\u{1}",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(&control, ModifiersState::CONTROL, mode),
            Some(b"\x1b[97;5u".to_vec())
        );

        let escape = protocol_event(
            Key::Named(NamedKey::Escape),
            Key::Named(NamedKey::Escape),
            None,
            "\u{1b}",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(&escape, ModifiersState::empty(), mode),
            Some(b"\x1b[27u".to_vec())
        );
    }

    #[test]
    fn kitty_reports_repeat_release_and_modifier_sides() {
        let events = TermMode::REPORT_EVENT_TYPES;
        let repeat = character_event("a", "a", "a", ElementState::Pressed, true);
        assert_eq!(
            encode_kitty_key_event(&repeat, ModifiersState::empty(), events),
            Some(b"a".to_vec()),
            "text repeats stay text until report-all is requested"
        );
        let all_events = TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_EVENT_TYPES;
        assert_eq!(
            encode_kitty_key_event(&repeat, ModifiersState::empty(), all_events),
            Some(b"\x1b[97;1:2u".to_vec())
        );
        let release = character_event("a", "a", "", ElementState::Released, false);
        assert_eq!(
            encode_kitty_key_event(&release, ModifiersState::empty(), events),
            Some(b"\x1b[97;1:3u".to_vec())
        );

        let enter_release = protocol_event(
            Key::Named(NamedKey::Enter),
            Key::Named(NamedKey::Enter),
            None,
            "",
            KeyLocation::Standard,
            ElementState::Released,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(&enter_release, ModifiersState::empty(), events),
            None,
            "legacy Enter has no unambiguous release representation"
        );

        let left_shift_press = protocol_event(
            Key::Named(NamedKey::Shift),
            Key::Named(NamedKey::Shift),
            None,
            "",
            KeyLocation::Left,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(&left_shift_press, ModifiersState::SHIFT, all_events),
            Some(b"\x1b[57441;2u".to_vec())
        );
        let left_shift_release = KittyKeyEvent {
            state: ElementState::Released,
            ..left_shift_press
        };
        assert_eq!(
            encode_kitty_key_event(&left_shift_release, ModifiersState::empty(), all_events),
            Some(b"\x1b[57441;1:3u".to_vec())
        );
    }

    #[test]
    fn kitty_numpad_clear_press_and_release() {
        let mut event = protocol_event(
            Key::Named(NamedKey::Clear),
            Key::Named(NamedKey::Clear),
            None,
            "",
            KeyLocation::Numpad,
            ElementState::Pressed,
            false,
        );
        let mode = TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES;
        assert_eq!(
            encode_kitty_key_event(&event, ModifiersState::empty(), mode),
            Some(b"\x1b[57427u".to_vec()),
            "keypad begin must not disappear"
        );
        event.state = ElementState::Released;
        assert_eq!(
            encode_kitty_key_event(&event, ModifiersState::empty(), mode),
            Some(b"\x1b[57427;1:3u".to_vec())
        );
    }

    #[test]
    fn kitty_reports_alternate_keypad_function_and_associated_text_codes() {
        let alternate = TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_ALTERNATE_KEYS;
        let shifted = character_event("A", "a", "A", ElementState::Pressed, false);
        assert_eq!(
            encode_kitty_key_event(&shifted, ModifiersState::SHIFT, alternate),
            Some(b"\x1b[97:65;2u".to_vec())
        );

        let caps_like = character_event("A", "a", "A", ElementState::Pressed, false);
        assert_eq!(
            encode_kitty_key_event(&caps_like, ModifiersState::empty(), alternate),
            Some(b"\x1b[65u".to_vec()),
            "an uppercase logical key without Shift must not be lowercased"
        );

        let numpad = protocol_event(
            Key::Character("1".into()),
            Key::Character("1".into()),
            Some("1"),
            "1",
            KeyLocation::Numpad,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(
                &numpad,
                ModifiersState::empty(),
                TermMode::REPORT_ALL_KEYS_AS_ESC
            ),
            Some(b"\x1b[57400u".to_vec())
        );

        let f3 = protocol_event(
            Key::Named(NamedKey::F3),
            Key::Named(NamedKey::F3),
            None,
            "",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(
                &f3,
                ModifiersState::empty(),
                TermMode::DISAMBIGUATE_ESC_CODES
            ),
            Some(b"\x1b[13~".to_vec())
        );

        let associated = TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_ASSOCIATED_TEXT;
        let accented = character_event("é", "é", "é", ElementState::Pressed, false);
        assert_eq!(
            encode_kitty_key_event(&accented, ModifiersState::empty(), associated),
            Some(b"\x1b[233;1;233u".to_vec())
        );
        let grapheme = character_event("👩‍💻", "👩‍💻", "👩‍💻", ElementState::Pressed, false);
        assert_eq!(
            encode_kitty_key_event(&grapheme, ModifiersState::empty(), associated),
            Some(b"\x1b[0;1;128105:8205:128187u".to_vec())
        );
    }

    #[test]
    fn synthetic_control_chords_match_gui_protocol_events() {
        let mode = TermMode::REPORT_ALL_KEYS_AS_ESC
            | TermMode::REPORT_ALTERNATE_KEYS
            | TermMode::REPORT_ASSOCIATED_TEXT;

        let shifted_mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let gui_shifted = protocol_event(
            Key::Character("C".into()),
            Key::Character("c".into()),
            Some("\u{3}"),
            "\u{3}",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_key_press(&Key::Character("C".into()), shifted_mods, mode),
            encode_kitty_key_event(&gui_shifted, shifted_mods, mode),
            "Ctrl+Shift+C must preserve Shift and its alternate key"
        );

        let gui_control_space = protocol_event(
            Key::Named(NamedKey::Space),
            Key::Named(NamedKey::Space),
            Some("\0"),
            "\0",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_key_press(&Key::Named(NamedKey::Space), ModifiersState::CONTROL, mode),
            encode_kitty_key_event(&gui_control_space, ModifiersState::CONTROL, mode),
            "Ctrl+Space must omit C0 associated text in both paths"
        );
    }

    /// AppKit reports a function key's `characters` as a private-use code
    /// point (U+F700 for Up, U+F702 for Left, U+F729 for Home, U+F704 for F1).
    /// A key that produces no text has no associated text, so those code
    /// points must never reach the kitty sequence.
    #[test]
    fn kitty_function_keys_omit_platform_associated_text() {
        let mode = TermMode::REPORT_ALL_KEYS_AS_ESC | TermMode::REPORT_ASSOCIATED_TEXT;
        let appkit = |key: NamedKey, text: &str| {
            protocol_event(
                Key::Named(key),
                Key::Named(key),
                Some(text),
                text,
                KeyLocation::Standard,
                ElementState::Pressed,
                false,
            )
        };
        let cases = [
            (NamedKey::ArrowUp, "\u{F700}", &b"\x1b[A"[..]),
            (NamedKey::ArrowLeft, "\u{F702}", b"\x1b[D"),
            (NamedKey::ArrowRight, "\u{F703}", b"\x1b[C"),
            (NamedKey::Home, "\u{F729}", b"\x1b[H"),
            (NamedKey::End, "\u{F72B}", b"\x1b[F"),
            (NamedKey::PageUp, "\u{F72C}", b"\x1b[5~"),
            (NamedKey::Delete, "\u{F728}", b"\x1b[3~"),
            (NamedKey::F1, "\u{F704}", b"\x1b[P"),
        ];
        for (key, text, expected) in cases {
            let native = encode_kitty_key_event(&appkit(key, text), ModifiersState::empty(), mode);
            assert_eq!(native.as_deref(), Some(expected), "{key:?}");
            assert_eq!(
                native,
                encode_key_press(&Key::Named(key), ModifiersState::empty(), mode),
                "{key:?} must encode as the synthetic key does"
            );
        }

        let chord = ModifiersState::SUPER | ModifiersState::ALT;
        assert_eq!(
            encode_kitty_key_event(&appkit(NamedKey::ArrowLeft, "\u{F702}"), chord, mode),
            Some(b"\x1b[1;11D".to_vec()),
            "Cmd+Option+Left keeps its modifiers and drops the U+F702 text"
        );

        assert_eq!(
            encode_kitty_key_event(&appkit(NamedKey::Space, " "), ModifiersState::empty(), mode),
            Some(b"\x1b[32;1;32u".to_vec()),
            "a named key that types text keeps its associated text"
        );
    }

    #[test]
    fn kitty_pure_enhancement_flags_do_not_change_legacy_encoding() {
        let f3 = protocol_event(
            Key::Named(NamedKey::F3),
            Key::Named(NamedKey::F3),
            None,
            "",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            encode_kitty_key_event(
                &f3,
                ModifiersState::empty(),
                TermMode::REPORT_ALTERNATE_KEYS | TermMode::REPORT_ASSOCIATED_TEXT
            ),
            Some(b"\x1bOR".to_vec())
        );

        let plain = character_event("a", "a", "a", ElementState::Pressed, false);
        assert_eq!(
            encode_kitty_key_event(
                &plain,
                ModifiersState::empty(),
                TermMode::REPORT_ASSOCIATED_TEXT
            ),
            Some(b"a".to_vec())
        );

        let backspace = protocol_event(
            Key::Named(NamedKey::Backspace),
            Key::Named(NamedKey::Backspace),
            Some("\u{8}"),
            "\u{8}",
            KeyLocation::Standard,
            ElementState::Pressed,
            false,
        );
        assert!(!kitty_event_uses_sequence(
            &backspace,
            ModifiersState::empty(),
            TermMode::REPORT_EVENT_TYPES
        ));
        assert!(kitty_event_uses_sequence(
            &backspace,
            ModifiersState::CONTROL,
            TermMode::DISAMBIGUATE_ESC_CODES
        ));
        assert!(kitty_event_uses_sequence(
            &backspace,
            ModifiersState::empty(),
            TermMode::REPORT_ALL_KEYS_AS_ESC
        ));
    }

    #[test]
    fn paste_normalizes_and_brackets() {
        // Non-bracketed: every newline (CRLF or LF) collapses to a single CR so
        // the shell's line discipline can't auto-run interior/trailing lines.
        assert_eq!(paste_payload("a\r\nb\n", false), b"a\rb\r");
        let p = paste_payload("x\n", true);
        assert!(p.starts_with(b"\x1b[200~") && p.ends_with(b"\x1b[201~"));
    }

    #[test]
    fn legacy_xterm_v_control_and_meta_encodings_are_preserved() {
        let key = Key::Character("v".into());
        assert_eq!(
            encode(&key, Some("v"), ModifiersState::CONTROL, TermMode::empty()),
            Some(vec![0x16]),
            "legacy Ctrl+V must encode as C-v"
        );
        assert_eq!(
            encode(&key, Some("v"), ModifiersState::ALT, TermMode::empty()),
            Some(vec![0x1b, b'v']),
            "legacy Alt+V must encode as M-v"
        );
        assert_eq!(
            encode(
                &key,
                Some("v"),
                ModifiersState::CONTROL | ModifiersState::ALT,
                TermMode::empty()
            ),
            Some(vec![0x1b, 0x16]),
            "legacy Ctrl+Alt+V must encode as M-C-v"
        );
    }

    #[test]
    fn paste_bracketed_preserves_newlines() {
        // A multi-line bracketed paste must reach the application
        // (vim/IPython/node) with `\n` between lines, NOT `\r`. Rewriting `\n`
        // to CR here garbles every multi-line paste into an editor. The CR
        // normalization belongs to the non-bracketed path only.
        let p = paste_payload("line1\nline2\nline3", true);
        assert_eq!(p, b"\x1b[200~line1\nline2\nline3\x1b[201~");
        // CRLF input is collapsed to LF (consistency), never to CR.
        let q = paste_payload("a\r\nb\n", true);
        assert_eq!(q, b"\x1b[200~a\nb\n\x1b[201~");
        // No carriage returns leak into a bracketed body.
        assert!(
            !q[6..q.len() - 6].contains(&b'\r'),
            "bracketed body must not contain CR: {}",
            String::from_utf8_lossy(&q)
        );
    }

    #[test]
    fn bracketed_paste_neutralizes_every_escape_byte() {
        let text = "a\x1b[31mb\x1b]52;c;secret\x07\x1b\x1b[201~c";
        let payload = paste_payload(text, true);
        assert_eq!(payload.iter().filter(|byte| **byte == 0x1b).count(), 2);
        assert_eq!(&payload[..6], b"\x1b[200~");
        assert_eq!(&payload[payload.len() - 6..], b"\x1b[201~");
        assert_eq!(paste_payload("a\x1bb", false), b"a\x1bb");
    }

    #[test]
    fn paste_strips_injected_end_marker() {
        let p = paste_payload("evil\x1b[201~rm -rf /", true);
        // Only the wrapper's own terminator may remain.
        assert_eq!(
            p.windows(6).filter(|w| *w == b"\x1b[201~").count(),
            1,
            "embedded bracketed-paste end marker must be stripped"
        );
    }

    #[test]
    fn paste_strips_overlap_reconstructed_marker() {
        // A single left-to-right `.replace` pass leaves a marker that re-forms
        // across the splice seam.
        // `\x1b[20\x1b[201~1~` -> (strip inner `\x1b[201~`) -> `\x1b[201~`. The
        // sanitizer must leave exactly ONE closer (the wrapper's), because the
        // reconstructed one auto-runs the tail.
        let p = paste_payload("a\x1b[20\x1b[201~1~b", true);
        assert_eq!(
            p.windows(6).filter(|w| *w == b"\x1b[201~").count(),
            1,
            "overlap-reconstructed end marker must be stripped to the fixpoint"
        );
        let q = paste_payload("a\x1b[20\x1b[200~0~b", true);
        assert_eq!(
            q.windows(6).filter(|w| *w == b"\x1b[200~").count(),
            1,
            "overlap-reconstructed start marker must be stripped to the fixpoint"
        );
    }

    #[test]
    fn paste_marker_sanitizer_is_work_bounded_for_deep_nesting() {
        // Each inner removal reveals exactly one outer marker. A repeated
        // whole-string `.replace` implementation needs 100,000 passes over a
        // roughly 600 KiB clipboard; the stack sanitizer consumes it once.
        let depth = 100_000;
        let mut nested = String::with_capacity(depth * 6 + 6);
        for _ in 0..depth {
            nested.push_str("\x1b[20");
        }
        nested.push_str("\x1b[201~");
        for _ in 0..depth {
            nested.push_str("1~");
        }

        assert_eq!(
            paste_payload(&nested, false),
            b"",
            "deeply nested reconstructed markers must be removed"
        );
        assert_eq!(
            paste_payload(&nested, true),
            b"\x1b[200~\x1b[201~",
            "only Kettle's bracketed-paste wrapper may remain"
        );
    }

    #[test]
    fn paste_strips_injected_start_marker() {
        // Embedded `\x1b[200~` is the other half of the bracketed-paste
        // injection family: it can confuse shells into thinking they're
        // entering paste mode mid-way, so our real `\x1b[201~` at the end
        // doesn't actually exit paste mode. Defense in depth — Alacritty /
        // iTerm2 / WezTerm all strip both. Same shape as the close-marker
        // test above so the contract is documented in pairs.
        let p = paste_payload("evil\x1b[200~rm -rf /", true);
        assert_eq!(
            p.windows(6).filter(|w| *w == b"\x1b[200~").count(),
            1,
            "embedded bracketed-paste start marker must be stripped"
        );
        // Closing marker should still be exactly one (the wrapper's).
        assert_eq!(p.windows(6).filter(|w| *w == b"\x1b[201~").count(), 1);
        // Body between wrappers is the original text minus the marker.
        assert!(
            std::str::from_utf8(&p).unwrap().contains("evilrm -rf /"),
            "body after strip: {}",
            String::from_utf8_lossy(&p)
        );
    }

    #[test]
    fn paste_strips_the_c1_end_and_start_markers_in_every_mode() {
        for marker in ["\u{9b}201~", "\u{9b}200~"] {
            for bracketed in [false, true] {
                let payload = paste_payload(&format!("a{marker}b"), bracketed);
                let text = std::str::from_utf8(&payload).expect("valid UTF-8");
                assert!(!text.contains('\u{9b}'), "{marker:?} bracketed={bracketed}");
                assert_eq!(
                    text,
                    if bracketed {
                        "\x1b[200~ab\x1b[201~"
                    } else {
                        "ab"
                    },
                    "{marker:?}"
                );
            }
        }
        // Other C1 text is not a marker and is not the encoder's to remove.
        assert_eq!(
            paste_payload("a\u{9b}31mb", false),
            "a\u{9b}31mb".as_bytes()
        );
    }

    #[test]
    fn paste_strips_c1_markers_rebuilt_across_a_removed_byte() {
        // Removing the inner marker, an ESC or a signal byte joins the halves
        // of an outer C1 marker; only Kettle's own wrapper may remain.
        for text in [
            "a\u{9b}20\u{9b}201~1~b",
            "a\u{9b}20\x1b[201~1~b",
            "a\u{9b}20\x1b1~b",
            "a\u{9b}20\x031~b",
            "a\u{9b}2\x1a0\x1c1~b",
            "a\u{9b}20\u{9b}20\x030~1~b",
        ] {
            assert_eq!(
                paste_payload(text, true),
                b"\x1b[200~ab\x1b[201~",
                "{text:?}"
            );
        }
        assert_eq!(paste_payload("a\u{9b}20\u{9b}201~1~b", false), b"ab");
        let depth = 50_000;
        let mut nested = String::new();
        for _ in 0..depth {
            nested.push_str("\u{9b}20");
        }
        nested.push_str("\u{9b}201~");
        for _ in 0..depth {
            nested.push_str("1~");
        }
        assert_eq!(paste_payload(&nested, false), b"");
        assert_eq!(paste_payload(&nested, true), b"\x1b[200~\x1b[201~");
    }

    #[test]
    fn bracketed_paste_preserves_opening_marker_across_removed_c1_body() {
        for (text, delayed_suspend) in [
            ("\u{9b}20\x1b1~rm -rf /\n", false),
            ("\u{9b}20\x031~rm -rf /\n", false),
            ("\u{9b}2\x1a0\x1c1~rm -rf /\n", false),
            ("\u{9b}20\x1b0~rm -rf /\n", false),
            ("\u{9b}20\x191~rm -rf /\n", true),
        ] {
            let encoded = paste_payload_for(text, true, delayed_suspend);
            assert!(
                encoded.starts_with(b"\x1b[200~"),
                "opener lost for {text:?}: {encoded:?}"
            );
            assert!(
                encoded.ends_with(b"\x1b[201~"),
                "closer lost for {text:?}: {encoded:?}"
            );
            let inner = &encoded[6..encoded.len() - 6];
            for marker in super::PASTE_MARKERS {
                assert!(
                    !inner.windows(marker.len()).any(|w| w == marker),
                    "residual marker {marker:?} in {text:?}: {inner:?}"
                );
            }
        }
    }

    #[test]
    fn bracketed_paste_drops_each_signal_byte() {
        // 0x03 interrupt, 0x1A suspend, 0x1C quit: the terminal layer turns
        // each into a signal before the program reads the paste.
        for (byte, name) in [(0x03u8, "interrupt"), (0x1a, "suspend"), (0x1c, "quit")] {
            let text = format!("a{}b", char::from(byte));
            for delayed_suspend in [false, true] {
                assert_eq!(
                    paste_payload_for(&text, true, delayed_suspend),
                    b"\x1b[200~ab\x1b[201~",
                    "{name}"
                );
                // Outside bracketed paste the dialog asks first; the encoder
                // sends what the user confirmed.
                assert_eq!(
                    paste_payload_for(&text, false, delayed_suspend),
                    text.as_bytes(),
                    "{name}"
                );
            }
        }
        assert_eq!(
            paste_payload_for("a\x03b\x1a\x1c", true, false),
            b"\x1b[200~ab\x1b[201~"
        );
        // Tab, line breaks and the other C0 controls are the program's to read.
        assert_eq!(
            paste_payload_for("a\tb\nc\x04d\x15e", true, true),
            b"\x1b[200~a\tb\nc\x04d\x15e\x1b[201~"
        );
        // Multi-byte text around a dropped byte stays whole.
        assert_eq!(
            paste_payload_for("é\x03界", true, false),
            "\x1b[200~é界\x1b[201~".as_bytes()
        );
    }

    /// The encoder as it pushed every byte, kept to check that copying runs
    /// whole changes no output.
    fn byte_at_a_time_payload(text: &str, bracketed: bool, delayed_suspend: bool) -> Vec<u8> {
        let mut safe = Vec::new();
        let bytes = text.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            let byte = if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                index += 2;
                if bracketed { b'\n' } else { b'\r' }
            } else {
                let byte = bytes[index];
                index += 1;
                if !bracketed && byte == b'\n' {
                    b'\r'
                } else {
                    byte
                }
            };
            push_without_paste_markers(&mut safe, byte, 0);
        }
        if !bracketed {
            return safe;
        }
        let mut body = b"\x1b[200~".to_vec();
        for byte in safe
            .into_iter()
            .filter(|byte| !bracketed_paste_drops(*byte, delayed_suspend))
        {
            push_without_paste_markers(&mut body, byte, 6);
        }
        body.extend_from_slice(b"\x1b[201~");
        body
    }

    #[test]
    fn run_copying_encoder_matches_the_byte_at_a_time_encoder() {
        // Marker pieces, line endings, dropped bytes and plain text, mixed
        // so that markers nest, straddle dropped bytes and CRLF, and sit at
        // either end of the text.
        const PIECES: [&str; 18] = [
            "\x1b",
            "[",
            "2",
            "0",
            "1",
            "~",
            "\u{9b}",
            "\r",
            "\n",
            "\x03",
            "\x1a",
            "\x1c",
            "\x19",
            "a",
            "é",
            "\x1b[20",
            "\u{9b}20",
            "\x1b[201~",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut texts = vec![
            String::new(),
            "~".to_string(),
            "\r".to_string(),
            "a\r".to_string(),
            "~\x1b[200~~".to_string(),
            "a\x1b[20\x1b[201~1~b".to_string(),
            "x".repeat(70_000) + "\x1b[201~" + &"y\r\n".repeat(30_000),
        ];
        for _ in 0..4_000 {
            let len = (next() % 40) as usize;
            texts.push((0..len).map(|_| PIECES[(next() % 18) as usize]).collect());
        }
        for text in &texts {
            for (bracketed, delayed_suspend) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                assert_eq!(
                    paste_payload_for(text, bracketed, delayed_suspend),
                    byte_at_a_time_payload(text, bracketed, delayed_suspend),
                    "{text:?} bracketed={bracketed} delayed_suspend={delayed_suspend}"
                );
            }
        }
    }

    #[test]
    fn bracketed_paste_drops_the_delayed_suspend_byte_only_where_it_exists() {
        // 0x19 (Ctrl+Y) is the delayed-suspend character on macOS. Elsewhere
        // it is an ordinary byte (readline's yank) and is kept.
        assert_eq!(
            paste_payload_for("a\x19b", true, true),
            b"\x1b[200~ab\x1b[201~"
        );
        assert_eq!(
            paste_payload_for("a\x19b", true, false),
            b"\x1b[200~a\x19b\x1b[201~"
        );
        assert_eq!(paste_payload_for("a\x19b", false, true), b"a\x19b");
        assert_eq!(
            paste_payload("a\x19b", true),
            paste_payload_for("a\x19b", true, cfg!(target_os = "macos"))
        );
    }

    #[test]
    fn backspace_three_flavors() {
        use winit::keyboard::{Key, NamedKey};
        let no = ModifiersState::empty();
        let alt = ModifiersState::ALT;
        let ctrl = ModifiersState::CONTROL;
        let mode = TermMode::empty();
        // Plain → DEL (xterm; readline `backward-delete-char`).
        assert_eq!(
            encode(&Key::Named(NamedKey::Backspace), None, no, mode),
            Some(vec![0x7f])
        );
        // Alt+Backspace → ESC+DEL (readline `backward-kill-word`, M-DEL).
        assert_eq!(
            encode(&Key::Named(NamedKey::Backspace), None, alt, mode),
            Some(vec![0x1b, 0x7f])
        );
        // Ctrl+Backspace → BS (alacritty/xterm; VS Code-style delete-word
        // muscle memory works once the shell is told `\C-h` = kill-word).
        assert_eq!(
            encode(&Key::Named(NamedKey::Backspace), None, ctrl, mode),
            Some(vec![0x08])
        );
    }

    /// The four Alt tests below each pin only the unnegotiated case, but
    /// `modifyOtherKeys` changes these keys' shape entirely. An implementation
    /// that silently fell back to the legacy bytes at level 1 or 2 would keep
    /// every exact test green and satisfy the sweep (the fallback still starts
    /// with ESC). Pin the negotiated forms as their own contract.
    #[test]
    fn the_alt_chords_keep_their_modify_other_keys_forms_at_every_level() {
        let alt = ModifiersState::ALT;
        let ctrl_alt = ModifiersState::CONTROL | ModifiersState::ALT;
        for level in [1u8, 2] {
            let mode = negotiated_modify_other_keys(level);
            // CSI 27 ; <mod> ; <code> ~  — mod = 1 + 2*alt (+ 4*ctrl).
            assert_eq!(
                encode(&Key::Named(NamedKey::Tab), None, alt, mode),
                Some(b"\x1b[27;3;9~".to_vec()),
                "Alt+Tab at modifyOtherKeys {level}"
            );
            assert_eq!(
                encode(&Key::Character(" ".into()), Some(" "), ctrl_alt, mode),
                Some(b"\x1b[27;7;32~".to_vec()),
                "Ctrl+Alt+Space at modifyOtherKeys {level}"
            );
            assert_eq!(
                encode(&Key::Named(NamedKey::Escape), None, alt, mode),
                Some(b"\x1b[27;3;27~".to_vec()),
                "Alt+Escape at modifyOtherKeys {level}"
            );
        }

        // Backspace is deliberately not symmetric with the other three: it
        // passes `level_one_encodes = false`, so level 1 keeps the legacy
        // ESC+BS form and only level 2 takes the CSI 27 form. Its code is 8
        // (BS), not 127 (DEL) — the DEL byte is the *unmodified* encoding.
        assert_eq!(
            encode(
                &Key::Named(NamedKey::Backspace),
                None,
                ctrl_alt,
                negotiated_modify_other_keys(1),
            ),
            Some(b"\x1b\x08".to_vec()),
            "Ctrl+Alt+Backspace stays legacy at modifyOtherKeys 1"
        );
        assert_eq!(
            encode(
                &Key::Named(NamedKey::Backspace),
                None,
                ctrl_alt,
                negotiated_modify_other_keys(2),
            ),
            Some(b"\x1b[27;7;8~".to_vec()),
            "Ctrl+Alt+Backspace takes the CSI 27 form at modifyOtherKeys 2"
        );
    }

    #[test]
    fn alt_escape_matches_xterm_reference_for_alt_sends_escape() {
        // xterm ctlseqs, "Alt and Meta Keys": with altSendsEscape enabled,
        // Alt prefixes the key with ESC. Kettle's legacy Alt policy corresponds
        // to that resource setting.
        // https://invisible-island.net/xterm/ctlseqs/ctlseqs.html
        assert_eq!(
            encode(
                &Key::Named(NamedKey::Escape),
                None,
                ModifiersState::ALT,
                TermMode::empty(),
            ),
            Some(b"\x1b\x1b".to_vec()),
        );
    }

    #[test]
    fn alt_tab_matches_xterm_reference_for_alt_sends_escape() {
        // xterm ctlseqs, "Alt and Meta Keys": with altSendsEscape enabled,
        // Alt prefixes the key with ESC when modifyOtherKeys is disabled.
        // https://invisible-island.net/xterm/ctlseqs/ctlseqs.html
        assert_eq!(
            encode(
                &Key::Named(NamedKey::Tab),
                None,
                ModifiersState::ALT,
                TermMode::empty(),
            ),
            Some(b"\x1b\t".to_vec()),
        );
    }

    #[test]
    fn ctrl_alt_backspace_matches_xterm_reference_for_alt_sends_escape() {
        // xterm ctlseqs, "Alt and Meta Keys": altSendsEscape prefixes the
        // Control result, so Ctrl+Alt+Backspace is ESC followed by BS.
        // https://invisible-island.net/xterm/ctlseqs/ctlseqs.html
        let mods = ModifiersState::CONTROL | ModifiersState::ALT;
        assert_eq!(
            encode(
                &Key::Named(NamedKey::Backspace),
                None,
                mods,
                TermMode::empty(),
            ),
            Some(b"\x1b\x08".to_vec()),
        );
    }

    #[test]
    fn ctrl_alt_space_matches_xterm_reference_for_alt_sends_escape() {
        // xterm ctlseqs, "Alt and Meta Keys": altSendsEscape prefixes the
        // Control result, so Ctrl+Alt+Space is ESC followed by NUL.
        // https://invisible-island.net/xterm/ctlseqs/ctlseqs.html
        let mods = ModifiersState::CONTROL | ModifiersState::ALT;
        assert_eq!(
            encode(&Key::Named(NamedKey::Space), None, mods, TermMode::empty(),),
            Some(b"\x1b\0".to_vec()),
        );
    }

    #[test]
    fn ctrl_shift_tab_and_alt_shift_tab_match_xterm_reference_matrix() {
        // xterm's us-pc105 matrix encodes these as CSI 27;6;9~ and
        // CSI 27;4;9~ once modifyOtherKeys applies. Level zero keeps Kettle's
        // established CSI Z back-tab fallback.
        // https://invisible-island.net/xterm/modified-keys-us-pc105.html
        let tab = Key::Named(NamedKey::Tab);
        let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let alt_shift = ModifiersState::ALT | ModifiersState::SHIFT;
        let expected = [
            (b"\x1b[Z".as_slice(), b"\x1b[Z".as_slice()),
            (b"\x1b[27;6;9~".as_slice(), b"\x1b[27;4;9~".as_slice()),
            (b"\x1b[27;6;9~".as_slice(), b"\x1b[27;4;9~".as_slice()),
        ];

        for (level, (expected_ctrl, expected_alt)) in expected.into_iter().enumerate() {
            let mode = negotiated_modify_other_keys(level as u8);
            assert_eq!(
                encode(&tab, None, ctrl_shift, mode),
                Some(expected_ctrl.to_vec()),
                "Ctrl+Shift+Tab at modifyOtherKeys level {level}",
            );
            assert_eq!(
                encode(&tab, None, alt_shift, mode),
                Some(expected_alt.to_vec()),
                "Alt+Shift+Tab at modifyOtherKeys level {level}",
            );
        }

        assert_eq!(
            encode(&tab, None, ModifiersState::SHIFT, TermMode::empty(),),
            Some(b"\x1b[Z".to_vec()),
            "plain Shift+Tab must remain CSI Z",
        );
    }

    #[test]
    fn shift_numpad5_xterm_reference_is_resource_dependent() {
        // xterm keeps keypad modifier reporting behind modifyKeypadKeys and
        // formatKeypadKeys, both separate from DECKPAM. Kettle models neither,
        // so Shift+Numpad5 retains the traditional SS3 keypad sequence.
        // https://invisible-island.net/xterm/manpage/xterm.html
        assert_eq!(
            encode_app_keypad(
                &Key::Character("5".into()),
                KeyLocation::Numpad,
                ModifiersState::SHIFT,
                TermMode::APP_KEYPAD,
            ),
            Some(b"\x1bOu".to_vec()),
        );
    }

    #[test]
    fn ctrl_punctuation_emits_the_full_c0_row() {
        use winit::keyboard::{Key, SmolStr};
        let ctrl = ModifiersState::CONTROL;
        let mode = TermMode::empty();
        // Helper: encode a single-character key with Ctrl held.
        let enc = |c: &str| encode(&Key::Character(SmolStr::new(c)), None, ctrl, mode);
        // Letters: A → 0x01, M → 0x0D (carriage return), Z → 0x1A.
        assert_eq!(enc("a"), Some(vec![0x01]));
        assert_eq!(enc("m"), Some(vec![0x0D]));
        assert_eq!(enc("z"), Some(vec![0x1A]));
        // Punctuation row.
        assert_eq!(enc("@"), Some(vec![0x00]), "Ctrl+@ = NUL");
        assert_eq!(enc("["), Some(vec![0x1B]), "Ctrl+[ = ESC");
        assert_eq!(enc("\\"), Some(vec![0x1C]), "Ctrl+\\ = FS / SIGQUIT");
        assert_eq!(enc("]"), Some(vec![0x1D]), "Ctrl+] = GS");
        assert_eq!(
            enc("^"),
            Some(vec![0x1E]),
            "Ctrl+^ = RS (vim alt-buf, tmux)"
        );
        assert_eq!(enc("_"), Some(vec![0x1F]), "Ctrl+_ = US");
        assert_eq!(enc("/"), Some(vec![0x1F]), "Ctrl+/ = US (tmux/nano undo)");
    }

    /// Application-keypad mode (DECKPAM) makes unmodified
    /// numpad keys emit SS3 sequences; without it (and off the numpad) they send
    /// plain ASCII via the normal encoder.
    #[test]
    fn app_keypad_encodes_num_lock_off_navigation() {
        for (key, code) in [
            (NamedKey::Insert, b'p'),
            (NamedKey::End, b'q'),
            (NamedKey::ArrowDown, b'r'),
            (NamedKey::PageDown, b's'),
            (NamedKey::ArrowLeft, b't'),
            (NamedKey::Clear, b'u'),
            (NamedKey::ArrowRight, b'v'),
            (NamedKey::Home, b'w'),
            (NamedKey::ArrowUp, b'x'),
            (NamedKey::PageUp, b'y'),
            (NamedKey::Delete, b'n'),
        ] {
            assert_eq!(
                encode_app_keypad(
                    &Key::Named(key),
                    KeyLocation::Numpad,
                    ModifiersState::empty(),
                    TermMode::APP_KEYPAD
                ),
                Some(vec![0x1b, b'O', code]),
                "Num Lock-off {key:?} must retain its keypad identity"
            );
        }
    }

    #[test]
    fn app_keypad_emits_ss3_for_numpad() {
        use winit::keyboard::{Key, KeyLocation, NamedKey, SmolStr};
        let app = TermMode::APP_KEYPAD;
        let none = ModifiersState::empty();
        let np = KeyLocation::Numpad;
        let ch = |c: &str| Key::Character(SmolStr::new(c));

        // Digits 0–9 → ESC O p..y; operators/decimal/enter → their SS3 letters.
        assert_eq!(
            encode_app_keypad(&ch("0"), np, none, app),
            Some(b"\x1bOp".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&ch("9"), np, none, app),
            Some(b"\x1bOy".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&ch("."), np, none, app),
            Some(b"\x1bOn".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&ch("+"), np, none, app),
            Some(b"\x1bOk".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&ch("-"), np, none, app),
            Some(b"\x1bOm".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&ch("*"), np, none, app),
            Some(b"\x1bOj".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&ch("/"), np, none, app),
            Some(b"\x1bOo".to_vec())
        );
        assert_eq!(
            encode_app_keypad(&Key::Named(NamedKey::Enter), np, none, app),
            Some(b"\x1bOM".to_vec())
        );

        // Not applicable: mode off, not on the numpad, or an unsupported
        // modifier.
        assert_eq!(
            encode_app_keypad(&ch("5"), np, none, TermMode::empty()),
            None
        );
        assert_eq!(
            encode_app_keypad(&ch("5"), KeyLocation::Standard, none, app),
            None
        );
        assert_eq!(
            encode_app_keypad(&ch("5"), np, ModifiersState::CONTROL, app),
            None
        );
        assert_eq!(
            encode_app_keypad(&ch("5"), np, ModifiersState::SUPER, app),
            None
        );
        // The plain number row (Standard location) still goes through `encode`.
        let mode = TermMode::empty();
        assert_eq!(encode(&ch("5"), Some("5"), none, mode), Some(b"5".to_vec()));
    }

    #[test]
    fn legacy_character_preserves_unmatched_dead_key_text() {
        let key = Key::Character("b".into());
        assert_eq!(
            encode(&key, Some("^b"), ModifiersState::empty(), TermMode::empty()),
            Some(b"^b".to_vec())
        );
        assert_eq!(
            encode(&key, None, ModifiersState::empty(), TermMode::empty()),
            Some(b"b".to_vec())
        );
        assert_eq!(
            encode(&key, Some("b"), ModifiersState::CONTROL, TermMode::empty()),
            Some(vec![0x02])
        );
    }

    /// The space bar comes through as NamedKey::Space, so the
    /// Ctrl+@/Ctrl+Space → NUL rule has to be handled there, not only in the
    /// Ctrl-punctuation table (which Space never reaches).
    #[test]
    fn ctrl_space_emits_nul() {
        use winit::keyboard::{Key, NamedKey};
        let mode = TermMode::empty();
        let sp = || Key::Named(NamedKey::Space);
        // Plain space → 0x20.
        assert_eq!(
            encode(&sp(), None, ModifiersState::empty(), mode),
            Some(vec![b' '])
        );
        // Ctrl+Space → NUL (emacs/readline set-mark, tmux/vim C-SPC).
        assert_eq!(
            encode(&sp(), None, ModifiersState::CONTROL, mode),
            Some(vec![0x00])
        );
        // Alt+Space → ESC + space (xterm meta convention).
        assert_eq!(
            encode(&sp(), None, ModifiersState::ALT, mode),
            Some(vec![0x1b, b' '])
        );
    }

    #[test]
    fn windows_altgr_kitty_modes() {
        let event = character_event("@", "q", "@", ElementState::Pressed, false);
        let mods = ModifiersState::CONTROL | ModifiersState::ALT;
        for (mode, expected) in [
            (TermMode::DISAMBIGUATE_ESC_CODES, b"@".as_slice()),
            (TermMode::REPORT_ALL_KEYS_AS_ESC, b"\x1b[64u".as_slice()),
        ] {
            assert_eq!(
                encode_kitty_key_event_for_platform(&event, mods, mode, true),
                Some(expected.to_vec()),
                "AltGr must retain its composed text without Ctrl+Alt"
            );
            assert_eq!(
                encode_kitty_key_event_for_platform(
                    &synthetic_key_event(&Key::Character("@".into()), mods),
                    mods,
                    mode,
                    true
                ),
                Some(b"\x1b[64;7u".to_vec())
            );
        }
    }

    #[test]
    fn windows_altgr_substitute_uses_layout_identity() {
        let ctrl_alt = ModifiersState::CONTROL | ModifiersState::ALT;
        for (logical, base, text, expected) in [
            ("@", "q", "@", b"@".as_slice()),
            ("a", "a", "a", b"\x1b\x01".as_slice()),
            ("A", "a", "A", b"\x1b\x01".as_slice()),
        ] {
            let event = character_event(logical, base, text, ElementState::Pressed, false);
            let mods = legacy_event_modifiers(
                &event.logical_key,
                &event.key_without_modifiers,
                event.text.as_deref(),
                ctrl_alt,
                true,
            );
            assert_eq!(
                encode(
                    &event.logical_key,
                    event.text.as_deref(),
                    mods,
                    TermMode::empty()
                ),
                Some(expected.to_vec())
            );
        }
    }

    /// `Ctrl+Alt+<char>` is xterm's Meta+Control form: ESC then the C0 code.
    ///
    /// If Control were dropped, the chord would send ESC plus the literal
    /// character, which for four characters is a bare CSI / OSC / APC / DCS
    /// opener, and the terminal would consume whatever the user typed next as
    /// parameters.
    #[test]
    fn ctrl_alt_characters_keep_control_and_never_emit_a_bare_introducer() {
        use winit::keyboard::Key;

        let mode = TermMode::empty();
        let ctrl_alt = ModifiersState::CONTROL | ModifiersState::ALT;
        let encode_char = |c: char, mods: ModifiersState| -> Vec<u8> {
            let key = Key::Character(c.to_string().into());
            encode(&key, None, mods, mode).unwrap_or_else(|| panic!("{c} encodes"))
        };

        for (c, code) in [
            ('a', 0x01_u8),
            ('f', 0x06),
            ('b', 0x02),
            ('k', 0x0b),
            ('v', 0x16),
            // The four where ESC plus the literal character opens a sequence.
            ('[', 0x1b), // CSI
            (']', 0x1d), // OSC
            ('_', 0x1f), // APC
            ('p', 0x10), // DCS, reached as Ctrl+Alt+Shift+P
        ] {
            // Precondition: plain Ctrl already produces this C0 code, so the
            // Alt case below is asserting a real relationship rather than a
            // restated constant.
            assert_eq!(
                encode_char(c, ModifiersState::CONTROL),
                vec![code],
                "Ctrl+{c} must be its C0 code"
            );
            assert_eq!(
                encode_char(c, ctrl_alt),
                vec![0x1b, code],
                "Ctrl+Alt+{c} must be ESC followed by the C0 code, not ESC {c}"
            );
        }

        // Never ESC plus the literal character, which would open a sequence.
        for introducer in ['[', ']', '_'] {
            assert_ne!(
                encode_char(introducer, ctrl_alt),
                vec![0x1b, introducer as u8],
                "Ctrl+Alt+{introducer} must not write a bare introducer"
            );
        }

        // A character with no C0 code keeps its printable-Meta behaviour, so
        // an AltGr-produced glyph on an international layout is untouched.
        assert_eq!(
            encode_char('é', ctrl_alt),
            {
                let mut expected = vec![0x1b];
                expected.extend_from_slice("é".as_bytes());
                expected
            },
            "a character outside the C0 table stays printable Meta input"
        );

        // A chord that committed no printable text still takes the table, so
        // the composition check does not switch the table off.
        assert_eq!(
            encode(
                &Key::Character("a".to_string().into()),
                None,
                ctrl_alt,
                mode
            ),
            Some(vec![0x1b, 0x01])
        );
        // Nor is the platform echoing the base character a composition: the
        // committed text has to DIFFER from the logical key. Printability
        // alone would have flattened every `Ctrl+Alt+<letter>` on Windows,
        // where the text is usually the letter itself.
        assert_eq!(
            encode(
                &Key::Character("a".to_string().into()),
                Some("a"),
                ctrl_alt,
                mode
            ),
            Some(vec![0x1b, 0x01])
        );
        assert_eq!(
            encode(
                &Key::Character("A".to_string().into()),
                Some("a"),
                ctrl_alt,
                mode
            ),
            Some(vec![0x1b, 0x01]),
            "a case-only difference is not a composition either"
        );
        // A committed CONTROL character is not composition — that is just the
        // platform echoing the chord back, and the table still applies.
        assert_eq!(
            encode(
                &Key::Character("a".to_string().into()),
                Some("\u{1}"),
                ctrl_alt,
                mode
            ),
            Some(vec![0x1b, 0x01])
        );
    }

    #[test]
    fn xterm_modifier_table() {
        // xterm's legacy modifier parameter is 1 = none, +1 shift, +2 alt,
        // +4 ctrl. Its +8 Meta bit is not the Super/Command key.
        assert_eq!(legacy_xterm_modifier(ModifiersState::empty()), 1);
        assert_eq!(legacy_xterm_modifier(ModifiersState::SHIFT), 2);
        assert_eq!(legacy_xterm_modifier(ModifiersState::ALT), 3);
        assert_eq!(legacy_xterm_modifier(ModifiersState::CONTROL), 5);
        assert_eq!(
            legacy_xterm_modifier(ModifiersState::CONTROL | ModifiersState::SHIFT),
            6
        );
        assert_eq!(
            legacy_xterm_modifier(ModifiersState::CONTROL | ModifiersState::ALT),
            7
        );
        assert_eq!(legacy_xterm_modifier(ModifiersState::SUPER), 1);
        assert_eq!(
            legacy_xterm_modifier(
                ModifiersState::SUPER | ModifiersState::CONTROL | ModifiersState::ALT
            ),
            7
        );
    }

    #[test]
    fn encode_modifies_named_keys_per_xterm() {
        use winit::keyboard::{Key, NamedKey};
        let no = ModifiersState::empty();
        let ctrl = ModifiersState::CONTROL;
        let alt = ModifiersState::ALT;
        let shift = ModifiersState::SHIFT;
        let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let super_key = ModifiersState::SUPER;
        let super_alt = ModifiersState::SUPER | ModifiersState::ALT;
        let mode = TermMode::empty();

        // Unmodified arrows keep the legacy `CSI A..D`; modified switch to
        // `CSI 1;<m><letter>`. `Ctrl+Right` is "skip word" in bash/zsh/vim.
        assert_eq!(
            encode(&Key::Named(NamedKey::ArrowRight), None, no, mode),
            Some(b"\x1b[C".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::ArrowRight), None, ctrl, mode),
            Some(b"\x1b[1;5C".to_vec()),
            "Ctrl+ArrowRight must be CSI 1;5C (xterm modifyCursorKeys)"
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::ArrowUp), None, alt, mode),
            Some(b"\x1b[1;3A".to_vec()),
            "an edge-fallen-through Alt+Up must retain the xterm Alt modifier"
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::ArrowLeft), None, ctrl_shift, mode),
            Some(b"\x1b[1;6D".to_vec()),
            "Ctrl+Shift+ArrowLeft must be CSI 1;6D"
        );
        for (name, key, mods) in [
            ("Cmd+Up", NamedKey::ArrowUp, super_key),
            ("Cmd+Option+Up", NamedKey::ArrowUp, super_alt),
            ("Cmd+Left", NamedKey::ArrowLeft, super_key),
            ("Cmd+Right", NamedKey::ArrowRight, super_key),
            ("Cmd+F1", NamedKey::F1, super_key),
            ("Cmd+Delete", NamedKey::Delete, super_key),
            ("Cmd+PageUp", NamedKey::PageUp, super_key),
        ] {
            for mode in [TermMode::empty(), TermMode::APP_CURSOR] {
                assert_eq!(
                    encode(&Key::Named(key), None, mods, mode),
                    None,
                    "{name} must not use a legacy xterm sequence in {mode:?}"
                );
            }
        }

        // App-cursor mode (DECCKM) only changes the *unmodified* form;
        // modified still uses CSI so vim's arrows-in-insert work.
        let app = TermMode::APP_CURSOR;
        assert_eq!(
            encode(&Key::Named(NamedKey::ArrowUp), None, no, app),
            Some(b"\x1bOA".to_vec()),
            "DECCKM: bare arrows use SS3"
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::ArrowUp), None, ctrl, app),
            Some(b"\x1b[1;5A".to_vec()),
            "DECCKM: modified arrows stay CSI"
        );

        // Tilde-form nav: Delete / Insert / PageUp / PageDown, modified
        // inserts `;<m>` before `~`. `Ctrl+Delete` = delete-word.
        assert_eq!(
            encode(&Key::Named(NamedKey::Delete), None, no, mode),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::Delete), None, ctrl, mode),
            Some(b"\x1b[3;5~".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::PageUp), None, shift, mode),
            Some(b"\x1b[5;2~".to_vec())
        );

        // F1..F4 switch SS3 → CSI when modified; F5..F12 stay tilde.
        assert_eq!(
            encode(&Key::Named(NamedKey::F1), None, no, mode),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::F1), None, ctrl, mode),
            Some(b"\x1b[1;5P".to_vec()),
            "Ctrl+F1 must be CSI 1;5P (not SS3)"
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::F5), None, ctrl, mode),
            Some(b"\x1b[15;5~".to_vec())
        );

        // Shift+Tab = `CSI Z` back-tab (readline reverse-field nav, fzf).
        assert_eq!(
            encode(&Key::Named(NamedKey::Tab), None, no, mode),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            encode(&Key::Named(NamedKey::Tab), None, shift, mode),
            Some(b"\x1b[Z".to_vec()),
            "Shift+Tab must be back-tab CSI Z"
        );
    }

    #[test]
    fn legacy_encoding_has_no_super_representation() {
        struct Chord {
            name: &'static str,
            key: Key,
            location: KeyLocation,
            required_mode: TermMode,
        }

        let standard = KeyLocation::Standard;
        let chords = [
            Chord {
                name: "Cmd+Option+Up",
                key: Key::Named(NamedKey::ArrowUp),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Left",
                key: Key::Named(NamedKey::ArrowLeft),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Right",
                key: Key::Named(NamedKey::ArrowRight),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+E",
                key: Key::Character("e".into()),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Enter",
                key: Key::Named(NamedKey::Enter),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Escape",
                key: Key::Named(NamedKey::Escape),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Space",
                key: Key::Named(NamedKey::Space),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Backspace",
                key: Key::Named(NamedKey::Backspace),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Tab",
                key: Key::Named(NamedKey::Tab),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+F5",
                key: Key::Named(NamedKey::F5),
                location: standard,
                required_mode: TermMode::empty(),
            },
            Chord {
                name: "Cmd+Numpad5",
                key: Key::Character("5".into()),
                location: KeyLocation::Numpad,
                required_mode: TermMode::APP_KEYPAD,
            },
        ];

        for base_mode in [
            TermMode::empty(),
            negotiated_modify_other_keys(1),
            negotiated_modify_other_keys(2),
        ] {
            for chord in &chords {
                let mode = base_mode | chord.required_mode;
                let mods = if chord.name == "Cmd+Option+Up" {
                    ModifiersState::SUPER | ModifiersState::ALT
                } else {
                    ModifiersState::SUPER
                };
                let encoded = encode_app_keypad(&chord.key, chord.location, mods, mode)
                    .or_else(|| encode(&chord.key, None, mods, mode));
                assert_eq!(
                    encoded,
                    None,
                    "{} must be silent in legacy mode bits {:#010x}",
                    chord.name,
                    mode.bits()
                );
            }
        }
    }

    #[test]
    fn super_reaches_applications_only_through_kitty_csi_u() {
        let super_alt = ModifiersState::SUPER | ModifiersState::ALT;
        let up = Key::Named(NamedKey::ArrowUp);
        assert_eq!(
            encode_key_press(&up, super_alt, TermMode::empty()),
            None,
            "Cmd+Option+Up has no legacy representation"
        );
        assert_eq!(
            encode_key_press(&up, super_alt, TermMode::DISAMBIGUATE_ESC_CODES),
            Some(b"\x1b[1;11A".to_vec())
        );
        assert_eq!(
            encode_key_press(
                &Key::Character("e".into()),
                ModifiersState::SUPER,
                TermMode::DISAMBIGUATE_ESC_CODES,
            ),
            Some(b"\x1b[101;9u".to_vec())
        );
    }

    #[test]
    fn enter_quartet_stays_pairwise_distinct_where_the_shipped_table_promises_it() {
        let enter = Key::Named(NamedKey::Enter);
        let rows = [
            (
                "negotiated xterm level 2",
                negotiated_modify_other_keys(2),
                [
                    b"\r".as_slice(),
                    b"\x1b[27;2;13~".as_slice(),
                    b"\x1b[27;5;13~".as_slice(),
                    b"\x1b[27;3;13~".as_slice(),
                ],
            ),
            (
                "Kitty disambiguation",
                TermMode::DISAMBIGUATE_ESC_CODES,
                [
                    b"\r".as_slice(),
                    b"\x1b[13;2u".as_slice(),
                    b"\x1b[13;5u".as_slice(),
                    b"\x1b[13;3u".as_slice(),
                ],
            ),
        ];
        let modifiers = [
            ModifiersState::empty(),
            ModifiersState::SHIFT,
            ModifiersState::CONTROL,
            ModifiersState::ALT,
        ];

        for (row, mode, expected) in rows {
            let outputs = modifiers.map(|mods| {
                encode_key_press(&enter, mods, mode).expect("Enter quartet must encode")
            });
            assert_eq!(
                outputs[0], b"\r",
                "plain Enter must remain CR in the {row} row"
            );
            for (index, expected) in expected.into_iter().enumerate() {
                assert_eq!(
                    outputs[index], expected,
                    "Enter table mismatch in the {row} row at modifier index {index}"
                );
            }
            for left in 0..outputs.len() {
                for right in left + 1..outputs.len() {
                    assert_ne!(
                        outputs[left], outputs[right],
                        "Enter outputs collided in the {row} row at indexes {left} and {right}"
                    );
                }
            }
        }
    }

    #[test]
    fn modify_other_keys_return_matrix_matches_xterm_at_every_level() {
        struct ReturnRow {
            name: &'static str,
            mods: ModifiersState,
            expected: [&'static [u8]; 3],
        }

        let enter = Key::Named(NamedKey::Enter);
        let rows = [
            ReturnRow {
                name: "Shift",
                mods: ModifiersState::SHIFT,
                expected: [b"\r", b"\r", b"\x1b[27;2;13~"],
            },
            // Below level 1 Alt is an ESC prefix, as for every legacy key.
            ReturnRow {
                name: "Alt",
                mods: ModifiersState::ALT,
                expected: [b"\x1b\r", b"\x1b[27;3;13~", b"\x1b[27;3;13~"],
            },
            ReturnRow {
                name: "Shift+Alt",
                mods: ModifiersState::SHIFT | ModifiersState::ALT,
                expected: [b"\x1b\r", b"\x1b[27;4;13~", b"\x1b[27;4;13~"],
            },
            ReturnRow {
                name: "Control",
                mods: ModifiersState::CONTROL,
                expected: [b"\r", b"\x1b[27;5;13~", b"\x1b[27;5;13~"],
            },
        ];

        for row in rows {
            for (level, expected) in row.expected.into_iter().enumerate() {
                assert_eq!(
                    encode_key_press(&enter, row.mods, negotiated_modify_other_keys(level as u8),),
                    Some(expected.to_vec()),
                    "{}+Return at modifyOtherKeys level {level}",
                    row.name,
                );
            }
        }
    }

    #[test]
    fn modify_other_keys_tab_and_ctrl_i_matrix() {
        let tab = Key::Named(NamedKey::Tab);
        let ctrl_i = Key::Character("i".into());

        for level in 0..=2 {
            let mode = negotiated_modify_other_keys(level);
            let encoded_tab = encode_key_press(&tab, ModifiersState::empty(), mode);
            let encoded_ctrl_i = encode_key_press(&ctrl_i, ModifiersState::CONTROL, mode);
            let expected_ctrl_i = if level == 2 {
                b"\x1b[27;5;105~".as_slice()
            } else {
                b"\t".as_slice()
            };

            assert_eq!(encoded_tab, Some(b"\t".to_vec()));
            assert_eq!(encoded_ctrl_i, Some(expected_ctrl_i.to_vec()));
            assert_eq!(encoded_ctrl_i == encoded_tab, level < 2);
            assert_eq!(
                encode_key_press(&tab, ModifiersState::SHIFT, mode),
                Some(b"\x1b[Z".to_vec()),
                "Shift+Tab stays the edit-key sequence at level {level}",
            );

            let expected_ctrl_tab = if level == 0 {
                b"\t".as_slice()
            } else {
                b"\x1b[27;5;9~".as_slice()
            };
            assert_eq!(
                encode_key_press(&tab, ModifiersState::CONTROL, mode),
                Some(expected_ctrl_tab.to_vec()),
            );
        }
    }

    #[test]
    fn plain_modify_other_keys_inputs_stay_legacy_at_every_level() {
        let keys = [
            (Key::Named(NamedKey::Enter), b"\r".as_slice()),
            (Key::Named(NamedKey::Tab), b"\t".as_slice()),
            (Key::Named(NamedKey::Backspace), b"\x7f".as_slice()),
            (Key::Named(NamedKey::Escape), b"\x1b".as_slice()),
            (Key::Named(NamedKey::Space), b" ".as_slice()),
            (Key::Character("a".into()), b"a".as_slice()),
        ];

        for level in 0..=2 {
            let mode = negotiated_modify_other_keys(level);
            for (key, expected) in &keys {
                assert_eq!(
                    encode_key_press(key, ModifiersState::empty(), mode),
                    Some(expected.to_vec()),
                    "plain {key:?} changed at level {level}",
                );
            }
        }
    }

    #[test]
    fn modify_other_keys_covers_named_and_ascii_legacy_inputs() {
        let level_zero = negotiated_modify_other_keys(0);
        let level_one = negotiated_modify_other_keys(1);
        let level_two = negotiated_modify_other_keys(2);

        let backspace = Key::Named(NamedKey::Backspace);
        assert_eq!(
            encode_key_press(&backspace, ModifiersState::ALT, level_zero),
            Some(b"\x1b\x7f".to_vec())
        );
        assert_eq!(
            encode_key_press(&backspace, ModifiersState::ALT, level_one),
            Some(b"\x1b\x7f".to_vec())
        );
        assert_eq!(
            encode_key_press(&backspace, ModifiersState::ALT, level_two),
            Some(b"\x1b[27;3;8~".to_vec())
        );
        assert_eq!(
            encode_key_press(&backspace, ModifiersState::CONTROL, level_two),
            Some(b"\x08".to_vec()),
            "xterm retains the exact Ctrl+Backspace alias at level two",
        );

        let escape = Key::Named(NamedKey::Escape);
        assert_eq!(
            encode_key_press(&escape, ModifiersState::SHIFT, level_one),
            Some(b"\x1b".to_vec())
        );
        assert_eq!(
            encode_key_press(&escape, ModifiersState::ALT, level_one),
            Some(b"\x1b[27;3;27~".to_vec())
        );
        assert_eq!(
            encode_key_press(&escape, ModifiersState::SHIFT, level_two),
            Some(b"\x1b[27;2;27~".to_vec())
        );

        let space = Key::Named(NamedKey::Space);
        assert_eq!(
            encode_key_press(&space, ModifiersState::CONTROL, level_one),
            Some(b"\0".to_vec())
        );
        assert_eq!(
            encode_key_press(&space, ModifiersState::CONTROL, level_two),
            Some(b"\x1b[27;5;32~".to_vec())
        );
        assert_eq!(
            encode_key_press(&space, ModifiersState::ALT, level_one),
            Some(b"\x1b[27;3;32~".to_vec())
        );

        let a = Key::Character("a".into());
        assert_eq!(
            encode_key_press(&a, ModifiersState::CONTROL, level_one),
            Some(b"\x01".to_vec())
        );
        assert_eq!(
            encode_key_press(&a, ModifiersState::CONTROL, level_two),
            Some(b"\x1b[27;5;97~".to_vec())
        );
        assert_eq!(
            encode_key_press(&a, ModifiersState::ALT, level_one),
            Some(b"\x1b[27;3;97~".to_vec())
        );

        let comma = Key::Character(",".into());
        assert_eq!(
            encode_key_press(&comma, ModifiersState::CONTROL, level_one),
            Some(b"\x1b[27;5;44~".to_vec())
        );
        let two = Key::Character("2".into());
        assert_eq!(
            encode_key_press(&two, ModifiersState::CONTROL, level_one),
            Some(b"\0".to_vec())
        );
        assert_eq!(
            encode_key_press(&two, ModifiersState::CONTROL, level_two),
            Some(b"\x1b[27;5;50~".to_vec())
        );

        let shifted_bracket = Key::Character("}".into());
        let shifted_control = ModifiersState::SHIFT | ModifiersState::CONTROL;
        assert_eq!(
            encode_key_press(&shifted_bracket, shifted_control, level_zero),
            Some(b"\x1d".to_vec())
        );
        assert_eq!(
            encode_key_press(&shifted_bracket, shifted_control, level_one),
            Some(b"\x1d".to_vec())
        );
        assert_eq!(
            encode_key_press(&shifted_bracket, shifted_control, level_two),
            Some(b"\x1b[27;6;125~".to_vec())
        );

        let upper_a = Key::Character("A".into());
        assert_eq!(
            encode_key_press(&upper_a, ModifiersState::SHIFT, level_one),
            Some(b"A".to_vec())
        );
        assert_eq!(
            encode_key_press(&upper_a, ModifiersState::SHIFT, level_two),
            Some(b"\x1b[27;2;65~".to_vec())
        );
    }

    #[test]
    fn modified_enter_fallback_applies_only_before_negotiation() {
        let enter = Key::Named(NamedKey::Enter);
        let fallback = TermMode::UNNEGOTIATED_MODIFIED_ENTER;

        for (mods, expected, negotiated) in [
            (
                ModifiersState::SHIFT,
                b"\x1b[27;2;13~".as_slice(),
                b"\r".as_slice(),
            ),
            (
                ModifiersState::CONTROL,
                b"\x1b[27;5;13~".as_slice(),
                b"\r".as_slice(),
            ),
            // Without the fallback, Alt is an ESC prefix.
            (
                ModifiersState::ALT,
                b"\x1b[27;3;13~".as_slice(),
                b"\x1b\r".as_slice(),
            ),
        ] {
            assert_eq!(
                encode_key_press(&enter, mods, fallback),
                Some(expected.to_vec())
            );
            assert_eq!(
                encode_key_press(
                    &enter,
                    mods,
                    fallback | TermMode::MODIFY_OTHER_KEYS_NEGOTIATED,
                ),
                Some(negotiated.to_vec())
            );
        }
        assert_eq!(
            encode_key_press(&enter, ModifiersState::SHIFT, TermMode::empty()),
            Some(b"\r".to_vec())
        );
    }

    #[test]
    fn enter_sends_cr_lf_under_linefeed_newline_mode() {
        let enter = Key::Named(NamedKey::Enter);
        let lnm = TermMode::LINE_FEED_NEW_LINE;
        assert_eq!(
            encode_key_press(&enter, ModifiersState::empty(), lnm),
            Some(b"\r\n".to_vec())
        );
        // Alt keeps its ESC CR newline chord. The kitty protocol's
        // disambiguate level sends Return's legacy bytes, LNM included.
        assert_eq!(
            encode_key_press(&enter, ModifiersState::ALT, lnm),
            Some(b"\x1b\r".to_vec())
        );
        assert_eq!(
            encode_key_press(
                &enter,
                ModifiersState::empty(),
                lnm | TermMode::DISAMBIGUATE_ESC_CODES
            ),
            Some(b"\r\n".to_vec())
        );
    }

    #[test]
    fn kitty_enter_encoding_wins_over_every_modify_other_keys_level() {
        let enter = Key::Named(NamedKey::Enter);
        for level in 0..=2 {
            let mode = negotiated_modify_other_keys(level)
                | TermMode::UNNEGOTIATED_MODIFIED_ENTER
                | TermMode::DISAMBIGUATE_ESC_CODES;
            let outputs = [
                encode_key_press(&enter, ModifiersState::empty(), mode).unwrap(),
                encode_key_press(&enter, ModifiersState::SHIFT, mode).unwrap(),
                encode_key_press(&enter, ModifiersState::CONTROL, mode).unwrap(),
                encode_key_press(&enter, ModifiersState::ALT, mode).unwrap(),
            ];

            assert_eq!(outputs[0], b"\r");
            assert_eq!(outputs[1], b"\x1b[13;2u");
            assert_eq!(outputs[2], b"\x1b[13;5u");
            assert_eq!(outputs[3], b"\x1b[13;3u");
            for left in 0..outputs.len() {
                for right in left + 1..outputs.len() {
                    assert_ne!(
                        outputs[left], outputs[right],
                        "Kitty Enter outputs collided at level {level}",
                    );
                }
            }
        }
    }

    #[test]
    fn mouse_tracking_detection() {
        use kettle_core::TermMode;
        assert!(matches!(
            mouse_tracking(TermMode::empty()),
            (MouseTracking::Off, MouseEncoding::Legacy)
        ));
        assert!(matches!(
            mouse_tracking(TermMode::MOUSE_REPORT_CLICK),
            (MouseTracking::Click, MouseEncoding::Legacy)
        ));
        assert!(matches!(
            mouse_tracking(TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE),
            (MouseTracking::Click, MouseEncoding::Sgr)
        ));
        assert!(matches!(
            mouse_tracking(TermMode::MOUSE_DRAG),
            (MouseTracking::Drag, MouseEncoding::Legacy)
        ));
        assert!(matches!(
            mouse_tracking(TermMode::MOUSE_MOTION),
            (MouseTracking::Motion, MouseEncoding::Legacy)
        ));
    }

    /// Each DEC mouse mode reports exactly the motion it is defined to report.
    ///
    /// Runs the real classifier and the real rule, one row per mode, with the
    /// button held and not held. A mode that behaves like its neighbour shows
    /// up as a disagreeing row, such as 1003 reporting nothing without a button
    /// (its whole purpose) or 1000 reporting drags while one is down.
    #[test]
    fn each_mouse_mode_reports_exactly_the_motion_it_promises() {
        use kettle_core::TermMode;

        // (DEC mode, TermMode, motion with a button, motion without one)
        let table = [
            (
                "1000 click-only",
                TermMode::MOUSE_REPORT_CLICK,
                false,
                false,
            ),
            ("1002 drag", TermMode::MOUSE_DRAG, true, false),
            ("1003 all motion", TermMode::MOUSE_MOTION, true, true),
            ("off", TermMode::empty(), false, false),
        ];
        for (name, mode, held, hovering) in table {
            let (track, _) = mouse_tracking(mode);
            assert_eq!(
                motion_is_reported(track, true),
                held,
                "{name}: motion with a button held"
            );
            assert_eq!(
                motion_is_reported(track, false),
                hovering,
                "{name}: motion while only hovering"
            );
        }

        // The three tracking modes must not be interchangeable — if any two
        // rows above agreed on both columns, this table could not tell them
        // apart and would pass with the modes confused.
        let signature = |mode: TermMode| {
            let (track, _) = mouse_tracking(mode);
            (
                motion_is_reported(track, true),
                motion_is_reported(track, false),
            )
        };
        let click = signature(TermMode::MOUSE_REPORT_CLICK);
        let drag = signature(TermMode::MOUSE_DRAG);
        let all = signature(TermMode::MOUSE_MOTION);
        assert!(
            click != drag && drag != all && click != all,
            "1000/1002/1003 must be distinguishable: {click:?} {drag:?} {all:?}"
        );
    }

    /// A hovering motion report carries xterm's no-button code, so 1003's
    /// report is the `CSI < 35 ; x ; y M` applications match on.
    #[test]
    fn hovering_motion_reports_the_no_button_code() {
        let seq = mouse_encode(
            MouseEncoding::Sgr,
            MOUSE_NO_BUTTON,
            true,
            true,
            9,
            4,
            ModifiersState::empty(),
        );
        assert_eq!(
            String::from_utf8(seq).expect("utf8"),
            "\x1b[<35;10;5M",
            "1003 hover must report button 3 plus the motion bit"
        );
    }

    #[test]
    fn alternate_scroll_emits_cursor_keys_only_without_mouse_tracking() {
        // `ALTERNATE_SCROLL` (DEC 1007) is in the terminal's default mode set,
        // so the realistic alt-screen state carries both flags.
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(
            alternate_scroll_key(3, alt),
            Some(b"\x1b[A\x1b[A\x1b[A".to_vec())
        );
        assert_eq!(
            alternate_scroll_key(-3, alt),
            Some(b"\x1b[B\x1b[B\x1b[B".to_vec())
        );

        let app_cursor = alt | TermMode::APP_CURSOR;
        assert_eq!(
            alternate_scroll_key(3, app_cursor),
            Some(b"\x1bOA\x1bOA\x1bOA".to_vec())
        );
        assert_eq!(
            alternate_scroll_key(-3, app_cursor),
            Some(b"\x1bOB\x1bOB\x1bOB".to_vec())
        );
        assert_eq!(
            alternate_scroll_key(i32::MIN, alt),
            Some(b"\x1b[B".repeat(8))
        );

        assert_eq!(alternate_scroll_key(0, alt), None);
        assert_eq!(alternate_scroll_key(3, TermMode::empty()), None);
        assert_eq!(
            alternate_scroll_key(3, alt | TermMode::MOUSE_REPORT_CLICK),
            None,
            "mouse-tracking apps must receive wheel reports, not synthesized arrows"
        );
        // An app that turns 1007 off wants the wheel to reach kettle's own
        // scrollback instead of being fed synthetic arrow keys.
        assert_eq!(
            alternate_scroll_key(3, TermMode::ALT_SCREEN),
            None,
            "CSI ?1007 l must opt out of alternate scroll"
        );
    }

    #[test]
    fn wheel_accum_carries_sub_notch_residue() {
        use winit::dpi::PhysicalPosition;
        use winit::event::MouseScrollDelta;

        // A Windows Precision Touchpad gesture: WM_MOUSEWHEEL deltas well under
        // WHEEL_DELTA(120), which winit hands us as fractional LineDelta. If
        // each rounded to zero on its own, the terminal would never scroll.
        let mut accum = WheelAccum::default();
        let mut lines = 0;
        let mut notches = 0;
        for _ in 0..20 {
            let steps = accum.feed(&MouseScrollDelta::LineDelta(0.0, 0.1), 1.0);
            lines += steps.lines;
            notches += steps.notches;
        }
        // 20 x 0.1 notches = 2 notches = 6 lines. Allow one step of float slack.
        assert!(
            (5..=6).contains(&lines),
            "sub-notch deltas must accumulate into real scroll, got {lines}"
        );
        assert!(
            (1..=2).contains(&notches),
            "sub-notch deltas must accumulate into whole detents, got {notches}"
        );

        // Per-event rounding (`y.round() * 3.0 * mult`, rounded) yields nothing
        // for this same input, so it would drop the gesture rather than slow it.
        let old_formula_total: i32 = (0..20).map(|_| (0.1f32.round() * 3.0) as i32).sum();
        assert_eq!(
            old_formula_total, 0,
            "regression guard: the old per-event rounding dropped the whole gesture"
        );

        // Whole detents keep their historical feel exactly: 3 lines per notch,
        // scaled by the multiplier.
        let one = MouseScrollDelta::LineDelta(0.0, 1.0);
        assert_eq!(
            WheelAccum::default().feed(&one, 1.0),
            WheelSteps {
                notches: 1,
                lines: 3,
                cols: 0,
                report_lines: 1,
                report_cols: 0,
            }
        );
        assert_eq!(WheelAccum::default().feed(&one, 2.0).lines, 6);
        assert_eq!(
            WheelAccum::default()
                .feed(&MouseScrollDelta::LineDelta(0.0, -2.0), 1.0)
                .lines,
            -6
        );
        // A 60 px PixelDelta scrolls 3 lines.
        assert_eq!(
            WheelAccum::default()
                .feed(
                    &MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 60.0)),
                    1.0
                )
                .lines,
            3
        );
        // A sub-threshold PixelDelta (macOS/Wayland trackpad) also accumulates
        // instead of vanishing.
        let mut pixel = WheelAccum::default();
        let small = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 5.0));
        let total: i32 = (0..8).map(|_| pixel.feed(&small, 1.0).lines).sum();
        assert!(
            total >= 1,
            "small pixel deltas must accumulate, got {total}"
        );
    }

    #[test]
    fn wheel_reversal_discards_lines_after_notches_are_drained() {
        use winit::event::MouseScrollDelta;
        let mut accum = WheelAccum::default();
        let forward = accum.feed(&MouseScrollDelta::LineDelta(0.0, 1.0), 0.5);
        assert_eq!(forward.notches, 1);
        assert_eq!(forward.lines, 1);
        let reverse = accum.feed(&MouseScrollDelta::LineDelta(0.0, -0.75), 0.5);
        assert_eq!(
            reverse.lines, -1,
            "line residue must reset independently of notch residue"
        );
    }

    #[test]
    fn wheel_accum_reversal_reset_and_hostile_input() {
        use winit::event::MouseScrollDelta;

        // Reversing direction abandons leftover residue instead of spending it
        // against the new direction.
        let mut accum = WheelAccum::default();
        accum.feed(&MouseScrollDelta::LineDelta(0.0, 0.9), 1.0);
        let back = accum.feed(&MouseScrollDelta::LineDelta(0.0, -0.9), 1.0);
        assert_eq!(
            back.notches, 0,
            "a reversal must not immediately fire a notch off stale residue"
        );

        // `reset` clears everything (TouchPhase::Ended / momentum end).
        let mut accum = WheelAccum::default();
        accum.feed(&MouseScrollDelta::LineDelta(0.0, 0.9), 1.0);
        accum.reset();
        assert_eq!(
            accum
                .feed(&MouseScrollDelta::LineDelta(0.0, 0.2), 1.0)
                .lines,
            0
        );

        // NaN/infinite deltas are dropped, not folded in — otherwise the residue
        // becomes NaN and the wheel is dead for the life of the window.
        let mut accum = WheelAccum::default();
        assert!(
            accum
                .feed(&MouseScrollDelta::LineDelta(0.0, f32::NAN), 1.0)
                .is_zero()
        );
        assert!(
            accum
                .feed(&MouseScrollDelta::LineDelta(0.0, f32::INFINITY), 1.0)
                .is_zero()
        );
        assert_eq!(
            accum
                .feed(&MouseScrollDelta::LineDelta(0.0, 1.0), 1.0)
                .lines,
            3,
            "a poisoned residue would make every later event yield nothing"
        );

        // Residue stays bounded under a flood, so a runaway device or a hostile
        // ctl feed can't accumulate an unbounded scroll.
        let mut accum = WheelAccum::default();
        for _ in 0..64 {
            accum.feed(&MouseScrollDelta::LineDelta(0.0, f32::MAX), 1.0);
        }
        let after = accum.feed(&MouseScrollDelta::LineDelta(0.0, 1.0), 1.0);
        assert!(
            after.lines.abs() <= 30_001,
            "residue must stay clamped, got {}",
            after.lines
        );

        // Horizontal motion accumulates on its own axis and does not disturb
        // vertical progress.
        let mut accum = WheelAccum::default();
        let diag = accum.feed(&MouseScrollDelta::LineDelta(1.0, 1.0), 1.0);
        assert_eq!((diag.cols, diag.notches, diag.lines), (1, 1, 3));
        assert_eq!((diag.report_cols, diag.report_lines), (1, 1));
    }

    /// The mode of a program with SGR mouse reporting on, as Neovim sets it.
    fn mouse_app() -> TermMode {
        TermMode::ALT_SCREEN
            | TermMode::ALTERNATE_SCROLL
            | TermMode::MOUSE_REPORT_CLICK
            | TermMode::SGR_MOUSE
    }

    /// Where wheel `deltas` go in a pane in `mode`, one route per event.
    fn wheel_routes(
        deltas: &[winit::event::MouseScrollDelta],
        multiplier: f32,
        mode: TermMode,
    ) -> Vec<WheelRoute> {
        let mut accum = WheelAccum::default();
        deltas
            .iter()
            .map(|delta| wheel_route(accum.feed(delta, multiplier), mode, false, false))
            .collect()
    }

    fn reported(routes: &[WheelRoute]) -> Vec<u8> {
        routes
            .iter()
            .flat_map(|route| match route {
                WheelRoute::Report(buttons) => buttons.clone(),
                other => panic!("a mouse-reporting program got {other:?}"),
            })
            .collect()
    }

    /// One wheel detent is one wheel report, as in xterm, VTE, kitty, WezTerm
    /// and Alacritty: the program scrolls by its own setting, so
    /// `scroll-multiplier` never multiplies it.
    #[test]
    fn one_wheel_notch_is_one_wheel_report_at_any_multiplier() {
        use winit::event::MouseScrollDelta::LineDelta;
        for multiplier in [0.1, 1.0, 3.0, 50.0] {
            let up = wheel_routes(&[LineDelta(0.0, 1.0)], multiplier, mouse_app());
            assert_eq!(up, [WheelRoute::Report(vec![64])], "x{multiplier}");
            let down = wheel_routes(&[LineDelta(0.0, -1.0)], multiplier, mouse_app());
            assert_eq!(down, [WheelRoute::Report(vec![65])], "x{multiplier}");
            let left = wheel_routes(&[LineDelta(1.0, 0.0)], multiplier, mouse_app());
            assert_eq!(left, [WheelRoute::Report(vec![66])], "x{multiplier}");
        }
    }

    #[test]
    fn slow_macos_wheel_clicks_each_send_one_report() {
        use winit::event::MouseScrollDelta::LineDelta;
        let mut accum = WheelAccum::default();
        for _ in 0..10 {
            let steps = accum.feed_with_platform(&LineDelta(0.0, 0.1), 1.0, true);
            assert_eq!(
                wheel_route(steps, mouse_app(), false, false),
                WheelRoute::Report(vec![64])
            );
        }
        let steps = accum.feed_with_platform(&LineDelta(0.0, 3.0), 1.0, true);
        assert_eq!(
            wheel_route(steps, mouse_app(), false, false),
            WheelRoute::Report(vec![64; 3])
        );
        let steps = accum.feed_with_platform(&LineDelta(0.0, 40.0), 1.0, true);
        assert_eq!(
            wheel_route(steps, mouse_app(), false, false),
            WheelRoute::Report(vec![64; 8])
        );
    }

    #[test]
    fn fractional_line_deltas_elsewhere_accumulate_to_whole_wheel_reports() {
        use winit::event::MouseScrollDelta::LineDelta;
        let mut accum = WheelAccum::default();
        for click in 1..=10 {
            let steps = accum.feed_with_platform(&LineDelta(0.0, 0.1), 1.0, false);
            let buttons = if click == 10 { vec![64] } else { vec![] };
            assert_eq!(
                wheel_route(steps, mouse_app(), false, false),
                WheelRoute::Report(buttons)
            );
        }
        let steps = accum.feed_with_platform(&LineDelta(0.0, 3.0), 1.0, false);
        assert_eq!(
            wheel_route(steps, mouse_app(), false, false),
            WheelRoute::Report(vec![64; 3])
        );
    }

    #[test]
    fn slow_macos_wheel_click_respects_pending_fraction_per_axis() {
        use winit::event::MouseScrollDelta::LineDelta;
        let mut accum = WheelAccum::default();
        let mut route = |x, y| {
            let steps = accum.feed_with_platform(&LineDelta(x, y), 1.0, true);
            wheel_route(steps, mouse_app(), false, false)
        };
        assert_eq!(route(1.25, 1.25), WheelRoute::Report(vec![64, 66]));
        assert_eq!(route(0.0, 0.25), WheelRoute::Report(vec![]));
        assert_eq!(route(-0.25, 0.5), WheelRoute::Report(vec![64, 67]));
        assert_eq!(route(-0.25, -0.25), WheelRoute::Report(vec![65, 67]));
    }

    /// N detents are N reports, whether they arrive one per event or
    /// together, and a burst sends at most eight per event.
    #[test]
    fn n_wheel_notches_are_n_wheel_reports() {
        use winit::event::MouseScrollDelta::LineDelta;
        for n in 1..=8 {
            let one_by_one = vec![LineDelta(0.0, -1.0); n];
            assert_eq!(
                reported(&wheel_routes(&one_by_one, 1.0, mouse_app())),
                vec![65; n]
            );
            let together = [LineDelta(0.0, n as f32)];
            assert_eq!(
                reported(&wheel_routes(&together, 1.0, mouse_app())),
                vec![64; n]
            );
        }
        let burst = [LineDelta(0.0, 40.0)];
        assert_eq!(
            reported(&wheel_routes(&burst, 1.0, mouse_app())),
            vec![64; 8]
        );
        // A high-resolution wheel's eighth-detents add up to whole reports.
        let fine = vec![LineDelta(0.0, 0.125); 16];
        assert_eq!(
            reported(&wheel_routes(&fine, 1.0, mouse_app())),
            vec![64; 2]
        );
    }

    /// Trackpad pixels add up to a report per 20 px, the travel that scrolls
    /// one line of scrollback at 1.0, at any multiplier. Until a whole report
    /// builds, the program still owns the wheel: nothing scrolls Kettle's
    /// scrollback under it.
    #[test]
    fn trackpad_pixels_accumulate_to_whole_wheel_reports() {
        use winit::dpi::PhysicalPosition;
        use winit::event::MouseScrollDelta::PixelDelta;
        let px = |x: f64, y: f64| PixelDelta(PhysicalPosition::new(x, y));
        for macos in [false, true] {
            for multiplier in [0.1, 1.0, 5.0] {
                let mut accum = WheelAccum::default();
                for event in 1..=8 {
                    let steps = accum.feed_with_platform(&px(0.0, 5.0), multiplier, macos);
                    let buttons = if event % 4 == 0 { vec![64] } else { vec![] };
                    assert_eq!(
                        wheel_route(steps, mouse_app(), false, false),
                        WheelRoute::Report(buttons),
                        "event {event}, x{multiplier}, macOS {macos}"
                    );
                }
            }
        }
        assert_eq!(
            reported(&wheel_routes(&[px(0.0, -60.0)], 1.0, mouse_app())),
            [65, 65, 65]
        );
        assert_eq!(
            reported(&wheel_routes(&[px(-30.0, 0.0); 2], 1.0, mouse_app())),
            [67, 67, 67]
        );
        // A slow drag of a pixel an event still reports, one per 20 px.
        let slow = vec![px(0.0, 1.0); 45];
        assert_eq!(reported(&wheel_routes(&slow, 1.0, mouse_app())), [64, 64]);
    }

    /// Reversing direction drops the report residue, so the first report the
    /// other way takes a whole report's travel, not one spent against
    /// leftovers, and stale residue never fires one.
    #[test]
    fn a_direction_change_resets_the_wheel_report_residue() {
        use winit::dpi::PhysicalPosition;
        use winit::event::MouseScrollDelta::{LineDelta, PixelDelta};
        let px = |y: f64| PixelDelta(PhysicalPosition::new(0.0, y));
        let mut accum = WheelAccum::default();
        assert_eq!(accum.feed(&px(15.0), 1.0).report_lines, 0);
        assert_eq!(accum.feed(&px(-15.0), 1.0).report_lines, 0);
        assert_eq!(
            accum.feed(&px(-5.0), 1.0).report_lines,
            -1,
            "20 px down after the reversal is one report down"
        );
        assert_eq!(accum.feed(&px(15.0), 1.0).report_lines, 0);
        assert_eq!(accum.feed(&px(5.0), 1.0).report_lines, 1);

        let mut accum = WheelAccum::default();
        assert_eq!(accum.feed(&LineDelta(0.9, 0.9), 1.0).report_lines, 0);
        let back = accum.feed(&LineDelta(-0.9, -0.9), 1.0);
        assert_eq!((back.report_lines, back.report_cols), (0, 0));
        let on = accum.feed(&LineDelta(-0.1, -0.1), 1.0);
        assert_eq!((on.report_lines, on.report_cols), (-1, -1));

        // The end of a gesture drops it too.
        let mut accum = WheelAccum::default();
        accum.feed(&px(15.0), 1.0);
        accum.reset();
        assert_eq!(accum.feed(&px(15.0), 1.0).report_lines, 0);
    }

    /// Kettle's own scrollback keeps three lines a detent, times
    /// `scroll-multiplier`, with no mouse reporting, with Shift held over a
    /// program that reports, and in a read-only pane.
    #[test]
    fn kettle_scrollback_keeps_its_lines_per_notch() {
        use winit::dpi::PhysicalPosition;
        use winit::event::MouseScrollDelta::{LineDelta, PixelDelta};
        let notch = LineDelta(0.0, 1.0);
        let route = |multiplier: f32, mode: TermMode, shift: bool, read_only: bool| {
            let steps = WheelAccum::default().feed(&notch, multiplier);
            wheel_route(steps, mode, shift, read_only)
        };
        assert_eq!(
            route(1.0, TermMode::empty(), false, false),
            WheelRoute::Scrollback(3)
        );
        assert_eq!(
            route(2.0, TermMode::empty(), false, false),
            WheelRoute::Scrollback(6)
        );
        assert_eq!(
            route(1.0, mouse_app(), true, false),
            WheelRoute::Scrollback(3)
        );
        assert_eq!(
            route(1.0, mouse_app(), false, true),
            WheelRoute::Scrollback(3)
        );
        let pixels = [PixelDelta(PhysicalPosition::new(0.0, -60.0))];
        assert_eq!(
            wheel_routes(&pixels, 1.0, TermMode::empty()),
            [WheelRoute::Scrollback(-3)]
        );
        let slow = vec![notch; 2];
        let total: i32 = wheel_routes(&slow, 0.5, TermMode::empty())
            .iter()
            .map(|route| match route {
                WheelRoute::Scrollback(lines) => *lines,
                other => panic!("scrollback got {other:?}"),
            })
            .sum();
        assert_eq!(total, 3, "two detents at 0.5 scroll three lines");
    }

    /// Alternate scroll sends an arrow key per line Kettle would scroll its
    /// own history, `scroll-multiplier` included, as xterm, VTE, kitty,
    /// Alacritty and Ghostty move theirs by their own scroll amount. A
    /// program that reports the mouse gets reports instead, and Shift or
    /// `CSI ? 1007 l` keeps the wheel in Kettle's scrollback.
    #[test]
    fn alternate_scroll_moves_by_scrollback_lines() {
        use winit::event::MouseScrollDelta::LineDelta;
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        let notch =
            |y: f32, multiplier: f32| WheelAccum::default().feed(&LineDelta(0.0, y), multiplier);
        assert_eq!(
            wheel_route(notch(1.0, 1.0), alt, false, false),
            WheelRoute::Keys(b"\x1b[A".repeat(3))
        );
        assert_eq!(
            wheel_route(notch(-1.0, 2.0), alt, false, false),
            WheelRoute::Keys(b"\x1b[B".repeat(6))
        );
        assert_eq!(
            wheel_route(notch(1.0, 1.0), alt | TermMode::APP_CURSOR, false, false),
            WheelRoute::Keys(b"\x1bOA".repeat(3))
        );
        assert_eq!(
            wheel_route(notch(1.0, 50.0), alt, false, false),
            WheelRoute::Keys(b"\x1b[A".repeat(8)),
            "at most eight arrows an event"
        );
        assert_eq!(
            wheel_route(notch(1.0, 1.0), mouse_app(), false, false),
            WheelRoute::Report(vec![64])
        );
        assert_eq!(
            wheel_route(notch(1.0, 1.0), alt, true, false),
            WheelRoute::Scrollback(3)
        );
        assert_eq!(
            wheel_route(notch(1.0, 1.0), TermMode::ALT_SCREEN, false, false),
            WheelRoute::Scrollback(3)
        );
    }

    #[test]
    fn mouse_encode_sgr_and_legacy() {
        let none = ModifiersState::empty();
        // SGR: left press at grid (0,0) -> 1-based coords, 'M' = press.
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 0, true, false, 0, 0, none),
            b"\x1b[<0;1;1M"
        );
        // Release uses 'm'.
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 0, false, false, 2, 3, none),
            b"\x1b[<0;3;4m"
        );
        // Wheel-up (btn 64) is always a press.
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 64, true, false, 0, 0, none),
            b"\x1b[<64;1;1M"
        );
        // Side buttons. Back = SGR 128, Forward = 129 — press 'M'
        // at grid (0,0), release 'm'. Pins the xterm 8–11 button encoding the
        // app forwards for XBUTTON1/2.
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 128, true, false, 0, 0, none),
            b"\x1b[<128;1;1M"
        );
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 129, false, false, 0, 0, none),
            b"\x1b[<129;1;1m"
        );
        // Legacy X10: ESC [ M then (32+btn)(32+col+1)(32+row+1).
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 0, true, false, 0, 0, none),
            vec![0x1b, b'[', b'M', 32, 33, 33]
        );
    }

    #[test]
    fn utf8_mouse_encodes_button_and_coordinates() {
        let (_, enc) = mouse_tracking(TermMode::MOUSE_REPORT_CLICK | TermMode::UTF8_MOUSE);
        let encode = |btn, pressed, x, y| {
            mouse_encode(enc, btn, pressed, false, x, y, ModifiersState::empty())
        };
        assert_eq!(encode(0, true, 94, 95), "\x1b[M \u{7f}\u{80}".as_bytes());
        assert_eq!(
            encode(128, true, 2014, 2015),
            "\x1b[M\u{a0}\u{7ff}\u{7ff}".as_bytes()
        );
        assert_eq!(encode(0, false, 0, 0), b"\x1b[M#!!");
    }

    #[test]
    fn mouse_encode_modifiers_and_motion() {
        // Ctrl adds 16, motion adds 32 to the SGR button code.
        let ctrl = ModifiersState::CONTROL;
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 0, true, true, 0, 0, ctrl),
            b"\x1b[<48;1;1M" // 0 + 32 (motion) + 16 (ctrl)
        );
        let shift = ModifiersState::SHIFT;
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 0, true, false, 0, 0, shift),
            b"\x1b[<4;1;1M" // 0 + 4 (shift)
        );
    }

    #[test]
    fn mouse_encode_legacy_release_uses_sentinel() {
        // Legacy X10/normal mode has no separate release final byte (it always
        // sends `ESC [ M`), so a button release must encode the "button-release"
        // sentinel `3` instead of the pressed button's code. Otherwise a left
        // release looks identical to a left press, breaking drag-select /
        // click-up handling in legacy apps.
        let none = ModifiersState::empty();
        // Left (btn 0) release at grid (0,0): ESC [ M (32+3) (32+1) (32+1).
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 0, false, false, 0, 0, none),
            vec![0x1b, 0x5b, 0x4d, 0x23, 0x21, 0x21] // 0x23 = 32+3
        );
        // Middle (1) and right (2) releases ALSO collapse to the `3` sentinel —
        // legacy mode cannot distinguish which normal button was released.
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 1, false, false, 0, 0, none),
            vec![0x1b, 0x5b, 0x4d, 0x23, 0x21, 0x21]
        );
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 2, false, false, 0, 0, none),
            vec![0x1b, 0x5b, 0x4d, 0x23, 0x21, 0x21]
        );
        // A legacy PRESS still reports the real button (unchanged).
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 2, true, false, 0, 0, none),
            vec![0x1b, 0x5b, 0x4d, 32 + 2, 0x21, 0x21]
        );
        // Modifier/motion bits still ride on top of the `3` sentinel on release
        // (the sentinel replaces only the button base, before the +32/+bits).
        let ctrl = ModifiersState::CONTROL;
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 0, false, false, 0, 0, ctrl),
            vec![0x1b, 0x5b, 0x4d, (3 + 16 + 32) as u8, 0x21, 0x21] // 3 + ctrl(16) + 32
        );
        // Wheel/extended buttons (btn >= 64) are press-only notches with no
        // release semantics, so they keep their real code even when !pressed.
        assert_eq!(
            mouse_encode(MouseEncoding::Legacy, 64, false, false, 0, 0, none),
            vec![0x1b, 0x5b, 0x4d, 32 + 64, 0x21, 0x21]
        );
    }

    #[test]
    fn mouse_encode_sgr_release_keeps_real_button() {
        // SGR mode signals release with the trailing `m` final byte and reports
        // the REAL button number — it must NOT be rewritten to the `3` sentinel.
        let none = ModifiersState::empty();
        // Right-button (2) release: button 2, trailing 'm', not '3'.
        let p = mouse_encode(MouseEncoding::Sgr, 2, false, false, 0, 0, none);
        assert_eq!(p, b"\x1b[<2;1;1m");
        assert!(p.ends_with(b"m"), "SGR release must use the 'm' final byte");
        assert!(
            !p.starts_with(b"\x1b[<3;"),
            "SGR release must carry the real button, not the legacy `3` sentinel"
        );
        // Middle (1) release likewise keeps button 1.
        assert_eq!(
            mouse_encode(MouseEncoding::Sgr, 1, false, false, 0, 0, none),
            b"\x1b[<1;1;1m"
        );
    }
}
