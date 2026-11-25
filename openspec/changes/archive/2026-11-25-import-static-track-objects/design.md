# Design

## Context

The existing placement workflow adds SCN GEOM records for assets already in a track CRP. The CRP writer edits stored articles, the FSH writer replaces stored images, and the viewport builds its mesh buffers when the track opens. In-place saving publishes resources independently. A new asset introduces references across all three resources.

## Goals / Non-Goals

The first release covers reusable decorative props in the forward scene. The import profile defers physics authoring, animation, authored LOD chains, PBR conversion, alpha modes other than opaque, and additional source formats. The compatibility check includes a separate alpha cutout experiment to inform future support.

## Decisions

### Prove the game-side resource layout first

Use a locally available Alps replay and isolated game data. The Alps library article `CONE` provides a known single-LOD structure and an opaque material for the first fixture. Append an asymmetric mesh with a new library tag, an identity `tr`, calculated bounds, an indexed triangle list, and two GEOM placements. Add a second fixture with a new material and an asymmetric four-color FSH image. Compare matched baseline and candidate frames and check the staged resources with the pinned loader.

Verify the library flag, LOD ranges, relative offsets, and render state against the actual game load. In OpenUnleashed a missing model tag can resolve to the first library article. Physics has a separate fallback to the first animation definition, which is `ENDW` with `kBox` in the examined Alps data. Verify the `Base & 0x40` collision exclusion against a valid collision control. Keep `animdefs.txt` outside the export. If a compatibility check fails, resolve or revise the design before exposing import.

The Alps probe appended one single-LOD `CONE`-derived article with identity `tr`, an asymmetric indexed mesh, and two GEOM placements. The pinned loader resolved both placements to the appended tag and preserved all 1,752 original article indices and all 204 original material indices and payloads. The opaque material resolved the appended ARGB8888 texture by its four-character FSH name. Its red and green top quadrants and blue and yellow bottom quadrants appeared in the matched replay frame. The loader decoded five mip levels from 16 × 16 down to 1 × 1 and preserved the existing FSH payload and directory aliases.

At matching placements the original `animdefs.txt` produced a colliding control with `Base & 0x40` clear. The full replay vehicle trace with the flag set matched the unmodified baseline byte for byte. A separate experiment with zero alpha in two texture quadrants showed the background through those quadrants using the tested Alps `Opaque` material. The first import profile continues to accept opaque glTF materials only.

### Normalize one GLB into one game asset

Select the default scene or the sole scene and bake static mesh-node transforms into one asset with a pivot at the scene origin. Convert coordinates, scale, normals, UVs, and winding in one shared path. Verify the conversion with an asymmetric marked fixture, including a mirrored node. Use indexed triangle lists partitioned by material and by CRP index, stream-window, and primitive limits. Preserve the original order and identity of existing articles and materials when rebuilding tables.

Validate input bytes, decoded geometry, image dimensions, aggregate decoded bytes, and game format field limits before committing. The GLB payload carries its own buffers and images. Reject external resource references and unsupported required features. Report optional material channels omitted during conversion. Use an explicit supported set for sampler addressing and reject unsupported required material behavior.

### Use track-native material and texture bindings

Map opaque base color and its factor to the verified track material profile. Decode PNG or JPEG to a common pixel representation, encode new entries as ARGB8888, and generate a bounded mip chain. Use one new FSH entry per converted image within an asset. Allocate names against the full FSH directory, including unused entries. Use an existing compatible texture only when the user or client supplies an explicit binding. Preserve unmodified payloads, directory aliases, references, and other resources.

### Share preparation and commit

Use the same importer for the UI preview and both MCP tools. Inspection prepares a conversion summary and has no document side effects. A commit validates the document and revision again after preparation and before allocating names, inserting resources, and creating one history entry. Keep imported geometry and images in document state so Undo and Redo are independent of the input file. On the UI thread, refresh library meshes, picking, and texture thumbnails when the active import state changes. Track the asset independently of its placements so deleting one placement leaves the model reusable.

### Publish complete staged resources

Prepare and cross-validate the CRP, FSH, and SCN together before publication. Write them at their game-relative paths in a temporary sibling directory and publish the completed directory under a fresh name. Reopen a full isolated game-data copy with the staged files overlaid. Older snapshots remain usable. In-place saving and standalone texture export must avoid emitting import-dependent changes. Existing in-place saving can still save independent edits by serializing the document state without the staged import data and tracking that state independently.

## Risks / Trade-offs

- Table growth can invalidate offsets or old indices. Verify original indices, material bindings, FSH aliases, and unrelated SCN bytes after serializing.
- A valid parse can still yield a fallback model, flipped faces, or unexpected physical behavior. Use a matched replay and a deliberately identifiable mesh and texture.
- MCP transfer increases payload size through Base64. Bound the transport body and decoded input before expensive work, then enforce separate aggregate geometry and pixel budgets.
- Atomic staging gives the editor a complete snapshot. Installing that snapshot for verification uses an isolated copy of game data.

## Integration verification

The Windows editor and MCP imported the same asymmetric GLB with an embedded four-color PNG and a solid-color second material. Their staged CRP and FSH files matched byte for byte. The pinned loader reopened both staged copies and resolved the appended asset, its two material groups, both texture names, five image mip levels, and each submitted SCN placement.

The staged MCP candidate rendered the four-color surface and the solid-color triangle in the matched Alps replay. The replay vehicle trace matched the original trace. Undo removed the staged resources and placement from a new snapshot, and Redo reproduced the earlier snapshot. The source resource hashes matched after verification.
