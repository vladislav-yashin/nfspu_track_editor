# Tasks

## 1. Import and preview

- [x] 1.1 Evaluate Open-Unleashed loader and viewer reuse, record the dependency and distribution decision in English, and verify that the chosen import route loads the Alps resource bundle.
- [x] 1.2 Add installation selection and Alps import, document setup in English, and verify successful loading and readable missing-file and parse errors.
- [x] 1.3 Render the track and selectable camera markers in a navigable 3D viewport. Verify that selecting a marker shows the matching game-space position from the scene.

## 2. Camera editing and export

- [x] 2.1 Implement validated move commands, document revisions, and shared undo and redo. Verify manual moves, invalid coordinates, no-op moves, redo invalidation after a new move, and revision changes after undo and redo.
- [x] 2.2 Preserve camera position token spans and implement staged export. With synthetic scenes, verify an exact unchanged export, reparsing with edited positions, preservation of untouched bytes, and protection of the source and previous staged output when export fails.
- [x] 2.3 Wire manual editing, undo and redo, and staged export into the UI. Verify them from the viewport and document the manual workflow and staging layout in English.

## 3. Embedded MCP

- [x] 3.1 Add the user-enabled endpoint and session credential. Verify loopback binding, tool discovery, and rejection of unauthorized requests and invalid Host or Origin headers.
- [x] 3.2 Bind context and move tools to the editor service. Verify empty and selected context, successful moves, stale and repeated requests, and one shared history entry per committed move.
- [x] 3.3 Write an English MCP connection and editing guide using portable placeholders. Follow it with an external MCP client while the editor is running.

## 4. End-to-end verification

- [x] 4.1 Open Alps, select a camera, move it manually, then move it from an external MCP client. Undo and redo through the UI and export the resulting scene. Verify the staged coordinates, untouched scene bytes, and original installation hashes.
- [x] 4.2 Verify the exported camera in OpenUnleashed using isolated game data and matching baseline and candidate renders of the same replay. Confirm that the frame changes when the edited camera is active, then restore the scene and verify its original hash and the matching baseline frame. Record the result and English reproduction steps with portable placeholders.

The editor integration check changed exactly one coordinate token in the staged Alps scene.

OpenUnleashed replay verification passed with the upstream Alps `.prpl` fixture. The same executable rendered baseline, candidate, and restored-baseline frames with `NFS_VIEW=12`, `--replay "<alps-replay>"`, and `--autotest 8 --screenshot "<frame.png>"`. The candidate frame differed at 124,913 of 129,600 pixels. The two baseline PNGs matched byte for byte, and the restored scene matched its original SHA-256 hash.
