# Design

## Context

`circuit::sky_path` defines where the editor stages the backdrop:
`GameData/Track/Sky/<id>.<ext>` with `circuit::SKY_EXTENSIONS = ["bin", "fsh", "txt"]`.
`circuit::generate` copies the files from the material/environment template, falling back to the
`default.<ext>` sky per extension, and `document::prepare_track_snapshot` copies whichever of the
three exist in the source installation. `enhanced_export` currently reads only
`GameData/Track/<name>`, so nothing under `Sky/` reaches the archive.

## Goals / Non-Goals

**Goals:** ship a complete backdrop in the package, declare it under schema 1, and refuse to export a
partial one.

**Non-Goals:** changing the sky file formats, the template selection, or the staged file set.

## Decisions

### Flat `<id>_sky` names

A package directory is flat and every manifest value is a single file name. The game's own sky
texture name is `<stem>.fsh`, which the package already uses for the circuit's texture archive
(`textures`); the two files differ (the sky archive is the backdrop, the track archive the road and
object textures). The sky group therefore ships as `<id>_sky.fsh`, `<id>_sky.bin` and `<id>_sky.txt`,
which also fits the loader rule that already serves `<id>_`-prefixed files.

### All three or none

The manifest fields are `Option<String>` and are filled from one decision, so a package can never
declare a partial group. The decision reads the staged directory: zero files staged means no sky,
three means a complete group, and one or two is an error naming the first missing file. The staged
files stay the only source; the exporter copies bytes and never synthesises a sky.

### The preflight reports a partial group

`check_resources` gains the same all-or-none check for the scopes that require resources, reporting
`sky_incomplete` with the missing extension and its staged path. The export gate then blocks with
the usual code summary instead of failing inside the ZIP writer, and the check also covers the
staging preflight, where the author can see it before attempting an export.

## Risks / Trade-offs

- Every loader build that ships schema 1 as published today rejects these packages with
  `manifest_invalid_json` until it adds the `sky_*` roles. The editor keeps schema `1` because the
  contract version is the loader's decision.
- A circuit staged with only part of a backdrop can no longer be exported, and its staging preflight
  reports the gap. That is the intended reading of "never a partial group": a missing `.bin` would
  otherwise render an empty sky with no diagnostic.
- The game's plain `<stem>.*` names are not used, so the loader has to map
  `GameData\Track\Sky\<stem>.*` onto the `_sky` stems by role rather than by name.
