//! Background HID++ device discovery, battery polling, and command dispatcher.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::AppConfig;
use crate::hid_win::{enumerate_logitech_hidpp, HidDevice, HidDeviceInfo};
use crate::hidpp::features::{
    self, BatteryInfo, DeviceKind, DpiInfo, OnboardInfo, RgbConfig, RgbMode, FEAT_WIRELESS_STATUS,
};
use crate::hidpp::protocol::{REPORT_ID_LONG, REPORT_ID_SHORT};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

#[derive(Debug, Clone)]
pub struct DeviceState {
    pub id: String,
    #[allow(dead_code)]
    pub path: String,
    pub pid: u16,
    pub dev_idx: u8,
    pub protocol_version: (u8, u8),
    pub name: String,
    pub kind: DeviceKind,
    pub firmware: String,
    pub battery: Option<BatteryInfo>,
    pub dpi: Option<DpiInfo>,
    pub report_rate_hz: Option<u16>,
    pub supported_report_rates: Vec<u16>,
    pub onboard: Option<OnboardInfo>,
    pub supports_rgb: bool,
    pub rgb_config: RgbConfig,
    pub features: BTreeMap<u16, u8>,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceSnapshot {
    pub devices: Vec<DeviceState>,
    pub scanning: bool,
    pub last_status: String,
}

#[derive(Debug, Clone)]
pub enum DeviceCommand {
    RefreshAll,
    #[allow(dead_code)]
    RefreshBattery,
    SetDpi { device_id: String, dpi: u16 },
    SetReportRate { device_id: String, hz: u16 },
    SetOnboardMode { device_id: String, onboard: bool },
    SetOnboardProfile { device_id: String, profile: u8 },
    ApplyRgb { device_id: String, config: RgbConfig },
}

struct LiveDevice {
    hid: HidDevice,
    info: HidDeviceInfo,
    dev_idx: u8,
    features: HashMap<u16, u8>,
    state: DeviceState,
    desired_dpi: Option<u16>,
    was_asleep: bool,
    rgb_anim_active: bool,
    rgb_anim_start: Instant,
    rgb_anim_last_tick: Instant,
}

impl LiveDevice {
    /// Reopen the underlying Windows HID handle (recovers from USB suspend / receiver sleep / stale buffers).
    fn reopen_hid(&mut self) -> bool {
        if let Ok(fresh) = HidDevice::open(self.info.clone()) {
            self.hid = fresh;
            true
        } else {
            false
        }
    }
}

pub struct DeviceManagerHandle {
    pub snapshot: Arc<Mutex<DeviceSnapshot>>,
    pub tx: Sender<DeviceCommand>,
}

impl DeviceManagerHandle {
    pub fn send(&self, cmd: DeviceCommand) {
        let _ = self.tx.send(cmd);
    }
}

pub fn start_device_manager(on_update: Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>) -> DeviceManagerHandle {
    let snapshot = Arc::new(Mutex::new(DeviceSnapshot {
        devices: Vec::new(),
        scanning: true,
        last_status: "正在扫描罗技 HID++ 设备...".into(),
    }));
    let (tx, rx) = mpsc::channel::<DeviceCommand>();

    let snap_bg = Arc::clone(&snapshot);
    thread::Builder::new()
        .name("hidpp-worker".into())
        .spawn(move || worker_loop(rx, snap_bg, on_update))
        .expect("failed to spawn hidpp worker");

    DeviceManagerHandle { snapshot, tx }
}

fn worker_loop(
    rx: Receiver<DeviceCommand>,
    snapshot: Arc<Mutex<DeviceSnapshot>>,
    on_update: Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
) {
    let mut live_devices: Vec<LiveDevice> = Vec::new();

    // Initial scan
    scan_all(&mut live_devices, &snapshot, &on_update);
    let mut last_battery_poll = Instant::now();

    loop {
        let has_anim = live_devices.iter().any(|d| d.rgb_anim_active);
        let wait_ms = if has_anim && system_idle_ms() < 45_000 {
            40
        } else {
            250
        };

        // 1. Drain any pending UI commands immediately
        match rx.recv_timeout(Duration::from_millis(wait_ms)) {
            Ok(cmd) => {
                handle_command(cmd, &mut live_devices, &snapshot, &on_update);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        // 2. Drive sleep-aware Breathing / ColorCycle animations for 0x8081 per-key keyboards
        tick_rgb_animations(&mut live_devices);

        // 3. Passively listen for wireless wakeup notifications (0x1D4B WirelessDeviceStatus / 0x41 connect)
        //    without sending any RF traffic that would keep the mouse awake!
        poll_wireless_wakeups(&mut live_devices, &snapshot, &on_update);

        // 4. Periodic battery sync + fallback DPI guard every 30s
        if last_battery_poll.elapsed() >= Duration::from_secs(30) {
            poll_batteries(&mut live_devices, &snapshot, &on_update);
            last_battery_poll = Instant::now();
        }
    }
}

fn publish(
    live_devices: &[LiveDevice],
    snapshot: &Arc<Mutex<DeviceSnapshot>>,
    scanning: bool,
    status: String,
    on_update: &Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
) {
    let snap_copy = {
        let mut guard = snapshot.lock().unwrap();
        guard.devices = live_devices.iter().map(|d| d.state.clone()).collect();
        guard.scanning = scanning;
        guard.last_status = status;
        guard.clone()
    };
    on_update(&snap_copy);
}

fn pick_preferred_interfaces(infos: Vec<HidDeviceInfo>) -> Vec<HidDeviceInfo> {
    // Group by parent interface prefix (strip &col01 / &col02) and prefer 20-byte Long Report interfaces
    let mut by_group: BTreeMap<String, Vec<HidDeviceInfo>> = BTreeMap::new();
    for info in infos {
        let lower = info.path.to_ascii_lowercase();
        let group_key = if let Some(pos) = lower.find("&col") {
            let prefix = &lower[..pos];
            // Include the trailing instance id after '#' so two identical C547 receivers stay distinct!
            let suffix = lower.rfind('#').map(|i| &lower[i..]).unwrap_or("");
            // Actually Windows HID paths look like: \\?\hid#vid_046d&pid_c547&mi_02&col02#7&375f33c8&0&0001#{guid}
            // The parent container shares the same mi_02 and parent hash, while col01/col02 have different col numbers.
            // To avoid merging two separate receivers, group by (prefix + first 7 chars of instance hash).
            let inst_part = lower
                .split('#')
                .nth(2)
                .map(|s| s.split('&').take(2).collect::<Vec<_>>().join("&"))
                .unwrap_or_default();
            format!("{}|{}|{}", prefix, inst_part, suffix)
        } else {
            lower
        };
        by_group.entry(group_key).or_default().push(info);
    }

    let mut chosen = Vec::new();
    for (_, mut list) in by_group {
        // Prefer standard HID++ 2.0 Long Report (usage=0x0002, out=20) over 32/64-byte vendor collections (e.g. G603 C539 col03)
        list.sort_by_key(|i| {
            if i.output_report_len == 20 && i.usage == 0x0002 {
                0u8
            } else if i.output_report_len == 20 {
                1u8
            } else if i.output_report_len == 7 && i.usage == 0x0001 {
                2u8
            } else {
                3u8
            }
        });
        if let Some(best) = list.into_iter().next() {
            chosen.push(best);
        }
    }
    chosen
}

fn scan_all(
    live_devices: &mut Vec<LiveDevice>,
    snapshot: &Arc<Mutex<DeviceSnapshot>>,
    on_update: &Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
) {
    publish(
        live_devices,
        snapshot,
        true,
        "正在扫描罗技 HID++ 设备...".into(),
        on_update,
    );

    live_devices.clear();
    let raw_ifaces = enumerate_logitech_hidpp();
    let ifaces = pick_preferred_interfaces(raw_ifaces);

    for info in ifaces {
        let Ok(hid) = HidDevice::open(info.clone()) else {
            continue;
        };

        // Probe receiver slots 1..=6 and direct USB 0xFF
        let candidate_indices: &[u8] = if is_receiver_pid(info.product_id) {
            &[1, 2, 3, 4, 5, 6]
        } else {
            &[0xFF, 1]
        };

        let mut found_indices = Vec::new();
        for &dev_idx in candidate_indices {
            if let Ok(proto) = features::ping(&hid, dev_idx) {
                if proto.0 >= 2 {
                    found_indices.push((dev_idx, proto));
                    // Direct USB devices represent a single physical device and often answer both 0xFF and 1.
                    if !is_receiver_pid(info.product_id) {
                        break;
                    }
                }
            }
        }

        // Drop the probing handle before opening dedicated handles per discovered device
        drop(hid);

        for (dev_idx, proto) in found_indices {
            let Ok(dev_hid) = HidDevice::open(info.clone()) else {
                continue;
            };

            let feat_map = features::discover_features(&dev_hid, dev_idx);
            let (mut name, kind) = features::get_device_name_and_kind(&dev_hid, dev_idx, &feat_map);
            if name.is_empty() {
                name = if !info.product_string.is_empty() {
                    info.product_string.clone()
                } else {
                    format!("Logitech 0x{:04X}", info.product_id)
                };
            }

            let firmware = features::get_firmware_version(&dev_hid, dev_idx, &feat_map);
            // Deduplicate same physical device when connected via both USB cable and LIGHTSPEED receiver
            if live_devices
                .iter()
                .any(|d| d.state.name == name && d.state.firmware == firmware)
            {
                continue;
            }
            let battery = features::get_battery(&dev_hid, dev_idx, &feat_map);
            let dpi = features::get_dpi_info(&dev_hid, dev_idx, &feat_map);
            let (report_rate_hz, supported_report_rates) =
                match features::get_report_rate_hz(&dev_hid, dev_idx, &feat_map) {
                    Some((hz, sup)) => (Some(hz), sup),
                    None => (None, Vec::new()),
                };
            let onboard = features::get_onboard_info(&dev_hid, dev_idx, &feat_map);
            let supports_rgb = features::supports_rgb(&feat_map);

            let id = format!("{:04X}:{}:{}", info.product_id, dev_idx, info.path);
            let sorted_feats: BTreeMap<u16, u8> = feat_map.iter().map(|(&k, &v)| (k, v)).collect();

            let state = DeviceState {
                id,
                path: info.path.clone(),
                pid: info.product_id,
                dev_idx,
                protocol_version: proto,
                name,
                kind,
                firmware,
                battery,
                dpi,
                report_rate_hz,
                supported_report_rates,
                onboard,
                supports_rgb,
                rgb_config: RgbConfig::default(),
                features: sorted_feats,
            };

            let saved_dpi = AppConfig::load().device_dpi.get(&state.name).copied();
            let now = Instant::now();
            let mut live = LiveDevice {
                hid: dev_hid,
                info: info.clone(),
                dev_idx,
                features: feat_map,
                state,
                desired_dpi: saved_dpi,
                was_asleep: false,
                rgb_anim_active: false,
                rgb_anim_start: now,
                rgb_anim_last_tick: now,
            };

            // If user previously saved a target DPI for this device, auto-restore it on startup/scan
            if let Some(target_dpi) = saved_dpi {
                let needs_restore = live
                    .state
                    .dpi
                    .as_ref()
                    .map_or(false, |d| d.current_dpi != target_dpi)
                    || live
                        .state
                        .onboard
                        .as_ref()
                        .map_or(false, |ob| ob.is_onboard_mode);
                if needs_restore {
                    let _ = apply_dpi_robust(&mut live, target_dpi, false);
                }
            }

            live_devices.push(live);
        }
    }

    let status = if live_devices.is_empty() {
        "未发现活跃的罗技 HID++ 设备（请确认设备已开机且未被 G HUB 独占）".into()
    } else {
        format!("已连接 {} 台罗技设备", live_devices.len())
    };
    publish(live_devices, snapshot, false, status, on_update);
}

fn is_receiver_pid(pid: u16) -> bool {
    matches!(
        pid,
        0xC52B | 0xC532 | 0xC534 | 0xC539 | 0xC53A | 0xC53D | 0xC53F | 0xC541 | 0xC545 | 0xC547
            | 0xC548
    )
}

/// Returns milliseconds since the last keyboard/mouse input anywhere in Windows.
/// Used to automatically pause RGB animations when idle so wireless keyboards still sleep normally.
fn system_idle_ms() -> u32 {
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii) != 0 {
            GetTickCount().wrapping_sub(lii.dwTime)
        } else {
            0
        }
    }
}

fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = ((h_deg % 360.0) + 360.0) % 360.0;
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Smooth, sleep-aware software RGB animator for 0x8081 per-key keyboards (G913 TKL / G915):
/// - Breathing: modulates 0x8040 hardware brightness (1 packet/frame!) along a sine wave.
/// - ColorCycle: smoothly steps HSV rainbow via 0x8081 every ~160ms.
/// - Automatically pauses when Windows user idle >= 45s so keyboard battery saver still sleeps normally.
fn tick_rgb_animations(live_devices: &mut [LiveDevice]) {
    if system_idle_ms() >= 45_000 {
        return;
    }

    let now = Instant::now();
    for d in live_devices.iter_mut() {
        if !d.rgb_anim_active || !features::has_per_key_lighting(&d.features) {
            continue;
        }
        let cfg = &d.state.rgb_config;
        let period_ms = (cfg.speed_ms.clamp(1000, 12000)) as f32;
        let elapsed_ms = now.duration_since(d.rgb_anim_start).as_millis() as f32;

        match cfg.mode {
            RgbMode::Breathing => {
                if now.duration_since(d.rgb_anim_last_tick) < Duration::from_millis(85) {
                    continue;
                }
                d.rgb_anim_last_tick = now;
                let phase = ((elapsed_ms % period_ms) / period_ms) * std::f32::consts::TAU;
                // Smooth sine curve: 0.0 -> 1.0 -> 0.0
                let wave = 0.5 - 0.5 * phase.cos();
                let max_bri = cfg.brightness.clamp(5, 100) as f32;
                let bri = (max_bri * (0.06 + 0.94 * wave)).round().clamp(3.0, 100.0) as u8;
                let _ = features::set_brightness_percent(&d.hid, d.dev_idx, &d.features, bri);
            }
            RgbMode::ColorCycle => {
                if now.duration_since(d.rgb_anim_last_tick) < Duration::from_millis(160) {
                    continue;
                }
                d.rgb_anim_last_tick = now;
                let hue = ((elapsed_ms % period_ms) / period_ms) * 360.0;
                let (r, g, b) = hsv_to_rgb(hue, 1.0, 1.0);
                let _ = features::paint_per_key_solid(&d.hid, d.dev_idx, &d.features, r, g, b, false);
            }
            _ => {
                d.rgb_anim_active = false;
            }
        }
    }
}

/// Passively read unsolicited HID++ notifications (zero outgoing RF packets -> never prevents sleep).
/// When a sleeping LIGHTSPEED mouse wakes up, the receiver broadcasts 0x1D4B WirelessDeviceStatus
/// (or HID++ 1.0 0x41 connect event); we immediately restore Host Mode + desired DPI.
fn poll_wireless_wakeups(
    live_devices: &mut [LiveDevice],
    snapshot: &Arc<Mutex<DeviceSnapshot>>,
    on_update: &Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
) {
    let mut restored_msg: Option<String> = None;
    let mut buf = [0u8; 32];

    for d in live_devices.iter_mut() {
        let Some(target_dpi) = d.desired_dpi else {
            continue;
        };
        let wireless_idx = d.features.get(&FEAT_WIRELESS_STATUS).copied();
        let read_len = (d.hid.info.input_report_len as usize).clamp(20, buf.len());

        let mut woke_up = false;
        // Drain up to 8 queued packets with very short 15ms timeout
        for _ in 0..8 {
            match d.hid.read_report(&mut buf[..read_len], 15) {
                Ok(Some(n)) if n >= 7 => {
                    let r_id = buf[0];
                    let r_dev = buf[1];
                    if (r_id == REPORT_ID_SHORT || r_id == REPORT_ID_LONG) && r_dev == d.dev_idx {
                        let sub_id = buf[2];
                        let sw_id = buf[3] & 0x0F;
                        // HID++ 2.0 0x1D4B WirelessDeviceStatus notification (sw_id == 0)
                        // or HID++ 1.0 receiver DeviceConnection event (0x41)
                        if (wireless_idx == Some(sub_id) && sw_id == 0) || sub_id == 0x41 {
                            woke_up = true;
                        }
                    }
                }
                Ok(_) => break,
                Err(_) => {
                    // Handle broke (e.g. USB suspend/resume) -> reopen cleanly
                    d.reopen_hid();
                    break;
                }
            }
        }

        if woke_up {
            // Give firmware a brief moment to finish wireless link init
            thread::sleep(Duration::from_millis(120));
            if let Ok((actual, _)) = apply_dpi_robust(d, target_dpi, false) {
                d.was_asleep = false;
                if let Some(bat) = features::get_battery(&d.hid, d.dev_idx, &d.features) {
                    d.state.battery = Some(bat);
                }
                restored_msg = Some(format!(
                    "{} 休眠唤醒，已自动恢复 {} DPI",
                    d.state.name, actual
                ));
            }
        }
    }

    if let Some(msg) = restored_msg {
        publish(live_devices, snapshot, false, msg, on_update);
    }
}

/// Robustly apply DPI: auto-switches out of Onboard Mode, reopens stale HID handles on failure,
/// retries once, refreshes hardware state, and optionally persists the target DPI to config.json.
fn apply_dpi_robust(
    d: &mut LiveDevice,
    dpi: u16,
    persist_config: bool,
) -> Result<(u16, bool), String> {
    let mut auto_switched = false;

    // 1. Check live onboard mode if available (don't trust stale cached flag after sleep!)
    if let Some(ob_live) = features::get_onboard_info(&d.hid, d.dev_idx, &d.features) {
        d.state.onboard = Some(ob_live);
    }

    if d.state
        .onboard
        .as_ref()
        .map_or(false, |ob| ob.is_onboard_mode)
    {
        if features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, false).is_ok() {
            if let Some(ref mut ob) = d.state.onboard {
                ob.is_onboard_mode = false;
            }
            auto_switched = true;
            thread::sleep(Duration::from_millis(50));
        }
    }

    // 2. Try setting DPI
    let mut res = features::set_dpi(&d.hid, d.dev_idx, &d.features, dpi);

    // 3. On ANY failure (stale handle after sleep, hidden onboard reset, timeout), reopen handle,
    //    force Host Mode, and retry once.
    if res.is_err() {
        let _ = d.reopen_hid();
        thread::sleep(Duration::from_millis(40));
        if features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, false).is_ok() {
            if let Some(ref mut ob) = d.state.onboard {
                ob.is_onboard_mode = false;
            }
            auto_switched = true;
            thread::sleep(Duration::from_millis(60));
        }
        res = features::set_dpi(&d.hid, d.dev_idx, &d.features, dpi);
    }

    match res {
        Ok(()) => {
            let actual = if let Some(fresh) =
                features::get_dpi_info(&d.hid, d.dev_idx, &d.features)
            {
                let v = fresh.current_dpi;
                d.state.dpi = Some(fresh);
                v
            } else {
                if let Some(ref mut info) = d.state.dpi {
                    info.current_dpi = dpi;
                }
                dpi
            };
            if let Some(ob_live) = features::get_onboard_info(&d.hid, d.dev_idx, &d.features) {
                d.state.onboard = Some(ob_live);
            }
            d.desired_dpi = Some(actual);
            if persist_config {
                let mut cfg = AppConfig::load();
                cfg.device_dpi.insert(d.state.name.clone(), actual);
                cfg.save();
            }
            Ok((actual, auto_switched))
        }
        Err(e) => Err(format!("设置 DPI 失败: {}", e)),
    }
}

fn poll_batteries(
    live_devices: &mut [LiveDevice],
    snapshot: &Arc<Mutex<DeviceSnapshot>>,
    on_update: &Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
) {
    let mut changed = false;
    let mut custom_status: Option<String> = None;

    for d in live_devices.iter_mut() {
        if let Some(bat) = features::get_battery(&d.hid, d.dev_idx, &d.features) {
            d.state.battery = Some(bat);
            changed = true;

            // Device is online! Fallback check: if it reverted DPI / onboard mode after sleep, restore it.
            if let Some(target_dpi) = d.desired_dpi {
                let live_ob = features::get_onboard_info(&d.hid, d.dev_idx, &d.features);
                let live_dpi = features::get_dpi_info(&d.hid, d.dev_idx, &d.features);
                let reverted_mode = live_ob.as_ref().map_or(false, |o| o.is_onboard_mode);
                let reverted_dpi = live_dpi
                    .as_ref()
                    .map_or(false, |info| info.current_dpi != target_dpi);

                if let Some(ob) = live_ob {
                    d.state.onboard = Some(ob);
                }
                if let Some(dpi) = live_dpi {
                    d.state.dpi = Some(dpi);
                }

                if d.was_asleep || reverted_mode || reverted_dpi {
                    if let Ok((actual, _)) = apply_dpi_robust(d, target_dpi, false) {
                        custom_status = Some(format!(
                            "{} 已自动同步恢复 {} DPI",
                            d.state.name, actual
                        ));
                    }
                }
            }
            d.was_asleep = false;
        } else {
            d.was_asleep = true;
        }
    }

    if changed {
        let count = live_devices.len();
        let status = custom_status
            .unwrap_or_else(|| format!("已连接 {} 台设备 · 电量已同步", count));
        publish(live_devices, snapshot, false, status, on_update);
    }
}

fn handle_command(
    cmd: DeviceCommand,
    live_devices: &mut Vec<LiveDevice>,
    snapshot: &Arc<Mutex<DeviceSnapshot>>,
    on_update: &Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
) {
    match cmd {
        DeviceCommand::RefreshAll => {
            scan_all(live_devices, snapshot, on_update);
        }
        DeviceCommand::RefreshBattery => {
            poll_batteries(live_devices, snapshot, on_update);
        }
        DeviceCommand::SetDpi { device_id, dpi } => {
            let msg = if let Some(d) = live_devices.iter_mut().find(|d| d.state.id == device_id) {
                match apply_dpi_robust(d, dpi, true) {
                    Ok((actual, true)) => {
                        format!("{} 已自动切至主机模式，DPI 设为 {}", d.state.name, actual)
                    }
                    Ok((actual, false)) => format!("{} DPI 已更新为 {}", d.state.name, actual),
                    Err(e) => e,
                }
            } else {
                "设备未找到".into()
            };
            publish(live_devices, snapshot, false, msg, on_update);
        }
        DeviceCommand::SetReportRate { device_id, hz } => {
            let msg = if let Some(d) = live_devices.iter_mut().find(|d| d.state.id == device_id) {
                let mut auto_switched = false;
                if let Some(ob_live) = features::get_onboard_info(&d.hid, d.dev_idx, &d.features) {
                    d.state.onboard = Some(ob_live);
                }
                if d.state
                    .onboard
                    .as_ref()
                    .map_or(false, |ob| ob.is_onboard_mode)
                {
                    if features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, false).is_ok() {
                        if let Some(ref mut ob) = d.state.onboard {
                            ob.is_onboard_mode = false;
                        }
                        auto_switched = true;
                        thread::sleep(Duration::from_millis(50));
                    }
                }

                let mut res = features::set_report_rate_hz(&d.hid, d.dev_idx, &d.features, hz);
                if res.is_err() {
                    let _ = d.reopen_hid();
                    thread::sleep(Duration::from_millis(40));
                    if features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, false).is_ok() {
                        if let Some(ref mut ob) = d.state.onboard {
                            ob.is_onboard_mode = false;
                        }
                        auto_switched = true;
                        thread::sleep(Duration::from_millis(60));
                    }
                    res = features::set_report_rate_hz(&d.hid, d.dev_idx, &d.features, hz);
                }

                match res {
                    Ok(()) => {
                        thread::sleep(Duration::from_millis(120));
                        if let Some((actual_hz, sup)) =
                            features::get_report_rate_hz(&d.hid, d.dev_idx, &d.features)
                        {
                            d.state.report_rate_hz = Some(actual_hz);
                            d.state.supported_report_rates = sup;
                            if actual_hz == hz {
                                if auto_switched {
                                    format!(
                                        "{} 已自动切至主机模式，回报率设为 {} Hz",
                                        d.state.name, actual_hz
                                    )
                                } else {
                                    format!("{} 回报率已设为 {} Hz", d.state.name, actual_hz)
                                }
                            } else {
                                format!(
                                    "{} 固件保持 {} Hz（可在「板载内存」页切换至对应回报率的配置槽位，如 Profile #1）",
                                    d.state.name, actual_hz
                                )
                            }
                        } else {
                            d.state.report_rate_hz = Some(hz);
                            format!("{} 回报率已设为 {} Hz", d.state.name, hz)
                        }
                    }
                    Err(e) => format!("设置回报率失败: {}", e),
                }
            } else {
                "设备未找到".into()
            };
            publish(live_devices, snapshot, false, msg, on_update);
        }
        DeviceCommand::SetOnboardMode { device_id, onboard } => {
            let msg = if let Some(d) = live_devices.iter_mut().find(|d| d.state.id == device_id) {
                match features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, onboard) {
                    Ok(()) => {
                        if let Some(ref mut ob) = d.state.onboard {
                            ob.is_onboard_mode = onboard;
                        }
                        if onboard {
                            // User explicitly chose Onboard Mode -> stop auto-overriding DPI
                            d.desired_dpi = None;
                            let mut cfg = AppConfig::load();
                            cfg.device_dpi.remove(&d.state.name);
                            cfg.save();
                        }
                        format!(
                            "{} 已切换为{}",
                            d.state.name,
                            if onboard { "板载内存模式" } else { "软件主机模式" }
                        )
                    }
                    Err(e) => format!("切换板载模式失败: {}", e),
                }
            } else {
                "设备未找到".into()
            };
            publish(live_devices, snapshot, false, msg, on_update);
        }
        DeviceCommand::SetOnboardProfile { device_id, profile } => {
            let msg = if let Some(d) = live_devices.iter_mut().find(|d| d.state.id == device_id) {
                match features::set_onboard_profile(&d.hid, d.dev_idx, &d.features, profile) {
                    Ok(()) => {
                        if let Some(ref mut ob) = d.state.onboard {
                            ob.current_profile = profile;
                        }
                        // Re-read DPI & report rate after profile switch
                        if let Some(dpi) = features::get_dpi_info(&d.hid, d.dev_idx, &d.features) {
                            d.state.dpi = Some(dpi);
                        }
                        if let Some((hz, sup)) =
                            features::get_report_rate_hz(&d.hid, d.dev_idx, &d.features)
                        {
                            d.state.report_rate_hz = Some(hz);
                            d.state.supported_report_rates = sup;
                        }
                        format!("{} 已切换到板载配置 #{}", d.state.name, profile)
                    }
                    Err(e) => format!("切换板载配置失败: {}", e),
                }
            } else {
                "设备未找到".into()
            };
            publish(live_devices, snapshot, false, msg, on_update);
        }
        DeviceCommand::ApplyRgb { device_id, config } => {
            let msg = if let Some(d) = live_devices.iter_mut().find(|d| d.state.id == device_id) {
                let mut auto_switched = false;
                if let Some(ob_live) = features::get_onboard_info(&d.hid, d.dev_idx, &d.features) {
                    d.state.onboard = Some(ob_live);
                }
                if d.state
                    .onboard
                    .as_ref()
                    .map_or(false, |ob| ob.is_onboard_mode)
                {
                    if features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, false).is_ok() {
                        if let Some(ref mut ob) = d.state.onboard {
                            ob.is_onboard_mode = false;
                        }
                        auto_switched = true;
                        thread::sleep(Duration::from_millis(50));
                    }
                }

                let mut res =
                    features::apply_rgb_config(&d.hid, d.dev_idx, &d.features, &config);
                if res.is_err() {
                    let _ = d.reopen_hid();
                    thread::sleep(Duration::from_millis(40));
                    if features::set_onboard_mode(&d.hid, d.dev_idx, &d.features, false).is_ok() {
                        if let Some(ref mut ob) = d.state.onboard {
                            ob.is_onboard_mode = false;
                        }
                        auto_switched = true;
                        thread::sleep(Duration::from_millis(60));
                    }
                    res = features::apply_rgb_config(&d.hid, d.dev_idx, &d.features, &config);
                }

                match res {
                    Ok(()) => {
                        let hw_bri = features::get_brightness_percent(
                            &d.hid,
                            d.dev_idx,
                            &d.features,
                        );
                        let is_anim = features::has_per_key_lighting(&d.features)
                            && matches!(config.mode, RgbMode::Breathing | RgbMode::ColorCycle);
                        d.rgb_anim_active = is_anim;
                        d.rgb_anim_start = Instant::now();
                        d.rgb_anim_last_tick = Instant::now();
                        d.state.rgb_config = config;
                        if let Some(bri) = hw_bri {
                            if auto_switched {
                                format!(
                                    "{} 已切至主机模式，RGB 灯光已应用（硬件亮度 {}%）",
                                    d.state.name, bri
                                )
                            } else {
                                format!(
                                    "{} RGB 灯光已应用（硬件亮度 {}%）",
                                    d.state.name, bri
                                )
                            }
                        } else if auto_switched {
                            format!("{} 已切至主机模式，RGB 灯光已应用", d.state.name)
                        } else {
                            format!("{} RGB 灯光已应用", d.state.name)
                        }
                    }
                    Err(e) => format!("设置 RGB 灯光失败: {}", e),
                }
            } else {
                "设备未找到".into()
            };
            publish(live_devices, snapshot, false, msg, on_update);
        }
    }
}
