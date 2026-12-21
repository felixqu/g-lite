//! Native Windows Razer 90-byte HID Feature Report protocol implementation.
//! Supports wireless & wired Razer mice (verified on Razer Basilisk X HyperSpeed PID=0x0083)
//! without requiring Razer Synapse, WinUSB/Zadig, or administrator privileges.

use std::thread;
use std::time::Duration;

use crate::hid_win::HidDevice;
use crate::hidpp::features::{BatteryInfo, ChargingState, DpiInfo};

const STATUS_NEW_COMMAND: u8 = 0x00;
const STATUS_BUSY: u8 = 0x01;
const STATUS_SUCCESS: u8 = 0x02;

/// Execute a 90-byte Razer Feature Report transaction (wrapped with 0x00 Report ID -> >= 91 bytes).
fn razer_request(
    dev: &HidDevice,
    tx_id: u8,
    data_size: u8,
    cmd_class: u8,
    cmd_id: u8,
    args: &[u8],
) -> Result<Vec<u8>, String> {
    let feat_len = (dev.info.feature_report_len as usize).max(91);
    let mut pkt = vec![0u8; feat_len];
    pkt[0] = 0x00; // Windows HID Report ID
    pkt[1] = STATUS_NEW_COMMAND;
    pkt[2] = tx_id;
    pkt[3] = 0x00; // remaining packets hi
    pkt[4] = 0x00; // remaining packets lo
    pkt[5] = 0x00; // protocol type
    pkt[6] = data_size;
    pkt[7] = cmd_class;
    pkt[8] = cmd_id;

    for (i, &b) in args.iter().enumerate() {
        if 9 + i < 89 {
            pkt[9 + i] = b;
        }
    }

    // Razer CRC: XOR of report bytes [2..88] -> pkt[3..89]
    let mut crc = 0u8;
    for &b in &pkt[3..89] {
        crc ^= b;
    }
    pkt[89] = crc;

    dev.set_feature(&pkt)?;
    thread::sleep(Duration::from_millis(20));

    let mut resp = vec![0u8; feat_len];
    for _ in 0..6 {
        resp.fill(0);
        resp[0] = 0x00;
        dev.get_feature(&mut resp)?;
        match resp[1] {
            STATUS_SUCCESS => return Ok(resp),
            STATUS_BUSY => {
                thread::sleep(Duration::from_millis(25));
                continue;
            }
            other => {
                return Err(format!(
                    "Razer 协议错误 (class=0x{:02X}, id=0x{:02X}, status=0x{:02X})",
                    cmd_class, cmd_id, other
                ));
            }
        }
    }
    Err("Razer 设备响应超时 (Busy)".into())
}

/// Auto-detect the working Razer transaction ID (0x1F for Basilisk X HyperSpeed / newer HyperSpeed,
/// falling back to 0x3F / 0xFF for older wired/wireless Razer mice).
pub fn probe_transaction_id(dev: &HidDevice) -> Option<u8> {
    for &tx_id in &[0x1Fu8, 0x3Fu8, 0xFFu8] {
        if razer_request(dev, tx_id, 0x02, 0x00, 0x81, &[]).is_ok() {
            return Some(tx_id);
        }
    }
    None
}

pub fn get_firmware_version(dev: &HidDevice, tx_id: u8) -> String {
    match razer_request(dev, tx_id, 0x02, 0x00, 0x81, &[]) {
        Ok(r) => format!("Razer v{}.{}", r[9], r[10]),
        Err(_) => "未知".into(),
    }
}

pub fn get_battery(dev: &HidDevice, tx_id: u8) -> Option<BatteryInfo> {
    let r = razer_request(dev, tx_id, 0x02, 0x07, 0x80, &[]).ok()?;
    let raw = r[10];
    let percentage = (((raw as u16) * 100 + 127) / 255).min(100) as u8;

    let state = match razer_request(dev, tx_id, 0x02, 0x07, 0x84, &[]) {
        Ok(c) if c[10] == 1 => ChargingState::Charging,
        _ => ChargingState::Discharging,
    };

    Some(BatteryInfo { percentage, state })
}

pub fn max_dpi_for_pid(pid: u16) -> u16 {
    match pid {
        0x0083 => 16000, // Razer Basilisk X HyperSpeed (5G Advanced Optical)
        0x007A | 0x007B | 0x007C | 0x007D | 0x0084 | 0x0085 | 0x0088 | 0x008A => 20000,
        0x0094 => 18000, // Orochi V2
        0x0099 | 0x009A | 0x00A5 | 0x00A6 | 0x00AA | 0x00AB | 0x00B6 | 0x00B7 => 30000,
        _ => 20000,
    }
}

pub fn model_name_for_pid(pid: u16) -> Option<&'static str> {
    match pid {
        0x0083 => Some("Razer Basilisk X HyperSpeed"),
        0x007A | 0x007B => Some("Razer Viper Ultimate"),
        0x007C | 0x007D => Some("Razer DeathAdder V2 Pro"),
        0x0088 => Some("Razer Basilisk Ultimate"),
        0x0094 => Some("Razer Orochi V2"),
        0x00A5 | 0x00A6 => Some("Razer Viper V2 Pro"),
        0x00AA | 0x00AB => Some("Razer Basilisk V3 Pro"),
        0x00B6 | 0x00B7 => Some("Razer DeathAdder V3 Pro"),
        _ => None,
    }
}

pub fn get_dpi_info(dev: &HidDevice, tx_id: u8, pid: u16) -> Option<DpiInfo> {
    // Try VARSTORE (0x01) first, then NOSTORE (0x00)
    let r = razer_request(dev, tx_id, 0x07, 0x04, 0x85, &[0x01])
        .or_else(|_| razer_request(dev, tx_id, 0x07, 0x04, 0x85, &[0x00]))
        .ok()?;
    let dpi_x = u16::from_be_bytes([r[10], r[11]]);
    if dpi_x == 0 {
        return None;
    }
    Some(DpiInfo {
        current_dpi: dpi_x,
        default_dpi: 1600,
        min_dpi: 100,
        max_dpi: max_dpi_for_pid(pid),
        step: 50,
    })
}

pub fn set_dpi(dev: &HidDevice, tx_id: u8, dpi: u16) -> Result<(), String> {
    let clamped = dpi.clamp(100, 30000);
    let [hi, lo] = clamped.to_be_bytes();
    // Write to VARSTORE (0x01) so the mouse remembers DPI cleanly; fall back to NOSTORE (0x00) if rejected
    razer_request(dev, tx_id, 0x07, 0x04, 0x05, &[0x01, hi, lo, hi, lo, 0x00, 0x00])
        .or_else(|_| razer_request(dev, tx_id, 0x07, 0x04, 0x05, &[0x00, hi, lo, hi, lo, 0x00, 0x00]))?;
    Ok(())
}

pub fn get_polling_rate_hz(dev: &HidDevice, tx_id: u8) -> Option<(u16, Vec<u16>)> {
    let r = razer_request(dev, tx_id, 0x01, 0x00, 0x85, &[]).ok()?;
    let hz = match r[9] {
        0x01 => 1000,
        0x02 => 500,
        0x04 => 250,
        0x08 => 125,
        _ => return None,
    };
    let supported = if hz == 250 {
        vec![125, 250, 500, 1000]
    } else {
        vec![125, 500, 1000]
    };
    Some((hz, supported))
}

pub fn set_polling_rate_hz(dev: &HidDevice, tx_id: u8, hz: u16) -> Result<(), String> {
    let code = match hz {
        1000 => 0x01u8,
        500 => 0x02u8,
        250 => 0x04u8,
        125 => 0x08u8,
        _ => 0x01u8,
    };
    razer_request(dev, tx_id, 0x01, 0x00, 0x05, &[code])?;
    Ok(())
}
