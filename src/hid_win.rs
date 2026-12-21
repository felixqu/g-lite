//! Pure-Rust Windows native HID device enumeration & Overlapped I/O transport.
//! Zero C compiler dependency: calls SetupAPI + hid.dll + kernel32 directly via windows-sys.

use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
    HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidP_GetCaps, HIDD_ATTRIBUTES,
    HIDP_CAPS, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

pub const LOGITECH_VID: u16 = 0x046D;
pub const RAZER_VID: u16 = 0x1532;
pub const HIDPP_USAGE_PAGE: u16 = 0xFF00;

#[derive(Debug, Clone)]
pub struct HidDeviceInfo {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    #[allow(dead_code)]
    pub version_number: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_len: u16,
    pub output_report_len: u16,
    pub feature_report_len: u16,
    pub product_string: String,
}

pub struct HidDevice {
    handle: HANDLE,
    pub info: HidDeviceInfo,
}

// HANDLE is thread-safe to move between threads when owned exclusively by HidDevice.
unsafe impl Send for HidDevice {}

impl Drop for HidDevice {
    fn drop(&mut self) {
        if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Enumerate all present Logitech HID++ vendor-defined interfaces (UsagePage == 0xFF00).
pub fn enumerate_logitech_hidpp() -> Vec<HidDeviceInfo> {
    enumerate_hid_filtered("vid_046d", |info| {
        info.vendor_id == LOGITECH_VID && info.usage_page == HIDPP_USAGE_PAGE
    })
}

/// Enumerate all present Razer HID interfaces that expose the 90-byte Feature Report channel (>= 91 bytes with Report ID).
pub fn enumerate_razer_hid() -> Vec<HidDeviceInfo> {
    enumerate_hid_filtered("vid_1532", |info| {
        info.vendor_id == RAZER_VID && info.feature_report_len >= 91
    })
}

fn enumerate_hid_filtered<F>(vid_substr: &str, filter: F) -> Vec<HidDeviceInfo>
where
    F: Fn(&HidDeviceInfo) -> bool,
{
    let mut results = Vec::new();
    unsafe {
        let mut hid_guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut hid_guid);

        let dev_info = SetupDiGetClassDevsW(
            &hid_guid,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if dev_info == INVALID_HANDLE_VALUE as isize {
            return results;
        }

        let mut index = 0u32;
        loop {
            let mut iface_data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            iface_data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;

            let ok = SetupDiEnumDeviceInterfaces(
                dev_info,
                null(),
                &hid_guid,
                index,
                &mut iface_data,
            );
            if ok == 0 {
                break;
            }
            index += 1;

            let mut required_size = 0u32;
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface_data,
                null_mut(),
                0,
                &mut required_size,
                null_mut(),
            );
            if required_size == 0 {
                continue;
            }

            let mut buf = vec![0u8; required_size as usize];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            // On 64-bit Windows, cbSize for SP_DEVICE_INTERFACE_DETAIL_DATA_W is 8; on 32-bit it is 6.
            (*detail).cbSize = if cfg!(target_pointer_width = "64") {
                8
            } else {
                6
            };

            let ok = SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &iface_data,
                detail,
                required_size,
                null_mut(),
                null_mut(),
            );
            if ok == 0 {
                continue;
            }

            // Extract wide string path
            let path_ptr = (*detail).DevicePath.as_ptr();
            let mut len = 0usize;
            while *path_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(path_ptr, len);
            let path = OsString::from_wide(slice).to_string_lossy().into_owned();

            // Quick filter by VID in path to avoid opening unrelated HID devices
            if !path.to_ascii_lowercase().contains(vid_substr) {
                continue;
            }

            if let Some(info) = probe_device_info(&path) {
                if filter(&info) {
                    results.push(info);
                }
            }
        }

        SetupDiDestroyDeviceInfoList(dev_info);
    }
    results
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsString::from(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn probe_device_info(path: &str) -> Option<HidDeviceInfo> {
    unsafe {
        let wide = to_wide_null(path);
        // Open with 0 access first to query metadata even if exclusively held
        let handle = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }

        let mut attrs: HIDD_ATTRIBUTES = std::mem::zeroed();
        attrs.Size = size_of::<HIDD_ATTRIBUTES>() as u32;
        if HidD_GetAttributes(handle, &mut attrs) == 0 {
            CloseHandle(handle);
            return None;
        }

        let mut preparsed: PHIDP_PREPARSED_DATA = 0;
        if HidD_GetPreparsedData(handle, &mut preparsed) == 0 {
            CloseHandle(handle);
            return None;
        }

        let mut caps: HIDP_CAPS = std::mem::zeroed();
        let caps_status = HidP_GetCaps(preparsed, &mut caps);
        HidD_FreePreparsedData(preparsed);

        // Read product string if available
        let mut prod_buf = [0u16; 128];
        let product_string = if HidD_GetProductString(
            handle,
            prod_buf.as_mut_ptr() as *mut _,
            (prod_buf.len() * 2) as u32,
        ) != 0
        {
            let nul_pos = prod_buf.iter().position(|&c| c == 0).unwrap_or(prod_buf.len());
            OsString::from_wide(&prod_buf[..nul_pos])
                .to_string_lossy()
                .trim()
                .to_string()
        } else {
            String::new()
        };

        CloseHandle(handle);

        // HIDP_STATUS_SUCCESS == 0x00110000
        if caps_status != 0x00110000 {
            return None;
        }

        Some(HidDeviceInfo {
            path: path.to_string(),
            vendor_id: attrs.VendorID,
            product_id: attrs.ProductID,
            version_number: attrs.VersionNumber,
            usage_page: caps.UsagePage,
            usage: caps.Usage,
            input_report_len: caps.InputReportByteLength,
            output_report_len: caps.OutputReportByteLength,
            feature_report_len: caps.FeatureReportByteLength,
            product_string,
        })
    }
}

impl HidDevice {
    pub fn open(info: HidDeviceInfo) -> Result<Self, String> {
        unsafe {
            let wide = to_wide_null(&info.path);
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                let err = GetLastError();
                return Err(format!("打开 HID 设备失败 (Win32 error {})", err));
            }
            Ok(Self { handle, info })
        }
    }

    /// Open a HID device with 0 access (feature-report only), allowing HidD_SetFeature / HidD_GetFeature
    /// even on Windows-protected mouse/keyboard top-level collections (used by Razer mice).
    pub fn open_feature_only(info: HidDeviceInfo) -> Result<Self, String> {
        unsafe {
            let wide = to_wide_null(&info.path);
            let handle = CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                let err = GetLastError();
                return Err(format!("打开 HID Feature 通道失败 (Win32 error {})", err));
            }
            Ok(Self { handle, info })
        }
    }

    pub fn set_feature(&self, data: &[u8]) -> Result<(), String> {
        unsafe {
            if HidD_SetFeature(self.handle, data.as_ptr() as *const _, data.len() as u32) == 0 {
                let err = GetLastError();
                return Err(format!("HidD_SetFeature 失败 (error {})", err));
            }
            Ok(())
        }
    }

    pub fn get_feature(&self, buf: &mut [u8]) -> Result<(), String> {
        unsafe {
            if HidD_GetFeature(self.handle, buf.as_mut_ptr() as *mut _, buf.len() as u32) == 0 {
                let err = GetLastError();
                return Err(format!("HidD_GetFeature 失败 (error {})", err));
            }
            Ok(())
        }
    }

    pub fn write_report(&self, data: &[u8], timeout_ms: u32) -> Result<usize, String> {
        unsafe {
            let event = CreateEventW(null(), 1, 0, null());
            if event.is_null() {
                return Err("CreateEventW 失败".into());
            }

            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            overlapped.hEvent = event;

            let mut written = 0u32;
            let res = WriteFile(
                self.handle,
                data.as_ptr(),
                data.len() as u32,
                &mut written,
                &mut overlapped,
            );

            if res == 0 {
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    CloseHandle(event);
                    return Err(format!("WriteFile 失败 (error {})", err));
                }

                let wait = WaitForSingleObject(event, timeout_ms);
                if wait == WAIT_OBJECT_0 {
                    if GetOverlappedResult(self.handle, &overlapped, &mut written, 0) == 0 {
                        let e = GetLastError();
                        CloseHandle(event);
                        return Err(format!("WriteFile GetOverlappedResult 失败 (error {})", e));
                    }
                } else {
                    CancelIoEx(self.handle, &overlapped);
                    let mut dummy = 0u32;
                    GetOverlappedResult(self.handle, &overlapped, &mut dummy, 1);
                    CloseHandle(event);
                    return Err("WriteFile 超时".into());
                }
            }

            CloseHandle(event);
            Ok(written as usize)
        }
    }

    pub fn read_report(&self, buf: &mut [u8], timeout_ms: u32) -> Result<Option<usize>, String> {
        unsafe {
            let event = CreateEventW(null(), 1, 0, null());
            if event.is_null() {
                return Err("CreateEventW 失败".into());
            }

            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            overlapped.hEvent = event;

            let mut read = 0u32;
            let res = ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                &mut overlapped,
            );

            if res == 0 {
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    CloseHandle(event);
                    return Err(format!("ReadFile 失败 (error {})", err));
                }

                let wait = WaitForSingleObject(event, timeout_ms);
                if wait == WAIT_OBJECT_0 {
                    if GetOverlappedResult(self.handle, &overlapped, &mut read, 0) == 0 {
                        let e = GetLastError();
                        CloseHandle(event);
                        return Err(format!("ReadFile GetOverlappedResult 失败 (error {})", e));
                    }
                } else if wait == WAIT_TIMEOUT {
                    CancelIoEx(self.handle, &overlapped);
                    let mut dummy = 0u32;
                    GetOverlappedResult(self.handle, &overlapped, &mut dummy, 1);
                    CloseHandle(event);
                    return Ok(None);
                } else {
                    CancelIoEx(self.handle, &overlapped);
                    let mut dummy = 0u32;
                    GetOverlappedResult(self.handle, &overlapped, &mut dummy, 1);
                    CloseHandle(event);
                    return Err("ReadFile 等待失败".into());
                }
            }

            CloseHandle(event);
            Ok(Some(read as usize))
        }
    }
}
