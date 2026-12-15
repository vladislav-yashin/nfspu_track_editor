## Decisions

Keep the 128 MiB input, 1024-pixel side and existing corner, part, material and node bounds. Adjust only aggregate path vertices to 3,145,728, retaining the previous 2,097,152 ceiling on an individual primitive. Borrow image slices from the input. Count referenced images by glTF image index, including every RGBA mip down to 1x1, before decoding. A local import has a 384 MiB mip limit; process windows of at most 32 MiB one image at a time into immutable shared pixels. The active document may retain 512 MiB of imported image mips, separate from installation data and renderer limits. This is not a GPU admission guarantee.

Use the longest consecutive prefix that fits each asset budget for textured or masked input. Costs are monotone under appending a part, so this minimizes contiguous groups without changing draw order. Do not spatially sort individual triangles on this path. Preserve the existing editor history command as the sole publication point.

Serialize heavy MCP path preparation per endpoint, outside the async request loop. Check the revision both before and after preparation and check cancellation before publishing. Cancellation after publication is not a rollback; query the editor context if the transport was interrupted.

## Verification

The ignored `spatial_track_import_and_export_over_http` fixture accepts `TRACK_EDITOR_CIRCUIT_FIXTURE`, `TRACK_EDITOR_TEST_GLBS` (one original path for this check), `TRACK_EDITOR_IMPORT_STAGE` and optionally `TRACK_EDITOR_TEST_UNDO=1`. It starts a separate loopback endpoint. No installed game files are changed.

- A 134,202,696-byte GLB (2,229,560 source vertices) imported in one revision: 9 groups, 491 images and 317,402,852 mip bytes in 10 windows. A single undo removed the import. Redo restored all groups and images. Enhanced ZIP bytes matched a separate run without undo. Peak working set for the entire debug test with undo, including staging, was about 1.14 GiB.
- An independent comparison found that all 491 image dimensions matched the original and the complete 333,498,640-byte FSH matched a manual full-resolution control. The new 54,303,760-byte CRP preserved the original oriented corner sequence (6,189,432 including reversed pairs), matching the control's oriented triangle multiset after resolving material references by texture and method. The simulation data and sidecars matched. Article bounds contained all emitted vertices.
- Offline x86 D3D11 main and mirror draws at five fixed cameras with 1x and 4x MSAA gave identical coverage to the manual control. Color differed at 4,915 of 6,459,327 covered pixels (0.076% overall, at most 0.21% per view). The manual split and direct import do not have identical draw order. This test is not a live drive or frame-rate measurement.
