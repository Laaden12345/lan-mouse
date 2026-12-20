use std::fmt::{self, Display};

pub mod error;
pub mod scancode;

#[cfg(all(unix, feature = "libei", not(target_os = "macos")))]
mod libei;

// FIXME
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_BACK: u32 = 0x113;
pub const BTN_FORWARD: u32 = 0x114;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum PointerEvent {
    /// relative motion event
    Motion { time: u32, dx: f64, dy: f64 },
    /// mouse button event
    Button { time: u32, button: u32, state: u32 },
    /// axis event, scroll event for touchpads
    Axis { time: u32, axis: u8, value: f64 },
    /// discrete axis event, scroll event for mice - 120 = one scroll tick
    AxisDiscrete120 { axis: u8, value: i32 },
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum KeyboardEvent {
    /// a key press / release event
    Key { time: u32, key: u32, state: u8 },
    /// modifiers changed state
    Modifiers {
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    /// a key press / release together with the character it produces in the
    /// sender's keyboard layout (similar to how Synergy sends keys).
    ///
    /// Receivers that understand symbols type `codepoint` using their own
    /// layout; others treat this like [`KeyboardEvent::Key`] for `key`.
    /// The release carries the same symbol as the press.
    Symbol {
        time: u32,
        /// physical key (evdev scancode)
        key: u32,
        state: u8,
        /// unicode codepoint; for dead keys the spacing accent (e.g. `¨`)
        codepoint: u32,
        /// whether this is a dead key that combines with the next character
        dead: bool,
    },
}

impl KeyboardEvent {
    /// physical key and state of key events, regardless of whether they carry a symbol
    pub fn key_state(&self) -> Option<(u32, u8)> {
        match *self {
            KeyboardEvent::Key { key, state, .. } | KeyboardEvent::Symbol { key, state, .. } => {
                Some((key, state))
            }
            KeyboardEvent::Modifiers { .. } => None,
        }
    }

    /// the plain key event for this event, dropping any symbol information
    pub fn without_symbol(self) -> Self {
        match self {
            KeyboardEvent::Symbol {
                time, key, state, ..
            } => KeyboardEvent::Key { time, key, state },
            e => e,
        }
    }
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum Event {
    /// pointer event (motion / button / axis)
    Pointer(PointerEvent),
    /// keyboard events (key / modifiers)
    Keyboard(KeyboardEvent),
}

impl Display for PointerEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PointerEvent::Motion { time: _, dx, dy } => write!(f, "motion({dx},{dy})"),
            PointerEvent::Button {
                time: _,
                button,
                state,
            } => {
                let str = match *button {
                    BTN_LEFT => Some("left"),
                    BTN_RIGHT => Some("right"),
                    BTN_MIDDLE => Some("middle"),
                    BTN_FORWARD => Some("forward"),
                    BTN_BACK => Some("back"),
                    _ => None,
                };
                if let Some(button) = str {
                    write!(f, "button({button}, {state})")
                } else {
                    write!(f, "button({button}, {state}")
                }
            }
            PointerEvent::Axis {
                time: _,
                axis,
                value,
            } => write!(f, "scroll({axis}, {value})"),
            PointerEvent::AxisDiscrete120 { axis, value } => {
                write!(f, "scroll-120 ({axis}, {value})")
            }
        }
    }
}

impl Display for KeyboardEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyboardEvent::Key {
                time: _,
                key,
                state,
            } => {
                let scan = scancode::Linux::try_from(*key);
                if let Ok(scan) = scan {
                    write!(f, "key({scan:?}, {state})")
                } else {
                    write!(f, "key({key}, {state})")
                }
            }
            KeyboardEvent::Modifiers {
                depressed: mods_depressed,
                latched: mods_latched,
                locked: mods_locked,
                group,
            } => write!(
                f,
                "modifiers({mods_depressed},{mods_latched},{mods_locked},{group})"
            ),
            KeyboardEvent::Symbol {
                key,
                state,
                codepoint,
                dead,
                ..
            } => {
                let sym = char::from_u32(*codepoint).unwrap_or(char::REPLACEMENT_CHARACTER);
                let dead = if *dead { " dead" } else { "" };
                match scancode::Linux::try_from(*key) {
                    Ok(scan) => write!(f, "key({scan:?}, {state}, {sym:?}{dead})"),
                    Err(_) => write!(f, "key({key}, {state}, {sym:?}{dead})"),
                }
            }
        }
    }
}

impl Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Event::Pointer(p) => write!(f, "{p}"),
            Event::Keyboard(k) => write!(f, "{k}"),
        }
    }
}
