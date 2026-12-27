# Editor guide

Detailed desktop editing workflows. See [README](../README.md) for setup, [MCP.md](MCP.md) for the MCP tool reference, and [CIRCUITS.md](CIRCUITS.md) for playable circuits.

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

The inspector shows the current dimensions, and the replacement appears on every surface that uses the entry. **Undo** and **Redo** work for replacements made in the editor or through MCP. To retarget one placement or one triangle instead of every user of an entry, use the local `assign_texture` and `edit_uv` tools described under [Assign a local texture and edit UV corners](MCP.md#assign-a-local-texture-and-edit-uv-corners).

Choose **Save changes** to write the edited FSH to `GameData/Track` in the installation from which you opened the track. If any changed resource changed on disk since it was opened or last saved, the editor reports the conflict, writes nothing, and keeps the edit in memory. To restore a previous texture on disk, use **Undo** and then **Save changes**.

Choose **Export textures…** to create a separate snapshot outside the source installation. Each export includes the current FSH at its original relative path and the same dimensions and pixels as **Save changes**. You can save a staged edit in place or export an edit after saving it.

## Edit and stage track collision edges

Open **Edges** in the Scene panel to turn on the collision overlay. Select a line in the viewport or an indexed record in the list. The inspector shows the ordered game-space XYZ endpoints and effective wall material. Endpoint 1 is teal and endpoint 2 is amber. Double-click a record or use **Focus** to center it. Switch to **Objects** or **Cameras** to hide the overlay.

Enter an ID to locate a specific record, including a duplicate. Use **Diagnostics only** to find records that the loader collapses or filters. Collapsed records appear at their effective coordinates. Select filtered records from the list. A track without an EDG displays an unavailable message in the **Edges** tab.

Change endpoint coordinates or choose a wall material, then click **Apply edge**. Each effective application is one Undo step. Coordinate changes must be finite, have a nondegenerate XZ direction, and span at most 100 units on each of X and Z. Choose **Keep** in the material menu to preserve the current material byte, including legacy values that fall back to rock.

Choose **Stage track…** and select a folder outside the active installation. The snapshot directory contains the EDG alongside the CRP, FSH, and any available forward SCN under their original game-relative paths. Copy the staged `GameData` files over an isolated full installation, open that installation in the editor, and confirm the edited record. **Save changes** leaves the EDG untouched. Switching tracks requires confirmation whenever the current edge data differs from the loaded file, even after staging.

## Opening flythrough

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

## Native knockable props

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
