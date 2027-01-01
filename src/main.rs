#![windows_subsystem = "windows"]
mod fixes; mod live; mod model; mod probes; mod sys; mod theme; mod ui;

/// `sysdeck`                            the dashboard
/// `sysdeck --report FILE`              one scan, written as text
/// `sysdeck --shot FILE [smooth] [id]`  picture of the dashboard, optionally with one problem open
fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--report") {
        if let Some(f) = args.get(1) { let _ = std::fs::write(f, report()); }
        return Ok(());
    }
    let shot = (args.first().map(String::as_str) == Some("--shot")).then(|| {
        let smooth = args.get(2).is_some_and(|a| a == "smooth");
        (args.get(1).cloned().unwrap_or("sysdeck.png".into()).into(), smooth, args.get(2 + smooth as usize).cloned())
    });
    // Opened a second time, for example from the Start menu after login started it: show the window that is already there.
    if shot.is_none() && sys::show_existing("sysdeck") { return Ok(()); }
    let minimized = args.iter().any(|a| a == "--minimized");
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default().with_title("sysdeck").with_icon(icon()).with_inner_size([1240.0, 610.0]).with_min_inner_size([980.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("sysdeck", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc, shot, minimized)))))
}

fn report() -> String {
    use std::fmt::Write;
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let n = probes::spawn(None, &tx, || {});
    let mut s = String::new();
    for r in rx.iter().take(n) {
        let _ = writeln!(s, "== {} ({:.1}s) {:?}", r.probe, started.elapsed().as_secs_f32(), r.facts);
        match r.result {
            Err(e) => { let _ = writeln!(s, "  COULD NOT CHECK: {e}"); }
            Ok(v) => for f in v {
                let _ = writeln!(s, "  [{}] {} | {} | fix: {}", f.sev.tag(), f.title, f.summary, f.action.map_or("-".into(), |a| a.label()));
                if let Some(a) = f.advice { let _ = writeln!(s, "      buy: {} | {}", a.buy, ui::shop_url("amazon.in", &a.query)); }
                for i in f.items { let _ = writeln!(s, "      - {} {} {}", i.text, i.note, i.action.map_or(String::new(), |a| format!("[{}]", a.label()))); }
            }
        }
    }
    s
}

/// A pulse line on a dark tile, drawn here so there is no image file to ship.
fn icon() -> eframe::egui::IconData {
    const N: usize = 64;
    let line = [(6.0, 34.0), (20.0, 34.0), (27.0, 14.0), (37.0, 50.0), (44.0, 34.0), (58.0, 34.0f32)];
    let mut rgba = Vec::with_capacity(N * N * 4);
    for y in 0..N { for x in 0..N {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let d = line.windows(2).map(|w| {
            let ((ax, ay), (bx, by)) = (w[0], w[1]);
            let t = (((px - ax) * (bx - ax) + (py - ay) * (by - ay)) / ((bx - ax).powi(2) + (by - ay).powi(2))).clamp(0.0, 1.0);
            (px - ax - t * (bx - ax)).hypot(py - ay - t * (by - ay))
        }).fold(f32::MAX, f32::min);
        let k = (4.0 - d).clamp(0.0, 1.0);
        let corner = ((px - 32.0).abs() - 18.0).max(0.0).hypot(((py - 32.0).abs() - 18.0).max(0.0));
        let mix = |a: f32, b: f32| (a + (b - a) * k) as u8;
        rgba.extend([mix(10.0, 61.0), mix(20.0, 245.0), mix(16.0, 142.0), ((14.0 - corner).clamp(0.0, 1.0) * 255.0) as u8]);
    } }
    eframe::egui::IconData { rgba, width: N as u32, height: N as u32 }
}
