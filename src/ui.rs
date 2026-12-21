//! Modern, high-DPI dark hardware control center UI built with egui for LogiLite.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui::{
    self, Align, Color32, FontData, FontDefinitions, FontFamily, Frame, Layout, Margin, RichText,
    Rounding, Sense, Stroke, Vec2,
};

use crate::config::{
    is_autostart_enabled, set_autostart, AppConfig, MacroAction, MacroRule, MacroStep,
};
use crate::hidpp::features::{feature_name, DeviceKind, RgbConfig, RgbMode};
use crate::hidpp::manager::{DeviceCommand, DeviceManagerHandle, DeviceState};
use crate::macro_engine::{execute_action, update_macro_engine, vk_label, COMMON_KEYS};
use crate::tray::{is_force_quit, set_force_quit, TrayEvent, TrayHandle};

// --- Modern Obsidian & Electric Cyan Palette ---
const BG_CANVAS: Color32 = Color32::from_rgb(11, 14, 20);
const BG_SIDEBAR: Color32 = Color32::from_rgb(15, 19, 27);
const BG_CARD: Color32 = Color32::from_rgb(21, 26, 36);
const BG_ELEVATED: Color32 = Color32::from_rgb(28, 35, 49);
const BG_PILL: Color32 = Color32::from_rgb(16, 20, 29);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(35, 43, 58);
const BORDER_ACTIVE: Color32 = Color32::from_rgb(0, 168, 232);

const ACCENT: Color32 = Color32::from_rgb(0, 184, 252);
const ACCENT_FILL: Color32 = Color32::from_rgb(2, 132, 199);
const ACCENT_SOFT: Color32 = Color32::from_rgba_premultiplied(0, 62, 92, 90);

const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(148, 163, 184);
const TEXT_MUTED: Color32 = Color32::from_rgb(100, 116, 139);

const GREEN: Color32 = Color32::from_rgb(34, 197, 94);
const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const RED: Color32 = Color32::from_rgb(239, 68, 68);
const RED_SOFT: Color32 = Color32::from_rgb(56, 24, 30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Performance,
    Onboard,
    Rgb,
    Macros,
    Diagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NewMacroKind {
    KeyCombo,
    TypeText,
    SimpleSequence,
}

pub struct LogiLiteApp {
    manager: DeviceManagerHandle,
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
        tray: TrayHandle,
        tray_rx: Receiver<TrayEvent>,
        config: AppConfig,
    ) -> Self {
        install_cjk_font(&cc.egui_ctx);
        apply_modern_theme(&cc.egui_ctx);
        tray.attach_egui(cc.egui_ctx.clone());

        Self {
            manager,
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

        // Handle close button -> hide to tray via native Win32 SW_HIDE unless force_quit
        if ctx.input(|i| i.viewport().close_requested()) && !is_force_quit() {
            if self.config.minimize_to_tray_on_close {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.tray.hide_main_window();
            } else {
                self.tray.shutdown();
            }
        }

        self.handle_tray_events(ctx);

        // Do NOT schedule continuous repaints or render OpenGL frames while hidden in tray
        // (avoids eframe/winit/WGL 100%-core busy-spinning when SW_HIDE is active).
        if !self.tray.is_main_window_visible() {
            return;
        }

        let snap = self.manager.snapshot.lock().unwrap().clone();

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

        // Bottom Status Bar
        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(32.0)
            .frame(
                Frame::none()
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::symmetric(16.0, 6.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let dot_color = if snap.scanning {
                        AMBER
                    } else if snap.devices.is_empty() {
                        TEXT_MUTED
                    } else {
                        GREEN
                    };
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.5, dot_color);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&snap.last_status)
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                    );
                    if let Some(ref toast) = self.toast_msg {
                        ui.add_space(8.0);
                        pill_badge(ui, toast, ACCENT_SOFT, ACCENT);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(concat!(
                                "G-Lite v",
                                env!("CARGO_PKG_VERSION"),
                                " · Native HID++ 2.0"
                            ))
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                    });
                });
            });

        // Left Sidebar
        egui::SidePanel::left("sidebar")
            .exact_width(268.0)
            .resizable(false)
            .frame(
                Frame::none()
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::same(16.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                // Brand Header
                ui.horizontal(|ui| {
                    let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(logo_rect, Rounding::same(8.0), ACCENT_FILL);
                    p.text(
                        logo_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "G",
                        egui::FontId::proportional(16.0),
                        Color32::WHITE,
                    );
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("G-Lite")
                                    .size(17.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            pill_badge(
                                ui,
                                concat!("v", env!("CARGO_PKG_VERSION")),
                                ACCENT_SOFT,
                                ACCENT,
                            );
                        });
                        ui.label(
                            RichText::new("轻量外设控制中心")
                                .size(10.5)
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let refresh_btn = egui::Button::new(
                            RichText::new(if snap.scanning { "扫描中" } else { "↻ 刷新" })
                                .size(12.0)
                                .color(TEXT_PRIMARY),
                        )
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(62.0, 28.0));
                        if ui
                            .add_enabled(!snap.scanning, refresh_btn)
                            .on_hover_text("重新扫描所有罗技 HID++ 设备")
                            .clicked()
                        {
                            self.manager.send(DeviceCommand::RefreshAll);
                        }
                    });
                });

                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("已连接设备")
                            .size(11.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill_badge(
                            ui,
                            &format!("{}", snap.devices.len()),
                            BG_ELEVATED,
                            TEXT_SECONDARY,
                        );
                    });
                });
                ui.add_space(8.0);

                // Device List
                if snap.devices.is_empty() {
                    Frame::none()
                        .fill(BG_CARD)
                        .rounding(Rounding::same(12.0))
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .inner_margin(Margin::same(14.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(if snap.scanning {
                                    "正在探测罗技设备..."
                                } else {
                                    "未检测到活跃设备"
                                })
                                .size(13.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("请唤醒无线鼠标/键盘，并确保已退出官方 G HUB。")
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        });
                } else {
                    for dev in &snap.devices {
                        let selected = Some(&dev.id) == self.selected_device_id.as_ref();
                        if render_device_card(ui, dev, selected) {
                            self.selected_device_id = Some(dev.id.clone());
                        }
                        ui.add_space(8.0);
                    }
                }

                // Bottom System Controls
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(2.0);
                    let quit_btn = egui::Button::new(
                        RichText::new("⏻  完全退出 G-Lite")
                            .size(12.5)
                            .color(Color32::from_rgb(252, 165, 165)),
                    )
                    .fill(RED_SOFT)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(100, 38, 46)))
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(ui.available_width(), 32.0));
                    if ui.add(quit_btn).clicked() {
                        self.quit_now(ctx);
                    }

                    ui.add_space(10.0);

                    Frame::none()
                        .fill(BG_CARD)
                        .rounding(Rounding::same(10.0))
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .inner_margin(Margin::same(10.0))
                        .show(ui, |ui| {
                            if ui
                                .checkbox(
                                    &mut self.config.start_minimized_to_tray,
                                    RichText::new("启动后自动最小化到托盘")
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                )
                                .changed()
                            {
                                self.save_ui_config();
                            }
                            ui.add_space(4.0);
                            if ui
                                .checkbox(
                                    &mut self.config.minimize_to_tray_on_close,
                                    RichText::new("关闭窗口最小化到托盘")
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                )
                                .changed()
                            {
                                self.save_ui_config();
                            }
                            ui.add_space(4.0);
                            if ui
                                .checkbox(
                                    &mut self.autostart,
                                    RichText::new("开机静默自启 (托盘)")
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                )
                                .changed()
                            {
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
                        });
                });
            });

        // Main Central Panel
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                // Device Hero Header
                if let Some(ref dev) = selected_device {
                    render_device_hero(ui, dev);
                    ui.add_space(16.0);
                }

                // Modern Segmented Tab Bar
                Frame::none()
                    .fill(BG_PILL)
                    .rounding(Rounding::same(10.0))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::same(4.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let tabs = [
                                (ActiveTab::Performance, "⚡ 性能与回报率"),
                                (ActiveTab::Onboard, "💾 板载内存"),
                                (ActiveTab::Rgb, "🌈 灯光控制"),
                                (ActiveTab::Macros, "⌨ 按键与宏"),
                                (ActiveTab::Diagnostics, "🔍 设备诊断"),
                            ];
                            for (tab, label) in tabs {
                                let active = self.active_tab == tab;
                                let btn = egui::Button::new(
                                    RichText::new(label)
                                        .size(13.0)
                                        .strong()
                                        .color(if active { Color32::WHITE } else { TEXT_SECONDARY }),
                                )
                                .fill(if active { ACCENT_FILL } else { Color32::TRANSPARENT })
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(7.0))
                                .min_size(Vec2::new(112.0, 32.0));
                                if ui.add(btn).clicked() {
                                    self.active_tab = tab;
                                }
                            }
                        });
                    });

                ui.add_space(16.0);

                egui::ScrollArea::vertical()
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
                        ActiveTab::Diagnostics => {
                            self.render_diagnostics_tab(ui, selected_device.as_ref())
                        }
                    });
            });
    }
}

impl LogiLiteApp {
    fn render_performance_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            empty_state(ui, "请先在左侧选择一台罗技设备。");
            return;
        };

        // 1. DPI Sensitivity Card
        modern_card(ui, "DPI 灵敏度", "实时调节鼠标光学传感器分辨率", |ui| {
            if let Some(ref dpi) = dev.dpi {
                // Top readout row + direct numeric editor
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}", self.dpi_draft))
                            .size(40.0)
                            .strong()
                            .color(ACCENT),
                    );
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new("DPI").size(14.0).strong().color(TEXT_PRIMARY));
                        ui.label(
                            RichText::new(format!(
                                "硬件当前 {} · 范围 {} ~ {}",
                                dpi.current_dpi, dpi.min_dpi, dpi.max_dpi
                            ))
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let apply_btn = egui::Button::new(
                            RichText::new("应用").size(12.5).strong().color(Color32::WHITE),
                        )
                        .fill(ACCENT_FILL)
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(64.0, 32.0));
                        if ui.add(apply_btn).clicked() {
                            self.dpi_draft = self.dpi_draft.clamp(dpi.min_dpi, dpi.max_dpi);
                            self.manager.send(DeviceCommand::SetDpi {
                                device_id: dev.id.clone(),
                                dpi: self.dpi_draft,
                            });
                        }

                        // +50 / -50 steppers and direct editable DragValue
                        let plus_btn = egui::Button::new(
                            RichText::new("+50").size(12.0).color(TEXT_PRIMARY),
                        )
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(7.0))
                        .min_size(Vec2::new(44.0, 32.0));
                        if ui.add(plus_btn).clicked() {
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
                        let dv_resp = ui.add_sized([92.0, 32.0], dv);
                        if dv_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.manager.send(DeviceCommand::SetDpi {
                                device_id: dev.id.clone(),
                                dpi: self.dpi_draft,
                            });
                        }

                        let minus_btn = egui::Button::new(
                            RichText::new("-50").size(12.0).color(TEXT_PRIMARY),
                        )
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(7.0))
                        .min_size(Vec2::new(44.0, 32.0));
                        if ui.add(minus_btn).clicked() {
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
                // Full-width precision slider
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
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("快捷 DPI 挡位")
                            .size(12.0)
                            .strong()
                            .color(TEXT_SECONDARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let edit_btn = egui::Button::new(
                            RichText::new(if self.editing_dpi_presets {
                                "✓ 完成保存"
                            } else {
                                "✎ 编辑挡位"
                            })
                            .size(11.5)
                            .color(if self.editing_dpi_presets {
                                Color32::WHITE
                            } else {
                                TEXT_SECONDARY
                            }),
                        )
                        .fill(if self.editing_dpi_presets {
                            ACCENT_FILL
                        } else {
                            BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if self.editing_dpi_presets {
                                ACCENT
                            } else {
                                BORDER_SUBTLE
                            },
                        ))
                        .rounding(Rounding::same(6.0))
                        .min_size(Vec2::new(78.0, 24.0));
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

                        if self.editing_dpi_presets {
                            let reset_btn = egui::Button::new(
                                RichText::new("↺ 恢复默认")
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            )
                            .fill(BG_ELEVATED)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(72.0, 24.0));
                            if ui.add(reset_btn).clicked() {
                                self.config.dpi_presets = vec![400, 800, 1200, 1600, 3200];
                                self.save_ui_config();
                                self.toast_msg = Some("已恢复默认 DPI 挡位".into());
                            }
                        }
                    });
                });
                ui.add_space(6.0);

                if !self.editing_dpi_presets {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        let presets = self.config.dpi_presets.clone();
                        for val in presets {
                            let clamped = val.clamp(dpi.min_dpi, dpi.max_dpi);
                            let is_cur = dpi.current_dpi == clamped;
                            let btn = egui::Button::new(
                                RichText::new(format!("{}", clamped))
                                    .size(13.5)
                                    .strong()
                                    .color(if is_cur { Color32::WHITE } else { TEXT_PRIMARY }),
                            )
                            .fill(if is_cur { ACCENT_FILL } else { BG_ELEVATED })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if is_cur { ACCENT } else { BORDER_SUBTLE },
                            ))
                            .rounding(Rounding::same(9.0))
                            .min_size(Vec2::new(86.0, 38.0));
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
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        for (idx, val) in self.config.dpi_presets.iter_mut().enumerate() {
                            Frame::none()
                                .fill(BG_ELEVATED)
                                .rounding(Rounding::same(8.0))
                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .inner_margin(Margin::symmetric(8.0, 4.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let dv = egui::DragValue::new(val)
                                            .range(dpi.min_dpi..=dpi.max_dpi)
                                            .speed(50.0)
                                            .suffix(" DPI");
                                        if ui.add_sized([74.0, 24.0], dv).changed() {
                                            edited = true;
                                        }
                                        if can_delete {
                                            let del = egui::Button::new(
                                                RichText::new("×").size(13.0).color(RED),
                                            )
                                            .fill(RED_SOFT)
                                            .stroke(Stroke::NONE)
                                            .rounding(Rounding::same(5.0))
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
                            RichText::new("新增挡位：")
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

                        let add_btn = egui::Button::new(
                            RichText::new("＋ 添加")
                                .size(12.0)
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(ACCENT_FILL)
                        .rounding(Rounding::same(7.0))
                        .min_size(Vec2::new(66.0, 28.0));

                        if (ui.add(add_btn).clicked() || enter_pressed)
                            && self.config.dpi_presets.len() < 10
                        {
                            let v = self.new_dpi_preset.clamp(dpi.min_dpi, dpi.max_dpi);
                            self.config.dpi_presets.push(v);
                            self.normalize_and_save_dpi_presets();
                            self.toast_msg = Some(format!("已添加快捷挡位 {} DPI", v));
                        }
                        ui.label(
                            RichText::new("（支持点击数字直接输入，最多 10 挡，保存后自动升序排列）")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    });
                }
            } else {
                ui.label(
                    RichText::new("当前设备不包含光学传感器 DPI 接口（例如键盘设备）。")
                        .size(13.0)
                        .color(TEXT_MUTED),
                );
            }
        });

        ui.add_space(16.0);

        // 2. Polling Rate Card
        modern_card(
            ui,
            "USB / LIGHTSPEED 回报率",
            "更高的回报率可降低输入延迟，较低回报率可显著延长无线续航",
            |ui| {
                if let Some(cur_hz) = dev.report_rate_hz {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} Hz", cur_hz))
                                .size(30.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(8.0);
                        pill_badge(
                            ui,
                            &format!("{:.2} ms 延迟", 1000.0 / cur_hz as f32),
                            ACCENT_SOFT,
                            ACCENT,
                        );
                    });

                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        for &hz in &dev.supported_report_rates {
                            let active = hz == cur_hz;
                            let ms_label = if hz >= 1000 {
                                format!("{:.2}ms", 1000.0 / hz as f32)
                            } else {
                                format!("{}ms", 1000 / hz)
                            };
                            let label = format!("{} Hz\n{}", hz, ms_label);
                            let btn = egui::Button::new(
                                RichText::new(label)
                                    .size(13.0)
                                    .strong()
                                    .color(if active { Color32::WHITE } else { TEXT_PRIMARY }),
                            )
                            .fill(if active { ACCENT_FILL } else { BG_ELEVATED })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if active { ACCENT } else { BORDER_SUBTLE },
                            ))
                            .rounding(Rounding::same(10.0))
                            .min_size(Vec2::new(98.0, 48.0));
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
                            .size(13.0)
                            .color(TEXT_MUTED),
                    );
                }
            },
        );
    }

    fn render_onboard_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            empty_state(ui, "请先在左侧选择一台罗技设备。");
            return;
        };

        modern_card(
            ui,
            "板载内存模式与配置文件",
            "在软件实时控制与硬件板载配置之间一键切换",
            |ui| {
                if let Some(ref ob) = dev.onboard {
                    ui.columns(2, |cols| {
                        // Host Mode card button
                        let host_active = !ob.is_onboard_mode;
                        let host_btn = egui::Button::new(
                            RichText::new(
                                "软件主机模式\n支持实时调参、动态宏与主机同步",
                            )
                            .size(13.0)
                            .color(if host_active { Color32::WHITE } else { TEXT_SECONDARY }),
                        )
                        .fill(if host_active { ACCENT_FILL } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if host_active { ACCENT } else { BORDER_SUBTLE },
                        ))
                        .rounding(Rounding::same(10.0))
                        .min_size(Vec2::new(cols[0].available_width(), 58.0));
                        if cols[0].add(host_btn).clicked() {
                            self.manager.send(DeviceCommand::SetOnboardMode {
                                device_id: dev.id.clone(),
                                onboard: false,
                            });
                        }

                        // Onboard Mode card button
                        let ob_active = ob.is_onboard_mode;
                        let ob_btn = egui::Button::new(
                            RichText::new(
                                "板载内存模式\n脱离后台软件运行，配置写入硬件",
                            )
                            .size(13.0)
                            .color(if ob_active { Color32::WHITE } else { TEXT_SECONDARY }),
                        )
                        .fill(if ob_active {
                            Color32::from_rgb(22, 130, 72)
                        } else {
                            BG_ELEVATED
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if ob_active { GREEN } else { BORDER_SUBTLE },
                        ))
                        .rounding(Rounding::same(10.0))
                        .min_size(Vec2::new(cols[1].available_width(), 58.0));
                        if cols[1].add(ob_btn).clicked() {
                            self.manager.send(DeviceCommand::SetOnboardMode {
                                device_id: dev.id.clone(),
                                onboard: true,
                            });
                        }
                    });

                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(format!(
                            "板载配置文件槽位（当前：Profile #{} / 共 {} 个）",
                            ob.current_profile, ob.profile_count
                        ))
                        .size(12.5)
                        .strong()
                        .color(TEXT_SECONDARY),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        for slot in 1..=ob.profile_count {
                            let active = ob.current_profile == slot;
                            let btn = egui::Button::new(
                                RichText::new(format!("Profile #{}", slot))
                                    .size(13.0)
                                    .strong()
                                    .color(if active { Color32::WHITE } else { TEXT_PRIMARY }),
                            )
                            .fill(if active { ACCENT_FILL } else { BG_ELEVATED })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if active { ACCENT } else { BORDER_SUBTLE },
                            ))
                            .rounding(Rounding::same(9.0))
                            .min_size(Vec2::new(104.0, 40.0));
                            if ui.add(btn).clicked() {
                                self.manager.send(DeviceCommand::SetOnboardProfile {
                                    device_id: dev.id.clone(),
                                    profile: slot,
                                });
                            }
                        }
                    });
                } else {
                    ui.label(
                        RichText::new("当前设备未暴露 0x8100 板载内存管理接口。")
                            .size(13.0)
                            .color(TEXT_MUTED),
                    );
                }
            },
        );
    }

    fn render_rgb_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            empty_state(ui, "请先在左侧选择一台罗技设备。");
            return;
        };

        modern_card(
            ui,
            "LIGHTSYNC RGB 灯光控制",
            "调节设备背光灯效、主题色、亮度与动画速度",
            |ui| {
                if !dev.supports_rgb {
                    ui.label(
                        RichText::new("当前设备无 RGB 灯光模块（例如 G502 X 无光版）。")
                            .size(13.0)
                            .color(TEXT_MUTED),
                    );
                    return;
                }

                ui.label(
                    RichText::new("灯效模式")
                        .size(12.5)
                        .strong()
                        .color(TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                    for mode in [
                        RgbMode::Off,
                        RgbMode::Fixed,
                        RgbMode::Breathing,
                        RgbMode::ColorCycle,
                    ] {
                        let active = self.rgb_draft.mode == mode;
                        let btn = egui::Button::new(
                            RichText::new(mode.label())
                                .size(13.0)
                                .strong()
                                .color(if active { Color32::WHITE } else { TEXT_PRIMARY }),
                        )
                        .fill(if active { ACCENT_FILL } else { BG_ELEVATED })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if active { ACCENT } else { BORDER_SUBTLE },
                        ))
                        .rounding(Rounding::same(9.0))
                        .min_size(Vec2::new(104.0, 38.0));
                        if ui.add(btn).clicked() {
                            self.rgb_draft.mode = mode;
                        }
                    }
                });

                if matches!(self.rgb_draft.mode, RgbMode::Fixed | RgbMode::Breathing) {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("主题颜色")
                            .size(12.5)
                            .strong()
                            .color(TEXT_SECONDARY),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        let swatches: &[([u8; 3], &str)] = &[
                            ([0, 184, 252], "罗技青"),
                            ([99, 102, 241], "电光紫"),
                            ([239, 68, 68], "炽焰红"),
                            ([34, 197, 94], "翡翠绿"),
                            ([245, 158, 11], "琥珀金"),
                            ([248, 250, 252], "纯净白"),
                        ];
                        for &(rgb, tip) in swatches {
                            let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                            let selected = self.rgb_draft.color == rgb;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                            ui.painter().rect_filled(rect, Rounding::same(8.0), c);
                            if selected {
                                ui.painter().rect_stroke(
                                    rect.expand(2.0),
                                    Rounding::same(9.0),
                                    Stroke::new(2.0_f32, Color32::WHITE),
                                );
                            }
                            if resp.on_hover_text(tip).clicked() {
                                self.rgb_draft.color = rgb;
                            }
                        }
                        ui.add_space(6.0);
                        ui.color_edit_button_srgb(&mut self.rgb_draft.color);
                    });
                }

                if self.rgb_draft.mode != RgbMode::Off {
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("灯光亮度")
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        ui.add(
                            egui::Slider::new(&mut self.rgb_draft.brightness, 5..=100)
                                .suffix("%"),
                        );
                    });
                }

                if matches!(self.rgb_draft.mode, RgbMode::Breathing | RgbMode::ColorCycle) {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("变化周期")
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        ui.add(
                            egui::Slider::new(&mut self.rgb_draft.speed_ms, 1000..=12000)
                                .step_by(500.0)
                                .suffix(" ms"),
                        );
                    });
                }

                ui.add_space(18.0);
                let apply_btn = egui::Button::new(
                    RichText::new("✨ 应用灯光效果")
                        .size(13.5)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(ACCENT_FILL)
                .rounding(Rounding::same(9.0))
                .min_size(Vec2::new(150.0, 38.0));
                if ui.add(apply_btn).clicked() {
                    self.manager.send(DeviceCommand::ApplyRgb {
                        device_id: dev.id.clone(),
                        config: self.rgb_draft.clone(),
                    });
                }
            },
        );
    }

    fn render_macros_tab(&mut self, ui: &mut egui::Ui) {
        modern_card(
            ui,
            "全局按键重映射与宏引擎",
            "基于 Windows 原生 WH_KEYBOARD_LL + SendInput，极低延迟",
            |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(
                            &mut self.config.macro_engine_enabled,
                            RichText::new("启用后台宏监听引擎")
                                .size(13.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        )
                        .changed()
                    {
                        self.save_ui_config();
                        update_macro_engine(
                            self.config.macro_engine_enabled,
                            self.config.macros.clone(),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill_badge(
                            ui,
                            if self.config.macro_engine_enabled {
                                "引擎运行中"
                            } else {
                                "已暂停"
                            },
                            if self.config.macro_engine_enabled {
                                Color32::from_rgba_premultiplied(16, 80, 44, 120)
                            } else {
                                BG_ELEVATED
                            },
                            if self.config.macro_engine_enabled {
                                GREEN
                            } else {
                                TEXT_MUTED
                            },
                        );
                    });
                });

                ui.add_space(12.0);
                if self.config.macros.is_empty() {
                    ui.label(
                        RichText::new("暂无宏规则，可在下方添加一条按键重映射或文本宏。")
                            .size(12.5)
                            .color(TEXT_MUTED),
                    );
                } else {
                    let mut changed = false;
                    let mut delete_idx: Option<usize> = None;

                    for (idx, rule) in self.config.macros.iter_mut().enumerate() {
                        Frame::none()
                            .fill(BG_ELEVATED)
                            .rounding(Rounding::same(9.0))
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .inner_margin(Margin::symmetric(12.0, 8.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.checkbox(&mut rule.enabled, "").changed() {
                                        changed = true;
                                    }
                                    ui.label(
                                        RichText::new(&rule.name)
                                            .size(13.0)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    pill_badge(
                                        ui,
                                        &format!("触发: {}", vk_label(rule.trigger_vk as u16)),
                                        ACCENT_SOFT,
                                        ACCENT,
                                    );
                                    ui.label(
                                        RichText::new(describe_action(&rule.action))
                                            .size(12.0)
                                            .color(TEXT_SECONDARY),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("删除").size(11.5).color(RED),
                                                )
                                                .fill(RED_SOFT)
                                                .rounding(Rounding::same(6.0)),
                                            )
                                            .clicked()
                                        {
                                            delete_idx = Some(idx);
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("测试")
                                                        .size(11.5)
                                                        .color(TEXT_PRIMARY),
                                                )
                                                .fill(BG_CARD)
                                                .rounding(Rounding::same(6.0)),
                                            )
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
                        ui.add_space(6.0);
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
            },
        );

        ui.add_space(16.0);

        modern_card(ui, "新增宏 / 重映射规则", "支持组合键、文本输入与延时按键序列", |ui| {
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
                ui.selectable_value(&mut self.new_macro_kind, NewMacroKind::KeyCombo, "组合键");
                ui.selectable_value(&mut self.new_macro_kind, NewMacroKind::TypeText, "输入文本");
                ui.selectable_value(
                    &mut self.new_macro_kind,
                    NewMacroKind::SimpleSequence,
                    "按键序列",
                );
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
            let add_btn = egui::Button::new(
                RichText::new("＋ 添加并保存规则")
                    .size(13.0)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(ACCENT_FILL)
            .rounding(Rounding::same(8.0))
            .min_size(Vec2::new(140.0, 34.0));
            if ui.add(add_btn).clicked() {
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

    fn render_diagnostics_tab(&mut self, ui: &mut egui::Ui, dev: Option<&DeviceState>) {
        let Some(dev) = dev else {
            empty_state(ui, "请先在左侧选择一台罗技设备。");
            return;
        };

        modern_card(ui, "硬件与协议信息", "实时 HID++ 2.0 通信参数", |ui| {
            egui::Grid::new("diag_grid")
                .num_columns(2)
                .spacing([24.0, 8.0])
                .show(ui, |ui| {
                    kv_row(ui, "设备型号", &dev.name);
                    kv_row(ui, "设备类型", dev.kind.label());
                    kv_row(
                        ui,
                        "VID / PID",
                        &format!("0x046D / 0x{:04X} (Slot #{})", dev.pid, dev.dev_idx),
                    );
                    kv_row(
                        ui,
                        "HID++ 协议",
                        &format!("v{}.{}", dev.protocol_version.0, dev.protocol_version.1),
                    );
                    kv_row(ui, "固件版本", &dev.firmware);
                    kv_row(ui, "支持 RGB", if dev.supports_rgb { "是" } else { "否" });
                });
        });

        ui.add_space(16.0);

        modern_card(
            ui,
            &format!("已发现 HID++ 2.0 Feature 表（共 {} 项）", dev.features.len()),
            "设备固件暴露的全部原生功能寄存器",
            |ui| {
                egui::Grid::new("feat_grid")
                    .num_columns(3)
                    .striped(true)
                    .spacing([20.0, 5.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("Feature ID").size(12.0).strong().color(TEXT_MUTED));
                        ui.label(RichText::new("Index").size(12.0).strong().color(TEXT_MUTED));
                        ui.label(RichText::new("功能名称").size(12.0).strong().color(TEXT_MUTED));
                        ui.end_row();
                        for (&fid, &idx) in &dev.features {
                            ui.label(
                                RichText::new(format!("0x{:04X}", fid))
                                    .monospace()
                                    .size(12.0)
                                    .color(ACCENT),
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

// --- Modern Reusable UI Components ---

fn render_device_card(ui: &mut egui::Ui, dev: &DeviceState, selected: bool) -> bool {
    let frame = Frame::none()
        .fill(if selected {
            Color32::from_rgb(20, 34, 48)
        } else {
            BG_CARD
        })
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(
            1.0_f32,
            if selected { BORDER_ACTIVE } else { BORDER_SUBTLE },
        ))
        .inner_margin(Margin::same(12.0));

    let resp = frame
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let icon = match dev.kind {
                DeviceKind::Mouse => "🖱",
                DeviceKind::Keyboard => "⌨",
                DeviceKind::Headset => "🎧",
                DeviceKind::Other(_) => "🔌",
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).size(18.0));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let short_name = shorten_device_name(&dev.name);
                    ui.label(
                        RichText::new(short_name)
                            .size(13.5)
                            .strong()
                            .color(if selected { Color32::WHITE } else { TEXT_PRIMARY }),
                    );
                    let sub = if let Some(ref dpi) = dev.dpi {
                        format!("{} DPI · {} Hz", dpi.current_dpi, dev.report_rate_hz.unwrap_or(1000))
                    } else if let Some(hz) = dev.report_rate_hz {
                        format!("{} · {} Hz", dev.kind.label(), hz)
                    } else {
                        dev.kind.label().to_string()
                    };
                    ui.label(RichText::new(sub).size(11.0).color(TEXT_MUTED));
                });
            });

            if let Some(ref bat) = dev.battery {
                ui.add_space(8.0);
                let color = if bat.state.is_charging() {
                    ACCENT
                } else if bat.percentage <= 15 {
                    RED
                } else if bat.percentage <= 35 {
                    AMBER
                } else {
                    GREEN
                };
                ui.horizontal(|ui| {
                    // Sleek battery progress bar
                    let bar_w = ui.available_width() - 56.0;
                    let (bar_rect, _) =
                        ui.allocate_exact_size(Vec2::new(bar_w.max(60.0), 6.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(bar_rect, Rounding::same(3.0), BG_ELEVATED);
                    let mut fill = bar_rect;
                    fill.set_width((bar_rect.width() * (bat.percentage as f32 / 100.0)).max(4.0));
                    p.rect_filled(fill, Rounding::same(3.0), color);

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let chg = if bat.state.is_charging() { "⚡" } else { "" };
                        ui.label(
                            RichText::new(format!("{}%{}", bat.percentage, chg))
                                .size(11.5)
                                .strong()
                                .color(color),
                        );
                    });
                });
            }
        })
        .response;

    resp.interact(Sense::click()).clicked()
}

fn render_device_hero(ui: &mut egui::Ui, dev: &DeviceState) {
    Frame::none()
        .fill(BG_CARD)
        .rounding(Rounding::same(14.0))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .inner_margin(Margin::symmetric(18.0, 14.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(
                        RichText::new(&dev.name)
                            .size(18.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.horizontal(|ui| {
                        let proto_label = if dev.protocol_version.0 == 0 {
                            "Razer HID".to_string()
                        } else {
                            format!("HID++ {}.{}", dev.protocol_version.0, dev.protocol_version.1)
                        };
                        pill_badge(
                            ui,
                            &proto_label,
                            BG_ELEVATED,
                            TEXT_SECONDARY,
                        );
                        if !dev.firmware.is_empty() && dev.firmware != "未知" {
                            pill_badge(ui, &dev.firmware, BG_ELEVATED, TEXT_SECONDARY);
                        }
                        if let Some(ref ob) = dev.onboard {
                            pill_badge(
                                ui,
                                if ob.is_onboard_mode { "板载模式" } else { "主机模式" },
                                if ob.is_onboard_mode {
                                    Color32::from_rgba_premultiplied(16, 80, 44, 120)
                                } else {
                                    ACCENT_SOFT
                                },
                                if ob.is_onboard_mode { GREEN } else { ACCENT },
                            );
                        }
                    });
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(ref bat) = dev.battery {
                        let color = if bat.state.is_charging() {
                            ACCENT
                        } else if bat.percentage <= 15 {
                            RED
                        } else if bat.percentage <= 35 {
                            AMBER
                        } else {
                            GREEN
                        };
                        Frame::none()
                            .fill(BG_ELEVATED)
                            .rounding(Rounding::same(10.0))
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .inner_margin(Margin::symmetric(12.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("{}%", bat.percentage))
                                            .size(18.0)
                                            .strong()
                                            .color(color),
                                    );
                                    ui.label(
                                        RichText::new(bat.state.label())
                                            .size(11.5)
                                            .color(TEXT_SECONDARY),
                                    );
                                });
                            });
                    }
                });
            });
        });
}

fn modern_card(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    content: impl FnOnce(&mut egui::Ui),
) {
    Frame::none()
        .fill(BG_CARD)
        .rounding(Rounding::same(14.0))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .inner_margin(Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(15.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(2.0);
            ui.label(RichText::new(subtitle).size(12.0).color(TEXT_MUTED));
            ui.add_space(12.0);
            content(ui);
        });
}

fn pill_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    Frame::none()
        .fill(bg)
        .rounding(Rounding::same(99.0))
        .inner_margin(Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

fn empty_state(ui: &mut egui::Ui, msg: &str) {
    Frame::none()
        .fill(BG_CARD)
        .rounding(Rounding::same(14.0))
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .inner_margin(Margin::same(24.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(msg).size(13.5).color(TEXT_SECONDARY));
        });
}

fn kv_row(ui: &mut egui::Ui, key: &str, val: &str) {
    ui.label(RichText::new(key).size(12.5).color(TEXT_MUTED));
    ui.label(RichText::new(val).size(12.5).strong().color(TEXT_PRIMARY));
    ui.end_row();
}

fn shorten_device_name(name: &str) -> String {
    if name.len() <= 24 {
        name.to_string()
    } else if let Some(idx) = name.find(" Wireless") {
        name[..idx].to_string()
    } else {
        name.chars().take(22).collect::<String>() + "…"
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

fn apply_modern_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CANVAS;
    visuals.panel_fill = BG_CANVAS;
    visuals.extreme_bg_color = BG_PILL;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.rounding = Rounding::same(8.0);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 48, 66);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.hovered.rounding = Rounding::same(8.0);
    visuals.widgets.active.bg_fill = ACCENT_FILL;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.rounding = Rounding::same(8.0);
    visuals.selection.bg_fill = ACCENT_FILL;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size.y = 26.0;
    ctx.set_style(style);
}
