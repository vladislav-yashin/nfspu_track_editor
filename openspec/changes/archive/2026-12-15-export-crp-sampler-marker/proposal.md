## Why

The accelerated renderer historically repeats both texture axes even when a mesh asks for clamping. This can mix the opposite edge of a texture into a distant road seam. Existing packages cannot safely be reinterpreted without the author's consent.

## What Changes

- Add an unchecked desktop Enhanced export option and an optional MCP `preserve_texture_addressing` Boolean.
- Ship an opt-in marker beside the geometry in the ZIP and the package directory, bound to the exact final CRP. Do not change schema 1, the CRP or any texture.

## Impact

Only explicit requests add a sidecar and loader requirement. A compatible accelerated Track Loader is external. No new installation tool, loader binary or game files are part of this change.
