## Why

Copying a whole model's visibility envelope to every small static article makes distant scenery visible to the native traversal. Expanding every position per corner also inflates the native position allocation.

## What Changes

- Split imported visuals into locally bounded, ordered draw windows and pack nearby windows into articles, keeping independent position and UV indices.
- Generate conservative bounds from the transformed vertices referenced by each output group.
- Keep gameplay, source files, material selection, winding and draw order unchanged.

## Impact

Affects generated circuit visual baking in both MCP and desktop export paths. No game installation, loader or file format changes.
