// SPDX-License-Identifier: GPL-3.0-only
//! Translate native keycodes without ever creating a String of typed text.
use std::{io, os::fd::OwnedFd};
use xkbcommon::xkb::{self, compose};

pub struct Keyboard {
    state: xkb::State,
    compose: Option<compose::State>,
    mask: (u32, u32, u32, u32),
    group: u32,
}

pub enum Key {
    Character(u32),
    Backspace,
    /// Ctrl+Backspace: the whole password.
    Clear,
    Enter,
    Escape,
    Tab(bool),
    Layout,
    /// Move focus to a control index: Tab's target, or an accessibility Focus request.
    Focus(u32),
    Ignore,
}

impl Keyboard {
    pub fn new(fd: OwnedFd, size: u32) -> io::Result<Self> {
        if size == 0 || size > 1024 * 1024 {
            return Err(io::Error::other("invalid keyboard map size"));
        }
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        // The mapping contains keyboard definitions, never input characters.
        let keymap = unsafe {
            xkb::Keymap::new_from_fd(
                &context,
                fd,
                size as usize,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
        }?
        .ok_or_else(|| io::Error::other("invalid keyboard map"))?;
        let compose = compose::Table::new_from_locale(
            &context,
            std::ffi::OsStr::new("C.UTF-8"),
            compose::COMPILE_NO_FLAGS,
        )
        .ok()
        .map(|table| compose::State::new(&table, compose::STATE_NO_FLAGS));
        Ok(Self {
            state: xkb::State::new(&keymap),
            compose,
            mask: (0, 0, 0, 0),
            group: 0,
        })
    }
    pub fn modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.mask = (depressed, latched, locked, group);
        self.state
            .update_mask(depressed, latched, locked, 0, 0, self.group + group);
    }
    pub fn layout(&self) -> String {
        let keymap = self.state.get_keymap();
        let group = self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        keymap.layout_get_name(group).to_owned()
    }
    pub fn layout_count(&self) -> u32 {
        self.state.get_keymap().num_layouts()
    }
    pub fn switch_layout(&mut self) {
        let count = self.layout_count();
        if count <= 1 {
            return;
        }
        self.group = (self.group + 1) % count;
        let (a, b, c, d) = self.mask;
        self.modifiers(a, b, c, d);
        self.reset();
    }
    pub fn caps(&self) -> bool {
        self.state
            .mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_EFFECTIVE)
    }
    pub fn reset(&mut self) {
        if let Some(compose) = &mut self.compose {
            compose.reset();
        }
    }
    pub fn key(&mut self, raw: u32) -> Key {
        let code = xkb::Keycode::new(raw + 8);
        let sym = self.state.key_get_one_sym(code);
        let shift = self
            .state
            .mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE);
        // Ctrl/Alt/Super chords are shortcuts, never password text (AltGr is Mod5, Shift and Caps still type).
        let chord = [xkb::MOD_NAME_CTRL, xkb::MOD_NAME_ALT, xkb::MOD_NAME_LOGO]
            .into_iter()
            .any(|m| self.state.mod_name_is_active(m, xkb::STATE_MODS_EFFECTIVE));
        let ctrl = self
            .state
            .mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
        match sym.raw() {
            0xff08 => return if ctrl { Key::Clear } else { Key::Backspace },
            0xff0d | 0xff8d => return Key::Enter,
            0xff1b => {
                self.reset();
                return Key::Escape;
            }
            0xff09 | 0xfe20 => return Key::Tab(shift),
            0xffc9 => {
                return if self.layout_count() > 1 {
                    Key::Layout
                } else {
                    Key::Ignore
                };
            }
            _ => (),
        }
        // No clipboard, accessibility SetValue, external IME, or editing history.
        if chord {
            return Key::Ignore;
        }
        let mut codepoint = self.state.key_get_utf32(code);
        if let Some(compose) = &mut self.compose {
            compose.feed(sym);
            match compose.status() {
                compose::Status::Composing => return Key::Ignore,
                compose::Status::Cancelled => {
                    compose.reset();
                    return Key::Ignore;
                }
                compose::Status::Composed => {
                    codepoint = compose.keysym().map(xkb::keysym_to_utf32).unwrap_or(0);
                    compose.reset();
                }
                compose::Status::Nothing => compose.reset(),
            }
        }
        if char::from_u32(codepoint).is_some_and(|c| !c.is_control()) {
            Key::Character(codepoint)
        } else {
            Key::Ignore
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Seek, SeekFrom, Write},
        os::fd::{FromRawFd, OwnedFd},
    };

    fn keyboard(layout: &str, variant: &str) -> Keyboard {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let map = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            layout,
            variant,
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let mut text = map.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1).into_bytes();
        text.push(0);
        let fd = unsafe { libc::memfd_create(c"clasp-test-keymap".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0);
        let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
        file.write_all(&text).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        Keyboard::new(file.into(), text.len() as u32).unwrap()
    }
    #[test]
    fn non_us_layout_caps_and_clipboard_shortcuts() {
        let mut k = keyboard("us,no", "");
        assert_eq!(k.layout_count(), 2);
        assert!(matches!(k.key(88), Key::Layout));
        assert!(matches!(k.key(39), Key::Character(59)));
        k.switch_layout();
        assert!(matches!(k.key(39), Key::Character(248)));
        let caps = k.state.get_keymap().mod_get_index(xkb::MOD_NAME_CAPS);
        k.modifiers(0, 0, 1 << caps, 0);
        assert!(k.caps());
        assert!(matches!(k.key(30), Key::Character(65)));
        let ctrl = k.state.get_keymap().mod_get_index(xkb::MOD_NAME_CTRL);
        k.modifiers(1 << ctrl, 0, 0, 0);
        assert!(matches!(k.key(46), Key::Ignore));
    }

    #[test]
    fn alt_and_super_chords_are_ignored_but_altgr_and_shift_type() {
        let mut k = keyboard("no", "");
        let bit = |k: &Keyboard, m| 1 << k.state.get_keymap().mod_get_index(m);
        for m in [xkb::MOD_NAME_ALT, xkb::MOD_NAME_LOGO, xkb::MOD_NAME_CTRL] {
            k.modifiers(bit(&k, m), 0, 0, 0);
            assert!(matches!(k.key(20), Key::Ignore), "{m}");
        }
        k.modifiers(bit(&k, "Mod5"), 0, 0, 0);
        assert!(matches!(k.key(3), Key::Character(64)));
        k.modifiers(bit(&k, xkb::MOD_NAME_SHIFT), 0, 0, 0);
        assert!(matches!(k.key(20), Key::Character(84)));
        k.modifiers(0, 0, 0, 0);
        assert!(matches!(k.key(20), Key::Character(116)));
    }

    #[test]
    fn ctrl_backspace_clears_and_ctrl_does_not_stick() {
        let mut k = keyboard("no", "");
        let ctrl = 1 << k.state.get_keymap().mod_get_index(xkb::MOD_NAME_CTRL);
        assert!(matches!(k.key(14), Key::Backspace));
        k.modifiers(ctrl, 0, 0, 0);
        assert!(matches!(k.key(14), Key::Clear));
        k.modifiers(0, 0, 0, 0);
        assert!(matches!(k.key(14), Key::Backspace));
        assert!(matches!(k.key(30), Key::Character(97)));
    }

    #[test]
    fn one_layout_ignores_f12_without_changing_the_layout() {
        let mut k = keyboard("no", "");
        assert_eq!(k.layout_count(), 1);
        assert!(matches!(k.key(88), Key::Ignore));
        k.switch_layout();
        assert_eq!(k.layout(), "Norwegian");
    }
    #[test]
    fn dead_key_composes_without_a_text_event() {
        let mut k = keyboard("us", "intl");
        assert!(matches!(k.key(40), Key::Ignore));
        assert!(matches!(k.key(18), Key::Character(233)));
        assert!(matches!(k.key(40), Key::Ignore));
        k.reset();
        assert!(matches!(k.key(18), Key::Character(101)));
    }
}
