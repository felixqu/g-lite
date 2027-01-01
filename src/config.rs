//! Persistent local configuration (DPI presets, macros, key remaps, auto-start).

use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use crate::hidpp::features::RgbConfig;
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
    /// Per-device remembered RGB lighting config (keyed by device name) so sleep/wake & app restart auto-restore it.
    #[serde(default)]
    pub device_rgb: HashMap<String, RgbConfig>,
    /// Built-in LAN software KVM (G-Flow) settings.
    #[serde(default)]
    pub flow: FlowConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowRole {
    Disabled,
    Host,
    Client,
}

impl Default for FlowRole {
    fn default() -> Self {
        Self::Disabled
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowEdge {
    Left,
    Right,
}

impl Default for FlowEdge {
    fn default() -> Self {
        Self::Right
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowConfig {
    #[serde(default)]
    pub role: FlowRole,
    #[serde(default)]
    pub edge: FlowEdge,
    #[serde(default = "default_flow_port")]
    pub port: u16,
    #[serde(default)]
    pub peer_ip: String,
    #[serde(default)]
    pub peer_name: String,
    #[serde(default = "default_flow_pin")]
    pub pin: String,
    #[serde(default = "default_true")]
    pub sync_clipboard: bool,
}

fn default_flow_port() -> u16 {
    24800
}

fn default_flow_pin() -> String {
    "glite".into()
}

impl Default for FlowConfig {
    fn default() -> Self {
        Self {
            role: FlowRole::Disabled,
            edge: FlowEdge::Right,
            port: default_flow_port(),
            peer_ip: String::new(),
            peer_name: String::new(),
            pin: default_flow_pin(),
            sync_clipboard: true,
        }
    }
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
            device_rgb: HashMap::new(),
            flow: FlowConfig::default(),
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
const TASK_NAME: &str = "GLite";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn current_user_id() -> Option<String> {
    let user = std::env::var("USERNAME").ok()?;
    if user.trim().is_empty() {
        return None;
    }
    if let Ok(domain) = std::env::var("USERDOMAIN") {
        if !domain.trim().is_empty() {
            return Some(format!("{}\\{}", domain.trim(), user.trim()));
        }
    }
    Some(user.trim().to_string())
}

fn query_scheduled_task_xml() -> Option<String> {
    let out = Command::new("schtasks.exe")
        .args(["/Query", "/TN", TASK_NAME, "/XML"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    // schtasks /XML may output UTF-16LE or UTF-8 depending on Windows locale
    if out.stdout.len() >= 2 && out.stdout[0] == 0xFF && out.stdout[1] == 0xFE {
        let u16s: Vec<u16> = out.stdout[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Some(String::from_utf16_lossy(&u16s))
    } else {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

fn create_scheduled_task(exe: &Path) -> Result<(), String> {
    let user_id = current_user_id().ok_or_else(|| "无法获取当前 Windows 用户名".to_string())?;
    let exe_str = exe.to_string_lossy();
    let dir_str = exe
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Description>G-Lite Logitech HID++ Lightweight Utility</Description>\r\n\
  </RegistrationInfo>\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <Enabled>true</Enabled>\r\n\
      <UserId>{user}</UserId>\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <UserId>{user}</UserId>\r\n\
      <LogonType>InteractiveToken</LogonType>\r\n\
      <RunLevel>LeastPrivilege</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <IdleSettings>\r\n\
      <StopOnIdleEnd>false</StopOnIdleEnd>\r\n\
      <RestartOnIdle>false</RestartOnIdle>\r\n\
    </IdleSettings>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>4</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{cmd}</Command>\r\n\
      <Arguments>--minimized</Arguments>\r\n\
      <WorkingDirectory>{dir}</WorkingDirectory>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n",
        user = xml_escape(&user_id),
        cmd = xml_escape(&exe_str),
        dir = xml_escape(&dir_str),
    );

    let tmp_xml = std::env::temp_dir().join("glite_autostart_task.xml");
    fs::write(&tmp_xml, xml.as_bytes()).map_err(|e| e.to_string())?;

    let out = Command::new("schtasks.exe")
        .args([
            "/Create",
            "/TN",
            TASK_NAME,
            "/XML",
            &tmp_xml.to_string_lossy(),
            "/F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = fs::remove_file(&tmp_xml);

    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "schtasks 创建失败: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(e.to_string()),
    }
}

fn delete_scheduled_task() {
    let _ = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

pub fn is_autostart_enabled() -> bool {
    if query_scheduled_task_xml().is_some() {
        return true;
    }
    get_run_value(APP_REG_NAME).is_some()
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

/// If autostart is enabled (via Task Scheduler, Run\GLite, or legacy Run\LogiLite):
/// - Auto-migrates legacy Run registry autostart to fast Task Scheduler ONLOGON (bypasses Explorer's 10s delay).
/// - Keeps the executable path in sync whenever g-lite.exe is moved or upgraded.
pub fn sync_autostart_path_if_enabled() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };

    if let Some(xml) = query_scheduled_task_xml() {
        // Ensure no duplicate Run registry entry remains
        delete_run_value(APP_REG_NAME);
        delete_run_value(LEGACY_APP_REG_NAME);

        let expected_tag = format!("<Command>{}</Command>", xml_escape(&exe.to_string_lossy()));
        if !xml.to_ascii_lowercase().contains(&expected_tag.to_ascii_lowercase()) {
            let _ = set_autostart(true);
        }
        return;
    }

    let legacy = get_run_value(LEGACY_APP_REG_NAME);
    let existing = get_run_value(APP_REG_NAME);
    if legacy.is_some() || existing.is_some() {
        // Automatically upgrade existing Run entry to fast Task Scheduler ONLOGON (falls back to Run if denied)
        delete_run_value(LEGACY_APP_REG_NAME);
        let _ = set_autostart(true);
    }
}

fn set_run_registry(enable: bool, exe: Option<&Path>) -> Result<(), String> {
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
            let exe_path = match exe {
                Some(p) => p.to_string_lossy().into_owned(),
                None => std::env::current_exe()
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .into_owned(),
            };
            let val = format!("\"{}\" --minimized", exe_path);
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

pub fn set_autostart(enable: bool) -> Result<(), String> {
    if enable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        // Prefer Task Scheduler ONLOGON (starts immediately at login, bypassing Explorer's 10s StartupDelay)
        if create_scheduled_task(&exe).is_ok() {
            delete_run_value(APP_REG_NAME);
            delete_run_value(LEGACY_APP_REG_NAME);
            return Ok(());
        }
        // Fallback to HKCU\...\Run if Task Scheduler creation is restricted
        delete_run_value(LEGACY_APP_REG_NAME);
        set_run_registry(true, Some(&exe))
    } else {
        delete_scheduled_task();
        set_run_registry(false, None)
    }
}
