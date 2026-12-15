## Decisions

Read bounded version 1 track_export.collision data in metres. Placement is an explicit sidecar-to-document transform: optional reflection about X, then a Y rotation and translation. Paths in the file are data, never additional inputs. Only collision-enabled, non-trigger faces can provide barriers. HATTarget supplies the drivable surface, not the wall.

Use an XZ grid, cross-sections anchored on the existing lane and a height-continuous ground profile. Intersect near-vertical geometry with the profile at vehicle height. Avoid bridging real openings, connecting unrelated walls, or continuing pavement behind a contact edge. Preserve the authored lane speed/grade inputs, SimD/SimT, racing lines and starting scenes. The EDG direction points the contact normal back onto the new patch. Approximation errors and unsupported profiles must be observable; do not imply that off-line probes establish game behavior.

The opt-in operation changes the isolated export snapshot only. Append hidden, locally bounded collision runs with compatible material variants. Reparse and check stream descriptors, then validate the exact distributed resources. Do not copy the sidecar or treat it as install instructions. Keep a clean control package; compare all output quadrants as well as total position counts.

## Enhanced verification

The isolated Nord Eifel MCP export added 38,785 ground triangles and
7,565 wall segments. The staged export and the installed Nord Eifel
had the same EDG SHA-256:
ccf41ebb5ef3c2fe4d8adf982e375f23619249ab9f459e6b84fa8c729e7ad654.
Reopening the package and probing it confirmed metal barrier contact
outside the pavement independently of the live race. The driver
confirmed on 2026-12-15 that they had already tested the shoulders in
game and that they worked. No claim is made about every opening on the
lap or about a different engine.
