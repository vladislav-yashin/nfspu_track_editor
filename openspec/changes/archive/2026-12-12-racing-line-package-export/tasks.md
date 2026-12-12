## 1. Package export

- [x] 1.1 Declare `racing_line_forward` (`<id>0.lsp`) and `racing_line_backward` (`<id>1.lsp`) in the manifest resources, appended after `start_backward`, and validate both names with the existing resource-reference rules using the `lsp` extension.
- [x] 1.2 Copy the staged `GameData/Track/racer/work/<id>0.lsp` and `<id>1.lsp` into `CustomTracks/<id>/` without regenerating the line geometry, reusing `circuit::line_path` as the only staging-location definition.
- [x] 1.3 Update the package README so it names the racing-line resources it declares.

## 2. Export gate

- [x] 2.1 Require both racing lines in `ResourceScope::Distributable` and report a `line_missing` error per missing direction, keeping route-relative line checks out of that scope.
- [x] 2.2 Keep the copy step's own missing-file error, so an export attempted without the validation gate still writes no archive.

## 3. Tests

- [x] 3.1 Assert an export contains `CustomTracks/test_oval/test_oval0.lsp` and `test_oval1.lsp` with the staged bytes, and that both manifest keys are declared.
- [x] 3.2 Assert a staged package without racing lines is reported incomplete: `line_missing` in the distributable report and no ZIP from the export, naming the missing file.
- [x] 3.3 Update the existing distributable-scope test, which asserted that missing racing lines do not block that scope.

## 4. Documentation

- [x] 4.1 Update the README export section: shipped file list, manifest keys and the loader contract requirement.
- [x] 4.2 Record the loader-side follow-up: accept the two roles, serve `<id><0|1>.lsp` from the package directory and answer `GameData\Track\racer\work\<stem><0|1>.lsp`.

## 5. Verification

- [x] 5.1 Run `cargo fmt --check`, `cargo clippy --locked --all-targets`, `cargo test --locked` and `cargo build --release --locked`.
- [x] 5.2 Run `openspec validate racing-line-package-export --strict`.
