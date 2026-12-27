## Context

The loader distribution changed its filename. Builds can use an explicit NFS5_TRACK_LOADER_ASI path or the sibling distribution.

## Goals / Non-Goals

Keep single-executable delivery and optional sidecar distribution. Exclude automatic plugin upgrades and legacy name detection.

## Decisions

Use the current filename throughout. Retain the explicit build override and the missing-file warning for builds without the loader. Keep installation atomic and preserve existing files. Track ZIPs remain independent of the editor binary.

## Risks / Trade-offs

An older ASI left in the game directory could load alongside the current one. Document manual removal before use. Verify the release contains the full payload and test installation only in temporary directories.
