//! Translation of captured key events into the symbols they produce in the
//! local keyboard layout, so the receiving side can type the same character
//! with its own layout (similar to how Synergy forwards keys).

use std::{collections::HashMap, os::fd::OwnedFd};

use input_event::KeyboardEvent;
use xkbcommon::xkb::{self, Keycode, Keysym};

/// evdev scancodes are offset by 8 in xkb keycodes
const EVDEV_OFFSET: u32 = 8;

pub(crate) struct SymbolTranslator {
    state: xkb::State,
    /// symbol sent for each currently pressed key,
    /// so the release carries the same symbol as the press
    pressed: HashMap<u32, (u32, bool)>,
    /// whether modifier state is provided by explicit modifier events.
    /// If so, [`xkb::State::update_mask`] is authoritative and key events
    /// must not update modifiers a second time.
    explicit_modifiers: bool,
}

// SAFETY: the xkb state (and the keymap and context it references) is created
// in `from_fd` and owned exclusively by this translator; it is never shared,
// so moving it to another thread cannot race on xkbcommon's reference counts.
unsafe impl Send for SymbolTranslator {}

impl SymbolTranslator {
    /// Create a translator from an xkb v1 text keymap passed as file descriptor
    /// (as sent by `wl_keyboard.keymap` and `ei_keyboard.keymap`).
    pub(crate) fn from_fd(fd: OwnedFd, size: usize) -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        // SAFETY: the fd refers to a keymap of `size` bytes shared by the compositor
        let keymap = unsafe {
            xkb::Keymap::new_from_fd(
                &context,
                fd,
                size,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        let keymap = match keymap {
            Ok(Some(keymap)) => keymap,
            Ok(None) => {
                log::warn!("failed to compile keymap");
                return None;
            }
            Err(e) => {
                log::warn!("failed to read keymap: {e}");
                return None;
            }
        };
        let layouts = keymap.layouts().collect::<Vec<_>>().join(", ");
        log::info!("translating keys to symbols using layout(s): {layouts}");
        Some(Self {
            state: xkb::State::new(&keymap),
            pressed: HashMap::new(),
            explicit_modifiers: false,
        })
    }

    /// Apply a modifier event, translating it to the xkb state.
    pub(crate) fn update_modifiers(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    ) {
        self.explicit_modifiers = true;
        self.state
            .update_mask(depressed, latched, locked, 0, 0, group);
    }

    /// Turn a key event into a [`KeyboardEvent::Symbol`] if the key produces
    /// a printable character (or is a dead key). Other events are returned unchanged.
    pub(crate) fn translate(&mut self, event: KeyboardEvent) -> KeyboardEvent {
        let KeyboardEvent::Key { time, key, state } = event else {
            return event;
        };
        let keycode = Keycode::new(key + EVDEV_OFFSET);

        let symbol = if state != 0 {
            // look up the symbol before the key itself changes the state
            let symbol = symbol_for(self.state.key_get_one_sym(keycode));
            if !self.explicit_modifiers {
                self.state.update_key(keycode, xkb::KeyDirection::Down);
            }
            match symbol {
                Some(s) => {
                    self.pressed.insert(key, s);
                }
                None => {
                    self.pressed.remove(&key);
                }
            }
            symbol
        } else {
            if !self.explicit_modifiers {
                self.state.update_key(keycode, xkb::KeyDirection::Up);
            }
            self.pressed.remove(&key)
        };

        match symbol {
            Some((codepoint, dead)) => KeyboardEvent::Symbol {
                time,
                key,
                state,
                codepoint,
                dead,
            },
            None => event,
        }
    }
}

/// The character a keysym types, plus whether it is a dead key.
/// Non-printing keys (modifiers, arrows, Return, Tab, ...) yield `None`
/// and keep being sent as plain key events.
fn symbol_for(keysym: Keysym) -> Option<(u32, bool)> {
    if let Some(accent) = dead_key_accent(keysym) {
        return Some((accent as u32, true));
    }
    match xkb::keysym_to_utf32(keysym) {
        // no character, or a control character (Return, Tab, BackSpace, Escape, Delete)
        0..=0x1f | 0x7f => None,
        c => Some((c, false)),
    }
}

/// Spacing accent for the common dead keys.
fn dead_key_accent(keysym: Keysym) -> Option<char> {
    let accent = match keysym {
        Keysym::dead_grave => '`',
        Keysym::dead_acute => '´',
        Keysym::dead_circumflex => '^',
        Keysym::dead_tilde => '~',
        Keysym::dead_macron => '¯',
        Keysym::dead_breve => '˘',
        Keysym::dead_abovedot => '˙',
        Keysym::dead_diaeresis => '¨',
        Keysym::dead_abovering => '˚',
        Keysym::dead_doubleacute => '˝',
        Keysym::dead_caron => 'ˇ',
        Keysym::dead_cedilla => '¸',
        Keysym::dead_ogonek => '˛',
        _ => return None,
    };
    Some(accent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use input_event::scancode::Linux;
    use std::io::{Seek, Write};

    /// translator for the given layout, built from names (needs xkeyboard-config)
    fn translator(layout: &str) -> SymbolTranslator {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "pc105",
            layout,
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("keymap");
        // round trip through a file descriptor like the compositor would
        let text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.rewind().unwrap();
        SymbolTranslator::from_fd(file.into(), text.len()).expect("translator")
    }

    fn key(key: Linux, state: u8) -> KeyboardEvent {
        KeyboardEvent::Key {
            time: 0,
            key: key as u32,
            state,
        }
    }

    /// press and release `k`, returning the symbol of the press
    fn tap(t: &mut SymbolTranslator, k: Linux) -> Option<(char, bool)> {
        let press = t.translate(key(k, 1));
        let release = t.translate(key(k, 0));
        match (press, release) {
            (
                KeyboardEvent::Symbol {
                    codepoint, dead, ..
                },
                KeyboardEvent::Symbol {
                    codepoint: released,
                    ..
                },
            ) => {
                assert_eq!(codepoint, released, "release must carry the press symbol");
                Some((char::from_u32(codepoint).unwrap(), dead))
            }
            (KeyboardEvent::Key { .. }, KeyboardEvent::Key { .. }) => None,
            e => panic!("press and release disagree: {e:?}"),
        }
    }

    #[test]
    fn finnish_altgr_symbols_from_key_events() {
        let mut t = translator("fi");
        assert_eq!(tap(&mut t, Linux::Key7), Some(('7', false)));
        assert_eq!(
            t.translate(key(Linux::KeyRightalt, 1)),
            key(Linux::KeyRightalt, 1)
        );
        assert_eq!(tap(&mut t, Linux::Key7), Some(('{', false)));
        assert_eq!(tap(&mut t, Linux::Key8), Some(('[', false)));
        assert_eq!(tap(&mut t, Linux::Key9), Some((']', false)));
        assert_eq!(tap(&mut t, Linux::Key0), Some(('}', false)));
        assert_eq!(tap(&mut t, Linux::KeyMinus), Some(('\\', false)));
        assert_eq!(tap(&mut t, Linux::Key102nd), Some(('|', false)));
        assert_eq!(tap(&mut t, Linux::Key2), Some(('@', false)));
        t.translate(key(Linux::KeyRightalt, 0));
        assert_eq!(tap(&mut t, Linux::Key102nd), Some(('<', false)));
    }

    #[test]
    fn finnish_letters_shift_and_dead_keys() {
        let mut t = translator("fi");
        assert_eq!(tap(&mut t, Linux::KeyApostrophe), Some(('ä', false)));
        assert_eq!(tap(&mut t, Linux::KeySemicolon), Some(('ö', false)));
        assert_eq!(tap(&mut t, Linux::KeyLeftbrace), Some(('å', false)));
        // ¨ is a dead key on the Finnish layout
        assert_eq!(tap(&mut t, Linux::KeyRightbrace), Some(('¨', true)));
        t.translate(key(Linux::KeyLeftShift, 1));
        assert_eq!(tap(&mut t, Linux::Key7), Some(('/', false)));
        assert_eq!(tap(&mut t, Linux::KeyA), Some(('A', false)));
        t.translate(key(Linux::KeyLeftShift, 0));
        assert_eq!(tap(&mut t, Linux::KeyA), Some(('a', false)));
    }

    #[test]
    fn non_printing_keys_stay_plain() {
        let mut t = translator("fi");
        for k in [
            Linux::KeyEnter,
            Linux::KeyTab,
            Linux::KeyBackspace,
            Linux::KeyEsc,
            Linux::KeyLeft,
            Linux::KeyF1,
            Linux::KeyLeftShift,
            Linux::KeyLeftCtrl,
            Linux::KeyDelete,
        ] {
            assert_eq!(tap(&mut t, k), None, "{k:?}");
        }
    }

    #[test]
    fn explicit_modifier_events_are_authoritative() {
        let mut t = translator("fi");
        // AltGr is Mod5 (0x80) on the fi layout. Once modifier events are used,
        // the key event for AltGr alone must not change the state.
        t.update_modifiers(0x80, 0, 0, 0);
        assert_eq!(tap(&mut t, Linux::Key7), Some(('{', false)));
        t.update_modifiers(0, 0, 0, 0);
        assert_eq!(tap(&mut t, Linux::Key7), Some(('7', false)));
    }

    #[test]
    fn release_keeps_press_symbol() {
        let mut t = translator("fi");
        t.update_modifiers(0x80, 0, 0, 0);
        let press = t.translate(key(Linux::Key7, 1));
        // AltGr released before the 7 key
        t.update_modifiers(0, 0, 0, 0);
        let release = t.translate(key(Linux::Key7, 0));
        let KeyboardEvent::Symbol { codepoint: p, .. } = press else {
            panic!("{press:?}")
        };
        let KeyboardEvent::Symbol { codepoint: r, .. } = release else {
            panic!("{release:?}")
        };
        assert_eq!((p, r), ('{' as u32, '{' as u32));
    }
}
