#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod flow;
mod hid_win;
mod hidpp;
mod macro_engine;
mod razer;
mod tray;
mod ui;

use std::sync::mpsc;
use std::sync::Arc;

use config::AppConfig;
use flow::start_flow_manager;
use hidpp::manager::{start_device_manager, DeviceSnapshot};
use macro_engine::start_macro_engine;
use tray::{start_tray, TrayEvent, TrayHandle};
use ui::LogiLiteApp;

fn short_tray_name(name: &str) -> String {
    let mut s = name.trim().to_string();
    for suffix in [
        " LIGHTSPEED Wireless RGB Mechanical Gaming Keyboard",
        " Wireless RGB Mechanical Gaming Keyboard",
        " Wireless Mechanical Gaming Keyboard",
        " Wireless Gaming Mouse",
        " Gaming Mouse",
        " Gaming Keyboard",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
            break;
        }
    }
    if s.chars().count() > 22 {
        s = s.chars().take(21).collect::<String>() + "…";
    }
    s
}

fn build_tray_tooltip(snap: &DeviceSnapshot) -> (String, Option<u8>, bool) {
    if snap.devices.is_empty() {
        return ("G-Lite - 未检测到设备".into(), None, false);
    }

    let mut lines = Vec::new();
    let mut min_bat: Option<u8> = None;
    let mut any_charging = false;

    for dev in &snap.devices {
        let label = short_tray_name(&dev.name);
        if let Some(ref b) = dev.battery {
            min_bat = Some(min_bat.map_or(b.percentage, |m| m.min(b.percentage)));
            if b.state.is_charging() {
                any_charging = true;
            }
            let chg = if b.state.is_charging() { "⚡" } else { "" };
            lines.push(format!("{}: {}%{}", label, b.percentage, chg));
        } else {
            lines.push(label);
        }
    }

    let tip = format!(
        "G-Lite v{}\n{}",
        env!("CARGO_PKG_VERSION"),
        lines.join("\n")
    );
    (tip, min_bat, any_charging)
}

fn run_cli_probe() {
    use hidpp::features;
    use hid_win::enumerate_logitech_hidpp;

    println!("=== G-Lite HID++ 2.0 硬件探测 ===");
    let infos = enumerate_logitech_hidpp();
    println!("发现 {} 个罗技 HID++ (0xFF00) 接口:", infos.len());
    for info in &infos {
        println!(
            "  PID=0x{:04X} usage=0x{:04X} in={} out={} prod='{}' path={}",
            info.product_id,
            info.usage,
            info.input_report_len,
            info.output_report_len,
            info.product_string,
            info.path
        );
    }

    let mgr = start_device_manager(Arc::new(|_| {}));
    // Wait up to 20 seconds for initial scan to finish
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let snap = mgr.snapshot.lock().unwrap();
        if !snap.scanning {
            println!("\n扫描结果: {}", snap.last_status);
            for dev in &snap.devices {
                println!("----------------------------------------");
                println!("设备名称: {} ({})", dev.name, dev.kind.label());
                println!(
                    "VID/PID:  0x046D / 0x{:04X} (Slot #{}, HID++ {}.{})",
                    dev.pid, dev.dev_idx, dev.protocol_version.0, dev.protocol_version.1
                );
                println!("固件版本: {}", dev.firmware);
                if let Some(ref b) = dev.battery {
                    println!("电池电量: {}% ({})", b.percentage, b.state.label());
                }
                if let Some(ref d) = dev.dpi {
                    println!(
                        "当前 DPI: {} (范围 {}~{}, 步进 {})",
                        d.current_dpi, d.min_dpi, d.max_dpi, d.step
                    );
                }
                if let Some(hz) = dev.report_rate_hz {
                    println!("回报率:   {} Hz (支持: {:?})", hz, dev.supported_report_rates);
                }
                if let Some(ref ob) = dev.onboard {
                    println!(
                        "板载内存: {} (当前配置 #{}/{})",
                        if ob.is_onboard_mode { "板载模式" } else { "主机模式" },
                        ob.current_profile,
                        ob.profile_count
                    );
                }
                println!("支持 RGB: {}", dev.supports_rgb);
                println!("Feature 数量: {}", dev.features.len());
                for (&fid, &idx) in &dev.features {
                    println!("  - 0x{:04X} [idx 0x{:02X}] {}", fid, idx, features::feature_name(fid));
                }
            }
            break;
        }
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe") {
        run_cli_probe();
        return Ok(());
    }

    let config = AppConfig::load();
    config::sync_autostart_path_if_enabled();
    let start_minimized =
        config.start_minimized_to_tray || args.iter().any(|a| a == "--minimized");
    start_macro_engine(config.macro_engine_enabled, config.macros.clone());

    let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();
    let tray = start_tray(tray_tx);
    if start_minimized {
        tray.mark_started_hidden();
    }

    let manager = start_device_manager(Arc::new(|snap| {
        let (tip, min_bat, any_chg) = build_tray_tooltip(snap);
        let t = TrayHandle;
        t.update(tip, min_bat, any_chg);
        t.request_repaint_if_visible();
    }));

    let flow = start_flow_manager(
        config.flow.clone(),
        Arc::new(|| {
            let t = TrayHandle;
            t.request_repaint_if_visible();
        }),
    );

    let app_icon = egui::IconData {
        rgba: include_bytes!("../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    };

    let mut vp = egui::ViewportBuilder::default()
        .with_title(tray::MAIN_WINDOW_TITLE)
        .with_icon(app_icon)
        .with_inner_size([1040.0, 680.0])
        .with_min_inner_size([840.0, 560.0]);
    if start_minimized {
        // Keep window WS_VISIBLE off-screen with WS_EX_TOOLWINDOW (no taskbar, no Alt+Tab, zero flash)
        // so eframe 0.29 receives WM_PAINT and settles into ControlFlow::Wait (0.0% CPU) instead of
        // spinning forever in ControlFlow::Poll on SW_HIDE.
        vp = vp.with_position([-32000.0, -32000.0]).with_taskbar(false);
    }

    let native_options = eframe::NativeOptions {
        viewport: vp,
        ..Default::default()
    };

    eframe::run_native(
        "G-Lite",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(LogiLiteApp::new(
                cc,
                manager,
                flow,
                tray,
                tray_rx,
                config,
            )))
        }),
    )
}
