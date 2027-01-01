//! The one screen.
use crate::{fixes, live::{self, Live}, model::*, probes, sys::{self, human}, theme::{self, Theme}};
use eframe::egui::{self, vec2, Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui};
use std::{collections::{BTreeMap, BTreeSet, VecDeque}, path::PathBuf, sync::{atomic::{AtomicBool, Ordering}, mpsc::{channel, Receiver, Sender}, Arc, Mutex}, time::{Duration, Instant}};

enum Done { Say(String), End { key: String, result: Result<String, String>, rescan: Option<&'static str> } }
#[derive(Clone, Copy, PartialEq)] enum Tone { Plain, Good, Bad }

pub struct App {
    t: Theme,
    live: Arc<Mutex<Live>>, idle: Arc<AtomicBool>,
    rx: Receiver<Report>, tx: Sender<Report>,
    done_rx: Receiver<Done>, done_tx: Sender<Done>,
    results: BTreeMap<&'static str, Result<Vec<Finding>, String>>,
    facts: BTreeMap<&'static str, String>,
    pending: BTreeSet<&'static str>,
    filter: Option<Domain>, show_muted: bool,
    open: Option<String>, asked: BTreeSet<String>,
    armed: Option<(String, Instant)>, running: BTreeSet<String>,
    muted: BTreeSet<String>, store: usize,
    log: VecDeque<(Tone, String)>,
    placed: bool,
    minimize: bool,
    shot: Option<Shot>,
}
struct Shot { path: PathBuf, open: Option<String>, sent: bool, since: Instant }

const STORES: [&str; 4] = ["amazon.in", "amazon.com", "amazon.co.uk", "amazon.de"];

fn config_dir() -> Option<PathBuf> { std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("sysdeck")) }
fn load(name: &str) -> String { config_dir().and_then(|d| std::fs::read_to_string(d.join(name)).ok()).unwrap_or_default() }
fn save(name: &str, s: &str) { if let Some(d) = config_dir() { let _ = std::fs::create_dir_all(&d); let _ = std::fs::write(d.join(name), s); } }

/// The time zone says more about where someone shops than the region setting, which is often left on US.
fn guess_store() -> usize {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    let z: String = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation").and_then(|k| k.get_value("TimeZoneKeyName")).unwrap_or_default();
    if z.starts_with("India") { 0 } else if z.starts_with("GMT") { 2 } else if z.starts_with("W. Europe") { 3 } else { 1 }
}

pub fn shop_url(store: &str, query: &str) -> String {
    let q: String = query.split_whitespace().map(|w| w.chars().filter(|c| c.is_ascii_alphanumeric() || "-.".contains(*c)).collect::<String>()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("+");
    format!("https://www.{store}/s?k={q}")
}

impl App {
    pub fn new(cc: &eframe::CreationContext, shot: Option<(PathBuf, bool, Option<String>)>, minimize: bool) -> Self {
        theme::fonts(&cc.egui_ctx);
        let (tx, rx) = channel();
        let (done_tx, done_rx) = channel();
        let smooth = shot.as_ref().map(|s| s.1).unwrap_or_else(|| load("theme") == "smooth");
        let t = if smooth { theme::SMOOTH } else { theme::HACK };
        t.apply(&cc.egui_ctx);
        let (live, idle) = (Arc::new(Mutex::new(Live::default())), Arc::new(AtomicBool::new(false)));
        let ctx = cc.egui_ctx.clone();
        live::start(live.clone(), idle.clone(), move || ctx.request_repaint());
        let mut a = Self {
            t, live, idle, rx, tx, done_rx, done_tx, results: BTreeMap::new(), facts: BTreeMap::new(), pending: BTreeSet::new(),
            filter: None, show_muted: false, open: None, asked: BTreeSet::new(), armed: None, running: BTreeSet::new(),
            muted: load("muted").lines().map(String::from).collect(), store: guess_store(), log: VecDeque::new(),
            placed: false,
            minimize,
            shot: shot.map(|(path, _, open)| Shot { path, open, sent: false, since: Instant::now() }),
        };
        a.scan(&cc.egui_ctx, None);
        a
    }

    fn scan(&mut self, ctx: &egui::Context, only: Option<&'static str>) {
        for p in probes::PROBES { if only.is_none_or(|o| o == p.0) { self.pending.insert(p.0); } }
        let ctx = ctx.clone();
        probes::spawn(only, &self.tx, move || ctx.request_repaint());
    }

    fn say(&mut self, tone: Tone, s: impl Into<String>) { self.log.push_front((tone, s.into())); self.log.truncate(30); }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(r) = self.rx.try_recv() {
            self.pending.remove(r.probe);
            if let Err(e) = &r.result { self.say(Tone::Bad, format!("Could not check {}: {e}", r.probe)); }
            self.results.insert(r.probe, r.result);
            self.facts.extend(r.facts);
            if self.pending.is_empty() { let n = self.findings().len(); self.say(Tone::Plain, format!("Scan finished. {n} to look at.")); }
        }
        while let Ok(d) = self.done_rx.try_recv() {
            match d {
                Done::Say(s) => self.say(Tone::Plain, s),
                Done::End { key, result, rescan } => {
                    self.running.remove(&key);
                    match result { Ok(s) => self.say(Tone::Good, s), Err(e) => self.say(Tone::Bad, e) }
                    if let Some(p) = rescan { self.scan(ctx, Some(p)); }
                }
            }
        }
    }

    fn findings(&self) -> Vec<Finding> {
        let mut v: Vec<Finding> = self.results.values().flatten().flatten().filter(|f| self.show_muted == self.muted.contains(&f.id)).cloned().collect();
        v.sort_by(|a, b| a.sev.cmp(&b.sev).then_with(|| b.action.is_some().cmp(&a.action.is_some())).then_with(|| a.title.cmp(&b.title)));
        v
    }

    fn start(&mut self, ctx: &egui::Context, key: String, a: Action) {
        self.armed = None;
        if !self.running.insert(key.clone()) { return; }
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = fixes::perform(&a, &|s| { let _ = tx.send(Done::Say(s)); ctx.request_repaint(); });
            let _ = tx.send(Done::End { key, rescan: result.is_ok().then(|| a.rescan()).flatten().or_else(|| matches!(a, Action::Upgrade { .. }).then_some("updates")), result });
            ctx.request_repaint();
        });
    }

    fn button(&self, ui: &mut Ui, label: &str, color: Color32, strong: bool) -> egui::Response {
        let font = self.t.font(12.5);
        let g = ui.painter().layout_no_wrap(label.to_string(), font, color);
        let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 20.0, 24.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let hot = resp.hovered() || resp.has_focus();
        let rad = CornerRadius::same(self.t.button_radius);
        let (fill, fg) = if strong && hot { (color, self.t.bg) } else if strong { (color.gamma_multiply(0.16), color) } else if hot { (self.t.raised, self.t.text) } else { (Color32::TRANSPARENT, color) };
        ui.painter().rect_filled(r, rad, fill);
        if self.t.hack && strong || resp.has_focus() { ui.painter().rect_stroke(r, rad, Stroke::new(1.0_f32, color.gamma_multiply(0.7)), egui::StrokeKind::Inside); }
        ui.painter().galley_with_override_text_color(r.center() - g.size() / 2.0, g, fg);
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// One button for one action. Anything that changes the PC takes a second, deliberate click.
    fn action(&mut self, ui: &mut Ui, key: &str, a: &Action, strong: bool) {
        if self.running.contains(key) { ui.add(egui::Spinner::new().size(14.0).color(self.t.accent)); ui.label(RichText::new("Working").color(self.t.dim)); return; }
        if self.armed.as_ref().is_some_and(|x| x.0 == key) {
            if self.button(ui, "Cancel", self.t.dim, false).clicked() { self.armed = None; }
            // Ignore the second half of a double-click.
            let ripe = self.armed.as_ref().is_some_and(|x| x.1.elapsed() > Duration::from_millis(400));
            if self.button(ui, "Confirm", self.t.warn, true).clicked() && ripe { let c = ui.ctx().clone(); self.start(&c, key.into(), a.clone()); }
            return;
        }
        let color = if matches!(a, Action::EndProcess { .. }) { self.t.warn } else { self.t.accent };
        if self.button(ui, &a.label(), color, strong).clicked() {
            if a.consequence().is_some() { self.armed = Some((key.into(), Instant::now())) } else { let c = ui.ctx().clone(); self.start(&c, key.into(), a.clone()) }
        }
    }
    fn armed_note(&self, ui: &mut Ui, key: &str, a: &Action) {
        if self.armed.as_ref().is_some_and(|x| x.0 == key) { if let Some(c) = a.consequence() { ui.label(RichText::new(c).color(self.t.warn).size(12.5)); } }
    }

    fn island<R>(t: Theme, ui: &mut Ui, size: egui::Vec2, add: impl FnOnce(&mut Ui) -> R) -> R {
        let (r, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().rect(r, CornerRadius::same(t.radius), t.island, if t.hack { Stroke::new(1.0_f32, t.line) } else { Stroke::NONE }, egui::StrokeKind::Inside);
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(vec2(14.0, 10.0))).layout(Layout::top_down(Align::Min)));
        c.set_clip_rect(r.shrink(2.0));
        add(&mut c)
    }
    fn heading(&self, ui: &mut Ui, s: &str) { ui.label(RichText::new(s).font(self.t.font(13.0)).color(self.t.accent)); }

    fn header(&mut self, ui: &mut Ui) {
        let f = |k: &str| self.facts.get(k).cloned().unwrap_or_default();
        let spec = [f("model"), f("ram"), f("disk")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  /  ");
        ui.horizontal(|ui| {
            ui.label(RichText::new(if self.t.hack { "sysdeck_" } else { "sysdeck" }).font(self.t.font(19.0)).color(self.t.accent));
            ui.add_space(6.0);
            ui.label(RichText::new(spec).color(self.t.dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.button(ui, if self.t.hack { "Smooth look" } else { "Hacker look" }, self.t.dim, false).clicked() {
                    self.t = if self.t.hack { theme::SMOOTH } else { theme::HACK };
                    self.t.apply(ui.ctx());
                    save("theme", if self.t.hack { "hack" } else { "smooth" });
                }
                if self.pending.is_empty() { if self.button(ui, "Scan again", self.t.accent, true).clicked() { let c = ui.ctx().clone(); self.scan(&c, None); } }
                else {
                    ui.label(RichText::new(format!("Checking {}", self.pending.iter().copied().collect::<Vec<_>>().join(", "))).color(self.t.dim));
                    ui.add(egui::Spinner::new().size(14.0).color(self.t.accent));
                }
            });
        });
    }

    /// Five minutes of processor and memory, with a mark wherever the PC slowed down.
    fn scope(&self, ui: &mut Ui, l: &Live) {
        let t = self.t;
        let full = ui.available_rect_before_wrap();
        let p = ui.painter().clone();
        let mut x = full.left();
        let ram = if l.ram_total > 0 { l.ram_used as f32 * 100.0 / l.ram_total as f32 } else { 0.0 };
        let level = |v: f32, w: f32, c: f32| if v >= c { t.crit } else if v >= w { t.warn } else { t.text };
        let cpu = l.cpu.back().copied();
        let cells = [
            ("Processor", cpu.map_or("--".into(), |c| format!("{c:.0}%")), cpu.map_or(t.dim, |c| level(c, 70.0, 90.0)), 84.0),
            ("Memory", format!("{ram:.0}%"), level(ram, 80.0, 92.0), 84.0),
            ("Disk", format!("{}/s", human(l.io)), t.text, 100.0),
            ("Network", format!("{:.1} Mb/s", (l.net_down + l.net_up) as f64 * 8.0 / 1e6), t.text, 112.0),
        ];
        for (name, val, col, w) in cells {
            p.text(Pos2::new(x, full.top() + 6.0), Align2::LEFT_TOP, name, t.font(12.5), t.dim);
            p.text(Pos2::new(x, full.top() + 26.0), Align2::LEFT_TOP, val, t.font(20.0), col);
            x += w;
        }
        let g = Rect::from_min_max(Pos2::new(x + 12.0, full.top() + 2.0), Pos2::new(full.right(), full.bottom() - 2.0));
        for i in 0..=4 { let y = g.top() + g.height() * i as f32 / 4.0; p.hline(g.x_range(), y, Stroke::new(1.0_f32, t.line.gamma_multiply(if i % 4 == 0 { 1.0 } else { 0.5 }))); }
        let step = g.width() / (live::KEEP - 1) as f32;
        let pts = |q: &VecDeque<f32>| -> Vec<Pos2> { let off = live::KEEP - q.len(); q.iter().enumerate().map(|(i, v)| Pos2::new(g.left() + (off + i) as f32 * step, g.bottom() - g.height() * v / 100.0)).collect() };
        for s in &l.spikes {
            let age = s.at.elapsed().as_secs_f32() / 2.0;
            if age < live::KEEP as f32 { p.vline(g.right() - age * step, g.y_range(), Stroke::new(1.0_f32, t.warn.gamma_multiply(0.8))); }
        }
        let c = pts(&l.cpu);
        for w in c.windows(2) { p.add(Shape::convex_polygon(vec![w[0], w[1], Pos2::new(w[1].x, g.bottom()), Pos2::new(w[0].x, g.bottom())], t.accent.gamma_multiply(0.10), Stroke::NONE)); }
        p.add(Shape::line(pts(&l.ram), Stroke::new(1.3_f32, t.info)));
        p.add(Shape::line(c, Stroke::new(1.6_f32, t.accent)));
        let key = |x: f32, s: &str, c: Color32| p.text(Pos2::new(x, g.top() + 3.0), Align2::LEFT_TOP, s, t.font(11.5), c);
        let r = key(g.left() + 6.0, "processor", t.accent);
        let r = key(r.right() + 10.0, "memory", t.info);
        key(r.right() + 10.0, "last 5 minutes", t.dim);
    }

    fn problems(&mut self, ui: &mut Ui) {
        let all = self.findings();
        ui.spacing_mut().interact_size.y = 24.0;
        let errs: Vec<_> = self.results.iter().filter(|r| r.1.is_err()).map(|r| *r.0).collect();
        ui.horizontal(|ui| {
            self.heading(ui, if self.show_muted { "Muted" } else { "Problems" });
            for d in std::iter::once(None).chain(Domain::ALL.map(Some)) {
                let n = all.iter().filter(|f| d.is_none_or(|d| d == f.domain)).count();
                let on = self.filter == d;
                if self.button(ui, &format!("{} {n}", d.map_or("All", Domain::name)), if on { self.t.text } else { self.t.dim }, on).clicked() { self.filter = d; }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if (self.show_muted || !self.muted.is_empty()) && self.button(ui, if self.show_muted { "Back" } else { "Muted" }, self.t.dim, false).clicked() { self.show_muted = !self.show_muted; }
            });
        });
        ui.add_space(2.0);
        let list: Vec<_> = all.into_iter().filter(|f| self.filter.is_none_or(|d| d == f.domain)).collect();
        egui::ScrollArea::vertical().id_salt("problems").auto_shrink([false, false]).show(ui, |ui| {
            if list.is_empty() {
                ui.add_space(30.0);
                let s = if !self.pending.is_empty() { "Checking this PC..." } else if self.show_muted { "Nothing is muted." } else { "Nothing to fix here." };
                ui.vertical_centered(|ui| ui.label(RichText::new(s).color(self.t.dim)));
            }
            for f in &list { self.row(ui, f); }
            if !errs.is_empty() { ui.add_space(6.0); ui.label(RichText::new(format!("Could not check: {}. See the log below.", errs.join(", "))).color(self.t.warn)); }
        });
    }

    fn row(&mut self, ui: &mut Ui, f: &Finding) {
        let t = self.t;
        let col = match f.sev { Severity::Critical => t.crit, Severity::Warning => t.warn, Severity::Info => t.info };
        let open = self.open.as_deref() == Some(&f.id);
        ui.spacing_mut().interact_size.y = 24.0;
        let key = f.id.clone();
        egui::Frame::new().fill(if open { t.raised } else { Color32::TRANSPARENT }).corner_radius(CornerRadius::same(t.radius.min(12))).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new(f.sev.tag()).font(t.mono(12.0)).color(col));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(a) = &f.action { self.action(ui, &key, a, true); }
                    if f.advice.is_some() && self.button(ui, if self.asked.contains(&key) { "Hide advice" } else { "What to buy" }, t.info, true).clicked() {
                        if !self.asked.remove(&key) { self.asked.insert(key.clone()); self.open = Some(key.clone()); }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let r = ui.add(egui::Label::new(RichText::new(&f.title).font(t.font(14.5))).truncate().selectable(false).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if r.clicked() { self.open = if open { None } else { Some(key.clone()) }; }
                    });
                });
            });
            ui.horizontal(|ui| { ui.add_space(36.0); ui.vertical(|ui| {
                ui.label(RichText::new(&f.summary).color(t.dim));
                if let Some(a) = &f.action { self.armed_note(ui, &key, a); }
                if !open { return; }
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add_space(3.0);
                ui.label(RichText::new(&f.detail).size(13.0));
                if let (Some(a), true) = (&f.advice, self.asked.contains(&key)) { self.advice(ui, a); }
                for (i, it) in f.items.iter().enumerate() {
                    let k = format!("{key}/{i}/{}", it.text);
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(a) = &it.action { self.action(ui, &k, a, false); }
                            ui.label(RichText::new(&it.note).font(t.mono(12.0)).color(t.dim));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| { ui.add(egui::Label::new(&it.text).truncate()); });
                        });
                    });
                    if let Some(a) = &it.action { self.armed_note(ui, &k, a); }
                }
                let m = self.muted.contains(&key);
                if self.button(ui, if m { "Unmute" } else { "Mute this" }, t.dim, false).clicked() {
                    if !self.muted.remove(&key) { self.muted.insert(key.clone()); }
                    save("muted", &self.muted.iter().cloned().collect::<Vec<_>>().join("\n"));
                }
            }); });
        });
    }

    fn advice(&mut self, ui: &mut Ui, a: &Advice) {
        let t = self.t;
        ui.add_space(4.0);
        ui.label(RichText::new(&a.buy).font(t.font(15.0)).color(t.info));
        ui.label(&a.why);
        for c in &a.check { ui.label(RichText::new(format!("- {c}")).color(t.dim)); }
        let url = shop_url(STORES[self.store], &a.query);
        ui.horizontal(|ui| {
            if self.button(ui, &format!("Search {}", STORES[self.store]), t.info, true).on_hover_text(&url).clicked() {
                if sys::online() { let c = ui.ctx().clone(); self.start(&c, "shop".into(), Action::Open { label: "Search", uri: url.clone() }); }
                else { ui.ctx().copy_text(a.query.clone()); self.say(Tone::Bad, "This PC is offline. The search text was copied instead."); }
            }
            if self.button(ui, "Other store", t.dim, false).clicked() { self.store = (self.store + 1) % STORES.len(); }
        });
        ui.label(RichText::new("Opens search results in your browser. Prices and sellers are not checked.").color(t.dim).size(12.0));
        ui.add_space(4.0);
    }

    fn usage(&mut self, ui: &mut Ui, l: &Live) {
        let t = self.t;
        self.heading(ui, "Using the most memory");
        let max = l.apps.first().map_or(1, |a| a.ram.max(1)) as f32;
        let n = ((ui.available_height() + 4.0) / 22.0) as usize;
        for a in l.apps.iter().take(n) {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
            let p = ui.painter();
            let bar = Rect::from_min_size(Pos2::new(r.left(), r.bottom() - 1.0), vec2(r.width() * a.ram as f32 / max, 1.5));
            p.rect_filled(bar, 0.0, t.accent.gamma_multiply(0.55));
            p.text(r.left_top(), Align2::LEFT_TOP, live::friendly(&a.name), t.font(13.0), t.text);
            p.text(Pos2::new(r.right() - 58.0, r.top()), Align2::RIGHT_TOP, human(a.ram), t.mono(13.0), t.text);
            p.text(r.right_top(), Align2::RIGHT_TOP, format!("{:.0}% cpu", a.cpu), t.mono(12.0), if a.cpu > 25.0 { t.warn } else { t.dim });
            let why = live::explain(&a.name);
            resp.on_hover_text(format!("{}: {} process{}{}{}", a.name, a.procs, if a.procs == 1 { "" } else { "es" }, if why.is_empty() { "" } else { ". Usually: " }, why));
        }
    }

    fn slowdowns(&self, ui: &mut Ui, l: &Live) {
        let t = self.t;
        self.heading(ui, "Why it slowed down");
        egui::ScrollArea::vertical().id_salt("spikes").auto_shrink([false, false]).show(ui, |ui| {
            if l.spikes.is_empty() { ui.label(RichText::new("No slowdowns since sysdeck opened. Leave it running and the cause of the next one appears here.").color(t.dim)); }
            for s in &l.spikes {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&s.clock).font(t.mono(12.5)).color(t.warn));
                    ui.label(&s.what);
                    if !s.why.is_empty() { ui.label(RichText::new(&s.why).color(t.dim)); }
                });
            }
        });
    }

    fn dev(&mut self, ui: &mut Ui, l: &Live) {
        let t = self.t;
        self.heading(ui, "Dev");
        for (k, name) in [("tools", "Tools"), ("caches", "Caches")] {
            let v = self.facts.get(k).cloned().unwrap_or_default();
            if v.is_empty() { continue; }
            ui.horizontal(|ui| { ui.label(RichText::new(name).color(t.dim)); ui.add(egui::Label::new(RichText::new(&v).font(t.mono(12.5))).truncate()).on_hover_text(v); });
        }
        egui::ScrollArea::vertical().id_salt("ports").auto_shrink([false, false]).show(ui, |ui| {
            if l.ports.is_empty() { ui.label(RichText::new("Ports  none held by your apps").color(t.dim)); }
            ui.spacing_mut().interact_size.y = 24.0;
            for p in &l.ports {
                let k = format!("port/{}/{}", p.port, p.pid);
                let a = Action::EndProcess { pid: p.pid, name: p.name.clone(), started: p.started };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!(":{:<5}", p.port)).font(t.mono(13.0)).color(t.accent));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.action(ui, &k, &a, false);
                        ui.label(RichText::new(if p.local_only { "this PC only" } else { "open to network" }).color(if p.local_only { t.dim } else { t.warn }).size(12.0));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| { ui.add(egui::Label::new(&p.name).truncate()); });
                    });
                });
                self.armed_note(ui, &k, &a);
            }
            if l.hidden_ports > 0 { ui.label(RichText::new(format!("{} more belong to Windows and its services", l.hidden_ports)).color(t.dim).size(12.0)); }
        });
    }

    fn footer(&self, ui: &mut Ui) {
        let t = self.t;
        ui.horizontal(|ui| {
            ui.label(RichText::new(">").font(t.mono(13.0)).color(t.accent));
            let (tone, s) = self.log.front().cloned().unwrap_or((Tone::Plain, "Checking this PC...".into()));
            let c = match tone { Tone::Plain => t.dim, Tone::Good => t.accent, Tone::Bad => t.crit };
            let r = ui.add(egui::Label::new(RichText::new(s).color(c)).truncate());
            if self.log.len() > 1 { r.on_hover_text(self.log.iter().take(12).map(|x| x.1.as_str()).collect::<Vec<_>>().join("\n")); }
        });
    }

    /// Centre the window above the bottom 62 points, where Smooth floats its bar without reserving the space.
    fn place(&mut self, ctx: &egui::Context) {
        if self.placed { return; }
        let (monitor, outer) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().outer_rect));
        let (Some(m), Some(o)) = (monitor, outer) else { return };
        self.placed = true;
        let at = Pos2::new(((m.x - o.width()) / 2.0).max(0.0), ((m.y - 62.0 - o.height()) / 2.0).max(0.0));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at));
        if self.minimize { ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)); }
    }

    fn screenshot(&mut self, ctx: &egui::Context) {
        let ready = self.pending.is_empty() && self.live.lock().unwrap().samples > 6;
        let Some(s) = &mut self.shot else { return };
        ctx.request_repaint_after(Duration::from_millis(200));
        if let Some(o) = &s.open { if self.open.is_none() { self.open = Some(o.clone()); self.asked.insert(o.clone()); } }
        if !s.sent && (ready || s.since.elapsed() > Duration::from_secs(50)) { s.sent = true; ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default())); }
        let img = ctx.input(|i| i.raw.events.iter().find_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None }));
        if let Some(img) = img {
            if let Ok(f) = std::fs::File::create(&s.path) {
                let mut e = png::Encoder::new(std::io::BufWriter::new(f), img.size[0] as u32, img.size[1] as u32);
                e.set_color(png::ColorType::Rgba);
                let raw: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                let _ = e.write_header().and_then(|mut w| w.write_image_data(&raw));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.place(ctx);
        self.receive(ctx);
        // Keep recording while minimised, but stop drawing.
        self.idle.store(ctx.input(|i| i.viewport().minimized).unwrap_or(false), Ordering::Relaxed);
        if self.armed.as_ref().is_some_and(|a| a.1.elapsed() > Duration::from_secs(12)) { self.armed = None; }
        if ctx.input(|i| i.key_pressed(egui::Key::F5)) && self.pending.is_empty() { self.scan(ctx, None); }
        let l = self.live.lock().unwrap().clone();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(self.t.bg).inner_margin(Margin::symmetric(12, 8))).show(ctx, |ui| {
            let gap = 8.0;
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            ui.allocate_ui(vec2(ui.available_width(), 28.0), |ui| self.header(ui));
            let w = ui.available_width();
            Self::island(self.t, ui, vec2(w, 82.0), |ui| self.scope(ui, &l));
            let h = ui.available_height() - 20.0 - gap;
            ui.horizontal_top(|ui| {
                let left = ((w - gap) * 0.60).floor();
                let right = w - gap - left;
                Self::island(self.t, ui, vec2(left, h), |ui| { ui.spacing_mut().item_spacing = vec2(8.0, 4.0); self.problems(ui) });
                ui.vertical(|ui| {
                    let each = (h - 2.0 * gap) / 3.0;
                    Self::island(self.t, ui, vec2(right, each), |ui| { ui.spacing_mut().item_spacing = vec2(8.0, 5.0); self.usage(ui, &l) });
                    Self::island(self.t, ui, vec2(right, each), |ui| { ui.spacing_mut().item_spacing = vec2(8.0, 4.0); self.slowdowns(ui, &l) });
                    Self::island(self.t, ui, vec2(right, each), |ui| { ui.spacing_mut().item_spacing = vec2(8.0, 3.0); self.dev(ui, &l) });
                });
            });
            self.footer(ui);
        });
        self.screenshot(ctx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shop_links_hold_only_the_part() {
        assert_eq!(super::shop_url("amazon.in", "8GB DDR4 2400 SODIMM & x=1"), "https://www.amazon.in/s?k=8GB+DDR4+2400+SODIMM+x1");
    }
}
