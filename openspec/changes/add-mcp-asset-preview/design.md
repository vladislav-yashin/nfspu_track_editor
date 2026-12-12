# Design

## Context

The Add object dialog frames a `MeshKey::Scn` using `Preview::frame`. The inspector reads current RGBA through `Document::texture_preview`. Both are UI paths and the library preview rotates with time.

## Goals / Non-Goals

Provide repeatable views of loaded assets, including available imported tags and pending texture replacements. Exclude arbitrary file paths, animated previews, placement changes and writes.

## Decisions

Use a discriminated target with the tag from `list_track_assets` or exact texture name from `list_object_textures`. Resolve against the supplied snapshot. For models, reuse the framing math and material bindings in an isolated square framebuffer with a fixed three-quarter view and neutral background. Restore viewport, framebuffer and GL state on every exit. A screenshot of the dialog would require changing UI state and depend on animation timing.

For textures copy the effective RGBA snapshot, preserve alpha and aspect ratio, and encode outside the lock. Reuse bounded `image/png` delivery and conflict handling. Use a default long side of 512 pixels and a maximum of 2048, without enlarging textures.

## Risks / Trade-offs

A cached image can survive Undo or a track switch. Initially render on demand, validate the revision again before reply and test repeated tags across documents.
