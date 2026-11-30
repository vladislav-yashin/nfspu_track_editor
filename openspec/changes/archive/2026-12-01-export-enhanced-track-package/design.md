# Design

## Context

The editor already stages a generated circuit as `GameData/Track/<track-id>.*`, runs a static preflight and publishes the snapshot transactionally. `nfs5_track_loader` defines schema 1 of a `CustomTracks/<track-id>/` package with a versioned `manifest.json` and package-relative resource names. The loader ASI is still being implemented in its own repository, so this change covers the editor side only.

## Goals / Non-Goals

**Goals**

- Produce a redistributable ZIP that players can extract into the game root.
- Reuse the existing staged resources and validation gate instead of building a second exporter.
- Let the author set the display name, version and author in both UI and MCP.
- Report invalid metadata, missing resources or failed validation before writing an archive.

**Non-Goals**

- Shipping, building or version-checking `nfs5_custom_tracks.asi`.
- Editing the stock catalogue, locale tables or save records.
- In-game acceptance on a clean Enhanced installation; that belongs to the loader changes.

## Decisions

### Export validation scope

`Document::export_enhanced_package` prepares the same snapshot as `stage_track`, then validates it with a distributable scope: geometry, textures, edges and both start scenes, the manifest, and the installation identity. The archive contains no route metadata, racing lines, catalogue or locale overlay, so the route-relative staging findings (route coverage, barriers, start grid, racing lines, start-scene slicing, visual road coverage) do not block distribution. They stay in `stage_track`, where the editor generated the package from the route. A failed resource or identity check keeps the scratch package available and writes no ZIP. The exporter then reads only the contract resources from `GameData/Track/<track-id>.*` in that snapshot.

Identity is checked separately against the source installation catalogue: the circuit's own appended row is subtracted when the package declares a primary registration, and any remaining match is a warning, not a block. The editor cannot tell a built-in row from a row that an earlier staging appended, because the source catalogue holds both; the loader remains the authority and rejects a package whose identity belongs to a built-in circuit.

### Package layout and manifest

The archive root mirrors the game root and contains only `CustomTracks/`:

```text
CustomTracks/<track-id>/manifest.json
CustomTracks/<track-id>/README.txt
CustomTracks/<track-id>/<track-id>.crp
CustomTracks/<track-id>/<track-id>.fsh
CustomTracks/<track-id>/<track-id>.edg
CustomTracks/<track-id>/<track-id>.env
CustomTracks/<track-id>/<track-id>.map
CustomTracks/<track-id>/<track-id>_fstart.scn
CustomTracks/<track-id>/<track-id>_bstart.scn
CustomTracks/<track-id>/<track-id>_cameras.scn   (when present)
```

The README lives inside the package directory because Windows file names are case-insensitive. A root `README.txt` would overwrite the stock `readme.txt` in the game root, and the loader ignores package files outside the `<track-id>` namespace.

The manifest is schema 1 with the same field names, limits and resource roles as the loader contract. `name` is required, `version` and `author` are optional and omitted when empty. Resource references are plain file names derived from the stable ID, never absolute paths or directory traversal.

### Metadata and identity

The display name defaults to the editor's existing ID-derived title (`test_oval` becomes `Test Oval`) and must be 1-19 printable ASCII characters without surrounding whitespace. The version defaults to `1.0.0` and is limited to 32 printable ASCII characters. The author is optional and limited to 64 printable ASCII characters. The track ID comes from the generated circuit marker and is never derived from the display name, so renaming a circuit keeps its identity and package path.

### ZIP writer

The project does not depend on a ZIP crate. The exporter writes a store-only ZIP (method 0) with UTF-8 names, CRC-32 checksums, 32-bit sizes and a fixed 1980 timestamp. Entries are rejected when the archive would exceed the classic ZIP limits. A fixed timestamp makes repeated exports of the same snapshot byte-identical, which the tests use to verify deterministic output.

### UI and MCP entry points

The **Track…** menu gains **Export Enhanced package…** for generated circuits. It opens a modal with the prefilled metadata, states that the loader is not included, and then asks for an output folder. MCP adds `export_enhanced_package` with `document_id`, `expected_revision`, `staging_directory`, `name` and optional `version`/`author`, returning the archive path, track ID, manifest and validation summary. Both paths call the same document method.

### Failure reporting

A rejected export keeps the scratch package and reports the error codes with their counts plus the `validation/report.json` path. Rejections can produce hundreds of repeated findings (a mismatched wall file produced 650 barrier findings in one run), so a bare count is not actionable.

### The loader stays external

The archive intentionally does not contain `nfs5_custom_tracks.asi`. The README states the Enhanced requirement, the loader file name, the supported package schema and the extraction steps. This keeps the package independent of the loader build and avoids shipping an ASI the editor cannot verify.

## Risks / Trade-offs

- **Contract drift** - the editor mirrors schema 1 locally. A loader field or limit change needs a matching editor change; tests pin the field names and limits.
- **No loader validation** - the editor can validate the manifest and resources but not whether a player's loader build accepts them. The README requires a schema 1 loader build.
- **ZIP limits** - store-only ZIP avoids compression dependencies but produces larger downloads. The classic 4 GiB and 65535-entry limits are far above circuit resources.
- **Staging cost** - export prepares a full snapshot and validates its resources before duplicating them into the archive. This is the same cost as staging and keeps the validation evidence.
