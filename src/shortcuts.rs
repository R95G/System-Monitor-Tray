//! Global keyboard shortcut for showing/hiding the floating window.
//!
//! The shortcut uses `RegisterHotKey`, so there is no keyboard hook and no
//! cost until a key is pressed. The binding is stored in
//! `HKCU\Software\SystemMonitorTray` in hotkey-control format: virtual-key code in
//! the low byte, `HOTKEYF_*` modifier flags in the next byte.

use std::ffi::c_void;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const HK_TOGGLE: i32 = 1;
/// Posted to the owner window when the shortcut is saved; `wParam` is 1 for Save.
pub const WM_SHORTCUTS: u32 = WM_APP + 5;

/// When showing the window via the shortcut.
pub const POPUP_ALWAYS: u32 = 0;
/// Default: not while an exclusive full-screen game owns the display, which
/// would drop out of full screen (and often minimize) if a window appeared.
pub const POPUP_EXCEPT_GAMES: u32 = 1;
pub const POPUP_NEVER: u32 = 2;

const KEY: PCWSTR = w!("Software\\System Monitor Tray");
const HOTKEYF_SHIFT: u32 = 0x1;
const HOTKEYF_CONTROL: u32 = 0x2;
const HOTKEYF_ALT: u32 = 0x4;
const HOTKEYF_EXT: u32 = 0x8;

#[derive(Clone, Copy, PartialEq)]
pub struct Hotkeys {
    /// Virtual-key + modifier flags, hotkey-control format (0 = unbound).
    pub toggle: u32,
    pub popup: u32,
}

impl Hotkeys {
    pub fn load() -> Self {
        let popup = get(w!("Popup")).filter(|&p| p <= POPUP_NEVER).unwrap_or(POPUP_EXCEPT_GAMES);
        Self { toggle: get(w!("HotkeyToggle")).unwrap_or(0) & 0xFFFF, popup }
    }

    pub fn save(&self) {
        set(w!("HotkeyToggle"), self.toggle);
        set(w!("Popup"), self.popup);
    }

    /// Whether a shortcut press should show the window right now.
    pub fn show_popup(&self) -> bool {
        match self.popup {
            POPUP_ALWAYS => true,
            POPUP_NEVER => false,
            _ => !fullscreen_game(),
        }
    }

    /// Registers the shortcut, or nothing if it is already taken.
    pub fn register(&self, hwnd: HWND) -> std::result::Result<(), String> {
        unregister(hwnd);
        if vk(self.toggle) == 0 {
            return Ok(());
        }
        if unsafe { RegisterHotKey(hwnd, HK_TOGGLE, mods(self.toggle), vk(self.toggle)) }.is_err() {
            unregister(hwnd);
            return Err(format!("{} is already used by another app. Please pick a different shortcut.", describe(self.toggle)));
        }
        Ok(())
    }

    /// Rejects combinations that would break normal typing.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let v = vk(self.toggle);
        if v == 0 {
            return Ok(());
        }
        let special = (0x70..=0x87).contains(&v) || v == 0x13 || v == 0x91; // F1-F24, Pause, Scroll Lock
        if flags(self.toggle) & (HOTKEYF_CONTROL | HOTKEYF_ALT) == 0 && !special {
            return Err(format!(
                "{} would stop that key working in other apps. Please add Ctrl or Alt.",
                describe(self.toggle)
            ));
        }
        Ok(())
    }
}

/// Packs a virtual key plus the modifier state into the hotkey-control
/// format stored in the registry (0 stays "unbound").
pub fn pack(vk: u32, ctrl: bool, alt: bool, shift: bool) -> u32 {
    let mut f = 0u32;
    if shift {
        f |= HOTKEYF_SHIFT;
    }
    if ctrl {
        f |= HOTKEYF_CONTROL;
    }
    if alt {
        f |= HOTKEYF_ALT;
    }
    if is_extended_key(vk) {
        f |= HOTKEYF_EXT;
    }
    (vk & 0xFF) | (f << 8)
}

/// True while an app runs Direct3D in exclusive full-screen mode: the signal
/// Windows uses to hold back its own notifications during games.
pub fn fullscreen_game() -> bool {
    unsafe { SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) }
}

pub fn unregister(hwnd: HWND) {
    unsafe {
        let _ = UnregisterHotKey(hwnd, HK_TOGGLE);
    }
}

fn vk(hk: u32) -> u32 {
    hk & 0xFF
}

fn flags(hk: u32) -> u32 {
    (hk >> 8) & 0xFF
}

fn mods(hk: u32) -> HOT_KEY_MODIFIERS {
    let f = flags(hk);
    let mut m = HOT_KEY_MODIFIERS(0);
    if f & HOTKEYF_SHIFT != 0 {
        m |= MOD_SHIFT;
    }
    if f & HOTKEYF_CONTROL != 0 {
        m |= MOD_CONTROL;
    }
    if f & HOTKEYF_ALT != 0 {
        m |= MOD_ALT;
    }
    m
}

/// Keys that live on the E0-prefixed part of the keyboard. Without the
/// extended flag their scan code is ambiguous (e.g. 0x4D = "Right" with E0,
/// but numpad "6" without it), so they are always treated as extended.
pub fn is_extended_key(vk: u32) -> bool {
    matches!(
        vk,
        0x21 // Page up
            | 0x22 // Page down
            | 0x23 // End
            | 0x24 // Home
            | 0x25 // Left
            | 0x26 // Up
            | 0x27 // Right
            | 0x28 // Down
            | 0x2D // Insert
            | 0x2E // Delete
            | 0x6F // Numpad divide
            | 0x5B // Left Win
            | 0x5C // Right Win
            | 0xA3 // Right Ctrl
            | 0xA5 // Right Alt
    )
}

/// "Ctrl + Alt + Up", as shown in the hotkey control.
pub fn describe(hk: u32) -> String {
    let f = flags(hk);
    let mut parts: Vec<String> = Vec::new();
    for (bit, name) in [(HOTKEYF_CONTROL, "Ctrl"), (HOTKEYF_ALT, "Alt"), (HOTKEYF_SHIFT, "Shift")] {
        if f & bit != 0 {
            parts.push(name.into());
        }
    }
    unsafe {
        let scan = MapVirtualKeyW(vk(hk), MAPVK_VK_TO_VSC) as i32;
        // Trust the stored flag, but also force the extended bit for keys that
        // only exist with an E0 prefix, so old values still name correctly.
        let ext = if f & HOTKEYF_EXT != 0 || is_extended_key(vk(hk)) { 1 << 24 } else { 0 };
        let mut buf = [0u16; 64];
        let n = GetKeyNameTextW((scan << 16) | ext, &mut buf) as usize;
        parts.push(if n > 0 { String::from_utf16_lossy(&buf[..n]) } else { format!("Key {}", vk(hk)) });
    }
    parts.join(" + ")
}

fn get(name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, KEY, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut c_void), Some(&mut n)).is_err() {
            return None;
        }
    }
    Some(v)
}

fn set(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, windows::Win32::System::Registry::REG_DWORD.0, Some(&v as *const _ as *const c_void), 4);
    }
}


