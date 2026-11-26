# Proposal

## Why

The release executable is 45.9 MB, and 14.7 MB of it is the COFF symbol and string table that the GNU linker keeps in the image because the project defines no `[profile.release]` at all. Another ~2.2 MB is unwind metadata, and the code section keeps dead code that a size-optimized link could drop. Release users download and keep the binary on disk, so the payload should shrink without changing what the editor does.

## What Changes

- Add a `[profile.release]` section to `Cargo.toml` that strips symbols, enables cross-crate optimization, and aborts instead of unwinding on panic.
- Choose the release profile values from a recorded measurement series rather than by assumption: baseline, strip only, and strip plus link-time optimization, with `opt-level = 3` and `opt-level = "s"` compared before the final values are committed.
- Record the measured baseline and final executable size in the change's tasks/design as the acceptance evidence.
- Keep `cargo build --release --locked` as the release build command; no build script, no post-processing step, no extra tooling.

Explicitly out of scope:

- Removing the unused `nfs-renderer`/`wgpu` stack from the dependency graph (separate change; needs an upstream Open-Unleashed edit).
- Patching `eframe`/`arboard` to drop the `image`/`moxcms`/`pxfm` color pipeline.
- UPX or any other executable compressor.
- Switching the host toolchain from `x86_64-pc-windows-gnu` to MSVC.

## Capabilities

### New Capabilities

None. This change only selects compiler and linker settings; it adds, removes, or alters no editor behavior that a spec could describe.

### Modified Capabilities

None. No existing requirement changes.

## Impact

- `Cargo.toml`: new `[profile.release]` keys only; application source and dependencies are untouched.
- Build time: link-time optimization makes a clean release build slower; incremental development builds and `cargo test` keep using the existing profiles.
- Runtime: `panic = "abort"` means a panic terminates the process immediately instead of unwinding. The editor has no panic recovery path that depends on unwinding.
- Diagnostics: the shipped binary no longer carries a symbol table, so a shipped-binary backtrace is not symbolizable; development profiles keep their current settings.
