//! Slow checks. Each runs on its own thread and reports what it measured.
use crate::{fixes, model::{*, Severity::*, Domain::*}, sys::{self, human}};
use std::{collections::HashMap, path::PathBuf, sync::mpsc::Sender};
use wmi::{COMLibrary, Variant, WMIConnection};

type Row = HashMap<String, Variant>;
type Facts = Vec<(&'static str, String)>;
type Probe = fn(&mut Facts) -> Result<Vec<Finding>, String>;

pub const PROBES: &[(&str, Probe)] = &[
    ("battery", battery), ("memory", memory), ("storage", storage), ("devices", devices), ("security", security),
    ("updates", updates), ("crashes", crashes), ("system", system), ("dev", dev), ("junk", junk),
];

pub fn spawn(only: Option<&str>, tx: &Sender<Report>, wake: impl Fn() + Send + Clone + 'static) -> usize {
    let list: Vec<_> = PROBES.iter().filter(|p| only.is_none_or(|o| o == p.0)).collect();
    for (name, f) in &list {
        let (name, f, tx, wake) = (*name, *f, tx.clone(), wake.clone());
        std::thread::spawn(move || {
            let mut facts = vec![];
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut facts))).unwrap_or_else(|_| Err("check crashed".into()));
            let _ = tx.send(Report { probe: name, result, facts });
            wake();
        });
    }
    list.len()
}

fn query(ns: &str, q: &str) -> Result<Vec<Row>, String> {
    let com = COMLibrary::new().map_err(|e| e.to_string())?;
    WMIConnection::with_namespace_path(ns, com).map_err(|e| e.to_string())?.raw_query(q).map_err(|e| e.to_string())
}
fn num(r: &Row, k: &str) -> Option<u64> {
    Some(match r.get(k)? {
        Variant::UI1(v) => *v as u64, Variant::UI2(v) => *v as u64, Variant::UI4(v) => *v as u64, Variant::UI8(v) => *v,
        Variant::I1(v) => *v as u64, Variant::I2(v) => *v as u64, Variant::I4(v) => *v as u64, Variant::I8(v) => *v as u64,
        Variant::String(s) => s.trim().parse().ok()?, Variant::Bool(b) => *b as u64, _ => return None,
    })
}
fn text(r: &Row, k: &str) -> String { if let Some(Variant::String(s)) = r.get(k) { s.trim().to_string() } else { String::new() } }
fn model() -> String { query("ROOT\\CIMV2", "SELECT Model FROM Win32_ComputerSystem").ok().and_then(|r| r.first().map(|r| text(r, "Model"))).unwrap_or_default() }
fn open(label: &'static str, uri: &str) -> Action { Action::Open { label, uri: uri.into() } }

fn tag_num(xml: &str, tag: &str) -> Option<u64> {
    let s = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    xml[s..].split('<').next()?.trim().parse().ok()
}

fn battery(facts: &mut Facts) -> Result<Vec<Finding>, String> {
    let f = fixes::temp_dir().join(format!("sysdeck-battery-{}.xml", std::process::id()));
    let o = sys::run(&sys::system32("powercfg.exe"), &["/batteryreport", "/xml", "/output", &f.to_string_lossy()])?;
    let xml = std::fs::read_to_string(&f);
    let _ = std::fs::remove_file(&f);
    let Ok(xml) = xml else { return if query("ROOT\\CIMV2", "SELECT Name FROM Win32_Battery")?.is_empty() { Ok(vec![]) } else { Err(format!("battery report failed ({})", o.code)) } };
    let (Some(design), Some(full)) = (tag_num(&xml, "DesignCapacity"), tag_num(&xml, "FullChargeCapacity")) else { return Ok(vec![]) };
    if design == 0 { return Err("the battery does not report its capacity".into()); }
    let pct = full as f64 * 100.0 / design as f64;
    facts.push(("battery", format!("{pct:.0}%")));
    if pct >= 70.0 { return Ok(vec![]); }
    let m = model();
    let wh = (design as f64 / 1000.0).round();
    let part = if m.contains("7490") || m.contains("7480") { "F3YGT " } else { "" };
    Ok(vec![Finding::new("battery", if pct < 40.0 { Critical } else { Warning }, Hardware,
        format!("Battery holds {pct:.0}% of its original charge"),
        format!("{:.1} Wh left of {wh:.0} Wh. Unplugged, this PC can switch off without warning.", full as f64 / 1000.0),
        "This is what the battery reports about itself; the gauge can be wrong. Run the maker's built-in battery test first. If the case or touchpad bulges, stop using it. Keep the charger in during firmware updates.")
        .advise(Advice {
            buy: format!("{part}{wh:.0} Wh battery for {m}"),
            why: "Replaces the worn battery. Nothing in software can restore lost capacity.".into(),
            check: vec!["Match the part number printed on your present battery.".into(), format!("Capacity should be about {wh:.0} Wh, with the same connector."), "Prefer the maker's own or a well-reviewed seller. Avoid unusually cheap cells.".into()],
            query: format!("{m} battery {part}{wh:.0}Wh"),
        })])
}

fn memory(facts: &mut Facts) -> Result<Vec<Finding>, String> {
    let sticks = query("ROOT\\CIMV2", "SELECT Capacity,Speed,SMBIOSMemoryType,FormFactor FROM Win32_PhysicalMemory")?;
    let arr = query("ROOT\\CIMV2", "SELECT MemoryDevices,MaxCapacityEx FROM Win32_PhysicalMemoryArray")?;
    let gb = |b: u64| b >> 30;
    let total: u64 = sticks.iter().filter_map(|s| num(s, "Capacity")).sum();
    let s = sticks.first().ok_or("no memory modules reported")?;
    let kind = match num(s, "SMBIOSMemoryType") { Some(24) => "DDR3", Some(26) => "DDR4", Some(34) => "DDR5", Some(27 | 29 | 30 | 35) => "soldered", _ => "" };
    let sodimm = num(s, "FormFactor") == Some(12);
    let speed = num(s, "Speed").unwrap_or(0);
    let slots: u64 = arr.iter().filter_map(|a| num(a, "MemoryDevices")).sum();
    let max = arr.iter().filter_map(|a| num(a, "MaxCapacityEx")).sum::<u64>() >> 20;
    let free = slots.saturating_sub(sticks.len() as u64);
    facts.push(("ram", format!("{} GB {kind}", gb(total))));
    if gb(total) >= 16 { return Ok(vec![]); }
    let mut f = Finding::new("ram", Warning, Hardware, format!("{} GB of memory is tight for development", gb(total)),
        if free > 0 { format!("{free} of {slots} memory slots {} empty, so this is a cheap upgrade.", if free == 1 { "is" } else { "are" }) } else { "All reported slots are in use.".into() },
        format!("When memory runs out, Windows compresses it and moves it to disk, which feels like lag. This PC reports support for up to {max} GB. Two matching sticks also run faster than one."));
    if !kind.is_empty() && kind != "soldered" {
        let size = gb(num(s, "Capacity").unwrap_or(8 << 30)).max(8);
        let (n, size) = if free > 0 { (1, size) } else { (2, 8.max(size)) };
        let form = if sodimm { "SODIMM laptop memory" } else { "DIMM desktop memory" };
        f = f.advise(Advice {
            buy: format!("{n} x {size} GB {kind}-{speed} {form}"),
            why: format!("Takes this PC to {} GB.", if free > 0 { gb(total) + size } else { n * size }),
            check: vec![format!("{kind} only; other generations do not fit."), format!("Faster than {speed} also works, but runs at {speed}."), "Confirm the free slot in your model's service manual before buying.".into()],
            query: format!("{size}GB {kind} {speed} {}", if sodimm { "SODIMM laptop RAM" } else { "desktop RAM" }),
        });
    }
    Ok(vec![f])
}

fn storage(facts: &mut Facts) -> Result<Vec<Finding>, String> {
    let mut v = vec![];
    for d in query("ROOT\\Microsoft\\Windows\\Storage", "SELECT FriendlyName,MediaType,HealthStatus,Size FROM MSFT_PhysicalDisk")? {
        let name = text(&d, "FriendlyName");
        let size = num(&d, "Size").unwrap_or(0) / 1_000_000_000;
        if num(&d, "HealthStatus").is_some_and(|h| h == 1 || h == 2) {
            v.push(Finding::new(&format!("disk-{name}"), Critical, Hardware, format!("{name} reports that it is failing"),
                "Copy your files off this drive now, before anything else.", "The drive's own health check raised this warning. Drives in this state can stop working at any time.")
                .advise(Advice { buy: format!("{size} GB or larger SSD of the same type"), why: "Replaces the failing drive.".into(),
                    check: vec!["Match the form factor and interface (M.2 SATA and M.2 NVMe are not interchangeable in every laptop).".into(), "Back up first.".into()], query: format!("SSD {size}GB M.2 2280") }));
        }
    }
    let disks = sysinfo::Disks::new_with_refreshed_list();
    for d in disks.iter().filter(|d| !d.is_removable() && d.total_space() > 0) {
        let (free, total) = (d.available_space(), d.total_space());
        let m = d.mount_point().to_string_lossy().trim_end_matches('\\').to_string();
        if m == "C:" { facts.push(("disk", format!("{} free", human(free)))); }
        let pct = free * 100 / total;
        if pct < 12 || (m == "C:" && free < 15 << 30) {
            v.push(Finding::new(&format!("space-{m}"), if pct < 5 { Critical } else { Warning }, System, format!("{m} is nearly full"),
                format!("{} free of {}. Updates and builds may fail.", human(free), human(total)), "Windows needs free space for updates, the page file and temporary files. Storage settings lists what is taking the most room.")
                .act(open("Open storage", "ms-settings:storagesense")));
        }
    }
    Ok(v)
}

fn devices(_: &mut Facts) -> Result<Vec<Finding>, String> {
    let bad: Vec<_> = query("ROOT\\CIMV2", "SELECT Name,ConfigManagerErrorCode FROM Win32_PnPEntity WHERE ConfigManagerErrorCode <> 0")?
        .into_iter().filter(|d| !matches!(num(d, "ConfigManagerErrorCode"), Some(22 | 45) | None)).collect();
    if bad.is_empty() { return Ok(vec![]); }
    let mut f = Finding::new("devices", Warning, Hardware, format!("{} device{} not working", bad.len(), if bad.len() == 1 { " is" } else { "s are" }),
        bad.iter().take(3).map(|d| text(d, "Name")).collect::<Vec<_>>().join(", "), "Usually a missing or broken driver. Get it from the PC maker or Windows Update, not from a driver-updater app.")
        .act(open("Open device manager", "devmgmt.msc"));
    f.items = bad.iter().map(|d| Item { text: text(d, "Name"), note: format!("code {}", num(d, "ConfigManagerErrorCode").unwrap_or(0)), action: None }).collect();
    Ok(vec![f])
}

fn security(_: &mut Facts) -> Result<Vec<Finding>, String> {
    let mut v = vec![];
    // The Security app may be managed by another antivirus, in which case Defender is off by design.
    let other_av = query("ROOT\\SecurityCenter2", "SELECT displayName FROM AntiVirusProduct").map(|r| r.iter().any(|a| !text(a, "displayName").contains("Defender"))).unwrap_or(false);
    let d = query("ROOT\\Microsoft\\Windows\\Defender", "SELECT RealTimeProtectionEnabled,AntivirusSignatureAge FROM MSFT_MpComputerStatus")?;
    let d = d.first().ok_or("Defender gave no status")?;
    if !other_av {
        if num(d, "RealTimeProtectionEnabled") == Some(0) {
            v.push(Finding::new("defender", Critical, Security, "Virus protection is off", "Nothing is checking files as they open.", "Turn on real-time protection in Windows Security.").act(open("Open security", "windowsdefender://threat")));
        }
        if let Some(age) = num(d, "AntivirusSignatureAge").filter(|a| (4..10_000).contains(a)) {
            v.push(Finding::new("signatures", Warning, Security, format!("Virus definitions are {age} days old"), "New threats may go unnoticed.", "Definitions normally update every day through Windows Update.").act(open("Open security", "windowsdefender://threat")));
        }
    }
    const FW: &str = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy";
    let off: Vec<_> = [("StandardProfile", "private"), ("PublicProfile", "public")].iter().filter(|(k, _)| sys::hklm_u32(&format!("{FW}\\{k}"), "EnableFirewall") == Some(0)).map(|x| x.1).collect();
    if !off.is_empty() {
        v.push(Finding::new("firewall", Critical, Security, format!("Firewall is off for {} networks", off.join(" and ")), "Other devices on the network can reach open ports, including your dev servers.", "Turn it on in Windows Security. If a dev tool needs a port, allow that one tool instead.").act(open("Open firewall", "windowsdefender://network")));
    }
    if sys::hklm_u32(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled") == Some(0) {
        v.push(Finding::new("secureboot", Warning, Security, "Secure Boot is off", "Malware can load before Windows does.", "This is changed in the BIOS setup. If BitLocker is on, have your recovery key ready before you change it."));
    }
    if sys::hklm_u32(r"SYSTEM\CurrentControlSet\Control\BitLockerStatus", "BootStatus") == Some(0) {
        v.push(Finding::new("bitlocker", Info, Security, "The system drive is not encrypted", "Anyone holding this PC can read your files and keys.", "Source code, SSH keys and tokens are readable from a stolen, unencrypted drive.").act(open("Open encryption", "ms-settings:deviceencryption")));
    }
    if sys::hklm_u32(r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity", "Enabled") != Some(1) {
        v.push(Finding::new("hvci", Info, Security, "Memory integrity is off", "It blocks malicious drivers, at a small speed cost on older processors.", "Windows Security checks your drivers for conflicts before it turns this on. On an 8th-generation Intel or older, expect a small slowdown.").act(open("Open core isolation", "windowsdefender://coreisolation")));
    }
    Ok(v)
}

#[derive(Debug, PartialEq)]
pub struct Upgrade { pub name: String, pub id: String, pub from: String, pub to: String }
impl Upgrade {
    /// First version part differs. Those can change behaviour, so they are never part of "update all".
    pub fn major(&self) -> bool { let m = |s: &str| s.split(['.', ' ']).next().unwrap_or("").to_string(); m(&self.from) != m(&self.to) }
}

/// winget has no machine-readable list, so the table is cut at the header's column positions.
pub fn parse_winget(out: &str) -> Vec<Upgrade> {
    let lines: Vec<&str> = out.lines().map(|l| l.trim_end().rsplit('\r').next().unwrap_or("")).collect();
    let Some(h) = lines.windows(2).position(|w| w[1].starts_with("-----")) else { return vec![] };
    let mut cols = vec![];
    let mut prev = ' ';
    for (i, c) in lines[h].chars().enumerate() { if c != ' ' && prev == ' ' { cols.push(i) } prev = c; }
    if cols.len() < 4 { return vec![]; }
    let cut = |l: &str, a: usize, b: usize| l.chars().skip(a).take(b - a).collect::<String>().trim().to_string();
    lines[h + 2..].iter().take_while(|l| l.chars().count() > cols[3]).map(|l| Upgrade {
        name: cut(l, cols[0], cols[1]), id: cut(l, cols[1], cols[2]), from: cut(l, cols[2], cols[3]),
        to: cut(l, cols[3], cols.get(4).copied().unwrap_or(usize::MAX)),
    }).filter(|u| !u.id.is_empty() && !u.to.is_empty() && !u.id.contains([' ', '…'])).collect()
}

fn updates(_: &mut Facts) -> Result<Vec<Finding>, String> {
    let o = sys::run("winget", &["upgrade", "--source", "winget", "--disable-interactivity"])?;
    let list = parse_winget(&o.out);
    if list.is_empty() {
        // No table is only good news when winget itself was happy.
        return if o.code == 0 || o.code as u32 == 0x8A15_002B { Ok(vec![]) } else { Err(format!("winget failed (0x{:08X})", o.code)) };
    }
    let safe: Vec<String> = list.iter().filter(|u| !u.major()).map(|u| u.id.clone()).collect();
    let majors = list.len() - safe.len();
    let mut f = Finding::new("updates", if list.len() > 5 { Warning } else { Info }, System, format!("{} app{} out of date", list.len(), if list.len() == 1 { " is" } else { "s are" }),
        list.iter().take(3).map(|u| u.name.clone()).collect::<Vec<_>>().join(", "),
        if majors > 0 { format!("{majors} would jump to a new major version, which can change how the app behaves. Update those one at a time.") } else { "All of these are small version steps.".into() });
    if !safe.is_empty() { f.action = Some(Action::Upgrade { ids: safe }); }
    f.items = list.into_iter().map(|u| Item { note: format!("{} → {}{}", u.from, u.to, if u.major() { "  major" } else { "" }), action: Some(Action::Upgrade { ids: vec![u.id] }), text: u.name }).collect();
    Ok(vec![f])
}

fn events(log: &str, filter: &str) -> Result<String, String> {
    let q = format!("/q:*[System[{filter} and TimeCreated[timediff(@SystemTime) <= 2592000000]]]");
    let o = sys::run(&sys::system32("wevtutil.exe"), &["qe", log, &q, "/f:xml", "/c:200", "/rd:true"])?;
    if o.code == 0 { Ok(o.out) } else { Err(o.err.trim().into()) }
}

fn crashes(_: &mut Facts) -> Result<Vec<Finding>, String> {
    let mut v = vec![];
    let blue = events("System", "Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and (EventID=1001)")?.matches("<Event ").count();
    let power = events("System", "Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)")?.matches("<Event ").count();
    if blue > 0 {
        v.push(Finding::new("bluescreen", if blue > 2 { Critical } else { Warning }, System, format!("Windows crashed {blue} time{} in 30 days", if blue == 1 { "" } else { "s" }), "Blue-screen crashes usually point to a driver or to faulty memory.", "Update chipset, graphics and Wi-Fi drivers from the PC maker, then run Windows Memory Diagnostic.").act(open("Open reliability", "run:perfmon.exe|/rel")));
    } else if power > 0 {
        v.push(Finding::new("powerloss", Warning, System, format!("Switched off unexpectedly {power} time{} in 30 days", if power == 1 { "" } else { "s" }), "Windows was not shut down properly.", "Causes include a held power button, an empty or worn battery, overheating and a power cut."));
    }
    let xml = events("Application", "Provider[@Name='Application Error'] and (EventID=1000)")?;
    let mut n: HashMap<String, usize> = HashMap::new();
    for e in xml.split("<EventData>").skip(1) {
        if let Some(app) = e.split_once('>').and_then(|x| x.1.split('<').next()) { *n.entry(app.to_string()).or_default() += 1 }
    }
    let mut n: Vec<_> = n.into_iter().filter(|x| x.1 >= 3 && !x.0.is_empty()).collect();
    n.sort_by_key(|x| std::cmp::Reverse(x.1));
    if let Some((app, c)) = n.first() {
        let mut f = Finding::new("appcrash", Warning, System, format!("{app} crashed {c} times in 30 days"), "It keeps failing, so it is worth updating or reinstalling.", "Counted from the Windows application log.");
        f.items = n.iter().map(|x| Item { text: x.0.clone(), note: format!("{} crashes", x.1), action: None }).collect();
        v.push(f);
    }
    Ok(v)
}

fn system(facts: &mut Facts) -> Result<Vec<Finding>, String> {
    let mut v = vec![];
    facts.push(("model", model()));
    let days = sysinfo::System::uptime() / 86_400;
    if sys::hklm_exists(r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired") || sys::hklm_exists(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending") {
        v.push(Finding::new("reboot", Warning, System, "An update is waiting for a restart", "Security fixes are not active until you restart.", "Save your work, then restart from the Start menu.").act(open("Open update", "ms-settings:windowsupdate")));
    } else if sys::hklm_has_value(r"SYSTEM\CurrentControlSet\Control\Session Manager", "PendingFileRenameOperations") {
        v.push(Finding::new("reboot-files", Info, System, "A restart will finish an earlier install", "Some files are queued to be replaced at the next start.", "Not urgent. It clears by itself when you next restart."));
    } else if days >= 10 {
        v.push(Finding::new("uptime", Info, System, format!("Running for {days} days without a restart"), "Restarting clears leaked memory and stuck services.", "With Fast Startup on, Shut down does not fully restart Windows. Choose Restart."));
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    if !local.join(r"Microsoft\Windows\FileHistory\Configuration\Config1.xml").exists() && !sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing().with_processes(sysinfo::ProcessRefreshKind::nothing())).processes().values().any(|p| p.name().eq_ignore_ascii_case("OneDrive.exe")) {
        v.push(Finding::new("backup", Warning, System, "No backup of your files was found", "File History is not set up and OneDrive is not running.", "Another backup app would not be detected here; mute this if you use one. Push code to a remote, and copy documents to a drive you unplug afterwards.").act(open("Open file history", "run:control.exe|/name Microsoft.FileHistory")));
    }
    // WMI dates look like 20250408000000.000000+000
    if let Some(b) = query("ROOT\\CIMV2", "SELECT Manufacturer,SMBIOSBIOSVersion,ReleaseDate FROM Win32_BIOS")?.first() {
        let d = text(b, "ReleaseDate");
        if let (Ok(y), Ok(m)) = (d.get(0..4).unwrap_or("").parse::<i64>(), d.get(4..6).unwrap_or("").parse::<i64>()) {
            let age = now_months() - (y * 12 + m - 1);
            if age > 18 {
                let dell = text(b, "Manufacturer").contains("Dell");
                let mut f = Finding::new("bios", Info, Hardware, format!("BIOS {} is {age} months old", text(b, "SMBIOSBIOSVersion")), "There may be a newer one with security fixes. This is not known for sure.", "Only install firmware from the PC maker. Never update it on a weak battery without the charger connected.");
                if dell { f = f.act(open("Open Dell support", "https://www.dell.com/support/home")); }
                v.push(f);
            }
        }
    }
    Ok(v)
}

fn now_months() -> i64 {
    // Civil month from days since 1970 (Hinnant's algorithm).
    let z = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64 / 86_400).unwrap_or(0) + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mp = (5 * (doe - (365 * yoe + yoe / 4 - yoe / 100)) + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + z.div_euclid(146_097) * 400 + (m <= 2) as i64) * 12 + m - 1
}

fn dev(facts: &mut Facts) -> Result<Vec<Finding>, String> {
    let mut v = vec![];
    if sys::hklm_u32(r"SYSTEM\CurrentControlSet\Control\FileSystem", "LongPathsEnabled") != Some(1) {
        v.push(Finding::new("longpaths", Warning, Dev, "Paths over 260 characters fail", "Deep node_modules, Maven and Gradle folders can break builds.", "Windows supports long paths but ships with them switched off. Undo by setting LongPathsEnabled back to 0.").act(Action::EnableLongPaths));
    }
    let git = sys::which("git.exe");
    if let Some(g) = &git {
        if sys::run(g, &["config", "--get", "core.longpaths"])?.out.trim() != "true" {
            v.push(Finding::new("gitlong", Info, Dev, "Git refuses long file names", "Cloning some repositories stops with \"Filename too long\".", "Git has its own switch, separate from Windows. Undo with: git config --global --unset core.longpaths").act(Action::GitLongPaths));
        }
    }
    let old: Vec<String> = std::fs::read_dir(r"C:\Program Files\dotnet\shared\Microsoft.NETCore.App").into_iter().flatten().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.split('.').next().and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m < 8)).collect();
    if !old.is_empty() {
        v.push(Finding::new("dotnet", Info, Dev, "A .NET runtime no longer gets security fixes", format!("Installed: {}", old.join(", ")), "Remove it only if none of your apps need it. An app that does will say so when it starts.").act(open("Open apps", "ms-settings:appsfeatures")));
    }
    let mut tools = vec![];
    for (name, exe, arg) in [("git", "git.exe", "--version"), ("java", "java.exe", "-version"), ("node", "node.exe", "--version"), ("python", "python.exe", "--version"), ("cargo", "cargo.exe", "--version"), ("go", "go.exe", "version"), ("docker", "docker.exe", "--version")] {
        if let Some(p) = sys::which(exe) {
            let o = sys::run(&p, &[arg]).map(|o| o.out + &o.err).unwrap_or_default();
            tools.push(format!("{name} {}", version(&o).unwrap_or("?".into())));
        }
    }
    facts.push(("tools", tools.join("   ")));
    let h = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    let l = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let mut c: Vec<_> = [("Maven", h.join(".m2")), ("Gradle", h.join(".gradle")), ("Cargo", h.join(r".cargo\registry")), ("npm", l.join("npm-cache")), ("pip", l.join(r"pip\cache")), ("JetBrains", l.join("JetBrains"))]
        .into_iter().map(|(n, p)| (n, sys::dir_size(&p).0)).filter(|x| x.1 > 20 << 20).collect();
    c.sort_by_key(|x| std::cmp::Reverse(x.1));
    facts.push(("caches", c.iter().map(|(n, b)| format!("{n} {}", human(*b))).collect::<Vec<_>>().join("   ")));
    Ok(v)
}

/// First thing that looks like 1.2.3
fn version(s: &str) -> Option<String> {
    s.split(|c: char| !(c.is_ascii_digit() || c == '.')).map(|w| w.trim_matches('.')).find(|w| w.contains('.')).map(|w| w.split('.').take(3).collect::<Vec<_>>().join("."))
}

fn junk(_: &mut Facts) -> Result<Vec<Finding>, String> {
    let mut v = vec![];
    let (t, n) = sys::dir_size(&fixes::temp_dir());
    if t > 300 << 20 {
        v.push(Finding::new("temp", Info, System, format!("{} of temporary files", human(t)), format!("{n} files left behind by apps and installers."), format!("Folder: {}. Only files untouched for 24 hours are removed, so the amount freed can be lower.", fixes::temp_dir().display())).act(Action::CleanTemp));
    }
    if let Some(d) = fixes::dumps_dir() {
        let (b, n) = sys::dir_size(&d);
        if b > 50 << 20 {
            let mut f = Finding::new("dumps", Info, System, format!("{} of crash dumps", human(b)), format!("{n} saved crash file{}.", if n == 1 { "" } else { "s" }), format!("Folder: {}. The names show which apps crashed.", d.display())).act(Action::CleanCrashDumps);
            f.items = std::fs::read_dir(&d).into_iter().flatten().flatten().take(12).map(|e| Item { text: e.file_name().to_string_lossy().into_owned(), note: human(e.metadata().map(|m| m.len()).unwrap_or(0)), action: None }).collect();
            v.push(f);
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: &str = "\r   - \r   \\ \rName                 Id                 Version        Available\r\n--------------------------------------------------------------------\r\nGit                  Git.Git            2.45.1         2.56.1.2\r\nIntelliJ IDEA 2023.3 JetBrains.IntelliJ 2023.3.3       2025.3\r\nZoom Workplace       Zoom.Zoom.EXE      6.0.11 (39959) 7.3.0 (55624)\r\n3 upgrades available.\r\n";
    #[test]
    fn winget_table() {
        let u = parse_winget(T);
        assert_eq!(u.len(), 3);
        assert_eq!((u[0].id.as_str(), u[0].to.as_str(), u[0].major()), ("Git.Git", "2.56.1.2", false));
        assert!(u[1].major());
        assert_eq!((u[2].from.as_str(), u[2].to.as_str()), ("6.0.11 (39959)", "7.3.0 (55624)"));
    }
    #[test]
    fn winget_without_table() { assert!(parse_winget("No installed package found matching input criteria.").is_empty()); }
    #[test]
    fn versions() {
        assert_eq!(version("git version 2.56.1.windows.2").as_deref(), Some("2.56.1"));
        assert_eq!(version("openjdk version \"21.0.9\" 2025-10-21 LTS").as_deref(), Some("21.0.9"));
    }
    #[test]
    fn battery_xml() { assert_eq!(tag_num("<a><DesignCapacity>60002</DesignCapacity></a>", "DesignCapacity"), Some(60002)); }
}
