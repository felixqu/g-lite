---
description: G-Lite 项目核心开发约束：编译环境、eframe 零CPU/低内存托盘机制、HID++ 硬件回读、接口选择与配置一致性。
---

# G-Lite 项目开发规则

## 1. 编译、版本与仓库
- 本机默认 `PATH` 不含 `cargo`，编译 Release 单文件版统一运行 `.\build.ps1`（自动生成 `g-lite.exe` 与带版本号副本 `g-lite-vX.Y.Z.exe`）。
- 编译 Debug 版需先将 `C:\Program Files\Rust*\bin` 与 `$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs*\mingw64\bin` 加入当前会话 `PATH` 再执行 `cargo build`。
- 保持 `cargo build --release` 零警告。
- 每次发布新编译版本前递增 `Cargo.toml` 的 `version`，代码中统一通过 `env!("CARGO_PKG_VERSION")` 读取，禁止硬编码版本号。
- Git 仓库使用 **SHA-256** 对象格式，提交邮箱保持隐私邮箱 `felixqu@users.noreply.github.com`。

## 2. Windows `eframe` + 零 CPU / 低内存托盘约束
- **严禁**让 `eframe 0.29` 窗口长期处于 `SW_HIDE` 状态或在 `App::update()` 中无条件调用 `request_repaint_after(...)`：隐藏窗口收不到 `WM_PAINT`，会导致 `eframe` 卡死在 `ControlFlow::Poll` 满载单核 CPU（~8%）。
- 缩入托盘与零闪烁静默启动必须由 `src/tray.rs` 采用 **屏幕外停靠 `(-32000, -32000)` + `WS_EX_TOOLWINDOW`（隐藏任务栏与 Alt+Tab）+ 保持 `WS_VISIBLE` (`SW_SHOWNOACTIVATE`)**，使 `eframe` 正常回落到 `ControlFlow::Wait`（CPU `0%`）；隐藏/启动收尾后调用 `SetProcessWorkingSetSizeEx(..., usize::MAX, usize::MAX, 0)` 裁剪工作集（内存 `~3 MB`）。
- 仅在主窗口真实可见（`tray.is_main_window_visible()`）时才调用 `ctx.request_repaint()`；隐藏态 `update()` 直接早退。
- 托盘右键 `TrackPopupMenu` 后必须调用 `PostMessageW(hwnd, WM_NULL, 0, 0)` 确保点击外部可正常收起菜单；退出必须通过 `FORCE_QUIT` + `Shell_NotifyIconW(NIM_DELETE)` + 300ms 兜底退出线程。

## 3. HID++ 通信、接口选择与设备去重约束
- 同一接收器存在多个 `0xFF00` collection 时（如 G603 `0xC539` 含 7B/20B/32B），必须优先选择 **`output_report_len == 20 && usage == 0x0002`**，严禁按长度倒序误选 32/64 字节厂商接口。
- 所有硬件写入（DPI、回报率、板载模式、RGB）后必须进行硬件回读校验，如实反映固件真实状态，不得在 UI 伪造成功。
- 非接收器直连 USB 设备（如插线充电中的 G913 TKL）会同时响应 `0xFF` 与 `1`，探测命中首个槽位后必须立即 `break`，并按 `(设备名, 固件版本)` 全局去重。
- 无线设备防休眠回退必须使用**被动事件监听**（`0x1D4B` / `0x41`）+ 句柄异常自动重连，严禁高频主动发包轮询干扰鼠标休眠。

## 4. 配置并发写入与自启路径同步
- `src/hidpp/manager.rs` 会异步将目标 DPI 写入 `config.json` 的 `device_dpi`；`src/ui.rs` 保存配置时必须通过 `save_ui_config()`（先同步最新 `device_dpi` 再保存）。
- 开机自启由 `sync_autostart_path_if_enabled()` 在启动时自动检测当前 `.exe` 路径并同步注册表（同时兼容迁移旧 `LogiLite` 项）。
