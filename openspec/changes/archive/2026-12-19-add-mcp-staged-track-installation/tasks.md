# Tasks

## 1. Implementation and focused checks

- [x] 1.1 Define the configured root, inbox, filename and digest contract, receipt storage, limits and failure codes. Test root overlap, missing configuration and Windows aliases.
- [x] 1.2 Implement bounded extraction and distributable validation. Round-trip exporter ZIPs including renamed resources, optional groups and both README names. Test corrupt, oversized, partial and escaping inputs. Test compatible and incompatible Track Loader profiles for explicit track types and high-resolution textures.
- [x] 1.3 Implement locked publication, receipt checks, quarantine and recovery. Inject failures around each rename and receipt update. Test extra files, reused receipts, symlinks, concurrent changes and sibling preservation.
- [x] 1.4 Expose both standalone tools. Document the staging-only workflow and verify install, restart, discover and uninstall against temporary roots with unchanged document and installation hashes.

## 2. Verification

- [x] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-staged-track-installation --strict`.
