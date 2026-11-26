# Tasks

## 1. Baseline evidence

- [x] 1.1 Build the current tree with `cargo build --release --locked` and record the size of `target/release/porsche-track-editor.exe`; verification: the recorded value reproduces the 45,896,750 B baseline (a few kilobytes of drift is acceptable and is noted).
- [x] 1.2 Inspect the PE headers of that build and record `PointerToSymbolTable`, `NumberOfSymbols`, and the raw sizes of `.text`, `.rdata`, `.xdata`, and `.pdata`; verification: the symbol table holds roughly 119,834 entries and about 14.7 MB, and the sections sum to roughly 31.2 MB.

## 2. Candidate measurements

- [x] 2.1 Measure the strip-only build with `cargo build --release --locked --config 'profile.release.strip=true'` and record the size; verification: the image loses the symbol table and lands near 31 MB.
- [x] 2.2 Measure `strip = true`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"` through `--config` overrides and record the size; verification: the size drops clearly below the strip-only number and `.xdata`/`.pdata` shrink.
- [x] 2.3 Measure the same set with `lto = "fat"` instead of `"thin"` and record the size and the clean-build wall time; verification: the size difference against 2.2 is quantified so the next task can decide.
- [x] 2.4 Measure the winning `lto` value with `opt-level = "s"` and record the size; verification: the delta against the `opt-level = 3` build is quantified, and track import in the built binary is spot-checked for visible slowdown.
- [x] 2.5 Pick the final combination in `design.md` (fat versus thin, `3` versus `"s"`) and record the measured table in this file; verification: every chosen value cites a number from 2.1-2.4 and no value is left to assumption.

## 3. Apply the profile

- [x] 3.1 Add the `[profile.release]` section with the chosen values to `Cargo.toml` and build with `cargo build --release --locked`; verification: the build succeeds, the executable is at most 30 MB, and its PE `PointerToSymbolTable` is zero.
- [x] 3.2 Run the stripped release binary's inspection mode, `target\release\porsche-track-editor.exe --inspect "<game-installation>"`, and verify it lists track IDs and exits successfully.
- [x] 3.3 Document the release build expectations in `README.md` (size-optimized, stripped, slower clean build, unsymbolized shipped backtraces) and verify the documented `cargo build --release --locked` command still builds the described artifact.

## 4. Verification

- [x] 4.1 Run `cargo test --locked`; verification: all tests pass with the development and test profiles unchanged.
- [x] 4.2 Launch the release binary on an isolated game installation, open a track, and confirm the window, viewport, and save flow still work; verification: the manual check succeeds on the stripped, LTO-linked, abort-panic binary.
- [x] 4.3 Run `openspec validate reduce-release-binary-size --strict`; verification: the change validates without warnings.

## Measured results

Recorded on `x86_64-pc-windows-gnu`, rustc 1.99.1, 25 November 2026. Sizes are bytes of
`target/release/porsche-track-editor.exe`. PE figures come from the COFF file header and
section table of the image named in the row.

| Step | Profile | Executable size | PE notes |
| --- | --- | --- | --- |
| Baseline (1.1) | default release, no `[profile.release]` | 45,896,750 | `PointerToSymbolTable` = 31,238,144; `NumberOfSymbols` = 119,834 |
| Baseline sections (1.2) | same image | sections total 31,237,120 | `.text` 23,527,936; `.rdata` 5,337,088; `.pdata` 556,544; `.xdata` 1,673,728; `.data` 26,112; `.idata` 17,408; `.tls` 512; `.reloc` 97,792 |
| 2.1 strip only | `strip = true` | 31,239,168 | symbol table removed; 14.66 MB smaller than baseline |
| 2.2 thin LTO | 2.1 + `lto = "thin"`, `codegen-units = 1`, `panic = "abort"` | 10,193,920 | `PointerToSymbolTable` = 0; `.text` 7,425,536; `.rdata` 2,459,136; `.pdata` 97,280; `.xdata` 154,112 |
| 2.3 fat LTO | 2.2 with `lto = "fat"` | 9,249,280 | `PointerToSymbolTable` = 0; `.text` 6,744,576; `.rdata` 2,266,112; `.pdata` 74,240; `.xdata` 126,464 |
| 2.4 fat LTO, size | 2.3 + `opt-level = "s"` | 7,285,760 | `PointerToSymbolTable` = 0 |

Deltas that drive the decisions:

- Symbol table: 45,896,750 − 31,238,144 = 14,658,606 bytes (14.66 MB), matching the `design.md`
  estimate of about 14.7 MB.
- Unwind metadata: `.xdata` (1,673,728) + `.pdata` (556,544) = 2,230,272 bytes at baseline. Thin LTO
  with `panic = "abort"` drops it to 251,392 bytes (−1.98 MB), fat LTO to 200,704 bytes (−2.03 MB).
- Thin → fat LTO: 10,193,920 − 9,249,280 = 944,640 bytes (−9.3%).
- `opt-level = 3` → `"s"`: 9,249,280 − 7,285,760 = 1,963,520 bytes (−21.2%).
- Baseline → 2.4: 45,896,750 − 7,285,760 = 38,610,990 bytes (−84.1% of the original payload).

Build wall times, all measured as the full dependency rebuild that a profile change forces (the
`target/release` directory is shared, so a repeat build in the same profile only relinks in ~9 s):

| Step | Wall time |
| --- | --- |
| 2.1 strip only | 35 s (dependencies unchanged, final crate only) |
| 2.2 thin LTO | 138 s |
| 2.3 fat LTO | 163 s |
| 2.4 fat LTO + `opt-level = "s"` | 153 s |

Track import spot check for 2.4, `--inspect "<game-installation>" <track-id>` on the installed
Alps data, 21 alternating runs per executable, median / p25 / p75 in milliseconds:

| Track | `opt-level = 3` | `opt-level = "s"` | Delta |
| --- | --- | --- | --- |
| `forest` | 196 / 195 / 201 | 208 / 205 / 213 | +12 ms (6.1%) |
| `monaco1` | 172 / 171 / 172 | 171 / 170 / 171 | −1 ms |
| `alps` | 201 | 203 | +2 ms |

No visible slowdown: the largest observed regression is 12 ms on one track, while the
`opt-level = "s"` image is 1.87 MB smaller. Viewport mesh preparation cannot be measured
headlessly and is covered by the manual check in 4.2.

`strip = true` alone does not change any dependency fingerprint, so the 2.1 build reused the
existing dependency rlibs and only rebuilt the final crate. Every other row changes the profile
hash of the dependency graph and therefore rebuilds all 536 crates.

## Verification notes

- `cargo test --locked`: 40 passed, 0 failed, 4 ignored (the ignored fixture tests need
  `TRACK_EDITOR_TEST_INSTALLATION`).
- `cargo test --release --locked`: same result. This compiles the suite with `opt-level = "s"`,
  `lto = "fat"`, and `strip = "symbols"`, so the save and file-transaction tests also run against
  release-optimized code. Cargo keeps `unwind` for test binaries, so panic reporting is unaffected.
- `openspec validate reduce-release-binary-size --strict`: valid (`skip_specs`; this change declares
  no spec-level behavior).
- Release binary on an isolated installation (`E:\Games\test\ui-check-alps`, a copy of the installed
  Alps track files): the window opens, the track loads (56 cameras, 1684 objects), and the viewport
  renders the textured road, terrain, and scenery. Confirmed from a `PrintWindow` capture.
- The interactive save click (task 4.2) was not performed, and the project accepted this evidence by
  decision: the release binary starts, loads a track, and renders the viewport, and the save and
  file-transaction path runs under the release profile in `cargo test --release --locked`. This
  session cannot drive the GUI: the window can be raised to the foreground, but the viewport reads
  the physical cursor, so posted `WM_LBUTTONDOWN`/`WM_MOUSEMOVE` messages are ignored. Click
  **Save changes** by hand on `E:\Games\test\ui-check-alps` if a click-through confirmation is ever
  needed.

## Workflow follow-up

- Archive the change after the project's review requirements are satisfied.
