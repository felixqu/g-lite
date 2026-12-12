//! Persistent local configuration (DPI presets, macros, key remaps, auto-start).

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub dpi_presets: Vec<u16>,
    pub minimize_to_tray_on_close: bool,
    #[serde(default = "default_true")]
    pub start_minimized_to_tray: bool,
    pub macro_engine_enabled: bool,
    pub macros: Vec<MacroRule>,
    /// Per-device remembered target DPI (keyed by device name) so sleep/wake & app restart auto-restore it.
    #[serde(default)]
    pub device_dpi: HashMap<String, u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroRule {
    pub name: String,
    pub enabled: bool,
    /// Trigger virtual key code (e.g. VK_F13..VK_F24, VK_XBUTTON1, VK_XBUTTON2, or regular keys)
    pub trigger_vk: u32,
    pub action: MacroAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MacroAction {
    /// Remap to a key chord (e.g., Ctrl+C, Alt+Tab)
    KeyCombo { modifiers: Vec<u16>, key_vk: u16 },
    /// Multi-step sequence with delays (milliseconds)
    Sequence { steps: Vec<MacroStep> },
    /// Type a short text string
    TypeText { text: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MacroStep {
    KeyDown(u16),
    KeyUp(u16),
    KeyTap(u16),
    DelayMs(u32),
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            dpi_presets: vec![400, 800, 1200, 1600, 3200],
            minimize_to_tray_on_close: true,
            start_minimized_to_tray: true,
            macro_engine_enabled: true,
            device_dpi: HashMap::new(),
            macros: vec![
                MacroRule {
                    name: "快速复制 (F13 -> Ctrl+C)".into(),
                    enabled: false,
                    trigger_vk: 0x7C, // VK_F13
                    action: MacroAction::KeyCombo {
                        modifiers: vec![0x11], // VK_CONTROL
                        key_vk: 0x43,          // 'C'
                    },
                },
                MacroRule {
                    name: "快速粘贴 (F14 -> Ctrl+V)".into(),
                    enabled: false,
                    trigger_vk: 0x7D, // VK_F14
                    action: MacroAction::KeyCombo {
                        modifiers: vec![0x11], // VK_CONTROL
                        key_vk: 0x56,          // 'V'
                    },
                },
                MacroRule {
                    name: "一键静音 (F15 -> Volume Mute)".into(),
                    enabled: false,
                    trigger_vk: 0x7E, // VK_F15
                    action: MacroAction::KeyCombo {
                        modifiers: vec![],
                        key_vk: 0xAD, // VK_VOLUME_MUTE
                    },
                },
            ],
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("GLite").join("config.json")
}

fn legacy_config_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("LogiLite").join("config.json")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Self>(&content) {
                return cfg;
            }
        }
        // Smoothly migrate from legacy LogiLite config if present
        let legacy = legacy_config_path();
        if let Ok(content) = fs::read_to_string(&legacy) {
            if let Ok(cfg) = serde_json::from_str::<Self>(&content) {
                cfg.save();
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_REG_NAME: &str = "GLite";
const LEGACY_APP_REG_NAME: &str = "LogiLite";

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let subkey = to_wide(RUN_SUBKEY);
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let name = to_wide(APP_REG_NAME);
        let mut reg_type = 0u32;
        let mut size = 0u32;
        let exists = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut size,
        ) == 0;
        RegCloseKey(hkey);
        exists
    }
}

/// Read a raw Run registry string value by name, if present.
fn get_run_value(value_name: &str) -> Option<String> {
    unsafe {
        let subkey = to_wide(RUN_SUBKEY);
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let name = to_wide(value_name);
        let mut reg_type = 0u32;
        let mut byte_len = 0u32;
        let query_len = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut byte_len,
        );
        if query_len != 0 || byte_len == 0 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (byte_len as usize + 1) / 2];
        let ok = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            buf.as_mut_ptr() as *mut u8,
            &mut byte_len,
        ) == 0;
        RegCloseKey(hkey);
        if !ok {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

fn delete_run_value(value_name: &str) {
    unsafe {
        let subkey = to_wide(RUN_SUBKEY);
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) == 0 {
            let name = to_wide(value_name);
            RegDeleteValueW(hkey, name.as_ptr());
            RegCloseKey(hkey);
        }
    }
}

/// If autostart is enabled (under GLite or legacy LogiLite), ensure the registry points to the current exe path.
pub fn sync_autostart_path_if_enabled() {
    let legacy = get_run_value(LEGACY_APP_REG_NAME);
    let existing = get_run_value(APP_REG_NAME);

    if legacy.is_some() {
        delete_run_value(LEGACY_APP_REG_NAME);
        let _ = set_autostart(true);
        return;
    }

    let Some(existing) = existing else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let desired = format!("\"{}\" --minimized", exe.to_string_lossy());
    if !existing.eq_ignore_ascii_case(&desired) {
        let _ = set_autostart(true);
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let subkey = to_wide(RUN_SUBKEY);
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != 0
        {
            return Err("无法打开开机自启注册表项".into());
        }

        let name = to_wide(APP_REG_NAME);
        let res = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into_owned();
            let val = format!("\"{}\" --minimized", exe);
            let wide_val = to_wide(&val);
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                wide_val.as_ptr() as *const u8,
                (wide_val.len() * 2) as u32,
            )
        } else {
            let r = RegDeleteValueW(hkey, name.as_ptr());
            let legacy_name = to_wide(LEGACY_APP_REG_NAME);
            RegDeleteValueW(hkey, legacy_name.as_ptr());
            // ERROR_FILE_NOT_FOUND (2) is fine when disabling
            if r == 2 { 0 } else { r }
        };

        RegCloseKey(hkey);
        if res == 0 {
            Ok(())
        } else {
            Err(format!("写入注册表失败 (code {})", res))
        }
    }
}
