# Design

## Context

See `proposal.md` - Why. The relevant current state:

- `src/app.rs:27-40` declares the palette as module constants: `ACCENT`, `MUTED`, `GRAPHITE`, `SURFACE`, `RECESSED`, `BORDER`, `WARNING`, `DANGER` (plus `AXIS_X/Y/Z` for gizmo axes).
- `src/app.rs:451-465` (`Editor::new`) derives `egui::Visuals::dark()`, overwrites fifteen of its fields with those constants and installs the result through `creation.egui_ctx.global_style_mut`.
- egui 0.34.3 keeps two styles, `Options::dark_style` and `Options::light_style`, and resolves the active one from `Options::theme()`: `ThemePreference::System` (the default) followed by `Options::system_theme`, which `eframe` fills from `RawInput::system_theme` in `Options::begin_pass` before the app is created and again every frame. `Context::global_style_mut` mutates only the style that is active at that moment (`Options::style_mut`), so the palette lands on one style and the other keeps egui's stock colours.
- `egui-winit` forwards winit's `WindowEvent::ThemeChanged` into `RawInput::system_theme`, so the active theme can change while the editor runs.
- Roughly 80 call sites use the constants for panel frames (`workspace_frame`, `src/app.rs:3208-3229`), the compact inspector (`src/app.rs:1759`), labels, the viewport background and hint, the viewport help box, camera markers and their label chips, gizmo painting, silhouette and edge overlays, the texture-preview checkerboard, scene rows and the destructive Delete button.

## Goals / Non-Goals

**Goals:**

- One palette definition drives both the egui widget style and every custom `Painter` call, so the two cannot drift.
- Both themes are installed up front, so an OS theme change needs no reinstallation and no app-level theme bookkeeping.
- Contrast is a test, not an opinion: the light palette is validated numerically against the same thresholds as the dark one.

**Non-Goals:**

- No in-app theme override or theme switch UI; the OS setting stays authoritative.
- No redesign of the layout, spacing, typography or icons; the dark theme keeps today's values, including egui's per-state widget foregrounds.
- No change to `src/viewport.rs` rendering, import/export, document, validation or MCP behaviour.

## Decisions

### Palette struct replacing the colour constants

Add `src/theme.rs` with

```rust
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
    pub const fn dark() -> Self;
    pub const fn light() -> Self;
    pub fn of(theme: egui::Theme) -> Self;
    pub fn visuals(self) -> egui::Visuals;   // widget style from the same values
}
```

`Palette::visuals` is the single place that maps palette roles onto egui's `Visuals` fields (`panel_fill`, `window_fill`, `window_stroke`, `extreme_bg_color`, `widgets.noninteractive.bg_stroke`, `widgets.inactive/hovered/active.weak_bg_fill`, `selection.bg_fill`, `selection.stroke`, `hyperlink_color`), starting from `Visuals::dark()` for `dark()` and `Visuals::light()` for `light()`. Widget foreground colours are deliberately left to the base visuals, so the dark theme keeps egui's per-state text colours (gray 140 / 180 / 240 / white) exactly as today, and the light theme takes `Visuals::light()`'s own foregrounds.

Alts considered: keep constants and add a parallel light set as more constants (rejected - two flat namespaces invite a call site that "knows" a theme); keep constants and read colours from `ui.visuals()` at each paint site (rejected - `Visuals` has no roles for the custom chips, checkerboard, button fill and axis colours, so that mapping would be duplicated at 80 call sites).

### Install both styles once, keep `ThemePreference::System`

`Editor::new` calls a helper `theme::install(&creation.egui_ctx)` that runs

```rust
ctx.style_mut_of(Theme::Dark, |s| { s.visuals = Palette::dark().visuals(); apply_spacing(s); });
ctx.style_mut_of(Theme::Light, |s| { s.visuals = Palette::light().visuals(); apply_spacing(s); });
```

and leaves `theme_preference` untouched. The spacing values currently set in `Editor::new` (`item_spacing`, `button_padding`, `interact_size.y`) move into `apply_spacing` so both styles share them.

Alt considered: installing the palette on every frame through `global_style_mut` (rejected - it rewrites only the active style each pass, allocating through `Arc::make_mut`, and a theme change mid-session still paints custom colours from the stale style); alt considered: lock the app to dark by setting `ThemePreference::Dark` (rejected - the chosen direction is to follow Windows).

### Painting takes a palette value instead of constants

`Editor::ui` resolves `let palette = Palette::of(ui.ctx().theme());` and passes `palette` to `toolbar`, `footer`, `scene_panel`, `inspector`, `compact_inspector`, `viewport_toolbar`, `viewport` and to the free functions that paint (`paint_gizmo`, `paint_viewport_help`, `paint_texture_preview`, the silhouette and edge overlay painters, `scene_row`, `workspace_frame`). `Palette` is `Copy` and ten colours wide, so passing it by value keeps call sites simple and avoids borrow friction with the `&mut self` methods.

Overlay colours get explicit palette roles instead of literals:

| Site | Today | After |
| --- | --- | --- |
| Camera marker, unselected | `from_rgb(111, 180, 211)` | `palette.accent.gamma_multiply(0.75)` |
| Camera marker label chip | `from_rgb(22, 31, 38)` | `palette.panel` with a `palette.border` stroke |
| Marker outline | `from_rgb(22, 32, 41)` | `palette.recessed` |
| Object name under the pointer | `Color32::WHITE` | `palette.text` |
| Gizmo delete chip | `from_rgb(62, 27, 31)` | `palette.danger_fill` |
| Gizmo axis X/Y/Z | `AXIS_X/Y/Z` | unchanged in both themes |
| Texture-preview checkerboard | `from_gray(149)` / `from_gray(100)` | `palette.surface` / `palette.border` |
| Delete confirmation button | fill `from_rgb(150, 50, 55)` | `palette.danger_fill`, label stays white |
| Viewport help box | `GRAPHITE` fill, `MUTED` text | `palette.panel` fill, `palette.muted` text |

Axis colours stay fixed because the gizmo is drawn on the viewport background, and those values were tuned against it; adjusting them would be a visual redesign rather than a theme fix.

### Light palette values

Dark keeps today's values. Light is chosen so every text role reaches 4.5:1 on the surfaces it is drawn on, and the accent reaches 3:1 as a graphic:

| Role | Dark | Light | Light contrast (panel / surface / recessed) |
| --- | --- | --- | --- |
| panel | 24, 29, 35 | 244, 246, 248 | - |
| surface | 33, 40, 48 | 255, 255, 255 | - |
| recessed | 15, 20, 25 | 222, 227, 232 | - |
| border | 53, 64, 74 | 196, 203, 211 | - |
| muted | 163, 174, 183 | 78, 90, 100 | 6.53 / 7.07 / 5.47 |
| accent | 110, 224, 205 | 0, 108, 96 | 5.85 / 6.34 / 4.91 |
| warning | 241, 195, 122 | 122, 74, 0 | 6.91 / 7.48 / 5.79 |
| danger | 224, 108, 117 | 165, 34, 43 | 6.77 / 7.33 / 5.68 |
| danger_fill (white label) | 150, 50, 55 | 165, 34, 43 | 7.48 / 7.33 (label) |
| text (over the viewport) | 255, 255, 255 | 26, 32, 38 | 18.5 (recessed) / 12.7 (recessed) |

`danger_fill` exists because `danger` is a text colour: white on the dark `danger` value is only 3.2:1, which is why today's Delete button uses a darker red than the `DANGER` constant. The light theme can reuse `danger` for both roles.

Widget text is not part of the palette check: in the light theme `Visuals::light()`'s foregrounds score 8.06 on surface, 7.44 on panel and 6.24 on recessed, and the dark theme keeps the values it ships today.

### Contrast is checked in tests

`src/theme.rs` gains private `relative_luminance` and `contrast_ratio` helpers (exercised by unit tests) with tests that:

- install the palettes into a fresh `egui::Context` and assert `style_of(Theme::Dark).visuals.panel_fill` equals `Palette::dark().panel`, and the light equivalent - this catches a regression back to a single-style install;
- assert every text role (`muted`, `accent`, `warning`, `danger`) reaches 4.5:1 against panel, surface and recessed, `text` reaches 4.5:1 against recessed, white reaches 4.5:1 on `danger_fill`, and accent reaches 3:1 as a graphic;
- assert the two palettes differ in panel, surface, recessed and border, so a copy-pasted palette cannot pass.

## Risks / Trade-offs

- Colour drift between widget style and painting returns whenever a new call site hardcodes a `Color32` → mitigated by deleting the constants, so such a site no longer compiles without a palette value; treat any new literal colour in `src/app.rs` as a palette role.
- The light theme makes the viewport background light, so bright track textures may lose contrast against it → mitigated by the `recessed` role being a mid-grey (222, 227, 232) rather than white, and by resolving marker and outline colours from the palette; check a bright track during manual verification.
- Axis colours stay theme-independent, and the yellow-green Y axis reads weaker on a light viewport → accepted; if it proves weak in practice, the axis colours become palette roles in a follow-up change rather than expanding this one.
- The contrast test validates palette values, not the rendered result: a call site can still paint the wrong role (`muted` where `text` belongs) → mitigated by a manual pass over both themes and by keeping role names aligned with their use.
- A mid-session OS theme change repaints on the next frame; egui requests that repaint itself from the theme event, so no polling is added → verified manually, since it depends on the winit event arriving on Windows.

## Migration Plan

Single binary, no data migration: the palette is compile-time data and no settings key is added. Rollback is reverting the commit. Manual verification happens on Windows by starting the release build, flipping Settings > Personalization > Colors > "Choose your mode" between light and dark with a track open, and checking panels, menus, tooltips, text edits, combo boxes, the viewport overlays and the Delete dialog in both modes, before and after the flip.
