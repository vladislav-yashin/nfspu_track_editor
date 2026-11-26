# Design

## Context

See `proposal.md` for motivation. The facts that shape the approach come from reading the current release image (`target/release/porsche-track-editor.exe`, built by `cargo build --release --locked` on `x86_64-pc-windows-gnu` with rustc 1.99.1 and no `[profile.release]`):

```
45,896,750 B total
  sections                    31.2 MB
    .text       23.5 MB
    .rdata       5.3 MB
    .xdata       1.7 MB   unwind metadata
    .pdata       0.6 MB   unwind tables
  COFF symbol + string table  14.7 MB   (119,834 symbols)
```

Symbol-level attribution of the ~29.7 MB of sections shows reachable code that a cross-crate optimizer could partly remove, for example `pxfm` (1.3 MB of Bessel/gamma tables pulled in through `image -> moxcms`), the `naga` backends, and duplicated generic instantiations across the 16 codegen units that the default release profile uses.

Constraints:

- The release build command is fixed by `AGENTS.md`: `cargo build --release --locked`.
- Game data is read-only and unrelated to the build; no runtime resource is affected.
- The default host target is `x86_64-pc-windows-gnu`, where symbols live inside the executable rather than in a separate PDB.

## Goals / Non-Goals

**Goals:**

- Ship a release executable below 30 MB without touching application source.
- Keep the change limited to `[profile.release]` in `Cargo.toml`.
- Base every profile value on a measured before/after comparison recorded in this change.

**Non-Goals:**

- Changing the dependency graph, toolchain, or linker.
- Post-build compression or installers.
- Preserving symbolic backtraces for shipped release builds.

## Decisions

### 1. `strip = true`

The GNU linker writes a 14.7 MB COFF symbol and string table into the image. `strip = "debuginfo"` would not remove it, because on this target that table is not DWARF debug info; `strip = "symbols"` (or its `true` alias) does.

- Alternative: run `strip` as a post-build step. Rejected: it adds a manual step and breaks the plain `cargo build --release --locked` workflow.

### 2. `lto = "fat"` with `codegen-units = 1`

Default release settings keep 16 codegen units per crate, so one reachable symbol can pull a whole unit into the link. Cross-crate LTO lets the optimizer drop unreachable functions, which is where the `pxfm`/`naga` residue and duplicate monomorphizations go.

Measured (`tasks.md`, steps 2.2 and 2.3): thin LTO with `panic = "abort"` lands at 10,193,920 B, fat LTO at 9,249,280 B. Fat LTO wins by 944,640 B (−9.3%) for 25 s more build time (138 s → 163 s), so `"fat"` is kept.

- Alternative: `lto = "thin"`. Cheaper to build and usually most of the win; kept as the fallback, but the measured 0.94 MB gap justifies the fat setting.
- Fat LTO already implies whole-program codegen; `codegen-units = 1` makes the setting explicit and avoids the thumbv7-style surprise if `lto` is ever relaxed.

### 3. `panic = "abort"`

This removes unwind paths, `.eh_frame`-style metadata (`.pdata`/`.xdata`, ~2.2 MB together), and the landing pads that LTO then no longer has to keep.

Measured (`tasks.md`): `.xdata` + `.pdata` go from 2,230,272 B at baseline to 251,392 B with thin LTO and 200,704 B with fat LTO.

- The editor has no `catch_unwind` and no worker-thread recovery that relies on unwinding; a panic is already fatal to the session.
- Development and test profiles keep the default `unwind`, so `cargo test --locked` still reports panics normally.

### 4. `opt-level = "s"`, decided by measurement

`design.md` originally defaulted to `opt-level = 3` and allowed `"s"` only for a clear win. The measurement series gives one:

- `opt-level = 3` with fat LTO: 9,249,280 B.
- `opt-level = "s"` with fat LTO: 7,285,760 B, i.e. 1,963,520 B smaller (−21.2%).
- Track import cost, 21 alternating `--inspect` runs per build: `forest` 196 → 208 ms (+12 ms), `monaco1` 172 → 171 ms, `alps` 201 → 203 ms (+2 ms).

A 1.87 MB saving for at most 12 ms on a one-off track load is a clear win, so `opt-level = "s"` is chosen. Viewport mesh preparation is not measurable headlessly; the manual check in `tasks.md` 4.2 covers it.

### 5. Measure with `--config` overrides, commit once

Profile values are compared with `cargo build --release --locked --config 'profile.release.<key>=<value>'`, so the comparison itself does not churn `Cargo.toml`. Only the winning combination is written into the manifest, and the recorded sizes go into `tasks.md` as the acceptance evidence.

### 6. Keep `[profile.dev] debug = 0` untouched

Nothing in this change needs to affect development builds or test runtimes.

### Final profile

The measured series picks this combination, which is what lands in `Cargo.toml`:

```toml
[profile.release]
opt-level = "s"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = "symbols"
```

- 45,896,750 B (no profile) → 7,285,760 B, 38,610,990 B smaller.
- `strip = "symbols"` is the explicit form of `strip = true`; it is what removes the 14.66 MB COFF symbol and string table.
- Build cost: a clean release build rebuilds all 536 crates in about 153 s instead of a much shorter default-profile build. A repeat build in the same profile relinks in about 9 s.

## Risks / Trade-offs

- **Clean release builds get 2-3x slower** → measured at 153-163 s for a full rebuild; `lto = "thin"` remains the fallback and saves 25 s but costs 0.94 MB.
- **`panic = "abort"` changes failure behavior**: a panic no longer unwinds the main thread and cannot be caught → the application has no unwinding recovery path today, and the manual smoke test covers startup, track open, viewport, and save.
- **Shipped binaries lose the symbol table**, so a user-supplied crash address cannot be symbolized → acceptable for a desktop release; keep the unstripped binary locally when diagnosing, or rebuild without `strip`.
- **`opt-level = "s"` can regress import time**: measured at +2 ms (`alps`) and +12 ms (`forest`), 0 ms on `monaco1`, for a 1.87 MB saving → accepted; the manual check covers viewport preparation.
- **Fat LTO can expose latent UB/ODR issues** as wrong behavior rather than a link error → the test suite plus the documented manual verification step in `README.md` is the guard.

## Migration Plan

No data or API migration. Roll out with the next release build; rollback is deleting the `[profile.release]` section and rebuilding.
