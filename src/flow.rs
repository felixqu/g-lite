//! G-Flow: Ultra-lightweight native Windows LAN software KVM (mouse/keyboard sharing,
//! UDP auto-discovery, and text clipboard sync) with 0% CPU overhead when disabled.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::mem::size_of;
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, VK_CONTROL, VK_ESCAPE, VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    PostThreadMessageW, SetCursorPos, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, MSLLHOOKSTRUCT,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::config::{FlowConfig, FlowEdge, FlowRole};

const DISCOVERY_PORT: u16 = 24801;
const CF_UNICODETEXT: u32 = 13;
const LLMHF_INJECTED: u32 = 0x0000_0001;
const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;

// Binary wire packet kinds
const PKT_HELLO: u8 = 0x01;
const PKT_HELLO_ACK: u8 = 0x02;
const PKT_ENTER: u8 = 0x10;
const PKT_LEAVE: u8 = 0x11;
const PKT_MOUSE_MOVE_REL: u8 = 0x20;
const PKT_MOUSE_BUTTON: u8 = 0x21;
const PKT_MOUSE_WHEEL: u8 = 0x22;
const PKT_KEY_EVENT: u8 = 0x23;
const PKT_CLIPBOARD_TEXT: u8 = 0x30;
const PKT_PING: u8 = 0x40;
const PKT_PONG: u8 = 0x41;

#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub last_seen: Instant,
}

#[derive(Debug, Clone)]
pub struct FlowSnapshot {
    pub role: FlowRole,
    pub connected: bool,
    pub remote_active: bool,
    pub peer_name: String,
    pub status: String,
    pub local_ip: String,
    pub discovered_peers: Vec<DiscoveredPeer>,
}

impl Default for FlowSnapshot {
    fn default() -> Self {
        Self {
            role: FlowRole::Disabled,
            connected: false,
            remote_active: false,
            peer_name: String::new(),
            status: "未启用".into(),
            local_ip: detect_local_lan_ip(),
            discovered_peers: Vec::new(),
        }
    }
}

pub struct FlowHandle {
    pub snapshot: Arc<Mutex<FlowSnapshot>>,
    cfg_tx: Sender<FlowConfig>,
}

impl FlowHandle {
    pub fn apply_config(&self, cfg: FlowConfig) {
        let _ = self.cfg_tx.send(cfg);
    }
}

// ---- Global Host Hook State (only active while role == Host) ----

struct HookShared {
    connected: AtomicBool,
    remote_active: AtomicBool,
    edge: AtomicU8, // 0 = Left, 1 = Right
    anchor_x: AtomicI32,
    anchor_y: AtomicI32,
    hook_thread_id: AtomicU32,
    out_tx: Mutex<Option<Sender<Vec<u8>>>>,
    last_edge_push: Mutex<Instant>,
}

static HOOK_STATE: OnceLock<HookShared> = OnceLock::new();

fn hook_state() -> &'static HookShared {
    HOOK_STATE.get_or_init(|| HookShared {
        connected: AtomicBool::new(false),
        remote_active: AtomicBool::new(false),
        edge: AtomicU8::new(1),
        anchor_x: AtomicI32::new(500),
        anchor_y: AtomicI32::new(500),
        hook_thread_id: AtomicU32::new(0),
        out_tx: Mutex::new(None),
        last_edge_push: Mutex::new(Instant::now() - Duration::from_secs(5)),
    })
}

fn send_hook_pkt(pkt: Vec<u8>) {
    if let Ok(guard) = hook_state().out_tx.lock() {
        if let Some(ref tx) = *guard {
            let _ = tx.send(pkt);
        }
    }
}

fn encode_packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len().min(u32::MAX as usize) as u32;
    let mut buf = Vec::with_capacity(5 + payload.len());
    buf.push(kind);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(payload);
    buf
}

fn read_packet(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 5];
    stream.read_exact(&mut hdr)?;
    let kind = hdr[0];
    let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > MAX_CLIPBOARD_BYTES + 64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "packet too large",
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut payload)?;
    }
    Ok((kind, payload))
}

fn virtual_screen_rect() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        (vx, vy, vw, vh)
    }
}

fn detect_local_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".into()
}

fn local_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Windows-PC".into())
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

// ---- Win32 Clipboard Helpers (CF_UNICODETEXT) ----

fn get_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if !handle.is_null() {
            let ptr = GlobalLock(handle as _) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < MAX_CLIPBOARD_BYTES / 2 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text = String::from_utf16_lossy(slice);
                GlobalUnlock(handle as _);
                Some(text)
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        result
    }
}

fn set_clipboard_text(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT, hmem as HANDLE).is_null();
        CloseClipboard();
        ok
    }
}

// ---- Public Entrypoint ----

pub fn start_flow_manager(
    initial_config: FlowConfig,
    on_update: Arc<dyn Fn() + Send + Sync>,
) -> FlowHandle {
    let snapshot = Arc::new(Mutex::new(FlowSnapshot::default()));
    let (cfg_tx, cfg_rx) = mpsc::channel::<FlowConfig>();

    let snap_bg = Arc::clone(&snapshot);
    thread::Builder::new()
        .name("g-flow-supervisor".into())
        .spawn(move || supervisor_loop(initial_config, cfg_rx, snap_bg, on_update))
        .expect("failed to spawn g-flow supervisor");

    FlowHandle { snapshot, cfg_tx }
}

fn supervisor_loop(
    mut current_cfg: FlowConfig,
    cfg_rx: Receiver<FlowConfig>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let generation = Arc::new(AtomicU64::new(1));
    spawn_role_workers(&current_cfg, &generation, &snapshot, &on_update);

    while let Ok(new_cfg) = cfg_rx.recv() {
        if new_cfg == current_cfg {
            continue;
        }
        current_cfg = new_cfg;
        // Bump generation so all previous role workers exit cleanly
        generation.fetch_add(1, Ordering::SeqCst);
        stop_host_hook();
        spawn_role_workers(&current_cfg, &generation, &snapshot, &on_update);
    }
    generation.fetch_add(1, Ordering::SeqCst);
    stop_host_hook();
}

fn spawn_role_workers(
    cfg: &FlowConfig,
    generation: &Arc<AtomicU64>,
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let gen = generation.load(Ordering::SeqCst);
    let local_ip = detect_local_lan_ip();
    {
        let mut s = snapshot.lock().unwrap();
        s.role = cfg.role;
        s.connected = false;
        s.remote_active = false;
        s.peer_name.clear();
        s.local_ip = local_ip;
        s.discovered_peers.clear();
        s.status = match cfg.role {
            FlowRole::Disabled => "未启用（后台零占用）".into(),
            FlowRole::Host => {
                if cfg.peer_ip.trim().is_empty() {
                    "主控端就绪 · 正在扫描局域网受控端...".into()
                } else {
                    format!("主控端就绪 · 正在连接 {}:{}...", cfg.peer_ip.trim(), cfg.port)
                }
            }
            FlowRole::Client => format!("受控端监听中 (端口 {}) · 等待主控端连接...", cfg.port),
        };
    }
    on_update();

    match cfg.role {
        FlowRole::Disabled => {}
        FlowRole::Host => {
            let hs = hook_state();
            hs.connected.store(false, Ordering::SeqCst);
            hs.remote_active.store(false, Ordering::SeqCst);
            hs.edge.store(
                if cfg.edge == FlowEdge::Left { 0 } else { 1 },
                Ordering::SeqCst,
            );
            start_host_hook();

            // 1. UDP Discovery listener
            let gen_disc = Arc::clone(generation);
            let snap_disc = Arc::clone(snapshot);
            let upd_disc = Arc::clone(on_update);
            thread::Builder::new()
                .name("g-flow-host-discovery".into())
                .spawn(move || host_discovery_loop(gen, gen_disc, snap_disc, upd_disc))
                .ok();

            // 2. TCP connector loop
            let cfg_c = cfg.clone();
            let gen_c = Arc::clone(generation);
            let snap_c = Arc::clone(snapshot);
            let upd_c = Arc::clone(on_update);
            thread::Builder::new()
                .name("g-flow-host-net".into())
                .spawn(move || host_network_loop(cfg_c, gen, gen_c, snap_c, upd_c))
                .ok();
        }
        FlowRole::Client => {
            // 1. UDP beacon broadcaster
            let port = cfg.port;
            let gen_b = Arc::clone(generation);
            thread::Builder::new()
                .name("g-flow-client-beacon".into())
                .spawn(move || client_beacon_loop(port, gen, gen_b))
                .ok();

            // 2. TCP listener loop
            let cfg_c = cfg.clone();
            let gen_c = Arc::clone(generation);
            let snap_c = Arc::clone(snapshot);
            let upd_c = Arc::clone(on_update);
            thread::Builder::new()
                .name("g-flow-client-net".into())
                .spawn(move || client_network_loop(cfg_c, gen, gen_c, snap_c, upd_c))
                .ok();
        }
    }
}

// ---- UDP Auto-Discovery ----

fn client_beacon_loop(tcp_port: u16, my_gen: u64, generation: Arc<AtomicU64>) {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return;
    };
    let _ = sock.set_broadcast(true);
    let host = local_hostname();
    let msg = format!("GLITE_FLOW_CLIENT|{}|{}", host, tcp_port);

    while generation.load(Ordering::SeqCst) == my_gen {
        let _ = sock.send_to(msg.as_bytes(), ("255.255.255.255", DISCOVERY_PORT));
        for _ in 0..20 {
            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn host_discovery_loop(
    my_gen: u64,
    generation: Arc<AtomicU64>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) else {
        return;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let mut buf = [0u8; 256];
    let my_ip = detect_local_lan_ip();

    while generation.load(Ordering::SeqCst) == my_gen {
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                let parts: Vec<&str> = text.split('|').collect();
                if parts.len() == 3 && parts[0] == "GLITE_FLOW_CLIENT" {
                    let ip = src.ip().to_string();
                    if ip == my_ip || ip == "127.0.0.1" {
                        continue;
                    }
                    let name = parts[1].to_string();
                    let port = parts[2].parse::<u16>().unwrap_or(24800);
                    let mut changed = false;
                    {
                        let mut s = snapshot.lock().unwrap();
                        if let Some(p) = s.discovered_peers.iter_mut().find(|p| p.ip == ip) {
                            p.name = name;
                            p.port = port;
                            p.last_seen = Instant::now();
                        } else {
                            s.discovered_peers.push(DiscoveredPeer {
                                name,
                                ip,
                                port,
                                last_seen: Instant::now(),
                            });
                            changed = true;
                        }
                    }
                    if changed {
                        on_update();
                    }
                }
            }
        }

        // Expire peers unseen for > 12s
        let mut pruned = false;
        {
            let mut s = snapshot.lock().unwrap();
            let before = s.discovered_peers.len();
            s.discovered_peers
                .retain(|p| p.last_seen.elapsed() < Duration::from_secs(12));
            if s.discovered_peers.len() != before {
                pruned = true;
            }
        }
        if pruned {
            on_update();
        }
    }
}

// ---- Host Low-Level Hooks ----

fn start_host_hook() {
    let hs = hook_state();
    if hs.hook_thread_id.load(Ordering::SeqCst) != 0 {
        return;
    }
    thread::Builder::new()
        .name("g-flow-host-hook".into())
        .spawn(|| unsafe {
            let tid = GetCurrentThreadId();
            hook_state().hook_thread_id.store(tid, Ordering::SeqCst);

            let m_hook: HHOOK = SetWindowsHookExW(WH_MOUSE_LL, Some(flow_mouse_proc), null_mut(), 0);
            let k_hook: HHOOK =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(flow_key_proc), null_mut(), 0);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !m_hook.is_null() {
                UnhookWindowsHookEx(m_hook);
            }
            if !k_hook.is_null() {
                UnhookWindowsHookEx(k_hook);
            }
            hook_state().hook_thread_id.store(0, Ordering::SeqCst);
            hook_state().remote_active.store(false, Ordering::SeqCst);
        })
        .ok();
}

fn stop_host_hook() {
    let hs = hook_state();
    hs.connected.store(false, Ordering::SeqCst);
    hs.remote_active.store(false, Ordering::SeqCst);
    if let Ok(mut g) = hs.out_tx.lock() {
        *g = None;
    }
    let tid = hs.hook_thread_id.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            PostThreadMessageW(tid, WM_QUIT, 0, 0);
        }
    }
}

unsafe extern "system" fn flow_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let hs = hook_state();
        if hs.connected.load(Ordering::Relaxed) {
            let ms = &*(lparam as *const MSLLHOOKSTRUCT);
            if (ms.flags & LLMHF_INJECTED) == 0 {
                let msg = wparam as u32;
                if hs.remote_active.load(Ordering::Relaxed) {
                    match msg {
                        WM_MOUSEMOVE => {
                            let ax = hs.anchor_x.load(Ordering::Relaxed);
                            let ay = hs.anchor_y.load(Ordering::Relaxed);
                            let dx = (ms.pt.x - ax).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                            let dy = (ms.pt.y - ay).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                            if dx != 0 || dy != 0 {
                                let mut p = [0u8; 4];
                                p[0..2].copy_from_slice(&dx.to_be_bytes());
                                p[2..4].copy_from_slice(&dy.to_be_bytes());
                                send_hook_pkt(encode_packet(PKT_MOUSE_MOVE_REL, &p));
                            }
                            return 1; // Swallow so Host cursor stays anchored
                        }
                        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
                        | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP => {
                            let (btn, down) = match msg {
                                WM_LBUTTONDOWN => (0u8, 1u8),
                                WM_LBUTTONUP => (0u8, 0u8),
                                WM_RBUTTONDOWN => (1u8, 1u8),
                                WM_RBUTTONUP => (1u8, 0u8),
                                WM_MBUTTONDOWN => (2u8, 1u8),
                                WM_MBUTTONUP => (2u8, 0u8),
                                WM_XBUTTONDOWN => {
                                    let xb = ((ms.mouseData >> 16) & 0xFFFF) as u16;
                                    (if xb == 2 { 4u8 } else { 3u8 }, 1u8)
                                }
                                WM_XBUTTONUP => {
                                    let xb = ((ms.mouseData >> 16) & 0xFFFF) as u16;
                                    (if xb == 2 { 4u8 } else { 3u8 }, 0u8)
                                }
                                _ => (0, 0),
                            };
                            send_hook_pkt(encode_packet(PKT_MOUSE_BUTTON, &[btn, down]));
                            return 1;
                        }
                        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                            let delta = ((ms.mouseData >> 16) & 0xFFFF) as i16;
                            let horiz = if msg == WM_MOUSEHWHEEL { 1u8 } else { 0u8 };
                            let mut p = [0u8; 3];
                            p[0..2].copy_from_slice(&delta.to_be_bytes());
                            p[2] = horiz;
                            send_hook_pkt(encode_packet(PKT_MOUSE_WHEEL, &p));
                            return 1;
                        }
                        _ => {}
                    }
                } else if msg == WM_MOUSEMOVE {
                    // Check if cursor pushed into the configured screen edge
                    let (vx, vy, vw, vh) = virtual_screen_rect();
                    let edge = hs.edge.load(Ordering::Relaxed);
                    let hit = if edge == 0 {
                        ms.pt.x <= vx
                    } else {
                        ms.pt.x >= vx + vw - 1
                    };
                    if hit {
                        let allow = hs
                            .last_edge_push
                            .lock()
                            .map(|t| t.elapsed() >= Duration::from_millis(250))
                            .unwrap_or(true);
                        if allow {
                            let y_ratio = (((ms.pt.y - vy).clamp(0, vh) as f64) / (vh as f64)
                                * 65535.0)
                                .round()
                                .clamp(0.0, 65535.0) as u16;
                            // Anchor cursor at Host virtual screen center so deltas never clip
                            let ax = vx + vw / 2;
                            let ay = vy + vh / 2;
                            hs.anchor_x.store(ax, Ordering::Relaxed);
                            hs.anchor_y.store(ay, Ordering::Relaxed);
                            hs.remote_active.store(true, Ordering::SeqCst);
                            SetCursorPos(ax, ay);

                            let mut p = [0u8; 3];
                            p[0] = edge;
                            p[1..3].copy_from_slice(&y_ratio.to_be_bytes());
                            send_hook_pkt(encode_packet(PKT_ENTER, &p));
                            return 1;
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn flow_key_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let hs = hook_state();
        if hs.connected.load(Ordering::Relaxed) && hs.remote_active.load(Ordering::Relaxed) {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            if (kb.flags & LLKHF_INJECTED) == 0 {
                let msg = wparam as u32;
                let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
                // Failsafe emergency return to Host: Ctrl + Alt + Esc
                if !is_up && kb.vkCode == VK_ESCAPE as u32 {
                    let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                    let alt = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
                    if ctrl && alt {
                        hs.remote_active.store(false, Ordering::SeqCst);
                        if let Ok(mut t) = hs.last_edge_push.lock() {
                            *t = Instant::now();
                        }
                        return 1;
                    }
                }
                if matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP) {
                    let mut flags = 0u8;
                    if is_up {
                        flags |= 0x01;
                    }
                    if (kb.flags & LLKHF_EXTENDED) != 0 {
                        flags |= 0x02;
                    }
                    let mut p = [0u8; 5];
                    p[0..2].copy_from_slice(&(kb.vkCode as u16).to_be_bytes());
                    p[2..4].copy_from_slice(&(kb.scanCode as u16).to_be_bytes());
                    p[4] = flags;
                    send_hook_pkt(encode_packet(PKT_KEY_EVENT, &p));
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

// ---- Host TCP Connector & Session Loop ----

fn host_network_loop(
    cfg: FlowConfig,
    my_gen: u64,
    generation: Arc<AtomicU64>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    while generation.load(Ordering::SeqCst) == my_gen {
        let target_ip = cfg.peer_ip.trim().to_string();
        if target_ip.is_empty() {
            thread::sleep(Duration::from_millis(500));
            continue;
        }

        let addr_str = format!("{}:{}", target_ip, cfg.port);
        let Ok(addr) = addr_str.parse::<SocketAddr>() else {
            {
                let mut s = snapshot.lock().unwrap();
                s.status = format!("无效的目标地址: {}", addr_str);
            }
            on_update();
            thread::sleep(Duration::from_secs(2));
            continue;
        };

        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

            // Handshake: send PIN + Hostname
            let hello = format!("{}|{}", cfg.pin.trim(), local_hostname());
            if stream
                .write_all(&encode_packet(PKT_HELLO, hello.as_bytes()))
                .is_err()
            {
                thread::sleep(Duration::from_secs(1));
                continue;
            }

            let peer_name = match read_packet(&mut stream) {
                Ok((PKT_HELLO_ACK, payload)) => {
                    String::from_utf8_lossy(&payload).trim().to_string()
                }
                _ => {
                    {
                        let mut s = snapshot.lock().unwrap();
                        s.status = "握手失败（请检查两台电脑的配对口令是否一致）".into();
                    }
                    on_update();
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
            };

            run_host_session(
                stream,
                &cfg,
                peer_name,
                my_gen,
                &generation,
                &snapshot,
                &on_update,
            );
        }

        // Disconnected: always release remote capture!
        hook_state().connected.store(false, Ordering::SeqCst);
        hook_state().remote_active.store(false, Ordering::SeqCst);
        if let Ok(mut g) = hook_state().out_tx.lock() {
            *g = None;
        }
        if generation.load(Ordering::SeqCst) == my_gen {
            {
                let mut s = snapshot.lock().unwrap();
                s.connected = false;
                s.remote_active = false;
                s.peer_name.clear();
                s.status = format!("等待连接 {}:{}...", target_ip, cfg.port);
            }
            on_update();
            thread::sleep(Duration::from_secs(2));
        }
    }
}

fn run_host_session(
    mut read_stream: TcpStream,
    cfg: &FlowConfig,
    peer_name: String,
    my_gen: u64,
    generation: &Arc<AtomicU64>,
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let Ok(mut write_stream) = read_stream.try_clone() else {
        return;
    };
    let _ = read_stream.set_read_timeout(Some(Duration::from_millis(250)));

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    {
        let mut g = hook_state().out_tx.lock().unwrap();
        *g = Some(tx.clone());
    }
    hook_state().connected.store(true, Ordering::SeqCst);
    hook_state().remote_active.store(false, Ordering::SeqCst);

    {
        let mut s = snapshot.lock().unwrap();
        s.connected = true;
        s.remote_active = false;
        s.peer_name = peer_name.clone();
        s.status = format!("已连接受控端 {}（鼠标触碰边缘即可跨屏）", peer_name);
    }
    on_update();

    let alive = Arc::new(AtomicBool::new(true));
    let alive_w = Arc::clone(&alive);
    let gen_w = Arc::clone(generation);
    let writer_handle = thread::Builder::new()
        .name("g-flow-host-writer".into())
        .spawn(move || {
            while alive_w.load(Ordering::Relaxed) && gen_w.load(Ordering::SeqCst) == my_gen {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(pkt) => {
                        if write_stream.write_all(&pkt).is_err() {
                            alive_w.store(false, Ordering::SeqCst);
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();

    let mut last_ping = Instant::now();
    let mut last_clip_seq = unsafe { GetClipboardSequenceNumber() };
    let mut last_remote_clip_hash = 0u64;
    let mut last_remote_active = false;

    while alive.load(Ordering::Relaxed) && generation.load(Ordering::SeqCst) == my_gen {
        // Track remote_active state changes for UI feedback + immediate clipboard push on Enter
        let cur_active = hook_state().remote_active.load(Ordering::Relaxed);
        if cur_active != last_remote_active {
            last_remote_active = cur_active;
            {
                let mut s = snapshot.lock().unwrap();
                s.remote_active = cur_active;
                s.status = if cur_active {
                    format!("正在控制 {}（移回边缘或 Ctrl+Alt+Esc 返回）", peer_name)
                } else {
                    format!("已连接受控端 {}（鼠标触碰边缘即可跨屏）", peer_name)
                };
            }
            on_update();
        }

        // Sync local clipboard changes to Client
        if cfg.sync_clipboard {
            let seq = unsafe { GetClipboardSequenceNumber() };
            if seq != last_clip_seq {
                last_clip_seq = seq;
                if let Some(text) = get_clipboard_text() {
                    if !text.is_empty() && text.len() <= MAX_CLIPBOARD_BYTES {
                        let h = hash_str(&text);
                        if h != last_remote_clip_hash {
                            last_remote_clip_hash = h;
                            let _ = tx.send(encode_packet(PKT_CLIPBOARD_TEXT, text.as_bytes()));
                        }
                    }
                }
            }
        }

        if last_ping.elapsed() >= Duration::from_secs(3) {
            let _ = tx.send(encode_packet(PKT_PING, &[]));
            last_ping = Instant::now();
        }

        match read_packet(&mut read_stream) {
            Ok((PKT_LEAVE, payload)) => {
                // Client cursor returned across edge -> restore Host cursor at matching Y!
                let y_ratio = if payload.len() >= 2 {
                    u16::from_be_bytes([payload[0], payload[1]])
                } else {
                    32768
                };
                let (vx, vy, vw, vh) = virtual_screen_rect();
                let edge = hook_state().edge.load(Ordering::Relaxed);
                let target_x = if edge == 0 { vx + 8 } else { vx + vw - 9 };
                let target_y = vy + (((y_ratio as f64) / 65535.0) * (vh as f64)).round() as i32;
                if let Ok(mut t) = hook_state().last_edge_push.lock() {
                    *t = Instant::now();
                }
                hook_state().remote_active.store(false, Ordering::SeqCst);
                unsafe {
                    SetCursorPos(target_x, target_y.clamp(vy, vy + vh - 1));
                }
            }
            Ok((PKT_CLIPBOARD_TEXT, payload)) => {
                if cfg.sync_clipboard {
                    if let Ok(text) = String::from_utf8(payload) {
                        last_remote_clip_hash = hash_str(&text);
                        if set_clipboard_text(&text) {
                            last_clip_seq = unsafe { GetClipboardSequenceNumber() };
                        }
                    }
                }
            }
            Ok((PKT_PONG, _)) => {}
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => {
                alive.store(false, Ordering::SeqCst);
                break;
            }
        }
    }

    alive.store(false, Ordering::SeqCst);
    drop(tx);
    if let Some(h) = writer_handle {
        let _ = h.join();
    }
}

// ---- Client TCP Listener & Input Injection Loop ----

fn client_network_loop(
    cfg: FlowConfig,
    my_gen: u64,
    generation: Arc<AtomicU64>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let Ok(listener) = TcpListener::bind(("0.0.0.0", cfg.port)) else {
        {
            let mut s = snapshot.lock().unwrap();
            s.status = format!("无法监听端口 {}（可能被占用）", cfg.port);
        }
        on_update();
        return;
    };
    let _ = listener.set_nonblocking(true);

    while generation.load(Ordering::SeqCst) == my_gen {
        match listener.accept() {
            Ok((mut stream, peer_addr)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

                // Verify Hello PIN
                let host_name = match read_packet(&mut stream) {
                    Ok((PKT_HELLO, payload)) => {
                        let text = String::from_utf8_lossy(&payload);
                        let mut parts = text.splitn(2, '|');
                        let pin = parts.next().unwrap_or("");
                        let hname = parts.next().unwrap_or("Host").to_string();
                        if pin != cfg.pin.trim() {
                            continue;
                        }
                        hname
                    }
                    _ => continue,
                };

                let my_name = local_hostname();
                if stream
                    .write_all(&encode_packet(PKT_HELLO_ACK, my_name.as_bytes()))
                    .is_err()
                {
                    continue;
                }

                run_client_session(
                    stream,
                    &cfg,
                    format!("{} ({})", host_name, peer_addr.ip()),
                    my_gen,
                    &generation,
                    &snapshot,
                    &on_update,
                );

                if generation.load(Ordering::SeqCst) == my_gen {
                    {
                        let mut s = snapshot.lock().unwrap();
                        s.connected = false;
                        s.remote_active = false;
                        s.peer_name.clear();
                        s.status = format!("受控端监听中 (端口 {}) · 等待主控端连接...", cfg.port);
                    }
                    on_update();
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(120));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

fn run_client_session(
    mut stream: TcpStream,
    cfg: &FlowConfig,
    host_label: String,
    my_gen: u64,
    generation: &Arc<AtomicU64>,
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    {
        let mut s = snapshot.lock().unwrap();
        s.connected = true;
        s.remote_active = false;
        s.peer_name = host_label.clone();
        s.status = format!("已连接主控端 {}", host_label);
    }
    on_update();

    let mut active = false;
    let mut host_edge = 1u8; // 0 = Host Left (so Client returns on Right), 1 = Host Right (Client returns on Left)
    let mut last_clip_seq = unsafe { GetClipboardSequenceNumber() };
    let mut last_remote_clip_hash = 0u64;

    while generation.load(Ordering::SeqCst) == my_gen {
        // Sync local Client clipboard back to Host
        if cfg.sync_clipboard {
            let seq = unsafe { GetClipboardSequenceNumber() };
            if seq != last_clip_seq {
                last_clip_seq = seq;
                if let Some(text) = get_clipboard_text() {
                    if !text.is_empty() && text.len() <= MAX_CLIPBOARD_BYTES {
                        let h = hash_str(&text);
                        if h != last_remote_clip_hash {
                            last_remote_clip_hash = h;
                            if stream
                                .write_all(&encode_packet(PKT_CLIPBOARD_TEXT, text.as_bytes()))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        }

        match read_packet(&mut stream) {
            Ok((PKT_ENTER, payload)) => {
                if payload.len() >= 3 {
                    host_edge = payload[0];
                    let y_ratio = u16::from_be_bytes([payload[1], payload[2]]);
                    let (vx, vy, vw, vh) = virtual_screen_rect();
                    // Enter from opposite edge of Host
                    let x = if host_edge == 1 { vx + 4 } else { vx + vw - 5 };
                    let y = vy + (((y_ratio as f64) / 65535.0) * (vh as f64)).round() as i32;
                    unsafe {
                        SetCursorPos(x, y.clamp(vy, vy + vh - 1));
                    }
                    active = true;
                    {
                        let mut s = snapshot.lock().unwrap();
                        s.remote_active = true;
                        s.status = format!("正由主控端 {} 控制中", host_label);
                    }
                    on_update();
                }
            }
            Ok((PKT_MOUSE_MOVE_REL, payload)) => {
                if payload.len() >= 4 && active {
                    let dx = i16::from_be_bytes([payload[0], payload[1]]) as i32;
                    let dy = i16::from_be_bytes([payload[2], payload[3]]) as i32;
                    let (vx, vy, vw, vh) = virtual_screen_rect();
                    let mut pt = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut pt);
                    }
                    let nx = pt.x + dx;
                    let ny = pt.y + dy;

                    // Check if user pushed back across the return edge
                    let leaving = if host_edge == 1 {
                        nx < vx && dx < 0
                    } else {
                        nx >= vx + vw && dx > 0
                    };
                    if leaving {
                        active = false;
                        let y_ratio = (((ny - vy).clamp(0, vh) as f64) / (vh as f64) * 65535.0)
                            .round()
                            .clamp(0.0, 65535.0) as u16;
                        if stream
                            .write_all(&encode_packet(PKT_LEAVE, &y_ratio.to_be_bytes()))
                            .is_err()
                        {
                            break;
                        }
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.remote_active = false;
                            s.status = format!("已连接主控端 {}", host_label);
                        }
                        on_update();
                    } else {
                        inject_mouse_move(dx, dy);
                    }
                }
            }
            Ok((PKT_MOUSE_BUTTON, payload)) => {
                if payload.len() >= 2 && active {
                    inject_mouse_button(payload[0], payload[1] != 0);
                }
            }
            Ok((PKT_MOUSE_WHEEL, payload)) => {
                if payload.len() >= 3 && active {
                    let delta = i16::from_be_bytes([payload[0], payload[1]]);
                    inject_mouse_wheel(delta, payload[2] != 0);
                }
            }
            Ok((PKT_KEY_EVENT, payload)) => {
                if payload.len() >= 5 && active {
                    let vk = u16::from_be_bytes([payload[0], payload[1]]);
                    let scan = u16::from_be_bytes([payload[2], payload[3]]);
                    let flags = payload[4];
                    inject_key(vk, scan, (flags & 0x01) != 0, (flags & 0x02) != 0);
                }
            }
            Ok((PKT_CLIPBOARD_TEXT, payload)) => {
                if cfg.sync_clipboard {
                    if let Ok(text) = String::from_utf8(payload) {
                        last_remote_clip_hash = hash_str(&text);
                        if set_clipboard_text(&text) {
                            last_clip_seq = unsafe { GetClipboardSequenceNumber() };
                        }
                    }
                }
            }
            Ok((PKT_PING, _)) => {
                if stream.write_all(&encode_packet(PKT_PONG, &[])).is_err() {
                    break;
                }
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
}

// ---- Win32 SendInput Injectors (Client side) ----

fn inject_mouse_move(dx: i32, dy: i32) {
    unsafe {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}

fn inject_mouse_button(btn: u8, down: bool) {
    let (flags, data) = match (btn, down) {
        (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (0, false) => (MOUSEEVENTF_LEFTUP, 0),
        (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (3, true) => (MOUSEEVENTF_XDOWN, 1),
        (3, false) => (MOUSEEVENTF_XUP, 1),
        (4, true) => (MOUSEEVENTF_XDOWN, 2),
        (4, false) => (MOUSEEVENTF_XUP, 2),
        _ => return,
    };
    unsafe {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}

fn inject_mouse_wheel(delta: i16, horizontal: bool) {
    unsafe {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: (delta as i32) as u32,
                    dwFlags: if horizontal {
                        MOUSEEVENTF_HWHEEL
                    } else {
                        MOUSEEVENTF_WHEEL
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}

fn inject_key(vk: u16, scan: u16, key_up: bool, extended: bool) {
    let mut flags = 0u32;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    unsafe {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, size_of::<INPUT>() as i32);
    }
}
