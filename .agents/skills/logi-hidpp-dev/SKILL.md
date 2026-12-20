---
name: logi-hidpp-dev
description: >-
  Logitech HID++ 2.0/4.2 protocol reference and hardware probing runbook for G-Lite
  (verified on G502 X LIGHTSPEED, G913 TKL, and G603). Use when debugging HID++ features,
  adding new Logitech peripheral support, fixing DPI/report-rate/RGB/lighting/onboard-memory/sleep issues,
  or running --probe hardware diagnostics.
---

# G-Lite HID++ 2.0 / 4.2 协议与实机调试手册

## 实机硬件探测流程
1. 编译 Debug 版（`release` 启用了 `windows_subsystem = "windows"` 不会输出控制台日志）。
2. 运行 `.\target\debug\g-lite.exe --probe`（Windows 沙箱会屏蔽 USB HID 接口，实机探测需在沙箱外运行）。
3. 核对输出的 `VID/PID`、协议版本、Feature 列表及读写回环结果。

## HID++ 接口筛选（G603 `PID=0xC539` 实机坑点）
- 老款 LIGHTSPEED 接收器（如 G603 `0xC539`）同时暴露 3 个 `0xFF00` collection：`col01`（7B, `usage=0x0001`）、`col02`（20B, `usage=0x0002`）、`col03`（32B, `usage=0x0004`）。
- 必须优先匹配 **`output_report_len == 20 && usage == 0x0002`**，严禁按长度倒序误选 `col03(32B)`（向 32B 通道发送 20B 长报文会被 Windows `WriteFile` 拒绝导致整台鼠标漏检）。
- G603 核心 Feature 组合：`0x1000 BatteryStatus` + `0x2201 AdjustableDPI`（200~12000, 步进 50）+ `0x8060 ReportRate` + `0x8100 OnboardProfiles`。

## 已实机验证的关键 Feature 协议

### `0x2202` ExtendedAdjustableDPI（G502 X 等新一代 HERO 鼠标）
- `f00()` -> 传感器数量
- `f02(0)` -> DPI 范围分页（bytes `3..5` 为最小 DPI，HERO 25K 为 `100..=25600`）
- `f05(0)` -> 读取当前 DPI：`[sensor, x_hi, x_lo, def_hi, def_lo, y_hi, y_lo, ...]`
- `f06(0, x_hi, x_lo, y_hi, y_lo, 0x00)` -> 写入 X/Y DPI
- **关键坑点**：当 `0x8100 OnboardProfiles` 处于板载模式（`mode = 1`）时，写入 `0x2202` 会返回 `HID++ 2.0 code=0x05 (LogitechInternal)`。必须先切换为主机模式（`mode = 2`），等待 ~50ms 再写入。

### `0x8100` OnboardProfiles 与无线休眠恢复
- `f01([mode])`：设置模式（`1` = 板载模式，`2` = 主机模式）
- `f02()`：查询当前模式
- **休眠特性**：LIGHTSPEED 鼠标进入深度休眠并唤醒后，固件会自动重置回板载模式（`mode = 1`）和默认 DPI，且原 Windows HID 句柄可能进入滞留/失效状态。
- **标准处理**：
  1. 后台被动读取 `0x1D4B WirelessDeviceStatus`（`sw_id == 0`）或 HID++ 1.0 `0x41` 连接通知；
  2. 收到唤醒通知后延时 ~120ms，切回主机模式并重下发持久化的 `desired_dpi`；
  3. 写入失败时自动 `reopen_hid()` 重建句柄、强制切主机模式并重试一次。

### `0x8061` ExtendedReportRate 与 `0x8060` ReportRate
- **`0x8061`（G502 X）**：
  - `f00()` / `f01()` 返回 **16-bit 大端位掩码**（`u16::from_be_bytes([r[0], r[1]])`，如 `0x000F` 表示 125/250/500/1000Hz），切勿只读 `r[0]`。
  - `f02()` 返回当前档位索引（`0=125Hz, 1=250Hz, 2=500Hz, 3=1000Hz, 4=2000Hz, 5=4000Hz, 6=8000Hz`）。
  - `f03([code])` 设置档位；注意在 G502 X（`MPM 30.01.0019`）无线接收器模式下：
    - 板载模式（`mode=1`）调用 `f03` 直接返回 `InvalidArgument (0x02)`；
    - 主机模式（`mode=2`）调用 `f03` 虽返回 `OK`，但固件实际仍沿用最近激活的板载 Profile 扇区（通过 `0x8100 f05(sector, 0)` 可读取，第 0 字节为回报率毫秒数，如 Profile #1 = `1` 即 1000Hz，Profile #2 = `2` 即 500Hz）。务必以回读值为准并提示用户可切换板载配置槽位。
- **`0x8060`（G913 TKL）**：
  - `f01()` 返回间隔毫秒数（`1=1000Hz, 2=500Hz, 4=250Hz, 8=125Hz`）；`f02([ms])` 实时读写生效。

### `0x8071` RGBEffects + `0x8081` PerKeyLighting + `0x8040` BrightnessControl（G913 TKL / G915）
- **前置条件**：修改灯光前需确保 `0x8100` 处于主机模式（`mode = 2`），且 `0x8071 f07([0x00])` 保持正常静置熄灯超时（误发 `f07([0x01])` 会导致停止打字立即熄灯）。
- **`0x8040` BrightnessControl（硬件背光亮度）**：
  - `f01()` 读取当前亮度 `[0x00, 0..=100]`；`f02([0x00, pct])` 设置真实硬件亮度（关闭灯光时需置 `0`，开启时恢复目标亮度）。
  - 存在 `0x8040` 时不要对 RGB 颜色再做软件缩放，避免双重变暗。
- **`0x8071` 控制权接管与坑点**：
  - 在 G913 TKL 上，必须先发送 **`0x8071 f05([0x01, 0x03, 0x05])`** 接管软件灯光图层，`0x8081` 写入的颜色才会真正显示（否则仅写入缓存不生效）。
  - `0x8071 f01` 若设置 `params[12] = 0x01`（NV 写入标志）会直接返回 `HID++ 2.0 code=0x05 (LogitechInternal)`。
- **`0x8081` PerKeyLighting（实机验证的可靠控制链路）**：
  - `f01([k0,r,g,b, k1,r,g,b, k2,r,g,b, k3,r,g,b])` 每包设置 4 个按键，覆盖范围：主键区 `0x01..=0x65`、媒体/功能键 `0xB0..=0xBF`、Logo/状态灯 `0xD0..=0xD7`、修饰键 `0xE0..=0xE7`；最后调用 **`f07([])`** 提交帧缓存。
  - **呼吸灯效**：先 `0x8081` 铺底色，再用 `0x8040 f02` 单包正弦波调节硬件亮度（极低无线开销）。
  - **光谱循环**：按 HSV 色环定时通过 `0x8081` 刷新全键颜色。
  - **防阻碍休眠**：软件动画必须结合 Win32 `GetLastInputInfo`，系统无操作超过 45 秒自动暂停发包，确保无线键盘正常省电熄灯与休眠。
