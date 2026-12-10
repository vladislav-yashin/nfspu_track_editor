## 1. Export preference

- [x] 1.1 Add the checked-by-default checkbox in the Enhanced export dialog and carry its selection through the shared export metadata.
- [x] 1.2 Add the optional Boolean to MCP, write explicit metadata to the manifest, and identify compatible loader support in the packaged README.

## 2. Verification

- [x] 2.1 Check the initial checkbox state and both exported Boolean values. Verify that MCP omission preserves the manifest shape and invalid inputs produce no ZIP.
- [x] 2.2 Verify a staged export with the compatible loader, run the editor tests, build the release binary, and validate the change under strict OpenSpec rules.
