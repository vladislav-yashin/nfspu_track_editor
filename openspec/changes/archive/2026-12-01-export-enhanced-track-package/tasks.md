## 1. Package builder

- [x] 1.1 Add a manifest builder for schema 1 with stable identity, display name, optional version and author, and the contract resource roles. Reject invalid metadata and missing or non-relative resources with actionable messages.
- [x] 1.2 Write the ZIP from a freshly validated staging snapshot, with `CustomTracks/<track-id>/`, `manifest.json`, `CustomTracks/<track-id>/README.txt`, store-only entries and deterministic timestamps. Keep the archive root free of loose files and do not include an ASI.

## 2. Editor and MCP integration

- [x] 2.1 Add **Export Enhanced package…** for generated circuits with a metadata dialog, an output-folder choice, and status reporting. Validate only the shipped resources, then run a catalogue-only identity check that ignores the package's own registration row and warns about a remaining match.
- [x] 2.2 Add the `export_enhanced_package` MCP tool with document/revision checks, metadata parameters, the archive path, manifest and validation summary.
- [x] 2.3 Report a rejected export with error codes and counts plus the `validation/report.json` path.

## 3. Verification

- [x] 3.1 Test the archive layout, absence of a root README, manifest fields and limits, identity stability after a rename, missing-resource, invalid-metadata and catalogue-identity warnings, no-ASI rule, byte-identical repeated exports, and that route-relative staging findings do not block distribution.
- [x] 3.2 Document the export flow, archive layout, metadata rules and external loader requirement in the README.
- [x] 3.3 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate export-enhanced-track-package --strict`.

## Follow-up outside this change

In-game acceptance on a clean Enhanced installation with an existing profile, race launch and record persistence requires a published `nfs5_custom_tracks.asi`. It stays with the loader changes `load-custom-track-packages` and `persist-custom-track-records`; this editor change does not claim it.
