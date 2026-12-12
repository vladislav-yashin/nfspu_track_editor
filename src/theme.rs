use eframe::egui::{self, Color32, Stroke, Visuals};

/// Neutral multiplier for image tints: the palette never alters texture colours.
pub const IMAGE_TINT: Color32 = Color32::WHITE;

/// Every colour the editor paints with, resolved once per theme.
#[derive(Clone, Copy)]
pub struct Palette {
    pub panel: Color32,
    pub surface: Color32,
    pub recessed: Color32,
    pub border: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub danger_fill: Color32,
    pub text: Color32,
}

impl Palette {
    pub const fn dark() -> Self {
        Self {
            panel: Color32::from_rgb(24, 29, 35),
            surface: Color32::from_rgb(33, 40, 48),
            recessed: Color32::from_rgb(15, 20, 25),
            border: Color32::from_rgb(53, 64, 74),
            muted: Color32::from_rgb(163, 174, 183),
            accent: Color32::from_rgb(110, 224, 205),
            warning: Color32::from_rgb(241, 195, 122),
            danger: Color32::from_rgb(224, 108, 117),
            danger_fill: Color32::from_rgb(150, 50, 55),
            text: Color32::WHITE,
        }
    }

    pub const fn light() -> Self {
        Self {
            panel: Color32::from_rgb(244, 246, 248),
            surface: Color32::from_rgb(255, 255, 255),
            recessed: Color32::from_rgb(222, 227, 232),
            border: Color32::from_rgb(196, 203, 211),
            muted: Color32::from_rgb(78, 90, 100),
            accent: Color32::from_rgb(0, 108, 96),
            warning: Color32::from_rgb(122, 74, 0),
            danger: Color32::from_rgb(165, 34, 43),
            danger_fill: Color32::from_rgb(165, 34, 43),
            text: Color32::from_rgb(26, 32, 38),
        }
    }

    pub fn of(theme: egui::Theme) -> Self {
        match theme {
            egui::Theme::Dark => Self::dark(),
            egui::Theme::Light => Self::light(),
        }
    }

    /// Widget style built from the same roles, so chrome and painting cannot drift.
    ///
    /// Widget foregrounds come from the base visuals: the dark theme keeps the
    /// per-state text colours it ships today and the light theme takes its own.
    pub fn visuals(self) -> Visuals {
        // The base supplies the widget foregrounds; the panel decides which one applies.
        let mut visuals = if relative_luminance(self.panel) < 0.5 {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        visuals.panel_fill = self.panel;
        visuals.window_fill = self.panel;
        visuals.window_stroke = Stroke::new(1.0_f32, self.border);
        visuals.extreme_bg_color = self.recessed;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.border);
        visuals.widgets.inactive.weak_bg_fill = self.surface;
        visuals.widgets.hovered.weak_bg_fill = self.surface.lerp_to_gamma(self.text, 0.06);
        visuals.widgets.active.weak_bg_fill = self.surface.lerp_to_gamma(self.text, 0.09);
        visuals.selection.bg_fill = self.panel.lerp_to_gamma(self.accent, 0.22);
        visuals.selection.stroke = Stroke::new(1.0_f32, self.accent);
        visuals.hyperlink_color = self.accent;
        visuals
    }
}

/// Installs both palettes, so an operating-system theme change needs no bookkeeping.
pub fn install(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = Palette::dark().visuals();
        apply_spacing(style);
    });
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.visuals = Palette::light().visuals();
        apply_spacing(style);
    });
}

fn apply_spacing(style: &mut egui::Style) {
    style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    style.spacing.button_padding = egui::vec2(9.0, 4.0);
    style.spacing.interact_size.y = 25.0;
}

fn relative_luminance(color: Color32) -> f32 {
    fn channel(value: u8) -> f32 {
        let value = f32::from(value) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

#[cfg(test)]
fn contrast_ratio(first: Color32, second: Color32) -> f32 {
    let (first, second) = (relative_luminance(first), relative_luminance(second));
    let (lighter, darker) = if first > second {
        (first, second)
    } else {
        (second, first)
    };
    (lighter + 0.05) / (darker + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Theme = (&'static str, fn() -> Palette);

    const THEMES: [Theme; 2] = [("dark", Palette::dark), ("light", Palette::light)];

    #[test]
    fn dark_palette_keeps_the_shipped_colours() {
        let palette = Palette::dark();
        assert_eq!(palette.panel, Color32::from_rgb(24, 29, 35));
        assert_eq!(palette.surface, Color32::from_rgb(33, 40, 48));
        assert_eq!(palette.recessed, Color32::from_rgb(15, 20, 25));
        assert_eq!(palette.border, Color32::from_rgb(53, 64, 74));
        assert_eq!(palette.accent, Color32::from_rgb(110, 224, 205));
    }

    #[test]
    fn palettes_differ_in_their_backgrounds() {
        let (dark, light) = (Palette::dark(), Palette::light());
        assert_ne!(dark.panel, light.panel);
        assert_ne!(dark.surface, light.surface);
        assert_ne!(dark.recessed, light.recessed);
        assert_ne!(dark.border, light.border);
    }

    #[test]
    fn visuals_follow_the_palette_roles() {
        let dark = Palette::dark();
        assert_eq!(dark.visuals().panel_fill, dark.panel);
        assert_eq!(dark.visuals().window_fill, dark.panel);
        assert_eq!(dark.visuals().extreme_bg_color, dark.recessed);
        assert_eq!(dark.visuals().hyperlink_color, dark.accent);
        assert_eq!(dark.visuals().selection.stroke.color, dark.accent);
        assert_eq!(
            dark.visuals().selection.bg_fill,
            dark.panel.lerp_to_gamma(dark.accent, 0.22)
        );
        assert_ne!(
            dark.visuals().selection.bg_fill,
            Palette::light().visuals().selection.bg_fill
        );
        assert!(!Palette::light().visuals().dark_mode);
        assert!(Palette::dark().visuals().dark_mode);
    }

    #[test]
    fn install_applies_each_palette_to_its_style() {
        let ctx = egui::Context::default();
        install(&ctx);
        let dark = ctx.style_of(egui::Theme::Dark);
        let light = ctx.style_of(egui::Theme::Light);
        assert_eq!(dark.visuals.panel_fill, Palette::dark().panel);
        assert_eq!(light.visuals.panel_fill, Palette::light().panel);
        assert_eq!(
            light.visuals.panel_fill,
            Palette::light().visuals().panel_fill
        );
        assert_eq!(dark.spacing.item_spacing, light.spacing.item_spacing);
        assert_eq!(dark.spacing.button_padding, light.spacing.button_padding);
        assert_eq!(dark.spacing.interact_size.y, light.spacing.interact_size.y);
        assert_eq!(dark.spacing.interact_size.y, 25.0);
    }

    #[test]
    fn text_roles_stay_legible_in_both_themes() {
        for (theme, make) in THEMES {
            let palette = make();
            for background in [palette.panel, palette.surface, palette.recessed] {
                for role in [
                    palette.muted,
                    palette.accent,
                    palette.warning,
                    palette.danger,
                ] {
                    let ratio = contrast_ratio(role, background);
                    assert!(ratio >= 4.5, "{theme}: {ratio} on {background:?}");
                }
            }
            let ratio = contrast_ratio(palette.text, palette.recessed);
            assert!(ratio >= 4.5, "{theme}: viewport text {ratio}");
            let ratio = contrast_ratio(Color32::WHITE, palette.danger_fill);
            assert!(ratio >= 4.5, "{theme}: delete label {ratio}");
        }
    }

    #[test]
    fn accent_stays_distinguishable_in_both_themes() {
        for (theme, make) in THEMES {
            let palette = make();
            for background in [palette.panel, palette.surface, palette.recessed] {
                let ratio = contrast_ratio(palette.accent, background);
                assert!(ratio >= 3.0, "{theme}: accent {ratio} on {background:?}");
            }
        }
    }
}
