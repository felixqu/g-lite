//! Lightweight Windows low-level keyboard remapper & macro execution engine.
//! Uses WH_KEYBOARD_LL + SendInput with LLKHF_INJECTED filtering to avoid recursion.

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_SYSKEYDOWN,
};

use crate::config::{MacroAction, MacroRule, MacroStep};

struct EngineState {
    enabled: AtomicBool,
    rules: Mutex<Vec<MacroRule>>,
}

static ENGINE: OnceLock<Arc<EngineState>> = OnceLock::new();
static LAST_KEY_TICK: AtomicU32 = AtomicU32::new(0);

/// Returns milliseconds since the last physical keyboard press (independent of mouse movement).
/// Used to accurately detect wireless keyboard LED sleep & keypress wakeups.
pub fn keyboard_idle_ms() -> u32 {
    let last = LAST_KEY_TICK.load(Ordering::Relaxed);
    if last == 0 {
        return 0;
    }
    unsafe { GetTickCount().wrapping_sub(last) }
}

pub fn start_macro_engine(enabled: bool, initial_rules: Vec<MacroRule>) {
    LAST_KEY_TICK.store(unsafe { GetTickCount() }, Ordering::Relaxed);
    let state = ENGINE.get_or_init(|| {
        Arc::new(EngineState {
            enabled: AtomicBool::new(enabled),
            rules: Mutex::new(initial_rules.clone()),
        })
    });
    state.enabled.store(enabled, Ordering::Relaxed);
    *state.rules.lock().unwrap() = initial_rules;

    thread::Builder::new()
        .name("macro-hook".into())
        .spawn(|| unsafe {
            let hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), 0 as _, 0);
            if hook.is_null() {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, 0 as _, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            UnhookWindowsHookEx(hook);
        })
        .ok();
}

pub fn update_macro_engine(enabled: bool, rules: Vec<MacroRule>) {
    if let Some(state) = ENGINE.get() {
        state.enabled.store(enabled, Ordering::Relaxed);
        *state.rules.lock().unwrap() = rules;
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && (wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN) {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        // Ignore our own injected keys to prevent infinite loops
        if (kb.flags & LLKHF_INJECTED) == 0 {
            LAST_KEY_TICK.store(unsafe { GetTickCount() }, Ordering::Relaxed);
            if let Some(state) = ENGINE.get() {
                if state.enabled.load(Ordering::Relaxed) {
                    let matched_action = {
                        let guard = state.rules.lock().unwrap();
                        guard
                            .iter()
                            .find(|r| r.enabled && r.trigger_vk == kb.vkCode)
                            .map(|r| r.action.clone())
                    };
                    if let Some(action) = matched_action {
                        thread::spawn(move || execute_action(&action));
                        return 1; // Swallow original key
                    }
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

pub fn execute_action(action: &MacroAction) {
    match action {
        MacroAction::KeyCombo { modifiers, key_vk } => {
            for &m in modifiers {
                send_vk(m, false);
            }
            send_vk(*key_vk, false);
            thread::sleep(Duration::from_millis(12));
            send_vk(*key_vk, true);
            for &m in modifiers.iter().rev() {
                send_vk(m, true);
            }
        }
        MacroAction::Sequence { steps } => {
            for step in steps {
                match *step {
                    MacroStep::KeyDown(vk) => send_vk(vk, false),
                    MacroStep::KeyUp(vk) => send_vk(vk, true),
                    MacroStep::KeyTap(vk) => {
                        send_vk(vk, false);
                        thread::sleep(Duration::from_millis(12));
                        send_vk(vk, true);
                    }
                    MacroStep::DelayMs(ms) => {
                        thread::sleep(Duration::from_millis(ms.min(10000) as u64));
                    }
                }
            }
        }
        MacroAction::TypeText { text } => {
            for ch in text.encode_utf16() {
                send_unicode(ch, false);
                send_unicode(ch, true);
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn send_vk(vk: u16, key_up: bool) {
    unsafe {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}

fn send_unicode(ch: u16, key_up: bool) {
    unsafe {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: ch,
                    dwFlags: KEYEVENTF_UNICODE | if key_up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}

/// Common virtual key choices for UI dropdowns.
pub const COMMON_KEYS: &[(u16, &str)] = &[
    (0x7C, "F13 (推荐G键绑定)"),
    (0x7D, "F14 (推荐G键绑定)"),
    (0x7E, "F15 (推荐G键绑定)"),
    (0x7F, "F16 (推荐G键绑定)"),
    (0x80, "F17"),
    (0x81, "F18"),
    (0x82, "F19"),
    (0x83, "F20"),
    (0x70, "F1"),
    (0x71, "F2"),
    (0x72, "F3"),
    (0x73, "F4"),
    (0x74, "F5"),
    (0x75, "F6"),
    (0x76, "F7"),
    (0x77, "F8"),
    (0x78, "F9"),
    (0x79, "F10"),
    (0x7A, "F11"),
    (0x7B, "F12"),
    (0x41, "A"),
    (0x43, "C"),
    (0x56, "V"),
    (0x58, "X"),
    (0x5A, "Z"),
    (0x20, "Space"),
    (0x0D, "Enter"),
    (0x09, "Tab"),
    (0x1B, "Esc"),
    (0xAD, "音量静音 (Mute)"),
    (0xAE, "音量减 (Vol-)"),
    (0xAF, "音量加 (Vol+)"),
    (0xB3, "播放/暂停 (Play/Pause)"),
    (0xB0, "下一曲 (Next)"),
    (0xB1, "上一曲 (Prev)"),
];

pub fn vk_label(vk: u16) -> String {
    if let Some((_, name)) = COMMON_KEYS.iter().find(|(k, _)| *k == vk) {
        return (*name).to_string();
    }
    if (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk) {
        return format!("{}", (vk as u8) as char);
    }
    format!("VK 0x{:02X}", vk)
}
