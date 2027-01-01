//! G-Flow: Ultra-lightweight native Windows LAN software KVM (mouse/keyboard sharing,
//! 3-channel LAN auto-discovery, DHCP IP auto-recovery, and text clipboard sync)
//! with 0% CPU overhead when disabled.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::mem::size_of;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRTABLE};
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
    MOUSEEVENTF_XUP, MOUSEINPUT, VK_BACK, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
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

use crate::config::{AppConfig, FlowConfig, FlowEdge, FlowRole};

const DISCOVERY_PORT: u16 = 24801;
const CF_UNICODETEXT: u32 = 13;
const LLMHF_INJECTED: u32 = 0x0000_0001;
const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

// Binary wire packet kinds
const PKT_HELLO: u8 = 0x01;
const PKT_HELLO_ACK: u8 = 0x02;
const PKT_PROBE: u8 = 0x03;
const PKT_ENTER: u8 = 0x10;
const PKT_LEAVE: u8 = 0x11;
const PKT_MOUSE_MOVE_REL: u8 = 0x20;
const PKT_MOUSE_BUTTON: u8 = 0x21;
const PKT_MOUSE_WHEEL: u8 = 0x22;
const PKT_KEY_EVENT: u8 = 0x23;
const PKT_CLIPBOARD_TEXT: u8 = 0x30;
const PKT_PING: u8 = 0x40;
const PKT_PONG: u8 = 0x41;

enum FlowCmd {
    ApplyConfig(FlowConfig),
    TriggerScan,
}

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
    pub scanning: bool,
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
            scanning: false,
            peer_name: String::new(),
            status: "未启用".into(),
            local_ip: detect_local_lan_ip(),
            discovered_peers: Vec::new(),
        }
    }
}

pub struct FlowHandle {
    pub snapshot: Arc<Mutex<FlowSnapshot>>,
    cmd_tx: Sender<FlowCmd>,
    updated_peer: Arc<Mutex<Option<(String, String)>>>,
}

impl FlowHandle {
    pub fn apply_config(&self, cfg: FlowConfig) {
        let _ = self.cmd_tx.send(FlowCmd::ApplyConfig(cfg));
    }

    pub fn trigger_scan(&self) {
        let _ = self.cmd_tx.send(FlowCmd::TriggerScan);
    }

    /// Consume any newly resolved/recovered `(peer_ip, peer_name)` persisted by background workers.
    pub fn take_updated_peer(&self) -> Option<(String, String)> {
        self.updated_peer.lock().ok().and_then(|mut g| g.take())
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
    hook_handle: Mutex<Option<JoinHandle<()>>>,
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
        hook_handle: Mutex::new(None),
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

fn is_fake_or_local_ip(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // 0.0.0.0, loopback 127.x, link-local 169.254.x, Clash Fake-IP / TUN 198.18.0.0/15
    ip.is_unspecified()
        || ip.is_loopback()
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || ip.is_multicast()
        || ip.is_broadcast()
}

fn is_private_lan_ip(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    (o[0] == 192 && o[1] == 168)
        || o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
}

/// Enumerate real LAN IPv4 addresses and subnet masks via Win32 GetIpAddrTable,
/// filtering out loopback, APIPA, and proxy TUN/Fake-IP adapters (198.18.0.0/15).
fn enumerate_lan_ipv4() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut out = Vec::new();
    unsafe {
        let mut size = 0u32;
        let rc = GetIpAddrTable(null_mut(), &mut size, 0);
        if (rc != ERROR_INSUFFICIENT_BUFFER && rc != 0) || size == 0 {
            return out;
        }
        let mut buf = vec![0u8; size as usize];
        if GetIpAddrTable(buf.as_mut_ptr() as *mut MIB_IPADDRTABLE, &mut size, 0) != 0 {
            return out;
        }
        let tbl = buf.as_ptr() as *const MIB_IPADDRTABLE;
        let count = (*tbl).dwNumEntries as usize;
        let base = (*tbl).table.as_ptr();
        for i in 0..count {
            let row = *base.add(i);
            let ip = Ipv4Addr::from(row.dwAddr.to_ne_bytes());
            let mask = Ipv4Addr::from(row.dwMask.to_ne_bytes());
            if !is_fake_or_local_ip(ip) {
                out.push((ip, mask));
            }
        }
    }
    // Prefer RFC1918 LAN addresses first (192.168/16, 10/8, 172.16/12)
    out.sort_by_key(|(ip, _)| {
        let o = ip.octets();
        if o[0] == 192 && o[1] == 168 {
            0u8
        } else if o[0] == 10 {
            1u8
        } else if o[0] == 172 && (16..=31).contains(&o[1]) {
            2u8
        } else {
            3u8
        }
    });
    out
}

fn subnet_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    let ip_u = u32::from(ip);
    let mask_u = u32::from(mask);
    if mask_u == 0 || mask_u == u32::MAX {
        return Ipv4Addr::BROADCAST;
    }
    Ipv4Addr::from((ip_u & mask_u) | !mask_u)
}

fn detect_local_lan_ip() -> String {
    let addrs = enumerate_lan_ipv4();
    if let Some((ip, _)) = addrs.iter().find(|(ip, _)| is_private_lan_ip(*ip)) {
        return ip.to_string();
    }
    if let Some((ip, _)) = addrs.first() {
        return ip.to_string();
    }
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.168.1.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let std::net::IpAddr::V4(v4) = addr.ip() {
                    if !is_fake_or_local_ip(v4) {
                        return v4.to_string();
                    }
                }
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

fn bind_udp_retry(port: u16) -> Option<UdpSocket> {
    for _ in 0..10 {
        if let Ok(sock) = UdpSocket::bind(("0.0.0.0", port)) {
            return Some(sock);
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

fn bind_tcp_retry(port: u16) -> Option<TcpListener> {
    for _ in 0..10 {
        if let Ok(listener) = TcpListener::bind(("0.0.0.0", port)) {
            return Some(listener);
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

fn upsert_discovered_peer(
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    name: String,
    ip: String,
    port: u16,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let mut changed = false;
    {
        let mut s = snapshot.lock().unwrap();
        if let Some(p) = s
            .discovered_peers
            .iter_mut()
            .find(|p| p.ip == ip && p.port == port)
        {
            if p.name != name {
                p.name = name;
                changed = true;
            }
            p.last_seen = Instant::now();
        } else {
            // If the same machine switched DHCP IP, replace its stale entry cleanly
            if !name.is_empty() {
                s.discovered_peers
                    .retain(|p| !p.name.eq_ignore_ascii_case(&name));
            }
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

fn parse_client_beacon(text: &str) -> Option<(String, u16)> {
    let parts: Vec<&str> = text.trim().split('|').collect();
    if parts.len() == 3 && parts[0] == "GLITE_FLOW_CLIENT" {
        let name = parts[1].trim().to_string();
        let port = parts[2].trim().parse::<u16>().unwrap_or(24800);
        return Some((name, port));
    }
    None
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
    let updated_peer = Arc::new(Mutex::new(None));
    let (cmd_tx, cmd_rx) = mpsc::channel::<FlowCmd>();

    let snap_bg = Arc::clone(&snapshot);
    let peer_bg = Arc::clone(&updated_peer);
    thread::Builder::new()
        .name("g-flow-supervisor".into())
        .spawn(move || supervisor_loop(initial_config, cmd_rx, snap_bg, peer_bg, on_update))
        .expect("failed to spawn g-flow supervisor");

    FlowHandle {
        snapshot,
        cmd_tx,
        updated_peer,
    }
}

fn supervisor_loop(
    mut current_cfg: FlowConfig,
    cmd_rx: Receiver<FlowCmd>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    updated_peer: Arc<Mutex<Option<(String, String)>>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let generation = Arc::new(AtomicU64::new(1));
    let scan_flag = Arc::new(AtomicBool::new(false));
    spawn_role_workers(
        &current_cfg,
        &generation,
        &scan_flag,
        &snapshot,
        &updated_peer,
        &on_update,
    );

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            FlowCmd::TriggerScan => {
                if current_cfg.role == FlowRole::Host {
                    scan_flag.store(true, Ordering::SeqCst);
                }
            }
            FlowCmd::ApplyConfig(new_cfg) => {
                let old_role = current_cfg.role;
                if new_cfg == current_cfg {
                    continue;
                }
                current_cfg = new_cfg;
                // Bump generation so all previous role workers exit cleanly
                generation.fetch_add(1, Ordering::SeqCst);
                scan_flag.store(false, Ordering::SeqCst);

                if current_cfg.role == FlowRole::Host {
                    // Keep the hook thread alive when staying on Host to avoid unload/reload races;
                    // just clear active state and update edge atomically.
                    let hs = hook_state();
                    hs.connected.store(false, Ordering::SeqCst);
                    hs.remote_active.store(false, Ordering::SeqCst);
                    if let Ok(mut g) = hs.out_tx.lock() {
                        *g = None;
                    }
                    hs.edge.store(
                        if current_cfg.edge == FlowEdge::Left { 0 } else { 1 },
                        Ordering::SeqCst,
                    );
                    if old_role != FlowRole::Host {
                        start_host_hook();
                    }
                } else {
                    stop_host_hook();
                }

                spawn_role_workers(
                    &current_cfg,
                    &generation,
                    &scan_flag,
                    &snapshot,
                    &updated_peer,
                    &on_update,
                );
            }
        }
    }
    generation.fetch_add(1, Ordering::SeqCst);
    stop_host_hook();
}

fn spawn_role_workers(
    cfg: &FlowConfig,
    generation: &Arc<AtomicU64>,
    scan_flag: &Arc<AtomicBool>,
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    updated_peer: &Arc<Mutex<Option<(String, String)>>>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    let gen = generation.load(Ordering::SeqCst);
    let local_ip = detect_local_lan_ip();
    {
        let mut s = snapshot.lock().unwrap();
        s.role = cfg.role;
        s.connected = false;
        s.remote_active = false;
        s.scanning = false;
        s.peer_name.clear();
        s.local_ip = local_ip;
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

            // 1. UDP Discovery listener (passive broadcasts on 24801)
            let gen_disc = Arc::clone(generation);
            let snap_disc = Arc::clone(snapshot);
            let upd_disc = Arc::clone(on_update);
            thread::Builder::new()
                .name("g-flow-host-discovery".into())
                .spawn(move || host_discovery_loop(gen, gen_disc, snap_disc, upd_disc))
                .ok();

            // 2. TCP connector + active discovery & DHCP auto-recovery loop
            let cfg_c = cfg.clone();
            let gen_c = Arc::clone(generation);
            let scan_c = Arc::clone(scan_flag);
            let snap_c = Arc::clone(snapshot);
            let peer_c = Arc::clone(updated_peer);
            let upd_c = Arc::clone(on_update);
            thread::Builder::new()
                .name("g-flow-host-net".into())
                .spawn(move || {
                    host_network_loop(cfg_c, gen, gen_c, scan_c, snap_c, peer_c, upd_c)
                })
                .ok();
        }
        FlowRole::Client => {
            // 1. UDP beacon broadcaster + active DISCOVER responder on 24801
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

// ---- 3-Channel LAN Auto-Discovery ----

/// Client side:
/// - Channel A: directed subnet broadcast + global broadcast from every real LAN NIC every 2s.
/// - Channel B: listen on UDP 24801 for `GLITE_FLOW_DISCOVER` and unicast reply to sender.
fn client_beacon_loop(tcp_port: u16, my_gen: u64, generation: Arc<AtomicU64>) {
    let host = local_hostname();
    let msg = format!("GLITE_FLOW_CLIENT|{}|{}", host, tcp_port);

    // Channel B responder thread (unicast reply penetrates Host inbound broadcast filters)
    let gen_resp = Arc::clone(&generation);
    let reply_msg = msg.clone();
    thread::Builder::new()
        .name("g-flow-client-responder".into())
        .spawn(move || {
            let Some(sock) = bind_udp_retry(DISCOVERY_PORT) else {
                return;
            };
            let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
            let mut buf = [0u8; 256];
            while gen_resp.load(Ordering::SeqCst) == my_gen {
                if let Ok((n, src)) = sock.recv_from(&mut buf) {
                    if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                        if text.trim() == "GLITE_FLOW_DISCOVER" {
                            let _ = sock.send_to(reply_msg.as_bytes(), src);
                        }
                    }
                }
            }
        })
        .ok();

    while generation.load(Ordering::SeqCst) == my_gen {
        let lan_nics = enumerate_lan_ipv4();
        let mut sent_any = false;
        for (ip, mask) in &lan_nics {
            let bcast = subnet_broadcast(*ip, *mask);
            if let Ok(sock) = UdpSocket::bind((*ip, 0)) {
                let _ = sock.set_broadcast(true);
                let _ = sock.send_to(msg.as_bytes(), (bcast, DISCOVERY_PORT));
                let _ = sock.send_to(msg.as_bytes(), (Ipv4Addr::BROADCAST, DISCOVERY_PORT));
                sent_any = true;
            }
        }
        if !sent_any {
            if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
                let _ = sock.set_broadcast(true);
                let _ = sock.send_to(msg.as_bytes(), (Ipv4Addr::BROADCAST, DISCOVERY_PORT));
            }
        }
        for _ in 0..20 {
            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Host passive listener for UDP 24801 broadcasts from Clients.
fn host_discovery_loop(
    my_gen: u64,
    generation: Arc<AtomicU64>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let Some(sock) = bind_udp_retry(DISCOVERY_PORT) else {
        return;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    let mut buf = [0u8; 256];

    while generation.load(Ordering::SeqCst) == my_gen {
        let my_ips: HashSet<String> = enumerate_lan_ipv4()
            .into_iter()
            .map(|(ip, _)| ip.to_string())
            .collect();

        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                if let Some((name, port)) = parse_client_beacon(text) {
                    let ip = src.ip().to_string();
                    if my_ips.contains(&ip) || ip == "127.0.0.1" {
                        continue;
                    }
                    upsert_discovered_peer(&snapshot, name, ip, port, &on_update);
                }
            }
        }

        // Expire peers unseen for > 20s
        let mut pruned = false;
        {
            let mut s = snapshot.lock().unwrap();
            let before = s.discovered_peers.len();
            s.discovered_peers
                .retain(|p| p.last_seen.elapsed() < Duration::from_secs(20));
            if s.discovered_peers.len() != before {
                pruned = true;
            }
        }
        if pruned {
            on_update();
        }
    }
}

/// Host active probe (Channel B: UDP unicast reply + Channel C: parallel /24 TCP probe fallback).
fn run_active_lan_discovery(
    port: u16,
    pin: &str,
    my_gen: u64,
    generation: &Arc<AtomicU64>,
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) {
    if generation.load(Ordering::SeqCst) != my_gen {
        return;
    }
    {
        let mut s = snapshot.lock().unwrap();
        s.scanning = true;
    }
    on_update();

    let lan_nics = enumerate_lan_ipv4();
    let my_ips: HashSet<Ipv4Addr> = lan_nics.iter().map(|(ip, _)| *ip).collect();

    // Channel B: send UDP GLITE_FLOW_DISCOVER from an ephemeral port and read unicast replies
    for (ip, mask) in &lan_nics {
        if generation.load(Ordering::SeqCst) != my_gen {
            break;
        }
        let bcast = subnet_broadcast(*ip, *mask);
        if let Ok(sock) = UdpSocket::bind((*ip, 0)) {
            let _ = sock.set_broadcast(true);
            let _ = sock.set_read_timeout(Some(Duration::from_millis(120)));
            let _ = sock.send_to(b"GLITE_FLOW_DISCOVER", (bcast, DISCOVERY_PORT));
            let _ = sock.send_to(b"GLITE_FLOW_DISCOVER", (Ipv4Addr::BROADCAST, DISCOVERY_PORT));

            let deadline = Instant::now() + Duration::from_millis(320);
            let mut buf = [0u8; 256];
            while Instant::now() < deadline && generation.load(Ordering::SeqCst) == my_gen {
                if let Ok((n, src)) = sock.recv_from(&mut buf) {
                    if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                        if let Some((name, p)) = parse_client_beacon(text) {
                            let peer_ip = src.ip().to_string();
                            if !my_ips.contains(&match src.ip() {
                                std::net::IpAddr::V4(v4) => v4,
                                _ => Ipv4Addr::LOCALHOST,
                            }) && peer_ip != "127.0.0.1"
                            {
                                upsert_discovered_peer(snapshot, name, peer_ip, p, on_update);
                            }
                        }
                    }
                }
            }
        }
    }

    // Channel C: parallel /24 TCP probe across real RFC1918 LAN subnets (bypasses UDP broadcast blocks!)
    let mut targets: Vec<Ipv4Addr> = Vec::new();
    let mut seen_prefixes: HashSet<[u8; 3]> = HashSet::new();
    for (ip, _mask) in &lan_nics {
        if !is_private_lan_ip(*ip) {
            continue;
        }
        let o = ip.octets();
        let prefix = [o[0], o[1], o[2]];
        if !seen_prefixes.insert(prefix) {
            continue;
        }
        for host in 1u8..=254u8 {
            let cand = Ipv4Addr::new(o[0], o[1], o[2], host);
            if !my_ips.contains(&cand) {
                targets.push(cand);
            }
        }
    }

    if !targets.is_empty() && generation.load(Ordering::SeqCst) == my_gen {
        let queue = Arc::new(Mutex::new(targets));
        let workers = 32usize;
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let q = Arc::clone(&queue);
            let gen_w = Arc::clone(generation);
            let snap_w = Arc::clone(snapshot);
            let upd_w = Arc::clone(on_update);
            let pin_s = pin.trim().to_string();
            handles.push(thread::spawn(move || {
                while gen_w.load(Ordering::SeqCst) == my_gen {
                    let next_ip = q.lock().ok().and_then(|mut v| v.pop());
                    let Some(ip) = next_ip else {
                        break;
                    };
                    if let Some(name) = probe_client_tcp(ip, port, &pin_s) {
                        upsert_discovered_peer(&snap_w, name, ip.to_string(), port, &upd_w);
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.join();
        }
    }

    if generation.load(Ordering::SeqCst) == my_gen {
        let mut s = snapshot.lock().unwrap();
        s.scanning = false;
    }
    on_update();
}

/// Probe one IP:port via TCP to confirm it's a G-Lite Flow Client and read its hostname.
fn probe_client_tcp(ip: Ipv4Addr, port: u16, pin: &str) -> Option<String> {
    let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(180)).ok()?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));

    let payload = format!("{}|{}", pin, local_hostname());
    stream.write_all(&encode_packet(PKT_PROBE, payload.as_bytes())).ok()?;
    match read_packet(&mut stream) {
        Ok((PKT_HELLO_ACK, resp)) => {
            let name = String::from_utf8_lossy(&resp).trim().to_string();
            if name.is_empty() {
                Some("G-Lite Client".into())
            } else {
                Some(name)
            }
        }
        _ => None,
    }
}

/// Resolve a hostname (supports bare NetBIOS/OpenWrt name and `.local` mDNS) to an IPv4 string.
fn resolve_peer_host(target: &str, port: u16) -> Option<String> {
    let t = target.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(ip) = t.parse::<Ipv4Addr>() {
        return Some(ip.to_string());
    }
    let candidates = if t.contains('.') {
        vec![t.to_string()]
    } else {
        vec![t.to_string(), format!("{}.local", t)]
    };
    for cand in candidates {
        if let Ok(addrs) = (cand.as_str(), port).to_socket_addrs() {
            for a in addrs {
                if let std::net::IpAddr::V4(v4) = a.ip() {
                    if !is_fake_or_local_ip(v4) {
                        return Some(v4.to_string());
                    }
                }
            }
        }
    }
    None
}

// ---- Host Low-Level Hooks ----

fn start_host_hook() {
    let hs = hook_state();
    // If an old hook thread is still alive, wait only if it was signaled to quit; otherwise reuse it.
    if hs.hook_thread_id.load(Ordering::SeqCst) != 0 {
        return;
    }
    let handle = thread::Builder::new()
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
    if let Ok(mut g) = hs.hook_handle.lock() {
        *g = handle;
    }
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
    // Wait for the hook thread to fully unhook & clear hook_thread_id before returning!
    let handle = hs.hook_handle.lock().ok().and_then(|mut g| g.take());
    if let Some(h) = handle {
        let _ = h.join();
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
                // Failsafe emergency return to Host: Ctrl + Alt + Backspace
                // (avoids conflict with Argus's Ctrl + Alt + Esc)
                if !is_up && kb.vkCode == VK_BACK as u32 {
                    let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                    let alt = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
                    if ctrl && alt {
                        send_hook_pkt(encode_packet(PKT_LEAVE, &[]));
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

// ---- Host TCP Connector, Auto-Recovery & Session Loop ----

fn persist_recovered_peer(
    new_ip: &str,
    new_name: &str,
    updated_peer: &Arc<Mutex<Option<(String, String)>>>,
) {
    let mut cfg = AppConfig::load();
    let changed = cfg.flow.peer_ip != new_ip || (!new_name.is_empty() && cfg.flow.peer_name != new_name);
    if changed {
        cfg.flow.peer_ip = new_ip.to_string();
        if !new_name.is_empty() {
            cfg.flow.peer_name = new_name.to_string();
        }
        cfg.save();
    }
    if let Ok(mut g) = updated_peer.lock() {
        *g = Some((new_ip.to_string(), new_name.to_string()));
    }
}

fn find_peer_in_discovered(
    snapshot: &Arc<Mutex<FlowSnapshot>>,
    saved_name: &str,
    port: u16,
) -> Option<(String, String)> {
    let s = snapshot.lock().ok()?;
    if !saved_name.trim().is_empty() {
        if let Some(p) = s
            .discovered_peers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(saved_name.trim()) && p.port == port)
        {
            return Some((p.ip.clone(), p.name.clone()));
        }
    } else if s.discovered_peers.len() == 1 && s.discovered_peers[0].port == port {
        let p = &s.discovered_peers[0];
        return Some((p.ip.clone(), p.name.clone()));
    }
    None
}

fn host_network_loop(
    cfg: FlowConfig,
    my_gen: u64,
    generation: Arc<AtomicU64>,
    scan_flag: Arc<AtomicBool>,
    snapshot: Arc<Mutex<FlowSnapshot>>,
    updated_peer: Arc<Mutex<Option<(String, String)>>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) {
    let mut active_target = cfg.peer_ip.trim().to_string();
    let mut saved_peer_name = cfg.peer_name.trim().to_string();
    let mut consecutive_fails = 0u32;
    let mut did_initial_scan = false;

    while generation.load(Ordering::SeqCst) == my_gen {
        // Explicit scan request from UI or initial discovery when target IP is blank
        let want_scan = scan_flag.swap(false, Ordering::SeqCst)
            || (!did_initial_scan && active_target.is_empty());
        if want_scan {
            did_initial_scan = true;
            run_active_lan_discovery(cfg.port, &cfg.pin, my_gen, &generation, &snapshot, &on_update);
            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            if active_target.is_empty() {
                if let Some((ip, name)) = find_peer_in_discovered(&snapshot, &saved_peer_name, cfg.port) {
                    active_target = ip;
                    saved_peer_name = name;
                }
            }
        }

        if active_target.is_empty() {
            // Wait up to 4s while watching for UDP discovery or manual scan trigger
            for _ in 0..20 {
                if generation.load(Ordering::SeqCst) != my_gen {
                    return;
                }
                if scan_flag.load(Ordering::SeqCst) {
                    break;
                }
                if !saved_peer_name.is_empty() {
                    if let Some((ip, _)) =
                        find_peer_in_discovered(&snapshot, &saved_peer_name, cfg.port)
                    {
                        active_target = ip;
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(200));
            }
            continue;
        }

        let resolved_ip = resolve_peer_host(&active_target, cfg.port);
        let Some(connect_ip) = resolved_ip else {
            consecutive_fails = consecutive_fails.saturating_add(1);
            {
                let mut s = snapshot.lock().unwrap();
                s.status = format!("无法解析目标地址: {}", active_target);
            }
            on_update();
            thread::sleep(Duration::from_secs(3));
            continue;
        };

        let addr_str = format!("{}:{}", connect_ip, cfg.port);
        let Ok(addr) = addr_str.parse::<SocketAddr>() else {
            thread::sleep(Duration::from_secs(2));
            continue;
        };

        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

            // Handshake: send PIN + Hostname
            let hello = format!("{}|{}", cfg.pin.trim(), local_hostname());
            if stream
                .write_all(&encode_packet(PKT_HELLO, hello.as_bytes()))
                .is_err()
            {
                consecutive_fails = consecutive_fails.saturating_add(1);
                thread::sleep(Duration::from_secs(1));
                continue;
            }

            let peer_name = match read_packet(&mut stream) {
                Ok((PKT_HELLO_ACK, payload)) => {
                    String::from_utf8_lossy(&payload).trim().to_string()
                }
                _ => {
                    if generation.load(Ordering::SeqCst) == my_gen {
                        let mut s = snapshot.lock().unwrap();
                        s.status = "握手失败（请检查两台电脑的配对口令是否一致）".into();
                        drop(s);
                        on_update();
                    }
                    consecutive_fails = consecutive_fails.saturating_add(1);
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
            };

            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }

            consecutive_fails = 0;
            // Remember peer hostname + live IP so future DHCP IP changes auto-recover seamlessly
            if !peer_name.is_empty() && peer_name != "G-Lite Client" {
                saved_peer_name = peer_name.clone();
            }
            active_target = connect_ip.clone();
            persist_recovered_peer(&connect_ip, &saved_peer_name, &updated_peer);

            run_host_session(
                stream,
                &cfg,
                peer_name,
                my_gen,
                &generation,
                &snapshot,
                &on_update,
            );
        } else {
            consecutive_fails = consecutive_fails.saturating_add(1);
        }

        // CRITICAL: Never let an outdated generation clobber the new generation's hook state!
        if generation.load(Ordering::SeqCst) != my_gen {
            return;
        }

        hook_state().connected.store(false, Ordering::SeqCst);
        hook_state().remote_active.store(false, Ordering::SeqCst);
        if let Ok(mut g) = hook_state().out_tx.lock() {
            *g = None;
        }

        // After 2 failed attempts to the old IP, automatically search for DHCP-changed IP!
        let mut recovered = false;
        if consecutive_fails >= 2 {
            // 1. Check already-received UDP discovery beacons
            if let Some((new_ip, new_name)) =
                find_peer_in_discovered(&snapshot, &saved_peer_name, cfg.port)
            {
                if new_ip != connect_ip {
                    active_target = new_ip.clone();
                    if !new_name.is_empty() {
                        saved_peer_name = new_name.clone();
                    }
                    persist_recovered_peer(&new_ip, &saved_peer_name, &updated_peer);
                    consecutive_fails = 0;
                    recovered = true;
                }
            }

            // 2. Try DNS / LLMNR / mDNS resolution by saved computer name
            if !recovered && !saved_peer_name.is_empty() {
                if let Some(new_ip) = resolve_peer_host(&saved_peer_name, cfg.port) {
                    if new_ip != connect_ip {
                        active_target = new_ip.clone();
                        persist_recovered_peer(&new_ip, &saved_peer_name, &updated_peer);
                        consecutive_fails = 0;
                        recovered = true;
                    }
                }
            }

            // 3. Run active UDP + /24 parallel TCP scan every 3 failures (stops hammering stale IP!)
            if !recovered && (consecutive_fails == 2 || consecutive_fails % 3 == 0) {
                {
                    let mut s = snapshot.lock().unwrap();
                    s.connected = false;
                    s.remote_active = false;
                    s.peer_name.clear();
                    s.status = if !saved_peer_name.is_empty() {
                        format!("{} 失联，正在局域网自动查找新 IP...", saved_peer_name)
                    } else {
                        "连接失败，正在扫描局域网受控端...".into()
                    };
                }
                on_update();

                run_active_lan_discovery(
                    cfg.port,
                    &cfg.pin,
                    my_gen,
                    &generation,
                    &snapshot,
                    &on_update,
                );
                if generation.load(Ordering::SeqCst) != my_gen {
                    return;
                }

                if let Some((new_ip, new_name)) =
                    find_peer_in_discovered(&snapshot, &saved_peer_name, cfg.port)
                {
                    if new_ip != connect_ip {
                        active_target = new_ip.clone();
                        if !new_name.is_empty() {
                            saved_peer_name = new_name.clone();
                        }
                        persist_recovered_peer(&new_ip, &saved_peer_name, &updated_peer);
                        consecutive_fails = 0;
                        recovered = true;
                    }
                }
            }
        }

        if recovered {
            let mut s = snapshot.lock().unwrap();
            s.status = format!("检测到 {} 新地址 {}，正在自动重连...", saved_peer_name, active_target);
            drop(s);
            on_update();
            continue;
        }

        let backoff_secs = match consecutive_fails {
            0..=1 => 2u64,
            2 => 5,
            3 => 10,
            _ => 15,
        };
        {
            let mut s = snapshot.lock().unwrap();
            s.connected = false;
            s.remote_active = false;
            s.peer_name.clear();
            s.status = if consecutive_fails >= 2 {
                format!(
                    "未连上 {}:{}（{}s 后自动重寻{}）",
                    connect_ip,
                    cfg.port,
                    backoff_secs,
                    if saved_peer_name.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", saved_peer_name)
                    }
                )
            } else {
                format!("等待连接 {}:{}...", connect_ip, cfg.port)
            };
        }
        on_update();

        // Interruptible backoff: wake early if manual scan clicked or UDP beacon arrives
        for _ in 0..(backoff_secs * 5) {
            if generation.load(Ordering::SeqCst) != my_gen {
                return;
            }
            if scan_flag.load(Ordering::SeqCst) {
                break;
            }
            if !saved_peer_name.is_empty() {
                if let Some((ip, _)) = find_peer_in_discovered(&snapshot, &saved_peer_name, cfg.port)
                {
                    if ip != connect_ip {
                        active_target = ip;
                        consecutive_fails = 0;
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(200));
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
        let cur_active = hook_state().remote_active.load(Ordering::Relaxed);
        if cur_active != last_remote_active {
            last_remote_active = cur_active;
            {
                let mut s = snapshot.lock().unwrap();
                s.remote_active = cur_active;
                s.status = if cur_active {
                    format!("正在控制 {}（移回边缘或 Ctrl+Alt+Backspace 返回）", peer_name)
                } else {
                    format!("已连接受控端 {}（鼠标触碰边缘即可跨屏）", peer_name)
                };
            }
            on_update();
        }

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
    let Some(listener) = bind_tcp_retry(cfg.port) else {
        if generation.load(Ordering::SeqCst) == my_gen {
            let mut s = snapshot.lock().unwrap();
            s.status = format!("无法监听端口 {}（可能被占用）", cfg.port);
            drop(s);
            on_update();
        }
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

                // Support both lightweight PKT_PROBE (discovery) and PKT_HELLO (session)
                let (kind, host_name) = match read_packet(&mut stream) {
                    Ok((k @ (PKT_HELLO | PKT_PROBE), payload)) => {
                        let text = String::from_utf8_lossy(&payload);
                        let mut parts = text.splitn(2, '|');
                        let pin = parts.next().unwrap_or("");
                        let hname = parts.next().unwrap_or("Host").to_string();
                        if pin != cfg.pin.trim() {
                            continue;
                        }
                        (k, hname)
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

                // Pure discovery probe -> reply with hostname and return immediately
                if kind == PKT_PROBE {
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
    let mut host_edge = 1u8;
    let mut last_clip_seq = unsafe { GetClipboardSequenceNumber() };
    let mut last_remote_clip_hash = 0u64;

    while generation.load(Ordering::SeqCst) == my_gen {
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
            Ok((PKT_LEAVE, _)) => {
                // Host forcibly recalled control (e.g. Ctrl+Alt+Backspace) -> release stuck modifiers
                active = false;
                release_all_modifiers();
                {
                    let mut s = snapshot.lock().unwrap();
                    s.remote_active = false;
                    s.status = format!("已连接主控端 {}", host_label);
                }
                on_update();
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

fn release_all_modifiers() {
    for &vk in &[
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LWIN,
        VK_RWIN,
    ] {
        inject_key(vk, 0, true, matches!(vk, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN));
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
