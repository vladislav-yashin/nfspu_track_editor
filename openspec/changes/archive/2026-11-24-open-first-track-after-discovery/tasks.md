# Tasks

## 1. Discovery returns the default track

- [x] 1.1 Change `Editor::discover` to return the first sorted track ID on success and `None` on failure while preserving the current installation and document state; verify with `cargo test --locked` and a unit test covering a sorted multi-track installation.
- [x] 1.2 Auto-open the reported track after selecting an installation in the toolbar, using the existing replacement confirmation; verify manually that choosing a folder opens the first track and that unsaved edits prompt before switching.

## 2. Launch behavior

- [x] 2.1 Open the first available track at startup when `--open <installation>` omits a track ID, while an explicit ID still wins without loading another track first; verify with `cargo test --locked` and a manual launch of both argument forms.
- [x] 2.2 Update the README installation and launch instructions to describe the default track; verify the documented commands match the implemented behavior.

## 3. Integration verification

- [x] 3.1 Verify that selecting a folder whose first track fails to load reports the error, keeps the active document and its save target, and opens nothing; document the check result in the change summary.
- [x] 3.2 Run `cargo test --locked` and `openspec validate open-first-track-after-discovery --strict`; confirm both pass.

## Workflow follow-up

- Archive the change after review and sync the delta spec into `openspec/specs/track-scene-editing/spec.md`.
