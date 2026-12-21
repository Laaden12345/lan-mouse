//! Reverse lookup of the current macOS keyboard layout: which key and modifiers
//! type a given character. Used to type [`input_event::KeyboardEvent::Symbol`]
//! events with the Mac's own layout, similar to how Synergy's macOS client does it.

use core_foundation::base::{CFRelease, TCFType};
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::string::{CFString, CFStringRef};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_ulong;

type TISInputSourceRef = *const c_void;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> TISInputSourceRef;
    fn TISGetInputSourceProperty(source: TISInputSourceRef, key: CFStringRef) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    static kTISPropertyInputSourceID: CFStringRef;
    fn LMGetKbdType() -> u8;
    #[allow(clippy::too_many_arguments)]
    fn UCKeyTranslate(
        key_layout: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: c_ulong,
        actual_string_length: *mut c_ulong,
        unicode_string: *mut u16,
    ) -> i32;
}

/// `kUCKeyActionDown`
const KEY_ACTION_DOWN: u16 = 0;
/// `(shiftKey >> 8) & 0xff`
const MOD_SHIFT: u32 = 0x02;
/// `(optionKey >> 8) & 0xff`
const MOD_OPTION: u32 = 0x08;
/// `kVK_Space`
const KEYCODE_SPACE: u16 = 0x31;
/// keypad keycodes: characters are looked up on the main keys
const KEYPAD_KEYCODES: [u16; 18] = [
    0x41, 0x43, 0x45, 0x47, 0x4B, 0x4C, 0x4E, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
    0x5B, 0x5C,
];

/// key and modifiers that type a character on the Mac layout
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct KeyCombo {
    pub keycode: u16,
    pub shift: bool,
    pub option: bool,
}

pub(crate) struct LayoutMap {
    /// input source the map was built for
    source_id: Option<String>,
    /// (character, dead key) -> key combination typing it
    combos: HashMap<(char, bool), KeyCombo>,
}

/// owned reference to the current keyboard layout input source
struct InputSource(TISInputSourceRef);

impl InputSource {
    fn current() -> Option<Self> {
        // SAFETY: returns a retained reference (or null), released in Drop
        let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
        (!source.is_null()).then_some(Self(source))
    }

    fn property(&self, key: CFStringRef) -> *const c_void {
        // SAFETY: self.0 is a valid input source; the result follows the get rule
        unsafe { TISGetInputSourceProperty(self.0, key) }
    }

    fn id(&self) -> Option<String> {
        // SAFETY: reading an immutable framework constant
        let id = self.property(unsafe { kTISPropertyInputSourceID });
        if id.is_null() {
            return None;
        }
        // SAFETY: the input source ID property is a CFString (get rule)
        let id = unsafe { CFString::wrap_under_get_rule(id as CFStringRef) };
        Some(id.to_string())
    }

    fn layout_data(&self) -> Option<CFData> {
        // SAFETY: reading an immutable framework constant
        let data = self.property(unsafe { kTISPropertyUnicodeKeyLayoutData });
        if data.is_null() {
            return None;
        }
        // SAFETY: the unicode key layout property is a CFData (get rule)
        Some(unsafe { CFData::wrap_under_get_rule(data as CFDataRef) })
    }
}

impl Drop for InputSource {
    fn drop(&mut self) {
        // SAFETY: we own the reference returned by TISCopyCurrentKeyboardLayoutInputSource
        unsafe { CFRelease(self.0) }
    }
}

impl LayoutMap {
    pub(crate) fn new() -> Self {
        let mut map = Self {
            source_id: None,
            combos: HashMap::new(),
        };
        map.refresh();
        map
    }

    /// Rebuild the map if the current keyboard layout changed.
    pub(crate) fn refresh(&mut self) {
        let Some(source) = InputSource::current() else {
            log::warn!("no current keyboard layout");
            return;
        };
        let id = source.id();
        if id.is_some() && id == self.source_id {
            return;
        }
        let Some(data) = source.layout_data() else {
            log::warn!("keyboard layout {id:?} has no unicode layout data");
            return;
        };
        self.combos = build_combos(&data);
        log::info!(
            "keyboard layout {}: {} symbols mapped",
            id.as_deref().unwrap_or("<unknown>"),
            self.combos.len()
        );
        self.source_id = id;
    }

    pub(crate) fn lookup(&self, ch: char, dead: bool) -> Option<KeyCombo> {
        self.combos.get(&(ch, dead)).copied()
    }
}

/// Translate every key with every combination of Shift and Option and record
/// the simplest combination producing each character.
fn build_combos(data: &CFData) -> HashMap<(char, bool), KeyCombo> {
    let layout = data.bytes().as_ptr() as *const c_void;
    // SAFETY: plain getter without arguments
    let keyboard_type = unsafe { LMGetKbdType() } as u32;
    let translate = |keycode: u16, modifiers: u32, dead_key_state: &mut u32| {
        let mut buf = [0u16; 4];
        let mut len: c_ulong = 0;
        // SAFETY: `layout` points to UCKeyboardLayout data kept alive by `data`,
        // buffers are valid for the given lengths
        let status = unsafe {
            UCKeyTranslate(
                layout,
                keycode,
                KEY_ACTION_DOWN,
                modifiers,
                keyboard_type,
                0,
                dead_key_state,
                buf.len() as c_ulong,
                &mut len,
                buf.as_mut_ptr(),
            )
        };
        if status != 0 || len != 1 {
            return None;
        }
        char::from_u32(buf[0] as u32).filter(|c| !c.is_control())
    };

    let mut combos = HashMap::new();
    // fewest modifiers first, so e.g. `7` is found without Shift
    for (shift, option) in [(false, false), (true, false), (false, true), (true, true)] {
        let modifiers = (if shift { MOD_SHIFT } else { 0 }) | (if option { MOD_OPTION } else { 0 });
        for keycode in (0..0x80u16).filter(|k| !KEYPAD_KEYCODES.contains(k)) {
            let combo = KeyCombo {
                keycode,
                shift,
                option,
            };
            let mut dead_key_state = 0;
            if let Some(c) = translate(keycode, modifiers, &mut dead_key_state) {
                combos.entry((c, false)).or_insert(combo);
            } else if dead_key_state != 0 {
                // dead key: identify it by the accent it types when followed by space
                if let Some(accent) = translate(KEYCODE_SPACE, 0, &mut dead_key_state) {
                    combos.entry((accent, true)).or_insert(combo);
                }
            }
        }
    }
    combos
}
