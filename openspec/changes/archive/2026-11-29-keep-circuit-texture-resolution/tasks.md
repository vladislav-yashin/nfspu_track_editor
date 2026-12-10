# Tasks

## 1. Unify the FSH path

- [x] 1.1 Make generated-circuit staging use `Document::texture_bytes` and remove the `circuit_archive` resize call from staging and template generation. Verify a test that saves and stages the same document state produces identical FSH bytes.
- [x] 1.2 Replace the resize step with a shared preflight that enforces the 2048-pixel maximum dimension, the `MAX_BLOCK_SIZE` limit, and the 64 MiB decoded-texture budget for both save and stage. Verify one test per limit fails the same way in both paths.
- [x] 1.3 Apply one replacement-alignment policy to both save and stage. Verify the existing FSH round-trip, untouched-entry, and undo/restore tests still pass.

## 2. Regenerate mip levels

- [x] 2.1 Compute replacement mip levels from the output dimensions instead of `entry.mip_count`. Verify replacing a 64×64 entry with 256×256 produces a complete 256 chain after save and stage.
- [x] 2.2 Guard `TexturePixels::new` against duplicate 1×1 levels and levels beyond the format limit. Verify the texture unit tests cover the boundary counts.
- [x] 2.3 Keep untouched entries and imported textures on their existing chains. Verify a staged and saved FSH preserves the original chain for an entry without a replacement.

## 3. Report the compatibility warning

- [x] 3.1 Add the `fsh_large_texture` warning to FSH validation for entries above 256 pixels on either side. Verify the validation test reports a warning, keeps the package publishable, and includes the entry dimensions.
- [x] 3.2 Expose the warning through the existing stage and validation responses without adding a blocking error. Verify an MCP stage test that retains a 1024×1024 texture returns the warning code and a publishable package.
- [x] 3.3 Update the README export-profile and texture sections to state that save and stage preserve dimensions, that 1024×1024 is allowed, and that the original v3.5 renderer may reject large textures. Verify the documented wording matches the implemented limits.

## 4. Verification

- [x] 4.1 Run `cargo test --locked` and confirm the updated FSH, document, validation, and MCP tests pass.
- [x] 4.2 Run `cargo build --release --locked` and confirm the release binary builds.
- [x] 4.3 Stage a circuit with a 1024×1024 texture and complete a full-lap check in OpenUnleashed using isolated game data. Record the original PC v3.5 result with the full-resolution package. The user confirmed that the full-resolution package worked in manual verification.
- [x] 4.4 Run `openspec validate keep-circuit-texture-resolution --strict` and confirm the change is valid.

## Workflow follow-up

- Archive the change after implementation and both-engine verification satisfy the project review requirements.
- Sync the delta specs into the main specs and run `openspec validate --specs --strict`.
