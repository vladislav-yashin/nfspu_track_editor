# Tasks

## 1. Implementation and focused checks

- [ ] 1.1 Define the configured root, inbox, filename and digest contract, receipt storage, limits and failure codes. Test root overlap, missing configuration and Windows aliases.
- [ ] 1.2 Implement bounded extraction and distributable validation. Round-trip exporter ZIPs including renamed resources, optional groups and both README names. Test corrupt, oversized, partial and escaping inputs. Test compatible and incompatible Track Loader profiles for explicit track types and high-resolution textures.
- [ ] 1.3 Implement locked publication, receipt checks, quarantine and recovery. Inject failures around each rename and receipt update. Test extra files, reused receipts, symlinks, concurrent changes and sibling preservation.
- [ ] 1.4 Expose both standalone tools. Document the staging-only workflow and verify install, restart, discover and uninstall against temporary roots with unchanged document and installation hashes.

## 2. Verification

- [ ] 2.1 Run `cargo test --locked`, `cargo build --release --locked` and `openspec validate add-mcp-staged-track-installation --strict`.

Branch status on 2026-12-16: orch/add-mcp-staged-track-installation/integration (eb6abba) implements 1.1-1.4 and its branch checklist records those tasks complete. It is not in main or the installed editor. Verify publication and recovery on the reconciled build using managed temporary roots; a manually copied live package is not evidence for this contract.
