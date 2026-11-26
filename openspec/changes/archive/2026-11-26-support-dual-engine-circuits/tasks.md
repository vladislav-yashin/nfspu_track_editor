# Tasks

## 1. Shared track resources

- [x] 1.1 Generate world-road collision with original-engine metadata and indexed faces. Verify the exported road covers start samples and preserves route width, banking, barriers, and both racing lines.
- [x] 1.2 Stage imported visual geometry as static track geometry. Verify article order, relative references, material bindings, draw limits, and visibility bounds. Round-trip positions, triangle winding, UVs, and material assignments.
- [x] 1.3 Export track-local FSH textures under the shared size and memory limits. Verify the archive reference, mip chains, pixel conversion, and diagnostics for resources that exceed the profile.

## 2. Registration and editor integration

- [x] 2.1 Derive registration from each selected installation. Cover catalogue and saved-record preservation, ID conflicts, list and selector names, and the NFS5 Enhanced locale override with fixtures.
- [x] 2.2 Connect shared export and registration to UI and MCP staging. Verify matching track payloads, revision checks, diagnostics, and transactional publication. Document the staging and isolated installation procedure with portable paths.

## 3. Cross-engine acceptance

- [x] 3.1 Stage a simple generated circuit and the textured Small Race Track fixture through the existing UI and MCP paths. Record resource hashes and verify that the same package runs in the original PC v3.5 game with NFS5 Enhanced and in OpenUnleashed.
- [x] 3.2 In both supported configurations, verify selection names, visible surfaces around the whole lap, rendering from multiple viewpoints without missing surfaces or stretched triangles, valid start positions, barrier contact, and a counted opponent lap in both directions. Record the configurations and results.
- [x] 3.3 Run the locked test suite and release build, and validate the OpenSpec change in strict mode before closing it.

## Verification results

- The desktop editor created the simple oval from its route JSON and staged it. It also imported the Small Race Track GLB at the route origin and staged the textured circuit. For each circuit, all 14 track resources matched the corresponding MCP export by SHA-256. The MCP packages included registration overlays for OpenUnleashed and NFS5 Enhanced.
- The OpenUnleashed isolated copy matched the staged track resource hashes. The simple oval and Small Race Track each started with three cars and both opponents completed a counted lap in each direction.
- On the original PC v3.5 game with NFS5 Enhanced, the user confirmed that Small Race Track works with the current export. All 14 installed track resources matched the staged SHA-256 hashes.
- In the isolated v3.5 copy with NFS5 Enhanced 1.3.0, the initial oval export crashed in the texture-binding call while drawing the first race frame. The updated export separates the generated road into collision and static display articles and writes an uncompressed track-local FSH archive. All 14 updated oval resources matched the staged package. OpenUnleashed counted both opponents' laps in both directions after the fix.
- The user confirmed successful starts, finishes and collision, full-lap rendering from multiple cameras, and counted opponent laps on Small Race Track and Ui Test Oval in both race directions in NFS5 Enhanced.
- OpenUnleashed displayed both circuit names in Quick Race and in the location selector. Captures from two chase views covered the starting areas in both directions. Two elevated views in the OpenUnleashed track viewer showed both complete circuits without breaks in the road outline.
- OpenUnleashed's vehicle collision routine applied an inward rebound at every exported wall segment in both vehicle orientations, covering 212 segments on the oval and 184 on Small Race Track. Scripted races also recorded player wall contact on Small Race Track. The scripted player stayed at the oval start while opponents completed their laps. A stock Alps control also showed very little acceleration with the direct-launch script. The oval's in-race camera captures cover the starting areas, and its full-circuit visual check uses the track viewer.
