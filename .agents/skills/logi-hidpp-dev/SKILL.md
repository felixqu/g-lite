---
name: logi-hidpp-dev
description: >-
  Logitech HID++ 2.0/4.2 and Razer 90-byte HID Feature Report protocol reference and hardware
  probing runbook for G-Lite (verified on G502 X LIGHTSPEED, G913 TKL, G603, and Razer Basilisk X
  HyperSpeed). Use when debugging HID++/Razer protocols, adding new Logitech or Razer peripheral
  support, fixing DPI/report-rate/RGB/lighting/onboard-memory/sleep issues, or running --probe
  hardware diagnostics.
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
  - **纯键盘空闲追踪与按键唤醒恢复（核心坑点）**：
    - 严禁使用 `GetLastInputInfo()`（鼠标移动会重置计时，导致只动鼠标不打字时键盘熄灯后永不触发恢复，或先动鼠标在键盘未醒时提前丢弃恢复请求）。
    - 必须使用 `macro_engine::keyboard_idle_ms()`（基于 `WH_KEYBOARD_LL` 物理按键时间戳）：无打字 ≥20s 置 `rgb_needs_restore`，≥45s 暂停动画（呼吸灯先恢复标称 `0x8040` 亮度避免卡死在 `3%`）；下次按键延时 90ms 重申 `0x8071 f05` + `0x8040` + `0x8081`，失败每 500ms 自动重试，成功后 650ms 补发一次二次确认重绘；并将 `device_rgb` 持久化到 `config.json`。

## Razer 90 字节 HID Feature Report 协议（实机验证：Razer Basilisk X HyperSpeed `VID_1532 / PID_0083`）
- **Windows 零权限通道**：筛选 `VID_1532` 且 `feature_report_len >= 91` 的接口（如 `UP=0x0001, U=0x0002` 鼠标 TLC），通过 `HidDevice::open_feature_only`（`dwDesiredAccess = 0`）打开，调用 `HidD_SetFeature` + 延时 `20ms` + `HidD_GetFeature`（遇 `status=0x01 Busy` 延时 `25ms` 重试），无需雷云 Synapse、管理员权限或 WinUSB/Zadig。
- **91 字节 Windows 报文格式**：
  - `buf[0] = 0x00`（Report ID）、`buf[1] = status`（请求 `0x00`，成功 `0x02`，忙 `0x01`）、`buf[2] = tx_id`、`buf[3..5] = remaining_packets(0)`、`buf[5] = protocol_type(0)`、`buf[6] = data_size`、`buf[7] = cmd_class`、`buf[8] = cmd_id`、`buf[9..89] = args`、`buf[89] = XOR(buf[3..89])`、`buf[90] = 0x00`。
- **`tx_id` 自动探测顺序**：`0x1F`（Basilisk X HyperSpeed / 新一代 HyperSpeed）→ `0x3F` → `0xFF`，以固件版本查询（`class=0x00, id=0x81, len=0x02`）作为握手探测。
- **实机验证命令表**：
  - 固件版本：`class=0x00, id=0x81, len=0x02` → `v{r[9]}.{r[10]}`
  - 电量 / 充电：`class=0x07, id=0x80, len=0x02` → `pct = (r[10]*100 + 127) / 255`；`class=0x07, id=0x84, len=0x02` → `r[10] == 1` 为充电中
  - DPI 读写：`class=0x04, id=0x85`（读）/ `0x05`（写），`len=0x07`，`args[0] = 0x01`（`VARSTORE` 优先，失败回退 `0x00 NOSTORE`），`dpi_x/y` 大端 16 位（`r[10..12]`）
  - 回报率读写：`class=0x00, id=0x85`（读）/ `0x05`（写），`len=0x01`，`r[9]`：`0x01=1000Hz`、`0x02=500Hz`、`0x04=250Hz`、`0x08=125Hz`
