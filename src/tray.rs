//! Pure-Rust Windows native system tray icon with dynamic battery icon,
//! reliable Win32 show/restore from hidden state, and guaranteed clean exit.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use eframe::egui;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, GWL_EXSTYLE, HICON, ICONINFO, MF_SEPARATOR,
    MF_STRING, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

pub const MAIN_WINDOW_TITLE: &str = concat!("G-Lite v", env!("CARGO_PKG_VERSION"));

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;
const WM_TRAY_QUIT: u32 = WM_APP + 3;

const MENU_SHOW: usize = 1001;
const MENU_REFRESH: usize = 1002;
const MENU_QUIT: usize = 1003;

static FORCE_QUIT: AtomicBool = AtomicBool::new(false);
static HIDDEN_TO_TRAY: AtomicBool = AtomicBool::new(false);
static NEEDS_CENTER_ON_FIRST_SHOW: AtomicBool = AtomicBool::new(false);
static DWM_APPLIED: AtomicBool = AtomicBool::new(false);

pub fn is_force_quit() -> bool {
    FORCE_QUIT.load(Ordering::SeqCst)
}

pub fn set_force_quit() {
    FORCE_QUIT.store(true, Ordering::SeqCst);
}

#[derive(Debug, Clone, Copy)]
pub enum TrayEvent {
    ShowWindow,
    RefreshDevices,
    Quit,
}

#[derive(Debug, Clone)]
struct TrayVisual {
    tooltip: String,
    min_battery: Option<u8>,
    any_charging: bool,
}

struct SharedTray {
    tray_hwnd: isize,
    main_hwnd: isize,
    saved_pos: Option<(i32, i32)>,
    egui_ctx: Option<egui::Context>,
    visual: TrayVisual,
    tx: Sender<TrayEvent>,
}

static TRAY_STATE: OnceLock<Arc<Mutex<SharedTray>>> = OnceLock::new();

#[derive(Clone, Copy)]
pub struct TrayHandle;

impl TrayHandle {
    /// Attach the egui context so the tray thread can wake up eframe directly.
    pub fn attach_egui(&self, ctx: egui::Context) {
        if let Some(shared) = TRAY_STATE.get() {
            let mut g = shared.lock().unwrap();
            g.egui_ctx = Some(ctx);
            if g.main_hwnd == 0 {
                g.main_hwnd = find_main_hwnd();
                if g.main_hwnd != 0 {
                    unsafe {
                        apply_win11_fluent_frame(g.main_hwnd as HWND);
                    }
                    DWM_APPLIED.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    /// Cache the main eframe window HWND (safe to call repeatedly).
    pub fn ensure_main_hwnd(&self) {
        if let Some(shared) = TRAY_STATE.get() {
            let mut g = shared.lock().unwrap();
            if g.main_hwnd == 0 || unsafe { IsWindow(g.main_hwnd as HWND) == 0 } {
                g.main_hwnd = find_main_hwnd();
                DWM_APPLIED.store(false, Ordering::SeqCst);
            }
            if g.main_hwnd != 0 && !DWM_APPLIED.swap(true, Ordering::SeqCst) {
                unsafe {
                    apply_win11_fluent_frame(g.main_hwnd as HWND);
                }
            }
        }
    }

    /// Mark that the app launched silently off-screen into the tray.
    pub fn mark_started_hidden(&self) {
        HIDDEN_TO_TRAY.store(true, Ordering::SeqCst);
        NEEDS_CENTER_ON_FIRST_SHOW.store(true, Ordering::SeqCst);
        // Trim unused OpenGL/font pages once eframe finishes frame 1 and settles into Wait
        thread::spawn(|| {
            thread::sleep(Duration::from_millis(1500));
            if HIDDEN_TO_TRAY.load(Ordering::SeqCst) {
                trim_working_set();
            }
        });
    }

    /// Hide the main window to the system tray by parking it off-screen as a WS_EX_TOOLWINDOW
    /// (zero pixels on screen, removed from taskbar & Alt+Tab) while keeping WS_VISIBLE so
    /// eframe 0.29 receives WM_PAINT and settles into ControlFlow::Wait (0.0% CPU).
    pub fn hide_main_window(&self) -> bool {
        self.ensure_main_hwnd();
        HIDDEN_TO_TRAY.store(true, Ordering::SeqCst);
        if let Some(shared) = TRAY_STATE.get() {
            let hwnd = {
                let mut g = shared.lock().unwrap();
                let h = g.main_hwnd;
                if h != 0 {
                    unsafe {
                        let mut rc: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
                        if GetWindowRect(h as HWND, &mut rc) != 0 && rc.left > -10000 {
                            g.saved_pos = Some((rc.left, rc.top));
                        }
                    }
                }
                h
            };
            if hwnd != 0 {
                unsafe {
                    let h = hwnd as HWND;
                    // Toggle SW_HIDE -> update exstyle -> park off-screen -> SW_SHOWNOACTIVATE
                    // so Explorer removes the taskbar icon while eframe stays in Wait (0% CPU).
                    ShowWindow(h, SW_HIDE);
                    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                    let new_ex =
                        (ex & !(WS_EX_APPWINDOW as isize)) | (WS_EX_TOOLWINDOW as isize);
                    SetWindowLongPtrW(h, GWL_EXSTYLE, new_ex);
                    SetWindowPos(
                        h,
                        null_mut(),
                        -32000,
                        -32000,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                    set_taskbar_visible(h, false);
                    trim_working_set();
                }
                return true;
            }
        }
        false
    }

    /// Check whether the main window is currently shown to the user (not parked in tray).
    pub fn is_main_window_visible(&self) -> bool {
        !HIDDEN_TO_TRAY.load(Ordering::SeqCst)
    }

    /// Request an egui repaint ONLY when the main window is actually visible.
    pub fn request_repaint_if_visible(&self) {
        if !self.is_main_window_visible() {
            return;
        }
        if let Some(shared) = TRAY_STATE.get() {
            if let Some(ctx) = shared.lock().unwrap().egui_ctx.clone() {
                ctx.request_repaint();
            }
        }
    }

    /// Show and bring the main window to foreground directly via Win32 + egui wake.
    pub fn show_main_window(&self) {
        restore_main_window_now();
    }

    pub fn update(&self, tooltip: String, min_battery: Option<u8>, any_charging: bool) {
        if let Some(shared) = TRAY_STATE.get() {
            let hwnd = {
                let mut g = shared.lock().unwrap();
                g.visual = TrayVisual {
                    tooltip,
                    min_battery,
                    any_charging,
                };
                g.tray_hwnd
            };
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd as HWND, WM_TRAY_UPDATE, 0, 0);
                }
            }
        }
    }

    pub fn shutdown(&self) {
        set_force_quit();
        if let Some(shared) = TRAY_STATE.get() {
            let hwnd = shared.lock().unwrap().tray_hwnd;
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd as HWND, WM_TRAY_QUIT, 0, 0);
                }
            }
        }
    }
}

fn trim_working_set() {
    unsafe {
        SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
    }
}

/// Apply native Windows 11 DWM dark title bar, rounded corners, and seamless #202020 caption/border colors.
unsafe fn apply_win11_fluent_frame(hwnd: HWND) {
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;

    let dark: u32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const u32 as *const c_void,
        size_of::<u32>() as u32,
    );

    let corner_round: u32 = 2; // DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_round as *const u32 as *const c_void,
        size_of::<u32>() as u32,
    );

    let caption_color: u32 = 0x0020_2020; // COLORREF BGR for #202020
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &caption_color as *const u32 as *const c_void,
        size_of::<u32>() as u32,
    );

    let border_color: u32 = 0x003D_3D3D; // COLORREF BGR for #3D3D3D
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border_color as *const u32 as *const c_void,
        size_of::<u32>() as u32,
    );
}

#[allow(dead_code)]
#[repr(C)]
struct ITaskbarListVtbl {
    query_interface:
        unsafe extern "system" fn(*mut ITaskbarList, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut ITaskbarList) -> u32,
    release: unsafe extern "system" fn(*mut ITaskbarList) -> u32,
    hr_init: unsafe extern "system" fn(*mut ITaskbarList) -> i32,
    add_tab: unsafe extern "system" fn(*mut ITaskbarList, HWND) -> i32,
    delete_tab: unsafe extern "system" fn(*mut ITaskbarList, HWND) -> i32,
    activate_tab: unsafe extern "system" fn(*mut ITaskbarList, HWND) -> i32,
    set_active_alt: unsafe extern "system" fn(*mut ITaskbarList, HWND) -> i32,
}

#[repr(C)]
struct ITaskbarList {
    lp_vtbl: *const ITaskbarListVtbl,
}

const CLSID_TASKBAR_LIST: GUID = GUID {
    data1: 0x56fdf344,
    data2: 0xfd6d,
    data3: 0x11d0,
    data4: [0x95, 0x8a, 0x00, 0x60, 0x97, 0xc9, 0xa0, 0x90],
};

const IID_ITASKBAR_LIST: GUID = GUID {
    data1: 0x56fdf342,
    data2: 0xfd6d,
    data3: 0x11d0,
    data4: [0x95, 0x8a, 0x00, 0x60, 0x97, 0xc9, 0xa0, 0x90],
};

/// Explicitly add or remove the window button in the Windows taskbar via ITaskbarList.
/// Required because winit's `with_taskbar(false)` calls ITaskbarList::DeleteTab at startup,
/// which WS_EX_APPWINDOW alone cannot undo when restoring from the system tray.
unsafe fn set_taskbar_visible(hwnd: HWND, visible: bool) {
    let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    let need_uninit = hr_init == 0 || hr_init == 1; // S_OK or S_FALSE

    let mut raw: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        &CLSID_TASKBAR_LIST,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_ITASKBAR_LIST,
        &mut raw,
    );
    if hr >= 0 && !raw.is_null() {
        let tbl = raw as *mut ITaskbarList;
        let vtbl = &*(*tbl).lp_vtbl;
        if (vtbl.hr_init)(tbl) >= 0 {
            if visible {
                (vtbl.add_tab)(tbl, hwnd);
                (vtbl.activate_tab)(tbl, hwnd);
            } else {
                (vtbl.delete_tab)(tbl, hwnd);
            }
        }
        (vtbl.release)(tbl);
    }

    if need_uninit {
        CoUninitialize();
    }
}

fn find_main_hwnd() -> isize {
    let title: Vec<u16> = format!("{}\0", MAIN_WINDOW_TITLE).encode_utf16().collect();
    unsafe { FindWindowW(null(), title.as_ptr()) as isize }
}

fn restore_main_window_now() {
    let was_hidden = HIDDEN_TO_TRAY.swap(false, Ordering::SeqCst);
    let Some(shared) = TRAY_STATE.get() else {
        return;
    };
    let (mut main_hwnd, saved_pos, ctx) = {
        let mut g = shared.lock().unwrap();
        if g.main_hwnd == 0 || unsafe { IsWindow(g.main_hwnd as HWND) == 0 } {
            g.main_hwnd = find_main_hwnd();
        }
        (g.main_hwnd, g.saved_pos, g.egui_ctx.clone())
    };

    if main_hwnd == 0 {
        main_hwnd = find_main_hwnd();
    }

    if main_hwnd != 0 {
        unsafe {
            let hwnd = main_hwnd as HWND;
            if was_hidden || NEEDS_CENTER_ON_FIRST_SHOW.load(Ordering::SeqCst) {
                let (x, y) = if !NEEDS_CENTER_ON_FIRST_SHOW.swap(false, Ordering::SeqCst) {
                    if let Some((sx, sy)) = saved_pos {
                        (sx, sy)
                    } else {
                        center_pos_for(hwnd)
                    }
                } else {
                    center_pos_for(hwnd)
                };
                // Toggle SW_HIDE -> restore WS_EX_APPWINDOW -> move onscreen -> SW_SHOW
                ShowWindow(hwnd, SW_HIDE);
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let new_ex =
                    (ex & !(WS_EX_TOOLWINDOW as isize)) | (WS_EX_APPWINDOW as isize);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                );
            }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            set_taskbar_visible(hwnd, true);
            apply_win11_fluent_frame(hwnd);
            DWM_APPLIED.store(true, Ordering::SeqCst);
            SetForegroundWindow(hwnd);
        }
    }

    if let Some(ctx) = ctx {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }
}

unsafe fn center_pos_for(hwnd: HWND) -> (i32, i32) {
    let mut rc: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
    let (w, h) = if GetWindowRect(hwnd, &mut rc) != 0 {
        ((rc.right - rc.left).max(840), (rc.bottom - rc.top).max(560))
    } else {
        (1040, 680)
    };
    let sw = GetSystemMetrics(SM_CXSCREEN).max(w);
    let sh = GetSystemMetrics(SM_CYSCREEN).max(h);
    (((sw - w) / 2).max(0), ((sh - h) / 2).max(0))
}

fn quit_application_now(tray_hwnd: HWND) {
    set_force_quit();

    // 1. Immediately remove the tray icon so no ghost icon stays in the notification area
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = tray_hwnd;
        nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }

    // 2. Wake & close main window via both Win32 WM_CLOSE and egui ViewportCommand::Close
    if let Some(shared) = TRAY_STATE.get() {
        let (main_hwnd, ctx, tx) = {
            let mut g = shared.lock().unwrap();
            if g.main_hwnd == 0 {
                g.main_hwnd = find_main_hwnd();
            }
            (g.main_hwnd, g.egui_ctx.clone(), g.tx.clone())
        };
        let _ = tx.send(TrayEvent::Quit);
        if let Some(ctx) = ctx {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
        if main_hwnd != 0 {
            unsafe {
                PostMessageW(main_hwnd as HWND, WM_CLOSE, 0, 0);
            }
        }
    }

    // 3. Exit tray message loop
    unsafe {
        PostQuitMessage(0);
    }

    // 4. Safety watchdog: guarantee process termination even if winit event loop was asleep
    thread::spawn(|| {
        thread::sleep(Duration::from_millis(300));
        std::process::exit(0);
    });
}

pub fn start_tray(tx: Sender<TrayEvent>) -> TrayHandle {
    let shared = TRAY_STATE.get_or_init(|| {
        Arc::new(Mutex::new(SharedTray {
            tray_hwnd: 0,
            main_hwnd: 0,
            saved_pos: None,
            egui_ctx: None,
            visual: TrayVisual {
                tooltip: "G-Lite - 正在扫描设备...".into(),
                min_battery: None,
                any_charging: false,
            },
            tx,
        }))
    });

    let shared_bg = Arc::clone(shared);
    thread::Builder::new()
        .name("win32-tray".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(null());
            let class_name: Vec<u16> = "GLiteTrayWindowClass\0".encode_utf16().collect();

            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }

            {
                let mut g = shared_bg.lock().unwrap();
                g.tray_hwnd = hwnd as isize;
            }

            let icon = create_battery_icon(None, false);
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_ICON;
            nid.hIcon = icon;
            write_tip(&mut nid.szTip, "G-Lite - 正在扫描设备...");
            Shell_NotifyIconW(NIM_ADD, &nid);
            if !icon.is_null() {
                DestroyIcon(icon);
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            Shell_NotifyIconW(NIM_DELETE, &nid);
        })
        .ok();

    TrayHandle
}

fn write_tip(dst: &mut [u16; 128], text: &str) {
    dst.fill(0);
    for (i, ch) in text.encode_utf16().take(127).enumerate() {
        dst[i] = ch;
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            let evt = (lparam & 0xFFFF) as u32;
            if evt == WM_LBUTTONUP || evt == WM_LBUTTONDBLCLK {
                restore_main_window_now();
                if let Some(s) = TRAY_STATE.get() {
                    let _ = s.lock().unwrap().tx.send(TrayEvent::ShowWindow);
                }
            } else if evt == WM_RBUTTONUP {
                show_context_menu(hwnd);
            }
            0
        }
        WM_TRAY_UPDATE => {
            if let Some(s) = TRAY_STATE.get() {
                let visual = s.lock().unwrap().visual.clone();
                let icon = create_battery_icon(visual.min_battery, visual.any_charging);
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = 1;
                nid.uFlags = NIF_ICON | NIF_TIP;
                nid.hIcon = icon;
                write_tip(&mut nid.szTip, &visual.tooltip);
                Shell_NotifyIconW(NIM_MODIFY, &nid);
                if !icon.is_null() {
                    DestroyIcon(icon);
                }
            }
            0
        }
        WM_TRAY_QUIT => {
            PostQuitMessage(0);
            0
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            match id {
                MENU_SHOW => {
                    restore_main_window_now();
                    if let Some(s) = TRAY_STATE.get() {
                        let _ = s.lock().unwrap().tx.send(TrayEvent::ShowWindow);
                    }
                }
                MENU_REFRESH => {
                    if let Some(s) = TRAY_STATE.get() {
                        let g = s.lock().unwrap();
                        let _ = g.tx.send(TrayEvent::RefreshDevices);
                        if let Some(ref ctx) = g.egui_ctx {
                            ctx.request_repaint();
                        }
                    }
                }
                MENU_QUIT => {
                    quit_application_now(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let show_txt: Vec<u16> = "打开 G-Lite 主面板\0".encode_utf16().collect();
    let ref_txt: Vec<u16> = "刷新设备与电量\0".encode_utf16().collect();
    let quit_txt: Vec<u16> = "退出 G-Lite\0".encode_utf16().collect();

    AppendMenuW(menu, MF_STRING, MENU_SHOW, show_txt.as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_REFRESH, ref_txt.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, MENU_QUIT, quit_txt.as_ptr());

    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    // Required per MSDN KB135788 so clicking outside dismisses the tray popup menu
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
}

/// Draw a crisp 16x16 BGRA battery icon directly in memory via GDI.
unsafe fn create_battery_icon(battery_pct: Option<u8>, charging: bool) -> HICON {
    const W: i32 = 16;
    const H: i32 = 16;

    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = W;
    bmi.bmiHeader.biHeight = -H; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits_ptr: *mut std::ffi::c_void = null_mut();
    let color_bmp: HBITMAP = CreateDIBSection(
        null_mut(),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits_ptr,
        null_mut(),
        0,
    );
    if color_bmp.is_null() || bits_ptr.is_null() {
        return null_mut();
    }

    let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (W * H) as usize);
    pixels.fill(0x00000000);

    let set_px = |pixels: &mut [u32], x: i32, y: i32, r: u8, g: u8, b: u8, a: u8| {
        if (0..W).contains(&x) && (0..H).contains(&y) {
            let idx = (y * W + x) as usize;
            pixels[idx] = ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        }
    };

    // Battery cap (top)
    for x in 6..10 {
        set_px(pixels, x, 1, 220, 230, 240, 255);
    }
    // Battery outline (x: 3..13, y: 2..15)
    for x in 3..13 {
        set_px(pixels, x, 2, 220, 230, 240, 255);
        set_px(pixels, x, 14, 220, 230, 240, 255);
    }
    for y in 2..15 {
        set_px(pixels, 3, y, 220, 230, 240, 255);
        set_px(pixels, 12, y, 220, 230, 240, 255);
    }

    // Inner fill based on battery level
    let (r, g, b, fill_rows) = match battery_pct {
        None => (0, 175, 255, 6),
        Some(pct) => {
            let rows = (((pct as f32) / 100.0) * 10.0).ceil() as i32;
            let color = if charging {
                (56, 189, 248)
            } else if pct <= 15 {
                (239, 68, 68)
            } else if pct <= 35 {
                (245, 158, 11)
            } else {
                (34, 197, 94)
            };
            (color.0, color.1, color.2, rows.clamp(1, 10))
        }
    };

    for row in 0..fill_rows {
        let y = 13 - row;
        for x in 4..12 {
            set_px(pixels, x, y, r, g, b, 255);
        }
    }

    let mask_bmp = CreateBitmap(W, H, 1, 1, null());
    let ii = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon = CreateIconIndirect(&ii);

    DeleteObject(color_bmp as _);
    DeleteObject(mask_bmp as _);
    hicon
}
