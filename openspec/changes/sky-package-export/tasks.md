## 1. Package export

- [x] 1.1 Declare the optional group `sky_textures` (`<id>_sky.fsh`), `sky_geometry` (`<id>_sky.bin`) and `sky_config` (`<id>_sky.txt`) in the manifest, filled from one all-or-none decision over the staged `GameData/Track/Sky` files, and validate the three names with the existing resource-reference rules.
- [x] 1.2 Copy the staged sky files into `CustomTracks/<id>/`, reusing `circuit::sky_path` and `circuit::SKY_EXTENSIONS` as the only definition of the staging layout.

## 2. Export gate

- [x] 2.1 Report a partial sky group from `check_resources` as `sky_incomplete`, naming the missing file and its staged path, for every scope that requires resources.
- [x] 2.2 Keep the copy step's own missing-file error and the manifest builder's all-or-none error, so an export attempted without the validation gate still writes no archive.

## 3. Tests

- [x] 3.1 Assert a complete group is declared with the `_sky` names and shipped with the staged bytes.
- [x] 3.2 Assert a circuit without a sky declares none of the three resources and ships no `_sky` file.
- [x] 3.3 Assert a partial group is reported as `sky_incomplete` and keeps the archive unwritten.

## 4. Documentation

- [x] 4.1 Update the README export section: the three shipped files, the manifest keys, the all-or-none rule and the reason for the `_sky` stems.
- [x] 4.2 Record the loader-side follow-up: accept the three roles, serve them and answer `GameData\Track\Sky\<stem>.{fsh,bin,txt}` from the package.

## 5. Verification

- [x] 5.1 Run `cargo fmt --check`, `cargo clippy --locked --all-targets`, `cargo test --locked` and `cargo build --release --locked`.
- [x] 5.2 Run `openspec validate sky-package-export --strict`.
