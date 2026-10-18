//! A key as VST3's `IPlugView::onKeyDown`/`onKeyUp` take it: a UTF-16
//! character, a virtual key code and modifier bits, all from the SDK's
//! `pluginterfaces/base/keycodes.h`.

use eframe::egui::{Key, Modifiers};

/// `VirtualKeyCodes`, the ones a wrapper key can be.
pub(crate) const KEY_RETURN: i16 = 4;
pub(crate) const KEY_ESCAPE: i16 = 6;
pub(crate) const KEY_SPACE: i16 = 7;

/// `KeyModifier` bits. `kCommandKey` is Ctrl off macOS (the SDK's own
/// Windows mapping, which VSTGUI follows on Linux); `kControlKey` would be
/// the Super key there, which never reaches a wrapper key.
pub(crate) const K_SHIFT_KEY: i16 = 1 << 0;
pub(crate) const K_ALTERNATE_KEY: i16 = 1 << 1;
pub(crate) const K_COMMAND_KEY: i16 = 1 << 2;

/// One key for `onKeyDown`/`onKeyUp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Vst3Key {
    /// The character the key types (0 for a key that types none).
    pub character: u16,
    /// A `VirtualKeyCodes` value, 0 for a plain character key.
    pub virtual_code: i16,
    pub modifiers: i16,
}

/// `key` with `modifiers` as VST3 has it; `None` for a key outside the
/// set a wrapper ever hands on (letters, digits, Space, Escape, Return).
pub(crate) fn vst3_key(key: Key, modifiers: Modifiers) -> Option<Vst3Key> {
    let (character, virtual_code) = match key {
        Key::Space => (u16::from(b' '), KEY_SPACE),
        Key::Escape => (0, KEY_ESCAPE),
        Key::Enter => (0, KEY_RETURN),
        _ => {
            let name = key.name();
            let &[byte] = name.as_bytes() else {
                return None;
            };
            if !byte.is_ascii_alphanumeric() {
                return None;
            }
            let byte = if modifiers.shift {
                byte.to_ascii_uppercase()
            } else {
                byte.to_ascii_lowercase()
            };
            (u16::from(byte), 0)
        }
    };
    let mut bits = 0;
    if modifiers.shift {
        bits |= K_SHIFT_KEY;
    }
    if modifiers.alt {
        bits |= K_ALTERNATE_KEY;
    }
    if modifiers.ctrl || modifiers.command {
        bits |= K_COMMAND_KEY;
    }
    Some(Vst3Key {
        character,
        virtual_code,
        modifiers: bits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(character: u8, virtual_code: i16, modifiers: i16) -> Option<Vst3Key> {
        Some(Vst3Key {
            character: u16::from(character),
            virtual_code,
            modifiers,
        })
    }

    #[test]
    fn letters_digits_and_the_named_keys_map_to_vst3_codes() {
        let none = Modifiers::NONE;
        let shift = Modifiers::SHIFT;
        let ctrl = Modifiers::CTRL;
        assert_eq!(vst3_key(Key::A, none), key(b'a', 0, 0));
        assert_eq!(vst3_key(Key::Z, none), key(b'z', 0, 0));
        assert_eq!(vst3_key(Key::A, shift), key(b'A', 0, K_SHIFT_KEY));
        assert_eq!(vst3_key(Key::Q, ctrl), key(b'q', 0, K_COMMAND_KEY));
        assert_eq!(vst3_key(Key::Num0, none), key(b'0', 0, 0));
        assert_eq!(vst3_key(Key::Num7, none), key(b'7', 0, 0));
        assert_eq!(vst3_key(Key::Space, none), key(b' ', KEY_SPACE, 0));
        assert_eq!(
            vst3_key(Key::Space, ctrl),
            key(b' ', KEY_SPACE, K_COMMAND_KEY)
        );
        assert_eq!(vst3_key(Key::Escape, none), key(0, KEY_ESCAPE, 0));
        assert_eq!(vst3_key(Key::Enter, shift), key(0, KEY_RETURN, K_SHIFT_KEY));
        assert_eq!(
            vst3_key(Key::B, Modifiers::ALT | Modifiers::SHIFT),
            key(b'B', 0, K_SHIFT_KEY | K_ALTERNATE_KEY)
        );
        assert_eq!(vst3_key(Key::F1, none), None, "not a wrapper key");
        assert_eq!(vst3_key(Key::Minus, none), None);
    }
}
