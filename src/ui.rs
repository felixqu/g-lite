//! Windows 11 Fluent Design (WinUI 3 Settings style) control center UI for G-Lite.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Layout,
    Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2,
};

use crate::config::{
    is_autostart_enabled, set_autostart, AppConfig, FlowEdge, FlowRole, MacroAction, MacroRule,
    MacroStep,
};
use crate::flow::FlowHandle;
use crate::hidpp::features::{feature_name, RgbConfig, RgbMode};
use crate::hidpp::manager::{DeviceCommand, DeviceManagerHandle, DeviceState};
use crate::macro_engine::{execute_action, update_macro_engine, vk_label, COMMON_KEYS};
use crate::tray::{is_force_quit, set_force_quit, TrayEvent, TrayHandle};

// --- Windows 11 Fluent Dark (WinUI 3) Design Tokens ---
const FLUENT_MICA_BASE: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
const FLUENT_CANVAS: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
const FLUENT_CARD: Color32 = Color32::from_rgb(0x2B, 0x2B, 0x2B);
const FLUENT_CARD_BORDER: Color32 = Color32::from_rgb(0x38, 0x38, 0x38);
const FLUENT_DIVIDER: Color32 = Color32::from_rgb(0x32, 0x32, 0x32);

const FLUENT_NAV_HOVER: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2A);
const FLUENT_NAV_SELECTED: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x2D);

const FLUENT_CONTROL: Color32 = Color32::from_rgb(0x33, 0x33, 0x33);
const FLUENT_CONTROL_HOVER: Color32 = Color32::from_rgb(0x3C, 0x3C, 0x3C);
const FLUENT_CONTROL_PRESSED: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x2D);
const FLUENT_CONTROL_BORDER: Color32 = Color32::from_rgb(0x45, 0x45, 0x45);
const FLUENT_INPUT_BG: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x1E);

const FLUENT_ACCENT: Color32 = Color32::from_rgb(0x60, 0xCD, 0xFF);
const FLUENT_ACCENT_HOVER: Color32 = Color32::from_rgb(0x76, 0xD4, 0xFF);
const FLUENT_ACCENT_TEXT: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
const FLUENT_ACCENT_TINT: Color32 = Color32::from_rgb(0x1B, 0x31, 0x3D);

const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xCF, 0xCF, 0xCF);
const TEXT_TERTIARY: Color32 = Color32::from_rgb(0x9A, 0x9A, 0x9A);

const SUCCESS_FG: Color32 = Color32::from_rgb(0x6C, 0xCB, 0x5F);
const SUCCESS_BG: Color32 = Color32::from_rgb(0x23, 0x33, 0x22);
const WARNING_FG: Color32 = Color32::from_rgb(0xFC, 0xE1, 0x00);
const WARNING_BG: Color32 = Color32::from_rgb(0x3D, 0x34, 0x18);
const DANGER_FG: Color32 = Color32::from_rgb(0xFF, 0x99, 0xA4);
const DANGER_BG: Color32 = Color32::from_rgb(0x44, 0x27, 0x26);
const DANGER_BORDER: Color32 = Color32::from_rgb(0x66, 0x3A, 0x38);

const NAV_WIDTH: f32 = 260.0;
const CARD_RADIUS: f32 = 8.0;
const CTRL_RADIUS: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Performance,
    Onboard,
    Rgb,
    Macros,
    Flow,
    Diagnostics,
    Settings,
}

impl ActiveTab {
    fn page_title(self) -> &'static str {
        match self {
            ActiveTab::Performance => "性能与回报率",
            ActiveTab::Onboard => "板载内存",
            ActiveTab::Rgb => "灯光控制",
            ActiveTab::Macros => "按键与宏",
            ActiveTab::Flow => "跨屏 Flow",
            ActiveTab::Diagnostics => "设备诊断",
            ActiveTab::Settings => "设置",
        }
    }

    fn requires_device_banner(self) -> bool {
        matches!(
            self,
            ActiveTab::Performance | ActiveTab::Onboard | ActiveTab::Rgb | ActiveTab::Diagnostics
        )
    }
}

#[derive(Debug, Clone, Copy)]
enum NavIcon {
    Performance,
    Onboard,
    Rgb,
    Macros,
    Flow,
    Diagnostics,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NewMacroKind {
    KeyCombo,
    TypeText,
    SimpleSequence,
}

pub struct LogiLiteApp {
    manager: DeviceManagerHandle,
    flow: FlowHandle,
    tray: TrayHandle,
    tray_rx: Receiver<TrayEvent>,
    config: AppConfig,
    autostart: bool,
    selected_device_id: Option<String>,
    active_tab: ActiveTab,
    // Local edit state synced cleanly with hardware
    dpi_draft: u16,
    dpi_last_hw: u16,
    dpi_draft_dev: String,
    editing_dpi_presets: bool,
    new_dpi_preset: u16,
    rgb_draft: RgbConfig,
    rgb_draft_dev: String,
    // New macro form
    new_macro_name: String,
    new_macro_kind: NewMacroKind,
    new_macro_trigger_vk: u32,
    new_macro_mod_ctrl: bool,
    new_macro_mod_shift: bool,
    new_macro_mod_alt: bool,
    new_macro_target_vk: u16,
    new_macro_text: String,
    new_macro_seq_keys: String,
    new_macro_seq_delay: u32,
    // Status feedback
    toast_msg: Option<String>,
}

impl LogiLiteApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        manager: DeviceManagerHandle,
        flow: FlowHandle,
        tray: TrayHandle,
        tray_rx: Receiver<TrayEvent>,
        config: AppConfig,
    ) -> Self {
        install_cjk_font(&cc.egui_ctx);
        apply_fluent_theme(&cc.egui_ctx);
        tray.attach_egui(cc.egui_ctx.clone());

        Self {
            manager,
            flow,
            tray,
            tray_rx,
            config,
            autostart: is_autostart_enabled(),
            selected_device_id: None,
            active_tab: ActiveTab::Performance,
            dpi_draft: 800,
            dpi_last_hw: 0,
            dpi_draft_dev: String::new(),
            editing_dpi_presets: false,
            new_dpi_preset: 1000,
            rgb_draft: RgbConfig::default(),
            rgb_draft_dev: String::new(),
            new_macro_name: String::new(),
            new_macro_kind: NewMacroKind::KeyCombo,
            new_macro_trigger_vk: 0x7C, // F13
            new_macro_mod_ctrl: true,
            new_macro_mod_shift: false,
            new_macro_mod_alt: false,
            new_macro_target_vk: 0x43, // C
            new_macro_text: String::new(),
            new_macro_seq_keys: "A,B,C".into(),
            new_macro_seq_delay: 50,
            toast_msg: None,
        }
    }

    fn handle_tray_events(&mut self, ctx: &egui::Context) {
        while let Ok(evt) = self.tray_rx.try_recv() {
            match evt {
                TrayEvent::ShowWindow => {
                    self.tray.show_main_window();
                }
                TrayEvent::RefreshDevices => {
                    self.manager.send(DeviceCommand::RefreshAll);
                }
                TrayEvent::Quit => {
                    set_force_quit();
                    self.tray.shutdown();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn save_ui_config(&mut self) {
        let latest = AppConfig::load();
        self.config.device_dpi = latest.device_dpi;
        self.config.device_rgb = latest.device_rgb;
        self.config.save();
    }

    fn normalize_and_save_dpi_presets(&mut self) {
        self.config.dpi_presets.sort_unstable();
        self.config.dpi_presets.dedup();
        if self.config.dpi_presets.is_empty() {
            self.config.dpi_presets = vec![400, 800, 1200, 1600, 3200];
        }
        self.save_ui_config();
    }

    fn quit_now(&self, ctx: &egui::Context) {
        set_force_quit();
        self.tray.shutdown();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(250));
            std::process::exit(0);
        });
    }
}

impl eframe::App for LogiLiteApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tray.ensure_main_hwnd();

        // Handle close button -> hide to tray unless force_quit
        if ctx.input(|i| i.viewport().close_requested()) && !is_force_quit() {
            if self.config.minimize_to_tray_on_close {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.tray.hide_main_window();
            } else {
                self.tray.shutdown();
            }
        }

        self.handle_tray_events(ctx);

        // Zero-CPU tray constraint: never schedule continuous repaints or render while parked in tray.
        if !self.tray.is_main_window_visible() {
            return;
        }

        let snap = self.manager.snapshot.lock().unwrap().clone();
        let flow_snap = self.flow.snapshot.lock().unwrap().clone();

        // Sync any DHCP-recovered peer IP/name discovered by background G-Flow workers
        if let Some((ip, name)) = self.flow.take_updated_peer() {
            if !ip.is_empty() {
                self.config.flow.peer_ip = ip;
            }
            if !name.is_empty() {
                self.config.flow.peer_name = name;
            }
        }

        // Ensure a valid device is selected
        if self.selected_device_id.is_none()
            || !snap
                .devices
                .iter()
                .any(|d| Some(&d.id) == self.selected_device_id.as_ref())
        {
            self.selected_device_id = snap.devices.first().map(|d| d.id.clone());
        }

        let selected_device = snap
            .devices
            .iter()
            .find(|d| Some(&d.id) == self.selected_device_id.as_ref())
            .cloned();

        // Sync local drafts when switching device or when hardware DPI updates
        if let Some(ref dev) = selected_device {
            if self.dpi_draft_dev != dev.id {
                self.dpi_draft_dev = dev.id.clone();
                if let Some(ref dpi) = dev.dpi {
                    self.dpi_draft = dpi.current_dpi;
                    self.dpi_last_hw = dpi.current_dpi;
                }
            } else if let Some(ref dpi) = dev.dpi {
                if dpi.current_dpi != self.dpi_last_hw {
                    self.dpi_draft = dpi.current_dpi;
                    self.dpi_last_hw = dpi.current_dpi;
                }
            }

            if self.rgb_draft_dev != dev.id {
                self.rgb_draft_dev = dev.id.clone();
                self.rgb_draft = dev.rgb_config.clone();
            }
        }

        // Bottom Status Bar (28px, subtle Fluent Mica footer)
        egui::TopBottomPanel::bottom("fluent_status_bar")
            .exact_height(28.0)
            .frame(
                Frame::none()
                    .fill(FLUENT_MICA_BASE)
                    .inner_margin(Margin::symmetric(14.0, 4.0))
                    .stroke(Stroke::new(1.0_f32, FLUENT_DIVIDER)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let dot_color = if snap.scanning {
                        WARNING_FG
                    } else if snap.devices.is_empty() {
                        TEXT_TERTIARY
                    } else {
                        SUCCESS_FG
                    };
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.0, dot_color);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&snap.last_status)
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                    );
                    if let Some(ref toast) = self.toast_msg {
                        ui.add_space(8.0);
                        fluent_badge(ui, toast, FLUENT_ACCENT_TINT, FLUENT_ACCENT);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(concat!(
                                "G-Lite v",
                                env!("CARGO_PKG_VERSION"),
                                " · HID++ / Razer HID"
                            ))
                            .size(11.0)
                            .color(TEXT_TERTIARY),
                        );
                    });
                });
            });

        // Left NavigationView Pane (260px, Win11 Settings style)
        egui::SidePanel::left("fluent_nav_pane")
            .exact_width(NAV_WIDTH)
            .resizable(false)
            .frame(
                Frame::none()
                    .fill(FLUENT_MICA_BASE)
                    .inner_margin(Margin::symmetric(12.0, 12.0))
                    .stroke(Stroke::new(1.0_f32, FLUENT_DIVIDER)),
            )
            .show(ctx, |ui| {
                // Brand header + compact refresh
                ui.horizontal(|ui| {
                    let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(logo_rect, Rounding::same(6.0), FLUENT_ACCENT);
                    p.text(
                        logo_rect.center(),
                        Align2::CENTER_CENTER,
                        "G",
                        FontId::proportional(15.0),
                        FLUENT_ACCENT_TEXT,
                    );
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new("G-Lite")
                                    .size(15.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            fluent_badge(
                                ui,
                                concat!("v", env!("CARGO_PKG_VERSION")),
                                FLUENT_ACCENT_TINT,
                                FLUENT_ACCENT,
                            );
                        });
                        ui.label(
                            RichText::new("外设控制中心")
                                .size(10.5)
                                .color(TEXT_TERTIARY),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let refresh_txt = if snap.scanning { "扫描中" } else { "刷新" };
                        if ui
                            .add_enabled(
                                !snap.scanning,
                                fluent_std_button(refresh_txt, Vec2::new(50.0, 26.0)),
                            )
                            .on_hover_text("重新扫描所有罗技与雷蛇设备")
                            .clicked()
                        {
                            self.manager.send(DeviceCommand::RefreshAll);
                        }
                    });
                });

                ui.add_space(14.0);

                // Feature NavigationView items
                let flow_badge = if flow_snap.remote_active {
                    Some(("跨屏中", FLUENT_ACCENT_TINT, FLUENT_ACCENT))
                } else if flow_snap.connected {
                    Some(("已连", SUCCESS_BG, SUCCESS_FG))
                } else {
                    None
                };

                let macro_badge = if self.config.macro_engine_enabled {
                    let enabled_count = self.config.macros.iter().filter(|m| m.enabled).count();
                    if enabled_count > 0 {
                        Some((format!("{}", enabled_count), FLUENT_CONTROL, TEXT_SECONDARY))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let nav_items: [(ActiveTab, NavIcon, &str); 6] = [
                    (ActiveTab::Performance, NavIcon::Performance, "性能与回报率"),
                    (ActiveTab::Onboard, NavIcon::Onboard, "板载内存"),
                    (ActiveTab::Rgb, NavIcon::Rgb, "灯光控制"),
                    (ActiveTab::Macros, NavIcon::Macros, "按键与宏"),
                    (ActiveTab::Flow, NavIcon::Flow, "跨屏 Flow"),
                    (ActiveTab::Diagnostics, NavIcon::Diagnostics, "设备诊断"),
                ];

                for (tab, icon, label) in nav_items {
                    let selected = self.active_tab == tab;
                    let badge_owned = match tab {
                        ActiveTab::Flow => flow_badge.map(|(t, bg, fg)| (t.to_string(), bg, fg)),
                        ActiveTab::Macros => macro_badge.clone(),
                        _ => None,
                    };
                    let badge_ref = badge_owned
                        .as_ref()
                        .map(|(t, bg, fg)| (t.as_str(), *bg, *fg));
                    if fluent_nav_item(ui, icon, label, badge_ref, selected) {
                        self.active_tab = tab;
                    }
                    ui.add_space(2.0);
                }

                ui.add_space(8.0);
                fluent_divider(ui);
                ui.add_space(8.0);

                // Connected Devices section header
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("已连接设备")
                            .size(11.5)
                            .strong()
                            .color(TEXT_TERTIARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        fluent_badge(
                            ui,
                            &format!("{}", snap.devices.len()),
                            FLUENT_CONTROL,
                            TEXT_SECONDARY,
                        );
                    });
                });
                ui.add_space(6.0);

                // Bottom fixed area height: divider + Settings nav + Quit button + padding
                let bottom_reserve = 92.0;
                let list_h = (ui.available_height() - bottom_reserve).max(72.0);

                egui::ScrollArea::vertical()
                    .id_salt("fluent_device_list_scroll")
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if snap.devices.is_empty() {
                            Frame::none()
                                .fill(FLUENT_CARD)
                                .rounding(Rounding::same(CARD_RADIUS))
                                .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
                                .inner_margin(Margin::same(12.0))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(
                                        RichText::new(if snap.scanning {
                                            "正在探测外设..."
                                        } else {
                                            "未检测到活跃设备"
                                        })
                                        .size(12.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                    );
                                    ui.add_space(3.0);
                                    ui.label(
                                        RichText::new("请唤醒无线鼠标/键盘，并确保已退出官方驱动。")
                                            .size(11.0)
                                            .color(TEXT_TERTIARY),
                                    );
                                });
                        } else {
                            for dev in &snap.devices {
                                let selected = Some(&dev.id) == self.selected_device_id.as_ref();
                                if fluent_device_tile(ui, dev, selected) {
                                    self.selected_device_id = Some(dev.id.clone());
                                }
                                ui.add_space(4.0);
                            }
                        }
                    });

                // Bottom fixed Settings + Quit area
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(2.0);
                    if ui
                        .add(fluent_danger_button(
                            "完全退出 G-Lite",
                            Vec2::new(ui.available_width(), 30.0),
                        ))
                        .clicked()
                    {
                        self.quit_now(ctx);
                    }
                    ui.add_space(6.0);
                    if fluent_nav_item(
                        ui,
                        NavIcon::Settings,
                        "设置",
                        None,
                        self.active_tab == ActiveTab::Settings,
                    ) {
                        self.active_tab = ActiveTab::Settings;
                    }
                    ui.add_space(6.0);
                    fluent_divider(ui);
                });
            });

        // Main Content Canvas (Win11 Settings hierarchy)
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(FLUENT_CANVAS)
                    .inner_margin(Margin::symmetric(28.0, 22.0)),
            )
            .show(ctx, |ui| {
                // Page Title (26px SemiBold, Win11 Settings signature)
                ui.label(
                    RichText::new(self.active_tab.page_title())
                        .size(26.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(12.0);

                // Device summary banner for device-scoped tabs
                if self.active_tab.requires_device_banner() {
                    if let Some(ref dev) = selected_device {
                        fluent_device_banner(ui, dev);
                        ui.add_space(14.0);
                    }
                }

                egui::ScrollArea::vertical()
                    .id_salt("fluent_main_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_tab {
                        ActiveTab::Performance => {
                            self.render_performance_tab(ui, selected_device.as_ref())
                        }
                        ActiveTab::Onboard => {
                            self.render_onboard_tab(ui, selected_device.as_ref())
                        }
                        ActiveTab::Rgb => self.render_rgb_tab(ui, selected_device.as_ref()),
                        ActiveTab::Macros => self.render_macros_tab(ui),
                        ActiveTab::Flow => self.render_flow_tab(ui),
                        ActiveTab::Diagnostics => {
                            self.render_diagnostics_tab(ui, selected_device.as_ref())
                        }
                        ActiveTab::Settings => self.render_settings_tab(ui, ctx),
                    });
            });
    }
}

impl LogiLiteApp {
    fn render_performance_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            fluent_empty_state(ui, "请先在左侧「已连接设备」中选择一台鼠标或键盘。");
            return;
        };

        // 1. DPI Sensitivity Card
        fluent_settings_card(ui, "DPI 灵敏度", "实时调节光学传感器分辨率并写入硬件校验", |ui| {
            if let Some(ref dpi) = dev.dpi {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}", self.dpi_draft))
                            .size(36.0)
                            .strong()
                            .color(FLUENT_ACCENT),
                    );
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.add_space(5.0);
                        ui.label(
                            RichText::new("DPI")
                                .size(13.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(format!(
                                "硬件当前 {} · 范围 {} ~ {}",
                                dpi.current_dpi, dpi.min_dpi, dpi.max_dpi
                            ))
                            .size(11.5)
                            .color(TEXT_TERTIARY),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(fluent_accent_button("应用", Vec2::new(64.0, 30.0)))
                            .clicked()
                        {
                            self.dpi_draft = self.dpi_draft.clamp(dpi.min_dpi, dpi.max_dpi);
                            self.manager.send(DeviceCommand::SetDpi {
                                device_id: dev.id.clone(),
                                dpi: self.dpi_draft,
                            });
                        }

                        if ui
                            .add(fluent_std_button("+50", Vec2::new(46.0, 30.0)))
                            .clicked()
                        {
                            self.dpi_draft = self
                                .dpi_draft
                                .saturating_add(dpi.step.max(50))
                                .clamp(dpi.min_dpi, dpi.max_dpi);
                            self.manager.send(DeviceCommand::SetDpi {
                                device_id: dev.id.clone(),
                                dpi: self.dpi_draft,
                            });
                        }

                        let dv = egui::DragValue::new(&mut self.dpi_draft)
                            .range(dpi.min_dpi..=dpi.max_dpi)
                            .speed(50.0)
                            .suffix(" DPI");
                        let dv_resp = ui.add_sized([92.0, 30.0], dv);
                        if dv_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.manager.send(DeviceCommand::SetDpi {
                                device_id: dev.id.clone(),
                                dpi: self.dpi_draft,
                            });
                        }

                        if ui
                            .add(fluent_std_button("-50", Vec2::new(46.0, 30.0)))
                            .clicked()
                        {
                            self.dpi_draft = self
                                .dpi_draft
                                .saturating_sub(dpi.step.max(50))
                                .clamp(dpi.min_dpi, dpi.max_dpi);
                            self.manager.send(DeviceCommand::SetDpi {
                                device_id: dev.id.clone(),
                                dpi: self.dpi_draft,
                            });
                        }
                    });
                });

                ui.add_space(12.0);
                let prev_w = ui.spacing().slider_width;
                ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(200.0);
                let slider = egui::Slider::new(&mut self.dpi_draft, dpi.min_dpi..=dpi.max_dpi)
                    .step_by(dpi.step as f64)
                    .show_value(false);
                let resp = ui.add(slider);
                ui.spacing_mut().slider_width = prev_w;

                if resp.drag_stopped() {
                    self.manager.send(DeviceCommand::SetDpi {
                        device_id: dev.id.clone(),
                        dpi: self.dpi_draft,
                    });
                }

                ui.add_space(14.0);
                fluent_divider(ui);
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("快捷 DPI 挡位")
                            .size(12.5)
                            .strong()
                            .color(TEXT_SECONDARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let edit_btn = if self.editing_dpi_presets {
                            fluent_accent_button("完成保存", Vec2::new(76.0, 26.0))
                        } else {
                            fluent_std_button("编辑挡位", Vec2::new(76.0, 26.0))
                        };
                        if ui.add(edit_btn).clicked() {
                            if self.editing_dpi_presets {
                                self.normalize_and_save_dpi_presets();
                                self.editing_dpi_presets = false;
                                self.toast_msg = Some("快捷 DPI 挡位已保存".into());
                            } else {
                                self.new_dpi_preset = self.dpi_draft;
                                self.editing_dpi_presets = true;
                            }
                        }

                        if self.editing_dpi_presets
                            && ui
                                .add(fluent_std_button("恢复默认", Vec2::new(74.0, 26.0)))
                                .clicked()
                        {
                            self.config.dpi_presets = vec![400, 800, 1200, 1600, 3200];
                            self.save_ui_config();
                            self.toast_msg = Some("已恢复默认 DPI 挡位".into());
                        }
                    });
                });
                ui.add_space(8.0);

                if !self.editing_dpi_presets {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        let presets = self.config.dpi_presets.clone();
                        for val in presets {
                            let clamped = val.clamp(dpi.min_dpi, dpi.max_dpi);
                            let is_cur = dpi.current_dpi == clamped;
                            let lbl = format!("{}", clamped);
                            let btn = fluent_selectable_button(
                                &lbl,
                                is_cur,
                                Vec2::new(82.0, 34.0),
                            );
                            if ui.add(btn).clicked() {
                                self.dpi_draft = clamped;
                                self.manager.send(DeviceCommand::SetDpi {
                                    device_id: dev.id.clone(),
                                    dpi: clamped,
                                });
                            }
                        }
                    });
                } else {
                    let mut remove_idx: Option<usize> = None;
                    let mut edited = false;
                    let can_delete = self.config.dpi_presets.len() > 1;

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for (idx, val) in self.config.dpi_presets.iter_mut().enumerate() {
                            Frame::none()
                                .fill(FLUENT_CONTROL)
                                .rounding(Rounding::same(CTRL_RADIUS))
                                .stroke(Stroke::new(1.0_f32, FLUENT_CONTROL_BORDER))
                                .inner_margin(Margin::symmetric(8.0, 4.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let dv = egui::DragValue::new(val)
                                            .range(dpi.min_dpi..=dpi.max_dpi)
                                            .speed(50.0)
                                            .suffix(" DPI");
                                        if ui.add_sized([74.0, 22.0], dv).changed() {
                                            edited = true;
                                        }
                                        if can_delete {
                                            let del = egui::Button::new(
                                                RichText::new("×").size(13.0).color(DANGER_FG),
                                            )
                                            .fill(DANGER_BG)
                                            .stroke(Stroke::new(1.0_f32, DANGER_BORDER))
                                            .rounding(Rounding::same(CTRL_RADIUS))
                                            .min_size(Vec2::new(22.0, 22.0));
                                            if ui.add(del).on_hover_text("删除此挡位").clicked() {
                                                remove_idx = Some(idx);
                                            }
                                        }
                                    });
                                });
                        }
                    });

                    if let Some(i) = remove_idx {
                        self.config.dpi_presets.remove(i);
                        self.save_ui_config();
                    } else if edited {
                        self.save_ui_config();
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("新增挡位")
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                        );
                        let add_dv = egui::DragValue::new(&mut self.new_dpi_preset)
                            .range(dpi.min_dpi..=dpi.max_dpi)
                            .speed(50.0)
                            .suffix(" DPI");
                        let add_resp = ui.add_sized([88.0, 28.0], add_dv);
                        let enter_pressed = add_resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));

                        if (ui
                            .add(fluent_accent_button("添加", Vec2::new(62.0, 28.0)))
                            .clicked()
                            || enter_pressed)
                            && self.config.dpi_presets.len() < 10
                        {
                            let v = self.new_dpi_preset.clamp(dpi.min_dpi, dpi.max_dpi);
                            self.config.dpi_presets.push(v);
                            self.normalize_and_save_dpi_presets();
                            self.toast_msg = Some(format!("已添加快捷挡位 {} DPI", v));
                        }
                        ui.label(
                            RichText::new("点击数字可直接输入，最多 10 挡，保存后自动升序排列")
                                .size(11.0)
                                .color(TEXT_TERTIARY),
                        );
                    });
                }
            } else {
                ui.label(
                    RichText::new("当前设备不包含光学传感器 DPI 接口（例如键盘设备）。")
                        .size(12.5)
                        .color(TEXT_TERTIARY),
                );
            }
        });

        ui.add_space(8.0);

        // 2. Polling Rate Card
        fluent_settings_card(
            ui,
            "USB / 无线回报率",
            "更高的回报率可降低输入延迟，较低回报率可延长无线续航",
            |ui| {
                if let Some(cur_hz) = dev.report_rate_hz {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} Hz", cur_hz))
                                .size(28.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(8.0);
                        fluent_badge(
                            ui,
                            &format!("{:.2} ms 延迟", 1000.0 / cur_hz as f32),
                            FLUENT_ACCENT_TINT,
                            FLUENT_ACCENT,
                        );
                    });

                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for &hz in &dev.supported_report_rates {
                            let active = hz == cur_hz;
                            let ms_label = if hz >= 1000 {
                                format!("{:.2} ms", 1000.0 / hz as f32)
                            } else {
                                format!("{} ms", 1000 / hz)
                            };
                            let label = format!("{} Hz\n{}", hz, ms_label);
                            let btn =
                                fluent_selectable_button(&label, active, Vec2::new(98.0, 46.0));
                            if ui.add(btn).clicked() {
                                self.manager.send(DeviceCommand::SetReportRate {
                                    device_id: dev.id.clone(),
                                    hz,
                                });
                            }
                        }
                    });
                } else {
                    ui.label(
                        RichText::new("当前设备未暴露可调回报率接口。")
                            .size(12.5)
                            .color(TEXT_TERTIARY),
                    );
                }
            },
        );
    }

    fn render_onboard_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            fluent_empty_state(ui, "请先在左侧「已连接设备」中选择一台支持板载内存的设备。");
            return;
        };

        fluent_settings_card(
            ui,
            "运行模式",
            "在软件主机实时控制与硬件板载配置之间切换",
            |ui| {
                if let Some(ref ob) = dev.onboard {
                    ui.columns(2, |cols| {
                        let host_active = !ob.is_onboard_mode;
                        let host_btn = fluent_selectable_button(
                            "软件主机模式\n支持实时调参、动态宏与主机同步",
                            host_active,
                            Vec2::new(cols[0].available_width(), 58.0),
                        );
                        if cols[0].add(host_btn).clicked() {
                            self.manager.send(DeviceCommand::SetOnboardMode {
                                device_id: dev.id.clone(),
                                onboard: false,
                            });
                        }

                        let ob_active = ob.is_onboard_mode;
                        let ob_btn = egui::Button::new(
                            RichText::new("板载内存模式\n脱离后台软件运行，配置写入硬件")
                                .size(12.5)
                                .color(if ob_active {
                                    SUCCESS_FG
                                } else {
                                    TEXT_SECONDARY
                                }),
                        )
                        .fill(if ob_active {
                            SUCCESS_BG
                        } else {
                            FLUENT_CONTROL
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if ob_active {
                                SUCCESS_FG
                            } else {
                                FLUENT_CONTROL_BORDER
                            },
                        ))
                        .rounding(Rounding::same(CTRL_RADIUS))
                        .min_size(Vec2::new(cols[1].available_width(), 58.0));
                        if cols[1].add(ob_btn).clicked() {
                            self.manager.send(DeviceCommand::SetOnboardMode {
                                device_id: dev.id.clone(),
                                onboard: true,
                            });
                        }
                    });
                } else {
                    ui.label(
                        RichText::new("当前设备未暴露 0x8100 板载内存管理接口。")
                            .size(12.5)
                            .color(TEXT_TERTIARY),
                    );
                }
            },
        );

        if let Some(ref ob) = dev.onboard {
            ui.add_space(8.0);
            fluent_settings_card(
                ui,
                "配置文件槽位",
                &format!(
                    "当前激活：Profile #{} / 共 {} 个槽位",
                    ob.current_profile, ob.profile_count
                ),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        for slot in 1..=ob.profile_count {
                            let active = ob.current_profile == slot;
                            let lbl = format!("Profile #{}", slot);
                            let btn = fluent_selectable_button(
                                &lbl,
                                active,
                                Vec2::new(104.0, 38.0),
                            );
                            if ui.add(btn).clicked() {
                                self.manager.send(DeviceCommand::SetOnboardProfile {
                                    device_id: dev.id.clone(),
                                    profile: slot,
                                });
                            }
                        }
                    });
                },
            );
        }
    }

    fn render_rgb_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            fluent_empty_state(ui, "请先在左侧「已连接设备」中选择一台支持灯光的设备。");
            return;
        };

        if !dev.supports_rgb {
            fluent_settings_card(
                ui,
                "LIGHTSYNC RGB 灯光控制",
                "调节设备背光灯效、主题色、亮度与动画速度",
                |ui| {
                    ui.label(
                        RichText::new("当前设备无 RGB 灯光模块（例如 G502 X 无光版或雷蛇基础款）。")
                            .size(12.5)
                            .color(TEXT_TERTIARY),
                    );
                },
            );
            return;
        }

        fluent_settings_card(
            ui,
            "灯效模式",
            "选择背光效果后点击下方「应用灯光效果」写入硬件",
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for mode in [
                        RgbMode::Off,
                        RgbMode::Fixed,
                        RgbMode::Breathing,
                        RgbMode::ColorCycle,
                    ] {
                        let active = self.rgb_draft.mode == mode;
                        let btn =
                            fluent_selectable_button(mode.label(), active, Vec2::new(104.0, 36.0));
                        if ui.add(btn).clicked() {
                            self.rgb_draft.mode = mode;
                        }
                    }
                });
            },
        );

        if matches!(self.rgb_draft.mode, RgbMode::Fixed | RgbMode::Breathing) {
            ui.add_space(4.0);
            fluent_settings_row(ui, "主题颜色", "选择预设色块或使用自定义调色器", |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let swatches: &[([u8; 3], &str)] = &[
                        ([0x60, 0xCD, 0xFF], "Fluent 冰蓝"),
                        ([0x00, 0xB8, 0xFC], "电光青"),
                        ([0x87, 0x64, 0xB8], "兰花紫"),
                        ([0xE7, 0x48, 0x56], "绯红"),
                        ([0x6C, 0xCB, 0x5F], "翡翠绿"),
                        ([0xFC, 0xE1, 0x00], "琥珀黄"),
                        ([0xF8, 0xFA, 0xFC], "纯净白"),
                    ];
                    for &(rgb, tip) in swatches {
                        let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                        let selected = self.rgb_draft.color == rgb;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                        ui.painter().rect_filled(rect, Rounding::same(4.0), c);
                        if selected {
                            ui.painter().rect_stroke(
                                rect.expand(2.0),
                                Rounding::same(6.0),
                                Stroke::new(1.5_f32, TEXT_PRIMARY),
                            );
                        }
                        if resp.on_hover_text(tip).clicked() {
                            self.rgb_draft.color = rgb;
                        }
                    }
                    ui.add_space(4.0);
                    ui.color_edit_button_srgb(&mut self.rgb_draft.color);
                });
            });
        }

        if self.rgb_draft.mode != RgbMode::Off {
            ui.add_space(4.0);
            fluent_settings_row(ui, "灯光亮度", "同步硬件背光亮度百分比 (0x8040)", |ui| {
                ui.add(
                    egui::Slider::new(&mut self.rgb_draft.brightness, 5..=100).suffix("%"),
                );
            });
        }

        if matches!(self.rgb_draft.mode, RgbMode::Breathing | RgbMode::ColorCycle) {
            ui.add_space(4.0);
            fluent_settings_row(ui, "动画周期", "呼吸或光谱循环一次所需的毫秒数", |ui| {
                ui.add(
                    egui::Slider::new(&mut self.rgb_draft.speed_ms, 1000..=12000)
                        .step_by(500.0)
                        .suffix(" ms"),
                );
            });
        }

        ui.add_space(12.0);
        if ui
            .add(fluent_accent_button("应用灯光效果", Vec2::new(136.0, 34.0)))
            .clicked()
        {
            self.manager.send(DeviceCommand::ApplyRgb {
                device_id: dev.id.clone(),
                config: self.rgb_draft.clone(),
            });
        }
    }

    fn render_macros_tab(&mut self, ui: &mut egui::Ui) {
        fluent_settings_row(
            ui,
            "后台宏监听引擎",
            "基于 Windows 原生 WH_KEYBOARD_LL + SendInput，纯本地低延迟触发",
            |ui| {
                let status_txt = if self.config.macro_engine_enabled {
                    "运行中"
                } else {
                    "已暂停"
                };
                fluent_badge(
                    ui,
                    status_txt,
                    if self.config.macro_engine_enabled {
                        SUCCESS_BG
                    } else {
                        FLUENT_CONTROL
                    },
                    if self.config.macro_engine_enabled {
                        SUCCESS_FG
                    } else {
                        TEXT_TERTIARY
                    },
                );
                ui.add_space(8.0);
                if fluent_toggle_switch(ui, &mut self.config.macro_engine_enabled).changed() {
                    self.save_ui_config();
                    update_macro_engine(
                        self.config.macro_engine_enabled,
                        self.config.macros.clone(),
                    );
                }
            },
        );

        ui.add_space(8.0);
        fluent_settings_card(ui, "已有规则", "勾选启用或点击测试按钮验证触发效果", |ui| {
            if self.config.macros.is_empty() {
                ui.label(
                    RichText::new("暂无宏规则，可在下方添加按键重映射、文本输入或按键序列。")
                        .size(12.5)
                        .color(TEXT_TERTIARY),
                );
            } else {
                let mut changed = false;
                let mut delete_idx: Option<usize> = None;

                for (idx, rule) in self.config.macros.iter_mut().enumerate() {
                    Frame::none()
                        .fill(FLUENT_CONTROL)
                        .rounding(Rounding::same(6.0))
                        .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
                        .inner_margin(Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if fluent_toggle_switch(ui, &mut rule.enabled).changed() {
                                    changed = true;
                                }
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(&rule.name)
                                        .size(13.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                fluent_badge(
                                    ui,
                                    &format!("触发: {}", vk_label(rule.trigger_vk as u16)),
                                    FLUENT_ACCENT_TINT,
                                    FLUENT_ACCENT,
                                );
                                ui.label(
                                    RichText::new(describe_action(&rule.action))
                                        .size(12.0)
                                        .color(TEXT_TERTIARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(fluent_danger_button("删除", Vec2::new(50.0, 26.0)))
                                        .clicked()
                                    {
                                        delete_idx = Some(idx);
                                    }
                                    if ui
                                        .add(fluent_std_button("测试", Vec2::new(50.0, 26.0)))
                                        .clicked()
                                    {
                                        let act = rule.action.clone();
                                        std::thread::spawn(move || {
                                            std::thread::sleep(Duration::from_millis(250));
                                            execute_action(&act);
                                        });
                                        self.toast_msg =
                                            Some(format!("已触发测试宏: {}", rule.name));
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
                }

                if let Some(i) = delete_idx {
                    self.config.macros.remove(i);
                    changed = true;
                }
                if changed {
                    self.save_ui_config();
                    update_macro_engine(
                        self.config.macro_engine_enabled,
                        self.config.macros.clone(),
                    );
                }
            }
        });

        ui.add_space(8.0);
        fluent_settings_card(ui, "新增宏 / 重映射规则", "支持组合键、文本输入与延时按键序列", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("规则名称").size(12.5).color(TEXT_SECONDARY));
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_macro_name)
                        .hint_text("例如：一键复制 / 游戏连招")
                        .desired_width(220.0),
                );
                ui.add_space(12.0);
                ui.label(RichText::new("触发按键").size(12.5).color(TEXT_SECONDARY));
                egui::ComboBox::from_id_salt("trigger_vk_combo")
                    .selected_text(vk_label(self.new_macro_trigger_vk as u16))
                    .show_ui(ui, |ui| {
                        for &(vk, label) in COMMON_KEYS {
                            ui.selectable_value(&mut self.new_macro_trigger_vk, vk as u32, label);
                        }
                    });
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("动作类型").size(12.5).color(TEXT_SECONDARY));
                ui.add_space(4.0);
                for (kind, label) in [
                    (NewMacroKind::KeyCombo, "组合键"),
                    (NewMacroKind::TypeText, "输入文本"),
                    (NewMacroKind::SimpleSequence, "按键序列"),
                ] {
                    let active = self.new_macro_kind == kind;
                    if ui
                        .add(fluent_selectable_button(label, active, Vec2::new(76.0, 28.0)))
                        .clicked()
                    {
                        self.new_macro_kind = kind;
                    }
                }
            });

            ui.add_space(10.0);
            match self.new_macro_kind {
                NewMacroKind::KeyCombo => {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.new_macro_mod_ctrl, "Ctrl");
                        ui.checkbox(&mut self.new_macro_mod_shift, "Shift");
                        ui.checkbox(&mut self.new_macro_mod_alt, "Alt");
                        ui.label("+");
                        egui::ComboBox::from_id_salt("target_vk_combo")
                            .selected_text(vk_label(self.new_macro_target_vk))
                            .show_ui(ui, |ui| {
                                for &(vk, label) in COMMON_KEYS {
                                    ui.selectable_value(&mut self.new_macro_target_vk, vk, label);
                                }
                            });
                    });
                }
                NewMacroKind::TypeText => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("文本内容").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_macro_text)
                                .hint_text("支持中英文 Unicode 文本")
                                .desired_width(340.0),
                        );
                    });
                }
                NewMacroKind::SimpleSequence => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("按键序列").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_macro_seq_keys)
                                .hint_text("逗号分隔，例如 Q,W,E,R")
                                .desired_width(220.0),
                        );
                        ui.label(RichText::new("间隔").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::DragValue::new(&mut self.new_macro_seq_delay)
                                .range(10..=2000)
                                .suffix(" ms"),
                        );
                    });
                }
            }

            ui.add_space(14.0);
            if ui
                .add(fluent_accent_button("添加并保存规则", Vec2::new(136.0, 32.0)))
                .clicked()
            {
                let name = if self.new_macro_name.trim().is_empty() {
                    format!("宏规则 #{}", self.config.macros.len() + 1)
                } else {
                    self.new_macro_name.trim().to_string()
                };

                let action = match self.new_macro_kind {
                    NewMacroKind::KeyCombo => {
                        let mut mods = Vec::new();
                        if self.new_macro_mod_ctrl {
                            mods.push(0x11);
                        }
                        if self.new_macro_mod_shift {
                            mods.push(0x10);
                        }
                        if self.new_macro_mod_alt {
                            mods.push(0x12);
                        }
                        MacroAction::KeyCombo {
                            modifiers: mods,
                            key_vk: self.new_macro_target_vk,
                        }
                    }
                    NewMacroKind::TypeText => MacroAction::TypeText {
                        text: self.new_macro_text.clone(),
                    },
                    NewMacroKind::SimpleSequence => {
                        let mut steps = Vec::new();
                        for tok in self.new_macro_seq_keys.split(',') {
                            if let Some(vk) = parse_key_token(tok.trim()) {
                                steps.push(MacroStep::KeyTap(vk));
                                steps.push(MacroStep::DelayMs(self.new_macro_seq_delay));
                            }
                        }
                        MacroAction::Sequence { steps }
                    }
                };

                self.config.macros.push(MacroRule {
                    name: name.clone(),
                    enabled: true,
                    trigger_vk: self.new_macro_trigger_vk,
                    action,
                });
                self.save_ui_config();
                update_macro_engine(self.config.macro_engine_enabled, self.config.macros.clone());
                self.new_macro_name.clear();
                self.toast_msg = Some(format!("已添加宏规则: {}", name));
            }
        });
    }

    fn render_flow_tab(&mut self, ui: &mut egui::Ui) {
        let snap = self.flow.snapshot.lock().unwrap().clone();
        let mut changed = false;

        fluent_settings_card(
            ui,
            "局域网跨屏键鼠共享",
            "两台 Windows 电脑同时运行 G-Lite，无需蓝牙切换，兼容罗技/雷蛇及任意键鼠",
            |ui| {
                ui.horizontal(|ui| {
                    let (badge_txt, badge_bg, badge_fg) = if snap.remote_active {
                        ("跨屏控制中", FLUENT_ACCENT_TINT, FLUENT_ACCENT)
                    } else if snap.connected {
                        ("已连接", SUCCESS_BG, SUCCESS_FG)
                    } else if snap.role != FlowRole::Disabled {
                        ("等待连接", WARNING_BG, WARNING_FG)
                    } else {
                        ("未启用", FLUENT_CONTROL, TEXT_TERTIARY)
                    };
                    fluent_badge(ui, badge_txt, badge_bg, badge_fg);
                    ui.add_space(6.0);
                    ui.label(RichText::new(&snap.status).size(12.5).color(TEXT_SECONDARY));
                });

                ui.add_space(12.0);
                ui.label(RichText::new("本机角色").size(12.0).color(TEXT_TERTIARY));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (role, label) in [
                        (FlowRole::Disabled, "关闭（零占用）"),
                        (FlowRole::Host, "主控端（接有键鼠）"),
                        (FlowRole::Client, "受控端（被控电脑）"),
                    ] {
                        let active = self.config.flow.role == role;
                        let btn =
                            fluent_selectable_button(label, active, Vec2::new(138.0, 34.0));
                        if ui.add(btn).clicked() && !active {
                            self.config.flow.role = role;
                            changed = true;
                        }
                    }
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("本机局域网 IP：").size(12.0).color(TEXT_TERTIARY));
                    ui.label(
                        RichText::new(&snap.local_ip)
                            .monospace()
                            .size(12.5)
                            .strong()
                            .color(FLUENT_ACCENT),
                    );
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("紧急回归热键：Ctrl + Alt + Backspace")
                            .size(11.5)
                            .color(TEXT_TERTIARY),
                    );
                });
            },
        );

        if self.config.flow.role == FlowRole::Host {
            ui.add_space(8.0);
            fluent_settings_card(
                ui,
                "主控端设置与自动发现",
                "鼠标触碰设定边缘自动切到对方电脑，触碰对方反侧边缘自动返回",
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("跨屏触发边缘：")
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                        for (edge, label) in [
                            (FlowEdge::Left, "屏幕左侧（对方在左边）"),
                            (FlowEdge::Right, "屏幕右侧（对方在右边）"),
                        ] {
                            let active = self.config.flow.edge == edge;
                            if ui
                                .add(fluent_selectable_button(
                                    label,
                                    active,
                                    Vec2::new(166.0, 30.0),
                                ))
                                .clicked()
                                && !active
                            {
                                self.config.flow.edge = edge;
                                changed = true;
                            }
                        }
                    });

                    ui.add_space(12.0);
                    fluent_divider(ui);
                    ui.add_space(10.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("局域网发现的受控端（UDP 广播 + 主动单播 + TCP 扫描）")
                                .size(12.0)
                                .color(TEXT_TERTIARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let scan_label = if snap.scanning {
                                "扫描中..."
                            } else {
                                "立即扫描局域网"
                            };
                            if ui
                                .add_enabled(
                                    !snap.scanning,
                                    fluent_std_button(scan_label, Vec2::new(108.0, 26.0)),
                                )
                                .clicked()
                            {
                                self.flow.trigger_scan();
                            }
                        });
                    });
                    ui.add_space(6.0);
                    if snap.discovered_peers.is_empty() {
                        ui.label(
                            RichText::new(if snap.scanning {
                                "正在多通道扫描局域网受控端..."
                            } else {
                                "暂未发现受控端（请确认另一台电脑已开启「受控端」且防火墙放行专用网络，或点击右上角扫描）"
                            })
                            .size(12.0)
                            .color(TEXT_TERTIARY),
                        );
                    } else {
                        for peer in &snap.discovered_peers {
                            Frame::none()
                                .fill(FLUENT_CONTROL)
                                .rounding(Rounding::same(6.0))
                                .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
                                .inner_margin(Margin::symmetric(12.0, 8.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "{}  ({}:{})",
                                                peer.name, peer.ip, peer.port
                                            ))
                                            .size(12.5)
                                            .color(TEXT_PRIMARY),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let is_cur = self.config.flow.peer_ip.trim() == peer.ip
                                                && self.config.flow.port == peer.port;
                                            let btn = if is_cur {
                                                fluent_std_button("已选择", Vec2::new(76.0, 26.0))
                                            } else {
                                                fluent_accent_button(
                                                    "一键连接",
                                                    Vec2::new(76.0, 26.0),
                                                )
                                            };
                                            if ui.add(btn).clicked() {
                                                self.config.flow.peer_ip = peer.ip.clone();
                                                self.config.flow.peer_name = peer.name.clone();
                                                self.config.flow.port = peer.port;
                                                changed = true;
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("目标地址").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.flow.peer_ip)
                                .hint_text("IP 或电脑名，如 192.168.10.25")
                                .desired_width(185.0),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new("端口").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::DragValue::new(&mut self.config.flow.port).range(1024..=65535),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new("口令").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.flow.pin)
                                .desired_width(90.0),
                        );
                    });

                    if !self.config.flow.peer_name.trim().is_empty() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "已绑定受控端主机名：{}（DHCP 换 IP 后将自动追踪新地址）",
                                self.config.flow.peer_name
                            ))
                            .size(11.5)
                            .color(TEXT_TERTIARY),
                        );
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(fluent_accent_button("应用并重连", Vec2::new(108.0, 30.0)))
                            .clicked()
                        {
                            changed = true;
                        }
                    });
                },
            );

            ui.add_space(4.0);
            fluent_settings_row(
                ui,
                "跨机文字剪贴板同步",
                "仅在剪贴板文本变动时双向同步，防回环重复发送",
                |ui| {
                    if fluent_toggle_switch(ui, &mut self.config.flow.sync_clipboard).changed() {
                        changed = true;
                    }
                },
            );
        } else if self.config.flow.role == FlowRole::Client {
            ui.add_space(8.0);
            fluent_settings_card(
                ui,
                "受控端监听设置",
                "本机将自动向局域网广播自身地址，主控端可一键发现或手动输入 IP 连接",
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("监听端口").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::DragValue::new(&mut self.config.flow.port).range(1024..=65535),
                        );
                        ui.add_space(12.0);
                        ui.label(RichText::new("配对口令").size(12.5).color(TEXT_SECONDARY));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.config.flow.pin)
                                .desired_width(100.0),
                        );
                        ui.add_space(12.0);
                        if ui
                            .add(fluent_accent_button("保存并重启监听", Vec2::new(124.0, 30.0)))
                            .clicked()
                        {
                            changed = true;
                        }
                    });
                },
            );

            ui.add_space(4.0);
            fluent_settings_row(
                ui,
                "跨机文字剪贴板同步",
                "仅在剪贴板文本变动时双向同步，防回环重复发送",
                |ui| {
                    if fluent_toggle_switch(ui, &mut self.config.flow.sync_clipboard).changed() {
                        changed = true;
                    }
                },
            );
        }

        if changed {
            self.save_ui_config();
            self.flow.apply_config(self.config.flow.clone());
            self.toast_msg = Some("已应用 G-Flow 跨屏配置".into());
        }
    }

    fn render_diagnostics_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            fluent_empty_state(ui, "请先在左侧「已连接设备」中选择一台设备查看诊断信息。");
            return;
        };

        let is_razer = dev.protocol_version.0 == 0;
        let vid = if is_razer { "0x1532" } else { "0x046D" };
        let proto_str = if is_razer {
            "Razer 90-byte Feature Report".to_string()
        } else {
            format!("HID++ v{}.{}", dev.protocol_version.0, dev.protocol_version.1)
        };

        fluent_settings_card(ui, "硬件与协议信息", "实时原生 HID 通信参数", |ui| {
            egui::Grid::new("diag_grid")
                .num_columns(2)
                .spacing([28.0, 8.0])
                .show(ui, |ui| {
                    kv_row(ui, "设备型号", &dev.name);
                    kv_row(ui, "设备类型", dev.kind.label());
                    kv_row(
                        ui,
                        "VID / PID",
                        &if is_razer {
                            format!("{} / 0x{:04X}", vid, dev.pid)
                        } else {
                            format!("{} / 0x{:04X} (Slot #{})", vid, dev.pid, dev.dev_idx)
                        },
                    );
                    kv_row(ui, "通信协议", &proto_str);
                    kv_row(ui, "固件版本", &dev.firmware);
                    kv_row(ui, "支持 RGB", if dev.supports_rgb { "是" } else { "否" });
                });
        });

        ui.add_space(8.0);

        if is_razer {
            fluent_settings_card(
                ui,
                "雷蛇 HID 通信通道",
                "免雷云 Synapse、免管理员权限、免替换系统驱动",
                |ui| {
                    ui.label(
                        RichText::new(
                            "当前设备通过 Windows 原生 91 字节 HidD_SetFeature / HidD_GetFeature（dwDesiredAccess = 0）通信，已支持电量读取、DPI 读写回读与回报率切换。",
                        )
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                    );
                },
            );
        } else {
            fluent_settings_card(
                ui,
                &format!("HID++ Feature 表（共 {} 项）", dev.features.len()),
                "设备固件暴露的全部原生功能寄存器",
                |ui| {
                    egui::Grid::new("feat_grid")
                        .num_columns(3)
                        .striped(true)
                        .spacing([24.0, 5.0])
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Feature ID")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_TERTIARY),
                            );
                            ui.label(
                                RichText::new("Index")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_TERTIARY),
                            );
                            ui.label(
                                RichText::new("功能名称")
                                    .size(12.0)
                                    .strong()
                                    .color(TEXT_TERTIARY),
                            );
                            ui.end_row();
                            for (&fid, &idx) in &dev.features {
                                ui.label(
                                    RichText::new(format!("0x{:04X}", fid))
                                        .monospace()
                                        .size(12.0)
                                        .color(FLUENT_ACCENT),
                                );
                                ui.label(
                                    RichText::new(format!("0x{:02X}", idx))
                                        .monospace()
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                );
                                ui.label(
                                    RichText::new(feature_name(fid))
                                        .size(12.0)
                                        .color(TEXT_PRIMARY),
                                );
                                ui.end_row();
                            }
                        });
                },
            );
        }
    }

    fn render_settings_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(
            RichText::new("启动与系统托盘")
                .size(13.0)
                .strong()
                .color(TEXT_SECONDARY),
        );
        ui.add_space(6.0);

        fluent_settings_row(
            ui,
            "开机静默自启",
            "优先通过 Windows 任务计划程序登录即启（绕过 10 秒延迟），换目录自动同步路径",
            |ui| {
                if fluent_toggle_switch(ui, &mut self.autostart).changed() {
                    if let Err(e) = set_autostart(self.autostart) {
                        self.toast_msg = Some(format!("自启设置失败: {}", e));
                        self.autostart = is_autostart_enabled();
                    } else {
                        self.toast_msg = Some(if self.autostart {
                            "已开启开机静默自启".into()
                        } else {
                            "已关闭开机自启".into()
                        });
                    }
                }
            },
        );
        ui.add_space(4.0);

        fluent_settings_row(
            ui,
            "启动后自动最小化到托盘",
            "静默停靠在通知区域，保持 0% CPU 与约 3 MB 内存占用",
            |ui| {
                if fluent_toggle_switch(ui, &mut self.config.start_minimized_to_tray).changed() {
                    self.save_ui_config();
                }
            },
        );
        ui.add_space(4.0);

        fluent_settings_row(
            ui,
            "关闭窗口时最小化到托盘",
            "点击右上角关闭按钮时不退出后台服务，继续守护 DPI、灯光与 Flow",
            |ui| {
                if fluent_toggle_switch(ui, &mut self.config.minimize_to_tray_on_close).changed() {
                    self.save_ui_config();
                }
            },
        );

        ui.add_space(18.0);
        ui.label(
            RichText::new("关于")
                .size(13.0)
                .strong()
                .color(TEXT_SECONDARY),
        );
        ui.add_space(6.0);

        fluent_settings_card(
            ui,
            concat!("G-Lite v", env!("CARGO_PKG_VERSION")),
            "轻量级原生 Windows 外设控制中心 · Rust + egui + HID++ / Razer HID",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("界面风格：Windows 11 Fluent Design (WinUI 3 Dark)")
                            .size(12.5)
                            .color(TEXT_SECONDARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(fluent_danger_button(
                                "完全退出 G-Lite",
                                Vec2::new(124.0, 30.0),
                            ))
                            .clicked()
                        {
                            self.quit_now(ctx);
                        }
                    });
                });
            },
        );
    }
}

// --- Windows 11 Fluent Design Components ---

fn fluent_divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, Rounding::ZERO, FLUENT_DIVIDER);
}

fn fluent_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    Frame::none()
        .fill(bg)
        .rounding(Rounding::same(CTRL_RADIUS))
        .inner_margin(Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

fn fluent_accent_button(label: &str, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(label)
            .size(12.5)
            .strong()
            .color(FLUENT_ACCENT_TEXT),
    )
    .fill(FLUENT_ACCENT)
    .stroke(Stroke::new(1.0_f32, FLUENT_ACCENT_HOVER))
    .rounding(Rounding::same(CTRL_RADIUS))
    .min_size(min_size)
}

fn fluent_std_button(label: &str, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).size(12.0).color(TEXT_PRIMARY))
        .fill(FLUENT_CONTROL)
        .stroke(Stroke::new(1.0_f32, FLUENT_CONTROL_BORDER))
        .rounding(Rounding::same(CTRL_RADIUS))
        .min_size(min_size)
}

fn fluent_danger_button(label: &str, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).size(12.0).color(DANGER_FG))
        .fill(DANGER_BG)
        .stroke(Stroke::new(1.0_f32, DANGER_BORDER))
        .rounding(Rounding::same(CTRL_RADIUS))
        .min_size(min_size)
}

fn fluent_selectable_button(label: &str, selected: bool, min_size: Vec2) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(label).size(12.5).color(if selected {
            FLUENT_ACCENT_TEXT
        } else {
            TEXT_PRIMARY
        }),
    )
    .fill(if selected {
        FLUENT_ACCENT
    } else {
        FLUENT_CONTROL
    })
    .stroke(Stroke::new(
        1.0_f32,
        if selected {
            FLUENT_ACCENT_HOVER
        } else {
            FLUENT_CONTROL_BORDER
        },
    ))
    .rounding(Rounding::same(CTRL_RADIUS))
    .min_size(min_size)
}

/// Authentic Windows 11 ToggleSwitch (40x20 capsule).
fn fluent_toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let desired = Vec2::new(40.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(desired, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }

    let t = ui.ctx().animate_bool(response.id, *on);
    let p = ui.painter();
    let radius = rect.height() * 0.5;

    let bg = if *on {
        if response.hovered() {
            FLUENT_ACCENT_HOVER
        } else {
            FLUENT_ACCENT
        }
    } else if response.hovered() {
        FLUENT_CONTROL_HOVER
    } else {
        FLUENT_MICA_BASE
    };
    let border = if *on {
        Stroke::NONE
    } else {
        Stroke::new(1.0_f32, TEXT_TERTIARY)
    };
    p.rect_filled(rect, Rounding::same(radius), bg);
    if border != Stroke::NONE {
        p.rect_stroke(rect, Rounding::same(radius), border);
    }

    let knob_x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    let knob_r = if response.is_pointer_button_down_on() {
        6.5
    } else if response.hovered() {
        6.0
    } else {
        5.5
    };
    let knob_color = if *on { FLUENT_ACCENT_TEXT } else { TEXT_SECONDARY };
    p.circle_filled(Pos2::new(knob_x, rect.center().y), knob_r, knob_color);

    response
}

/// Win11 NavigationView item with crisp vector icon and left 3x16 #60CDFF pill indicator.
fn fluent_nav_item(
    ui: &mut egui::Ui,
    icon: NavIcon,
    label: &str,
    badge: Option<(&str, Color32, Color32)>,
    selected: bool,
) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
    let p = ui.painter();

    if selected {
        p.rect_filled(rect, Rounding::same(CTRL_RADIUS), FLUENT_NAV_SELECTED);
        // Signature Win11 3x16 accent selection pill on the left edge
        let pill = Rect::from_center_size(
            Pos2::new(rect.left() + 2.5, rect.center().y),
            Vec2::new(3.0, 16.0),
        );
        p.rect_filled(pill, Rounding::same(2.0), FLUENT_ACCENT);
    } else if resp.hovered() {
        p.rect_filled(rect, Rounding::same(CTRL_RADIUS), FLUENT_NAV_HOVER);
    }

    let icon_color = if selected {
        FLUENT_ACCENT
    } else if resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };
    draw_nav_icon(p, Pos2::new(rect.left() + 22.0, rect.center().y), icon, icon_color);

    let text_color = if selected {
        TEXT_PRIMARY
    } else if resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };
    p.text(
        Pos2::new(rect.left() + 40.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        text_color,
    );

    if let Some((txt, bg, fg)) = badge {
        let galley = p.layout_no_wrap(txt.to_string(), FontId::proportional(10.5), fg);
        let bw = galley.size().x + 12.0;
        let bh = 18.0;
        let br = Rect::from_center_size(
            Pos2::new(rect.right() - 8.0 - bw * 0.5, rect.center().y),
            Vec2::new(bw, bh),
        );
        p.rect_filled(br, Rounding::same(CTRL_RADIUS), bg);
        p.galley(
            Pos2::new(
                br.center().x - galley.size().x * 0.5,
                br.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }

    resp.clicked()
}

fn draw_nav_icon(p: &egui::Painter, c: Pos2, icon: NavIcon, color: Color32) {
    let st = Stroke::new(1.4_f32, color);
    match icon {
        NavIcon::Performance => {
            // Speedometer arc + needle
            let r = 6.5;
            p.circle_stroke(c, r, st);
            p.line_segment([c + Vec2::new(0.0, 1.5), c + Vec2::new(3.5, -3.0)], st);
        }
        NavIcon::Onboard => {
            // Chip / memory module
            let box_r = Rect::from_center_size(c, Vec2::new(10.0, 10.0));
            p.rect_stroke(box_r, Rounding::same(1.5), st);
            for off in [-2.5_f32, 2.5] {
                p.line_segment(
                    [Pos2::new(c.x + off, box_r.top() - 2.2), Pos2::new(c.x + off, box_r.top())],
                    st,
                );
                p.line_segment(
                    [
                        Pos2::new(c.x + off, box_r.bottom()),
                        Pos2::new(c.x + off, box_r.bottom() + 2.2),
                    ],
                    st,
                );
            }
        }
        NavIcon::Rgb => {
            // Concentric light rings
            p.circle_stroke(c, 6.2, st);
            p.circle_filled(c, 2.2, color);
        }
        NavIcon::Macros => {
            // Keyboard frame + key dots
            let kb = Rect::from_center_size(c, Vec2::new(13.5, 9.5));
            p.rect_stroke(kb, Rounding::same(1.8), st);
            for dx in [-3.5_f32, 0.0, 3.5] {
                p.circle_filled(c + Vec2::new(dx, -1.6), 0.9, color);
            }
            p.line_segment(
                [c + Vec2::new(-3.5, 2.0), c + Vec2::new(3.5, 2.0)],
                st,
            );
        }
        NavIcon::Flow => {
            // Dual-screen link arrows
            let l = Rect::from_center_size(c + Vec2::new(-3.5, -1.0), Vec2::new(5.8, 7.0));
            let r = Rect::from_center_size(c + Vec2::new(3.5, 1.0), Vec2::new(5.8, 7.0));
            p.rect_stroke(l, Rounding::same(1.0), st);
            p.rect_stroke(r, Rounding::same(1.0), st);
        }
        NavIcon::Diagnostics => {
            // Magnifying glass
            p.circle_stroke(c + Vec2::new(-1.2, -1.2), 4.6, st);
            p.line_segment([c + Vec2::new(2.2, 2.2), c + Vec2::new(6.0, 6.0)], st);
        }
        NavIcon::Settings => {
            // Crisp gear outline
            p.circle_stroke(c, 5.2, st);
            p.circle_stroke(c, 2.0, st);
            for i in 0..4 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let d = Vec2::new(ang.cos(), ang.sin());
                p.line_segment([c + d * 5.2, c + d * 7.0], st);
                p.line_segment([c - d * 5.2, c - d * 7.0], st);
            }
        }
    }
}

fn fluent_device_tile(ui: &mut egui::Ui, dev: &DeviceState, selected: bool) -> bool {
    let w = ui.available_width();
    let has_bat = dev.battery.is_some();
    let h = if has_bat { 54.0 } else { 42.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let p = ui.painter();

    let bg = if selected {
        FLUENT_NAV_SELECTED
    } else if resp.hovered() {
        FLUENT_NAV_HOVER
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        p.rect_filled(rect, Rounding::same(CTRL_RADIUS), bg);
    }
    if selected {
        let pill = Rect::from_center_size(
            Pos2::new(rect.left() + 2.5, rect.center().y),
            Vec2::new(3.0, 20.0),
        );
        p.rect_filled(pill, Rounding::same(2.0), FLUENT_ACCENT);
    }

    let text_x = rect.left() + 12.0;
    let short = shorten_device_name(&dev.name);
    p.text(
        Pos2::new(text_x, rect.top() + 15.0),
        Align2::LEFT_CENTER,
        short,
        FontId::proportional(12.5),
        if selected { TEXT_PRIMARY } else { TEXT_SECONDARY },
    );

    let sub = if let Some(ref dpi) = dev.dpi {
        format!(
            "{} DPI · {} Hz",
            dpi.current_dpi,
            dev.report_rate_hz.unwrap_or(1000)
        )
    } else if let Some(hz) = dev.report_rate_hz {
        format!("{} · {} Hz", dev.kind.label(), hz)
    } else {
        dev.kind.label().to_string()
    };
    p.text(
        Pos2::new(text_x, rect.top() + 31.0),
        Align2::LEFT_CENTER,
        sub,
        FontId::proportional(10.5),
        TEXT_TERTIARY,
    );

    if let Some(ref bat) = dev.battery {
        let color = battery_color(bat.percentage, bat.state.is_charging());
        let pct_txt = if bat.state.is_charging() {
            format!("{}% 充电", bat.percentage)
        } else {
            format!("{}%", bat.percentage)
        };
        p.text(
            Pos2::new(rect.right() - 10.0, rect.top() + 15.0),
            Align2::RIGHT_CENTER,
            pct_txt,
            FontId::proportional(10.5),
            color,
        );

        let bar_rect = Rect::from_min_max(
            Pos2::new(text_x, rect.bottom() - 9.0),
            Pos2::new(rect.right() - 10.0, rect.bottom() - 6.0),
        );
        p.rect_filled(bar_rect, Rounding::same(1.5), FLUENT_CONTROL);
        let mut fill = bar_rect;
        fill.set_width((bar_rect.width() * (bat.percentage as f32 / 100.0)).max(3.0));
        p.rect_filled(fill, Rounding::same(1.5), color);
    }

    resp.clicked()
}

fn fluent_device_banner(ui: &mut egui::Ui, dev: &DeviceState) {
    Frame::none()
        .fill(FLUENT_CARD)
        .rounding(Rounding::same(CARD_RADIUS))
        .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
        .inner_margin(Margin::symmetric(16.0, 12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(
                        RichText::new(&dev.name)
                            .size(16.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let proto_label = if dev.protocol_version.0 == 0 {
                            "Razer HID".to_string()
                        } else {
                            format!("HID++ {}.{}", dev.protocol_version.0, dev.protocol_version.1)
                        };
                        fluent_badge(ui, &proto_label, FLUENT_CONTROL, TEXT_SECONDARY);
                        if !dev.firmware.is_empty() && dev.firmware != "未知" {
                            fluent_badge(ui, &dev.firmware, FLUENT_CONTROL, TEXT_SECONDARY);
                        }
                        if let Some(ref ob) = dev.onboard {
                            fluent_badge(
                                ui,
                                if ob.is_onboard_mode {
                                    "板载模式"
                                } else {
                                    "主机模式"
                                },
                                if ob.is_onboard_mode {
                                    SUCCESS_BG
                                } else {
                                    FLUENT_ACCENT_TINT
                                },
                                if ob.is_onboard_mode {
                                    SUCCESS_FG
                                } else {
                                    FLUENT_ACCENT
                                },
                            );
                        }
                    });
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(ref bat) = dev.battery {
                        let color = battery_color(bat.percentage, bat.state.is_charging());
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                ui.label(
                                    RichText::new(format!("{}%", bat.percentage))
                                        .size(20.0)
                                        .strong()
                                        .color(color),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                ui.label(
                                    RichText::new(bat.state.label())
                                        .size(11.0)
                                        .color(TEXT_TERTIARY),
                                );
                            });
                        });
                    }
                });
            });
        });
}

fn fluent_settings_card(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    content: impl FnOnce(&mut egui::Ui),
) {
    Frame::none()
        .fill(FLUENT_CARD)
        .rounding(Rounding::same(CARD_RADIUS))
        .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
        .inner_margin(Margin::same(16.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(14.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(2.0);
            ui.label(RichText::new(subtitle).size(11.5).color(TEXT_TERTIARY));
            ui.add_space(12.0);
            content(ui);
        });
}

fn fluent_settings_row(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    right_ui: impl FnOnce(&mut egui::Ui),
) {
    Frame::none()
        .fill(FLUENT_CARD)
        .rounding(Rounding::same(CARD_RADIUS))
        .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
        .inner_margin(Margin::symmetric(16.0, 12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(title).size(13.5).color(TEXT_PRIMARY));
                    ui.label(RichText::new(subtitle).size(11.5).color(TEXT_TERTIARY));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    right_ui(ui);
                });
            });
        });
}

fn fluent_empty_state(ui: &mut egui::Ui, msg: &str) {
    Frame::none()
        .fill(FLUENT_CARD)
        .rounding(Rounding::same(CARD_RADIUS))
        .stroke(Stroke::new(1.0_f32, FLUENT_CARD_BORDER))
        .inner_margin(Margin::same(22.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(msg).size(13.0).color(TEXT_SECONDARY));
        });
}

fn battery_color(pct: u8, charging: bool) -> Color32 {
    if charging {
        FLUENT_ACCENT
    } else if pct <= 15 {
        DANGER_FG
    } else if pct <= 35 {
        WARNING_FG
    } else {
        SUCCESS_FG
    }
}

fn kv_row(ui: &mut egui::Ui, key: &str, val: &str) {
    ui.label(RichText::new(key).size(12.5).color(TEXT_TERTIARY));
    ui.label(RichText::new(val).size(12.5).strong().color(TEXT_PRIMARY));
    ui.end_row();
}

fn shorten_device_name(name: &str) -> String {
    if name.len() <= 22 {
        name.to_string()
    } else if let Some(idx) = name.find(" Wireless") {
        name[..idx].to_string()
    } else {
        name.chars().take(20).collect::<String>() + "…"
    }
}

fn describe_action(act: &MacroAction) -> String {
    match act {
        MacroAction::KeyCombo { modifiers, key_vk } => {
            let mut parts: Vec<String> = modifiers
                .iter()
                .map(|m| match *m {
                    0x11 => "Ctrl".into(),
                    0x10 => "Shift".into(),
                    0x12 => "Alt".into(),
                    other => vk_label(other),
                })
                .collect();
            parts.push(vk_label(*key_vk));
            format!("组合键 {}", parts.join(" + "))
        }
        MacroAction::TypeText { text } => format!("输入文本 \"{}\"", text),
        MacroAction::Sequence { steps } => format!("按键序列 ({} 步)", steps.len()),
    }
}

fn parse_key_token(tok: &str) -> Option<u16> {
    let up = tok.to_uppercase();
    for &(vk, label) in COMMON_KEYS {
        if label.to_uppercase() == up {
            return Some(vk);
        }
    }
    if up.len() == 1 {
        let b = up.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return Some(b as u16);
        }
    }
    None
}

fn install_cjk_font(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("win_cjk".to_owned(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "win_cjk".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("win_cjk".to_owned());
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn apply_fluent_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = FLUENT_CANVAS;
    visuals.panel_fill = FLUENT_CANVAS;
    visuals.extreme_bg_color = FLUENT_INPUT_BG;
    visuals.faint_bg_color = Color32::from_rgb(0x26, 0x26, 0x26);
    visuals.window_rounding = Rounding::same(CARD_RADIUS);
    visuals.menu_rounding = Rounding::same(CARD_RADIUS);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 4.0),
        blur: 14.0,
        spread: 0.0,
        color: Color32::from_black_alpha(110),
    };

    visuals.widgets.noninteractive.bg_fill = FLUENT_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = FLUENT_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, FLUENT_CARD_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.rounding = Rounding::same(CTRL_RADIUS);

    visuals.widgets.inactive.bg_fill = FLUENT_CONTROL;
    visuals.widgets.inactive.weak_bg_fill = FLUENT_CONTROL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, FLUENT_CONTROL_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.rounding = Rounding::same(CTRL_RADIUS);

    visuals.widgets.hovered.bg_fill = FLUENT_CONTROL_HOVER;
    visuals.widgets.hovered.weak_bg_fill = FLUENT_CONTROL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x55, 0x55, 0x55));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.rounding = Rounding::same(CTRL_RADIUS);

    visuals.widgets.active.bg_fill = FLUENT_CONTROL_PRESSED;
    visuals.widgets.active.weak_bg_fill = FLUENT_CONTROL_PRESSED;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, FLUENT_ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.active.rounding = Rounding::same(CTRL_RADIUS);

    visuals.widgets.open.bg_fill = FLUENT_CONTROL_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, FLUENT_ACCENT);
    visuals.widgets.open.rounding = Rounding::same(CTRL_RADIUS);

    visuals.selection.bg_fill = FLUENT_ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, FLUENT_ACCENT_TEXT);
    visuals.hyperlink_color = FLUENT_ACCENT;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size.y = 26.0;
    style.spacing.slider_rail_height = 4.0;
    style.spacing.window_margin = Margin::same(12.0);
    ctx.set_style(style);
}
