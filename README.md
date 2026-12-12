# G-Lite

<p align="center">
  <img src="assets/icon.png" width="120" alt="G-Lite Icon" />
</p>

<p align="center">
  <strong>极致轻量的开源 G 系列外设控制中心（Windows · Rust + egui + 原生 HID++ 2.0/4.2）</strong>
</p>

---

**G-Lite** 是一款面向 Windows 的单文件、超低内存开源外设管理工具，专为摆脱臃肿后台驱动而设计。无需 Electron、无需 WebView2、无需后台服务，单文件仅约 **3.2 MB**，常驻系统托盘仅占十几 MB 内存。

## 核心特性

- **极简轻量 & 现代暗黑 UI**：纯原生 Rust + `egui` 界面，深黑曜石配色与卡片层级，启动即用。
- **DPI 灵敏度与回报率控制**：
  - 同时兼容新一代 **`0x2202`（ExtendedAdjustableDPI）** 与经典 **`0x2201`（AdjustableDPI）** 传感器；
  - 支持滑块、直接数字输入、`±50` 步进微调、一键快捷挡位，以及 `125 / 250 / 500 / 1000 Hz`（及支持设备的更高回报率）切换；
  - 所有硬件写入均执行**硬件回读校验**，如实反映固件真实状态。
- **无线休眠唤醒自动恢复 DPI**：
  - 后台被动监听接收器广播的 `0x1D4B WirelessDeviceStatus` / `0x41` 重连事件（零主动心跳发包，不干扰鼠标休眠）；
  - 鼠标从深度休眠唤醒后自动切回主机模式并恢复已保存的目标 DPI，句柄异常时自动重连。
- **实时电量与原生系统托盘监控**：
  - 兼容 `0x1004 UnifiedBattery`、`0x1001 BatteryVoltage`、`0x1000 BatteryStatus`；
  - 动态绘制托盘电量图标与悬停电量提示，支持**零闪烁静默启动到托盘**、**关闭最小化到托盘**、**开机自启路径自动同步**。
- **LIGHTSYNC RGB 灯光控制**：
  - 支持关闭、固定常亮、呼吸灯效、光谱循环，以及 `0x8040` 真实硬件亮度调节；
  - 已针对 G913 TKL / G915 完整适配 `0x8071 f05` 接管 + `0x8081 PerKeyLighting` 逐键涂色，并结合 `GetLastInputInfo` 在系统空闲 45 秒后自动暂停动画，不影响无线省电熄灯。
- **板载内存管理**：一键切换「软件主机模式 / 板载内存模式」与板载配置文件槽位。
- **轻量级按键重映射与宏引擎**：基于 Windows 原生 `WH_KEYBOARD_LL` + `SendInput`，支持组合键、文本输入、多步延时按键序列，配置保存在 `%APPDATA%\GLite\config.json`。

## 已实机验证设备

| 设备 | 连接方式 | 已验证功能 |
| :--- | :--- | :--- |
| **G502 X LIGHTSPEED** | LIGHTSPEED 接收器 (`0xC547`) | 电量、DPI (`0x2202`)、休眠唤醒自动恢复 DPI、回报率读取 (`0x8061`)、板载模式切换 |
| **G913 TKL LIGHTSPEED** | LIGHTSPEED 接收器 / USB 直连 | 电量 (`0x1001`)、回报率 (`0x8060`)、全键固定/呼吸/光谱灯效 (`0x8071`+`0x8081`+`0x8040`)、板载模式 |
| **G603 LIGHTSPEED** | LIGHTSPEED 接收器 (`0xC539`) | 电量 (`0x1000`)、DPI (`0x2201`)、回报率 (`0x8060`)、板载模式 |

> 理论上支持绝大多数基于 HID++ 2.0 / 4.2 协议的 G 系列无线/有线鼠标与键盘。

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

## 开源协议与免责声明

- 本项目基于 [MIT License](LICENSE) 开源。
- **免责声明**：G-Lite 为独立开发的社区开源工具，与 Logitech（罗技）无任何官方关联、背书或授权关系。文中提及的 `G502 X`、`G913 TKL`、`G603`、`LIGHTSPEED`、`LIGHTSYNC`、`HID++` 等产品及技术名称均为其各自所有者的注册商标。
