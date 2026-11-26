## 1. Generation

- [x] 1.1 Validate circuit manifests, identifiers, paths and route geometry.
- [x] 1.2 Write road CRP, race slices, collision barriers, camera and AI files into a staged package and validate the result.

## 2. Editor integration

- [x] 2.1 Add circuit generation to the Track menu.
- [x] 2.2 Add generation, opening and revision-checked staging to MCP.
- [x] 2.3 Preserve generated gameplay resources when staging scene edits.
- [x] 2.4 Stage a complete imported visual road over generated collision and verify rendering, collision and AI.

## 3. Verification

- [x] 3.1 Verify invalid inputs and package round trips, then run the locked test suite and release build.
- [x] 3.2 Verify UI and MCP generation and launch a staged circuit with opponents in an isolated OpenUnleashed installation. Observe a full opponent lap and barrier contact.
- [x] 3.3 Import a complete standalone textured circuit through MCP and verify it in OpenUnleashed.
- [x] 3.4 Preserve measured road width, banking and barrier placement from paired model edges.

The oval fixture passed both race directions with two opponents and recorded barrier contacts. The MCP verification used the existing model import and camera tools before staging. A matched replay changed framing for the staged camera and reproduced the original frame after restoring the source camera file.

The full-road GLB fixture displayed its imported surface in OpenUnleashed. The generated collision mesh and 212 barriers were retained. Both opponents completed a lap in each direction.

The standalone acceptance asset was Small Race Track by Lucian Pavel. Its FBX geometry and both base-color textures were converted to GLB, imported and staged through the MCP HTTP endpoint. Paired cross sections from the road mesh preserved varying width and banking across a circuit of about 553 metres. OpenUnleashed loaded 184 barriers, reported contact in both directions, and logged a complete lap for both opponents in each direction. [Original CC0 model and textures](https://opengameart.org/content/small-race-track)
