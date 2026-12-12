//! Logitech HID++ 2.0 low-level packet framing and request/response transaction engine.

use std::time::{Duration, Instant};

use crate::hid_win::HidDevice;

pub const REPORT_ID_SHORT: u8 = 0x10;
pub const REPORT_ID_LONG: u8 = 0x11;
pub const SHORT_MSG_LEN: usize = 7;
pub const LONG_MSG_LEN: usize = 20;

/// Software ID embedded in the low nibble of the function byte (1..=15).
/// Using a distinct non-zero ID lets us distinguish our responses from asynchronous device events (sw_id == 0).
const SW_ID: u8 = 0x0A;

#[derive(Debug, Clone)]
pub enum HidppError {
    Io(String),
    Timeout,
    DeviceError { feature_idx: u8, error_code: u8 },
    Hidpp10Error { error_code: u8 },
    InvalidResponse,
}

impl std::fmt::Display for HidppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HidppError::Io(s) => write!(f, "IO 错误: {}", s),
            HidppError::Timeout => write!(f, "设备响应超时"),
            HidppError::DeviceError {
                feature_idx,
                error_code,
            } => write!(
                f,
                "HID++ 2.0 错误 (feature=0x{:02X}, code=0x{:02X}: {})",
                feature_idx,
                error_code,
                hidpp20_error_name(*error_code)
            ),
            HidppError::Hidpp10Error { error_code } => {
                write!(f, "HID++ 1.0 错误 (code=0x{:02X})", error_code)
            }
            HidppError::InvalidResponse => write!(f, "无效的设备响应"),
        }
    }
}

fn hidpp20_error_name(code: u8) -> &'static str {
    match code {
        0x01 => "Unknown",
        0x02 => "InvalidArgument",
        0x03 => "OutOfRange",
        0x04 => "HwError",
        0x05 => "LogitechInternal",
        0x06 => "InvalidFeatureIndex",
        0x07 => "InvalidFunctionId",
        0x08 => "Busy",
        0x09 => "Unsupported",
        _ => "Other",
    }
}

/// Send an HID++ 2.0 request and wait for the matching response payload (up to 16 bytes of params).
pub fn hidpp20_request(
    dev: &HidDevice,
    dev_idx: u8,
    feature_idx: u8,
    func_id: u8,
    params: &[u8],
    timeout_ms: u64,
) -> Result<[u8; 16], HidppError> {
    let use_long = dev.info.output_report_len >= LONG_MSG_LEN as u16;
    let msg_len = if use_long { LONG_MSG_LEN } else { SHORT_MSG_LEN };
    let report_id = if use_long {
        REPORT_ID_LONG
    } else {
        REPORT_ID_SHORT
    };

    let mut packet = vec![0u8; msg_len];
    packet[0] = report_id;
    packet[1] = dev_idx;
    packet[2] = feature_idx;
    packet[3] = ((func_id & 0x0F) << 4) | (SW_ID & 0x0F);

    let max_params = msg_len - 4;
    let copy_len = params.len().min(max_params);
    packet[4..4 + copy_len].copy_from_slice(&params[..copy_len]);

    dev.write_report(&packet, 300).map_err(HidppError::Io)?;

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let read_len = (dev.info.input_report_len as usize).max(LONG_MSG_LEN);
    let mut buf = vec![0u8; read_len];

    while Instant::now() < deadline {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .max(10) as u32;

        match dev.read_report(&mut buf, remaining.min(150)) {
            Ok(Some(n)) if n >= SHORT_MSG_LEN => {
                let r_id = buf[0];
                if r_id != REPORT_ID_SHORT && r_id != REPORT_ID_LONG {
                    continue;
                }
                let r_dev = buf[1];
                if r_dev != dev_idx {
                    continue;
                }

                // HID++ 2.0 Error response: sub_id == 0xFF
                if buf[2] == 0xFF && n >= 6 {
                    let err_feat = buf[3];
                    let err_func_sw = buf[4];
                    let err_code = buf[5];
                    if err_feat == feature_idx
                        && (err_func_sw >> 4) == (func_id & 0x0F)
                        && (err_func_sw & 0x0F) == SW_ID
                    {
                        return Err(HidppError::DeviceError {
                            feature_idx: err_feat,
                            error_code: err_code,
                        });
                    }
                    continue;
                }

                // HID++ 1.0 Error response (e.g. receiver says device offline: 0x8F)
                if buf[2] == 0x8F && n >= 6 {
                    if buf[3] == feature_idx {
                        return Err(HidppError::Hidpp10Error { error_code: buf[5] });
                    }
                    continue;
                }

                // Normal matching response
                if buf[2] == feature_idx
                    && (buf[3] >> 4) == (func_id & 0x0F)
                    && (buf[3] & 0x0F) == SW_ID
                {
                    let mut out = [0u8; 16];
                    let payload_len = (n - 4).min(16);
                    out[..payload_len].copy_from_slice(&buf[4..4 + payload_len]);
                    return Ok(out);
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => continue,
            Err(e) => return Err(HidppError::Io(e)),
        }
    }

    Err(HidppError::Timeout)
}
