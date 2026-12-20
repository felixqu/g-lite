//! High-level HID++ 2.0 feature implementations tailored for Logitech G devices
//! (including G502 X LIGHTSPEED/PLUS and G913/G915 TKL).

use std::collections::HashMap;
use serde::{Deserialize, Serialize};

use crate::hid_win::HidDevice;
use crate::hidpp::protocol::{hidpp20_request, HidppError};

// Well-known HID++ 2.0 Feature IDs
pub const FEAT_ROOT: u16 = 0x0000;
pub const FEAT_FEATURE_SET: u16 = 0x0001;
pub const FEAT_FW_VERSION: u16 = 0x0003;
pub const FEAT_DEVICE_NAME: u16 = 0x0005;
pub const FEAT_BATTERY_STATUS: u16 = 0x1000;
pub const FEAT_BATTERY_VOLTAGE: u16 = 0x1001;
pub const FEAT_UNIFIED_BATTERY: u16 = 0x1004;
pub const FEAT_WIRELESS_STATUS: u16 = 0x1D4B;
pub const FEAT_ADJUSTABLE_DPI: u16 = 0x2201;
pub const FEAT_EXT_ADJUSTABLE_DPI: u16 = 0x2202;
pub const FEAT_REPORT_RATE: u16 = 0x8060;
pub const FEAT_EXT_REPORT_RATE: u16 = 0x8061;
pub const FEAT_BRIGHTNESS_CONTROL: u16 = 0x8040;
pub const FEAT_COLOR_LED_EFFECTS: u16 = 0x8070;
pub const FEAT_RGB_EFFECTS: u16 = 0x8071;
pub const FEAT_PER_KEY_LIGHTING: u16 = 0x8081;
pub const FEAT_ONBOARD_PROFILES: u16 = 0x8100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Headset,
    Other(u8),
}

impl DeviceKind {
    pub fn label(&self) -> &'static str {
        match self {
            DeviceKind::Mouse => "鼠标",
            DeviceKind::Keyboard => "键盘",
            DeviceKind::Headset => "耳机",
            DeviceKind::Other(_) => "外设",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargingState {
    Discharging,
    Charging,
    ChargingSlow,
    Full,
    Error,
    Unknown,
}

impl ChargingState {
    pub fn label(&self) -> &'static str {
        match self {
            ChargingState::Discharging => "使用中",
            ChargingState::Charging => "充电中",
            ChargingState::ChargingSlow => "慢速充电",
            ChargingState::Full => "已充满",
            ChargingState::Error => "充电异常",
            ChargingState::Unknown => "未知",
        }
    }

    pub fn is_charging(&self) -> bool {
        matches!(self, ChargingState::Charging | ChargingState::ChargingSlow)
    }
}

#[derive(Debug, Clone)]
pub struct BatteryInfo {
    pub percentage: u8,
    pub state: ChargingState,
}

#[derive(Debug, Clone)]
pub struct DpiInfo {
    pub current_dpi: u16,
    #[allow(dead_code)]
    pub default_dpi: u16,
    pub min_dpi: u16,
    pub max_dpi: u16,
    pub step: u16,
}

#[derive(Debug, Clone)]
pub struct OnboardInfo {
    pub is_onboard_mode: bool,
    pub profile_count: u8,
    pub current_profile: u8, // 1-based
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RgbMode {
    Off,
    Fixed,
    Breathing,
    ColorCycle,
}

impl RgbMode {
    pub fn label(&self) -> &'static str {
        match self {
            RgbMode::Off => "关闭灯光",
            RgbMode::Fixed => "固定常亮",
            RgbMode::Breathing => "呼吸灯效",
            RgbMode::ColorCycle => "光谱循环",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RgbConfig {
    pub mode: RgbMode,
    pub color: [u8; 3],
    pub speed_ms: u16,  // e.g. 1000..=10000
    pub brightness: u8, // 1..=100
}

impl Default for RgbConfig {
    fn default() -> Self {
        Self {
            mode: RgbMode::Fixed,
            color: [0, 180, 255],
            speed_ms: 4000,
            brightness: 80,
        }
    }
}

/// Ping a device index (1..=6 for receiver, 0xFF for wired USB) and return HID++ protocol version.
pub fn ping(dev: &HidDevice, dev_idx: u8) -> Result<(u8, u8), HidppError> {
    let res = hidpp20_request(dev, dev_idx, 0x00, 0x01, &[0x00, 0x00, 0x5A], 250)?;
    if res[2] == 0x5A {
        Ok((res[0], res[1]))
    } else {
        Err(HidppError::InvalidResponse)
    }
}

/// Resolve a 16-bit HID++ 2.0 Feature ID to its device-local 8-bit Feature Index.
pub fn get_feature_index(dev: &HidDevice, dev_idx: u8, feat_id: u16) -> Result<Option<u8>, HidppError> {
    let hi = (feat_id >> 8) as u8;
    let lo = (feat_id & 0xFF) as u8;
    let res = hidpp20_request(dev, dev_idx, 0x00, 0x00, &[hi, lo], 300)?;
    if res[0] == 0 {
        Ok(None)
    } else {
        Ok(Some(res[0]))
    }
}

/// Enumerate all HID++ 2.0 features supported by the device (returns map of FeatureID -> FeatureIndex).
pub fn discover_features(dev: &HidDevice, dev_idx: u8) -> HashMap<u16, u8> {
    let mut map = HashMap::new();
    map.insert(FEAT_ROOT, 0x00);

    if let Ok(Some(fs_idx)) = get_feature_index(dev, dev_idx, FEAT_FEATURE_SET) {
        map.insert(FEAT_FEATURE_SET, fs_idx);
        if let Ok(cnt_res) = hidpp20_request(dev, dev_idx, fs_idx, 0x00, &[], 300) {
            let count = cnt_res[0].min(64);
            for i in 1..=count {
                if let Ok(f_res) = hidpp20_request(dev, dev_idx, fs_idx, 0x01, &[i], 250) {
                    let fid = u16::from_be_bytes([f_res[0], f_res[1]]);
                    if fid != 0 {
                        map.insert(fid, i);
                    }
                }
            }
            return map;
        }
    }

    // Fallback: probe key features individually
    for &fid in &[
        FEAT_FW_VERSION,
        FEAT_DEVICE_NAME,
        FEAT_BATTERY_STATUS,
        FEAT_BATTERY_VOLTAGE,
        FEAT_UNIFIED_BATTERY,
        FEAT_ADJUSTABLE_DPI,
        FEAT_EXT_ADJUSTABLE_DPI,
        FEAT_REPORT_RATE,
        FEAT_EXT_REPORT_RATE,
        FEAT_COLOR_LED_EFFECTS,
        FEAT_RGB_EFFECTS,
        FEAT_ONBOARD_PROFILES,
    ] {
        if let Ok(Some(idx)) = get_feature_index(dev, dev_idx, fid) {
            map.insert(fid, idx);
        }
    }
    map
}

pub fn get_device_name_and_kind(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> (String, DeviceKind) {
    let Some(&idx) = features.get(&FEAT_DEVICE_NAME) else {
        return (String::new(), DeviceKind::Other(0));
    };

    let mut name_bytes = Vec::new();
    if let Ok(len_res) = hidpp20_request(dev, dev_idx, idx, 0x00, &[], 300) {
        let total_len = len_res[0] as usize;
        let mut offset = 0usize;
        while offset < total_len && offset < 64 {
            if let Ok(chunk) = hidpp20_request(dev, dev_idx, idx, 0x01, &[offset as u8], 300) {
                let take = (total_len - offset).min(16);
                name_bytes.extend_from_slice(&chunk[..take]);
                offset += take;
            } else {
                break;
            }
        }
    }

    let name = String::from_utf8_lossy(&name_bytes)
        .trim_end_matches('\0')
        .trim()
        .to_string();

    let kind = match hidpp20_request(dev, dev_idx, idx, 0x02, &[], 300) {
        Ok(r) => match r[0] {
            0 | 2 => DeviceKind::Keyboard,
            3 | 4 | 5 => DeviceKind::Mouse,
            8 => DeviceKind::Headset,
            other => DeviceKind::Other(other),
        },
        Err(_) => DeviceKind::Other(0),
    };

    (name, kind)
}

pub fn get_firmware_version(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> String {
    let Some(&idx) = features.get(&FEAT_FW_VERSION) else {
        return "未知".into();
    };
    let count = match hidpp20_request(dev, dev_idx, idx, 0x00, &[], 300) {
        Ok(r) => r[0].min(8),
        Err(_) => return "未知".into(),
    };
    for entity in 0..count {
        if let Ok(r) = hidpp20_request(dev, dev_idx, idx, 0x01, &[entity], 300) {
            let entity_type = r[0] & 0x0F;
            // entity_type 0 = main firmware
            if entity_type == 0 {
                let prefix = String::from_utf8_lossy(&r[1..4]).trim().to_string();
                let rev = bcd_to_u8(r[4]);
                let build = bcd_to_u8(r[5]);
                let extra = u16::from_be_bytes([r[6], r[7]]);
                return format!("{} {:02}.{:02}.{:04X}", prefix, rev, build, extra);
            }
        }
    }
    "未知".into()
}

fn bcd_to_u8(b: u8) -> u8 {
    ((b >> 4) * 10) + (b & 0x0F)
}

pub fn get_battery(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> Option<BatteryInfo> {
    // Prefer 0x1004 UnifiedBattery (used by G502 X & G913 TKL)
    if let Some(&idx) = features.get(&FEAT_UNIFIED_BATTERY) {
        if let Ok(r) = hidpp20_request(dev, dev_idx, idx, 0x01, &[], 350) {
            let pct = r[0].min(100);
            let state = match r[2] {
                0 => ChargingState::Discharging,
                1 => ChargingState::Charging,
                2 => ChargingState::ChargingSlow,
                3 => ChargingState::Full,
                4 => ChargingState::Error,
                _ => ChargingState::Unknown,
            };
            return Some(BatteryInfo {
                percentage: pct,
                state,
            });
        }
    }

    // 0x1001 BatteryVoltage (used by G913/G915 TKL & several LIGHTSPEED devices)
    if let Some(&idx) = features.get(&FEAT_BATTERY_VOLTAGE) {
        if let Ok(r) = hidpp20_request(dev, dev_idx, idx, 0x00, &[], 350) {
            let mv = u16::from_be_bytes([r[0], r[1]]);
            let flags = r[2];
            let pct = voltage_mv_to_percent(mv);
            let state = if (flags & 0x80) != 0 {
                match flags & 0x07 {
                    0 => ChargingState::Charging,
                    1 => ChargingState::Full,
                    2 => ChargingState::ChargingSlow,
                    _ => ChargingState::Charging,
                }
            } else {
                ChargingState::Discharging
            };
            return Some(BatteryInfo {
                percentage: pct,
                state,
            });
        }
    }

    // Fallback to 0x1000 BatteryStatus
    if let Some(&idx) = features.get(&FEAT_BATTERY_STATUS) {
        if let Ok(r) = hidpp20_request(dev, dev_idx, idx, 0x00, &[], 350) {
            let pct = r[0].min(100);
            let state = match r[2] {
                0 => ChargingState::Discharging,
                1 | 2 => ChargingState::Charging,
                3 => ChargingState::Full,
                4 => ChargingState::ChargingSlow,
                5 | 6 => ChargingState::Error,
                _ => ChargingState::Unknown,
            };
            return Some(BatteryInfo {
                percentage: pct,
                state,
            });
        }
    }

    None
}

pub fn get_dpi_info(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> Option<DpiInfo> {
    // 1. Modern Logitech G mice (G502 X, PRO X Superlight 2, etc.): 0x2202 ExtendedAdjustableDPI
    if let Some(&idx) = features.get(&FEAT_EXT_ADJUSTABLE_DPI) {
        let cur_res = hidpp20_request(dev, dev_idx, idx, 0x05, &[0x00], 350).ok()?;
        let current_dpi = u16::from_be_bytes([cur_res[1], cur_res[2]]);
        let default_dpi = u16::from_be_bytes([cur_res[3], cur_res[4]]);

        // Query DPI list page 0 to determine min_dpi (HERO 25K / HERO 2 sensors support 100..=25600)
        let mut min_dpi = 100u16;
        let max_dpi = 25600u16;
        let step = 50u16;
        if let Ok(list) = hidpp20_request(dev, dev_idx, idx, 0x02, &[0x00], 350) {
            let first = u16::from_be_bytes([list[3], list[4]]);
            if (50..=800).contains(&first) {
                min_dpi = first;
            }
        }

        return Some(DpiInfo {
            current_dpi: if current_dpi == 0 { 800 } else { current_dpi },
            default_dpi: if default_dpi == 0 { 800 } else { default_dpi },
            min_dpi,
            max_dpi,
            step,
        });
    }

    // 2. Classic HID++ 2.0 mice: 0x2201 AdjustableDPI
    let &idx = features.get(&FEAT_ADJUSTABLE_DPI)?;

    let mut min_dpi = 100u16;
    let mut max_dpi = 25600u16;
    let mut step = 50u16;

    if let Ok(list) = hidpp20_request(dev, dev_idx, idx, 0x01, &[0x00], 350) {
        // Parse pairs of u16 starting at list[1..] (list[0] is sensor index)
        let mut vals = Vec::new();
        let mut i = 1;
        while i + 1 < 16 {
            let v = u16::from_be_bytes([list[i], list[i + 1]]);
            if v == 0 {
                break;
            }
            vals.push(v);
            i += 2;
        }
        if vals.len() >= 3 && vals[1] >= 0xE000 {
            min_dpi = vals[0];
            step = (vals[1] - 0xE000).max(1);
            max_dpi = vals[2];
        } else if !vals.is_empty() {
            min_dpi = *vals.first().unwrap();
            max_dpi = *vals.last().unwrap();
            step = 50;
        }
    }

    let cur_res = hidpp20_request(dev, dev_idx, idx, 0x02, &[0x00], 350).ok()?;
    let current_dpi = u16::from_be_bytes([cur_res[1], cur_res[2]]);
    let default_dpi = u16::from_be_bytes([cur_res[3], cur_res[4]]);

    Some(DpiInfo {
        current_dpi: if current_dpi == 0 { 800 } else { current_dpi },
        default_dpi: if default_dpi == 0 { 800 } else { default_dpi },
        min_dpi,
        max_dpi,
        step,
    })
}

pub fn set_dpi(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    dpi: u16,
) -> Result<(), HidppError> {
    let [hi, lo] = dpi.to_be_bytes();

    // 1. 0x2202 ExtendedAdjustableDPI: func 0x06 [sensor=0, x_hi, x_lo, y_hi, y_lo, lod=0]
    if let Some(&idx) = features.get(&FEAT_EXT_ADJUSTABLE_DPI) {
        hidpp20_request(dev, dev_idx, idx, 0x06, &[0x00, hi, lo, hi, lo, 0x00], 350)?;
        return Ok(());
    }

    // 2. 0x2201 AdjustableDPI: func 0x03 [sensor=0, dpi_hi, dpi_lo]
    let &idx = features
        .get(&FEAT_ADJUSTABLE_DPI)
        .ok_or(HidppError::InvalidResponse)?;
    hidpp20_request(dev, dev_idx, idx, 0x03, &[0x00, hi, lo], 350)?;
    Ok(())
}

pub fn get_report_rate_hz(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> Option<(u16, Vec<u16>)> {
    if let Some(&idx) = features.get(&FEAT_EXT_REPORT_RATE) {
        let supported = match hidpp20_request(dev, dev_idx, idx, 0x01, &[], 300) {
            Ok(r) => {
                // 0x8061 returns a 16-bit big-endian bitmask (e.g. 0x000F => 125/250/500/1000Hz)
                let mask = u16::from_be_bytes([r[0], r[1]]);
                let table = [125u16, 250, 500, 1000, 2000, 4000, 8000];
                let mut v = Vec::new();
                for (bit, &hz) in table.iter().enumerate() {
                    if (mask & (1u16 << bit)) != 0 {
                        v.push(hz);
                    }
                }
                if v.is_empty() {
                    vec![125, 250, 500, 1000]
                } else {
                    v
                }
            }
            Err(_) => vec![125, 250, 500, 1000],
        };
        if let Ok(r) = hidpp20_request(dev, dev_idx, idx, 0x02, &[], 300) {
            let hz = match r[0] {
                0 => 125,
                1 => 250,
                2 => 500,
                3 => 1000,
                4 => 2000,
                5 => 4000,
                6 => 8000,
                _ => 1000,
            };
            return Some((hz, supported));
        }
    }

    if let Some(&idx) = features.get(&FEAT_REPORT_RATE) {
        let supported = match hidpp20_request(dev, dev_idx, idx, 0x00, &[], 300) {
            Ok(r) => {
                let mask = r[0];
                let mut v = Vec::new();
                if (mask & 0x80) != 0 {
                    v.push(125);
                }
                if (mask & 0x08) != 0 {
                    v.push(250);
                }
                if (mask & 0x02) != 0 {
                    v.push(500);
                }
                if (mask & 0x01) != 0 {
                    v.push(1000);
                }
                if v.is_empty() {
                    vec![125, 250, 500, 1000]
                } else {
                    v
                }
            }
            Err(_) => vec![125, 250, 500, 1000],
        };
        if let Ok(r) = hidpp20_request(dev, dev_idx, idx, 0x01, &[], 300) {
            let hz = if r[0] == 0 { 1000 } else { 1000 / (r[0] as u16) };
            return Some((hz, supported));
        }
    }

    None
}

pub fn set_report_rate_hz(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    hz: u16,
) -> Result<(), HidppError> {
    if let Some(&idx) = features.get(&FEAT_EXT_REPORT_RATE) {
        let code = match hz {
            125 => 0,
            250 => 1,
            500 => 2,
            1000 => 3,
            2000 => 4,
            4000 => 5,
            8000 => 6,
            _ => 3,
        };
        hidpp20_request(dev, dev_idx, idx, 0x03, &[code], 350)?;
        return Ok(());
    }

    if let Some(&idx) = features.get(&FEAT_REPORT_RATE) {
        let ms = (1000 / hz.max(125)).max(1) as u8;
        hidpp20_request(dev, dev_idx, idx, 0x02, &[ms], 350)?;
        return Ok(());
    }

    Err(HidppError::InvalidResponse)
}

pub fn get_onboard_info(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> Option<OnboardInfo> {
    let &idx = features.get(&FEAT_ONBOARD_PROFILES)?;
    let desc = hidpp20_request(dev, dev_idx, idx, 0x00, &[], 350).ok()?;
    let profile_count = desc[3].clamp(1, 5);

    let mode_res = hidpp20_request(dev, dev_idx, idx, 0x02, &[], 350).ok()?;
    let is_onboard_mode = mode_res[0] == 1;

    let cur_res = hidpp20_request(dev, dev_idx, idx, 0x04, &[], 350).ok()?;
    let profile_id = u16::from_be_bytes([cur_res[0], cur_res[1]]);
    let current_profile = if (1..=5).contains(&profile_id) {
        profile_id as u8
    } else {
        1
    };

    Some(OnboardInfo {
        is_onboard_mode,
        profile_count,
        current_profile,
    })
}

pub fn set_onboard_mode(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    onboard: bool,
) -> Result<(), HidppError> {
    let &idx = features
        .get(&FEAT_ONBOARD_PROFILES)
        .ok_or(HidppError::InvalidResponse)?;
    let mode = if onboard { 1u8 } else { 2u8 };
    hidpp20_request(dev, dev_idx, idx, 0x01, &[mode], 350)?;
    Ok(())
}

pub fn set_onboard_profile(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    profile_1based: u8,
) -> Result<(), HidppError> {
    let &idx = features
        .get(&FEAT_ONBOARD_PROFILES)
        .ok_or(HidppError::InvalidResponse)?;
    let pid = (profile_1based.clamp(1, 5)) as u16;
    let [hi, lo] = pid.to_be_bytes();
    hidpp20_request(dev, dev_idx, idx, 0x03, &[hi, lo], 350)?;
    Ok(())
}

pub fn supports_rgb(features: &HashMap<u16, u8>) -> bool {
    features.contains_key(&FEAT_RGB_EFFECTS) || features.contains_key(&FEAT_COLOR_LED_EFFECTS)
}

pub fn get_brightness_percent(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
) -> Option<u8> {
    let &idx = features.get(&FEAT_BRIGHTNESS_CONTROL)?;
    let r = hidpp20_request(dev, dev_idx, idx, 0x01, &[], 300).ok()?;
    let val = u16::from_be_bytes([r[0], r[1]]).min(100);
    Some(val as u8)
}

pub fn set_brightness_percent(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    pct: u8,
) -> Result<(), HidppError> {
    let &idx = features
        .get(&FEAT_BRIGHTNESS_CONTROL)
        .ok_or(HidppError::InvalidResponse)?;
    let val = pct.min(100);
    hidpp20_request(dev, dev_idx, idx, 0x02, &[0x00, val], 350)?;
    Ok(())
}

pub fn has_per_key_lighting(features: &HashMap<u16, u8>) -> bool {
    features.contains_key(&FEAT_PER_KEY_LIGHTING)
}

/// Paint every key + media + modifier + logo LED on 0x8081 PerKeyLighting keyboards (G913 TKL / G915)
/// with a solid RGB color and commit the framebuffer.
pub fn paint_per_key_solid(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    r: u8,
    g: u8,
    b: u8,
    claim_sw_layer: bool,
) -> Result<(), HidppError> {
    let &pk_idx = features
        .get(&FEAT_PER_KEY_LIGHTING)
        .ok_or(HidppError::InvalidResponse)?;

    if claim_sw_layer {
        if let Some(&rgb_idx) = features.get(&FEAT_RGB_EFFECTS) {
            // Normal lighting power-save behavior + claim 0x8081 software RGB layer
            let _ = hidpp20_request(dev, dev_idx, rgb_idx, 0x07, &[0x00], 250);
            let _ = hidpp20_request(dev, dev_idx, rgb_idx, 0x05, &[0x01, 0x03, 0x05], 300);
        }
    }

    let mut key_ids: Vec<u8> = Vec::with_capacity(140);
    key_ids.extend(0x01u8..=0x65); // Main keyboard matrix (HID usages)
    key_ids.extend(0xB0u8..=0xBF); // Media / Game mode / Brightness / G-keys
    key_ids.extend(0xD0u8..=0xD7); // G Logo & status LEDs
    key_ids.extend(0xE0u8..=0xE7); // Left/Right Ctrl, Shift, Alt, Win

    for chunk in key_ids.chunks(4) {
        let mut pkt = [0u8; 16];
        for (i, &kid) in chunk.iter().enumerate() {
            let base = i * 4;
            pkt[base] = kid;
            pkt[base + 1] = r;
            pkt[base + 2] = g;
            pkt[base + 3] = b;
        }
        let _ = hidpp20_request(dev, dev_idx, pk_idx, 0x01, &pkt, 120);
    }
    hidpp20_request(dev, dev_idx, pk_idx, 0x07, &[], 300)?;
    Ok(())
}

pub fn apply_rgb_config(
    dev: &HidDevice,
    dev_idx: u8,
    features: &HashMap<u16, u8>,
    cfg: &RgbConfig,
) -> Result<(), HidppError> {
    let has_hw_brightness = features.contains_key(&FEAT_BRIGHTNESS_CONTROL);
    let brightness = cfg.brightness.clamp(1, 100);
    // Avoid double-dimming when hardware 0x8040 BrightnessControl is present
    let (r, g, b) = if has_hw_brightness {
        (cfg.color[0], cfg.color[1], cfg.color[2])
    } else {
        let scale = (brightness as f32) / 100.0;
        (
            (cfg.color[0] as f32 * scale).round() as u8,
            (cfg.color[1] as f32 * scale).round() as u8,
            (cfg.color[2] as f32 * scale).round() as u8,
        )
    };
    let [p_hi, p_lo] = cfg.speed_ms.clamp(500, 20000).to_be_bytes();

    // Sync hardware backlight brightness via 0x8040 BrightnessControl (verified on G913 TKL)
    if has_hw_brightness {
        let target_pct = if cfg.mode == RgbMode::Off { 0 } else { brightness };
        let _ = set_brightness_percent(dev, dev_idx, features, target_pct);
    }

    // 1. Modern per-key keyboards (G913 TKL / G915): drive Off / Fixed / Breathing / ColorCycle
    //    reliably via 0x8071 f05([0x01,0x03,0x05]) + 0x8081 PerKeyLighting (+ 0x8040 for Breathing).
    if has_per_key_lighting(features) {
        let (ir, ig, ib) = match cfg.mode {
            RgbMode::Off => (0, 0, 0),
            RgbMode::Fixed | RgbMode::Breathing => (r, g, b),
            RgbMode::ColorCycle => (255, 0, 0),
        };
        paint_per_key_solid(dev, dev_idx, features, ir, ig, ib, true)?;
        return Ok(());
    }

    // 2. 0x8071 RGBEffects without 0x8081 (e.g. mice / headsets)
    if let Some(&idx) = features.get(&FEAT_RGB_EFFECTS) {
        let _ = hidpp20_request(dev, dev_idx, idx, 0x07, &[0x00], 250);
        let mut cluster_count = 0u8;
        for c in 0..4u8 {
            if hidpp20_request(dev, dev_idx, idx, 0x00, &[c], 250).is_ok() {
                cluster_count = c + 1;
            } else {
                break;
            }
        }
        if cluster_count == 0 {
            cluster_count = 2;
        }

        for cluster in 0..cluster_count {
            let params: [u8; 12] = match cfg.mode {
                RgbMode::Off => [cluster, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                RgbMode::Fixed => [cluster, 0x01, r, g, b, 0, 0, 0, 0, 0, 0, 0],
                RgbMode::Breathing => [
                    cluster, 0x02, r, g, b, p_hi, p_lo, 0x00, brightness, 0, 0, 0,
                ],
                RgbMode::ColorCycle => [
                    cluster, 0x03, 0, 0, 0, 0, 0, p_hi, p_lo, brightness, 0, 0,
                ],
            };
            hidpp20_request(dev, dev_idx, idx, 0x01, &params, 350)?;
        }
        return Ok(());
    }

    // 0x8070 ColorLedEffects (legacy LIGHTSYNC)
    if let Some(&idx) = features.get(&FEAT_COLOR_LED_EFFECTS) {
        let zone_count = match hidpp20_request(dev, dev_idx, idx, 0x00, &[], 300) {
            Ok(info) => info[0].clamp(1, 4),
            Err(_) => 2,
        };
        for zone in 0..zone_count {
            let params: [u8; 11] = match cfg.mode {
                RgbMode::Off => [zone, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                RgbMode::Fixed => [zone, 0x01, r, g, b, 0, 0, 0, 0, 0, 0],
                RgbMode::Breathing => [
                    zone,
                    0x0A,
                    r,
                    g,
                    b,
                    p_hi,
                    p_lo,
                    0x00,
                    cfg.brightness.clamp(1, 100),
                    0,
                    0,
                ],
                RgbMode::ColorCycle => [
                    zone,
                    0x03,
                    0,
                    0,
                    0,
                    0,
                    0,
                    p_hi,
                    p_lo,
                    cfg.brightness.clamp(1, 100),
                    0,
                ],
            };
            hidpp20_request(dev, dev_idx, idx, 0x03, &params, 350)?;
        }
        return Ok(());
    }

    Err(HidppError::InvalidResponse)
}

pub fn feature_name(id: u16) -> &'static str {
    match id {
        0x0000 => "IRoot",
        0x0001 => "IFeatureSet",
        0x0003 => "DeviceFwVersion",
        0x0005 => "DeviceName",
        0x0007 => "DeviceFriendlyName",
        0x1000 => "BatteryStatus",
        0x1001 => "BatteryVoltage",
        0x1004 => "UnifiedBattery",
        0x1806 => "ConfigurableDeviceProperties",
        0x1B04 => "SpecialKeysMSEButtons",
        0x1D4B => "WirelessDeviceStatus",
        0x2201 => "AdjustableDPI",
        0x2202 => "ExtendedAdjustableDPI",
        0x40A3 => "FnInversion",
        0x4521 => "DisableKeys",
        0x8010 => "GKey",
        0x8020 => "MKeys",
        0x8030 => "MR",
        0x8040 => "BrightnessControl",
        0x8060 => "ReportRate",
        0x8061 => "ExtendedReportRate",
        0x8070 => "ColorLedEffects",
        0x8071 => "RGBEffects (LIGHTSYNC)",
        0x8081 => "PerKeyLighting",
        0x8100 => "OnboardProfiles",
        0x8110 => "MouseButtonSpy",
        _ => "VendorFeature",
    }
}

/// Convert Logitech Li-Po battery voltage in mV to approximate state-of-charge percentage (0..=100).
/// Based on Solaar / libratbag empirical discharge curve for 0x1001 BatteryVoltage.
fn voltage_mv_to_percent(mv: u16) -> u8 {
    const TABLE: &[(u16, u8)] = &[
        (4186, 100),
        (4067, 90),
        (3989, 80),
        (3922, 70),
        (3859, 60),
        (3811, 50),
        (3778, 40),
        (3751, 30),
        (3717, 20),
        (3671, 10),
        (3646, 5),
        (3500, 0),
    ];
    if mv >= TABLE[0].0 {
        return 100;
    }
    for win in TABLE.windows(2) {
        let (hi_v, hi_p) = win[0];
        let (lo_v, lo_p) = win[1];
        if mv >= lo_v {
            let ratio = (mv - lo_v) as f32 / (hi_v - lo_v) as f32;
            return (lo_p as f32 + ratio * (hi_p - lo_p) as f32).round() as u8;
        }
    }
    0
}
