# Circuits and track packages

Guides for creating, updating, validating, and exporting playable circuits and Track Loader packages. For the MCP editor tool reference, see [MCP.md](MCP.md).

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

If you previously installed Track Loader under a different filename, move that ASI out of the game folder first. The editor recognizes only `nfs5_track_loader.asi`. Keeping both plugins can cause the game to load Track Loader twice.

1. Install [NFS5 Enhanced](https://github.com/iArtorias/nfs5_enhanced#installation) in the game folder. If `nfs5_enhanced.asi` is missing next to `Porsche.exe`, the editor shows the expected location and links to the official releases.
2. Open that game folder in the editor and select a track with an opaque asphalt material, such as Alps. Choose **Track… → Create circuit from JSON…** and select the route.
3. The editor derives the road, barriers, start grid and racing lines and creates `CustomTracks/<track-id>/`. If Track Loader is absent, the editor installs its supplied `nfs5_track_loader.asi` next to `Porsche.exe`. An existing loader is used as installed. Compatible builds register the track as a circuit with lap settings. Older builds use their default race type.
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

The manifest uses custom track package schema 1 and package-relative file names. ZIP entries are stored without compression and carry a fixed timestamp, so exporting the same snapshot twice produces identical bytes. The archive root contains only `CustomTracks/`; the README lives inside the package directory so extracting the archive cannot overwrite a stock `readme.txt` on a case-insensitive file system. The archive does not include the loader. The README states that players need NFS5 Enhanced and a compatible `nfs5_track_loader.asi` build that supports schema 1 and serves the two racing-line resources, and gives the extraction steps. Extract the archive into the game root next to `Porsche.exe`; it only creates `CustomTracks/` and never edits stock `GameData`, `FEData`, locale or save files.

A track texture archive larger than 64 MiB is streamed into the ZIP through fixed-size buffers instead of being read into memory, and the packaged FSH keeps the staged bytes. The package README requires a loader build with single-archive HD texture support. When **Accelerated rendering** is disabled, the README also states that native texture compatibility of the large archive is the author's responsibility.

The export compares the track ID with the source installation catalogue and reports a warning when the catalogue already has that record. The warning does not block the archive: the source catalogue can contain rows that earlier staging appended for other custom circuits, and the editor cannot tell them from built-in ones. The loader remains the authority and rejects a package whose identity belongs to a built-in circuit.

An explicit track type is stored as the top-level schema 1 field `track_type` with the value `circuit` or `sprint`. This field requires a loader build with the `nfs5_track_loader` change `load-custom-track-type` or equivalent support. Older loaders can reject the field as unknown. The package README lists this requirement when the archive declares a track type.

The desktop always supplies its acceleration selection, so an export stores the top-level schema 1 Boolean `accelerate_rendering` as `true` or `false`. An MCP export that omits the argument leaves the field out, and the loader applies its enabled default. The field requires a loader build with package acceleration support from `nfs5_track_loader`'s `accelerate-custom-track-rendering` work or equivalent. Older loaders can reject the field as unknown, and the package README lists this requirement when the archive declares the field.

Through MCP, call `export_enhanced_package` with `document_id`, `expected_revision`, `staging_directory`, `name` and optional `version`, `author`, `track_type`, `accelerate_rendering` and `preserve_texture_addressing`. Omitting `track_type` omits the field from the manifest and the loader defaults to sprint. Omitting `accelerate_rendering` omits the field and the loader defaults to accelerated rendering. The response returns `archive`, `track_id`, `package_path`, `manifest`, the external `loader_required` file name, and the validation summary. Invalid metadata or a failed resource check returns an error and writes no archive.

**Preserve texture addressing** is unchecked by default. To prevent an opposite texture edge from bleeding into a clamped surface on a compatible accelerated Track Loader, check it or pass `"preserve_texture_addressing": true` through MCP. The material's GLB wrapS/T settings are already stored at CRP `mt` offsets 68 and 72 (little-endian u32: 0 clamp to edge, 1 repeat). This option does not change the CRP, textures, acceleration preference or schema 1 manifest.

Keep the marker next to the geometry when installing. For `resources.geometry` equal to `road.crp`, the ZIP and package directory use `road.crp.samplers`: exactly 85 ASCII bytes, `NFS5-CRP-SAMPLERS-1 ` (including one trailing space), the lowercase hexadecimal SHA-256 of the final CRP, and a single LF with no BOM. Re-enable the option on each export to regenerate the marker after edits. Omission or false produces the legacy package with no marker. Use a fresh directory when replacing a marked package with an unmarked one: extracting a ZIP over an older copy cannot remove its sidecars. Older loaders can still repeat both axes.

Sky selection and creation tools are documented in [MCP.md](MCP.md#inspect-import-or-clear-a-sky).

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

Create two separate local directories outside game installations. Keep the staging root private to the editor. Close the editor and add this property to `NFSPUTrackEditor/settings.json` under `%APPDATA%` on Windows or the user configuration directory on Linux. Keep any existing port preference.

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
