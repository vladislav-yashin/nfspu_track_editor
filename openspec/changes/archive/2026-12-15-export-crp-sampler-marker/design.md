## Contract

Use the declared geometry filename, including its extension, plus `.samplers`. The content is the 20 ASCII bytes `NFS5-CRP-SAMPLERS-1 `, 64 lowercase hexadecimal SHA-256 digits for the packaged geometry, and one LF (85 bytes, no BOM). This binds intent to one geometry version; it is not a signature.

The editor already maps GLB wrapS/T to material mt+68/+72 as little-endian u32 (0 clamp-to-edge, 1 repeat) independently of shared texture images. Mirrored repeat stays unsupported. The renderer owns the fallback for legacy material values.

## Publication

Keep the option outside the manifest. Hash the bytes streamed into the ZIP, or the finished CRP in the unpublished package directory. Only finish publication when the marker succeeds. Derive a fresh marker for each explicit export, never rely on a filename convention for the track or copy an installed sidecar. Omission and false preserve previous output and do not require a hash pass.

## Verification

`cargo test --locked` covers the desktop draft defaults, MCP over HTTP, equality of omitted and false ZIPs, known SHA-256 vectors, declared names, staged publication and rediscovery. For an independent compatible loader fixture, set `TRACK_EDITOR_TEST_CRP` to a CRP with a trusted adjacent `.samplers` and run `cargo test --locked sampler_marker_matches_external_loader_fixture -- --ignored`. This copies the geometry to temporary test data and compares both output markers to the reference byte for byte. It does not import the source GLB or run a graphics test.
