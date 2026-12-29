# NFSPU Track editor

NFSPU Track editor is a desktop editor for **Need for Speed: Porsche Unleashed** (PC v3.5) tracks. It opens installed tracks in a 3D viewport and edits replay cameras, scene placements, and track geometry. A local MCP client can edit the same document and use the editor's undo history.

## Features

- **3D track viewport.** Renders the installed track's own meshes and textures and provides camera navigation, object selection, and transform gizmos.
- **Track editing.** Edit replay cameras, scene placements, track geometry, collision edges, racing lines, sky and weather, and opening flythrough cameras with shared Undo and Redo history.
- **Scenery and textures.** Import self-contained GLB models into track resources, replace shared track textures, and author local texture and UV overrides.
- **Playable circuits.** Generate closed circuits from JSON routes, update them through MCP, validate packages, and export Track Loader ZIPs for the original PC executable and OpenUnleashed.
- **MCP automation.** A loopback-only MCP server exposes context reads, atomic edits and batches, previews, viewport screenshots, exports, and staged track installation.
- **Transactional output.** Validate and publish changes atomically, with recovery journals for interrupted saves and source-preserving edits for untouched bytes.

## Screenshots

**Object editing on Farmland:** select a scenery object, adjust its transform using the gizmo or inspector, and inspect its textures.

![NFSPU Track Editor object editing on Farmland, with selection and transform gizmo](docs/screenshots/farmland-object-editor.png)

**Collision-edge editing in Monaco:** inspect the selected edge, edit endpoints and choose the wall material.

![NFSPU Track Editor collision-edge editing in Monaco, with highlighted boundaries](docs/screenshots/monaco-collision-edges.png)

## Contents

- [Run on Windows](#run-on-windows)
- [Build a release](#build-a-release)
- [Using the editor](#using-the-editor)
- [Connect an MCP client](#connect-an-mcp-client)
- [Create a playable circuit](#create-a-playable-circuit)
- [Verify in OpenUnleashed](#verify-in-openunleashed)
- [Detailed guides](#detailed-guides)
- [Project layout](#project-layout)
- [Development](#development)
- [Dependencies and distribution](#dependencies-and-distribution)
- [License and disclaimer](#license-and-disclaimer)

## Run on Windows

Download the **win64.zip** package from [GitHub Releases](https://github.com/vladislav-yashin/nfspu_track_editor/releases), extract it and run `nfspu-track-editor.exe`. You need a graphics driver with OpenGL 3.3 support and your own PC v3.5 game files. For the beta, open a separate copy of the game folder because **Save changes** writes directly to it.

### Build from source

Use Rust 1.95 or later, a working Windows Rust linker toolchain, and a graphics driver with OpenGL 3.3 support. With the usual MSVC Rust target, install the C++ build tools and Windows SDK. The GNU Rust target needs MinGW-w64 tools, including `dlltool`, on `PATH`.

```powershell
cargo run --locked
```

List track IDs or inspect a particular track from a terminal.

```powershell
cargo run --locked -- --inspect "<game-installation>"
cargo run --locked -- --inspect "<game-installation>" "<track-id>"
```

Launch with `--open "<game-installation>"` to open the first available track, or add `"<track-id>"` to open that track directly.

Run `cargo test --locked` for automated history, saving, and MCP checks. To verify that all three resource types save together using installed Alps data, run the fixture test separately. The test writes to temporary copies.

```powershell
$env:TRACK_EDITOR_TEST_INSTALLATION = "<game-installation>"
cargo test --locked installed_alps_resources_save_round_trip -- --ignored
```

## Build a release

```powershell
cargo build --release --locked
```

The result is `target/release/nfspu-track-editor.exe`. To distribute automatic Track Loader installation in a single executable, set `NFS5_TRACK_LOADER_ASI` to the path of a compatible 32-bit `nfs5_track_loader.asi` before building. The build also picks up the sibling Track Loader checkout's `dist/nfs5_track_loader.asi` when available. Distributions built without an embedded loader can ship the ASI next to the editor executable.

The release profile in `Cargo.toml` optimizes the shipped payload rather than build time.

- `opt-level = "s"`, `lto = "fat"`, and `codegen-units = 1` trade compile time for a smaller image. A clean release build recompiles every dependency and takes a few minutes; a rebuild that changes only the editor relinks in seconds.
- `strip = "symbols"` removes the COFF symbol and string table that the GNU linker otherwise writes into the image. That table was most of the old 46 MB payload.
- `panic = "abort"` drops the unwind tables. A panic ends the process instead of unwinding.

A shipped binary carries no symbol table, so a backtrace or crash address from a release build cannot be symbolized. To diagnose one, rebuild without stripping:

```powershell
cargo build --release --locked --config 'profile.release.strip=false'
```

Development and test builds keep the default unwinding behavior, so `cargo test --locked` still reports panic messages normally.

## Using the editor

Choose **Track… → Open installation…** and select the game folder containing `GameData`. The track list includes stock tracks and schema 1 packages from `CustomTracks`. The editor opens the first track in sorted order; use **Track…** to switch tracks.

- **Cameras and objects.** Select cameras in the viewport or list, navigate with WASD and right-drag, and apply positions in the inspector. Create, move, rotate, duplicate, scale, snap, or delete scene placements, and import static GLB scenery.
- **Geometry, textures, and track data.** Edit meshes, terrain, and UVs; replace shared textures; edit collision edges, opening flythroughs, and knockable props.
- **Save or stage.** **Save changes** writes camera, eligible object, and texture edits under `GameData/Track` in the installation as one transaction, with a recovery journal if interrupted. **Stage track…** publishes a separate snapshot for collision edge edits and pending object scale, duplicate, or ground snap edits. While those object edits are pending, **Save changes** rejects the entire save without writing files.

The [editor guide](docs/EDITING.md) covers viewport controls, object and texture editing, GLB import limits, render methods, collision edges, opening flythroughs, and knockable props.

## Connect an MCP client

Open **MCP: Off** in the status bar and choose **Enable server**. The editor binds a loopback port, remembers it in its local settings, and reuses it the next time you enable the server or restart the editor. Use **MCP: On** to copy the endpoint or disable the server. On Windows, the setting is stored in `%APPDATA%\NFSPUTrackEditor\settings.json`.

For example, in a local MCP client that reads MCP server JSON, use this configuration with the endpoint copied from the editor:

```json
{
  "mcpServers": {
    "nfspu-track-editor": {
      "type": "http",
      "url": "<editor-endpoint>"
    }
  }
}
```

No credential is required. The endpoint accepts connections only from loopback, and browser-origin requests are rejected. Edits use the editor's shared Undo and Redo history; use **Save changes**, an export tool, or a staging tool to write files.

See the [MCP tool reference](docs/MCP.md) for the edit contract, every tool's arguments and responses, error codes, sky and weather editing, track switching, object transforms, batch edits, geometry and mesh tools, viewport screenshots, asset previews, GLB import, and gameplay and collision tools.

## Create a playable circuit

Prepare a JSON route with an `id`, a road `width` between 8 and 24 metres, and a closed `centerline` of game-space XYZ points (Y up). Then:

1. Install [NFS5 Enhanced](https://github.com/iArtorias/nfs5_enhanced#installation) in the game folder.
2. Open that folder in the editor, select a track with an opaque asphalt material such as Alps, and choose **Track… → Create circuit from JSON…**.
3. The editor derives the road, barriers, start grid, and racing lines under `CustomTracks/<track-id>/`, registering the circuit if a compatible Track Loader is present. Restart the game to drive it.
4. To distribute the track, choose **Track… → Export track loader package…**.

The [circuits and track packages guide](docs/CIRCUITS.md) covers the route schema and gameplay fields, road edges and banking, imported visual roads, MCP circuit creation and updates, Track Loader export metadata, HD textures, package validation, optional shoulder physics, and staged ZIP installation and removal.

## Verify in OpenUnleashed

Use isolated copies of the game data and saves with a matching replay. The [verification guide](docs/VERIFICATION.md) describes camera-scene and collision-edge checks in OpenUnleashed.

## Detailed guides

| Guide | Contents |
| --- | --- |
| [Editor guide](docs/EDITING.md) | Desktop workflows: viewport controls, objects, GLB import, render methods, textures, collision edges, opening flythroughs, and knockable props. |
| [MCP tool reference](docs/MCP.md) | Local MCP server setup, edit contract, tool reference, request and response examples, and error codes. |
| [Circuits and track packages](docs/CIRCUITS.md) | Route schema, circuit creation and updates, Track Loader export, validation, shoulder physics, and staged ZIP installation. |
| [Verification in OpenUnleashed](docs/VERIFICATION.md) | Isolated replay procedures for camera scenes and collision edges. |
| [Creating a native sky](SKY_BUILDER.md) | Procedural and horizon-atlas sky creation without a donor track. |

## Project layout

- `src/` — editor binary, document model, viewport, MCP server, exporters, validation, and staged-track installation.
- `docs/` — detailed editor, MCP, circuit, and verification guides.
- `openspec/specs/` — current behavior specifications.
- `openspec/changes/archive/` — completed change proposals, designs, task checklists, and verification notes.
- `build.rs` — optional bundling of `nfs5_track_loader.asi` during the build.
- `SKY_BUILDER.md` — concise reference for creating native skies without a donor.

## Development

Run these checks before submitting a change:

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
openspec validate --specs --strict
```

The OpenSpec CLI is optional for using the editor; it validates the specifications under `openspec/`. Tests that need a game installation are marked `ignore` and describe their environment variables in the sections above.

## GitHub Actions

Pushes to `main`, pull requests to `main`, and manual runs validate the specifications, check formatting, run Clippy and tests, and build the Windows x64 editor. The [workflow](.github/workflows/windows.yml) pins the [Track Loader release](https://github.com/vladislav-yashin/nfs5_track_loader/releases/tag/v0.1.0-beta.1) by SHA-256. Packaging verifies the complete ASI inside the EXE. Download the ZIP and its checksum from the **windows-x64** artifact.

To publish a GitHub Release, push a tag matching the package version in `Cargo.toml` with a leading `v`. A tag such as `v0.1.0-beta.1` requires package version `0.1.0-beta.1` and creates a prerelease. A failed check blocks publication. The ZIP includes editor and loader sources, guides, and loader notices.

## Dependencies and distribution

The editor uses the Open-Unleashed Rust asset loader and scene parser pinned in `Cargo.toml`. Its OpenGL viewport uses the decoded track meshes and textures alongside the camera inspector and MCP controls.

## License and disclaimer

NFSPU Track editor is available under the [GPL-3.0-or-later license](LICENSE). Distribute compiled builds with the corresponding source under that license. Game assets are not included; use files from your own legally obtained game installation.

This is an independent fan project, not affiliated with or endorsed by Electronic Arts Inc. or Porsche AG. Need for Speed and Porsche are trademarks of their respective owners. See the [Open-Unleashed source](https://github.com/Second-Boot/Open-Unleashed) for the pinned loader and parser crates.
