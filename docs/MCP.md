# MCP tool reference

This reference covers the local loopback MCP server and its editor tools. See [README](../README.md) for setup and the desktop workflow, [EDITING.md](EDITING.md) for detailed desktop editing, and [CIRCUITS.md](CIRCUITS.md) for circuit creation, package export, validation, and staged installation.

## Contents

- [Connect an MCP client](#connect-an-mcp-client)
  - [Edit contract](#edit-contract)
  - [Edit the sky and weather](#edit-the-sky-and-weather)
  - [Switch the active track](#switch-the-active-track)
  - [Scale, duplicate, and snap objects](#scale-duplicate-and-snap-objects)
  - [Batch several edits atomically](#batch-several-edits-atomically)
  - [Read track geometry](#read-track-geometry)
  - [Edit a placed visual mesh](#edit-a-placed-visual-mesh)
  - [Assign a local texture and edit UV corners](#assign-a-local-texture-and-edit-uv-corners)
  - [Reshape visual terrain](#reshape-visual-terrain)
  - [Capture the viewport](#capture-the-viewport)
  - [Preview an asset](#preview-an-asset)
  - [Import large GLB models](#import-large-glb-models)
- [Inspect, import or clear a sky](#inspect-import-or-clear-a-sky)
- [Create a sky without a donor](#create-a-sky-without-a-donor)
- [Edit and probe gameplay through MCP](#edit-and-probe-gameplay-through-mcp)
  - [Refine native road collision](#refine-native-road-collision)
  - [Save the existing track in the game](#save-the-existing-track-in-the-game)
  - [Add, delete, or replace collision edges](#add-delete-or-replace-collision-edges)
  - [Read a racing line](#read-a-racing-line)

## Connect an MCP client

Open **MCP: Off** in the status bar and choose **Enable server**. The editor binds a loopback port, remembers it in its local settings, and reuses it the next time you enable the server or restart the editor. Use **MCP: On** to copy the endpoint or disable the server.

The first time you enable the server, the editor selects an available port automatically. To choose another port, disable the server, enter the port, and press Enter or leave the field; the value is saved and used when you enable the server again. If the saved port is unavailable, the editor reports an error and keeps it instead of choosing a different one. On Windows, the setting is stored in `%APPDATA%\NFSPUTrackEditor\settings.json`.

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

No credential is required. The endpoint accepts connections only from loopback, and browser-origin requests are rejected.

### Edit contract

Document-changing tools require the current `document_id` and `expected_revision` from a read such as `get_editor_context` or `list_objects`. A stale target, another open document or a missing document returns `conflict` without changing the revision, history, selection, pending editor input or dirty state.

Every successful edit creates exactly one entry in the same Undo and Redo history as the toolbar, increments the revision once and clears Redo. Read-only inspection and probe tools leave the revision and history unchanged. MCP edits change the in-memory document only; use the desktop **Save changes**, explicit MCP `save_installed_track` for the existing game-installed custom package, or an export/staging tool to write files. `get_editor_context` reports `can_undo` and `can_redo`; both are false when no track is open.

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

For a reproducible check, set `TRACK_EDITOR_ENVIRONMENT_FIXTURE` to an isolated Coastal installation and `TRACK_EDITOR_ENVIRONMENT_STAGE` to a separate existing directory. Run `cargo test --locked environment_coastal_replay_snapshots -- --ignored --nocapture`. Compare each printed snapshot with the baseline using the [same replay, camera and duration](VERIFICATION.md#verify-a-scene-in-openunleashed). Replace only the isolated copy's Coastal Sky binary between runs and restore the baseline afterward. Use `NFS_VIEW=2` to compare car lighting, both fog passes and precipitation at matching slices. For the background colour comparison, set `NFS_SKY_LEVEL=0` for both runs to expose the clear colour behind Coastal's textured sky.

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

## Inspect, import or clear a sky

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

## Create a sky without a donor

Call `create_sky` with the current `document_id` and `expected_revision` for the default procedural sky. Optional `zenith` and `horizon` are integer RGB triples (0–255). You can also supply `horizon_png_path`: an absolute path on the editor machine to a 256×256 8-bit RGB/RGBA PNG up to 1 MiB. This is a native 4×2 **tile atlas** covering 180° twice, not a 360° panorama or cubemap. Invalid input fails without silently switching to generated art.

The resulting sky is dry and static, with identical visual weather regions and a gradient dome at Medium and High detail. Low/off has no dome. It does not change `.env` or gameplay weather. The same inspection, undo/redo and staging rules apply as for `set_sky`. See [Creating a native sky](../SKY_BUILDER.md) for examples, exact tile order and limitations.

## Edit and probe gameplay through MCP

- `get_surface_map` returns section and source article/primitive IDs with their surface types. `assign_surfaces` accepts `sections` using the route range format and `primitives` containing `article_id`, `primitive_id`, and `surface_type`. On installed tracks use primitive IDs. Each valid change has one Undo step.
- `set_circuit_start` accepts `position`, `direction`, or both on a generated circuit. `set_racing_line` takes `direction` and optional `points` in route slice order. Omitting the points restores the derived line. Bad positions or points include `position` or `point_index` in the error.
- Supply the current `document_id` and `expected_revision` on each edit and use **Stage track…** or `stage_track` to export the edited gameplay. A stale revision returns `conflict`.

### Add, delete, or replace collision edges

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

### Read a racing line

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

### Refine native road collision

Use `probe_collision` to identify a collision-only native Road article and primitive. Read `get_editor_context` and inspect the target via `edit_native_road_collision`:

```json
{"document_id":"<current>","expected_revision":12,"mode":"inspect","article_id":3,"primitive_id":6}
```

The response contains the original/effective grid, flags and material. World coordinates are XYZ in metres, **Y up**. `along` runs from the first cross-section to the last; `across` runs between the two edge vertices of each row. Do not infer this ordering from compass direction. Grid vertices and requested heights are stored row-major, across changing fastest. Compare against visible asphalt from `get_track_geometry` and nearby probes. Inspect neighbouring pieces too: stacked roads, curbs or barriers can have very different heights at the same XZ. The tool does not guess which visual layer is asphalt.

For example, given an inspected flat quad at Y=10, subdivide into 2×2 cells and raise only the centre by 0.15 m. Replace example IDs, revision and **all** heights with inspected values:

```json
{"document_id":"<current>","expected_revision":12,"mode":"preview","grids":[{"article_id":3,"primitive_id":6,"along":[0,0.5,1],"across":[0,0.5,1],"heights":[10,10,10,10,10.15,10,10,10,10]}]}
```

Repeat the *same* request with `mode:"apply"` at that revision. One batch is one undoable in-memory edit. No file is written. Probe again after applying. X/Z comes from bilinear interpolation of the native anchors; triangle winding, primitive identity and material remain unchanged. Keep all four source corner heights exactly and preserve outside-edge profiles within 1 mm. Include both adjacent primitives with identical edge profiles in the same edited set when changing a shared edge. A seam also shared by an unedited third Road is rejected. Limits: 128 unique primitives/request, 512 active targets, 2–17 increasing fractions per axis with endpoints 0 and 1, at most 16 cells (96 triangle corners) per primitive, ±5 m from the bilinear source ribbon. Supported: untransformed Road world article with a hidden LOD0 type-3 quad or this tool's canonical refined grid, matching position/UV indices and uniform per-corner diffuse. Visible geometry, arbitrary imported triangle networks and generated route documents are not native grid targets. Use their respective editing tools; unsupported layouts fail without changing the document.

### Save the existing track in the game

**`save_installed_track` overwrites the currently open, already installed `CustomTracks` package in the selected game installation**. It does not create, install, export or stage a track. It takes no destination path. Inspect `get_editor_context.in_place_save.target_directory` and `track_id` before calling it. Use a staged export instead if the original should remain unmodified.

1. Preview: `{"document_id":"<current>","expected_revision":13,"confirm_overwrite":false}`. Check the absolute `installation`, `target_directory`, `track_id` and `would_write`. Empty means nothing needs saving.
2. Commit intentionally: send the same request with `confirm_overwrite:true`. Read `saved_files`, `dirty` and `committed`. A successful save updates baselines, not the content revision; undo/redo still work. Save again to persist an undo.
3. Reopen or use the game's next track load to pick up saved files. A save is not a hot reload.

Supports the desktop in-place save set (e.g. supported camera/scene/texture edits), plus native Road collision. Operations that require staging, including EDG, regenerated routes, surface overrides, private mesh edits, sky/intro/knockable or environment changes, are not partially written by this tool. Stock tracks, manifest remapping, changed external inputs and pending recovery journals are refused. Reopen to recover/reconcile instead of retrying against stale identity. For isolated collision-only changes, each previously authentic diffuse/sampler marker is rebound to the new CRP SHA-256 in the same save transaction. Missing or invalid markers are not enabled. The loader's strict checks remain in force.
