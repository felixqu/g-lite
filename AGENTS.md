---
description: LogiLite 项目核心开发约束：编译环境、Win32 系统托盘机制、HID++ 硬件回读与配置一致性。
---

# LogiLite 项目开发规则

## 1. 编译与工具链
- 本机默认 `PATH` 不含 `cargo`，编译 Release 单文件版统一运行 `.\build.ps1`。
- 编译 Debug 版需先将 `C:\Program Files\Rust*\bin` 与 `$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*\mingw64\bin` 加入当前会话 `PATH` 再执行 `cargo build`。
- 保持 `cargo build --release` 零警告。
- 每次发布新编译版本前递增 `Cargo.toml` 的 `version`，代码中统一通过 `env!("CARGO_PKG_VERSION")` 读取，禁止硬编码版本号。

## 2. Windows `eframe` + 原生系统托盘约束
- **严禁**仅依赖 `egui::ViewportCommand::Visible(false)` 隐藏窗口并在 `App::update()` 中消费托盘事件：窗口隐藏后 `eframe` 会停止调用 `update()`，导致托盘无法呼出、无法退出。
- 隐藏/唤起主窗口必须由 `src/tray.rs` 直接通过 Win32 `ShowWindow(SW_HIDE / SW_SHOW / SW_RESTORE)` + `SetForegroundWindow` 完成，并同步唤醒 `egui::Context`。
- 托盘右键 `TrackPopupMenu` 后必须调用 `PostMessageW(hwnd, WM_NULL, 0, 0)` 确保点击外部可正常收起菜单。
- 退出程序必须通过 `FORCE_QUIT` 原子标志 + `Shell_NotifyIconW(NIM_DELETE)` + 300ms 兜底退出线程，确保不留幽灵图标或僵尸进程。

## 3. HID++ 通信与设备去重约束
- 所有硬件写入（DPI、回报率、板载模式）后必须进行硬件回读校验，如实反映固件真实状态，不得在 UI 伪造成功。
- 非接收器直连 USB 设备（如插线充电中的 G913 TKL）会同时响应 `0xFF` 与 `1`，探测命中首个槽位后必须立即 `break`，并按 `(设备名, 固件版本)` 全局去重。
- 无线设备防休眠回退必须使用**被动事件监听**（`0x1D4B` / `0x41`）+ 句柄异常自动重连，严禁高频主动发包轮询干扰鼠标休眠。

## 4. 配置文件并发写入保护
- `src/hidpp/manager.rs` 会异步将目标 DPI 写入 `config.json` 的 `device_dpi`。
- `src/ui.rs` 保存配置时必须通过 `save_ui_config()`（先同步最新 `device_dpi` 再保存），避免覆盖后台保存的设备 DPI。
