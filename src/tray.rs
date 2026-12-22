//! Windows system tray icon (`Shell_NotifyIconW`) running on a tiny message-only
//! window thread. Left-click restores the launcher window; right-click opens a
//! context menu with Open / Exit.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use eframe::egui;

use crate::win::{self, HWND};

const WM_APP: u32 = 0x8000;
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_QUIT: u32 = WM_APP + 2;
const WM_CLOSE: u32 = 0x0010;
const WM_DESTROY: u32 = 0x0002;
const WM_COMMAND: u32 = 0x0111;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007B;

const NIM_ADD: u32 = 0x0000_0000;
const NIM_DELETE: u32 = 0x0000_0002;
const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;

const IMAGE_ICON: u32 = 1;
const LR_DEFAULTCOLOR: u32 = 0x0000;
const IDI_APPLICATION: usize = 32512;

const MF_STRING: u32 = 0x0000;
const MF_SEPARATOR: u32 = 0x0800;
const TPM_RIGHTBUTTON: u32 = 0x0002;
const TPM_RETURNCMD: u32 = 0x0100;
const TPM_NONOTIFY: u32 = 0x0080;

const SW_SHOW: i32 = 5;

const ID_OPEN: usize = 1001;
const ID_EXIT: usize = 1002;
const TRAY_UID: u32 = 1;

#[repr(C)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    wParam: usize,
    lParam: isize,
    time: u32,
    pt: POINT,
    lPrivate: u32,
}

type WndProc = extern "system" fn(HWND, u32, usize, isize) -> isize;

#[repr(C)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: WndProc,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: isize,
    hIcon: isize,
    hCursor: isize,
    hbrBackground: isize,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
    hIconSm: isize,
}

#[repr(C)]
struct NOTIFYICONDATAW {
    cbSize: u32,
    hWnd: HWND,
    uID: u32,
    uFlags: u32,
    uCallbackMessage: u32,
    hIcon: isize,
    szTip: [u16; 128],
    dwState: u32,
    dwStateMask: u32,
    szInfo: [u16; 256],
    uTimeoutOrVersion: u32,
    szInfoTitle: [u16; 64],
    dwInfoFlags: u32,
    guidItem: [u8; 16],
    hBalloonIcon: isize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(wc: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        exStyle: u32,
        className: *const u16,
        windowName: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: isize,
        instance: isize,
        param: *mut c_void,
    ) -> HWND;
    fn DestroyWindow(hwnd: HWND) -> i32;
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const MSG) -> i32;
    fn DispatchMessageW(msg: *const MSG) -> isize;
    fn PostQuitMessage(code: i32);
    fn LoadImageW(hinst: isize, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32)
        -> isize;
    fn LoadIconW(hinst: isize, name: *const u16) -> isize;
    fn DestroyIcon(icon: isize) -> i32;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, item: *const u16) -> i32;
    fn SetMenuDefaultItem(menu: isize, item: u32, by_pos: i32) -> i32;
    fn TrackPopupMenu(
        menu: isize,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: HWND,
        rect: *const c_void,
    ) -> i32;
    fn DestroyMenu(menu: isize) -> i32;
    fn GetCursorPos(pt: *mut POINT) -> i32;
    fn IsWindow(hwnd: HWND) -> i32;
    fn ChangeWindowMessageFilterEx(hwnd: HWND, msg: u32, action: u32, info: *mut c_void) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(msg: u32, data: *mut NOTIFYICONDATAW) -> i32;
}

#[derive(Clone)]
struct TrayState {
    ctx: egui::Context,
    taskbar_created: u32,
    activate_msg: u32,
    hicon: isize,
    own_icon: bool,
}

static TRAY_STATE: Mutex<Option<TrayState>> = Mutex::new(None);
static WINDOW_HIDDEN: AtomicBool = AtomicBool::new(false);

pub fn set_window_hidden(hidden: bool) {
    WINDOW_HIDDEN.store(hidden, Ordering::SeqCst);
}

pub fn is_window_hidden() -> bool {
    WINDOW_HIDDEN.load(Ordering::SeqCst)
}

/// Restores the main launcher window if it is currently hidden in the tray.
pub fn restore_if_hidden() {
    if is_window_hidden() {
        let state = TRAY_STATE.lock().ok().and_then(|g| g.clone());
        if let Some(state) = state {
            show_main_window(&state);
        }
    }
}

pub struct Tray {
    hwnd: Arc<AtomicIsize>,
    shutdown_req: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    pub fn start(ctx: egui::Context) -> Self {
        let hwnd = Arc::new(AtomicIsize::new(0));
        let shutdown_req = Arc::new(AtomicBool::new(false));
        let hwnd_bg = hwnd.clone();
        let shut_bg = shutdown_req.clone();
        let thread = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || run_loop(ctx, hwnd_bg, shut_bg))
            .ok();
        Self {
            hwnd,
            shutdown_req,
            thread,
        }
    }

    pub fn shutdown(&mut self) {
        self.shutdown_req.store(true, Ordering::SeqCst);
        let h = self.hwnd.swap(0, Ordering::SeqCst);
        if h != 0 {
            win::post_message(h, WM_TRAY_QUIT, 0, 0);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn fill_nid(hwnd: HWND, hicon: isize) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_ICON;
    nid.hIcon = hicon;
    let tip = win::wide("Dota Skins Launcher");
    let n = tip.len().min(nid.szTip.len());
    nid.szTip[..n].copy_from_slice(&tip[..n]);
    nid
}

fn show_main_window(state: &TrayState) {
    set_window_hidden(false);
    if let Some(main) = win::find_own_window(crate::WINDOW_TITLE) {
        win::show_and_focus_window(main);
    }
    state
        .ctx
        .send_viewport_cmd(egui::ViewportCommand::Visible(true));
    state
        .ctx
        .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    state.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    state.ctx.request_repaint();
}

fn exit_main_window(state: &TrayState) {
    set_window_hidden(false);
    if let Some(main) = win::find_own_window(crate::WINDOW_TITLE) {
        win::show_window(main, SW_SHOW);
        win::post_message(main, WM_CLOSE, 0, 0);
    }
    state
        .ctx
        .send_viewport_cmd(egui::ViewportCommand::Visible(true));
    state.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    state.ctx.request_repaint();
}

fn show_context_menu(hwnd: HWND, state: &TrayState) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        let open_txt = win::wide(crate::tr!("Открыть", "Open"));
        let exit_txt = win::wide(crate::tr!("Выход", "Exit"));
        AppendMenuW(menu, MF_STRING, ID_OPEN, open_txt.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_EXIT, exit_txt.as_ptr());
        SetMenuDefaultItem(menu, ID_OPEN as u32, 0);

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        win::set_foreground_window(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(menu);
        if IsWindow(hwnd) == 0 {
            return;
        }
        win::post_message(hwnd, 0, 0, 0);

        match cmd {
            ID_OPEN => show_main_window(state),
            ID_EXIT => exit_main_window(state),
            _ => {}
        }
    }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    if msg == WM_DESTROY {
        let taken = TRAY_STATE.lock().ok().and_then(|mut g| g.take());
        if let Some(state) = taken {
            if state.own_icon && state.hicon != 0 {
                unsafe { DestroyIcon(state.hicon) };
            }
        }
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    if msg == WM_TRAY_QUIT {
        let mut nid = fill_nid(hwnd, 0);
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &mut nid);
            DestroyWindow(hwnd);
        }
        return 0;
    }
    let state = TRAY_STATE.lock().ok().and_then(|g| g.clone());
    if let Some(state) = state {
        if msg == WM_TRAY_ICON {
            let ev = (lparam as u32) & 0xFFFF;
            match ev {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => show_main_window(&state),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_context_menu(hwnd, &state),
                _ => {}
            }
            return 0;
        }
        if msg == WM_COMMAND {
            match wparam & 0xFFFF {
                ID_OPEN => show_main_window(&state),
                ID_EXIT => exit_main_window(&state),
                _ => {}
            }
            return 0;
        }
        if state.taskbar_created != 0 && msg == state.taskbar_created {
            let mut nid = fill_nid(hwnd, state.hicon);
            unsafe { Shell_NotifyIconW(NIM_ADD, &mut nid) };
            return 0;
        }
        if state.activate_msg != 0 && msg == state.activate_msg {
            show_main_window(&state);
            return 0;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run_loop(ctx: egui::Context, out_hwnd: Arc<AtomicIsize>, shutdown_req: Arc<AtomicBool>) {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls = win::wide("DotaSkinsLauncherTrayWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: wnd_proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: 0,
        };
        RegisterClassExW(&wc);

        let taskbar_msg = win::register_window_message("TaskbarCreated");
        let activate_msg = win::register_window_message(win::ACTIVATE_MESSAGE);
        // MAKEINTRESOURCEW(1): integer resource ID, not an aligned pointer.
        let loaded = LoadImageW(
            hinst,
            std::ptr::without_provenance(1),
            IMAGE_ICON,
            16,
            16,
            LR_DEFAULTCOLOR,
        );
        let (hicon, own_icon) = if loaded != 0 {
            (loaded, true)
        } else {
            (LoadIconW(0, IDI_APPLICATION as *const u16), false)
        };

        if let Ok(mut guard) = TRAY_STATE.lock() {
            if let Some(prev) = guard.replace(TrayState {
                ctx,
                taskbar_created: taskbar_msg,
                activate_msg,
                hicon,
                own_icon,
            }) {
                if prev.own_icon && prev.hicon != 0 {
                    DestroyIcon(prev.hicon);
                }
            }
        }

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            win::wide(win::TRAY_WINDOW_TITLE).as_ptr(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            if let Ok(mut guard) = TRAY_STATE.lock() {
                if let Some(st) = guard.take() {
                    if st.own_icon && st.hicon != 0 {
                        DestroyIcon(st.hicon);
                    }
                }
            }
            return;
        }
        const MSGFLT_ALLOW: u32 = 1;
        if activate_msg != 0 {
            ChangeWindowMessageFilterEx(hwnd, activate_msg, MSGFLT_ALLOW, std::ptr::null_mut());
        }
        if taskbar_msg != 0 {
            ChangeWindowMessageFilterEx(hwnd, taskbar_msg, MSGFLT_ALLOW, std::ptr::null_mut());
        }
        out_hwnd.store(hwnd, Ordering::SeqCst);
        if shutdown_req.load(Ordering::SeqCst) {
            out_hwnd.store(0, Ordering::SeqCst);
            DestroyWindow(hwnd);
            return;
        }

        let mut nid = fill_nid(hwnd, hicon);
        Shell_NotifyIconW(NIM_ADD, &mut nid);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        out_hwnd.store(0, Ordering::SeqCst);
        let mut del = fill_nid(hwnd, 0);
        Shell_NotifyIconW(NIM_DELETE, &mut del);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        let taken = TRAY_STATE.lock().ok().and_then(|mut g| g.take());
        if let Some(state) = taken {
            if state.own_icon && state.hicon != 0 {
                DestroyIcon(state.hicon);
            }
        }
    }
}
