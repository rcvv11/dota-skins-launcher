//! Minimal x64 PE manual mapper for `changer.dll`.
//!
//! The image is mapped as private memory (`MEM_PRIVATE`): no PEB/Ldr module entry
//! and no file-backed section. Relocations, imports, and section protections
//! are wired by the launcher; the exported `changer_init` routine runs from a
//! single remote thread and attaches.
//!
//! Imports are resolved by parsing each target system DLL's PE export table
//! directly (following PE forwarders) and confirming every resolved module is
//! mapped at the same base address in the target process. Parsing exports
//! directly avoids process-local AppCompat shims (e.g. `apphelp.dll`) that
//! `GetProcAddress` can return in the launcher process.

use std::collections::HashSet;
use std::ffi::{c_void, CString};
use std::mem::size_of;
use std::ptr;
use std::time::{Duration, Instant};

use crate::win;

type Handle = isize;

const PROCESS_CREATE_THREAD: u32 = 0x0002;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_VM_WRITE: u32 = 0x0020;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_FREE: u32 = 0x10000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE: u32 = 0x10;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const SYNCHRONIZE: u32 = 0x0010_0000;
const THREAD_ALL_ACCESS: u32 = 0x001F_FFFF;
const PAGE_SIZE: usize = 0x1000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MemoryBasicInformation {
    base_address: u64,
    allocation_base: u64,
    allocation_protect: u32,
    region_size: u64,
    state: u32,
    protect: u32,
    type_: u32,
}

#[repr(C)]
struct MapInit {
    image_base: u64,
    resource_rva: u32,
    resource_size: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn VirtualAllocEx(
        proc: Handle,
        addr: *mut c_void,
        size: usize,
        kind: u32,
        protect: u32,
    ) -> *mut c_void;
    fn VirtualFreeEx(proc: Handle, addr: *mut c_void, size: usize, kind: u32) -> i32;
    fn VirtualProtectEx(
        proc: Handle,
        addr: *mut c_void,
        size: usize,
        new_protect: u32,
        old_protect: *mut u32,
    ) -> i32;
    fn VirtualQueryEx(
        proc: Handle,
        addr: *const c_void,
        buf: *mut MemoryBasicInformation,
        len: usize,
    ) -> usize;
    fn WriteProcessMemory(
        proc: Handle,
        addr: *mut c_void,
        buf: *const c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
    fn ReadProcessMemory(
        proc: Handle,
        addr: *const c_void,
        buf: *mut c_void,
        size: usize,
        read: *mut usize,
    ) -> i32;
    fn FlushInstructionCache(proc: Handle, base: *const c_void, size: usize) -> i32;
    fn CreateRemoteThread(
        proc: Handle,
        attrs: *mut c_void,
        stack: usize,
        start: *mut c_void,
        param: *mut c_void,
        flags: u32,
        tid: *mut u32,
    ) -> Handle;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn GetExitCodeThread(h: Handle, exit_code: *mut u32) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn GetLastError() -> u32;
    fn GetModuleHandleA(name: *const u8) -> isize;
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *mut c_void;
    fn LoadLibraryA(name: *const u8) -> isize;
    fn GetProcessTimes(
        proc: Handle,
        creation: *mut [u32; 2],
        exit: *mut [u32; 2],
        kernel: *mut [u32; 2],
        user: *mut [u32; 2],
    ) -> i32;
}

type NtQueryInformationProcessFn =
    unsafe extern "system" fn(Handle, u32, *mut c_void, u32, *mut u32) -> i32;
type NtCreateThreadExFn = unsafe extern "system" fn(
    *mut Handle,
    u32,
    *mut c_void,
    Handle,
    *mut c_void,
    *mut c_void,
    u32,
    usize,
    usize,
    usize,
    *mut c_void,
) -> i32;

struct OwnedHandle(Handle);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn last_error() -> u32 {
    unsafe { GetLastError() }
}

unsafe fn ntdll_proc(name: &[u8]) -> *const c_void {
    let ntdll = GetModuleHandleW(win::wide("ntdll.dll").as_ptr());
    if ntdll == 0 {
        return ptr::null();
    }
    GetProcAddress(ntdll, name.as_ptr())
}

fn splitmix64(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Must match `GuardCookie` in `native/src/dllmain.cpp`.
fn guard_cookie(pid: u32, seed: u64) -> u64 {
    let mut s = 0x243F_6A88_85A3_08D3u64 ^ (pid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed;
    let a = splitmix64(&mut s);
    let b = splitmix64(&mut s);
    a ^ b.wrapping_add(0x94D0_49BB_1331_11EB)
}

/// Must match `GuardAddress` in `native/src/dllmain.cpp`.
fn guard_address(pid: u32, slot: u32, seed: u64) -> u64 {
    const GUARD_BASE: u64 = 0x0000_2000_0000_0000;
    let mut s = 0x243F_6A88_85A3_08D3u64 ^ (pid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed;
    let h = splitmix64(&mut s);
    let index = ((h & 0xFFFF) + slot as u64) & 0xFFFF;
    GUARD_BASE + (index << 16)
}

fn process_seed(proc: Handle, pid: u32) -> u64 {
    let mut create = [0u32; 2];
    let mut exit = [0u32; 2];
    let mut kernel = [0u32; 2];
    let mut user = [0u32; 2];
    let ok = unsafe { GetProcessTimes(proc, &mut create, &mut exit, &mut kernel, &mut user) };
    if ok != 0 {
        (u64::from(create[1]) << 32) | u64::from(create[0])
    } else {
        u64::from(pid) ^ 0x9E37_79B9_7F4A_7C15
    }
}

/// True if an active copy holds the per-PID guard page (no named kernel object).
pub fn session_active(pid: u32) -> bool {
    let raw_proc = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw_proc == 0 {
        return false;
    }
    let _proc = OwnedHandle(raw_proc);
    let seed = process_seed(raw_proc, pid);
    let cookie = guard_cookie(pid, seed);
    for slot in 0..64u32 {
        let addr = guard_address(pid, slot, seed);
        let mut buf = [0u8; 8];
        let mut got = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                raw_proc,
                addr as *const c_void,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut got,
            )
        };
        if ok != 0 && got == buf.len() && u64::from_le_bytes(buf) == cookie {
            return true;
        }
    }
    false
}

/// Polls the target's loader list until every core engine DLL the mapped
/// image hooks synchronously on attach is present.
pub fn wait_for_modules(pid: u32, modules: &[&str], timeout: Duration) -> Result<(), String> {
    let raw_proc = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw_proc == 0 {
        return Err(crate::trf!(
            "нет доступа к dota2.exe (ошибка {})",
            "no access to dota2.exe (error {})",
            last_error()
        ));
    }
    let _proc = OwnedHandle(raw_proc);
    let remote = Remote { proc: raw_proc };
    let peb = process_peb(raw_proc)?;
    let wanted: Vec<String> = modules.iter().map(|m| m.to_ascii_lowercase()).collect();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(mods) = walk_modules(&remote, peb) {
            if wanted
                .iter()
                .all(|w| mods.list.iter().any(|m| &m.name == w))
            {
                return Ok(());
            }
        }
        if unsafe { WaitForSingleObject(raw_proc, 0) } == WAIT_OBJECT_0 {
            return Err(crate::tr!(
                "dota2.exe закрылась до загрузки движка",
                "dota2.exe exited while waiting for engine modules"
            )
            .into());
        }
        if Instant::now() >= deadline {
            return Err(crate::trf!(
                "модули движка ({}) не загрузились за {} с",
                "engine modules ({}) did not load within {} s",
                wanted.join(", "),
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// --- Local PE parsing -------------------------------------------------------

fn rd_u16(d: &[u8], off: usize) -> Result<u16, String> {
    let end = off
        .checked_add(2)
        .ok_or_else(|| format!("PE offset overflow at {off:#x}"))?;
    d.get(off..end)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| format!("truncated PE at {off:#x}"))
}

fn rd_u32(d: &[u8], off: usize) -> Result<u32, String> {
    let end = off
        .checked_add(4)
        .ok_or_else(|| format!("PE offset overflow at {off:#x}"))?;
    d.get(off..end)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| format!("truncated PE at {off:#x}"))
}

fn rd_u64(d: &[u8], off: usize) -> Result<u64, String> {
    let end = off
        .checked_add(8)
        .ok_or_else(|| format!("PE offset overflow at {off:#x}"))?;
    d.get(off..end)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| format!("truncated PE at {off:#x}"))
}

fn rd_cstr(d: &[u8], off: usize) -> Result<String, String> {
    let rest = d
        .get(off..)
        .ok_or_else(|| format!("string RVA {off:#x} out of range"))?;
    let len = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| format!("unterminated string at {off:#x}"))?;
    String::from_utf8(rest[..len].to_vec())
        .map_err(|_| format!("non-UTF-8 import name at {off:#x}"))
}

fn validate_dir_range(name: &str, rva: u32, size: u32, image_len: usize) -> Result<(), String> {
    if rva == 0 && size == 0 {
        return Ok(());
    }
    let end = (rva as usize)
        .checked_add(size as usize)
        .ok_or_else(|| format!("{name} directory overflow"))?;
    if end > image_len {
        return Err(format!("{name} directory out of image bounds"));
    }
    Ok(())
}

struct PeSection {
    va: usize,
    size: usize,
    characteristics: u32,
}

struct PeImage {
    image: Vec<u8>,
    preferred_base: u64,
    size_of_image: usize,
    size_of_headers: usize,
    header_wipe_len: usize,
    sections: Vec<PeSection>,
    export_rva: u32,
    export_size: u32,
    import_rva: u32,
    resource_rva: u32,
    resource_size: u32,
    reloc_rva: u32,
    reloc_size: u32,
}

impl PeImage {
    fn from_file(bytes: &[u8]) -> Result<Self, String> {
        if bytes.get(0..2) != Some(b"MZ") {
            return Err("not a PE file: missing MZ header".into());
        }
        let lfanew = rd_u32(bytes, 0x3C)? as usize;
        let pe_sig_end = lfanew
            .checked_add(4)
            .ok_or("not a PE file: e_lfanew overflow")?;
        if bytes.get(lfanew..pe_sig_end) != Some(b"PE\0\0") {
            return Err("not a PE file: missing PE signature".into());
        }
        let coff = pe_sig_end;
        if rd_u16(bytes, coff)? != 0x8664 {
            return Err("DLL is not x86-64".into());
        }
        let num_sections = rd_u16(bytes, coff + 2)? as usize;
        let opt_size = rd_u16(bytes, coff + 16)? as usize;
        let opt = coff + 20;
        if opt_size < 112 {
            return Err("PE optional header too small".into());
        }
        if rd_u16(bytes, opt)? != 0x20B {
            return Err("DLL is not PE32+".into());
        }
        let preferred_base = rd_u64(bytes, opt + 24)?;
        let size_of_image = rd_u32(bytes, opt + 56)? as usize;
        let size_of_headers = rd_u32(bytes, opt + 60)? as usize;
        if size_of_image == 0 || size_of_headers > size_of_image || size_of_headers > bytes.len() {
            return Err("invalid PE header sizes".into());
        }
        let num_dirs = (rd_u32(bytes, opt + 108)? as usize).min(16);
        let dir_at = |index: usize| -> (u32, u32) {
            if index >= num_dirs {
                return (0, 0);
            }
            let at = opt + 112 + index * 8;
            if at + 8 > opt + opt_size {
                return (0, 0);
            }
            (
                rd_u32(bytes, at).unwrap_or(0),
                rd_u32(bytes, at + 4).unwrap_or(0),
            )
        };
        let (export_rva, export_size) = dir_at(0);
        let (import_rva, _import_size) = dir_at(1);
        let (resource_rva, resource_size) = dir_at(2);
        let (reloc_rva, reloc_size) = dir_at(5);

        validate_dir_range("export", export_rva, export_size, size_of_image)?;
        if import_rva != 0 {
            validate_dir_range("import", import_rva, 20, size_of_image)?;
        }
        validate_dir_range("resource", resource_rva, resource_size, size_of_image)?;
        validate_dir_range("relocation", reloc_rva, reloc_size, size_of_image)?;

        let sec_table = opt
            .checked_add(opt_size)
            .ok_or("section table offset overflow")?;
        let sec_table_end = num_sections
            .checked_mul(40)
            .and_then(|n| sec_table.checked_add(n))
            .ok_or("section table size overflow")?;
        if sec_table_end > bytes.len() {
            return Err("truncated PE section table".into());
        }

        let mut sections = Vec::with_capacity(num_sections);
        let mut first_section_va = usize::MAX;
        for i in 0..num_sections {
            let at = sec_table + i * 40;
            let vsize = rd_u32(bytes, at + 8)? as usize;
            let va = rd_u32(bytes, at + 12)? as usize;
            let raw_size = rd_u32(bytes, at + 16)? as usize;
            let characteristics = rd_u32(bytes, at + 36)?;
            if va > 0 && va < first_section_va {
                first_section_va = va;
            }
            sections.push(PeSection {
                va,
                size: if vsize > 0 { vsize } else { raw_size },
                characteristics,
            });
        }
        if first_section_va < size_of_headers {
            return Err("PE first section overlaps headers".into());
        }
        let header_wipe_len = if first_section_va == usize::MAX {
            size_of_headers
        } else {
            first_section_va.min(size_of_image)
        };

        let mut image = vec![0u8; size_of_image];
        image[..size_of_headers].copy_from_slice(&bytes[..size_of_headers]);
        for i in 0..num_sections {
            let at = sec_table + i * 40;
            let raw_size = rd_u32(bytes, at + 16)? as usize;
            let raw_ptr = rd_u32(bytes, at + 20)? as usize;
            let va = rd_u32(bytes, at + 12)? as usize;
            if raw_size == 0 || va >= size_of_image || raw_ptr >= bytes.len() {
                continue;
            }
            let n = raw_size.min(size_of_image - va).min(bytes.len() - raw_ptr);
            image[va..va + n].copy_from_slice(&bytes[raw_ptr..raw_ptr + n]);
        }

        Ok(Self {
            image,
            preferred_base,
            size_of_image,
            size_of_headers,
            header_wipe_len,
            sections,
            export_rva,
            export_size,
            import_rva,
            resource_rva,
            resource_size,
            reloc_rva,
            reloc_size,
        })
    }
}

#[derive(Clone, Copy)]
enum ExportQuery<'a> {
    Name(&'a str),
    Ordinal(u16),
}

enum ExportTarget {
    Rva(u32),
    Forwarder(String),
}

/// Parses an export by name or ordinal from an in-memory PE image, returning
/// either an RVA inside `image` or a PE forwarder string (`DLL.Symbol`).
fn lookup_export_in_image(
    image: &[u8],
    export_rva: u32,
    export_size: u32,
    query: ExportQuery<'_>,
) -> Result<ExportTarget, String> {
    let label = match query {
        ExportQuery::Name(s) => s.to_string(),
        ExportQuery::Ordinal(o) => format!("#{o}"),
    };
    if export_rva == 0 || export_size == 0 {
        return Err(format!("export {label} not found: no export directory"));
    }
    let export_end = export_rva
        .checked_add(export_size)
        .ok_or_else(|| format!("export {label}: export directory overflow"))?;
    if (export_end as usize) > image.len() {
        return Err(format!("export {label}: export directory out of range"));
    }
    let exp = export_rva as usize;
    let ordinal_base = rd_u32(image, exp + 0x10)? as usize;
    let num_funcs = rd_u32(image, exp + 0x14)? as usize;
    let num_names = rd_u32(image, exp + 0x18)? as usize;
    let funcs = rd_u32(image, exp + 0x1C)? as usize;
    let names = rd_u32(image, exp + 0x20)? as usize;
    let ords = rd_u32(image, exp + 0x24)? as usize;

    let func_idx = match query {
        ExportQuery::Ordinal(ord) => {
            let ord = ord as usize;
            let idx = ord
                .checked_sub(ordinal_base)
                .ok_or_else(|| format!("export {label}: ordinal below base {ordinal_base}"))?;
            if idx >= num_funcs {
                return Err(format!("export {label}: ordinal index {idx} out of range"));
            }
            idx
        }
        ExportQuery::Name(wanted) => {
            let mut found = None;
            for i in 0..num_names {
                let name_off = i
                    .checked_mul(4)
                    .and_then(|o| names.checked_add(o))
                    .ok_or("export names table overflow")?;
                let name_rva = rd_u32(image, name_off)? as usize;
                if rd_cstr(image, name_rva)? != wanted {
                    continue;
                }
                let ord_off = i
                    .checked_mul(2)
                    .and_then(|o| ords.checked_add(o))
                    .ok_or("export ordinals table overflow")?;
                let ordinal = rd_u16(image, ord_off)? as usize;
                if ordinal >= num_funcs {
                    return Err(format!("export {wanted}: ordinal {ordinal} out of range"));
                }
                found = Some(ordinal);
                break;
            }
            found.ok_or_else(|| format!("export {wanted} not found"))?
        }
    };

    let func_off = func_idx
        .checked_mul(4)
        .and_then(|o| funcs.checked_add(o))
        .ok_or("export functions table overflow")?;
    let rva = rd_u32(image, func_off)?;
    if rva == 0 {
        return Err(format!("export {label} is empty"));
    }
    // A PE forwarder points to an ASCII string inside the export directory itself.
    if rva >= export_rva && rva < export_end {
        let fwd = rd_cstr(image, rva as usize)?;
        return Ok(ExportTarget::Forwarder(fwd));
    }
    if (rva as usize) >= image.len() {
        return Err(format!("export {label}: RVA {rva:#x} out of range"));
    }
    Ok(ExportTarget::Rva(rva))
}

fn find_export(
    image: &[u8],
    export_rva: u32,
    export_size: u32,
    wanted: &str,
) -> Result<u32, String> {
    match lookup_export_in_image(image, export_rva, export_size, ExportQuery::Name(wanted))? {
        ExportTarget::Rva(rva) => Ok(rva),
        ExportTarget::Forwarder(_) => Err(format!("export {wanted} is a forwarder or empty")),
    }
}

/// Inspects a mapped x64 PE module in the current process and returns its
/// `(size_of_image, export_rva, export_size)`.
unsafe fn loaded_module_export_dir(module: isize) -> Result<(usize, u32, u32), String> {
    if module == 0 {
        return Err("null module handle".into());
    }
    let base = module as *const u8;
    let header = std::slice::from_raw_parts(base, PAGE_SIZE);
    if header.get(0..2) != Some(b"MZ") {
        return Err(format!("module {module:#x} missing MZ header"));
    }
    let lfanew = rd_u32(header, 0x3C)? as usize;
    let sig_end = lfanew
        .checked_add(4)
        .ok_or("loaded module e_lfanew overflow")?;
    if header.get(lfanew..sig_end) != Some(b"PE\0\0") {
        return Err(format!("module {module:#x} missing PE signature"));
    }
    let opt = sig_end + 20;
    if rd_u16(header, opt)? != 0x20B {
        return Err(format!("module {module:#x} is not PE32+"));
    }
    let size_of_image = rd_u32(header, opt + 56)? as usize;
    let num_dirs = rd_u32(header, opt + 108)? as usize;
    if size_of_image == 0 || num_dirs == 0 {
        return Err(format!("module {module:#x} has no export directory"));
    }
    let export_rva = rd_u32(header, opt + 112)?;
    let export_size = rd_u32(header, opt + 116)?;
    Ok((size_of_image, export_rva, export_size))
}

fn parse_forwarder(fwd: &str) -> Result<(String, String), String> {
    let (mod_part, sym_part) = fwd
        .rsplit_once('.')
        .ok_or_else(|| format!("malformed PE forwarder: {fwd}"))?;
    if mod_part.is_empty() || sym_part.is_empty() {
        return Err(format!("malformed PE forwarder: {fwd}"));
    }
    let dll = if mod_part.to_ascii_lowercase().ends_with(".dll") {
        mod_part.to_string()
    } else {
        format!("{mod_part}.dll")
    };
    Ok((dll, sym_part.to_string()))
}

/// Resolves an export directly from a loaded module's PE export directory
/// (never calling `GetProcAddress`, which Windows AppCompat may shim to
/// `apphelp.dll` in the launcher process).
fn resolve_pe_export<F>(
    module: isize,
    query: ExportQuery<'_>,
    ensure_dll: &mut F,
) -> Result<u64, String>
where
    F: FnMut(&str) -> Result<isize, String>,
{
    let mut cur_mod = module;
    let mut owned_name: Option<String> = None;
    let mut cur_ord: Option<u16> = match query {
        ExportQuery::Name(s) => {
            owned_name = Some(s.to_string());
            None
        }
        ExportQuery::Ordinal(o) => Some(o),
    };
    for _ in 0..16 {
        let (size_of_image, export_rva, export_size) =
            unsafe { loaded_module_export_dir(cur_mod)? };
        let img = unsafe { std::slice::from_raw_parts(cur_mod as *const u8, size_of_image) };
        let q = match (cur_ord, owned_name.as_deref()) {
            (Some(o), _) => ExportQuery::Ordinal(o),
            (None, Some(s)) => ExportQuery::Name(s),
            _ => return Err("empty export query".into()),
        };
        match lookup_export_in_image(img, export_rva, export_size, q)? {
            ExportTarget::Rva(rva) => return Ok((cur_mod as u64).wrapping_add(rva as u64)),
            ExportTarget::Forwarder(fwd) => {
                let (next_dll, next_sym) = parse_forwarder(&fwd)?;
                cur_mod = ensure_dll(&next_dll)?;
                if let Some(ord_str) = next_sym.strip_prefix('#') {
                    let ord: u16 = ord_str
                        .parse()
                        .map_err(|_| format!("invalid forwarded ordinal in {fwd}"))?;
                    cur_ord = Some(ord);
                    owned_name = None;
                } else {
                    cur_ord = None;
                    owned_name = Some(next_sym);
                }
            }
        }
    }
    Err("PE export forwarder chain too deep".into())
}

fn apply_relocations(pe: &mut PeImage, delta: i64) -> Result<(), String> {
    if delta == 0 {
        return Ok(());
    }
    if pe.reloc_rva == 0 || pe.reloc_size == 0 {
        return Err("DLL has no relocations and cannot be moved from its preferred base".into());
    }
    let start = pe.reloc_rva as usize;
    let end = start
        .checked_add(pe.reloc_size as usize)
        .ok_or("relocation directory overflow")?
        .min(pe.image.len());
    let mut off = start;
    while off + 8 <= end {
        let page = rd_u32(&pe.image, off)? as usize;
        let block = rd_u32(&pe.image, off + 4)? as usize;
        if block < 8 || off + block > end {
            return Err(format!("malformed relocation block at +{off:#x}"));
        }
        let count = (block - 8) / 2;
        for i in 0..count {
            let entry = rd_u16(&pe.image, off + 8 + i * 2)? as usize;
            let kind = entry >> 12;
            let rva = page
                .checked_add(entry & 0x0FFF)
                .ok_or("relocation RVA overflow")?;
            match kind {
                0 => {}
                10 => {
                    let rva_end = rva.checked_add(8).ok_or("relocation RVA overflow")?;
                    if rva_end > pe.image.len() {
                        return Err(format!("relocation RVA {rva:#x} out of range"));
                    }
                    let old = rd_u64(&pe.image, rva)?;
                    let new = (old as i64).wrapping_add(delta) as u64;
                    pe.image[rva..rva_end].copy_from_slice(&new.to_le_bytes());
                }
                _ => return Err(format!("unsupported relocation type {kind}")),
            }
        }
        off += block;
    }
    Ok(())
}

// --- Target memory & modules ------------------------------------------------

struct Remote {
    proc: Handle,
}

impl Remote {
    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let mut got = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                self.proc,
                addr as *const c_void,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut got,
            )
        };
        if ok == 0 || got != buf.len() {
            return Err(format!(
                "ReadProcessMemory({addr:#x}, {}): error {}",
                buf.len(),
                last_error()
            ));
        }
        Ok(())
    }

    fn read_u16(&self, addr: u64) -> Result<u16, String> {
        let mut b = [0u8; 2];
        self.read(addr, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn read_u32(&self, addr: u64) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.read(addr, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn read_u64(&self, addr: u64) -> Result<u64, String> {
        let mut b = [0u8; 8];
        self.read(addr, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }
}

fn write_remote(proc: Handle, addr: u64, data: &[u8]) -> Result<(), String> {
    let mut done = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            proc,
            addr as *mut c_void,
            data.as_ptr().cast(),
            data.len(),
            &mut done,
        )
    };
    if ok == 0 || done != data.len() {
        return Err(format!(
            "WriteProcessMemory({addr:#x}, {}): error {}",
            data.len(),
            last_error()
        ));
    }
    Ok(())
}

#[derive(Clone)]
struct Module {
    base: u64,
    size: u64,
    name: String,
}

struct TargetModules {
    list: Vec<Module>,
    bases: HashSet<u64>,
}

impl TargetModules {
    fn contains_addr(&self, addr: u64) -> bool {
        self.list
            .iter()
            .any(|m| addr >= m.base && addr < m.base.saturating_add(m.size))
    }
}

fn process_peb(proc: Handle) -> Result<u64, String> {
    let f = unsafe { ntdll_proc(b"NtQueryInformationProcess\0") };
    if f.is_null() {
        return Err("ntdll!NtQueryInformationProcess not found".into());
    }
    let query: NtQueryInformationProcessFn = unsafe { std::mem::transmute(f) };
    let mut pbi = [0u8; 48];
    let mut ret = 0u32;
    let status = unsafe {
        query(
            proc,
            0, // ProcessBasicInformation
            pbi.as_mut_ptr().cast(),
            pbi.len() as u32,
            &mut ret,
        )
    };
    if status != 0 {
        return Err(format!(
            "NtQueryInformationProcess failed: status {status:#x}"
        ));
    }
    Ok(u64::from_le_bytes(pbi[8..16].try_into().unwrap()))
}

fn walk_modules(remote: &Remote, peb: u64) -> Result<TargetModules, String> {
    let ldr = remote.read_u64(peb + 0x18)?;
    if ldr == 0 {
        return Err("target PEB has no loader data".into());
    }
    let head = ldr + 0x20; // InMemoryOrderModuleList
    let mut link = remote.read_u64(head)?;
    let mut list = Vec::new();
    let mut bases = HashSet::new();
    for _ in 0..2048 {
        if link == 0 || link == head {
            break;
        }
        let entry = link.wrapping_sub(0x10); // InMemoryOrderLinks offset
        let base = remote.read_u64(entry + 0x30)?;
        let size = remote.read_u32(entry + 0x40)? as u64;
        if base != 0 && bases.insert(base) && size != 0 {
            let mut name = String::new();
            if let (Ok(len), Ok(buf)) =
                (remote.read_u16(entry + 0x58), remote.read_u64(entry + 0x60))
            {
                let len = len as usize;
                if (2..=520).contains(&len) && buf != 0 {
                    let mut raw = vec![0u8; len & !1];
                    if remote.read(buf, &mut raw).is_ok() {
                        let units: Vec<u16> = raw
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes(*c))
                            .collect();
                        name = String::from_utf16_lossy(&units).to_ascii_lowercase();
                    }
                }
            }
            list.push(Module { base, size, name });
        }
        let next = remote.read_u64(link)?;
        if next == link {
            break;
        }
        link = next;
    }
    if bases.is_empty() {
        return Err("target module list is empty".into());
    }
    Ok(TargetModules { list, bases })
}

/// Waits briefly for a newly-started target to finish early PEB/Ldr setup
/// (`kernel32.dll` loaded) and retries transient list-walk errors while the
/// target loader mutates `InMemoryOrderModuleList`.
fn walk_modules_ready(
    remote: &Remote,
    peb: u64,
    timeout: Duration,
) -> Result<TargetModules, String> {
    let k32_base = unsafe { GetModuleHandleW(win::wide("kernel32.dll").as_ptr()) } as u64;
    let deadline = Instant::now() + timeout;
    loop {
        let last_err = match walk_modules(remote, peb) {
            Ok(mods) if k32_base == 0 || mods.bases.contains(&k32_base) => return Ok(mods),
            Ok(_) => "target has not finished loading kernel32.dll yet".into(),
            Err(e) => e,
        };
        if unsafe { WaitForSingleObject(remote.proc, 0) } == WAIT_OBJECT_0 {
            return Err("target process exited before loader initialization finished".into());
        }
        if Instant::now() >= deadline {
            return Err(last_err);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Tries to reserve the image within +-1.5 GB of an engine module so a 5-byte
/// `jmp rel32` reaches our callbacks. Scans outward from the module (nearest
/// free region first) instead of from the bottom of the acceptable window.
fn try_alloc_near_side(proc: Handle, size: usize, ref_base: u64, upward: bool) -> *mut c_void {
    const MAX_DIST: u64 = 0x6000_0000;
    const GRAN: u64 = 0x10000;
    const MIN_ADDR: u64 = 0x10000;
    const MAX_ADDR: u64 = 0x7FFF_FFFF_0000;
    let lo = ref_base.saturating_sub(MAX_DIST).max(MIN_ADDR);
    let hi = ref_base.saturating_add(MAX_DIST).min(MAX_ADDR);
    let mbi_size = size_of::<MemoryBasicInformation>();

    if upward {
        let mut addr = ref_base.saturating_add(GRAN - 1) & !(GRAN - 1);
        while addr < hi {
            let mut mbi = MemoryBasicInformation::default();
            let got = unsafe { VirtualQueryEx(proc, addr as *const c_void, &mut mbi, mbi_size) };
            if got != mbi_size || mbi.region_size == 0 {
                break;
            }
            let base = mbi.base_address;
            let next = base.saturating_add(mbi.region_size);
            if mbi.state == MEM_FREE {
                let start = ((base + GRAN - 1) & !(GRAN - 1)).max(addr);
                let end = next.min(hi);
                if end > start && (end - start) >= size as u64 {
                    let p = unsafe {
                        VirtualAllocEx(
                            proc,
                            start as *mut c_void,
                            size,
                            MEM_COMMIT | MEM_RESERVE,
                            PAGE_READWRITE,
                        )
                    };
                    if !p.is_null() {
                        return p;
                    }
                }
            }
            if next <= addr {
                break;
            }
            addr = next;
        }
        return ptr::null_mut();
    }

    let mut probe = ref_base.saturating_sub(GRAN) & !(GRAN - 1);
    while probe >= lo {
        let mut mbi = MemoryBasicInformation::default();
        let got = unsafe { VirtualQueryEx(proc, probe as *const c_void, &mut mbi, mbi_size) };
        if got != mbi_size || mbi.region_size == 0 {
            break;
        }
        let base = mbi.base_address;
        let next = base.saturating_add(mbi.region_size);
        if mbi.state == MEM_FREE {
            let region_hi = next.min(ref_base).min(hi);
            if region_hi >= size as u64 {
                let cand = (region_hi - size as u64) & !(GRAN - 1);
                if cand >= base.max(lo) && cand.saturating_add(size as u64) <= next {
                    let p = unsafe {
                        VirtualAllocEx(
                            proc,
                            cand as *mut c_void,
                            size,
                            MEM_COMMIT | MEM_RESERVE,
                            PAGE_READWRITE,
                        )
                    };
                    if !p.is_null() {
                        return p;
                    }
                }
            }
        }
        if base <= lo || base == 0 {
            break;
        }
        probe = base.saturating_sub(GRAN);
    }
    ptr::null_mut()
}

fn alloc_image_near(proc: Handle, modules: &TargetModules, size: usize) -> *mut c_void {
    let Some(ref_mod) = modules
        .list
        .iter()
        .find(|m| m.name == "resourcesystem.dll")
        .or_else(|| {
            modules
                .list
                .iter()
                .find(|m| m.base >= 0x10000 && m.size > 0)
        })
    else {
        return ptr::null_mut();
    };
    let above = try_alloc_near_side(proc, size, ref_mod.base, true);
    if !above.is_null() {
        return above;
    }
    try_alloc_near_side(proc, size, ref_mod.base, false)
}

fn create_remote_thread(
    proc: Handle,
    start: *mut c_void,
    param: *mut c_void,
) -> Result<OwnedHandle, String> {
    let f = unsafe { ntdll_proc(b"NtCreateThreadEx\0") };
    if !f.is_null() {
        let create: NtCreateThreadExFn = unsafe { std::mem::transmute(f) };
        let mut h: Handle = 0;
        let status = unsafe {
            create(
                &mut h,
                THREAD_ALL_ACCESS,
                ptr::null_mut(),
                proc,
                start,
                param,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
            )
        };
        if status == 0 && h != 0 {
            return Ok(OwnedHandle(h));
        }
    }
    let h =
        unsafe { CreateRemoteThread(proc, ptr::null_mut(), 0, start, param, 0, ptr::null_mut()) };
    if h == 0 {
        return Err(format!("CreateRemoteThread: error {}", last_error()));
    }
    Ok(OwnedHandle(h))
}

fn wait_thread(thread: &OwnedHandle, timeout_ms: u32) -> Result<u32, String> {
    let wait = unsafe { WaitForSingleObject(thread.0, timeout_ms) };
    if wait == WAIT_TIMEOUT {
        return Err(format!("remote thread did not finish in {timeout_ms} ms"));
    }
    if wait != WAIT_OBJECT_0 {
        return Err(format!("WaitForSingleObject: wait {wait:#x}"));
    }
    let mut code = 0u32;
    if unsafe { GetExitCodeThread(thread.0, &mut code) } == 0 {
        return Err(format!("GetExitCodeThread: error {}", last_error()));
    }
    Ok(code)
}

/// Loads an import DLL in the launcher process and returns its handle once the
/// same module base is confirmed to exist in the target.
fn ensure_import_module(
    remote: &Remote,
    peb: u64,
    modules: &mut TargetModules,
    dll: &str,
) -> Result<isize, String> {
    let cname = CString::new(dll).map_err(|_| format!("import DLL name contains NUL: {dll}"))?;
    let mut local = unsafe { GetModuleHandleA(cname.as_ptr().cast()) };
    if local == 0 {
        local = unsafe { LoadLibraryA(cname.as_ptr().cast()) };
    }
    if local == 0 {
        return Err(format!(
            "LoadLibraryA({dll}) failed: error {}",
            last_error()
        ));
    }
    let base = local as u64;
    if !modules.bases.contains(&base) {
        // Rare: the DLL is not loaded in the target yet. Load it there with a
        // one-shot remote LoadLibraryA call, then re-walk the module list.
        let name_bytes = cname.as_bytes_with_nul();
        let mem = unsafe {
            VirtualAllocEx(
                remote.proc,
                ptr::null_mut(),
                name_bytes.len(),
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if mem.is_null() {
            return Err(format!(
                "VirtualAllocEx for import name: error {}",
                last_error()
            ));
        }
        let mut safe_to_free = true;
        let load_res = (|| -> Result<(), String> {
            write_remote(remote.proc, mem as u64, name_bytes)?;
            let k32 = unsafe { GetModuleHandleW(win::wide("kernel32.dll").as_ptr()) };
            let load_lib_addr =
                resolve_pe_export(k32, ExportQuery::Name("LoadLibraryA"), &mut |_| {
                    Err("unexpected forwarder for kernel32!LoadLibraryA".into())
                })?;
            if !modules.contains_addr(load_lib_addr) {
                return Err(format!(
                    "target has no valid LoadLibraryA address for loading {dll}"
                ));
            }
            let thread = create_remote_thread(remote.proc, load_lib_addr as *mut c_void, mem)?;
            safe_to_free = false;
            wait_thread(&thread, 15_000)?;
            safe_to_free = true;
            Ok(())
        })();
        if safe_to_free {
            unsafe { VirtualFreeEx(remote.proc, mem, 0, MEM_RELEASE) };
        }
        load_res?;
        *modules = walk_modules_ready(remote, peb, Duration::from_millis(500))?;
        if !modules.bases.contains(&base) {
            return Err(format!(
                "{dll}: launcher module base {base:#x} is not the target's base (cannot reuse import addresses)"
            ));
        }
    }
    Ok(local)
}

fn zero_image_range(image: &mut [u8], start: usize, len: usize) {
    if start >= image.len() || len == 0 {
        return;
    }
    let end = start.saturating_add(len).min(image.len());
    image[start..end].fill(0);
}

fn resolve_imports(
    remote: &Remote,
    peb: u64,
    pe: &mut PeImage,
    modules: &mut TargetModules,
) -> Result<(), String> {
    if pe.import_rva == 0 {
        return Ok(());
    }
    let mut desc = pe.import_rva as usize;
    let mut scrub: Vec<(usize, usize)> = Vec::new();
    loop {
        let oft = rd_u32(&pe.image, desc)?;
        let name_rva = rd_u32(&pe.image, desc + 12)?;
        let ft = rd_u32(&pe.image, desc + 16)?;
        if oft == 0 && name_rva == 0 && ft == 0 {
            scrub.push((desc, 20));
            break;
        }
        if name_rva == 0 || ft == 0 {
            return Err(format!("malformed import descriptor at RVA {desc:#x}"));
        }
        scrub.push((desc, 20));
        let dll = rd_cstr(&pe.image, name_rva as usize)?;
        scrub.push((name_rva as usize, dll.len() + 1));
        let module = ensure_import_module(remote, peb, modules, &dll)?;
        let thunk_base = if oft != 0 { oft } else { ft } as usize;
        let iat_base = ft as usize;
        let mut i = 0usize;
        loop {
            let thunk_off = i
                .checked_mul(8)
                .and_then(|o| thunk_base.checked_add(o))
                .ok_or_else(|| format!("{dll}: import thunk offset overflow"))?;
            let entry = rd_u64(&pe.image, thunk_off)?;
            if entry == 0 {
                if oft != 0 && thunk_base != iat_base {
                    scrub.push((thunk_off, 8));
                }
                break;
            }
            let mut hint_name_span: Option<(usize, usize)> = None;
            let (label, addr) = if entry & (1u64 << 63) != 0 {
                let ord = (entry & 0xFFFF) as u16;
                let addr = resolve_pe_export(module, ExportQuery::Ordinal(ord), &mut |fwd_dll| {
                    ensure_import_module(remote, peb, modules, fwd_dll)
                })
                .map_err(|e| format!("{dll}!#{ord}: {e}"))?;
                (format!("#{ord}"), addr)
            } else {
                let name_off = usize::try_from(entry)
                    .ok()
                    .and_then(|e| e.checked_add(2))
                    .ok_or_else(|| format!("{dll}: import name RVA overflow"))?;
                let fn_name = rd_cstr(&pe.image, name_off)?;
                hint_name_span = Some((entry as usize, 2 + fn_name.len() + 1));
                let addr = resolve_pe_export(module, ExportQuery::Name(&fn_name), &mut |fwd_dll| {
                    ensure_import_module(remote, peb, modules, fwd_dll)
                })
                .map_err(|e| format!("{dll}!{fn_name}: {e}"))?;
                (fn_name, addr)
            };
            if !modules.contains_addr(addr) {
                return Err(format!(
                    "{dll}!{label}: resolved address {addr:#x} is not mapped in the target"
                ));
            }
            let iat_off = i
                .checked_mul(8)
                .and_then(|o| iat_base.checked_add(o))
                .ok_or_else(|| format!("{dll}: IAT offset overflow"))?;
            let iat_end = iat_off
                .checked_add(8)
                .ok_or_else(|| format!("{dll}: IAT offset overflow"))?;
            if iat_end > pe.image.len() {
                return Err(format!("{dll}: import address table out of range"));
            }
            pe.image[iat_off..iat_end].copy_from_slice(&addr.to_le_bytes());
            if oft != 0 && thunk_base != iat_base {
                scrub.push((thunk_off, 8));
            }
            if let Some(span) = hint_name_span {
                scrub.push(span);
            }
            i += 1;
        }
        desc = desc
            .checked_add(20)
            .ok_or("import directory offset overflow")?;
        if desc.checked_add(20).is_none_or(|end| end > pe.image.len()) {
            return Err("import directory is not terminated".into());
        }
    }
    // After resolution only the IAT is needed: erase descriptors, INT entries
    // and import names so no DLL/function-name strings remain in the image.
    for (start, len) in scrub {
        zero_image_range(&mut pe.image, start, len);
    }
    Ok(())
}

fn section_protection(characteristics: u32) -> u32 {
    const MEM_EXECUTE: u32 = 0x2000_0000;
    const MEM_READ: u32 = 0x4000_0000;
    const MEM_WRITE: u32 = 0x8000_0000;
    let exec = characteristics & MEM_EXECUTE != 0;
    let read = characteristics & MEM_READ != 0;
    let write = characteristics & MEM_WRITE != 0;
    match (exec, read, write) {
        (true, true, true) => PAGE_EXECUTE_READWRITE,
        (true, true, false) => PAGE_EXECUTE_READ,
        (true, false, _) => PAGE_EXECUTE,
        (false, true, true) | (false, false, true) => PAGE_READWRITE,
        (false, true, false) => PAGE_READONLY,
        _ => PAGE_NOACCESS,
    }
}

fn protect_image(proc: Handle, base: u64, pe: &PeImage) -> Result<(), String> {
    let pages = pe.size_of_image.div_ceil(PAGE_SIZE);
    let mut prot = vec![PAGE_READWRITE; pages];
    let header_pages = pe.size_of_headers.div_ceil(PAGE_SIZE).min(pages);
    for p in prot.iter_mut().take(header_pages) {
        *p = PAGE_READONLY;
    }
    for sec in &pe.sections {
        let want = section_protection(sec.characteristics);
        let start = sec.va / PAGE_SIZE;
        let end = sec
            .va
            .saturating_add(sec.size)
            .div_ceil(PAGE_SIZE)
            .min(pages);
        for p in prot.iter_mut().take(end).skip(start) {
            *p = want;
        }
    }
    let mut i = 0usize;
    while i < pages {
        let cur = prot[i];
        let mut j = i + 1;
        while j < pages && prot[j] == cur {
            j += 1;
        }
        let addr = (base + (i * PAGE_SIZE) as u64) as *mut c_void;
        let size = (j - i) * PAGE_SIZE;
        let mut old = 0u32;
        if unsafe { VirtualProtectEx(proc, addr, size, cur, &mut old) } == 0 {
            return Err(format!(
                "VirtualProtectEx({:#x}, {:#x}, {cur:#x}): error {}",
                base + (i * PAGE_SIZE) as u64,
                size,
                last_error()
            ));
        }
        i = j;
    }
    Ok(())
}

/// Zeroes the PE headers in the remote process after `_CRT_INIT` finishes so
/// MinGW's `_pei386_runtime_relocator` still sees a valid MZ/NT header during startup.
fn wipe_remote_headers(proc: Handle, base: u64, len: usize) -> Result<(), String> {
    if len == 0 {
        return Ok(());
    }
    let mut old = 0u32;
    if unsafe { VirtualProtectEx(proc, base as *mut c_void, len, PAGE_READWRITE, &mut old) } == 0 {
        return Err(format!("VirtualProtectEx(wipe): error {}", last_error()));
    }
    let zeros = vec![0u8; len];
    let write_res = write_remote(proc, base, &zeros);
    let mut dummy = 0u32;
    unsafe { VirtualProtectEx(proc, base as *mut c_void, len, old, &mut dummy) };
    write_res
}

/// Maps `bytes` into `pid` and runs `changer_init`.
/// Validates that `bytes` is a well-formed x86-64 PE image exporting `changer_init`.
pub fn validate_image(bytes: &[u8]) -> Result<(), String> {
    let pe = PeImage::from_file(bytes)?;
    let _ = find_export(&pe.image, pe.export_rva, pe.export_size, "changer_init")?;
    Ok(())
}

pub fn inject_image(pid: u32, bytes: &[u8]) -> Result<(), String> {
    let mut pe = PeImage::from_file(bytes)?;
    let init_rva = find_export(&pe.image, pe.export_rva, pe.export_size, "changer_init")?;

    let raw_proc = unsafe {
        OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_READ
                | PROCESS_VM_WRITE
                | SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw_proc == 0 {
        return Err(crate::trf!(
            "нет доступа к dota2.exe (ошибка {})",
            "no access to dota2.exe (error {})",
            last_error()
        ));
    }
    let _proc = OwnedHandle(raw_proc);
    let remote = Remote { proc: raw_proc };
    let peb = process_peb(raw_proc)?;
    let mut modules = walk_modules_ready(&remote, peb, Duration::from_secs(5))?;

    let mut base_ptr = alloc_image_near(raw_proc, &modules, pe.size_of_image);
    if base_ptr.is_null() {
        base_ptr = unsafe {
            VirtualAllocEx(
                raw_proc,
                ptr::null_mut(),
                pe.size_of_image,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
    }
    if base_ptr.is_null() {
        return Err(crate::trf!(
            "VirtualAllocEx: ошибка {}",
            "VirtualAllocEx: error {}",
            last_error()
        ));
    }
    let base = base_ptr as u64;

    let mut thread_started = false;
    let mut thread_exit: Option<u32> = None;
    let result = (|| -> Result<(), String> {
        let delta = (base as i64).wrapping_sub(pe.preferred_base as i64);
        // Relocations first: the loader overwrites the IAT afterwards, so a
        // relocation entry covering an IAT slot must never shift the patched value.
        apply_relocations(&mut pe, delta)?;
        resolve_imports(&remote, peb, &mut pe, &mut modules)?;
        // The in-memory image is never loader-registered: its export names are
        // not needed after the mapper resolved `changer_init`.
        zero_image_range(
            &mut pe.image,
            pe.export_rva as usize,
            pe.export_size as usize,
        );

        // `MapInit` lives in the unused header gap (past SizeOfHeaders, before
        // the first section) so no extra RW allocation exists. The whole header
        // page is wiped as soon as `changer_init` returns.
        let init_off = (pe.size_of_headers + 0xF) & !0xF;
        let init_end = init_off
            .checked_add(size_of::<MapInit>())
            .ok_or("MapInit header offset overflow")?;
        if init_end > pe.header_wipe_len || init_end > pe.size_of_image {
            return Err("not enough header space for MapInit".into());
        }
        write_remote(raw_proc, base, &pe.image)?;
        let init = MapInit {
            image_base: base,
            resource_rva: pe.resource_rva,
            resource_size: pe.resource_size,
        };
        let init_bytes = unsafe {
            std::slice::from_raw_parts((&init as *const MapInit).cast::<u8>(), size_of::<MapInit>())
        };
        let init_addr = base + init_off as u64;
        write_remote(raw_proc, init_addr, init_bytes)?;
        protect_image(raw_proc, base, &pe)?;
        unsafe { FlushInstructionCache(raw_proc, base as *const c_void, pe.size_of_image) };

        let start = (base + init_rva as u64) as *mut c_void;
        let thread = create_remote_thread(raw_proc, start, init_addr as *mut c_void)?;
        thread_started = true;
        let code = wait_thread(&thread, 30_000)?;
        thread_exit = Some(code);
        // 0 = attached, 2 = another mapped copy already attached in this PID.
        if code == 0 {
            let _ = wipe_remote_headers(raw_proc, base, pe.header_wipe_len);
            return Ok(());
        }
        if code == 2 {
            return Ok(());
        }
        // Failures after _CRT_INIT leave the image mapped (atexit state points
        // into it); wipe the PE headers anyway before reporting the error.
        if code != 1 {
            let _ = wipe_remote_headers(raw_proc, base, pe.header_wipe_len);
        }
        Err(crate::trf!(
            "changer_init завершился с кодом {code}",
            "changer_init returned code {code}"
        ))
    })();

    if !thread_started {
        unsafe { VirtualFreeEx(raw_proc, base_ptr, 0, MEM_RELEASE) };
    } else if let Some(code) = thread_exit {
        // Exit codes 1 and 2 return before _CRT_INIT takes effect.
        if matches!(code, 1 | 2) {
            unsafe { VirtualFreeEx(raw_proc, base_ptr, 0, MEM_RELEASE) };
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u64(buf: &mut [u8], off: usize, v: u64) {
        buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// Builds a minimal valid PE32+ x64 file with `.text`, `.edata`, `.reloc`.
    fn synthetic_pe(export_func_rva: u32, reloc_kind: u16) -> Vec<u8> {
        let mut file = vec![0u8; 0x1000];
        file[0..2].copy_from_slice(b"MZ");
        let lfanew = 0x80usize;
        put_u32(&mut file, 0x3C, lfanew as u32);
        file[lfanew..lfanew + 4].copy_from_slice(b"PE\0\0");

        let coff = lfanew + 4;
        put_u16(&mut file, coff, 0x8664); // AMD64
        put_u16(&mut file, coff + 2, 3); // 3 sections
        let opt_size = 240usize;
        put_u16(&mut file, coff + 16, opt_size as u16);

        let opt = coff + 20;
        put_u16(&mut file, opt, 0x20B); // PE32+
        put_u64(&mut file, opt + 24, 0x0000_0001_8000_0000); // ImageBase
        put_u32(&mut file, opt + 56, 0x4000); // SizeOfImage
        put_u32(&mut file, opt + 60, 0x400); // SizeOfHeaders
        put_u32(&mut file, opt + 108, 16); // NumberOfRvaAndSizes

        // Dir 0: Export table in section 1 (RVA 0x2000, size 0x100)
        put_u32(&mut file, opt + 112, 0x2000);
        put_u32(&mut file, opt + 116, 0x100);
        // Dir 5: Reloc table in section 2 (RVA 0x3000, size 0x0C)
        put_u32(&mut file, opt + 112 + 5 * 8, 0x3000);
        put_u32(&mut file, opt + 116 + 5 * 8, 0x0C);

        let sec = opt + opt_size;
        // Section 0: .text @ VA 0x1000, raw 0x400..0x600
        put_u32(&mut file, sec + 8, 0x200);
        put_u32(&mut file, sec + 12, 0x1000);
        put_u32(&mut file, sec + 16, 0x200);
        put_u32(&mut file, sec + 20, 0x400);
        put_u32(&mut file, sec + 36, 0x6000_0020);
        put_u64(&mut file, 0x410, 0x0000_0001_8000_1234);

        // Section 1: .edata @ VA 0x2000, raw 0x600..0x800
        put_u32(&mut file, sec + 40 + 8, 0x100);
        put_u32(&mut file, sec + 40 + 12, 0x2000);
        put_u32(&mut file, sec + 40 + 16, 0x100);
        put_u32(&mut file, sec + 40 + 20, 0x600);
        put_u32(&mut file, sec + 40 + 36, 0x4000_0040);
        // IMAGE_EXPORT_DIRECTORY at raw 0x600 (RVA 0x2000)
        put_u32(&mut file, 0x600 + 0x14, 1); // NumberOfFunctions
        put_u32(&mut file, 0x600 + 0x18, 1); // NumberOfNames
        put_u32(&mut file, 0x600 + 0x1C, 0x2040); // AddressOfFunctions
        put_u32(&mut file, 0x600 + 0x20, 0x2050); // AddressOfNames
        put_u32(&mut file, 0x600 + 0x24, 0x2060); // AddressOfNameOrdinals
        put_u32(&mut file, 0x640, export_func_rva);
        put_u32(&mut file, 0x650, 0x2070);
        put_u16(&mut file, 0x660, 0);
        file[0x670..0x67D].copy_from_slice(b"changer_init\0");

        // Section 2: .reloc @ VA 0x3000, raw 0x800..0x900
        put_u32(&mut file, sec + 80 + 8, 0x100);
        put_u32(&mut file, sec + 80 + 12, 0x3000);
        put_u32(&mut file, sec + 80 + 16, 0x100);
        put_u32(&mut file, sec + 80 + 20, 0x800);
        put_u32(&mut file, sec + 80 + 36, 0x4200_0040);
        // One relocation block for page 0x1000, size 12: entry at +0x10 + one 0-padding entry.
        put_u32(&mut file, 0x800, 0x1000);
        put_u32(&mut file, 0x804, 12);
        put_u16(&mut file, 0x808, (reloc_kind << 12) | 0x0010);
        put_u16(&mut file, 0x80A, 0);

        file
    }

    #[test]
    fn find_export_accepts_before_and_after_edata_and_rejects_forwarder() {
        // Export before .edata (.text at 0x1020)
        let pe = PeImage::from_file(&synthetic_pe(0x1020, 10)).unwrap();
        assert_eq!(
            find_export(&pe.image, pe.export_rva, pe.export_size, "changer_init").unwrap(),
            0x1020
        );

        // Regression: export located AFTER .edata (0x3080) must be accepted.
        let pe_after = PeImage::from_file(&synthetic_pe(0x3080, 10)).unwrap();
        assert_eq!(
            find_export(
                &pe_after.image,
                pe_after.export_rva,
                pe_after.export_size,
                "changer_init"
            )
            .unwrap(),
            0x3080
        );

        // Regression: forwarder RVA pointing inside .edata (0x2080) must be rejected.
        let pe_fwd = PeImage::from_file(&synthetic_pe(0x2080, 10)).unwrap();
        assert!(find_export(
            &pe_fwd.image,
            pe_fwd.export_rva,
            pe_fwd.export_size,
            "changer_init"
        )
        .is_err());

        // Zero RVA and OOB RVA must be rejected.
        let pe_zero = PeImage::from_file(&synthetic_pe(0, 10)).unwrap();
        assert!(find_export(
            &pe_zero.image,
            pe_zero.export_rva,
            pe_zero.export_size,
            "changer_init"
        )
        .is_err());
        let pe_oob = PeImage::from_file(&synthetic_pe(0x5000, 10)).unwrap();
        assert!(find_export(
            &pe_oob.image,
            pe_oob.export_rva,
            pe_oob.export_size,
            "changer_init"
        )
        .is_err());

        // OOB ordinal must be rejected.
        let mut raw = synthetic_pe(0x1020, 10);
        put_u16(&mut raw, 0x660, 5);
        let pe_ord = PeImage::from_file(&raw).unwrap();
        assert!(find_export(
            &pe_ord.image,
            pe_ord.export_rva,
            pe_ord.export_size,
            "changer_init"
        )
        .is_err());
    }

    #[test]
    fn apply_relocations_shifts_dir64_and_rejects_unknown_kind() {
        let mut pe = PeImage::from_file(&synthetic_pe(0x1020, 10)).unwrap();
        apply_relocations(&mut pe, 0x0000_0002_0000_0000).unwrap();
        assert_eq!(rd_u64(&pe.image, 0x1010).unwrap(), 0x0000_0003_8000_1234);

        apply_relocations(&mut pe, -0x0000_0001_0000_0000).unwrap();
        assert_eq!(rd_u64(&pe.image, 0x1010).unwrap(), 0x0000_0002_8000_1234);

        // Unsupported relocation kind (3 = HIGHLOW) must fail.
        let mut pe_bad = PeImage::from_file(&synthetic_pe(0x1020, 3)).unwrap();
        assert!(apply_relocations(&mut pe_bad, 0x1000).is_err());
    }

    #[test]
    fn pe_parser_rejects_invalid_headers_and_oob_directories() {
        assert!(PeImage::from_file(b"not a pe").is_err());
        let mut bad_dir = synthetic_pe(0x1020, 10);
        // Point .rsrc directory past SizeOfImage.
        let opt = 0x80 + 4 + 20;
        put_u32(&mut bad_dir, opt + 112 + 2 * 8, 0x3F00);
        put_u32(&mut bad_dir, opt + 116 + 2 * 8, 0x200);
        assert!(PeImage::from_file(&bad_dir).is_err());
    }

    #[test]
    fn header_wipe_covers_gap_before_first_section() {
        let pe = PeImage::from_file(&synthetic_pe(0x1020, 10)).unwrap();
        assert_eq!(pe.size_of_headers, 0x400);
        assert_eq!(pe.sections[0].va, 0x1000);
        assert_eq!(pe.header_wipe_len, 0x1000);
        let init_off = (pe.size_of_headers + 0xF) & !0xF;
        assert!(init_off + size_of::<MapInit>() <= pe.header_wipe_len);

        // Regression: a section overlapping SizeOfHeaders must be rejected.
        let mut bad = synthetic_pe(0x1020, 10);
        let sec = 0x80 + 4 + 20 + 240;
        put_u32(&mut bad, sec + 12, 0x200);
        assert!(PeImage::from_file(&bad).is_err());
    }

    #[test]
    fn section_protection_maps_rwx_bits() {
        const X: u32 = 0x2000_0000;
        const R: u32 = 0x4000_0000;
        const W: u32 = 0x8000_0000;
        assert_eq!(section_protection(X | R | W), PAGE_EXECUTE_READWRITE);
        assert_eq!(section_protection(X | R), PAGE_EXECUTE_READ);
        assert_eq!(section_protection(X), PAGE_EXECUTE);
        assert_eq!(section_protection(R | W), PAGE_READWRITE);
        assert_eq!(section_protection(R), PAGE_READONLY);
        assert_eq!(section_protection(0), PAGE_NOACCESS);
    }

    #[test]
    #[ignore = "requires a running dota2.exe and dist/changer.dll"]
    fn live_inject_dota_smoke() {
        let pid = *crate::win::find_processes("dota2.exe")
            .first()
            .expect("dota2.exe is not running");
        let bytes = std::fs::read("dist/changer.dll").expect("dist/changer.dll missing");
        if !session_active(pid) {
            wait_for_modules(
                pid,
                &["resourcesystem.dll", "tier0.dll"],
                Duration::from_secs(30),
            )
            .expect("engine modules did not load");
            inject_image(pid, &bytes).expect("inject_image failed");
        }
        assert!(session_active(pid), "guard cookie not found after inject");
    }

    #[test]
    fn guard_cookie_and_slots_are_per_pid_seed_and_stable() {
        let seed = 0x1122_3344_5566_7788u64;
        let c42 = guard_cookie(42, seed);
        assert_ne!(c42, guard_cookie(100, seed));
        assert_ne!(guard_cookie(100, seed), guard_cookie(101, seed));
        assert_ne!(c42, guard_cookie(42, seed ^ 1));
        assert_eq!(c42, guard_cookie(42, seed));
        for pid in [0, 42, 4242, u32::MAX] {
            let a0 = guard_address(pid, 0, seed);
            assert_eq!(a0 & 0xFFFF, 0);
            assert!((0x10000..0x0000_7FFF_FFFF_0000).contains(&a0));
            for slot in 1..64u32 {
                assert_ne!(guard_address(pid, slot, seed), a0);
                assert_eq!(guard_address(pid, slot, seed) & 0xFFFF, 0);
            }
            assert_eq!(guard_address(pid, 7, seed), guard_address(pid, 7, seed));
            assert_ne!(guard_address(pid, 7, seed), guard_address(pid, 7, seed ^ 1));
        }
    }

    #[test]
    fn parse_forwarder_handles_dll_names_and_ordinals() {
        assert_eq!(
            parse_forwarder("NTDLL.RtlAcquireSRWLockExclusive").unwrap(),
            ("NTDLL.dll".into(), "RtlAcquireSRWLockExclusive".into())
        );
        assert_eq!(
            parse_forwarder("api-ms-win-core-synch-l1-2-0.InitOnceExecuteOnce").unwrap(),
            (
                "api-ms-win-core-synch-l1-2-0.dll".into(),
                "InitOnceExecuteOnce".into()
            )
        );
        assert_eq!(
            parse_forwarder("KERNELBASE.dll.#42").unwrap(),
            ("KERNELBASE.dll".into(), "#42".into())
        );
        assert!(parse_forwarder("no_dot").is_err());
        assert!(parse_forwarder(".leading").is_err());
        assert!(parse_forwarder("trailing.").is_err());
    }

    #[test]
    fn resolve_pe_export_bypasses_apphelp_shims_and_follows_forwarders() {
        let mut load_local = |dll: &str| -> Result<isize, String> {
            let cname = CString::new(dll).unwrap();
            let h = unsafe { LoadLibraryA(cname.as_ptr().cast()) };
            if h == 0 {
                Err(format!("LoadLibraryA({dll}) failed"))
            } else {
                Ok(h)
            }
        };

        // Direct USER32 export must land inside USER32.dll itself (never apphelp.dll).
        let user32 = load_local("user32.dll").unwrap();
        let (u32_size, _, _) = unsafe { loaded_module_export_dir(user32).unwrap() };
        let gwtpid = resolve_pe_export(
            user32,
            ExportQuery::Name("GetWindowThreadProcessId"),
            &mut load_local,
        )
        .unwrap();
        let u32_base = user32 as u64;
        assert!(
            gwtpid >= u32_base && gwtpid < u32_base + u32_size as u64,
            "GetWindowThreadProcessId {gwtpid:#x} must reside inside user32.dll [{u32_base:#x}..{:#x})",
            u32_base + u32_size as u64
        );

        // Forwarded exports across NTDLL, ApiSet -> KERNELBASE, and ApiSet -> UCRTBASE.
        let k32 = load_local("kernel32.dll").unwrap();
        let ntdll = load_local("ntdll.dll").unwrap();
        let (nt_size, _, _) = unsafe { loaded_module_export_dir(ntdll).unwrap() };
        let srw = resolve_pe_export(
            k32,
            ExportQuery::Name("AcquireSRWLockExclusive"),
            &mut load_local,
        )
        .unwrap();
        assert!(srw >= ntdll as u64 && srw < ntdll as u64 + nt_size as u64);

        let kbase = load_local("kernelbase.dll").unwrap();
        let (kb_size, _, _) = unsafe { loaded_module_export_dir(kbase).unwrap() };
        let init_once = resolve_pe_export(
            k32,
            ExportQuery::Name("InitOnceExecuteOnce"),
            &mut load_local,
        )
        .unwrap();
        assert!(init_once >= kbase as u64 && init_once < kbase as u64 + kb_size as u64);

        let ucrt = load_local("api-ms-win-crt-heap-l1-1-0.dll").unwrap();
        let (ucrt_size, _, _) = unsafe { loaded_module_export_dir(ucrt).unwrap() };
        let malloc_addr =
            resolve_pe_export(ucrt, ExportQuery::Name("malloc"), &mut load_local).unwrap();
        assert!(malloc_addr >= ucrt as u64 && malloc_addr < ucrt as u64 + ucrt_size as u64);
    }
}
