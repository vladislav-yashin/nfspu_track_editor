# Porsche Track Editor

Porsche Track Editor opens the PC game's Alps track in a 3D viewport and edits the positions of its replay cameras. A local MCP client can use the same selection, document, and undo history.

## Run on Windows

Use Rust 1.95 or later, a working Windows Rust linker toolchain, and a graphics driver with OpenGL 3.3 support. With the usual MSVC Rust target, install the C++ build tools and Windows SDK. The GNU Rust target needs MinGW-w64 tools, including `dlltool`, on `PATH`.

```powershell
cargo run --locked
```

Choose **Open installation…** and select the game folder containing `GameData`. To check the installation from a terminal without opening the window, run:

```powershell
cargo run --locked -- --inspect "<game-installation>"
```

You can also launch the editor with `--open "<game-installation>"`.

Run `cargo test --locked` for the automated history, staged export, and MCP endpoint checks. The tests use synthetic scenes and require no game installation.

## Edit and export

1. Select a camera from the viewport or camera list. Use **Focus** to center the view. Right-drag to orbit, middle-drag to pan, and scroll to zoom.
2. Enter the X, Y, and Z coordinates in game space and select **Apply position**. Use **Undo** and **Redo** for both manual and MCP edits.
3. Select **Export scene…** and choose an existing folder outside the game installation. The editor writes the complete scene at `GameData/Track/alps_cameras.scn` below that folder. Keep the export folder outside version control.

The viewport uses installed Alps textures for the road, terrain, and scenery. Surfaces without a usable texture are shaded. If a texture reference cannot be resolved, hover over the viewport warning for the missing texture names.

The export changes only edited position tokens. Trigger data, camera orientation, and other scene bytes are preserved.

## Connect an MCP client

Enable the server in the editor's **MCP** panel. Copy the endpoint and bearer token into a trusted local client that supports Streamable HTTP and bearer authentication. The editor binds a new loopback port and issues a new token each time you enable the server.

For example, in a local MCP client that reads MCP server JSON, use this configuration with the values copied from the editor:

```json
{
  "mcpServers": {
    "porsche-track-editor": {
      "type": "http",
      "url": "<editor-endpoint>",
      "headers": {
        "Authorization": "Bearer <session-token>"
      }
    }
  }
}
```

Keep the token in the client's local configuration or secret store. Native clients can connect directly. Browser-origin requests are rejected.

Call `get_editor_context` after selecting a camera. Copy its `document_id`, `revision`, and `selected_camera.id` to the following `move_camera` arguments. Replace the sample position with game-space coordinates for the intended camera.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "camera_id": 0,
  "position": [10.0, 2.0, -15.0]
}
```

The result gives the new revision and position. If the tool returns `conflict`, fetch the context again and check the selection before resubmitting. Disable the server to close the endpoint.

## Verify a scene in OpenUnleashed

Use a separate copy of the game data and an Alps replay that activates the edited camera. Point OpenUnleashed at that copy and isolate its saves. Keep the game data, replay, and rendered frames outside version control.

```powershell
$env:NFS5_GAME_PATH = "<isolated-game-data>"
$env:NFS5_SAVE_DIR = "<temporary-saves>"
$env:NFS_VIEW = "12"
& "<OpenUnleashed.exe>" --replay "<alps-replay.prpl>" --autotest 8 --screenshot "<baseline.png>"
```

1. Record the baseline scene's hash with `Get-FileHash` and save a copy of the scene. Render the baseline at a time when the edited camera is active. Adjust the `--autotest` duration for your replay if necessary.
2. Place the exported scene at the same game-relative path in the isolated data. Render `<candidate.png>` using the same replay, duration, and camera mode. Check that the framing reflects the edit.
3. Restore the baseline scene and verify its original hash. Render once more and compare that frame with the baseline.

## Dependencies and distribution

The editor uses the Open-Unleashed Rust asset loader and scene parser pinned in `Cargo.toml`. Its OpenGL viewport uses the decoded track meshes and textures alongside the camera inspector and MCP controls.

The editor is available under GPL-3.0-or-later. Distribute compiled builds with the corresponding source under that license. Game assets come from a user's own installation. See the [license](LICENSE) and [Open-Unleashed source](https://github.com/Second-Boot/Open-Unleashed).
