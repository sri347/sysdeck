//! Carries out an `Action`. Returns a short sentence for the log.
use crate::{model::Action, sys};
use std::{path::{Path, PathBuf}, time::{Duration, SystemTime}};

pub fn temp_dir() -> PathBuf { std::env::temp_dir() }
pub fn dumps_dir() -> Option<PathBuf> { std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("CrashDumps")) }

/// Never offered for ending: Windows goes down with them, or restarts them at once.
const PROTECTED: &[&str] = &["system", "registry", "secure system", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe",
    "services.exe", "lsass.exe", "svchost.exe", "dwm.exe", "explorer.exe", "fontdrvhost.exe", "msmpeng.exe", "memory compression",
    "sihost.exe", "ctfmon.exe", "lsaiso.exe", "spoolsv.exe", "sysdeck.exe"];
pub fn is_protected(name: &str) -> bool { PROTECTED.contains(&name.to_lowercase().as_str()) }

pub fn perform(a: &Action, say: &dyn Fn(String)) -> Result<String, String> {
    match a {
        Action::EnableLongPaths => {
            let code = sys::run_elevated(&sys::system32("reg.exe"),
                r"add HKLM\SYSTEM\CurrentControlSet\Control\FileSystem /v LongPathsEnabled /t REG_DWORD /d 1 /f")?;
            if code == 0 && sys::hklm_u32(r"SYSTEM\CurrentControlSet\Control\FileSystem", "LongPathsEnabled") == Some(1) {
                Ok("Long paths are on. Restart open apps to pick it up.".into())
            } else { Err(format!("Windows did not accept the change (code {code})")) }
        }
        Action::GitLongPaths => {
            let git = sys::which("git.exe").ok_or("Git was not found")?;
            let o = sys::run(&git, &["config", "--global", "core.longpaths", "true"])?;
            if o.code == 0 { Ok("Git now accepts long paths.".into()) } else { Err(o.err.trim().into()) }
        }
        Action::CleanTemp => Ok(clean(&temp_dir(), Duration::from_secs(86_400))),
        Action::CleanCrashDumps => Ok(clean(&dumps_dir().ok_or("no local app data folder")?, Duration::ZERO)),
        Action::Upgrade { ids } => {
            let mut failed = vec![];
            for (i, id) in ids.iter().enumerate() {
                say(format!("winget upgrade {id} ({} of {})", i + 1, ids.len()));
                let o = sys::run("winget", &["upgrade", "--id", id, "--exact", "--source", "winget", "--silent", "--disable-interactivity"])?;
                if o.code != 0 { failed.push(format!("{id} (0x{:08X})", o.code)); }
            }
            if failed.is_empty() { Ok(format!("Updated {}.", if ids.len() == 1 { ids[0].clone() } else { format!("{} apps", ids.len()) })) }
            else { Err(format!("Not updated: {}", failed.join(", "))) }
        }
        Action::EndProcess { pid, name, started } => {
            if is_protected(name) { return Err(format!("{name} belongs to Windows and is left alone")); }
            use sysinfo::{Pid, ProcessesToUpdate, System};
            let mut s = System::new();
            let p = Pid::from_u32(*pid);
            s.refresh_processes(ProcessesToUpdate::Some(&[p]), true);
            let proc = s.process(p).ok_or("It had already closed")?;
            // Process ids are reused; make sure this is still the one that was shown.
            if proc.start_time() != *started || proc.name().to_string_lossy() != *name { return Err("That process has already closed".into()); }
            if proc.kill() { Ok(format!("Ended {name} ({pid}).")) } else { Err(format!("Windows refused to end {name}")) }
        }
        Action::Open { label, uri } => sys::open(uri).map(|_| format!("{label}: done. Scan again when you have finished there.")),
    }
}

/// Deletes files older than `age` below `root`, then folders that became empty. Does not follow links.
fn clean(root: &Path, age: Duration) -> String {
    let limit = SystemTime::now() - age;
    let (mut bytes, mut kept) = (0u64, 0u32);
    fn walk(d: &Path, limit: SystemTime, bytes: &mut u64, kept: &mut u32) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let (Ok(t), p) = (e.file_type(), e.path()) else { continue };
            if t.is_dir() {
                let old = e.metadata().and_then(|m| m.modified()).map(|m| m <= limit).unwrap_or(false);
                walk(&p, limit, bytes, kept);
                if old { let _ = std::fs::remove_dir(&p); } // only succeeds when empty
            } else if t.is_file() {
                let Ok(m) = e.metadata() else { continue };
                if m.modified().map(|x| x <= limit).unwrap_or(false) {
                    if std::fs::remove_file(&p).is_ok() { *bytes += m.len() } else { *kept += 1 }
                }
            }
        }
    }
    walk(root, limit, &mut bytes, &mut kept);
    format!("Freed {}.{}", sys::human(bytes), if kept > 0 { format!(" {kept} files in use were skipped.") } else { String::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clean_keeps_recent_files_and_removes_old_ones() {
        let d = std::env::temp_dir().join(format!("sysdeck-test-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        for (f, days) in [("old.txt", 3u64), ("new.txt", 0), ("sub/old.txt", 3)] {
            let f = std::fs::File::create(d.join(f)).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400)).unwrap();
        }
        clean(&d, Duration::from_secs(86_400));
        assert!(d.join("new.txt").exists());
        assert!(!d.join("old.txt").exists() && !d.join("sub/old.txt").exists());
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn ends_only_the_process_that_was_shown() {
        let mut c = std::process::Command::new(sys::system32("PING.EXE")).args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let p = sysinfo::Pid::from_u32(c.id());
        let mut s = sysinfo::System::new();
        s.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[p]), true);
        let (name, started) = { let x = s.process(p).unwrap(); (x.name().to_string_lossy().into_owned(), x.start_time()) };
        let end = |started| perform(&Action::EndProcess { pid: c.id(), name: name.clone(), started }, &|_| {});
        assert!(end(started + 5).is_err(), "a reused id must be refused");
        assert!(end(started).is_ok());
        assert!(!c.wait().unwrap().success());
    }
    #[test]
    fn windows_processes_cannot_be_ended() {
        for n in ["lsass.exe", "CSRSS.EXE", "explorer.exe"] {
            assert!(perform(&Action::EndProcess { pid: 1, name: n.into(), started: 0 }, &|_| {}).is_err());
        }
    }
}
