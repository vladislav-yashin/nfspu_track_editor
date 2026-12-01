# Tasks

## 1. Palette module

- [x] 1.1 Add `src/theme.rs` with `Palette` (`panel`, `surface`, `recessed`, `border`, `muted`, `accent`, `warning`, `danger`, `danger_fill`, `text`), `Palette::dark()`, `Palette::light()`, `Palette::of(Theme)` and register the module in `src/main.rs`; verify `cargo build --locked` compiles the new module.
- [x] 1.2 Fill `Palette::dark()` with the values currently in `src/app.rs:27-40` and `Palette::light()` with the light values from design.md; verify a unit test asserts `Palette::dark().panel == Color32::from_rgb(24, 29, 35)`, `surface == (33, 40, 48)`, `recessed == (15, 20, 25)`, `border == (53, 64, 74)`, `accent == (110, 224, 205)`, and that the two palettes differ in panel, surface, recessed and border.
- [x] 1.3 Implement `Palette::visuals()` mapping every role onto `Visuals` (panel/window fill, window stroke, extreme background, widget background strokes and weak fills, selection fill and stroke, hyperlink colour) on a `Visuals::dark()` or `Visuals::light()` base, leaving widget foregrounds from the base; verify a unit test asserts `Palette::dark().visuals().panel_fill == Palette::dark().panel`, that `selection.bg_fill` and `hyperlink_color` follow `accent`, and that `light().visuals().dark_mode == false`.
- [x] 1.4 Add `theme::install(&Context)` applying `style_mut_of(Theme::Dark, …)` and `style_mut_of(Theme::Light, …)` with the matching palette and the shared spacing (`item_spacing`, `button_padding`, `interact_size.y`); verify a unit test builds `egui::Context::default()`, calls `install`, and asserts `style_of(Theme::Dark).visuals.panel_fill` and `style_of(Theme::Light).visuals.panel_fill` each match their palette, and that both styles carry the same spacing.
- [x] 1.5 Add private `relative_luminance` and `contrast_ratio` helpers and the contrast tests: `muted`, `accent`, `warning`, `danger` ≥ 4.5:1 against panel, surface and recessed in both themes; `text` ≥ 4.5:1 against `recessed` in both themes; white ≥ 4.5:1 on `danger_fill` in both themes; `accent` ≥ 3:1 against panel, surface and recessed; verify `cargo test --locked theme` passes.

## 2. Widget style installation

- [x] 2.1 Replace the inline `Visuals::dark()` block and `global_style_mut` call in `Editor::new` (`src/app.rs:451-465`) with `crate::theme::install(&creation.egui_ctx)`; verify `cargo test --locked` still passes and `grep -n "global_style_mut" src/app.rs` returns nothing.
- [x] 2.2 Leave `theme_preference` at its `System` default and add no theme toggle; verify no call to `Context::set_theme` or `ThemePreference::` exists in `src/`.

## 3. Panel chrome and labels

- [x] 3.1 Delete the colour constants in `src/app.rs:27-40` and thread `Palette` into `workspace_frame`, `toolbar`, `footer`, `scene_panel`, `inspector`, `compact_inspector` and `scene_row` so the panel frames, the compact inspector surface, scene rows and every `RichText::color` call use palette roles; verify `grep -n "GRAPHITE\|SURFACE\|RECESSED\|BORDER\|MUTED\|ACCENT\|WARNING\|DANGER" src/app.rs` returns no match and `cargo test --locked` passes.
- [x] 3.2 Give the delete confirmation dialog the `danger_fill` role for its button fill with a white label and `text`/`muted` roles for its copy; verify the dialog renders legibly in both themes in the manual pass of group 5 and the palette contrast test of 1.5 covers the label.

## 4. Viewport overlays

- [x] 4.1 Resolve `let palette = Palette::of(ui.ctx().theme())` in `Editor::ui` and pass it through `viewport_toolbar` and `viewport`; verify `cargo build --locked` compiles without borrowing conflicts and the viewport background, empty-viewport hint and help box use `recessed`, `muted` and `panel` roles.
- [x] 4.2 Convert the camera markers and label chips, the hovered object name, `paint_gizmo`, the silhouette and edge overlay painters and `paint_texture_preview` to palette roles per the mapping table in design.md, keeping `AXIS_X/Y/Z` as the only literal colours; verify `cargo test --locked` passes and no `Color32::from_rgb`, `Color32::from_gray` or `Color32::WHITE` literal remains in the paint paths other than the axis constants.

## 5. Integration verification

- [x] 5.1 Build the release binary with `cargo build --release --locked` and run `cargo test --locked`; verify both succeed.
- [x] 5.2 Validate the change with `openspec validate fix-light-theme-rendering --strict`; verify it reports no errors or warnings.
- [x] 5.3 Start the release build on Windows, set Settings > Personalization > Colors > "Choose your mode" to Light before launching, and check the toolbar, side panels, menus, tooltips, text edits, combo boxes, scrollbars, the viewport overlays and the Delete dialog; verify no dark-palette surface or illegible text remains.
- [x] 5.4 With a track open, flip the Windows mode to Dark and back to Light while the editor runs; verify each flip repaints every surface and overlay on the next frame, the open document survives, and no restart is needed.
- [x] 5.5 Re-check the light theme against a bright track texture in the viewport and record whether the viewport background and the selection cues stay readable; verify the accent, marker and outline colours remain visible against the light background.

## Workflow follow-up

- Archive the change with the OpenSpec archive workflow once the review passes, syncing `editor-appearance` into the main specs.
