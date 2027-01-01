# G-Lite

<p align="center">
  <img src="assets/icon.png" width="120" alt="G-Lite Icon" />
</p>

<p align="center">
  <strong>极致轻量的开源罗技 G 系列 & 雷蛇外设控制中心（Windows · Rust + egui + 原生 HID++ / Razer HID）</strong>
</p>

---

**G-Lite** 是一款面向 Windows 的单文件、超低内存开源外设管理工具，专为摆脱臃肿后台驱动而设计。无需 Electron、无需 WebView2、无需后台服务，单文件仅约 **3.5 MB**，常驻系统托盘 **0% CPU**、仅占约 **3 MB** 内存。

## 核心特性

- **极简轻量 & Windows 11 Fluent UI**：纯原生 Rust + `egui` 界面，遵循 Windows 11 Fluent Design（WinUI 3 暗黑风格）设计语言，集成原生 DWM 暗色标题栏与圆角，启动即用。
- **G-Flow 局域网跨屏键鼠共享**：两台 Windows 电脑直连（`TCP_NODELAY` 低延迟），兼容罗技/雷蛇及任意键鼠；支持左/右屏幕边缘自动切屏、UDP `24801` 局域网自动发现、跨机文字剪贴板双向同步与 `Ctrl + Alt + Backspace` 紧急回归热键，关闭时零后台占用。
- **DPI 灵敏度与回报率控制**：
  - 同时兼容罗技新一代 **`0x2202`（ExtendedAdjustableDPI）**、经典 **`0x2201`（AdjustableDPI）** 以及**雷蛇原生 90 字节 HID Feature Report 协议**（无需雷云 Synapse、无需管理员权限、无需替换驱动）；
  - 支持滑块、直接数字输入、`±50` 步进微调、自定义快捷挡位，以及 `125 / 250 / 500 / 1000 Hz`（及支持设备的更高回报率）切换；
  - 所有硬件写入均执行**硬件回读校验**，如实反映固件真实状态。
- **无线休眠唤醒自动恢复 DPI**：
  - 后台被动监听接收器广播的 `0x1D4B WirelessDeviceStatus` / `0x41` 重连事件（零主动心跳发包，不干扰鼠标休眠）；
  - 鼠标从深度休眠唤醒后自动切回主机模式并恢复已保存的目标 DPI，句柄异常时自动重连。
- **实时电量与原生系统托盘监控**：
  - 兼容 `0x1004 UnifiedBattery`、`0x1001 BatteryVoltage`、`0x1000 BatteryStatus`；
  - 动态绘制托盘电量图标与每设备一行的悬停电量提示，支持**零闪烁静默启动到托盘**、**关闭最小化到托盘**；
  - **极速登录自启**：优先使用 Windows 任务计划程序（`ONLOGON` 登录即启，绕过 Explorer 10 秒延迟，并支持无权限自动回退至注册表），移动 `.exe` 目录后自动同步路径；
  - **开机自动重试与热插拔识别**：开机若未立即扫描到设备，每 5 秒自动静默重试，并为未识别接收器每 10 秒增量补扫（不向已在线设备发包，不干扰休眠）。
- **LIGHTSYNC RGB 灯光控制**：
  - 支持关闭、固定常亮、呼吸灯效、光谱循环，以及 `0x8040` 真实硬件亮度调节，配置自动持久化到 `config.json`；
  - 已针对 G913 TKL / G915 完整适配 `0x8071 f05` 接管 + `0x8081 PerKeyLighting` 逐键涂色，并通过纯键盘空闲追踪实现省电熄灯与**按键唤醒自动重绘（含失败重试与 650ms 二次确认）**。
- **板载内存管理**：一键切换「软件主机模式 / 板载内存模式」与板载配置文件槽位。
- **轻量级按键重映射与宏引擎**：基于 Windows 原生 `WH_KEYBOARD_LL` + `SendInput`，支持组合键、文本输入、多步延时按键序列，配置保存在 `%APPDATA%\GLite\config.json`。

## 已实机验证设备

| 设备 | 连接方式 | 已验证功能 |
| :--- | :--- | :--- |
| **G502 X LIGHTSPEED** | LIGHTSPEED 接收器 (`0xC547`) | 电量、DPI (`0x2202`)、休眠唤醒自动恢复 DPI、回报率读取 (`0x8061`)、板载模式切换 |
| **G913 TKL LIGHTSPEED** | LIGHTSPEED 接收器 / USB 直连 | 电量 (`0x1001`)、回报率 (`0x8060`)、全键固定/呼吸/光谱灯效 (`0x8071`+`0x8081`+`0x8040`)、板载模式 |
| **G603 LIGHTSPEED** | LIGHTSPEED 接收器 (`0xC539`) | 电量 (`0x1000`)、DPI (`0x2201`)、回报率 (`0x8060`)、板载模式 |
| **Razer Basilisk X HyperSpeed** | 2.4GHz HyperSpeed 接收器 (`VID_1532 / PID_0083`) | 电量、DPI 读写与回读校验、回报率切换 (`125/500/1000 Hz`)、休眠/重启自动恢复 DPI |

> 理论上支持绝大多数基于 HID++ 2.0 / 4.2 协议的罗技 G 系列外设，以及基于标准 90 字节 Feature Report 协议的雷蛇无线/有线鼠标。

## 使用说明

1. **退出官方驱动**：为避免与官方软件抢占 HID++ 通道，建议先完全退出官方驱动再运行 G-Lite。
2. **直接运行**：双击 `g-lite.exe` 即可启动（单文件绿色运行，移动目录后再次启动会自动同步开机自启路径）。
3. **硬件诊断模式**：Debug 版本支持命令行参数 `g-lite.exe --probe`，可打印所有已连接设备的 HID++ Feature 表。

## 从源码编译

需要 Windows 环境下的 Rust 工具链（MSVC 或 GNU/MinGW 均可）：

```powershell
.\build.ps1
```

或直接使用 Cargo：

```powershell
cargo build --release
```

编译产物位于 `target\release\g-lite.exe`。

## 最近更新日志

- **v0.7.2** — 将 G-Flow 紧急回归主控端热键更换为 `Ctrl + Alt + Backspace`（避免与 Argus 的 `Ctrl + Alt + Esc` 冲突），并新增切回时通过 `PKT_LEAVE` 通知受控端自动释放修饰键（`Ctrl`/`Alt`/`Shift`/`Win`）防粘键。
- **v0.7.1** — 修复 G-Flow 三项局域网实战问题：升级为多网卡子网定向广播 + 主动 UDP 单播 + `/24` 并行 TCP 三通道自动发现（过滤 TUN/Fake-IP 虚拟网卡）；新增受控端主机名持久化与 DHCP 换 IP 自动找回 + 指数退避；彻底消除修改目标 IP 后钩子卸载与跨代竞态导致的鼠标不跨屏问题。
- **v0.7.0** — 使用 **Windows 11 Fluent Design（WinUI 3 设置应用风格）** 完整重写界面：原生 DWM 暗色标题栏与圆角、`NavigationView` 侧栏与矢量图标、`#60CDFF` 选中指示条、Fluent `ToggleSwitch` 开关、独立设置页及雷蛇诊断信息优化。
- **v0.6.1** — 通过 Win32 COM `ITaskbarList::AddTab / DeleteTab` 修复静默启动后打开主窗口时任务栏无图标的问题，同时保持托盘隐藏态 **0% CPU** 机制。
- **v0.6.0** — 新增内置 **G-Flow** 局域网跨屏键鼠共享（兼容罗技/雷蛇及任意键鼠），支持左/右屏幕边缘无缝切换、UDP 自动发现、跨机文字剪贴板同步与 `Ctrl + Alt + Backspace` 紧急回归（原 `Ctrl + Alt + Esc`，于 `v0.7.2` 调整）。
- **v0.5.0** — 新增**雷蛇（Razer）鼠标原生 HID 协议支持**（实机验证 Razer Basilisk X HyperSpeed）：无需雷云、无需替换驱动，支持实时电量与托盘提示、DPI 读写与回读校验、回报率切换（125/500/1000 Hz）及重启自动恢复 DPI。
- **v0.4.11** — 开机自启升级为 Windows 任务计划程序登录即启（`ONLOGON`，`CREATE_NO_WINDOW` 无黑框，自动迁移旧 `Run` 注册表项并保留兜底），绕过 Explorer 10 秒自启延迟，开机启动速度大幅提升。
- **v0.4.10** — 新增开机空设备 5 秒自动重试检测与未识别接收器 10 秒增量补扫，重启电脑或延迟唤醒/热插拔无线键鼠后自动识别并恢复 DPI 与灯光配置。
- **v0.4.9** — 改用底层键盘钩子单独追踪纯键盘空闲时间（不受鼠标移动干扰），新增 `device_rgb` 持久化、按键唤醒失败自动重试与 650ms 二次确认重绘。
- **v0.4.8** — 修复 G913 TKL 键盘休眠或空闲熄灯后不再亮起的问题，新增无线唤醒（`0x1D4B` / `0x41`）与空闲恢复四层 RGB 自动重绘机制。
- **v0.4.7** — 解决 `eframe` 隐藏窗口 CPU 空转，实现后台常驻 **0% CPU**，并在隐藏/静默启动后自动裁剪工作集，内存降至 **~3 MB**。
- **v0.4.4** — 支持在界面中自定义编辑快捷 DPI 档位并持久化保存。

## 开源协议与免责声明

- 本项目基于 [MIT License](LICENSE) 开源。
- **免责声明**：G-Lite 为独立开发的社区开源工具，与 Logitech（罗技）及 Razer（雷蛇）无任何官方关联、背书或授权关系。文中提及的 `G502 X`、`G913 TKL`、`G603`、`LIGHTSPEED`、`LIGHTSYNC`、`HID++`、`Razer`、`Basilisk`、`HyperSpeed` 等产品及技术名称均为其各自所有者的注册商标。
