# Design

## Context

A verified Brands Hatch Indy conversion was staged and raced successfully, yet the staging preflight reported 660 errors before any export could happen. Two checks were responsible for almost all of them:

- `barrier_missing` ×650: the packaged EDG carries the stock wall records. Those sit on the runoff, typically 5–11 m outside the road edges derived from the route, so an exact edge match never succeeds.
- `grid_off_road` ×8: probing the collision grid at every start slot finds a drivable patch each time, but the reported height is ~0.52–0.73 m below the slot position. The slot position deliberately includes a 0.5 m spawn lift, and the check compared the patch to that lifted position with a 0.5 m tolerance, so a flat road already sat exactly on the boundary and any bank or grade exceeded it.

## Goals / Non-Goals

**Goals:** keep the checks meaningful while accepting walls placed on the runoff and slots whose surface is at road height.

**Non-Goals:** rework how the editor derives barrier positions, change the game-facing EDG format, or relax resource limits.

## Decisions

### Barriers bound a corridor, not a line

A wall still bounds a section when an EDG record crosses the outward ray at three points along the section, within 12 m of the road edge and within 3 m of the road height. The exact edge match stays as a fast path. The 12 m corridor covers typical runoff; a local gap is still reported with the section, side and endpoints. A coarse 16 m grid indexes EDG records so the check does not scan every segment for every section.

Measurement on the verified Brands Hatch Indy package showed the stock wall file bounds only about 56% of the route sections: its walls follow the stock layout, not the route metadata. The engine treats the packaged EDG as a cache and rebuilds it from the track mesh when needed, and the package ran correctly in the game. Blocking distribution on hundreds of per-section findings was therefore wrong. When more than a quarter of the checked section sides has no wall in the corridor, the validator reports one `barrier_coverage` warning and keeps the package's walls. An empty wall file remains an error, and a local gap in an otherwise route-shaped file remains a per-section error.

### The start grid uses the road height

`grid_slots` keeps the 0.5 m spawn lift so the value matches the game's placement. The validator now subtracts that lift before comparing the surface height, so a slot on a banked or graded road passes while a slot over grass or a hole still fails.

### Registration is validated only where it ships

The staging snapshot copied `FEData/Data/nfs5.trk` even when the opened package had no registration manifest. The preflight then demanded `FEData/Locale/festrings.loc` and blocked staging of any package assembled outside the generator. The snapshot now copies the catalogue only through the registration entries, so a package without `registration/targets.json` stages its track resources alone and registration checks are skipped.

## Risks / Trade-offs

- A wall file from another geometry now yields a warning instead of errors, so a package whose EDG was replaced by mistake can still be published; in-game verification remains the final check.
- A local wall gap is still an error, but only when most other sections are bounded; a package with a route-shaped wall file missing many sections is downgraded to the warning path by design.
- The grid check still assumes the route and the packaged road agree vertically within the tolerance; a larger route offset is reported as a coverage or grid finding.
- Registration checks now depend on the package declaring its registration; a package that should overlay the catalogue but lost its manifest stages without that overlay.
