//! Thin helpers over Windows: hidden processes, elevation, registry, links.
use std::{os::windows::process::CommandExt, process::Command};
use winreg::{enums::*, RegKey, HKEY};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Out { pub code: i32, pub out: String, pub err: String }

pub fn run(exe: &str, args: &[&str]) -> Result<Out, String> {
    let o = Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null()).output().map_err(|e| format!("{exe}: {e}"))?;
    Ok(Out {
        code: o.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err: String::from_utf8_lossy(&o.stderr).into_owned(),
    })
}

/// Full path of a Windows tool, so nothing earlier on PATH can stand in for it.
pub fn system32(exe: &str) -> String {
    format!("{}\\System32\\{exe}", std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
}

pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

/// Runs a program elevated and waits. The UAC prompt is Windows' own.
pub fn run_elevated(exe: &str, args: &str) -> Result<u32, String> {
    use windows_sys::Win32::{Foundation::*, System::Threading::*, UI::Shell::*};
    let (verb, file, params) = (wide("runas"), wide(exe), wide(args));
    unsafe {
        let mut i: SHELLEXECUTEINFOW = std::mem::zeroed();
        i.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        i.fMask = SEE_MASK_NOCLOSEPROCESS;
        i.lpVerb = verb.as_ptr();
        i.lpFile = file.as_ptr();
        i.lpParameters = params.as_ptr();
        if ShellExecuteExW(&mut i) == 0 {
            return Err(if GetLastError() == ERROR_CANCELLED { "admin prompt was declined".into() } else { format!("could not start (error {})", GetLastError()) });
        }
        if i.hProcess.is_null() { return Err("no process handle".into()); }
        WaitForSingleObject(i.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(i.hProcess, &mut code);
        CloseHandle(i.hProcess);
        Ok(code)
    }
}

/// `run:tool.exe|args` starts a Windows tool from System32; anything else is a link. Callers only pass fixed text.
pub fn open(uri: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let (file, args) = match uri.strip_prefix("run:").and_then(|r| r.split_once('|')) { Some((f, a)) => (system32(f), a), None => (uri.to_string(), "") };
    let (verb, file, args) = (wide("open"), wide(&file), wide(args));
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), args.as_ptr(), std::ptr::null(), 1) };
    if r as usize > 32 { Ok(()) } else { Err(format!("Windows could not open {uri}")) }
}

/// Local check only: asks Windows for its connection state, sends nothing.
pub fn online() -> bool {
    let mut flags = 0u32;
    unsafe { windows_sys::Win32::Networking::WinInet::InternetGetConnectedState(&mut flags, 0) != 0 }
}

pub fn reg_u32(hive: HKEY, path: &str, name: &str) -> Option<u32> {
    RegKey::predef(hive).open_subkey(path).ok()?.get_value(name).ok()
}
pub fn hklm_u32(path: &str, name: &str) -> Option<u32> { reg_u32(HKEY_LOCAL_MACHINE, path, name) }
pub fn hklm_exists(path: &str) -> bool { RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(path).is_ok() }
pub fn hklm_has_value(path: &str, name: &str) -> bool {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(path).map(|k| k.get_raw_value(name).is_ok()).unwrap_or(false)
}

/// First match on PATH, ignoring the Microsoft Store stubs that only open the Store.
pub fn which(exe: &str) -> Option<String> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|p| p.join(exe))
        .find(|p| p.is_file() && !p.to_string_lossy().contains("WindowsApps"))
        .map(|p| p.to_string_lossy().into_owned())
}

/// (bytes, files). Never follows links or junctions.
pub fn dir_size(p: &std::path::Path) -> (u64, u64) {
    let (mut b, mut n) = (0, 0);
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() { stack.push(e.path()) }
            else if t.is_file() { b += e.metadata().map(|m| m.len()).unwrap_or(0); n += 1 }
        }
    }
    (b, n)
}

pub fn human(b: u64) -> String {
    let g = b as f64 / 1_073_741_824.0;
    if g >= 1.0 { format!("{g:.1} GB") } else { format!("{:.0} MB", b as f64 / 1_048_576.0) }
}

/// Brings an already open window of this app to the front. False when there is none.
pub fn show_existing(title: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, SetForegroundWindow, ShowWindow, SW_RESTORE};
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let me = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_owned()));
    let mut procs = sysinfo::System::new();
    procs.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut h = std::ptr::null_mut();
    loop {
        // Safety: plain window lookups; a stale handle only makes the calls fail.
        h = unsafe { FindWindowExW(std::ptr::null_mut(), h, std::ptr::null(), title.as_ptr()) };
        if h.is_null() { return false; }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        // A folder window can also be called "sysdeck", so check who owns it.
        if procs.process(sysinfo::Pid::from_u32(pid)).map(|p| p.name()) == me.as_deref() {
            unsafe { ShowWindow(h, SW_RESTORE); SetForegroundWindow(h); }
            return true;
        }
    }
}
