## 1. Enhanced export

- [x] 1.1 Separate native circuit texture checks from Enhanced staging limits and validate the large FSH against the compatible loader contract.
- [x] 1.2 Stream the staged FSH into the ZIP with bounded additional memory and preserve the existing integrity and publication checks.
- [x] 1.3 Reuse the acceleration preference and document the compatible loader and native opt-out behavior in the packaged instructions.

## 2. Verification

- [x] 2.1 Verify desktop and MCP export using a representative FSH above 64 MiB, including staged-to-ZIP byte identity, native opt-out, invalid input, and native export regression checks.
- [x] 2.2 Verify a representative 353 MiB export with the compatible DX11 loader in a live race. Run editor tests, build the release, and validate the change under strict OpenSpec rules.
  - The editor exported a 369,998,380-byte (352.9 MiB) FSH from the Brands Hatch HD installation. The ZIP texture entry is byte-identical to the staged file and to the HD pack used for the live race in `nfs5_track_loader`'s `prototype-external-track-backend` task 3.3 (SHA-256 `5777354189949CAE76EFFFD068389E59228A8722322BD9EF462ED9ADE404BD62`).
  - `cargo test --locked`: 116 passed, 7 ignored. `cargo build --release --locked`: succeeded. `openspec validate export-large-enhanced-texture-packs --strict`: passed.
