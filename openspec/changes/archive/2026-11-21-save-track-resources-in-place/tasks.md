# Tasks

## 1. Document persistence

- [x] 1.1 Reuse the camera, forward SCN, and CRP writers to save changed files into the active track's installation. Verify round trips and unchanged file bytes on isolated data.
- [x] 1.2 Track saved state per file and report partial results and external file changes. Verify that undo after saving can restore the loaded bytes, a failed replacement preserves the prior file, and retry skips files already saved.

## 2. Desktop workflow

- [x] 2.1 Replace Stage export with Save changes and base track replacement prompts on unsaved edits. Verify the toolbar status, disabled state, and destination when the picker points to another installation. Update the README editing workflow and OpenUnleashed instructions.

## 3. Integration verification

- [x] 3.1 Run `cargo test --locked` and `openspec validate save-track-resources-in-place --strict`. Verify a saved camera change in OpenUnleashed with an isolated installation and matching baseline, candidate, and restored replay runs. Reset Computer Use after the final UI check if used.
