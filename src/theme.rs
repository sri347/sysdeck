//! Two looks for the same screen: HACK (terminal phosphor) and SMOOTH (soft floating islands).
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use std::sync::Arc;

const fn c(h: u32) -> Color32 { Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8) }

#[derive(Clone, Copy)]
pub struct Theme {
    pub hack: bool,
    pub bg: Color32, pub island: Color32, pub raised: Color32, pub line: Color32,
    pub text: Color32, pub dim: Color32, pub accent: Color32,
    pub crit: Color32, pub warn: Color32, pub info: Color32,
    pub radius: u8, pub button_radius: u8,
}

pub const HACK: Theme = Theme { hack: true, bg: c(0x050807), island: c(0x0A100E), raised: c(0x111B17), line: c(0x1C3027),
    text: c(0xCFE9DB), dim: c(0x7A9C8B), accent: c(0x3DF58E), crit: c(0xFF6464), warn: c(0xF5BE4B), info: c(0x6CC4F2), radius: 3, button_radius: 2 };
pub const SMOOTH: Theme = Theme { hack: false, bg: c(0x12131A), island: c(0x1E2029), raised: c(0x2B2E3A), line: c(0x2B2E3A),
    text: c(0xEDEEF5), dim: c(0xA2A6B8), accent: c(0x9DB9FF), crit: c(0xFF8080), warn: c(0xF2C46D), info: c(0x86CDEB), radius: 16, button_radius: 11 };

impl Theme {
    pub fn font(&self, size: f32) -> FontId { FontId::new(size, if self.hack { FontFamily::Monospace } else { FontFamily::Proportional }) }
    pub fn mono(&self, size: f32) -> FontId { FontId::new(size, FontFamily::Monospace) }
    pub fn apply(&self, ctx: &egui::Context) {
        let mut v = egui::Visuals::dark();
        v.panel_fill = self.bg;
        v.window_fill = self.raised;
        v.override_text_color = Some(self.text);
        v.selection.bg_fill = self.accent.gamma_multiply(0.35);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.line);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.text);
        ctx.set_visuals(v);
        let id = if self.hack { FontFamily::Monospace } else { FontFamily::Proportional };
        ctx.style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 5.0);
            s.spacing.scroll = egui::style::ScrollStyle::thin();
            for (_, f) in s.text_styles.iter_mut() { f.family = id.clone(); f.size = 13.0; }
        });
    }
}

/// Uses the fonts Windows already has; falls back to egui's own when one is missing.
pub fn fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    for (name, file, fam) in [("mono", "consola.ttf", FontFamily::Monospace), ("ui", "segoeui.ttf", FontFamily::Proportional)] {
        if let Ok(b) = std::fs::read(format!("C:\\Windows\\Fonts\\{file}")) {
            f.font_data.insert(name.into(), Arc::new(FontData::from_owned(b)));
            f.families.entry(fam).or_default().insert(0, name.into());
        }
    }
    ctx.set_fonts(f);
}
