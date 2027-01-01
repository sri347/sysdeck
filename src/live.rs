//! The flight recorder: samples the PC every two seconds and remembers what caused a slowdown.
use crate::{fixes, sys};
use std::{collections::{HashMap, VecDeque}, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}, time::{Duration, Instant}};
use sysinfo::{Networks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

pub const KEEP: usize = 150; // five minutes
const TICK: Duration = Duration::from_secs(2);

#[derive(Clone, Default)]
pub struct App { pub name: String, pub cpu: f32, pub ram: u64, pub io: u64, pub procs: u32 }
#[derive(Clone)]
pub struct Port { pub port: u16, pub local_only: bool, pub pid: u32, pub name: String, pub started: u64 }
#[derive(Clone)]
pub struct Spike { pub at: Instant, pub clock: String, pub what: String, pub why: String }

#[derive(Default, Clone)]
pub struct Live {
    pub cpu: VecDeque<f32>, pub ram: VecDeque<f32>,
    pub ram_used: u64, pub ram_total: u64, pub io: u64, pub net_down: u64, pub net_up: u64,
    pub apps: Vec<App>, pub ports: Vec<Port>, pub hidden_ports: usize, pub spikes: VecDeque<Spike>, pub samples: u64,
}

/// A name people recognise, for the few Windows processes that are always near the top.
pub fn friendly(name: &str) -> &str {
    match name.to_lowercase().as_str() {
        "svchost.exe" => "Windows services",
        "msmpeng.exe" => "Defender antivirus",
        "searchhost.exe" => "Windows Search box",
        "memory compression" => "Compressed memory",
        "explorer.exe" => "File Explorer and desktop",
        "dwm.exe" => "Window drawing",
        _ => name.trim_end_matches(".exe"),
    }
}

/// Plain words for processes people see but do not recognise.
pub fn explain(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "msmpeng.exe" => "Defender is scanning files",
        "searchindexer.exe" | "searchprotocolhost.exe" | "searchfilterhost.exe" => "Windows Search is indexing files",
        "tiworker.exe" | "trustedinstaller.exe" => "Windows is installing an update",
        "mousocoreworker.exe" | "usoclient.exe" => "Windows is looking for updates",
        "wmiprvse.exe" => "an app is asking Windows for system details",
        "compattelrunner.exe" => "Windows is collecting compatibility data",
        "memory compression" => "memory is short, so Windows is compressing it",
        "java.exe" | "javaw.exe" | "idea64.exe" => "a Java build, server or IDE is busy",
        "node.exe" => "a Node build or server is busy",
        "rustc.exe" | "cargo.exe" => "a Rust build is running",
        "system" => "drivers or disk activity",
        "" => "a protected Windows process, often Defender or an update",
        _ => "",
    }
}

fn clock() -> String {
    #[repr(C)] #[derive(Default)] struct St { y: u16, mo: u16, dw: u16, d: u16, h: u16, mi: u16, s: u16, ms: u16 }
    #[link(name = "kernel32")] extern "system" { fn GetLocalTime(t: *mut St); }
    let mut t = St::default();
    unsafe { GetLocalTime(&mut t) };
    format!("{:02}:{:02}", t.h, t.mi)
}

pub fn start(shared: Arc<Mutex<Live>>, idle: Arc<AtomicBool>, wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut s = System::new();
        let mut nets = Networks::new_with_refreshed_list();
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32;
        let (mut tick, mut busy) = (0u64, 0u32);
        let mut last = Instant::now();
        loop {
            s.refresh_cpu_usage();
            s.refresh_memory();
            s.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cpu().with_memory().with_disk_usage());
            nets.refresh(true);
            let secs = last.elapsed().as_secs_f64().max(0.5);
            last = Instant::now();

            let mut apps: HashMap<String, App> = HashMap::new();
            for p in s.processes().values() {
                let name = owner(&s, p.pid());
                if name.is_empty() || name.eq_ignore_ascii_case("System Idle Process") { continue; }
                let a = apps.entry(name.clone()).or_insert_with(|| App { name, ..Default::default() });
                let d = p.disk_usage();
                a.cpu += p.cpu_usage() / cores;
                a.ram += p.memory();
                a.io += ((d.read_bytes + d.written_bytes) as f64 / secs) as u64;
                a.procs += 1;
            }
            let mut apps: Vec<App> = apps.into_values().collect();
            let cpu = s.global_cpu_usage().clamp(0.0, 100.0);
            let ram = s.used_memory() as f32 * 100.0 / s.total_memory().max(1) as f32;
            let io: u64 = apps.iter().map(|a| a.io).sum();
            // The first sample has no earlier one to compare with, so its rates mean nothing.
            let ready = tick > 0;

            let mut spike = None;
            if ready {
                busy = if cpu > 85.0 { busy + 1 } else { 0 };
                if busy == 2 {
                    let seen: f32 = apps.iter().map(|a| a.cpu).sum();
                    let top = apps.iter().max_by(|a, b| a.cpu.total_cmp(&b.cpu)).cloned().unwrap_or_default();
                    // Windows hides the usage of protected processes from normal apps. Say so instead of blaming the wrong one.
                    let (who, name) = if seen < cpu * 0.5 { ("a protected process".to_string(), String::new()) } else { (format!("{} {:.0}%", friendly(&top.name), top.cpu), top.name) };
                    spike = Some((format!("Processor {cpu:.0}%: {who}"), explain(&name).to_string()));
                } else if ram > 92.0 && tick % 30 == 1 {
                    let top = apps.iter().max_by_key(|a| a.ram).cloned().unwrap_or_default();
                    spike = Some((format!("Memory {ram:.0}%: {} {}", friendly(&top.name), sys::human(top.ram)), "Windows is moving memory to disk".into()));
                } else if io > 80 << 20 && tick % 5 == 1 {
                    let top = apps.iter().max_by_key(|a| a.io).cloned().unwrap_or_default();
                    spike = Some((format!("Disk {}/s: {}", sys::human(io), friendly(&top.name)), explain(&top.name).to_string()));
                }
            }
            apps.sort_by_key(|a| std::cmp::Reverse(a.ram));
            let ports = (tick % 5 == 0).then(|| ports(&s));
            {
                let mut l = shared.lock().unwrap();
                if ready { push(&mut l.cpu, cpu); push(&mut l.ram, ram); l.io = io; }
                l.ram_used = s.used_memory();
                l.ram_total = s.total_memory();
                l.net_down = (nets.values().map(|n| n.received()).sum::<u64>() as f64 / secs) as u64;
                l.net_up = (nets.values().map(|n| n.transmitted()).sum::<u64>() as f64 / secs) as u64;
                l.apps = apps;
                if let Some((p, hidden)) = ports { l.ports = p; l.hidden_ports = hidden; }
                if let Some((what, why)) = spike {
                    l.spikes.push_front(Spike { at: Instant::now(), clock: clock(), what, why });
                    l.spikes.truncate(40);
                }
                l.samples += 1;
            }
            if !idle.load(Ordering::Relaxed) { wake(); }
            tick += 1;
            std::thread::sleep(if tick == 1 { Duration::from_millis(600) } else { TICK });
        }
    });
}

fn push(q: &mut VecDeque<f32>, v: f32) { q.push_back(v); while q.len() > KEEP { q.pop_front(); } }

/// Web-view helpers are charged to the app that opened them, which Task Manager's process list does not make obvious.
fn owner(s: &System, pid: Pid) -> String {
    let Some(mut p) = s.process(pid) else { return String::new() };
    for _ in 0..8 {
        if !p.name().eq_ignore_ascii_case("msedgewebview2.exe") { break; }
        match p.parent().and_then(|x| s.process(x)) { Some(x) => p = x, None => break }
    }
    p.name().to_string_lossy().into_owned()
}

pub fn parse_netstat(out: &str) -> Vec<(u16, bool, u32)> {
    let mut v: Vec<(u16, bool, u32)> = out.lines().filter_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        // The state word is translated by Windows; a listening socket always has remote port 0.
        if w.len() != 5 || w[0] != "TCP" || !w[2].ends_with(":0") { return None; }
        let (ip, port) = w[1].rsplit_once(':')?;
        Some((port.parse().ok()?, ip.starts_with("127.") || ip == "[::1]", w[4].parse().ok()?))
    }).collect();
    v.sort();
    // One row per port and process; reachable from outside wins over local only.
    v.dedup_by(|b, a| a.0 == b.0 && a.2 == b.2);
    v
}

fn ports(s: &System) -> (Vec<Port>, usize) {
    let Ok(o) = sys::run(&sys::system32("netstat.exe"), &["-ano"]) else { return (vec![], 0) };
    let all = parse_netstat(&o.out);
    let n = all.len();
    let v: Vec<Port> = all.into_iter().filter_map(|(port, local_only, pid)| {
        let p = s.process(Pid::from_u32(pid))?;
        let name = p.name().to_string_lossy().into_owned();
        // Session 0 holds services. A normal app cannot end those, so do not offer to.
        let service = p.session_id().is_none_or(|s| s.as_u32() == 0);
        (!service && !fixes::is_protected(&name)).then_some(Port { port, local_only, pid, name, started: p.start_time() })
    }).collect();
    let hidden = n - v.len();
    (v, hidden)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn netstat() {
        let t = "  TCP    0.0.0.0:8080   0.0.0.0:0   LISTENING  42\n  TCP    [::]:8080   [::]:0   LISTENING  42\n  TCP    127.0.0.1:5432  0.0.0.0:0  ABHÖREN  7\n  TCP  10.0.0.2:51000  1.2.3.4:443  ESTABLISHED  9\n  UDP  0.0.0.0:53  *:*  3\n";
        assert_eq!(parse_netstat(t), vec![(5432, true, 7), (8080, false, 42)]);
    }
}
