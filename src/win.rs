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

#[repr(C)]
struct MODULEENTRY32W {
    dwSize: u32,
    th32ModuleID: u32,
    th32ProcessID: u32,
    GlblcntUsage: u32,
    ProccntUsage: u32,
    modBaseAddr: *mut u8,
    modBaseSize: u32,
    hModule: isize,
    szModule: [u16; 256],
    szExePath: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snap: isize, entry: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(snap: isize, entry: *mut PROCESSENTRY32W) -> i32;
    fn Module32FirstW(snap: isize, entry: *mut MODULEENTRY32W) -> i32;
    fn Module32NextW(snap: isize, entry: *mut MODULEENTRY32W) -> i32;
    fn CloseHandle(h: isize) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    fn GetUserDefaultUILanguage() -> u16;
    fn GetTickCount64() -> u64;
    fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32;
    fn GetCurrentProcess() -> isize;
    fn CreateMutexW(attributes: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn OpenMutexW(desired_access: u32, inherit: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
    fn FindFirstChangeNotificationW(path: *const u16, subtree: i32, filter: u32) -> isize;
    fn FindNextChangeNotification(handle: isize) -> i32;
    fn FindCloseChangeNotification(handle: isize) -> i32;
    fn WaitForSingleObject(handle: isize, timeout_ms: u32) -> u32;
    fn GlobalLock(hmem: isize) -> *const c_void;
    fn GlobalUnlock(hmem: isize) -> i32;
    fn GlobalSize(hmem: isize) -> usize;
}

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(alg: *mut c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
    fn GetTokenInformation(
        token: isize,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
    fn RegSetKeyValueW(
        hkey: isize,
        subkey: *const u16,
        value: *const u16,
        kind: u32,
        data: *const c_void,
        size: u32,
    ) -> i32;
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

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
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
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            &mut elevated as *mut u32 as *mut c_void,
            4,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && elevated != 0
    }
}

/// Quotes a single Windows command-line argument according to `CommandLineToArgvW` rules.
fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .bytes()
            .any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'"'))
    {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..backslashes * 2 + 1 {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push(ch);
            backslashes = 0;
        }
    }
    for _ in 0..backslashes * 2 {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Starts this exe again with the UAC prompt ("runas"). False when the user
/// declined or it could not start.
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let args: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| quote_win_arg(&a))
        .collect();
    let (op, file, params) = (
        wide("runas"),
        wide(&exe.to_string_lossy()),
        wide(&args.join(" ")),
    );
    let dir = exe
        .parent()
        .map(|d| wide(&d.to_string_lossy()))
        .unwrap_or_else(|| wide(""));
    // SW_SHOWNORMAL; > 32 means started
    unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            dir.as_ptr(),
            1,
        ) > 32
    }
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
        ShellExecuteW(
            0,
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
}

/// Opens a folder in Windows Explorer (refuses to launch non-directory targets).
pub fn open_folder(dir: &std::path::Path) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if !std::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let op = wide("explore");
    let target: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(dir.as_os_str())
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
}

/// Reads up to `max_units` UTF-16 code units from `ptr`, stopping at the first `NUL`
/// without forming a slice over potentially uninitialized bytes past `NUL`.
///
/// # Safety
/// Every code unit read up to and including the first `0` (or `max_units`, whichever comes first)
/// must be valid for reads and properly aligned and initialized.
unsafe fn read_utf16_until_nul(ptr: *const u16, max_units: usize) -> String {
    let mut len = 0usize;
    while len < max_units && ptr.add(len).read() != 0 {
        len += 1;
    }
    if len == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(test)]
fn utf16_until_nul(units: &[u16]) -> String {
    // SAFETY: `units` is a valid initialized slice of length `units.len()`.
    unsafe { read_utf16_until_nul(units.as_ptr(), units.len()) }
}

/// Reads UTF-16 text from the Windows clipboard, if available.
pub fn clipboard_text() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    // Allow one extra UTF-16 code unit so callers checking a 4 MiB byte cap distinguish truncation from invalid text.
    const MAX_UNITS: usize = 4 * 1024 * 1024 + 1;
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let text = if handle != 0 {
            let max_units = (GlobalSize(handle) / std::mem::size_of::<u16>()).min(MAX_UNITS);
            let ptr = GlobalLock(handle) as *const u16;
            if !ptr.is_null() {
                let out = if max_units == 0 {
                    String::new()
                } else {
                    read_utf16_until_nul(ptr, max_units)
                };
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

/// Politely asks `hwnd` to close via `WM_CLOSE` (never targets this process).
pub fn post_close_window(hwnd: HWND) {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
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
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> HWND;
    fn FindWindowExW(parent: HWND, child_after: HWND, class: *const u16, title: *const u16)
        -> HWND;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: HWND) -> i32;
    fn OpenClipboard(hwnd: HWND) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> isize;
}

/// Takes the launcher's named mutex for the life of the process. False when another
static INSTANCE_MUTEX: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

const INSTANCE_MUTEX_NAME: &str = "Local\\DotaSkinsLauncher";
pub const TRAY_WINDOW_TITLE: &str = "DotaSkinsTray";
pub const ACTIVATE_MESSAGE: &str = "DotaSkinsLauncherActivate";

pub fn register_window_message(name: &str) -> u32 {
    unsafe { RegisterWindowMessageW(wide(name).as_ptr()) }
}

pub fn post_message(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> bool {
    unsafe { PostMessageW(hwnd, msg, wparam, lparam) != 0 }
}

pub fn show_window(hwnd: HWND, cmd: i32) {
    unsafe {
        ShowWindow(hwnd, cmd);
    }
}

pub fn set_foreground_window(hwnd: HWND) {
    unsafe {
        SetForegroundWindow(hwnd);
    }
}

pub fn show_and_focus_window(hwnd: HWND) {
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
    }
}

fn focus_window_by_title(title: &str) {
    // Notify the running (possibly elevated) instance via its tray window using a
    // UIPI-whitelisted registered message, so Medium IL launches can restore High IL windows
    // even when hidden in the system tray.
    if let Some(tray_hwnd) = find_window(TRAY_WINDOW_TITLE) {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(tray_hwnd, &mut pid) };
        if pid != 0 {
            unsafe { AllowSetForegroundWindow(pid) };
        }
        let msg = register_window_message(ACTIVATE_MESSAGE);
        if msg != 0 && post_message(tray_hwnd, msg, 0, 0) {
            return;
        }
    }
    if let Some(hwnd) = find_window(title) {
        show_and_focus_window(hwnd);
    }
}

/// Checks whether another launcher instance already holds the named mutex
/// (including an elevated instance, which yields `ERROR_ACCESS_DENIED`), without
/// acquiring the mutex. If found, brings its window to the front and returns `true`.
pub fn activate_existing_instance(title: &str) -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const ERROR_ACCESS_DENIED: u32 = 5;
    let name = wide(INSTANCE_MUTEX_NAME);
    let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
    if handle != 0 {
        unsafe { CloseHandle(handle) };
        focus_window_by_title(title);
        return true;
    }
    if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
        focus_window_by_title(title);
        return true;
    }
    false
}

/// Acquires a per-user mutex so only one launcher runs. Returns false if another
/// launcher holds it: that one's window (`title`) is brought to the front instead.
/// (Two launchers both put on every in-game pick and wrote the swap table twice.)
pub fn single_instance(title: &str) -> bool {
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name = wide(INSTANCE_MUTEX_NAME);
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle == 0 {
        if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
            focus_window_by_title(title);
            return false;
        }
        return true;
    }
    if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
        INSTANCE_MUTEX.store(handle, std::sync::atomic::Ordering::SeqCst);
        return true;
    }
    unsafe {
        CloseHandle(handle);
    }
    focus_window_by_title(title);
    false
}

/// Releases the single-instance mutex before spawning an updated launcher instance.
pub fn release_single_instance() {
    let h = INSTANCE_MUTEX.swap(0, std::sync::atomic::Ordering::SeqCst);
    if h != 0 {
        unsafe {
            CloseHandle(h);
        }
    }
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
    let mut search = WindowSearch {
        pid,
        found: Vec::new(),
    };
    unsafe {
        EnumWindows(collect_windows, &mut search as *mut WindowSearch as isize);
    }
    search.found.iter().any(|&hwnd| {
        let mut title = [0u16; 256];
        let count = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        count > 0 && String::from_utf16_lossy(&title[..count as usize]).starts_with("Dota 2")
    })
}

pub fn find_window(title: &str) -> Option<HWND> {
    let t = wide(title);
    let h = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
    (h != 0).then_some(h)
}

/// Finds a top-level window belonging to the current process with exact title `title`
/// (including hidden windows), comparing titles in kernel space without sending `WM_GETTEXT`.
pub fn find_own_window(title: &str) -> Option<HWND> {
    let target = wide(title);
    let self_pid = std::process::id();
    let mut prev: HWND = 0;
    for _ in 0..4096 {
        let hwnd = unsafe { FindWindowExW(0, prev, std::ptr::null(), target.as_ptr()) };
        if hwnd == 0 || hwnd == prev {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == self_pid {
            return Some(hwnd);
        }
        prev = hwnd;
    }
    None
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
        Err(crate::trf!(
            "реестр: ошибка {status}",
            "registry: error {status}"
        ))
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
    let mut data = 0u32;
    let mut size = 4u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(subkey).as_ptr(),
            wide(value).as_ptr(),
            0x10,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    (status == 0 && size == 4).then_some(data)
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
    /// Returns `Some(true)` on a change, `Some(false)` on timeout, or `None` if the watch failed.
    pub fn wait(&self, timeout_ms: u32) -> Option<bool> {
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        let r = unsafe { WaitForSingleObject(self.0, timeout_ms) };
        if r == WAIT_OBJECT_0 {
            if unsafe { FindNextChangeNotification(self.0) } == 0 {
                return None;
            }
            Some(true)
        } else if r == WAIT_TIMEOUT {
            Some(false)
        } else {
            None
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
        const WAIT_OBJECT_0: u32 = 0;
        let r = WaitForSingleObject(h, INFINITE);
        CloseHandle(h);
        r == WAIT_OBJECT_0
    }
}

/// Atomically replaces `dst` with `src` using `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`.
pub fn move_file_replace(
    src: &std::path::Path,
    dst: &std::path::Path,
) -> Result<(), std::io::Error> {
    use std::os::windows::ffi::OsStrExt;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let wide_path = |p: &std::path::Path| -> std::io::Result<Vec<u16>> {
        // std::fs handles long paths internally, but MoveFileExW needs a
        // verbatim path. Only the parent is guaranteed to exist on both sides.
        let absolute = std::path::absolute(p)?;
        let extended;
        let path = if absolute.as_os_str().encode_wide().count() >= 260 {
            let parent = absolute.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            let name = absolute
                .file_name()
                .ok_or(std::io::ErrorKind::InvalidInput)?;
            extended = parent.canonicalize()?.join(name);
            &extended
        } else {
            &absolute
        };
        Ok(path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect())
    };
    let s = wide_path(src)?;
    let d = wide_path(dst)?;
    let ok = unsafe {
        MoveFileExW(
            s.as_ptr(),
            d.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ) != 0
    };
    if ok {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Returns the user's default Windows UI language identifier (`LANGID`).
pub fn user_default_ui_language() -> u16 {
    unsafe { GetUserDefaultUILanguage() }
}

/// Milliseconds elapsed since system boot (`GetTickCount64`).
pub fn tick_count_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Returns the Windows `System32` directory path, if available.
pub fn system_directory() -> Option<std::path::PathBuf> {
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 || (len as usize) >= buf.len() {
        return None;
    }
    Some(std::path::PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

/// Fills `buf` with cryptographically strong random bytes via CNG (`BCryptGenRandom`).
pub fn random_bytes(buf: &mut [u8]) -> bool {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let Ok(len) = u32::try_from(buf.len()) else {
        return false;
    };
    unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        ) == 0
    }
}

/// Checks via a Toolhelp module snapshot whether `module_name` is loaded in `pid`.
pub fn is_module_loaded(pid: u32, module_name: &str) -> bool {
    const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
    const TH32CS_SNAPMODULE32: u32 = 0x0000_0010;
    const ERROR_BAD_LENGTH: u32 = 24;
    const INVALID_HANDLE_VALUE: isize = -1;
    unsafe {
        let mut snap = INVALID_HANDLE_VALUE;
        for _ in 0..8 {
            snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
            if snap != INVALID_HANDLE_VALUE {
                break;
            }
            if GetLastError() != ERROR_BAD_LENGTH {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut me: MODULEENTRY32W = std::mem::zeroed();
        me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = false;
        if Module32FirstW(snap, &mut me) != 0 {
            loop {
                let len = me
                    .szModule
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(me.szModule.len());
                let name = String::from_utf16_lossy(&me.szModule[..len]);
                if name.eq_ignore_ascii_case(module_name) {
                    found = true;
                    break;
                }
                if Module32NextW(snap, &mut me) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::{quote_win_arg, utf16_until_nul, MODULEENTRY32W};

    #[test]
    fn module_entry_layout_matches_win64() {
        assert_eq!(std::mem::size_of::<MODULEENTRY32W>(), 1080);
    }

    #[test]
    fn utf16_until_nul_stops_at_nul_or_end() {
        assert_eq!(utf16_until_nul(&[]), "");
        assert_eq!(
            utf16_until_nul(&[b'A' as u16, b'B' as u16, 0, b'C' as u16]),
            "AB"
        );
        // Missing NUL terminator must stop cleanly at the slice bound.
        assert_eq!(utf16_until_nul(&[b'X' as u16, b'Y' as u16]), "XY");
        // Uninitialized tail bytes after NUL must never be read or turned into a slice.
        let mut raw = [std::mem::MaybeUninit::<u16>::uninit(); 4];
        raw[0].write(b'O' as u16);
        raw[1].write(b'K' as u16);
        raw[2].write(0);
        let s = unsafe { super::read_utf16_until_nul(raw.as_ptr() as *const u16, raw.len()) };
        assert_eq!(s, "OK");
    }

    #[test]
    fn quote_win_arg_follows_command_line_to_argv_rules() {
        assert_eq!(quote_win_arg(""), "\"\"");
        assert_eq!(quote_win_arg("--preview"), "--preview");
        assert_eq!(quote_win_arg("foo bar"), "\"foo bar\"");
        assert_eq!(quote_win_arg(r"C:\my dir\"), r#""C:\my dir\\""#);
        assert_eq!(quote_win_arg(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(quote_win_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_win_arg("tab\there"), "\"tab\there\"");
    }
}
