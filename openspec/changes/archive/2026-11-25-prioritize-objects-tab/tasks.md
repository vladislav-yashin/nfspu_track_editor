# Tasks

## 1. Scene panel default and order

- [x] 1.1 Present the Objects label before Cameras in the scene panel and keep each label's mode-switch resets attached to its own mode; verify in the running editor that both labels remain selectable and switching modes still clears drag, delete, and draft state.
- [x] 1.2 Initialize the scene panel in Objects mode at startup and confirm the editor opens on Objects with no track loaded and after opening a track.

## 2. Verification

- [x] 2.1 Run `cargo test --locked` and `openspec validate prioritize-objects-tab --strict`; confirm both pass.
- [x] 2.2 Build the release binary with `cargo build --release --locked`.
- [x] 2.3 Update the README scene-panel instructions so the Objects default and the Cameras switch are accurate.

## Workflow follow-up

- Archive the change after review and sync the delta spec into `openspec/specs/track-scene-editing/spec.md`.
