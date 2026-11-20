# Porsche Track Editor

Porsche Track Editor opens installed PC tracks in a 3D viewport and edits replay cameras, scene placements, and track geometry. A local MCP client can edit the same document and use the editor's undo history.

## Run on Windows

Use Rust 1.95 or later, a working Windows Rust linker toolchain, and a graphics driver with OpenGL 3.3 support. With the usual MSVC Rust target, install the C++ build tools and Windows SDK. The GNU Rust target needs MinGW-w64 tools, including `dlltool`, on `PATH`.

```powershell
cargo run --locked
```

Choose **Track… → Open installation…** and select the game folder containing `GameData`. Reopen **Track…** and click a track name to open it. The header shows the loaded track. If the current track has applied edits, stage any changes you want to keep before confirming replacement.

List track IDs or inspect a particular track from a terminal.

```powershell
cargo run --locked -- --inspect "<game-installation>"
cargo run --locked -- --inspect "<game-installation>" "<track-id>"
```

Launch with `--open "<game-installation>"` to show the picker, or add `"<track-id>"` to open that track directly.

Run `cargo test --locked` for automated history, staged export, and MCP checks. To also verify both object export formats against installed Alps data, run the fixture test separately.

```powershell
$env:TRACK_EDITOR_TEST_INSTALLATION = "<game-installation>"
cargo test --locked installed_alps_object_exports_round_trip -- --ignored
```

## Edit and export

1. Open **Cameras** in the **Scene** panel and select a camera from the list or viewport. Use **Focus** above the viewport to center the view. With the pointer over the viewport, hold **W/S** to move along the view direction or **A/D** to strafe. Hold the right mouse button and move the mouse to look around.
2. Enter the X, Y, and Z coordinates in the **Inspector** and select **Apply position**. In a narrow window, use **Inspector** above the viewport to open the fields and **Close** to give the space back to the scene. Use **Undo** and **Redo** for both manual and MCP edits.
3. Choose **Stage export… → Camera scene (.scn)** and then an existing folder outside the game installation. The editor writes the complete scene under `GameData/Track` with the active track's original filename, typically `<track-id>_cameras.scn`. Keep the export folder outside version control.

The viewport uses the track's installed textures for the road, terrain, and scenery. Surfaces without a usable texture are shaded. If a texture reference cannot be resolved, open **Texture warnings** in the status bar to see the affected names.

The export changes only edited position tokens. Trigger data, camera orientation, and other scene bytes are preserved.

### Edit objects and track geometry

Open **Objects** and click an object's mesh in the viewport or select an item from the list. The list labels forward scene placements as **SCN** and drawable track articles as **CRP**. Filter by name or ID and use **Focus** to center the view on the selected object. Clicking empty viewport space clears the selection.

Choose **Move** or **Rotate** above the viewport, then drag the selected object's handles:

- **Move** shows red, green, and blue arrows for the world X, Y, and Z axes. Dragging an arrow moves the object only along that axis.
- **Rotate** shows three matching rings. Dragging a ring rotates the object around that world axis.
- The red **×** handle above the pivot opens a confirmation dialog before deleting the object. The inspector's **Delete object…** button uses the same dialog.

An edit starts when you grab a visible handle. Move at least four pixels to activate the drag and release to commit one transform. Press **Escape** to cancel an active drag. WASD and right-drag navigate the view, and clicking the object body selects the object.

- **Apply position** sets the absolute XYZ game-space coordinates of the object's pivot.
- **Apply rotation** sets the offset from the imported orientation, in degrees around the world X, Y, and Z axes in that order. Enter zero for all three axes to restore the imported orientation.
- **Delete object…** removes the placement or drawable track article after confirmation. **Undo** and **Redo** apply to UI and MCP edits.

Use **Stage export… → Object scene (.scn)** to stage the active track's forward scene (`<track-id>_fstart.scn`), when present, or **Stage export… → Track geometry (.crp)** to stage its geometry (`<track-id>.crp`). Both exports keep the source filename under `GameData/Track`. Export both files when a change spans both sources. Edited CRP files use the unpacked format and retain their article slots so existing indices stay valid.

## Connect an MCP client

Open **MCP: Off** in the status bar and choose **Enable server**. Use **MCP: On** to copy the endpoint and bearer token into a trusted local client that supports Streamable HTTP and bearer authentication, or to disable the server. The editor binds a new loopback port and issues a new token each time you enable the server.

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

Call `list_objects` to get the current `document_id`, `revision`, and list of visible placements and track articles. Each entry includes an `id`, `name`, `source`, `position`, and `rotation_degrees`. The source contains the SCN mesh tag or CRP article index.

| Tool | Arguments in addition to `document_id`, `expected_revision`, and `object_id` |
| --- | --- |
| `move_object` | `position` with three game-space coordinates |
| `rotate_object` | `rotation_degrees` with three world-axis offsets from import |
| `delete_object` | None |

Object tools address the listed IDs directly. Use the returned revision for the next edit. A successful deletion returns `object: null`. If a call returns `conflict`, refresh the list and check that the intended object still exists before retrying.

## Verify a scene in OpenUnleashed

Use a separate copy of the game data and a replay for the edited track that activates the edited camera. Point OpenUnleashed at that copy and isolate its saves. Keep the game data, replay, and rendered frames outside version control.

```powershell
$env:NFS5_GAME_PATH = "<isolated-game-data>"
$env:NFS5_SAVE_DIR = "<temporary-saves>"
$env:NFS_VIEW = "12"
& "<OpenUnleashed.exe>" --replay "<track-replay.prpl>" --autotest 8 --screenshot "<baseline.png>"
```

1. Record the baseline scene's hash with `Get-FileHash` and save a copy of the scene. Render the baseline at a time when the edited camera is active. Adjust the `--autotest` duration for your replay if necessary.
2. Place the exported scene at the same game-relative path in the isolated data. Render `<candidate.png>` using the same replay, duration, and camera mode. Check that the framing reflects the edit.
3. Restore the baseline scene and verify its original hash. Render once more and compare that frame with the baseline.

## Dependencies and distribution

The editor uses the Open-Unleashed Rust asset loader and scene parser pinned in `Cargo.toml`. Its OpenGL viewport uses the decoded track meshes and textures alongside the camera inspector and MCP controls.

The editor is available under GPL-3.0-or-later. Distribute compiled builds with the corresponding source under that license. Game assets come from a user's own installation. See the [license](LICENSE) and [Open-Unleashed source](https://github.com/Second-Boot/Open-Unleashed).
