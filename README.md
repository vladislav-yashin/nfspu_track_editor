# Porsche Track Editor

Porsche Track Editor opens installed PC tracks in a 3D viewport and edits replay cameras, scene placements, and track geometry. A local MCP client can edit the same document and use the editor's undo history.

## Run on Windows

Use Rust 1.95 or later, a working Windows Rust linker toolchain, and a graphics driver with OpenGL 3.3 support. With the usual MSVC Rust target, install the C++ build tools and Windows SDK. The GNU Rust target needs MinGW-w64 tools, including `dlltool`, on `PATH`.

```powershell
cargo run --locked
```

Choose **Track… → Open installation…** and select the game folder containing `GameData`. The track list includes stock tracks and schema 1 packages from `CustomTracks`. The editor opens the first track in sorted order. Use **Track…** to switch tracks. **Save changes** writes camera, eligible object, and texture edits to the opened track's own files. Use **Stage track…** for collision edge edits and pending object scale, duplicate, or ground snap edits, and verify staged exports on a separate copy. While any of those object edits are pending, **Save changes** rejects the entire save without writing any files.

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

The result is `target/release/porsche-track-editor.exe`. To distribute automatic Track Loader installation in a single executable, set `NFS5_TRACK_LOADER_ASI` to the path of a compatible 32-bit `nfs5_custom_tracks.asi` before building. The build also picks up the sibling Track Loader checkout's `dist/nfs5_custom_tracks.asi` when available. Distributions built without an embedded loader can ship the ASI next to the editor executable.

The release profile in `Cargo.toml` optimizes the shipped payload rather than build time.

- `opt-level = "s"`, `lto = "fat"`, and `codegen-units = 1` trade compile time for a smaller image. A clean release build recompiles every dependency and takes a few minutes; a rebuild that changes only the editor relinks in seconds.
- `strip = "symbols"` removes the COFF symbol and string table that the GNU linker otherwise writes into the image. That table was most of the old 46 MB payload.
- `panic = "abort"` drops the unwind tables. A panic ends the process instead of unwinding.

A shipped binary carries no symbol table, so a backtrace or crash address from a release build cannot be symbolized. To diagnose one, rebuild without stripping:

```powershell
cargo build --release --locked --config 'profile.release.strip=false'
```

Development and test builds keep the default unwinding behavior, so `cargo test --locked` still reports panic messages normally.

## Edit and save

1. Switch the **Scene** panel to **Cameras** and select a camera from the list or viewport. Use **Focus** above the viewport to center the view. With the pointer over the viewport, hold **W/S** to move along the view direction or **A/D** to strafe. Hold the right mouse button and move the mouse to look around.
2. Enter the X, Y, and Z coordinates in the **Inspector** and select **Apply position**. In a narrow window, use **Inspector** above the viewport to open the fields and **Close** to give the space back to the scene. Use **Undo** and **Redo** for both manual and MCP edits.
3. Choose **Save changes** to overwrite the edited files under `GameData/Track` in the installation from which you opened the active track. All changed resources are written as one transaction: if preparation or replacement of any file fails, the editor restores the previous files or leaves a recovery journal for the next open. The editor keeps the original filenames and skips unchanged files. The status bar lists saved files and any failures. Undo and Redo remain available after saving, and you can save a reverted edit. If the editor is interrupted during a save, it restores the previous complete resources before opening that track.

The viewport uses the track's installed textures for the road, terrain, and scenery. Surfaces without a usable texture are shaded. If a texture reference cannot be resolved, open **Texture warnings** in the status bar to see the affected names.

Saving a camera scene changes only edited position tokens. Trigger data, camera orientation, and other scene bytes are preserved.

### Edit objects and track geometry

The **Scene** panel opens on **Objects**; switch back to it if you are in **Cameras**. Click an object's mesh in the viewport or select an item from the list. The list labels forward scene placements as **SCN** and drawable track articles as **CRP**. Filter by name or ID and use **Focus** to center the view on the selected object. Clicking empty viewport space clears the selection.

Choose **Add object…** above the object list to place another prop from the track library. Select an asset by name or tag, inspect it in the preview, adjust the initial X, Y, and Z position and rotation, and choose **Create**. The preview rotates the selected asset continuously so you can inspect it from all sides, and a long asset list scrolls in its own column. The fields start from the selected object's transform, or from the current view target when nothing is selected. The new placement uses the asset's native scale, becomes selected, and can be moved, rotated, deleted, undone, and redone like an imported object. Creation is unavailable for tracks without an editable forward scene or with no drawable library assets.

Choose **Move** or **Rotate** above the viewport, then drag the selected object's handles:

- **Move** shows red, green, and blue arrows for the world X, Y, and Z axes. Dragging an arrow moves the object only along that axis.
- **Rotate** shows three matching rings. Dragging a ring rotates the object around that world axis.
- The red **×** handle above the pivot opens a confirmation dialog before deleting the object. The inspector's **Delete object…** button uses the same dialog.

An edit starts when you grab a visible handle. Move at least four pixels to activate the drag and release to commit one transform. Press **Escape** to cancel an active drag. WASD and right-drag navigate the view, and clicking the object body selects the object.

- **Apply position** sets the absolute XYZ game-space coordinates of the object's pivot.
- **Apply rotation** sets the offset from the imported orientation, in degrees around the world X, Y, and Z axes in that order. Enter zero for all three axes to restore the imported orientation.
- **Delete object…** removes the placement or drawable track article after confirmation. **Undo** and **Redo** apply to UI and MCP edits.

**Save changes** can write moves, rotations, deletions, and placements created with **Add object…** to the forward scene (`<track-id>_fstart.scn`) or track geometry (`<track-id>.crp`), as applicable, along with camera and texture edits. A placement created with **Add object…** is appended as a GEOM record in the forward scene; Undo followed by **Save changes** removes the added record. Edited CRP files use the unpacked format and retain their article slots so existing indices stay valid.

Use **Stage track…** when object scale, duplicate, or ground snap edits are pending. **Save changes** rejects the entire save in that case, even if other edits could otherwise be saved in place. A save is all-or-nothing across every changed file.

### Import static scenery

In **Objects**, choose **Import GLB…** and open a self-contained glTF 2.0 binary. The preview shows the model, game-space bounds and dimensions in metres, the pivot at the scene origin, rendered vertex, triangle and part counts, material and alpha modes, and texture bindings. The conversion uses metres and Y up with unchanged XYZ axes. The importer bakes node transforms into the geometry and reports omitted material channels.

The file picker and local-path MCP tools read one self-contained GLB of up to 128 MiB. Local imports allow 3,145,728 source vertices in total (2,097,152 per primitive), 6,291,456 source triangle corners and 32,768 CRP parts. Use one default or sole scene with static triangles, UV set 0 for base color, and clamp or repeat addressing.

Embedded PNG or grayscale or RGB JPEG images can be up to 1024 pixels per side. The editor checks every referenced image's complete RGBA mip chain down to 1×1 before decoding. It processes windows of up to 32 MiB one image at a time, retaining shared pixels at the original resolution. The limits are 384 MiB of mips per local GLB, 32 MiB per inline GLB and 512 MiB of retained imported image mips in the active document. These are editor limits, **not** a GPU or game admission guarantee. The final archive includes source assets, directory entries and padding. Native and Enhanced staging apply their own limits; the active loader and GPU must also support the complete package.

A model splits when an asset would exceed 262,144 stored vertices, 786,432 rendered corners, 4,096 CRP parts, 256 materials or 256 texture bindings. The preview gives the reason and lists each proposed group's bounds, counts, materials and texture count. Textured, masked and blended models use the fewest consecutive groups that preserve source draw order. Untextured solid models can use the existing bounded node-packing search. All groups use the scene origin and the same placement transform. Each compatible use of an embedded image shares one FSH entry per import, even across assets. An opaque copy or a different baked color factor requires another budgeted entry.

Opaque (`OPAQUE`) materials use base color or a compatible opaque track texture. Cutouts (`MASK`) keep the embedded image alpha or use a compatible track texture and require a cutout material profile from the active track. Export uses that profile's alpha threshold. Blended materials (`BLEND`) use straight alpha. The editor keeps image alpha and bakes the base-color factor into a texture, including for solid-color glass. A non-white factor cannot be combined with an explicit track texture override. Non-opaque vertex alpha is rejected for BLEND because the profile cannot encode it. Preview draws transparent parts back to front after solid and masked parts, with depth testing but no depth writes. Sorting uses part centers, not individual fragments.

BLEND import and export require a compatible single-pass profile with straight-alpha state, culling and proven texture and position streams. Otherwise the editor rejects the operation. The CRP format has no original glTF mode tag: a compatible FullAmbient pass may represent both masks and blends. Reloaded surfaces use the track profile. The `track_alpha_blend` warning means the game or accelerated renderer can threshold very low alpha, write depth or reorder materials; a structurally valid package does not guarantee glTF-equivalent blending or acceleration.

Enter the position and rotation and choose **Import and place**. Each group appears as an object row and a reusable asset in **Add object…**. Moving or rotating any of the imported placements moves or rotates the whole group. Undo and Redo cover the original import, its assets, textures and placements in one step. The group relationship lasts for the open document. On reopening a regular track snapshot, its placements can be edited independently. Staging a generated circuit uses the existing static visual export, which bakes placed GLBs into world geometry.

Choose **Save changes** to write the imported library article, its texture entries, and its placements to the active installation together with any other changed resources. The import is saved atomically: if any file cannot be replaced, the editor restores the previous files or leaves a recovery journal for the next open. **Stage track…** remains available for publishing a fresh snapshot containing the current CRP, FSH, and forward SCN at their game-relative paths. Select a staging folder outside the source installation and overlay the snapshot on a separate copy of the game data to verify it. Staging does not mark pending changes as saved, and each snapshot remains available after later edits or Undo.

### Render methods and stream bindings

Every primitive the editor writes names its vertex streams - positions (`VT`), normals (`NM`), texture coordinates (`UV`) and vertex colours (`DF`) - by the slots of its material's render method: the sorted, distinct op keys of the material's `RMth` record. Direct evidence from the track's own primitives takes priority. For a declared cutout template with no native draws, the exporter can locate verified semantic keys from other methods in that template's own table. It never copies another method's slot numbers or fills in partial or conflicting native evidence. `Opaque` keeps its previous stream layout.

Saving or staging fails instead of writing a track whose streams cannot be verified:

- A method with no unambiguous binding for its `VT` and `UV` streams reports `Render method "<name>" has no usable stream binding` and names the reason, such as inconsistent native examples or a slot outside the method's key table.
- A primitive that needs a stream its material's method cannot bind, while the material's render states consume that stream, reports `Primitive <n> carries a <kind> stream, but its material <index> ... has no <kind> stream slot`. A stream the method cannot bind is omitted only when the material does not consume it; `MASK` cutouts on a `FullAmbient` template keep their texture and alpha and drop vertex colours, as shipped cutouts do.
- After writing, the editor parses the staged articles back and checks every new descriptor against its material's key table. A slot outside that table, a kind the method does not bind, or a slot that belongs to another kind fails with `Staged article <a> primitive <p> uses material <m> ...` plus the expected and actual slot. A descriptor that names no slot, one of zero length, or one of a stream kind the exporter does not bind fails as well. No package is written.

Generated circuit roads always use the `Opaque` template, so a road-only circuit can resolve that method without native scenery. Imported and private articles never count as binding evidence.

### Local visibility of imported circuit scenery

Staging a generated circuit bakes each imported placement into static articles. Position and UV indices are packed independently by exact value. Diffuse data stays per corner when bound. The exporter keeps complete triangles, adjacent doubled faces and their original order, including for materials with non-opaque texture mips. It does not sort triangles by material or distance.

Draws hold at most 252 corners. A compact draw with at least 72 corners ends before a new face would take its horizontal span beyond 256 metres. Already dispersed runs remain bounded by the corner limit rather than becoming one draw per distant triangle. Up to eight consecutive draws share an article. Compact articles stay within a 512 metre horizontal span; dispersed windows are kept separate from compact detail. These are packing targets, not engine limits or clip distances. Each article's visibility box uses only the referenced world-space vertices plus a two-metre margin on each side. Its centre and enclosing radius are recomputed. Generated collision and routes are not repartitioned.

For an optional local integration check, set `TRACK_EDITOR_CIRCUIT_FIXTURE` to an isolated generated circuit with an imported visual road, `TRACK_EDITOR_TEST_GLBS` to a platform-separated list of local GLB paths positioned at the world origin, and `TRACK_EDITOR_IMPORT_STAGE` to a separate empty staging directory. Run `cargo test --locked spatial_track_import_and_export_over_http -- --ignored --nocapture`. This opens a private MCP endpoint, imports the files in order, and writes a validated Enhanced ZIP without installing it. A live race remains a separate check.

### Replace shared track textures

Select a CRP or SCN object and scroll to **Textures** in the inspector. Click a thumbnail to enlarge it. The checkerboard shows transparent areas, and **Close** or **Esc** returns to the inspector.

Choose **Replace PNG…** for an entry in the track's FSH. Use a single-image PNG up to 1 MiB at the original dimensions or larger with exactly the same aspect ratio. For example, a 128 × 64 texture accepts a 256 × 128 replacement. Each side is limited to 2048 pixels or its original size if larger. FSH entries with attachments can have a lower limit due to the archive format. Saving and staging keep the replacement dimensions and build a full mip chain for them; the editor never resamples a texture to a smaller size.

The inspector shows the current dimensions, and the replacement appears on every surface that uses the entry. **Undo** and **Redo** work for replacements made in the editor or through MCP. To retarget one placement or one triangle instead of every user of an entry, use the local `assign_texture` and `edit_uv` tools described under [Assign a local texture and edit UV corners](#assign-a-local-texture-and-edit-uv-corners).

Choose **Save changes** to write the edited FSH to `GameData/Track` in the installation from which you opened the track. If any changed resource changed on disk since it was opened or last saved, the editor reports the conflict, writes nothing, and keeps the edit in memory. To restore a previous texture on disk, use **Undo** and then **Save changes**.

Choose **Export textures…** to create a separate snapshot outside the source installation. Each export includes the current FSH at its original relative path and the same dimensions and pixels as **Save changes**. You can save a staged edit in place or export an edit after saving it.

## Connect an MCP client

Open **MCP: Off** in the status bar and choose **Enable server**. The editor binds a loopback port, remembers it in its local settings, and reuses it the next time you enable the server or restart the editor. Use **MCP: On** to copy the endpoint or disable the server.

The first time you enable the server, the editor selects an available port automatically. To choose another port, disable the server, enter the port, and press Enter or leave the field; the value is saved and used when you enable the server again. If the saved port is unavailable, the editor reports an error and keeps it instead of choosing a different one. On Windows, the setting is stored in `%APPDATA%\PorscheTrackEditor\settings.json`.

For example, in a local MCP client that reads MCP server JSON, use this configuration with the endpoint copied from the editor:

```json
{
  "mcpServers": {
    "porsche-track-editor": {
      "type": "http",
      "url": "<editor-endpoint>"
    }
  }
}
```

No credential is required. The endpoint accepts connections only from loopback, and browser-origin requests are rejected.

### Edit contract

Document-changing tools require the current `document_id` and `expected_revision` from a read such as `get_editor_context` or `list_objects`. A stale target, another open document or a missing document returns `conflict` without changing the revision, history, selection, pending editor input or dirty state.

Every successful edit creates exactly one entry in the same Undo and Redo history as the toolbar, increments the revision once and clears Redo. Read-only inspection and probe tools leave the revision and history unchanged. MCP edits change the in-memory document only; use **Save changes** or an export or staging tool to write files. `get_editor_context` reports `can_undo` and `can_redo`; both are false when no track is open.

Call `undo` or `redo` with the current document ID and revision to traverse that shared history. The endpoint queues one history request at a time and returns `editor_busy` if another is already waiting.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 3
}
```

A successful transition returns the same `document_id`, the new `revision`, `changed: true`, and the resulting `can_undo` and `can_redo` flags. A request that matches the current revision but targets an empty stack succeeds with `changed: false` and leaves the revision, pending editor input and both stacks unchanged. A stale document ID or revision returns `conflict` without changing the document or history.

Do not retry a conflicting request with the same expected revision; read `get_editor_context` again and use its current revision and flags. If a call is canceled before the editor handles it, no history change occurs. If a timeout leaves the outcome unknown, read the context before retrying because the transition may already have run.

### Edit the sky and weather

Read `get_editor_context.environment` on an open track. If `supported` is false, `reason` identifies the missing resource or unsupported layout. Editing requires a complete Sky group (`.bin`, `.fsh`, `.txt`) and a 29,148-byte version 9 binary with at least two strictly increasing Track B keys. The editor uses the track's own files or the three declared Track Loader aliases. It never creates a missing sky or edits the separate `.env` texture archive.

Environment edits apply to the currently selected sky. After `set_sky` or `create_sky`, read the controls again before editing. A replacement keeps its own edits in the shared sky history. Clearing the sky disables these controls. Resetting to the inherited sky restores any pending edits to that inherited group.

Use the returned `colours` and `weather` entries to choose selectors for `set_environment`. Here is a mixed patch for a track with enabled record 0 and weather key 1.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 3,
  "patch": {
    "sun_offset": [100, -50],
    "colours": [
      { "record": 0, "view": "main", "top": [120, 175, 240] }
    ],
    "weather": [
      { "key": 1, "scene_fog": { "strength": 0.1, "rgb": [150, 170, 190] }, "rain": 0.6 }
    ]
  }
}
```

| Field | Values and effect |
|---|---|
| `sun_offset` | Two dome-local offsets in metres, each limited by the editor to −1500 through 1500. Ring rotation, curvature and scale determine the reported `sun_position`. Light travels in the opposite direction. Both offsets inside ±0.02 disable the visible sun object. |
| `colours` | Select an enabled zero-based `record` and `view` (`main` or `mirror`). Set `top`, `bottom` or both to RGB triples of floats in 0–254. Sky detail selects the record. Track A blends the endpoints. With `gradient: true`, the engine uses the Track B sky fog colour instead. Sky layers can cover the background. |
| `weather` | Select a zero-based `key` index. Its `slice` is read-only. For the entire curve, use a single entry such as `{"key":"all","snow":0.5}`. No keys are added or moved. |
| `sky_fog`, `scene_fog` | Each accepts `strength` in 0–1 and/or `rgb` as three integers in 0–255. OpenUnleashed cubes the interpolated strength and disables fog at densities up to 0.000003. |
| `rain`, `snow` | Independent strengths in 0–1, interpolated between weather keys. |

Each patch must specify at least one change. Combine fields for a given record/view or weather key in one entry. Overlapping selectors, invalid values, unknown fields and stale targets reject the entire call. The response includes `document_id`, `revision`, `changed` and the resulting `environment`. A patch that reproduces existing values preserves revision and history. Undo and Redo traverse the entire patch together.

Use `stage_track` or, for eligible tracks, `export_enhanced_package`. Both check all three source files and keep the edit pending. **Save changes** cannot write pending sky edits. If a sky file changes externally, publication fails and the pending edit stays in memory. The editor viewport does not preview these effects.

For a reproducible check, set `TRACK_EDITOR_ENVIRONMENT_FIXTURE` to an isolated Coastal installation and `TRACK_EDITOR_ENVIRONMENT_STAGE` to a separate existing directory. Run `cargo test --locked environment_coastal_replay_snapshots -- --ignored --nocapture`. Compare each printed snapshot with the baseline using the [same replay, camera and duration](#verify-a-scene-in-openunleashed). Replace only the isolated copy's Coastal Sky binary between runs and restore the baseline afterward. Use `NFS_VIEW=2` to compare car lighting, both fog passes and precipitation at matching slices. For the background colour comparison, set `NFS_SKY_LEVEL=0` for both runs to expose the clear colour behind Coastal's textured sky.

### Switch the active track

Call `list_tracks` to read the selected installation's catalogue without opening a track or changing history. The response contains a `catalogue_token` for the exact snapshot, the sorted `tracks` entries with `id`, `name`, and `origin` (`stock` or `track_loader`), and the active `active_track_id`, `document_id`, and `revision`.

To switch, call `open_track` with a `track_id` from that list, the same `catalogue_token`, and the active document identity: `document_id` plus `expected_revision`. Omit both identity fields only when no document is open.

```json
{
  "track_id": "<track-id>",
  "catalogue_token": "<catalogue-token>",
  "document_id": "<document-id>",
  "expected_revision": 3
}
```

The editor must be clean and idle: no unsaved changes, pending edit, dialog, queued history change, or other MCP request. A successful open replaces the document and viewport together and does not save or stage anything. The result contains a fresh `document_id`, `revision: 0`, the new `track_id`, empty undo and redo history, and the same `catalogue_token`. The previous UUID and revision are no longer valid: history and edit calls that use them return `conflict`. Read `get_editor_context` after the open and use the fresh identity for every later call.

To confirm the switch, call `list_tracks` again (or `get_editor_context`): `active_track_id` and `document_id` must match the open result and the `catalogue_token` must be unchanged.

Retry rules:

- `stale_catalogue`: the catalogue snapshot changed after `list_tracks`. Call `list_tracks` again and use its token; do not reuse the old one.
- `unknown_track`: the ID is not in the selected catalogue. List the tracks again.
- `conflict`: the active document or revision changed. Read `get_editor_context` and retry only with its values.
- `dirty_document`: save or undo the current changes first. The editor does not discard them.
- `editor_busy`: an edit, dialog, or another MCP change is pending. Finish or cancel it, then read the context and retry.
- `recovery_pending`: a previous save left a recovery journal. The read-only open did not run recovery and did not change any file. The error contains the `journal` path and the current `catalogue_token`. Resolve the journal by opening the affected track in the desktop editor or by completing recovery, then retry; repeating the call without resolving it returns the same error.
- `no_installation`: select a game installation in the editor first.
- `invalid_target`: supply both `document_id` and `expected_revision`, or omit both when no document is open.
- `cannot_open_track`: the editor could not complete the open, for example when viewport preparation failed. The previous document and files are unchanged; resolve the cause and retry.
- `cancelled`: no document was replaced. Read `get_editor_context` before retrying; if a timeout left the outcome unknown, the context shows which document is active.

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

Call `get_selected_object` with empty arguments (`{}`) to read the placement shown in the Objects inspector. The response includes `document_id`, `track_id`, `revision`, and `selected_object`. The selected placement has the same fields as a `list_objects` entry, including `model_group` for a placement in a split import. Its game-space position and rotation offsets in degrees reflect the last committed edit, including while a gizmo drag is in progress.

With a track open, `selected_object` is `null` if no placement is selected, the selected placement has been removed, or the Cameras or Edges tab is active. Returning to Objects shows any retained valid selection. A freshly opened track starts with an empty selection. With no open track, all four response fields are `null`.

To edit the selected placement with the tools below, pass `document_id` as `document_id`, `revision` as `expected_revision`, and `selected_object.id` as `object_id`. For `list_object_textures`, pass `document_id` and `object_id`. Query the selection again when you need the current choice because selecting a different placement leaves the revision unchanged.

| Tool | Arguments in addition to `document_id`, `expected_revision`, and `object_id` |
| --- | --- |
| `move_object` | `position` with three game-space coordinates |
| `rotate_object` | `rotation_degrees` with three world-axis offsets from import |
| `scale_object` | `scale` with three absolute local multipliers |
| `duplicate_object` | Optional world-space `offset`; defaults to zero |
| `snap_object_to_ground` | None |
| `delete_object` | None |

Object tools address the listed IDs directly. Use the returned revision for the next edit. A successful deletion returns `object: null`. If a call returns `conflict`, refresh the list and check that the intended object still exists before retrying.

Call `list_track_assets` to get the active `document_id`, `revision`, `can_create_objects`, and the drawable library assets with their `tag`, `name`, and `fourcc`. Create a placement with one of those tags. `rotation_degrees` is optional and defaults to zero. The new object uses the asset's native scale.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "asset_tag": 1213419078,
  "position": [10.0, 2.0, -15.0],
  "rotation_degrees": [0.0, 90.0, 0.0]
}
```

The response returns the resulting revision and created object with its new ID. Creation appears as one Undo step. A stale revision returns `conflict`; an unavailable asset or invalid transform returns `invalid_object_creation`. Use **Save changes** in the editor to append the GEOM records to the forward scene.

### Scale, duplicate, and snap objects

`scale_object`, `duplicate_object`, and `snap_object_to_ground` use the same target contract as the other placement tools. Each effective call changes every live member of a split model together, repaints the viewport, increments the revision once, and records one entry in the shared Undo history. Selection is left unchanged; read `list_objects` or `get_selected_object` for the resulting placements.

`scale_object` sets an absolute local multiplier, not a relative change. `[1, 1, 1]` restores the imported size. Nonpositive or nonfinite values return `invalid_scale`. A record that stores only one uniform scale rejects an anisotropic request, and a created GEOM record below scene version 5 also rejects anisotropy. Each live member changes only its own scale: its pivot, rotation and imported orientation stay where they were. The call is a no-op only when every live member already stores the requested scale.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 4,
  "object_id": 7,
  "scale": [2.0, 1.0, 0.5]
}
```

```json
{
  "revision": 5,
  "changed": true,
  "object_ids": [7, 8],
  "placements": [
    {
      "object_id": 7,
      "position": [10.0, 2.0, -15.0],
      "rotation_degrees": [0.0, 90.0, 0.0],
      "scale": [2.0, 1.0, 0.5]
    },
    {
      "object_id": 8,
      "position": [14.0, 2.0, -15.0],
      "rotation_degrees": [0.0, 0.0, 0.0],
      "scale": [2.0, 1.0, 0.5]
    }
  ]
}
```

The editor stores scale as GEOM per-cent values. It multiplies the requested multiplier by 100 in `f32` and reads the stored value back as percent divided by 100, so the stored percentage can round by one ULP and the returned multiplier can differ from the request in the last place. Exact requested-multiplier preservation is deferred. Because the stored value is what a later call compares, resubmitting a previously displayed multiplier is not guaranteed to be a no-op; read the stored scale from `list_objects` and correct only the last place when needed. No edit is created when every live member already stores the requested scale.

`duplicate_object` copies the addressed placement and every live member of its split model under fresh IDs. Clones share the source assets and keep their orientation and scale; the optional world-space `offset` defaults to zero. Undo hides the clones but retains their IDs as tombstones, and Redo restores the same IDs and transforms. A new edit while the clone is undone discards that pending Redo and allocates IDs past the tombstones, so an ID can never address the wrong record.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 5,
  "object_id": 7,
  "offset": [12.0, 0.0, -3.0]
}
```

```json
{
  "revision": 6,
  "changed": true,
  "object_ids": [9, 10],
  "model_group": 9,
  "placements": [
    {
      "object_id": 9,
      "position": [22.0, 2.0, -18.0],
      "rotation_degrees": [0.0, 90.0, 0.0],
      "scale": [2.0, 1.0, 0.5]
    },
    {
      "object_id": 10,
      "position": [26.0, 2.0, -18.0],
      "rotation_degrees": [0.0, 0.0, 0.0],
      "scale": [2.0, 1.0, 0.5]
    }
  ]
}
```

The response contains the new `revision`, `changed: true`, the cloned `object_ids` for every live group member, their shared `model_group`, and one placement per clone with `position`, `rotation_degrees`, and `scale`.

`snap_object_to_ground` samples the active track collision geometry and moves the whole group by one rigid vertical offset until its lowest drawable vertex reaches the highest patch at or below the target pivot. Only Y changes. The highest patch wins, and equal heights resolve by patch source ID. The moving group's own scene triangles are excluded so the next revision cannot snap onto a deck it raised itself; the track's world collision and every other placement remain in the query. The result reports `contact_height`, `surface_type`, `article_id`, `primitive_id`, the affected `object_ids`, and every resulting placement. An object already resting at that height returns `changed: false` with the same revision and no history entry.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 6,
  "object_id": 7
}
```

```json
{
  "revision": 7,
  "changed": true,
  "object_ids": [7, 8],
  "placements": [
    {
      "object_id": 7,
      "position": [10.0, 2.5, -15.0],
      "rotation_degrees": [0.0, 90.0, 0.0],
      "scale": [2.0, 1.0, 0.5]
    },
    {
      "object_id": 8,
      "position": [14.0, 2.5, -15.0],
      "rotation_degrees": [0.0, 0.0, 0.0],
      "scale": [2.0, 1.0, 0.5]
    }
  ],
  "contact_height": 2.5,
  "surface_type": 1,
  "article_id": 3,
  "primitive_id": 7
}
```

Ground snapping supports absolute Y coordinates of 256 metres or less (|Y| ≤ 256 m), inclusive, for every live member pivot, the contact, every drawable lower bound, and every proposed placement. The target pivot must also have finite X and Z coordinates within ±100,000 m so the local collision query stays bounded. Within that range the editor accepts the edit only when one finite `f32` offset preserves every member's realized displacement and pairwise Y separation, keeps each member's pivot-relative offset, leaves the lowest drawable vertex from the contact through contact plus 0.0001 metres, and makes an immediate repeated snap select the same contact. A configuration outside that contract returns `unsupported_numerical_configuration` before any mutation instead of pinning one member or approximating the contact.

| `code` | Meaning |
| --- | --- |
| `conflict` | The document ID or revision is stale, or no document is open. |
| `invalid_object` | `object_id` does not name a live placement for scaling, duplication, or ground snapping. |
| `unsupported_target` | The target is a CRP world article or a record that cannot store the requested transform. |
| `invalid_scale` | A scale value is nonfinite or nonpositive, or the target record cannot express that anisotropy. |
| `invalid_object_edit` | A move has a nonfinite position coordinate, a rotation has a nonfinite angle, `object_id` does not name a live placement for a move, rotation, or deletion, or a duplicate offset is nonfinite or overflows a resulting clone coordinate. |
| `no_surface` | No collision patch lies at or below the target pivot. |
| `no_bounds` | The affected group has no drawable bounds. |
| `unsupported_numerical_configuration` | The request exceeds the 256 m absolute Y range or the ±100,000 m horizontal query range, or fails the stable rigid `f32` contact checks. |
| `cannot_snap` | The active collision candidates or drawable geometry could not be prepared. |

Every error leaves the revision, selection, placements, dirty state, and both history stacks unchanged.

Use **Stage track…** or `stage_track` to publish pending scale, clone, and ground snap edits to a separate directory. Staging preserves the active document's dirty state. **Save changes** rejects the entire save while those edits are pending, including any other resources that would otherwise be saved in place.

On a generated circuit with both a pending route update and pending object transforms, one staged snapshot includes both. While the route update is pending, the save error directs you to stage the regenerated circuit. Undoing just the route update still leaves any pending object transforms subject to the staging requirement.

### Batch several edits atomically

Call `batch_edit` with the current `document_id`, `expected_revision`, and 1–256 ordered `operations`. Each operation has a `tool` and an `arguments` object that omits the common target fields. The allowlist is closed:

| `tool` | `arguments` |
| --- | --- |
| `move_camera` | `camera_id`, `position` |
| `move_object` | `object_id`, `position` |
| `rotate_object` | `object_id`, `rotation_degrees` |
| `delete_object` | `object_id` |
| `replace_collision_edges` | `replacements`, shaped like the `replace_collision_edges` argument |
| `create_collision_edges` | `edges`, shaped like the `create_collision_edges` argument |
| `delete_collision_edges` | `ids`, shaped like the `delete_collision_edges` argument |
| `assign_surfaces` | `sections` and `primitives`, shaped like the `assign_surfaces` arguments |

The envelope is validated before the document is touched. Steps then run in order against an isolated working copy, so later steps see earlier moves, rotations, deletions, linked-group effects, edge changes and surface assignments. Nested batches, file operations, imports, texture uploads, history traversal, and explicit selection changes are outside the allowlist. One envelope accepts at most 65,535 edge edits (replacements, additions, and deletions combined) and 65,535 surface assignments in total.

An effective batch becomes one compound Undo entry and adds one revision. A failed step publishes nothing: the response keeps the revision, selection, dirty state and both history stacks, and the error carries the zero-based `index`, `tool` and a structured `cause`. For a successful batch, the envelope reports `changed: false` only if all editable state returns to its initial value, including both the EDG bytes and the edge selection. The revision and both history stacks then stay unchanged. A change to edge selection alone still commits with `changed: true`. The result contains `document_id`, the published `revision`, `changed`, and `steps` in input order. Each step repeats its `index`, `tool` and `changed` flag plus its effect: `position`, `object`, `affected_ids` or `surfaces`. A step can report `changed: true` for a change to the working copy even when the envelope reports `changed: false`. Use the envelope flag to tell whether the batch committed.

Edge IDs within a batch refer to the working copy at each step. An append allocates IDs at the end and a deletion immediately compacts the remaining IDs. A step's `affected_ids` describe that step, so use a fresh `list_collision_edges` after the batch to identify edges in the published document. If an edge edit depends on inspecting the compacted list mid-sequence, use separate calls so you can list again after the deletion.

For example, this request moves the selected camera, moves and rotates one placement, changes one edge material, and assigns one route surface:

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "operations": [
    {
      "tool": "move_camera",
      "arguments": {"camera_id": 0, "position": [10.0, 2.0, -15.0]}
    },
    {
      "tool": "move_object",
      "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
    },
    {
      "tool": "rotate_object",
      "arguments": {"object_id": 0, "rotation_degrees": [0.0, 45.0, 0.0]}
    },
    {
      "tool": "replace_collision_edges",
      "arguments": {"replacements": [{"id": 0, "material": 32}]}
    },
    {
      "tool": "assign_surfaces",
      "arguments": {
        "sections": [
          {"first_section": 1, "end_section": 2, "surface_type": 5}
        ]
      }
    }
  ]
}
```

### Read track geometry

Call `get_track_geometry` with the current `document_id`, `expected_revision`, a `section`, a zero-based `offset`, and a `limit` from 1 to 256. The call is read-only: it leaves the revision, history, selection, and dirty state unchanged. Read `get_editor_context` first, and fetch every page again after the revision changes.

| `section` | One entry | Identities |
| --- | --- | --- |
| `slices` | One road cross-section | `source`, `source_index`, `crp_index` |
| `vertices` | One mesh vertex in local article coordinates | `mesh_id`, `vertex_id` |
| `polygons` | One source triangle or quad | `mesh_id`, `polygon_id` |
| `instances` | One placed object | `object_id`, `mesh_id` |

Coordinates are game-space XYZ in metres with Y up and unchanged axes unless a field is described as local. For slices, `center`, `left_edge`, and `right_edge` are world points, `width` is the edge-to-edge distance in metres, and `elevation` is the centre Y. Left and right are the driving-direction sides. Mesh `position` values are local to their source article and are not baked. `instances[].transform` is the 4×4 column-major local-to-world matrix, including pending object edits, and must be applied exactly once.

For a generated circuit, slices follow the original route order. `source_index` is that zero-based route index. The game writes the native `SimD` slice table from the resolved start slice, so `crp_index` is `(source_index + total - start_slice) % total`; route slice 0 is native index 0 only when the start is route slice 0. Installed tracks have no authored route, keep the native table order, and report the same value for both indices. A gameplay edit that moves the start changes the mapping and bumps the revision. Native edges are derived from the independent side widths rather than stored as authored edge points.

IDs are scoped to one document revision and remain valid only for the revision that returned them. `mesh_id` numbers the projected source articles in source order, world articles first and then library articles. A library mesh is projected once and shared by every instance that uses it. `vertex_id` and `polygon_id` are numbered inside their mesh in source order. A vertex identity is the source `vt` part plus the source vertex index, so equal windows in different parts stay distinct and corners from the same part and index share one ID. A polygon keeps its source shape: a triangle has three `vertex_ids`, a quad has four, quads are not triangulated, corner order is preserved, and `uvs` is parallel to `vertex_ids`. `primitive_id` is the source primitive index and `material` is its source material slot. `object_id` is the same ID that `list_objects` reports. Deleted objects produce no instance. Do not combine pages from different revisions: after any edit, discard existing pages and read the section again from offset 0.

Every page returns `total`, `offset`, `limit`, `entries`, a nullable `next_offset`, `max_limit` (256), and `max_bytes` (262144). A page can contain fewer than `limit` entries when the next entry would exceed 256 KiB. Follow `next_offset` until it is `null` instead of advancing by `limit`. An offset equal to `total` returns an empty page and null `next_offset`; an unknown section, a zero limit, a limit above 256, or an offset above `total` returns a structured error. A stale document or revision returns `conflict`.

`complete` is true for the requested section when its data is complete. `diagnostics.slices` reports the source as `authored`, `native`, or `unavailable`. Native slices set `derived_edges`; unavailable slices include a `reason` and an empty section. `diagnostics.geometry` describes the whole projection:

| Field | Meaning |
| --- | --- |
| `skipped_primitives` | Effective-LOD primitives the decoder skipped as unsupported. |
| `omitted_corners` | Trailing indexed-list corners that did not form a whole triangle. |
| `omitted_uv_polygons` | Polygons whose incomplete UV stream is returned as `uvs: null`; their geometry is still listed. |
| `missing_instances` | Committed objects whose mesh is not part of the effective geometry. |
| `complete` | True only when every count above is zero. |

The section `complete` flag is false for slices only when no route or native table exists. For vertices it requires no skipped primitives; for polygons it also requires no omitted corners or UV polygons; for instances it requires no missing instances. When a count is non-zero, treat that section as partial rather than claiming complete coverage.

Polygon `visual` and `collision` labels are independent and follow the editor's collision model. `visual` is true when the source polygon is in the renderer draw list; a generated road polygon whose primitive lost the road draw flags is collision-only. `collision` is true when the polygon belongs to the article's collision bundle: only Instance and Static bundles rank, library-base articles never collide, and collision-only generated road articles still collide. Use `visual` for what the renderer draws and `collision` for the surface that `probe_collision` and the collision overlay use.

For example, a generated `test_oval` route (120 by 80 metres, 14 metres wide) with 106 slices and its start at route slice 36 returns this first page. Coordinates are rounded to three decimals here; the tool emits `f32` values.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "section": "slices",
  "offset": 0,
  "limit": 2
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "test_oval",
  "revision": 0,
  "section": "slices",
  "offset": 0,
  "limit": 2,
  "total": 106,
  "entries": [
    {
      "source": "authored",
      "source_index": 0,
      "crp_index": 70,
      "center": [120.0, 0.0, 0.0],
      "left_edge": [113.0, 0.0, 0.0],
      "right_edge": [127.0, 0.0, 0.0],
      "width": 14.0,
      "elevation": 0.0
    },
    {
      "source": "authored",
      "source_index": 1,
      "crp_index": 71,
      "center": [119.625, 0.0, 5.971],
      "left_edge": [112.67, 0.0, 5.179],
      "right_edge": [126.58, 0.0, 6.762],
      "width": 14.0,
      "elevation": 0.0
    }
  ],
  "next_offset": 2,
  "max_limit": 256,
  "max_bytes": 262144,
  "complete": true,
  "diagnostics": {
    "slices": {"source": "authored", "derived_edges": false, "reason": null},
    "geometry": {
      "complete": true,
      "skipped_primitives": 0,
      "missing_instances": 0,
      "omitted_corners": 0,
      "omitted_uv_polygons": 0
    },
    "complete": true
  }
}
```

### Edit a placed visual mesh

`edit_mesh` inspects and edits geometry of one live SCN placement that references a static visual library article. It does not accept CRP world articles, including generated road, collision and gameplay geometry, or animated articles, articles with more than one LOD, non-triangle primitive lists and non-identity article transforms. Read `list_objects` first and pass its `document_id` and `revision` plus the placement's `id` as `object_id`. All vertex coordinates are asset-local metres with Y up, not game-space coordinates, and are unaffected by the placement transform.

The call has one inspect mode and one write mode. Send exactly one mode per request. Every mesh, vertex, polygon and corner ID is revision-scoped: any edit, undo or redo invalidates it, and a later request must use the new revision and inspect again.

Inspect mode takes `section`, `offset` and `limit` and must omit `mesh_id` and `operations`. `section` is one of `meshes`, `vertices`, `polygons` or `corners`; `offset` is a zero-based entry index across the whole placement and `limit` is from 1 to 256. The call is read-only: it leaves the revision, history, selection, pending editor input and dirty state unchanged.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "object_id": 0,
  "section": "polygons",
  "offset": 0,
  "limit": 1
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 0,
  "mode": "inspect",
  "object_id": 0,
  "asset_tag": 1213416781,
  "coordinate_space": "asset_local_metres",
  "section": "polygons",
  "offset": 0,
  "limit": 1,
  "total": 2,
  "entries": [
    {
      "mesh_id": 0,
      "polygon_id": 0,
      "vertex_ids": [0, 1, 2],
      "uvs": [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]],
      "material": 0,
      "texture": "mesh",
      "primitive_id": 0
    }
  ],
  "next_offset": 1,
  "max_limit": 256,
  "max_bytes": 262144,
  "capabilities": {
    "write": true,
    "operations": ["move_vertex", "add_triangle", "replace_triangle", "remove_triangle"]
  },
  "limits": {
    "max_operations": 4096,
    "max_vertices": 262144,
    "max_polygons": 262144,
    "max_primitives": 4096,
    "max_coordinate": 100000.0,
    "max_page_entries": 256,
    "max_page_bytes": 262144
  },
  "totals": {"meshes": 1, "vertices": 4, "polygons": 2, "corners": 6}
}
```

| `section` | One entry | Identities and fields |
| --- | --- | --- |
| `meshes` | One decoded article | `mesh_id`, `article_index`, `name`, `vertex_count`, `polygon_count`, `materials[].slot`, `materials[].texture` |
| `vertices` | One shared position | `mesh_id`, `vertex_id`, `position` in asset-local metres |
| `polygons` | One source triangle | `mesh_id`, `polygon_id`, `vertex_ids`, per-corner `uvs`, `material`, `texture`, `primitive_id` |
| `corners` | One polygon corner | `mesh_id`, `polygon_id`, `corner_id`, `corner`, `vertex_id`, `uv` |

Follow `next_offset` until it is `null` instead of advancing by `limit`. An offset equal to `total` returns an empty page and a null `next_offset`; an unknown section, a zero limit, a limit above 256 or an offset above `total` returns a structured error. `capabilities.write` is false when the source layout cannot be packed into a private asset. `reason` is then `no_uvs` when no triangle carries corner UVs or `mixed_uvs` when only some do, and `primitive_id` names the first offending primitive. In that case inspection still works, but every effective write fails with the same reason and the matching `unsupported_layout` error reports that primitive as `primitive_index`. `totals` counts the whole placement. `limits` repeats the bounds enforced by the write path.

Write mode takes `mesh_id` and `operations` and must omit `section`, `offset` and `limit`. Every operation has a `kind`:

| `kind` | Fields | Effect |
| --- | --- | --- |
| `move_vertex` | `vertex_id`, `position` | Sets one existing position to an absolute asset-local XYZ coordinate. |
| `add_triangle` | `vertex_ids`, `material`, `uvs` | Appends one triangle that references three existing positions. |
| `replace_triangle` | `polygon_id`, `vertex_ids`, `material`, `uvs` | Replaces one existing triangle and its attributes. |
| `remove_triangle` | `polygon_id` | Removes one existing triangle. |

Every reference names the inspected snapshot. Later operations in the same batch do not see positions moved or triangles added by earlier operations, so a new face cannot name a triangle that does not exist in the inspected revision. A vertex can be moved once and a polygon can be replaced or removed once per batch; repeated targets return `duplicate_target`. New faces must use three existing positions, a material slot already used by the mesh, three finite UV pairs and a non-degenerate triangle.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "object_id": 0,
  "mesh_id": 0,
  "operations": [
    {"kind": "move_vertex", "vertex_id": 0, "position": [0.0, 2.0, 0.0]},
    {
      "kind": "replace_triangle",
      "polygon_id": 1,
      "vertex_ids": [1, 3, 0],
      "material": 0,
      "uvs": [[0.25, 0.5], [0.5, 0.75], [0.75, 1.0]]
    }
  ]
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 1,
  "object_id": 0,
  "mesh_id": 0,
  "changed": true,
  "moved_vertices": 1,
  "added_polygons": 0,
  "replaced_polygons": 1,
  "removed_polygons": 0,
  "asset": {
    "tag": 808464457,
    "name": "Shared mesh",
    "vertices": 4,
    "polygons": 2,
    "primitives": 1
  },
  "mode": "write"
}
```

The response reports the new `revision`, `changed`, how many positions and polygons each operation affected, and the private asset written by an effective edit. The private tag is allocated for this track and stays with the placement across later edits; the sample value is only illustrative. A zero-distance move, a replacement with identical vertices, material and UVs, or an empty `operations` list succeeds with `changed: false`, the same revision and no history entry.

The first effective write creates one private copy-on-write library article and retargets only the addressed placement's SCN record. Other placements that shared the source article keep it and are unchanged. Later effective writes reuse the private tag with a new immutable version. One successful batch increments the revision once and creates exactly one entry in the shared Undo history; `undo` restores the previous binding and exact scene and geometry bytes, and `redo` reinstates the edited asset. A rejected batch leaves the revision, history, selection, dirty state, assets and bytes unchanged. While a mesh edit is pending, **Save changes** rejects the entire save and **Stage track** publishes the private asset and the retargeted forward scene together; staging preserves the pending state and source files stay untouched.

Remaining triangles are rebuilt in draw order, so `polygon_id` values are dense from 0 after an effective edit and a removed triangle's ID can be reused by the next triangle in order. Position IDs are revision-scoped as well. Within one revision's working copy a position that no remaining triangle references keeps its ID and can still be moved, but the committed asset packs only the positions that the remaining triangles reference, in first-reference order. A later revision can therefore drop such a position and renumber the survivors, so re-inspect before the next edit instead of reusing an ID: a stale ID either returns `invalid_reference` or names a different position. Removing the last triangle returns `empty_mesh` instead of writing an empty visual.

The private writer repacks triangles into `pr` primitives by material. Attributes that the decoded snapshot does not expose are reset to the import defaults: primitive `flags` become `0x0202`, the view-list key `key_hi` becomes `0x8000`, and the `DF` colour stream becomes opaque white. Positions, per-corner UVs, material slots and recomputed area-weighted normals are preserved. Inspect a placement first to confirm `capabilities.write`; an untextured mesh (`no_uvs`) or a mesh that mixes textured and untextured triangles (`mixed_uvs`) is rejected as `unsupported_layout`.

Limits apply before any mutation:

| Bound | Value |
| --- | --- |
| Operations per batch | 4096 |
| Positions per private asset | 262,144 |
| Triangles per private asset | 262,144 |
| Packed primitives per private asset | 4096 |
| Absolute asset-local coordinate | ±100,000 m |
| Page entries / page bytes | 256 / 262,144 |

Errors are structured. `code` identifies the failure and the remaining fields identify the failed target or limit when they apply: `object_id`, `mesh_id`, `article_index`, `primitive_index`, `reason`, `limit`, `max`, `found`, `offset`, `total`, `operation`, `vertex_id` or `polygon_id`.

| `code` | Meaning |
| --- | --- |
| `conflict` | The document ID or revision is stale, or no document is open. |
| `invalid_request` | Both modes or neither mode were supplied, or a mode is missing its required fields. |
| `invalid_section` | `section` is not `meshes`, `vertices`, `polygons` or `corners`. |
| `invalid_object` | `object_id` does not name a live placement. |
| `missing_mesh` | The placement's visual tag has no matching library article, or the tag is zero. |
| `unsupported_target` | The placement addresses a CRP world or physics article, or a retired source. |
| `unsupported_layout` | The article is animated, has multiple LODs, a non-identity transform, a non-triangle primitive or an unpackable UV layout (`no_uvs`, `mixed_uvs`). |
| `invalid_reference` | An operation names a mesh, vertex, polygon or material slot outside the inspected snapshot. `reason` names the field. |
| `duplicate_target` | A batch moves one vertex twice or replaces and removes one polygon more than once. |
| `invalid_attribute` | A position or UV is nonfinite, or an absolute position exceeds ±100,000 m. `reason` is `position` or `uv`. |
| `degenerate_triangle` | A new or moved triangle repeats a vertex, has coincident corners or zero area. `reason` is `duplicate_vertex`, `coincident_vertices` or `zero_area`. |
| `empty_mesh` | The batch would remove the last triangle. `reason` is `last_triangle`. |
| `inconsistent_normals` | An edited position's incident triangles cancel, so no stable normal exists. |
| `limit_exceeded` | An operation, position, polygon, primitive or page limit was exceeded. `limit`, `max` and `found` identify it. |
| `invalid_bounds` | The page limit is zero or the offset is above the section total. |
| `page_too_large` | One page entry alone exceeds 256 KiB. |
| `invalid_mesh_edit` | The document could not prepare its geometry or private asset, for example because it has no editable forward scene. |

Every error leaves the revision, history, selection, dirty state, assets and files unchanged.

### Assign a local texture and edit UV corners

`assign_texture` changes which existing track texture one placed visual samples, and `edit_uv` rewrites absolute UV0 coordinates on individual polygon corners. Both tools are local to the addressed forward-scene placement. They copy a material record or UV stream into a private copy-on-write article and retarget only that placement's SCN record; they never change an FSH entry, an existing material record or another placement. To recolor every user of a texture, call `replace_track_texture` instead.

Read `list_objects` for `document_id`, `revision` and `object_id`, then `edit_mesh` for `mesh_id`, `polygon_id` and corner order. IDs are revision-scoped: after any edit, undo or redo, inspect again and use the new revision. Both tools create exactly one Undo entry per effective batch and return `conflict` for a stale document or revision. A rejected batch leaves revision, history, selection, dirty state, assets and bytes unchanged.

`assign_texture` takes the placement ID, an exact four-character texture name and one explicit target. `target.kind` is `placement` for every triangle of the placement, or `polygon` with the inspected `mesh_id` and `polygon_id` for one triangle. The name must resolve in the current FSH catalogue or a pending import. The examples assume a freshly opened track at revision 0 and a placement whose visual has two triangles; names, tags, indices and counts vary by track.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "object_id": 0,
  "texture_name": "othr",
  "target": {"kind": "placement"}
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 1,
  "object_id": 0,
  "mesh_id": 0,
  "target": {"kind": "placement"},
  "texture": {"name": "othr", "index": 1, "has_alpha": false},
  "changed": true,
  "changed_faces": 2,
  "runs": [
    {
      "source_primitive": 0,
      "material": 1,
      "first_triangle": 0,
      "triangles": 2,
      "polygons": [0, 1]
    }
  ],
  "material_copies": [{"slot": 1, "source_slot": 0, "texture": "othr"}],
  "asset": {
    "tag": 808464457,
    "name": "Surface fixture",
    "vertices": 4,
    "polygons": 2,
    "primitives": 1
  },
  "limits": {
    "max_uv_edits": 4096,
    "max_primitives": 4096,
    "max_material_slots": 65536,
    "max_primitive_vertices": 255,
    "max_primitive_uvs": 255,
    "max_primitive_corners": 4096,
    "corners_per_polygon": 3
  }
}
```

A polygon target copies only the material record used by that triangle and changes its texture FourCC. Faces outside the target keep their slot; a primitive run is split only where the material changes, so winding, triangle order and draw order are preserved. Identical records are reused byte for byte, including records appended by an earlier edit, so a later request can add no material row at all.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 1,
  "object_id": 0,
  "texture_name": "base",
  "target": {"kind": "polygon", "mesh_id": 0, "polygon_id": 0}
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 2,
  "object_id": 0,
  "mesh_id": 0,
  "target": {"kind": "polygon", "mesh_id": 0, "polygon_id": 0},
  "texture": {"name": "base", "index": 0, "has_alpha": false},
  "changed": true,
  "changed_faces": 1,
  "runs": [
    {
      "source_primitive": 0,
      "material": 0,
      "first_triangle": 0,
      "triangles": 1,
      "polygons": [0]
    },
    {
      "source_primitive": 0,
      "material": 1,
      "first_triangle": 1,
      "triangles": 1,
      "polygons": [1]
    }
  ],
  "material_copies": [],
  "asset": {
    "tag": 808464457,
    "name": "Surface fixture",
    "vertices": 6,
    "polygons": 2,
    "primitives": 2
  },
  "limits": {
    "max_uv_edits": 4096,
    "max_primitives": 4096,
    "max_material_slots": 65536,
    "max_primitive_vertices": 255,
    "max_primitive_uvs": 255,
    "max_primitive_corners": 4096,
    "corners_per_polygon": 3
  }
}
```

`edit_uv` takes `object_id`, `mesh_id` and a bounded `edits` list. Each edit names a polygon ID and an ordered corner 0 through 2 from an `edit_mesh` inspection at `expected_revision`, plus an absolute `uv` pair. Corner addressing is exactly the `edit_mesh` corner order. Values outside `[0, 1]` are kept, so a repeating material keeps its tiling coordinates. When the changed corner shares its UV index with another corner, the UV stream gains an entry for the changed corner only; positions, normal indices and every other corner keep their values. The tool never generates UVs and does not change material records or texture pixels.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 2,
  "object_id": 0,
  "mesh_id": 0,
  "edits": [
    {"polygon_id": 1, "corner": 1, "uv": [1.5, 0.25]}
  ]
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 3,
  "object_id": 0,
  "mesh_id": 0,
  "changed": true,
  "changed_corners": 1,
  "asset": {
    "tag": 808464457,
    "name": "Surface fixture",
    "vertices": 6,
    "polygons": 2,
    "primitives": 2
  },
  "limits": {
    "max_uv_edits": 4096,
    "max_primitives": 4096,
    "max_material_slots": 65536,
    "max_primitive_vertices": 255,
    "max_primitive_uvs": 255,
    "max_primitive_corners": 4096,
    "corners_per_polygon": 3
  }
}
```

A batch whose values already match the inspected revision is a no-op. It returns `changed: false`, `changed_corners: 0`, the same revision and no history entry. Repeating the request above returns:

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 3,
  "object_id": 0,
  "mesh_id": 0,
  "changed": false,
  "changed_corners": 0,
  "limits": {
    "max_uv_edits": 4096,
    "max_primitives": 4096,
    "max_material_slots": 65536,
    "max_primitive_vertices": 255,
    "max_primitive_uvs": 255,
    "max_primitive_corners": 4096,
    "corners_per_polygon": 3
  }
}
```

The response reports the new `revision`, `changed`, the affected face or corner count, and `asset` with the private tag and counts when an effective edit created or versioned one. `runs` lists the resulting contiguous triangle runs with their source primitive, material slot, first triangle and original polygon IDs; `material_copies` lists only new records. The private tag is allocated for this track and stays with the placement across later edits, so the sample value is illustrative.

Only placements that decode to a single visual mesh are addressable. A placement that decodes to several meshes returns `unsupported_layout` with `reason: "multiple_meshes"` before any material or budget work and changes nothing. A polygon target whose `mesh_id` does not name the placement's mesh returns `invalid_reference` with `reason: "mesh_id"`.

Alpha policy: a texture whose effective pixels contain transparency, whether from the archive or a pending pixel replacement, may only be assigned to a material whose render states enable blending. An opaque material rejects it with `incompatible_texture` and `reason: "alpha"`. A target material without a printable texture reference returns `incompatible_texture` with `reason: "untextured"`.

Undo restores the exact previous scene and geometry bytes and redo reinstates the edited private version. A surface edit appends a private article and may append material records, so **Save changes** rejects the whole save with `Pending mesh edits require Stage track`, and **Stage track** publishes the retargeted forward scene, the private article and any new material rows together. Staging keeps the pending state, and the source installation is never modified.

Limits are checked before any output is built:

| Bound | Response field | Value |
| --- | --- | --- |
| UV edits per batch | `max_uv_edits` | 4096 |
| Split primitive runs per private asset | `max_primitives` | 4096 |
| Material slots in the effective track geometry | `max_material_slots` | 65,536 |
| Positions addressed by one split run | `max_primitive_vertices` | 255 |
| UV entries in one split run | `max_primitive_uvs` | 255 |
| Corners in one split run | `max_primitive_corners` | 4096 |

Every successful response repeats these bounds in `limits`. Errors are structured. `code` identifies the failure, and the remaining fields identify the failed target, material or limit when they apply: `object_id`, `mesh_id`, `polygon_id`, `corner`, `article_index`, `primitive_index`, `material`, `texture`, `reason`, `limit`, `max` and `found`.

| `code` | Meaning |
| --- | --- |
| `conflict` | The document ID or revision is stale, or no document is open. Checked before every target rejection. |
| `invalid_texture` | The name is not exactly four printable graphic characters. |
| `unknown_texture` | The name is not in the current FSH catalogue or a pending import. |
| `incompatible_texture` | The texture has alpha on an opaque profile (`reason: "alpha"`), the target material has no printable texture reference (`reason: "untextured"`), or its record cannot be copied (`reason: "material"`). |
| `invalid_object` | `object_id` does not name a live placement. |
| `unsupported_target` | The placement addresses a CRP world, physics or retired article. |
| `missing_mesh` | The placement's visual tag has no matching library article. |
| `unsupported_layout` | The article is animated, multi-LOD, non-identity or non-triangle; its UV layout cannot be packed (`reason: "no_uvs"` or `"mixed_uvs"`); it decodes to several meshes (`reason: "multiple_meshes"`); or a decoded corner does not match the source article (`reason: "primitive_runs"`, `"corner_uvs"` or `"vertex_id"`). `primitive_index` names the offending primitive when it applies. |
| `invalid_reference` | A mesh, polygon, corner or material is outside the inspected snapshot. `reason` is `mesh_id`, `polygon_id`, `corner_id`, `article` or `material`. |
| `duplicate_corner` | One polygon corner appears more than once in a batch. |
| `invalid_uv` | A UV pair is nonfinite. `reason` is `value`. |
| `empty_mesh` | The placement or mesh has no triangles. |
| `limit_exceeded` | An edit, primitive, material, vertex, UV or corner budget was exceeded. `limit`, `max` and `found` identify it. |
| `internal_error` | A decoded placement references an article outside the effective source geometry. |
| `invalid_surface_edit` | The document could not prepare its geometry or private asset, for example because it has no editable forward scene or no texture archive. |

### Reshape visual terrain

`edit_terrain` inspects and edits explicitly selected imported static visual ground meshes. It requires the active `document_id` and `expected_revision` plus `object_ids`, the live placements from `list_objects` that form the selection. One request accepts 1 to 256 distinct tiles. A tile is eligible only when its SCN tag resolves to an imported library article that decodes as a static triangle mesh with a supported placement transform and a packable UV layout. Eligibility is never inferred from the absence of collision: native layouts, CRP world and physics articles, retired objects, missing meshes, animated or multi-LOD articles, and tilted, reflected, non-uniformly scaled or singular placements stay read-only and report a structured `code` and `reason`.

The call has one inspect mode and one write mode. Send exactly one mode per request. Every object, mesh, vertex, boundary and seam ID is scoped to the inspected revision: any edit, undo or redo invalidates it, so inspect again before the next request.

Inspect mode takes `section`, `offset` and `limit` and must omit `heights`. `section` is one of `tiles`, `meshes`, `vertices`, `boundaries` or `seams`; `offset` is a zero-based entry index across the whole selection and `limit` is from 1 to 256. The call is read-only: it leaves the revision, history, selection, pending editor input and dirty state unchanged.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "object_ids": [0, 1, 2],
  "section": "vertices",
  "offset": 8,
  "limit": 1
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 0,
  "mode": "inspect",
  "object_ids": [0, 1, 2],
  "coordinate_space": "world_metres",
  "tolerance_m": 0.0010000000474974513,
  "relative_tolerance": 9.999999974752427e-7,
  "section": "vertices",
  "offset": 8,
  "limit": 1,
  "total": 27,
  "entries": [
    {
      "object_id": 0,
      "asset_tag": 825241673,
      "mesh_id": 0,
      "vertex_id": 8,
      "local": [4.0, 0.0, 4.0],
      "world": [4.0, 0.0, 4.0],
      "boundary": true,
      "editable": true,
      "seam_ids": [1, 3]
    }
  ],
  "next_offset": 9,
  "max_limit": 256,
  "max_bytes": 262144,
  "selection": {
    "editable_tiles": 3,
    "read_only_tiles": 0,
    "open_boundaries": 16,
    "protected_boundaries": 0,
    "ambiguous_boundaries": 0
  },
  "totals": {"tiles": 3, "meshes": 3, "vertices": 27, "boundaries": 24, "seams": 4},
  "limits": {
    "max_tiles": 256,
    "max_heights": 1024,
    "max_moves_per_mesh": 4096,
    "max_vertices_per_asset": 262144,
    "max_polygons_per_asset": 262144,
    "max_primitives_per_asset": 4096,
    "max_coordinate": 100000.0,
    "max_page_entries": 256,
    "max_page_bytes": 262144
  },
  "capabilities": {"write": true, "operations": ["set_world_height"]}
}
```

| `section` | One entry | Identities and fields |
| --- | --- | --- |
| `tiles` | One selected tile | `object_id`, `asset_tag`, `editable`, `code`, `reason`, `message`, `meshes`, `vertices`, `boundaries` |
| `meshes` | One decoded mesh | `object_id`, `asset_tag`, `mesh_id`, `article_index`, `vertex_count`, `boundary_count` |
| `vertices` | One exposed position | `object_id`, `asset_tag`, `mesh_id`, `vertex_id`, `local`, `world`, `boundary`, `editable`, `protection`, `seam_ids` |
| `boundaries` | One boundary edge | `object_id`, `asset_tag`, `mesh_id`, `edge_id`, `vertex_ids`, `world`, `status`, `reason`, `neighbors` |
| `seams` | One validated seam edge | `seam_id`, `edges`, `world`, `length` |

`world` is the authoritative world-space XYZ in metres after the placement transform; `local` is the decoded asset-local position. `status` is `open`, `seam`, `protected` or `ambiguous`. An open edge has no matching selected boundary. A seam edge has exactly one matching boundary on another selected editable tile. A protected edge meets a read-only tile, and an ambiguous edge has more than one possible counterpart. Protected and ambiguous boundaries explain the reason, and their vertices carry `editable: false` and a `protection` token. `seam_ids` links a vertex to the matching entries in the `seams` section; a vertex can belong to more than one seam, for example at a three-tile corner. `selection` counts eligible tiles and each boundary state, while `capabilities.write` is false when no selected tile is editable or any selected boundary is ambiguous. `totals` counts the whole selection. Follow `next_offset` until it is `null`; an offset equal to `total` returns an empty page, and an unknown section, a zero limit, a limit above 256 or an offset above `total` returns a structured error.

Write mode takes `heights` and must omit `section`, `offset` and `limit`. Each entry names one inspected vertex and one absolute world-space Y in metres:

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "object_ids": [0, 1, 2],
  "heights": [
    {"object_id": 0, "mesh_id": 0, "vertex_id": 8, "world_y": 1.25}
  ]
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "coastal",
  "revision": 1,
  "mode": "write",
  "coordinate_space": "world_metres",
  "changed": true,
  "moved_vertices": 3,
  "object_ids": [0, 1, 2],
  "applied": [
    {
      "world_y": 1.25,
      "vertices": [
        {"object_id": 0, "mesh_id": 0, "vertex_id": 8},
        {"object_id": 1, "mesh_id": 0, "vertex_id": 6},
        {"object_id": 2, "mesh_id": 0, "vertex_id": 8}
      ]
    }
  ],
  "assets": [
    {"tag": 808464457, "name": "Terrain tile", "vertices": 9, "polygons": 8, "primitives": 1},
    {"tag": 842018889, "name": "Terrain tile", "vertices": 9, "polygons": 8, "primitives": 1},
    {"tag": 858796105, "name": "Terrain tile", "vertices": 9, "polygons": 8, "primitives": 1}
  ]
}
```

A boundary vertex belongs to one validated seam set, so assigning any copy's `world_y` applies that one height to every copy joined by matching boundary edges, including all three copies at a three-tile junction. Assigning different heights to two copies of one set in the same batch is rejected as `conflicting_height`. A boundary position without a complete one-to-one seam set is rejected as `incomplete_neighbor`; only interior positions and complete seam edges can be moved. A selection may include a read-only tile so its matching boundaries are classified as protected, but a height that targets that tile or a protected vertex is rejected. XZ coordinates and topology stay fixed, UVs are unchanged, and normals and bounds are recomputed before the batch commits. Terrain is visual-only: road, collision, start and racing-line payloads stay byte-identical.

`applied` reports every resolved seam set or interior position, including the resolved set when nothing moved. `moved_vertices` counts the actual per-asset position moves, and `object_ids` and `assets` list only effective changes. A request whose heights already match the current values succeeds with `changed: false`, the same revision, empty `object_ids` and `assets`, no history entry and no dirty-state or asset change. An effective batch increments the revision once and records exactly one compound Undo entry: one undo restores every affected tile byte-exactly, and one redo restores the heights. The first effective write allocates one private copy-on-write article per affected tile and retargets only that placement's SCN record; later writes reuse the private tags. A rejected batch leaves the revision, history, selection, dirty state, assets and scene and geometry bytes unchanged.

While a terrain edit is pending, **Save changes** rejects the entire save with `Pending mesh edits require Stage track`; this is the same private-asset gate used by mesh edits. **Stage track:** or `stage_track` publishes the private terrain assets and the retargeted forward scene together. Staging preserves the pending state, and source installation files stay untouched.

Limits apply before any mutation:

| Bound | Value |
| --- | --- |
| Selected tiles per request | 256 |
| Height assignments per batch | 1024 |
| Position moves per private asset | 4096 |
| Positions / triangles / primitives per private asset | 262,144 / 262,144 / 4096 |
| Absolute world height | ±100,000 m |
| Page entries / page bytes | 256 / 262,144 |

Errors are structured. `code` identifies the failure and the remaining fields identify the failed target, boundary, vertex or limit when they apply: `object_id`, `mesh_id`, `edge_id`, `vertex_id`, `reason`, `limit`, `max` and `found`.

| `code` | Meaning |
| --- | --- |
| `conflict` | The document ID or revision is stale, or no document is open. |
| `invalid_request` | Both modes or neither mode were supplied, a mode is missing its required fields, `object_ids` is empty, or no height was assigned. |
| `invalid_section` | `section` is not `tiles`, `meshes`, `vertices`, `boundaries` or `seams`. |
| `invalid_bounds` | The page limit is zero or the offset is above the section total. |
| `limit_exceeded` | The tile, height or page-entry limit was exceeded. `limit`, `max` and `found` identify it. |
| `page_too_large` | One page entry alone exceeds 256 KiB. |
| `duplicate_target` | A tile ID is selected more than once. |
| `invalid_object` | `object_id` does not name a live placement. |
| `unreadable_assets` | The effective CRP article tags cannot be resolved for inspection. |
| `invalid_height` | A height is not a finite JSON number or lies outside the terrain envelope. `reason` is `non_finite`, `out_of_bounds` or `local_out_of_bounds`. |
| `invalid_reference` | A height names a mesh, vertex or placement outside the inspected selection. `reason` names the field. |
| `unselected_target` | A height targets an object that is not in `object_ids`. |
| `unsupported_target` | The tile is a native layout, a retired object or a missing mesh. |
| `unsupported_transform` | The placement is singular, reflected, tilted, sheared, non-uniformly scaled or non-finite. |
| `unsupported_layout` | The article is animated, has multiple LODs, a non-triangle primitive, a degenerate or non-manifold boundary, or an unpackable UV layout. |
| `ambiguous_adjacency` | A selected boundary has more than one possible counterpart, so no seam set can be trusted. |
| `protected_target` | The target is protected, for example by a read-only neighbor, or is a CRP world or physics article. `reason` names it: `protected_neighbor`, `world_article` or `physics_article`. |
| `conflicting_height` | Two assignments give one seam set or vertex different world heights. |
| `incomplete_neighbor` | A boundary target has no complete one-to-one seam set. `reason` names `incomplete_neighbor`, `seam_mismatch` or `missing_seam_edge`. |
| `verification_failed` | Encoded heights, normals or bounds did not match the validated plan. |
| `invalid_terrain_edit` | The document could not prepare its effective geometry or private assets, for example because it has no editable forward scene. |

Mesh writer codes such as `invalid_attribute`, `inconsistent_normals`, `degenerate_triangle` and `empty_mesh` are preserved when a height move would produce invalid encoded geometry. Every error leaves the revision, history, selection, dirty state, assets and files unchanged.

### Capture the viewport

Call `get_viewport_screenshot` to receive one inline `image/png` block and structured `document_id`, `track_id`, `revision`, `width`, and `height`. The image shows the next complete active 3D viewport with the current view, selection, and viewport annotations. Panels, dialogs including the model import dialog, the narrow-window inspector, and the desktop outside the viewport are excluded.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 3,
  "max_dimension": 1280
}
```

`document_id` and `expected_revision` are optional. When supplied, they are checked together against the active document when the request is accepted and again before the frame is drawn and delivered. The tool leaves the view, selection, history, document, and files unchanged; a changed or replaced document returns `conflict` without an image.

`max_dimension` sets the longest returned side from 1 to 2048 pixels and defaults to 1280. The image keeps the viewport aspect ratio and is never upscaled. The physical viewport readback is capped at 16 megapixels, and the encoded PNG is capped at 8 MiB; larger frames return a structured failure.

The endpoint queues one capture at a time and returns `editor_busy` when another capture is queued or the previous frame is still pending. A capture waits for the next drawn frame with a five-second deadline, so a client that disconnects or cancels before the frame arrives leaves no queued capture behind; a call whose frame misses the deadline returns `timeout`. If the renderer is unavailable, a drag is active, the narrow-window inspector is open, or a panel or dialog covers the viewport, the tool returns `capture_unavailable` without an image. A client can request again after the condition clears.

### Preview an asset

Call `get_asset_preview` with the active `document_id` and `expected_revision` and choose exactly one target. It returns one inline `image/png` block plus structured metadata. The optional `max_dimension` bounds the longest returned side from 1 to 2048 pixels and defaults to 512. The tool does not change the viewport, selection, document, history, or files.

Request a library model with the tag from `list_track_assets`.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 3,
  "kind": "model",
  "asset_tag": 1213419078,
  "max_dimension": 512
}
```

The model is rendered alone in a square neutral framebuffer from a fixed three-quarter view with the current material texture bindings and replacements. No other placements, selection accents, panels, or viewport overlays appear. The model metadata adds `kind: "model"`, `asset_tag`, `name`, and `fourcc`.

Request a texture with the exact name from `list_object_textures`.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 3,
  "kind": "texture",
  "texture_name": "<fsh-entry-name>",
  "max_dimension": 512
}
```

The image contains the effective pixels for that revision: a pending replacement, or the restored pixels after Undo. Alpha and aspect ratio are preserved and smaller textures are not enlarged. `width` and `height` describe the returned PNG. `original_width` and `original_height` describe the size loaded with the track, `replaced` reports whether a replacement is active, and the metadata also includes `kind: "texture"` and `texture_name`.

A target or frame that becomes stale before the reply returns `conflict` without an image. The following codes identify the other failures.

| Code | Meaning |
| --- | --- |
| `no_document` | No track is open. |
| `invalid_target_kind` | `kind` is not `model` or `texture`. |
| `mismatched_target_kind` | The request combines a kind with the field of the other kind. With one target field per kind, this is the specification's ambiguous-target case, for example `kind: "model"` with `texture_name`. |
| `missing_target` | The field required by the kind is absent or the texture name is blank. |
| `unknown_asset` | The tag is not a drawable library asset at the active revision. |
| `unknown_texture` | The name is not an effective replaceable texture at the active revision. |
| `mesh_undrawable` | The library tag resolves but the loaded mesh has no triangles to frame. |
| `invalid_max_dimension` | `max_dimension` is outside 1 to 2048. |
| `preview_failed` | The isolated frame or effective pixels could not be encoded. |
| `preview_unavailable` | The editor renderer is unavailable, stopped framing the model, or a preview was interrupted because `The track is changing` or `The editor is closing`. |
| `editor_busy` | Another asset preview is already queued. |
| `timeout` | The editor did not frame the model within five seconds. |
| `cancelled` | The client cancelled before the model was framed. |

### Import large GLB models

Call `inspect_object_import_path` and `import_object_path` with the current `document_id`, `expected_revision` and a local `glb_path`. The loopback server reads that path with the permissions of the editor process. Inspection leaves the revision and history intact. It returns the preview fields, `max_glb_bytes`, and `split_plan` with the budget reasons, group bounds, counts, material slots, and texture usage. An invalid path response includes `glb_path` and `max_glb_bytes`. Both tools accept optional `texture_bindings` by slot and `split.max_groups` from 1 to 1024. A value of 1 requires the model to fit in a single asset. The original Base64 tools still accept GLBs up to 8 MiB.

For example, pass these arguments to `import_object_path` after inspecting the model and substituting the current document ID and revision.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 4,
  "glb_path": "C:/<asset-folder>/track-visuals.glb",
  "position": [0, 0, 0],
  "rotation_degrees": [0, 0, 0],
  "split": {"max_groups": 32}
}
```

The response includes `asset_tags`, `placement_ids`, the new revision, and the split plan. Both path tools return `decoded_mip_bytes` and `image_windows`. Submit only one local GLB operation at a time to an endpoint. Cancellation observed before publication discards the entire operation; on transport loss, check the current revision before retrying. In `list_objects`, placements from the same split import share a `model_group` value while the document is open. GLBs provide decorative visuals. The route and circuit generator supply the drivable collision, barriers, start data and both racing lines.

Use `list_object_textures` with the `document_id` and `object_id` from `list_objects`. The result includes the current revision and the object's replaceable FSH names and replacement state. The fields `width` and `height` give the current size, and `original_width` and `original_height` give the size loaded with the track. To apply a shared replacement, call `replace_track_texture` with the exact entry name and the PNG's standard Base64-encoded bytes. The same PNG limits apply in the editor and through MCP.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "texture_name": "<fsh-entry-name>",
  "png_base64": "<base64-encoded-png>"
}
```

The response gives the resulting revision, texture state, and whether it changed. On `conflict`, list the textures again before retrying. Use **Save changes** in the editor to write the replacement to the active track's FSH, or **Export textures…** to stage the archive separately.

Call `inspect_object_import` with `glb_base64`, the model's standard Base64-encoded bytes. The response includes `document_id`, `revision`, `name`, `dimensions`, `pivot`, `materials`, `compatible_textures`, and `diagnostics`. Each material has a numeric `slot`, `name`, `base_color`, and proposed `texture` with a `source` of `base_color`, `embedded`, or `track`. A binding uses the material slot as the JSON key and the exact track texture name as the value.

Send the same model to `import_object` with the document and revision from inspection and a game-space placement. Both tools accept optional `texture_bindings` such as `{"1":"rda1"}`. Rotation is optional and defaults to zero.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "glb_base64": "<base64-encoded-glb>",
  "position": [10.0, 2.0, -15.0],
  "rotation_degrees": [0.0, 90.0, 0.0]
}
```

The result includes `asset_tag`, `placement_id`, the new `revision`, and conversion `diagnostics`. Invalid input returns `invalid_import` with a message. A stale document or revision returns `conflict`. Use **Save changes** in the editor to write the imported resources to the active installation in one transaction, or **Stage track…** to export a separate snapshot.

## Create a playable circuit

Prepare a JSON route with an `id`, a road `width` in metres and a `centerline` of XYZ coordinates in game metres. Y is up. Put the first point on the start straight and list points in forward racing order. The editor closes the loop between the last and first points. Sample bends densely enough to represent a smooth road. The builder accepts closed circuits with a constant width between 8 and 24 metres and no crossings.

For example, this PowerShell snippet writes a test oval.

```powershell
$points = 0..119 | ForEach-Object {
    $angle = 2 * [Math]::PI * $_ / 120
    ,@((120 * [Math]::Cos($angle)), 0, (80 * [Math]::Sin($angle)))
}
@{id = "test_oval"; width = 14; centerline = $points} |
    ConvertTo-Json -Depth 4 | Set-Content "<route.json>" -Encoding utf8NoBOM
```

1. Install [NFS5 Enhanced](https://github.com/iArtorias/nfs5_enhanced#installation) in the game folder. If `nfs5_enhanced.asi` is missing next to `Porsche.exe`, the editor shows the expected location and links to the official releases.
2. Open that game folder in the editor and select a track with an opaque asphalt material, such as Alps. Choose **Track… → Create circuit from JSON…** and select the route.
3. The editor derives the road, barriers, start grid and racing lines and creates `CustomTracks/<track-id>/`. If Track Loader is absent, the editor installs its supplied `nfs5_custom_tracks.asi` next to `Porsche.exe`. An existing loader is used as installed. Compatible builds register the track as a circuit with lap settings. Older builds use their default race type.
4. Start or restart the game and look for the new track in Single Race. To distribute the track, open it in the editor and choose **Export track loader package…**.

The new track uses the selected track's material and environment resources. Import self-contained GLB sections with the same units and coordinate origin. Use **Stage track…** to publish pending edits together with the native gameplay files and catalogue for verification on a separate copy.

Set `"use_imported_road": true` in the route JSON when your GLB sections include the road surface. The initial package shows the generated road to help you align the model. Once a GLB is placed, staging exports its visible geometry and keeps the generated road for driving physics.

For a model with varying width or banking, provide `road_edges` instead of `centerline` and `width`. Each section is a pair of XYZ points in model-aligned game metres, left edge first in the driving direction. Supply the pairs in racing order. The game package uses the midpoint for the racing line and the full measured cross section for the road collision and barriers.

The route accepts these optional gameplay fields. Sections are zero-based segments between adjacent generated slices, spaced approximately six metres apart. Section ranges include `first_section` and exclude `end_section`. The last section joins the first slice.

| Route field | Value and default |
| --- | --- |
| `surfaces` | Array of `{ "first_section": 8, "end_section": 16, "surface_type": 3 }`. Later assignments take precedence. Type 1 is the template default, type 0 disables drivable collision, and types 2–15 use the corresponding collision flags. All types retain the template road texture. |
| `start_position` | An XYZ point on the drivable road, within 0.5 m of its height. The default follows the existing first-point start convention. |
| `direction` | `"forward"` (default) or `"backward"`. This records the preferred direction and the package provides a matching start scene and line for each direction. Select that direction when launching the race, for example with `--backwards` in OpenUnleashed. |
| `forward_line`, `backward_line` | Arrays of XYZ points in original route order with one point per generated slice. The closing segment joins the last point to the first. You can repeat the first point once at the end. By default, the forward line uses the slice centres and the backward file uses the same points. |
| `barriers` | Optional `left_offset` and `right_offset` in outward metres, plus `left_material` and `right_material` as EDG material bytes. Defaults are zero offsets and metal (16). The other material bytes are 32 (wood), 48 (snow), 64 (ice), 80 (earth), and 96 (rock). |
| `left_barrier_gaps`, `right_barrier_gaps` | Arrays of section ranges, for example `[{ "first_section": 20, "end_section": 22 }]`. The default is a continuous barrier on each side. |

The test oval example uses all the defaults. Supply `start_position` or `direction` to generate explicit start triggers for both race directions. The package starts its CRP slice table and both LSP files at the resolved start slice. Section numbering in the route and MCP keeps its original order. The selected grid slot and opponents determine the car positions relative to the trigger's route slice.

To create a circuit directly in an external staging directory through MCP, call `create_circuit` with `source_installation`, `template_track_id`, `staging_directory` and `circuit` containing the JSON route as an object. Call `open_circuit` with the returned `package` path, then use scene tools such as `inspect_object_import`, `import_object` and `move_camera`. Call `stage_track` with the latest `document_id`, `expected_revision` and `staging_directory`. The result is a fresh playable snapshot.

The original PC v3.5 renderer sets the common export profile. Imported placements become static geometry in the snapshot. Saving and staging serialize the same FSH entries, and circuit textures keep their source dimensions, including 1024 × 1024 entries. The hard limits are 2048 pixels per side, a 64 MiB decoded texture budget, and a 16 MiB FSH image block. The original v3.5 renderer is only verified up to 256 pixels per side, so larger entries produce an `fsh_large_texture` warning; the package remains publishable and OpenUnleashed is the primary target for full-resolution packages. The same `GameData/Track` files go to both engines.

Track Loader package export has its own staging path. It accepts a track texture archive above the 64 MiB decoded budget when the archive satisfies the compatible loader's contract: at most 1 GiB, at most 8192 entries, at most 4096 pixels per side, non-overlapping tiles, a declared size that matches the file, and a mip chain inside each tile. The FSH image-block limit still applies. Native saving and staging keep the 64 MiB budget.

To prepare registration for additional installations, pass the optional `registration_targets` array to MCP's `create_circuit` or `stage_track`. Each item contains `installation` and an optional `save_directory`. For OpenUnleashed, use the directory containing `GameData` and `FEData` and, to preserve existing records, the profile folder containing `nfs5.trk`. Omit the array on later staging calls to carry forward the registration in the open package.

Copy the package's `GameData` into each isolated verification installation. Apply the corresponding registration paths from `registration/targets.json`. Registration at the package root belongs to the source installation, and `registration/target-N` corresponds to the Nth selected target. Copy that target's `FEData` and any `GameplayFixes` files over its isolated game data. If the package includes `SaveData/nfs5.trk`, copy it into the matching isolated save folder. Start with an empty save folder if there was no existing records file when staging. To register a second new circuit for the same installation, use the copy with the first circuit installed so the next catalogue includes both.

Start the original v3.5 executable with NFS5 Enhanced from its isolated installation and select the circuit in Single Race. Verify the list name, selector heading, start grid, full-lap visibility, barrier contact and counted opponent lap in both directions. Repeat in OpenUnleashed using its matching registration. Record SHA-256 hashes of the staged and installed track resources when comparing the two engines.

```powershell
$env:NFS5_GAME_PATH = "<isolated-game-data>"
$env:NFS5_SAVE_DIR = "<temporary-saves>"
& "<OpenUnleashed.exe>" test_oval --opponents 2
```

### Update an open circuit through MCP

Call `update_circuit` with the active generated circuit's `document_id` (string) and `expected_revision` (non-negative integer) from `get_editor_context`. Send one complete ordered route in game-space metres (Y up): `centerline` (array of `[x, y, z]`) with `width` (8–24 metres), or `road_edges` (array of `[[left_x, left_y, left_z], [right_x, right_y, right_z]]`). Use the same point order and closing convention as for creation. The track ID, registration and `use_imported_road` setting carry forward from the open circuit.

The optional gameplay fields from the table above go directly in the tool arguments. Omit a field to retain its current value. For `start_position`, `direction`, `forward_line`, `backward_line` and `barriers`, explicit `null` clears the override and restores the default. For `surfaces`, `left_barrier_gaps` and `right_barrier_gaps`, `null` behaves like omission; send `[]` to clear the assignments. If the slice count changes, supply a replacement or `[]` for each nonempty surface or barrier-gap list. Retained starts and authored lines are checked against the new road; replace or clear an incompatible override in the same call.

A stale document ID or revision returns `conflict`. The editor checks both again after detached preparation, so even an equivalent request conflicts if another edit landed during preparation. Refresh the context and review the current edits before retrying. An equivalent route and gameplay return `changed: false` at the same revision, with history intact. A change advances the revision once and creates one Undo entry; Undo and Redo switch the complete route and its dependencies together.

Failed preflight returns `isError: true` and a `structuredContent` object with `code`, `message` and location fields where available. It leaves the document, history and packages intact. For example:

| Code | What to check |
| --- | --- |
| `invalid_circuit_marker` | Open a generated circuit with its route marker. The message names the marker path. |
| `invalid_circuit_route` | Use one route form; the message describes the invalid shape, such as a folded bend. |
| `circuit_indexed_surface`, `circuit_indexed_barrier_gap` | A range still refers to the previous slice count. The `section` identifies its start; replace or clear the affected list. |
| `invalid_racing_line`, `off_road_start` | Supply one racing-line point per new slice within the new road corridor or clear the authored line. For an off-road start, move it onto the road or clear it. Look for `point_index` or `position`. |
| `circuit_edge_override` | Restore the generated EDG if it is missing or directly edited. When a record differs, `edge_id` can identify it. Use route barrier settings to carry the intended change. |
| `circuit_mesh_override`, `circuit_primitive_surface_override` | Restore the generated road geometry or express a primitive surface edit as a route section assignment. Look for `article_id` and, when available, `primitive_id`. |
| `circuit_visual_road` | The visual road could not be read or prepared, or no GLB visual road is imported and placed. Import and place a GLB visual road if one is missing. |
| `circuit_visual_coverage` | Placed GLB road geometry does not cover the replacement ribbon. Align the visual road or revise the proposed ribbon. |
| `circuit_article_id_conflict` | Shrinking would remove generated articles and shift an authored `article_id`. Widening appends extra generated articles after authored articles without shifting their IDs. |

`update_circuit` edits the active document only. Map bytes are replaced with the generator's fixed map content during staging; the map bytes are not derived from the route shape. Save is disabled while a route update is pending, and direct save callers get `Stage the regenerated circuit to save its changes`. Use **Stage track…** or `stage_track` with the resulting revision and a separate staging directory to build and validate the updated package; the source package stays intact.

#### Example: Widen the test oval

Open a newly generated `test_oval` from the PowerShell example above. At revision `0`, call `update_circuit` with the following arguments, replacing `<document_id>` with the active ID and the whole `<centerline from route.json>` string with the original XYZ array:

```json
{
  "document_id": "<document_id>",
  "expected_revision": 0,
  "centerline": "<centerline from route.json>",
  "width": 18
}
```

The tool returns this `structuredContent` (with the active document ID):

```json
{
  "document_id": "<document_id>",
  "track_id": "test_oval",
  "revision": 1,
  "changed": true,
  "slice_count": 106,
  "direction": "forward",
  "use_imported_road": false
}
```

Resend the same route with `expected_revision: 1`. The result is:

```json
{
  "document_id": "<document_id>",
  "track_id": "test_oval",
  "revision": 1,
  "changed": false,
  "slice_count": 106,
  "direction": "forward",
  "use_imported_road": false
}
```

### Export a Track Loader package

Open a track from `CustomTracks` or a generated circuit and choose **Track… → Export track loader package…**. Installed packages use the resource names, optional resources and metadata from `manifest.json`. The archive includes pending edits and keeps the original bytes of unedited resources on tracks without editor route metadata. **Loader default** keeps the corresponding manifest field absent. For legacy staged circuits the dialog prefills the display name from the track ID, a `1.0.0` version, an empty author, **Circuit** as the track type and a checked **Accelerated rendering** checkbox. Choose **Sprint** to register the package as a sprint, or **Native** rendering to disable acceleration for the package. The name accepts 1–19 printable ASCII characters without surrounding whitespace, the version up to 32 characters, and the author up to 64. Changing the display name keeps the same track ID.

The editor prepares a fresh snapshot before writing anything. Export validates the files the archive ships — geometry, textures, edges, environment, map, both start scenes, both racing lines, the optional sky group and the manifest — plus the built-in identity. Missing or invalid resources or invalid metadata keep the ZIP unpublished, and the message names the error codes, their counts and `validation/report.json`. A staged package whose racing lines are absent, such as one prepared before the archive shipped them, is reported as incomplete with `line_missing` instead of being exported. Route-relative staging findings are not part of this gate: the archive has no route metadata and publishes its racing lines as staged, so a package that races correctly in the game may legitimately disagree with the editor's route. Export also never ships the editor's registration overlay (`FEData`, locale, saved records). The export folder receives `<track-id>-enhanced-<unique>.zip`:

```text
CustomTracks/<track-id>/manifest.json
CustomTracks/<track-id>/README.txt
CustomTracks/<track-id>/<track-id>.crp
CustomTracks/<track-id>/<track-id>.fsh
CustomTracks/<track-id>/<track-id>.edg
CustomTracks/<track-id>/<track-id>.env
CustomTracks/<track-id>/<track-id>.map
CustomTracks/<track-id>/<track-id>_fstart.scn
CustomTracks/<track-id>/<track-id>_bstart.scn
CustomTracks/<track-id>/<track-id>_cameras.scn   (when present)
CustomTracks/<track-id>/<track-id>0.lsp
CustomTracks/<track-id>/<track-id>1.lsp
CustomTracks/<track-id>/<track-id>_sky.fsh    (when the circuit has a sky)
CustomTracks/<track-id>/<track-id>_sky.bin    (when the circuit has a sky)
CustomTracks/<track-id>/<track-id>_sky.txt    (when the circuit has a sky)
```

The two `.lsp` files are the engine's racing lines for the forward (`0`) and backward (`1`)
direction, copied from the staged `GameData/Track/racer/work/` files without regenerating them. At
race start the engine builds `GameData\Track\racer\work\<stem><0|1>.lsp` and loads it before the
first frame, so the archive ships both and the manifest declares them as
`resources.racing_line_forward` and `resources.racing_line_backward`. Those two resource roles are
not part of the published schema 1 resource set, so the package needs a loader build that accepts
and serves them; a loader that rejects unknown manifest fields reports `manifest_invalid_json` for
such a package.

The three `_sky` files are the engine's backdrop, copied from the staged `GameData/Track/Sky/<track-id>.{fsh,bin,txt}` files: the `fsh` holds the sky textures, the `bin` the backdrop geometry and the `txt` the layer configuration. The engine opens all three from that directory, so the manifest declares them together as `resources.sky_textures`, `resources.sky_geometry` and `resources.sky_config`. The group is optional and never partial: a circuit with a complete staged sky ships and declares all three, and a circuit without one ships and declares none. A staged circuit with only some of the three is reported as `sky_incomplete` and no ZIP is written, because the engine would render a half-loaded backdrop. The package names carry the `_sky` suffix instead of the game's plain `<track-id>.*` names, so the sky texture archive cannot collide with the circuit's own `<track-id>.fsh`.

The manifest uses custom track package schema 1 and package-relative file names. ZIP entries are stored without compression and carry a fixed timestamp, so exporting the same snapshot twice produces identical bytes. The archive root contains only `CustomTracks/`; the README lives inside the package directory so extracting the archive cannot overwrite a stock `readme.txt` on a case-insensitive file system. The archive does not include the loader. The README states that players need NFS5 Enhanced and a compatible `nfs5_custom_tracks.asi` build that supports schema 1 and serves the two racing-line resources, and gives the extraction steps. Extract the archive into the game root next to `Porsche.exe`; it only creates `CustomTracks/` and never edits stock `GameData`, `FEData`, locale or save files.

A track texture archive larger than 64 MiB is streamed into the ZIP through fixed-size buffers instead of being read into memory, and the packaged FSH keeps the staged bytes. The package README requires a loader build with single-archive HD texture support. When **Accelerated rendering** is disabled, the README also states that native texture compatibility of the large archive is the author's responsibility.

The export compares the track ID with the source installation catalogue and reports a warning when the catalogue already has that record. The warning does not block the archive: the source catalogue can contain rows that earlier staging appended for other custom circuits, and the editor cannot tell them from built-in ones. The loader remains the authority and rejects a package whose identity belongs to a built-in circuit.

An explicit track type is stored as the top-level schema 1 field `track_type` with the value `circuit` or `sprint`. This field requires a loader build with the `nfs5_track_loader` change `load-custom-track-type` or equivalent support. Older loaders can reject the field as unknown. The package README lists this requirement when the archive declares a track type.

The desktop always supplies its acceleration selection, so an export stores the top-level schema 1 Boolean `accelerate_rendering` as `true` or `false`. An MCP export that omits the argument leaves the field out, and the loader applies its enabled default. The field requires a loader build with package acceleration support from `nfs5_track_loader`'s `accelerate-custom-track-rendering` work or equivalent. Older loaders can reject the field as unknown, and the package README lists this requirement when the archive declares the field.

Through MCP, call `export_enhanced_package` with `document_id`, `expected_revision`, `staging_directory`, `name` and optional `version`, `author`, `track_type`, `accelerate_rendering` and `preserve_texture_addressing`. Omitting `track_type` omits the field from the manifest and the loader defaults to sprint. Omitting `accelerate_rendering` omits the field and the loader defaults to accelerated rendering. The response returns `archive`, `track_id`, `package_path`, `manifest`, the external `loader_required` file name, and the validation summary. Invalid metadata or a failed resource check returns an error and writes no archive.

**Preserve texture addressing** is unchecked by default. To prevent an opposite texture edge from bleeding into a clamped surface on a compatible accelerated Track Loader, check it or pass `"preserve_texture_addressing": true` through MCP. The material's GLB wrapS/T settings are already stored at CRP `mt` offsets 68 and 72 (little-endian u32: 0 clamp to edge, 1 repeat). This option does not change the CRP, textures, acceleration preference or schema 1 manifest.

Keep the marker next to the geometry when installing. For `resources.geometry` equal to `road.crp`, the ZIP and package directory use `road.crp.samplers`: exactly 85 ASCII bytes, `NFS5-CRP-SAMPLERS-1 ` (including one trailing space), the lowercase hexadecimal SHA-256 of the final CRP, and a single LF with no BOM. Re-enable the option on each export to regenerate the marker after edits. Omission or false produces the legacy package with no marker. Use a fresh directory when replacing a marked package with an unmarked one: extracting a ZIP over an older copy cannot remove its sidecars. Older loaders can still repeat both axes.

### Inspect, import or clear a sky

Use `get_editor_context` to obtain the active track's `document_id` and `revision`. Call `inspect_sky` with that ID and optionally `expected_revision`. Its `state` is `absent`, `inherited`, `override`, `cleared`, or `invalid` for an incomplete or unsupported source. For a usable sky, `resources` includes each file's byte count and SHA-256, texture names, BIN version, tile grid and counts of usable sky levels by detail. No binary data or donor paths are returned.

Call `set_sky` with the current ID, revision and **one** source. For example, copy a complete sky from a track discovered in an installation:

```json
{
  "document_id": "<current-document-id>",
  "expected_revision": 0,
  "source": {"kind": "track", "track_id": "alps", "installation": "<absolute-game-root>"}
}
```

Omit `installation` to use the document root. For a generated circuit in a separate staging folder, specify the donor game's absolute root. Alternatively provide three absolute local file paths as the source:

```json
{
  "kind": "files",
  "textures": "<absolute-path-to-sky.fsh>",
  "geometry": "<absolute-path-to-sky.bin>",
  "config": "<absolute-path-to-sky.txt>"
}
```

- `{"kind":"clear"}` omits all three sky resources from the next output; it never deletes files. `{"kind":"reset"}` restores the source track's original export behavior, including declared package filenames.
- A replacement snapshots validated bytes, not links. Each change increments the revision once and supports `undo` / `redo`. Repeating the same selection returns `changed:false`. Stale requests and failed imports leave history untouched.
- Publish with `stage_track` or, for generated circuits and installed packages, `export_enhanced_package`. **Save changes** does not write sky edits in place. The optional group is independent of track textures and does not change the gameplay environment (`.env`). Inspection describes the staged selection, not an in-game rendering test.
- Import accepts the stock sky subset: uncompressed SHPI entries (0x78, 0x7d, 0x7e; up to 256 images, 2048 per axis, 16 MiB per archive), `horz`, a 16×2 ARGB8888 `hzcl` and 16×16 ARGB8888 dome maps; BIN v7/v9 (3,544/29,148 bytes); ASCII, comment-aware BASIC or MULTI level definitions (up to 16 blocks and 64 KiB). The original default sky's unused ADDITIVE trailer is tolerated. Sky replacements retained in the active undo chain are limited to 64 MiB. Untouched inherited resources retain the existing pass-through policy.

### Create a sky without a donor

Call `create_sky` with the current `document_id` and `expected_revision` for the default procedural sky. Optional `zenith` and `horizon` are integer RGB triples (0–255). You can also supply `horizon_png_path`: an absolute path on the editor machine to a 256×256 8-bit RGB/RGBA PNG up to 1 MiB. This is a native 4×2 **tile atlas** covering 180° twice, not a 360° panorama or cubemap. Invalid input fails without silently switching to generated art.

The resulting sky is dry and static, with identical visual weather regions and a gradient dome at Medium and High detail. Low/off has no dome. It does not change `.env` or gameplay weather. The same inspection, undo/redo and staging rules apply as for `set_sky`. See [Creating a native sky](SKY_BUILDER.md) for examples, exact tile order and limitations.

### Optional shoulder physics for generated circuits

When the source includes physical surfaces and barriers, add a `collision` object to the existing `export_enhanced_package` arguments:

```json
{
  "collision": {
    "sidecar_path": "D:/track/track_collision.json",
    "reflect_x": false,
    "yaw_degrees": 0,
    "translation": [0, 0, 0]
  }
}
```

The file must be a local `track_export.collision` version 1 JSON sidecar in metres (up to 64 MiB). Use the placement that maps **the coordinates already in the sidecar** to the active circuit. Reflection of X, positive rotation about Y and translation are applied in that order. All three are optional; the default is identity. Do not apply a conversion twice when the sidecar has already been oriented with the model.

The exporter replaces EDG in its temporary snapshot only. It samples collision-enabled HATTarget meshes out from the authored lane, fits hidden road, gravel and grass patches and joins each reachable barrier to the same contact boundary. It ignores timing, pit and corner triggers, decorative non-colliders, and non-rendered world-height containment curtains; ordinary local collider proxies can still be used. The result is a sampled corridor, not a reconstruction of every off-track object or a decoder for a raw HAT file. It cannot resolve openings smaller than its sampling interval or search beyond 36 m from a lane edge. Gaps without a reachable wall are not closed by a fabricated EDG segment.

The returned `collision` summary distinguishes surveyed side points from the final number of segments, hidden triangles, articles and extra positions. `max_shoulder_grade` is rise per horizontal metre, not degrees. Fewer than 90% supported lane-side samples, no reachable physical boundaries, a grade above 1.75, bad geometry, or a work or output budget overflow stop the export. The lane, racing lines, starts, visual geometry and active revision are unchanged. Reopen the unpacked package for `probe_collision`: the document you exported from still has its original physics. Omitting `collision` preserves the usual export and any authored EDG.

For local verification, the ignored HTTP test `spatial_track_import_and_export_over_http` accepts this collision object as JSON in `TRACK_EDITOR_TEST_COLLISION`. To start with a new route instead of a staged fixture, set `TRACK_EDITOR_TEST_NEW_ROUTE` and `TRACK_EDITOR_TEST_INSTALLATION` (an Alps template). Inspect the results separately from an actual drive.

### Stage and remove a Track Loader ZIP through MCP

Create two separate local directories outside game installations. Keep the staging root private to the editor. Close the editor and add this property to `PorscheTrackEditor/settings.json` under `%APPDATA%` on Windows or the user configuration directory on Linux. Keep any existing port preference.

```json
{
  "track_staging": {
    "root": "<absolute-staging-directory>",
    "inbox": "<absolute-zip-inbox>"
  }
}
```

Restart the editor and enable MCP. Export into the inbox or place an editor ZIP there. Verify the SHA-256 against a trusted copy (for example with `Get-FileHash -Algorithm SHA256`). Call `install_track` with these arguments.

```json
{
  "filename": "coastal.zip",
  "sha256": "<64 hexadecimal digits>",
  "profile": "hd"
}
```

Choose the target loader's capabilities explicitly. These profile names describe feature sets, independent of which plugins are present on this machine.

| Profile | Schema 1 fields accepted | Track textures |
| --- | --- | --- |
| `legacy` | Base fields and both racing lines | Native |
| `typed` | Also `track_type` | Native |
| `enhanced` | Also `accelerate_rendering`, including false | Native |
| `hd` | All of the above | Single-archive HD |

Native profiles allow 64 MiB of stored and decoded textures and 2048 pixels per side. HD accepts up to 1 GiB, 8192 entries and 4096 pixels per side within the FSH block limits. The reader accepts the editor's stored UTF-8 ZIP32 format with up to 17 files (including optional .samplers and .diffuse markers verified against the geometry digest), 2 GiB total payload and 64 KiB of ZIP overhead. CRP and track FSH are limited to 1 GiB each, other resources to 64 MiB each, and the manifest and instructions to 64 KiB each. Re-export older ZIPs with incorrect central directory sizes. Paths, links, Windows aliases, incomplete sky groups, undeclared files and existing destinations are rejected.

Save the returned `receipt` and `track_id`. The response also includes the relative `package_path`, `warnings`, checked `profile`, `compatibility` and runtime `prerequisites`. A `track_type_hint` from an available loader is advisory. Staging never installs plugins, registers a track or adds it to the live game's list. Both calls run independently of the active document, preserve history and are excluded from `batch_edit`.

To remove the staged copy, call `uninstall_track` with only the original pair.

```json
{
  "track_id": "coastal",
  "receipt": "<receipt returned by install_track>"
}
```

The editor locks the root and keeps inventories and transaction records under `.track-editor`, outside `CustomTracks/<track-id>/`. The next operation reconciles interrupted publication or removal. Removal checks file identities and SHA-256 before and after quarantine. Added, missing, replaced or changed files stop removal. Keep the archive and leave private state intact. If a response was lost after publication, the filename stem of the matching local `.active` receipt is the token.

Check local paths for `staging_configuration` or `inbox_error`, and retry `staging_busy` after the other operation finishes. Correct the request or re-export for `invalid_input`, `digest_mismatch`, `invalid_archive`, `incompatible_loader` or `cannot_install_track`. Inspect the existing package and receipt on `destination_conflict`, `ownership_conflict` or `recovery_conflict`. A retired receipt cannot remove a new installation.

## Validate a track package

The editor validates a prepared package before publishing it. Validation collects every finding instead of stopping at the first error, writes the report to `validation/report.json` in the scratch package, and blocks publication while any error remains. Warnings are published with the package and remain visible in the report. The check is static: it never launches OpenUnleashed and never writes to the source installation.

Barrier coverage follows the corridor: a section is bounded when an EDG record crosses its outward ray up to 12 m outside the road edge, at three points along the section. Stock tracks keep their walls on the runoff, so an exact edge match is a fast path but is not required. A local gap in a route-shaped wall file is still a `barrier_missing` error, and a wall file with no usable records is an error. When more than a quarter of the section sides have no wall in the corridor, the wall file belongs to another geometry: the validator reports one `barrier_coverage` warning and the package keeps its own walls, because the engine rebuilds its cache from the track mesh. The start grid keeps the game's 0.5 m placement lift, and the validator compares each slot with the road surface under it, so a banked or graded start passes while a slot over grass or a hole still fails as `grid_off_road`.

The report has this shape. `publishable` is `false` whenever `error_count` is non-zero.

```json
{
  "publishable": false,
  "error_count": 1,
  "warning_count": 0,
  "diagnostics": [
    {
      "severity": "error",
      "code": "route_coverage_gap",
      "message": "Road section 42 has 8 dense sample(s) without drivable collision; first at 120.5 0.0 -80.2",
      "location": [120.5, 0.0, -80.2],
      "resource": "GameData/Track/<track-id>.crp",
      "sample_index": 42,
      "measured": 0.5,
      "expected": 0.5,
      "suggestion": "Extend the drivable surface or fix the route height",
      "count": 8
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `severity` | `error` blocks publication; `warning` is advisory and remains publishable. |
| `code` | Stable snake_case identifier for automated handling. Repeated findings use `<code>_summarized`. |
| `message` | Human-readable summary with the measured values. |
| `location` | Optional game-space XYZ in metres. |
| `resource` | Optional game-relative file such as `GameData/Track/<track-id>.crp`. |
| `object` | Optional mesh, article, asset, direction, or side name. |
| `record_id` | Optional catalogue record, scene, or string identifier. |
| `edge_id` | Optional EDG record number. |
| `sample_index` | Optional route section, grid slot, or line point index. |
| `measured`, `expected` | Optional values behind a limit or tolerance comparison. |
| `suggestion` | Optional correction hint. |
| `count` | Number of repeated findings represented by one entry. |

The validator samples the route every 0.75 m up to 24,000 samples, checks drivable collision at each sample, and reports coverage gaps, height jumps above 0.5 m, grades above 50%, folded sections, widths outside 8–24 m, and missing barrier records. It also checks the start grid for the requested racer count, both racing lines, start scenes, registration identity, locale strings, saved records, and CRP, FSH, EDG, SCN, and texture limits.

Visual coverage uses the placed GLB road meshes from the staged CRP. It is a static downward raycast, not an engine simulation: a sample passes when a visual triangle lies within 0.35 m of the route height, and samples more than 0.75 m from any triangle are reported as gaps. Possible overhangs or bridges up to 4 m away are warnings; larger offsets are errors. Intentional geometry outside that band needs an explicit inspection of the asset named in the report.

Through MCP, call `validate_track_package` with either a prepared `package` path or the active document's `document_id`, `expected_revision`, and `staging_directory`. Add `racer_count` to check a different start grid and `registration_targets` to check additional installations. The response contains `publishable`, `package`, the full `diagnostics` array, and the summary counts. Call `validate_registration_targets` with `track_id` and `registration_targets` to check installation and save compatibility without writing any file. `create_circuit` and `stage_track` run the same validation gate and include a `validation` summary in their result; on failure they return `validation_failed` with every diagnostic and the kept scratch package path.

Error codes include `missing_resource`, `invalid_crp`, `invalid_fsh`, `invalid_edg`, `invalid_scn`, `route_width`, `route_fold`, `route_coverage_gap`, `route_grade`, `barrier_missing`, `grid_off_road`, `grid_barrier_crossing`, `grid_overlap`, `line_missing`, `line_invalid`, `line_point_count`, `line_corridor`, `line_barrier`, `line_open`, `line_abrupt_direction`, `line_height`, `start_scene_mismatch`, `visual_road_missing`, `visual_gap`, `visual_height_offset`, `registration_duplicate_name`, `registration_duplicate_track_file`, `registration_duplicate_catalogue_id`, `registration_locale_entry`, `saved_records_mismatch`, `saved_records_count`, and the resource-limit codes. Warnings use `edg_collapsed`, `edg_filtered`, and `visual_overhang`.

## Edit and stage track collision edges

Open **Edges** in the Scene panel to turn on the collision overlay. Select a line in the viewport or an indexed record in the list. The inspector shows the ordered game-space XYZ endpoints and effective wall material. Endpoint 1 is teal and endpoint 2 is amber. Double-click a record or use **Focus** to center it. Switch to **Objects** or **Cameras** to hide the overlay.

Enter an ID to locate a specific record, including a duplicate. Use **Diagnostics only** to find records that the loader collapses or filters. Collapsed records appear at their effective coordinates. Select filtered records from the list. A track without an EDG displays an unavailable message in the **Edges** tab.

Change endpoint coordinates or choose a wall material, then click **Apply edge**. Each effective application is one Undo step. Coordinate changes must be finite, have a nondegenerate XZ direction, and span at most 100 units on each of X and Z. Choose **Keep** in the material menu to preserve the current material byte, including legacy values that fall back to rock.

Choose **Stage track…** and select a folder outside the active installation. The snapshot directory contains the EDG alongside the CRP, FSH, and any available forward SCN under their original game-relative paths. Copy the staged `GameData` files over an isolated full installation, open that installation in the editor, and confirm the edited record. **Save changes** leaves the EDG untouched. Switching tracks requires confirmation whenever the current edge data differs from the loaded file, even after staging.

### Edit and probe gameplay through MCP

- `get_surface_map` returns section and source article/primitive IDs with their surface types. `assign_surfaces` accepts `sections` using the route range format and `primitives` containing `article_id`, `primitive_id`, and `surface_type`. On installed tracks use primitive IDs. Each valid change has one Undo step.
- `set_circuit_start` accepts `position`, `direction`, or both on a generated circuit. `set_racing_line` takes `direction` and optional `points` in route slice order. Omitting the points restores the derived line. Bad positions or points include `position` or `point_index` in the error.
- Supply the current `document_id` and `expected_revision` on each edit and use **Stage track…** or `stage_track` to export the edited gameplay. A stale revision returns `conflict`.

#### Add, delete, or replace collision edges

Call `list_collision_edges` with `{}` to read `document_id`, `revision`, and the ordered EDG `edges`. IDs are dense, zero-based indices scoped to that document and revision. Deleting records compacts the survivors in order, so a number can identify a different edge after deletion. The selection follows a surviving selected edge to its compacted ID. Deleting the selected edge clears the selection; it never retargets to another edge. Always discard the old IDs and call `list_collision_edges` again after deletion. Identify the intended edge in the fresh list and use its `id` with the list's `document_id` and `revision` (as `expected_revision`). Updating the revision while reusing a cached ID can edit the wrong edge.

| Tool | Argument in addition to `document_id` and `expected_revision` |
| --- | --- |
| `create_collision_edges` | `edges`: records with `endpoints` (two ordered game-space XYZ points) and `material` |
| `delete_collision_edges` | `ids`: unique IDs from the current revision; at least one usable wall must remain |
| `replace_collision_edges` | `replacements`: records with `id` and optional `endpoints` and `material` |

Creation appends to an existing EDG in input order. Use finite endpoints with a nondegenerate XZ direction and an extent of at most 100 units on each of X and Z. Supported materials are `16` (Metal), `32` (Wood), `48` (Snow), `64` (Ice), `80` (Earth), and `96` (Rock). The topology tools accept nonempty arrays of up to 65,535 entries, and creation cannot raise the EDG above 65,535 records. Each standalone create, delete, or replace call that changes the document is one Undo step. The result's `count` is the number of records after the edit. For create, `affected_ids` lists the new IDs at the returned revision; for delete, it lists the removed IDs in the **pre-delete** numbering.

An invalid record rejects the entire edit. On a document with EDG data, an empty `edges` or `ids` array returns `invalid_edge` with `edge_id: 0` as a placeholder because there is no offending record. A document without EDG data returns `invalid_gameplay_edit`.

The following Streamable HTTP example assumes a starting revision of `0` and uses a synthetic EDG with three walls at X = 0, 1, and 2. Each request block is the `arguments` object for the named `tools/call`; responses show `result.structuredContent`. When adapting the example, use the initial list's `document_id` and `revision` for the first edit. Use the actual revision returned by each edit as `expected_revision` for the next edit, and refresh the list after deletion to get the IDs at that revision. Choose coordinates and IDs that match your document's walls.

1. Append two walls with `create_collision_edges`:

   ```json
   {
     "document_id": "<document-id>",
     "expected_revision": 0,
     "edges": [
       {"endpoints": [[10, 0, 0], [10, 0, 5]], "material": 32},
       {"endpoints": [[11, 0, 0], [11, 0, 5]], "material": 48}
     ]
   }
   ```

   ```json
   {"revision": 1, "changed": true, "affected_ids": [3, 4], "count": 5}
   ```

2. At revision 1, `list_collision_edges` with `{}` shows the original wall at X = 0 as ID `0` and the new wall at X = 11 as ID `4`. Remove both with `delete_collision_edges`:

   ```json
   {"document_id": "<document-id>", "expected_revision": 1, "ids": [0, 4]}
   ```

   ```json
   {"revision": 2, "changed": true, "affected_ids": [0, 4], "count": 3}
   ```

3. Call `list_collision_edges` again with `{}`. The wall at X = 10 was ID `3` and is now ID `2`. This response excerpt shows the fields used to identify the survivors:

   ```json
   {
     "document_id": "<document-id>",
     "revision": 2,
     "edges": [
       {"id": 0, "endpoints": [[1, 0, 0], [1, 0, 5]], "material": 32},
       {"id": 1, "endpoints": [[2, 0, 0], [2, 0, 5]], "material": 48},
       {"id": 2, "endpoints": [[10, 0, 0], [10, 0, 5]], "material": 32}
     ]
   }
   ```

4. Call `probe_collision` with `{"position": [10, 0, 2.5]}`. At the same `document_id` and `revision`, a probe's `edge.edge_id` matches the list's `id`, and the material agrees. Compare the document ID and revision on both reads before matching an edge. A filtered record can appear in the list without being available to the probe. The response excerpt for the nearest wall is:

   ```json
   {
     "document_id": "<document-id>",
     "revision": 2,
     "probes": [{"edge": {"edge_id": 2, "material": 32}}]
   }
   ```

5. To remove the wall at X = 2, use ID `1` and revision `2` from the fresh list. Its old ID `2` now refers to the wall at X = 10.

   ```json
   {"document_id": "<document-id>", "expected_revision": 2, "ids": [1]}
   ```

   ```json
   {"revision": 3, "changed": true, "affected_ids": [1], "count": 2}
   ```

#### Read a racing line

Call `get_racing_line` with the current `document_id`, `expected_revision`, and `direction` (`forward` or `backward`). It is read-only: it preserves selection, revision, history, and dirty state. Coordinates are game-space metres with Y up.

`source` is `authored` when a generated route stores an explicit line for the requested direction, `generated` when the editor derives it from the route, and `native` for an installed or stock `.lsp`. A generated route with only a forward line reports the backward line as `generated`; it reuses the forward line instead of reversing it.

Generated reads return XYZ `points` in original route order, one per route slice, with `dimensions: "xyz"`, `heights: "available"`, and `index_convention: "route_slice"`. The package writes both LSP files starting at `start_slice`, so `crp_indices` is parallel to `points` and `crp_indices[i]` is `(i + point_count - start_slice) % point_count`. Pass `points` unchanged to `set_racing_line`; it expects the same original route order. Do not reorder points by `crp_indices`.

Native reads return the requested `.lsp` in its stored CRP point order with XZ `points`, `dimensions: "xz"`, `heights: "unavailable"`, `index_convention: "crp_point"`, and the relative `resource` path. The tool does not invent heights, rotate the array to a start, or reverse it. `direction` selects which file is read, and the backward array stays in its stored order.

For example, a generated test oval (120 by 80 metres, 14 m wide, 106 slices, start at original route slice 37, no explicit lines) answers a forward read like this. Only the first two `points` and `crp_indices` entries are shown; the response has 106 parallel entries. Coordinates are rounded to three decimals; the tool emits `f32` values.

```json
{
  "document_id": "<document-id>",
  "expected_revision": 0,
  "direction": "forward"
}
```

```json
{
  "document_id": "<document-id>",
  "track_id": "test_oval",
  "revision": 0,
  "direction": "forward",
  "point_count": 106,
  "points": [
    [120.0, 0.0, 0.0],
    [119.625, 0.0, 5.971]
  ],
  "source": "generated",
  "dimensions": "xyz",
  "heights": "available",
  "index_convention": "route_slice",
  "start_slice": 37,
  "crp_indices": [69, 70]
}
```

`crp_indices` maps route slice 37 to staged point 0 and route slice 0 to staged point 69. Staging uses the staged order, but reads and edits address the original route order.

A failed read changes no editor state and can be retried after the cause is corrected. A `conflict` means the document or revision changed; read `get_editor_context` again and retry with the current values instead of reusing the stale revision. If a timeout leaves the outcome unknown, reading again is safe because the operation is read-only. Failures are structured errors with `code` and `message`, plus `point_index`, `section`, or `position` where applicable:

| `code` | Cause | Retry |
| --- | --- | --- |
| `no_document` | No track is open. | Open a track, then retry. |
| `conflict` | `document_id` or `expected_revision` is stale. | Refresh `get_editor_context`, then retry with the current values. |
| `invalid_direction` | `direction` is not `forward` or `backward`. | Correct the argument, then retry. |
| `line_missing` | The requested LSP is not declared by the active track source or cannot be read. | Fix the resource or source, then retry. |
| `line_header` | The LSP header is not 1. | Replace the invalid resource, then retry. |
| `line_malformed` | The LSP length or body is truncated, unaligned, or inconsistent with its metadata. | Replace the invalid resource, then retry. |
| `line_point_count` | The line is empty or its count differs from the route or native slice count. | Fix the resource or route; `point_index` is the first unexpected index. |
| `line_non_finite` | A point is NaN or infinite. | Fix the resource; `point_index` identifies the point. |
| `invalid_racing_line`, `invalid_surface`, `invalid_barrier`, `off_road_start` | The generated route's stored gameplay fails generation. | Fix the edit identified by `point_index`, `section`, or `position`, then retry. |
| `cannot_read_racing_line` | An unexpected route or resource failure occurred. | Read the message, correct the cause, then retry. |

`probe_collision` reads the active CRP and EDG state. It takes a game-space XYZ `position`, optional XYZ `velocity` in metres per second, and optional `car_box`. The box uses `half_extents` for half-width, half-height, and half-length in metres, with optional `yaw_degrees` around Y. For example, use this tool argument object near the test oval's first turn.

```json
{
  "position": [125.5, 0.5, 0],
  "velocity": [8, 0, 12],
  "car_box": { "half_extents": [1, 0.5, 2], "yaw_degrees": 10 }
}
```

The result contains `document_id`, `revision`, and a `probes` array with one point or eight corner results. Each entry includes `reason`, `contact`, `on_road_suppressed`, and the tested `segment`. The `patch` under the point and the `start_patch` used for a sweep give flags, height, surface type, and source IDs when available. An `edge` gives the record ID, material, and projected contact point. On a crossing, `push_target`, `push_target_patch`, `push`, and `normal_speed` describe the response. A static point query includes the nearest EDG edge.

The pinned OpenUnleashed wall rules report `wall_contact`, `on_road_suppression`, `missing_start_patch`, `push_target_off_road`, or `no_contact`. The probe covers patch and EDG geometry for one evaluation. Vehicle dynamics, scene props, damage, and full-lap behavior are checked in the game. The probe preserves the document revision and history.

## Verify a collision edge in OpenUnleashed

Use a full isolated game-data copy and separate saves as in the [scene verification procedure](#verify-a-scene-in-openunleashed). Choose a replay that contacts the selected edge in the baseline. A useful test edge lies at a drivable boundary, where the car can cross it into an area without a drivable patch.

1. Record the source and isolated EDG hashes with `Get-FileHash`. Keep a baseline copy of the isolated EDG. Set `RUST_LOG=info` for the `walls` counts in the autotest log and `NFS_PA_TRACE` to the path for the per-tick vehicle CSV. Run the replay and capture both around the selected edge.
2. Change the endpoints, stage the track, and copy only the staged EDG over its game-relative path in the isolated copy. Rerun the same replay with the same executable, start state, duration, and settings. Compare contact timing and the vehicle trace with the baseline.
3. Restore the isolated baseline EDG and rerun the replay. Verify that contacts and the trace return to baseline behavior and that the source hashes are unchanged.


### Opening flythrough

In **Scene → Cameras → Opening flythrough**, create an opening shot on a track
that has none, or pick an existing shot and edit its individual position and
orientation keys. The top-down preview is in car-local space: green is the car
and red is the selected key. Use **Apply shot edits** to commit the changes;
normal undo and redo work. Choose **Stage track** or export a Track Loader
package to write the shot. Saving over the installed track is intentionally not
supported for these edits.

When the engine activates the opening camera, it plays one shot and rotates through the track's
available shots. Position is an offset in the starting car's axes; orientation
uses the native XYZW quaternion. Playback advances at 28 keys per second and
does not use replay cameras or grid placement edits. The path preview is a
diagram, not a reconstruction of the live camera view. Use a fresh live race to
check the exact result; ordinary replay cameras do not reproduce the intro. An editor-authored opening shot was verified in a live custom Nord Eifel race on the original PC executable.

MCP: call `get_editor_context` for the active document ID and revision, then
`inspect_intro_camera` for clip slots and durations. Pass `slot` to read keys
(in pages of 128, continuing from `next_key` via `first_key`).
`set_intro_camera` requires `document_id`, `expected_revision`, `slot` and an
`edit` object. Supported edits:

- `{"kind":"preset"}` creates the same 4.25-second shot as the UI.
- `two_poses` builds a shot from `name`, `duration_seconds` and two poses,
  `start` and `end`, each with `position` (car-local XYZ metres) and `rotation`
  (XYZW unit quaternion; camera forward is local −Y, up is local +Z).
- `patch_keys` changes the supplied `keys` (each with `index` and `pose`), and
  may set a new `name`. It preserves the other keys and their native metadata.
- `{"kind":"reset"}` removes a newly authored shot or restores the original
  data of an edited stock slot. It does not delete stock slots.

MCP changes use the same undo history and export flow as the scene editor.
No files are updated by the camera tools themselves.


### Native knockable props

In **Scene → Objects → Add knockable**, choose the verified stock traffic cone
and enter game-space coordinates in metres (Y up). The stock shape and texture
are read from the selected game installation; they are not shipped with the
editor. Move, rotate, delete and undo using the normal object controls. Use
**Stage track** or export a Track Loader package to write the change.

MCP: call `list_knockable_props`, then `place_knockable_prop` with
`document_id`, `expected_revision`, `asset_tag`, `position` and
`rotation_degrees`. The placement's object ID also works with `move_object`,
`rotate_object` and `delete_object`. This authoring tool only supports the
verified stock `CONE` template so far; it does not turn arbitrary imported
meshes into knockable props. Remove or hide any overlapping static model
separately. The game has 125 shared knockable slots, including mission props;
cones added near the limit may compete with other stock dynamic props.

## Verify a scene in OpenUnleashed

Use a separate copy of the game data and a replay for the edited track that activates the edited camera. Point OpenUnleashed at that copy and isolate its saves. Keep the game data, replay, and rendered frames outside version control.

```powershell
$env:NFS5_GAME_PATH = "<isolated-game-data>"
$env:NFS5_SAVE_DIR = "<temporary-saves>"
$env:NFS_VIEW = "12"
& "<OpenUnleashed.exe>" --replay "<track-replay.prpl>" --autotest 8 --screenshot "<baseline.png>"
```

1. Record the baseline scene's hash with `Get-FileHash` and save a copy of the scene. Render the baseline at a time when the edited camera is active. Adjust the `--autotest` duration for your replay if necessary.
2. Open the track from the isolated copy in the editor, edit the camera, and click **Save changes**. Render `<candidate.png>` using the same replay, duration, and camera mode. Check that the framing reflects the edit.
3. Restore the baseline scene and verify its original hash. Render once more and compare that frame with the baseline.

## Dependencies and distribution

The editor uses the Open-Unleashed Rust asset loader and scene parser pinned in `Cargo.toml`. Its OpenGL viewport uses the decoded track meshes and textures alongside the camera inspector and MCP controls.

The editor is available under GPL-3.0-or-later. Distribute compiled builds with the corresponding source under that license. Game assets come from a user's own installation. See the [license](LICENSE) and [Open-Unleashed source](https://github.com/Second-Boot/Open-Unleashed).
