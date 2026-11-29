# Design

## Context

See `proposal.md` for the motivation. The current split is:

- `Document::texture_bytes` is the in-place save path. It appends imported textures and writes pending replacements without resizing.
- Generated-circuit staging calls `fsh_export::circuit_archive` before `texture_bytes`, which resamples every entry larger than 256 pixels and rebuilds its mip chain.
- `File > Stage track` and `Save changes` therefore produce different FSH content from the same document state.

The original PC v3.5 renderer previously failed when a package contained two 1024×1024 imported textures. The 256-pixel cap was introduced as a compatibility workaround, not as a format requirement.

## Goals / Non-Goals

**Goals:**

- Make save and stage serialize the same FSH entries, dimensions, pixels, alpha, and mip data.
- Keep hard resource limits: maximum FSH dimension, decoded texture budget, and FSH block size.
- Regenerate replacement mip chains from the replacement dimensions.
- Surface large textures as a non-blocking compatibility warning.

**Non-Goals:**

- Square-POT normalization, texture tiling, or UV remapping.
- Alpha-coverage mip generation for cutout textures.
- RefPack compression of the exported FSH.
- Geometry batching, spatial sections, or other CRP export changes.
- Guaranteeing that the original v3.5 renderer loads 1024×1024 textures.

## Decisions

### Use `Document::texture_bytes` as the only FSH serializer

Generated-circuit staging will stop calling `circuit_archive` and will use the same `texture_bytes` result as in-place saving. `circuit.rs` will stage the template FSH without resampling. This removes the behavioral split rather than trying to make two resamplers agree.

Alternative: keep `circuit_archive` but make it a no-op for dimensions. Rejected because the save path still needs the same preflight and alignment behavior, and two serialization entry points would drift again.

### Replace the resize step with shared preflight validation

`circuit_archive` will be reduced to an archive check (or replaced by a `validate_archive` helper) that parses the final FSH and enforces:

- each image side at most 2048 pixels;
- each image block at most `MAX_BLOCK_SIZE`;
- total decoded mip bytes at most the existing 64 MiB budget.

`texture_bytes` will run this check before returning, so both Save changes and Stage track fail atomically on the same hard limits. The existing `track-package-validation` FSH check remains the publication gate and will also emit the new large-texture warning.

### Align replacements identically in both paths

The save path currently writes replacement payloads without the 16-byte alignment used by `circuit_archive`. The unified writer will use one alignment policy for both paths. Existing FSH parsing does not require the padding, so the policy is an internal layout choice; using alignment in both avoids a second source of byte differences.

### Compute mip levels from the output dimensions

`TexturePixels::new` currently receives `entry.mip_count`, which belongs to the original entry. Replacements must use `max(width, height).ilog2() + 1` clamped to the format's 16-level limit, so a 64×64 entry replaced by 256×256 gets a full 256-chain instead of the old 7-level chain. Untouched entries keep their original payload and mip chain.

Imported images already build a full chain at decode time and need no change.

### Warn, do not block, above 256 pixels

The original renderer's 256-pixel comfort limit becomes a validation warning (`fsh_large_texture`) with the entry name, dimensions, and the limit. The hard limits remain errors. This keeps packages publishable as requested while making the compatibility risk visible in the validation report and MCP responses.

## Risks / Trade-offs

- **Original v3.5 may fail on 1024×1024 textures** → The warning names the risk; full-resolution packages are verified in OpenUnleashed, and the original engine result is recorded. If the original engine fails, the user can reduce the source texture; no silent resize remains.
- **Staged packages become larger** → The 64 MiB decoded budget still bounds them; the size is now predictable because it equals the save path.
- **Full-resolution mip chains increase decoded bytes** → The budget check runs on the actual final chain, not the inherited one.
- **Unified alignment changes saved FSH layout** → The archive reparses and round-trips entry names, pixels, and mip chains; existing tests cover undo/restore and byte preservation of untouched payloads.
