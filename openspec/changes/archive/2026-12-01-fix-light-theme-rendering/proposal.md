# Proposal

## Why

The editor renders incorrectly when Windows is set to the light app theme. `Editor::new` builds its palette on `Visuals::dark()` and installs it with `egui::Context::global_style_mut`, which in egui 0.34 mutates only the style of the theme that is active at that moment. Because egui's `theme_preference` defaults to `System`, the custom palette lands on one of the two styles and the other stays at egui's stock colours. When Windows reports light (winit forwards `ThemeChanged` into `RawInput::system_theme`), the app switches to egui's stock light style: menus, tooltips, text edits, combo boxes and scrollbars become near-white, while panel frames, viewport overlays, muted labels and the error banner keep their hardcoded dark colours. The result is low-contrast text and an inconsistent chrome instead of a light theme.

## What Changes

- Introduce a palette abstraction with a dark set (today's values) and a matching light set, replacing the free-standing `ACCENT`/`MUTED`/`GRAPHITE`/`SURFACE`/`RECESSED`/`BORDER`/`WARNING`/`DANGER` constants.
- Install both palettes on their own egui styles (`dark_style` and `light_style`) at startup so that whichever theme is active — at launch or after an OS theme change — renders with an intentional palette.
- Keep the stock theme preference (`System`): the editor continues to follow the Windows light/dark setting without an in-app override.
- Route every custom-painted element through the active palette instead of compile-time colours: panel frames, compact inspector, viewport background, empty-viewport hint, viewport help box, camera markers and their labels, selection and gizmo colours, silhouette lines, edge overlays, texture-preview checkerboard, scene rows and the destructive Delete button.
- Verify readability for both palettes with a contrast check, so the light theme is not just "different" but legible.

## Capabilities

### New Capabilities

- `editor-appearance`: the editor chrome adapts to the operating system's light or dark appearance, with a palette per theme and readable contrast for panel text, muted annotations, warnings, errors, selection and overlays.

### Modified Capabilities

None. No existing capability specifies editor chrome, colours or theming.

## Impact

- `src/app.rs`: palette definition and style installation in `Editor::new`, plus every custom paint and label-colour call site (roughly 80 references to the colour constants).
- `src/viewport.rs`: unchanged rendering; its GL surface relies on the panel fill it is drawn into, so it inherits the active palette.
- No change to document, import, export, validation or MCP behaviour, and no format or compatibility impact.
- New unit tests cover palette installation per theme and text contrast; the change is verified manually by switching the Windows app theme while the editor runs.
