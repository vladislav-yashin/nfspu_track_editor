# Proposal

## Why

At race start the engine builds `GameData\Track\racer\work\<stem><0|1>.lsp` from the catalogue
record's stem and loads it through `FILE_loadpack`. When both roots miss, it shows the modal dialog
`FILE_loadpack - unable to unpack file` and falls back to a zero-filled racing line. The editor
already generates both files while staging a circuit, but the Enhanced package export leaves them
out, so an exported package cannot satisfy that load and the engine keeps its fallback line.

## What Changes

- Copy the staged `GameData/Track/racer/work/<track-id>0.lsp` and `<track-id>1.lsp` files into
  `CustomTracks/<track-id>/` beside the other resources. The staged files stay the single source;
  the export copies them and does not regenerate line geometry.
- Declare them in the manifest as the required resources `racing_line_forward` (`<track-id>0.lsp`)
  and `racing_line_backward` (`<track-id>1.lsp`), appended after the existing keys, validated under
  the same plain-file-name and 96-character limits as the other resources.
- Require both files in the distributable preflight, so a staged package that has no racing lines -
  for example one produced by an earlier export - is reported as incomplete with `line_missing`
  instead of being exported silently.
- Update the package README and the export documentation, which currently state that the archive
  carries no racing lines.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `enhanced-track-package-export` adds the two racing-line resources to the archive and to the
  distributable validation gate, and requires both files before a ZIP is written.

## Impact

`src/enhanced_export.rs`, `src/validation.rs` and the package README text; the staged file set in
`src/circuit.rs` and `src/document.rs` is unchanged because the lines are already written there.

The two manifest keys are not part of the loader's published schema 1 resource set. That contract
lists `geometry`, `textures`, `edges`, `environment`, `map`, `start_forward`, `start_backward` and
the optional `cameras`, and its manifest parser rejects unknown fields, so a package exported by
this change needs a loader build that accepts `racing_line_forward` and `racing_line_backward`,
serves `<track-id><0|1>.lsp` from the package directory, and answers the engine's request for
`GameData\Track\racer\work\<stem><0|1>.lsp`. Coordinating that contract revision with
`nfs5_track_loader` is out of scope here and is recorded as the follow-up in the design.
