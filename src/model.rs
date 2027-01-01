//! Shared types: what a problem is, and what can be done about it.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity { Critical, Warning, Info }

impl Severity {
    pub fn tag(self) -> &'static str {
        match self { Self::Critical => "CRIT", Self::Warning => "WARN", Self::Info => "INFO" }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Domain { Hardware, System, Security, Dev }

impl Domain {
    pub const ALL: [Domain; 4] = [Self::Hardware, Self::System, Self::Security, Self::Dev];
    pub fn name(self) -> &'static str {
        match self { Self::Hardware => "Hardware", Self::System => "System", Self::Security => "Security", Self::Dev => "Dev" }
    }
}

/// Everything the app is able to change. There is no "run arbitrary command" variant on purpose.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    EnableLongPaths,
    GitLongPaths,
    CleanTemp,
    CleanCrashDumps,
    Upgrade { ids: Vec<String> },
    EndProcess { pid: u32, name: String, started: u64 },
    /// Opens a Windows settings page or a web page. Changes nothing by itself.
    Open { label: &'static str, uri: String },
}

impl Action {
    pub fn label(&self) -> String {
        match self {
            Self::EnableLongPaths | Self::GitLongPaths => "Enable".into(),
            Self::CleanTemp | Self::CleanCrashDumps => "Clean".into(),
            Self::Upgrade { ids } if ids.len() > 1 => format!("Update {}", ids.len()),
            Self::Upgrade { .. } => "Update".into(),
            Self::EndProcess { .. } => "End".into(),
            Self::Open { label, .. } => (*label).into(),
        }
    }
    /// What the user is agreeing to. `None` means the action is harmless and runs at once.
    pub fn consequence(&self) -> Option<String> {
        Some(match self {
            Self::EnableLongPaths => "Changes one Windows setting. Asks for admin rights. Can be undone.".into(),
            Self::GitLongPaths => "Sets core.longpaths=true in your global Git config.".into(),
            Self::CleanTemp => "Permanently deletes temp files not touched for 24 hours. Files in use are skipped.".into(),
            Self::CleanCrashDumps => "Permanently deletes saved crash dumps. Keep them if you are debugging a crash.".into(),
            Self::Upgrade { ids } => format!("Installs through winget. Close {} first. May ask for admin rights.",
                if ids.len() > 1 { "these apps" } else { "the app" }),
            Self::EndProcess { name, .. } => format!("Force-closes {name}. Unsaved work in it is lost."),
            Self::Open { .. } => return None,
        })
    }
    /// Which probe to run again afterwards, so the screen shows the measured result.
    pub fn rescan(&self) -> Option<&'static str> {
        match self {
            Self::EnableLongPaths | Self::GitLongPaths => Some("dev"),
            Self::CleanTemp | Self::CleanCrashDumps => Some("junk"),
            Self::Upgrade { .. } => Some("updates"),
            _ => None,
        }
    }
}

/// Hardware advice. Shown only when the user asks for it.
#[derive(Clone, Debug)]
pub struct Advice { pub buy: String, pub why: String, pub check: Vec<String>, pub query: String }

#[derive(Clone, Debug)]
pub struct Item { pub text: String, pub note: String, pub action: Option<Action> }

#[derive(Clone, Debug)]
pub struct Finding {
    pub id: String,
    pub sev: Severity,
    pub domain: Domain,
    pub title: String,
    pub summary: String,
    pub detail: String,
    pub action: Option<Action>,
    pub advice: Option<Advice>,
    pub items: Vec<Item>,
}

impl Finding {
    pub fn new(id: &str, sev: Severity, domain: Domain, title: impl Into<String>, summary: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { id: id.into(), sev, domain, title: title.into(), summary: summary.into(), detail: detail.into(), action: None, advice: None, items: vec![] }
    }
    pub fn act(mut self, a: Action) -> Self { self.action = Some(a); self }
    pub fn advise(mut self, a: Advice) -> Self { self.advice = Some(a); self }
}

/// Result of one probe. `Err` means "could not check", which is never shown as healthy.
pub struct Report { pub probe: &'static str, pub result: Result<Vec<Finding>, String>, pub facts: Vec<(&'static str, String)> }
