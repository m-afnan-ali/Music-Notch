//! The show / hide shortcut: Ctrl+Alt+N.
//!
//! On many keyboards the AltGr key counts as Ctrl+Alt, and AltGr+N types a
//! letter (ń on Polish ones). The shortcut would swallow it, so where an
//! installed keyboard needs it, the shortcut is Ctrl+Alt+Shift+N instead.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::{
    core::{w, PCWSTR},
    Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::*},
};

/// Id of the hotkey.
pub const TOGGLE: i32 = 1;
const N: u32 = 0x4E;
static SHIFT: AtomicBool = AtomicBool::new(false);

/// Skipped quietly if another app owns the shortcut.
pub fn register(host: HWND) {
    let mut list = [HKL::default(); 32];
    let n = unsafe { GetKeyboardLayoutList(Some(&mut list)) }.clamp(0, 32) as usize;
    let shift = list[..n].iter().any(|l| types_a_letter(*l));
    SHIFT.store(shift, Ordering::Relaxed);
    let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT | if shift { MOD_SHIFT } else { HOT_KEY_MODIFIERS(0) };
    let _ = unsafe { RegisterHotKey(Some(host), TOGGLE, mods, N) };
}

/// Whether Ctrl+Alt+N writes something with this keyboard layout.
fn types_a_letter(layout: HKL) -> bool {
    let mut keys = [0u8; 256];
    keys[VK_CONTROL.0 as usize] = 0x80;
    keys[VK_MENU.0 as usize] = 0x80;
    let mut out = [0u16; 8];
    unsafe {
        let code = MapVirtualKeyExW(N, MAPVK_VK_TO_VSC, Some(layout));
        // 4: don't disturb what the user is typing.
        ToUnicodeEx(N, code, &keys, &mut out, 4, Some(layout)) != 0
    }
}

/// For Settings.
pub fn label() -> &'static str {
    if SHIFT.load(Ordering::Relaxed) {
        "Ctrl + Alt + Shift + N"
    } else {
        "Ctrl + Alt + N"
    }
}

/// For the menu.
pub fn menu(hidden: bool) -> PCWSTR {
    match (hidden, SHIFT.load(Ordering::Relaxed)) {
        (true, false) => w!("Show notch\tCtrl+Alt+N"),
        (false, false) => w!("Hide notch\tCtrl+Alt+N"),
        (true, true) => w!("Show notch\tCtrl+Alt+Shift+N"),
        (false, true) => w!("Hide notch\tCtrl+Alt+Shift+N"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds a keyboard for a moment, so it isn't part of the normal tests:
    /// `cargo test polish -- --ignored`
    #[test]
    #[ignore]
    fn polish_keyboards_need_their_n() {
        unsafe {
            let quiet = KLF_NOTELLSHELL;
            let mut before = [HKL::default(); 32];
            let n = GetKeyboardLayoutList(Some(&mut before)) as usize;
            let results = [w!("00000409"), w!("00000415"), w!("00000407")].map(|id| {
                let layout = LoadKeyboardLayoutW(id, quiet).unwrap();
                let types = types_a_letter(layout);
                if !before[..n].contains(&layout) {
                    let _ = UnloadKeyboardLayout(layout);
                }
                types
            });
            assert_eq!(results, [false, true, false]); // US, Polish, German
        }
    }
}
