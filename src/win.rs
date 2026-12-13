//! Thin Win32 bindings: process list, top-level windows, sounds, registry.
//! Only public, documented user-mode APIs; nothing touches another process's memory.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;

pub type HWND = isize;

#[repr(C)]
struct PROCESSENTRY32W {
    dwSize: u32,
    cntUsage: u32,
    th32ProcessID: u32,
    th32DefaultHeapID: usize,
    th32ModuleID: u32,
    cntThreads: u32,
    th32ParentProcessID: u32,
    pcPriClassBase: i32,
    dwFlags: u32,
    szExeFile: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snap: isize, entry: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(snap: isize, entry: *mut PROCESSENTRY32W) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn TerminateProcess(h: isize, code: u32) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
    fn GetTokenInformation(token: isize, class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn CreateMutexW(attributes: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn FindFirstChangeNotificationW(path: *const u16, subtree: i32, filter: u32) -> isize;
    fn FindNextChangeNotification(handle: isize) -> i32;
    fn FindCloseChangeNotification(handle: isize) -> i32;
    fn WaitForSingleObject(handle: isize, timeout_ms: u32) -> u32;
    fn GlobalLock(hmem: isize) -> *const c_void;
    fn GlobalUnlock(hmem: isize) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(hwnd: HWND, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
}

/// Whether this process runs with administrator rights (elevated token).
pub fn is_elevated() -> bool {
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION: u32 = 20;
    unsafe {
        let mut token = 0isize;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevated = 0u32;
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TOKEN_ELEVATION, &mut elevated as *mut u32 as *mut c_void, 4, &mut len);
        CloseHandle(token);
        ok != 0 && elevated != 0
    }
}

/// Starts this exe again with the UAC prompt ("runas"). False when the user
/// declined or it could not start.
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a })
        .collect();
    let (op, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(&args.join(" ")));
    let dir = exe.parent().map(|d| wide(&d.to_string_lossy())).unwrap_or_else(|| wide(""));
    // SW_SHOWNORMAL; > 32 means started
    unsafe { ShellExecuteW(0, op.as_ptr(), file.as_ptr(), params.as_ptr(), dir.as_ptr(), 1) > 32 }
}

/// Opens an `https://` or `http://` URL in the user's default browser.
pub fn open_url(url: &str) {
    let trimmed = url.trim();
    if (!trimmed.starts_with("https://") && !trimmed.starts_with("http://"))
        || trimmed.bytes().any(|b| b < 0x20 || b == b'"')
    {
        return;
    }
    let (op, target) = (wide("open"), wide(trimmed));
    unsafe {
        ShellExecuteW(0, op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
    }
}

/// Opens a folder in Windows Explorer.
pub fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let (op, target) = (wide("open"), wide(&dir.to_string_lossy()));
    unsafe {
        ShellExecuteW(0, op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
    }
}

/// Reads UTF-16 text from the Windows clipboard, if available.
pub fn clipboard_text() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let text = if handle != 0 {
            let ptr = GlobalLock(handle) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < 4 * 1024 * 1024 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let out = String::from_utf16_lossy(slice);
                GlobalUnlock(handle);
                Some(out)
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        text
    }
}

/// Ends the process that owns `hwnd` (never this process).
pub fn terminate_window_process(hwnd: HWND) {
    const PROCESS_TERMINATE: u32 = 0x0001;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h != 0 {
            TerminateProcess(h, 0);
            CloseHandle(h);
        }
    }
}

type EnumProc = extern "system" fn(HWND, isize) -> i32;

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(cb: EnumProc, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: HWND) -> i32;
    fn GetWindowTextW(hwnd: HWND, text: *mut u16, count: i32) -> i32;
    fn PostMessageW(hwnd: HWND, msg: u32, w: usize, l: isize) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> HWND;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: HWND) -> i32;
    fn OpenClipboard(hwnd: HWND) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> isize;
}

/// Takes the launcher's named mutex for the life of the process. False when another
static INSTANCE_MUTEX: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Acquires a per-user mutex so only one launcher runs. Returns false if another
/// launcher holds it: that one's window (`title`) is brought to the front instead.
/// (Two launchers both put on every in-game pick and wrote the swap table twice.)
pub fn single_instance(title: &str) -> bool {
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    let name = wide("Local\\DotaSkinsLauncher");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle == 0 {
        // no answer (rights): better two launchers than none
        return true;
    }
    if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        INSTANCE_MUTEX.store(handle, std::sync::atomic::Ordering::SeqCst);
        return true;
    }
    unsafe { CloseHandle(handle); }
    if let Some(hwnd) = find_window(title) {
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
    false
}

/// Releases the single-instance mutex before spawning an updated launcher instance.
pub fn release_single_instance() {
    let h = INSTANCE_MUTEX.swap(0, std::sync::atomic::Ordering::SeqCst);
    if h != 0 {
        unsafe { CloseHandle(h); }
    }
}

#[link(name = "advapi32")]
extern "system" {
    fn RegSetKeyValueW(hkey: isize, subkey: *const u16, value: *const u16, kind: u32, data: *const c_void, size: u32) -> i32;
    fn RegDeleteKeyValueW(hkey: isize, subkey: *const u16, value: *const u16) -> i32;
    fn RegGetValueW(
        hkey: isize,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> i32;
}

const TH32CS_SNAPPROCESS: u32 = 0x2;
const WM_CLOSE: u32 = 0x0010;
const RRF_RT_REG_SZ: u32 = 0x2;
// HKEY_CURRENT_USER is ((HKEY)(ULONG_PTR)((LONG)0x80000001)): sign-extended on x64.
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// PIDs of running processes whose executable name matches (case-insensitive).
pub fn find_processes(exe_name: &str) -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == -1 {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.eq_ignore_ascii_case(exe_name) {
                out.push(entry.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    out
}

struct WindowSearch {
    pid: u32,
    found: Vec<HWND>,
}

extern "system" fn collect_windows(hwnd: HWND, lparam: isize) -> i32 {
    unsafe {
        let search = &mut *(lparam as *mut WindowSearch);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == search.pid && IsWindowVisible(hwnd) != 0 {
            search.found.push(hwnd);
        }
    }
    1
}

/// Asks every visible top-level window of `pid` to close (same as clicking ✕).
/// Returns how many windows received WM_CLOSE.
pub fn request_close(pid: u32) -> usize {
    let mut search = WindowSearch {
        pid,
        found: Vec::new(),
    };
    unsafe {
        EnumWindows(collect_windows, &mut search as *mut WindowSearch as isize);
        for &hwnd in &search.found {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
    search.found.len()
}

pub fn has_visible_window(pid: u32) -> bool {
    let mut search=WindowSearch {pid,found:Vec::new()};
    unsafe {EnumWindows(collect_windows,&mut search as *mut WindowSearch as isize);}
    search.found.iter().any(|&hwnd| {
        let mut title=[0u16;256];
        let count=unsafe {GetWindowTextW(hwnd,title.as_mut_ptr(),title.len() as i32)};
        count>0 && String::from_utf16_lossy(&title[..count as usize]).starts_with("Dota 2")
    })
}

pub fn find_window(title: &str) -> Option<HWND> {
    let t = wide(title);
    let h = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
    (h != 0).then_some(h)
}

/// Writes (Some) or deletes (None) a REG_SZ value under HKEY_CURRENT_USER.
pub fn write_hkcu_string(subkey: &str, value: &str, data: Option<&str>) -> Result<(), String> {
    let sk = wide(subkey);
    let v = wide(value);
    let status = unsafe {
        match data {
            Some(text) => {
                let d = wide(text);
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    sk.as_ptr(),
                    v.as_ptr(),
                    1, // REG_SZ
                    d.as_ptr() as *const c_void,
                    (d.len() * 2) as u32,
                )
            }
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, sk.as_ptr(), v.as_ptr()),
        }
    };
    // 2 = ERROR_FILE_NOT_FOUND: deleting a value that is already gone is fine
    if status == 0 || (data.is_none() && status == 2) {
        Ok(())
    } else {
        Err(crate::trf!("реестр: ошибка {status}", "registry: error {status}"))
    }
}

/// REG_SZ value from HKEY_CURRENT_USER.
pub fn read_hkcu_string(subkey: &str, value: &str) -> Option<String> {
    let sk = wide(subkey);
    let v = wide(value);
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sk.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub fn read_hkcu_dword(subkey: &str, value: &str) -> Option<u32> {
    let mut data=0u32;
    let mut size=4u32;
    let status=unsafe {
        RegGetValueW(HKEY_CURRENT_USER,wide(subkey).as_ptr(),wide(value).as_ptr(),0x10,
            std::ptr::null_mut(),&mut data as *mut u32 as *mut c_void,&mut size)
    };
    (status==0 && size==4).then_some(data)
}

/// Event-driven directory watcher (`FindFirstChangeNotificationW`) for file
/// creation, rename, and write events without periodic stat polling.
pub struct DirWatcher(isize);

impl DirWatcher {
    pub fn new(dir: &std::path::Path) -> Option<Self> {
        const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x0000_0001;
        const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x0000_0010;
        let path = wide(&dir.to_string_lossy());
        let h = unsafe {
            FindFirstChangeNotificationW(
                path.as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
            )
        };
        if h == 0 || h == -1 {
            None
        } else {
            Some(Self(h))
        }
    }

    /// Blocks until a file changes in the watched directory or `timeout_ms` elapses.
    /// Returns `true` when woken by a filesystem change.
    pub fn wait(&self, timeout_ms: u32) -> bool {
        const WAIT_OBJECT_0: u32 = 0;
        let r = unsafe { WaitForSingleObject(self.0, timeout_ms) };
        if r == WAIT_OBJECT_0 {
            unsafe { FindNextChangeNotification(self.0) };
            true
        } else {
            false
        }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != -1 {
            unsafe { FindCloseChangeNotification(self.0) };
        }
    }
}

/// Blocks until `pid` exits using a `SYNCHRONIZE` wait handle (zero polling).
/// Returns `true` if we waited on the process handle, or `false` if the handle
/// could not be opened.
pub fn wait_for_process_exit(pid: u32) -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const INFINITE: u32 = 0xFFFF_FFFF;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h == 0 {
            return false;
        }
        let _ = WaitForSingleObject(h, INFINITE);
        CloseHandle(h);
        true
    }
}
