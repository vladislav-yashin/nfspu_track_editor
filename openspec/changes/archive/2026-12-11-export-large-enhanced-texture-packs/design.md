## Context

`fsh_export.rs` applies a 64 MiB decoded circuit texture budget shared by saving and staging. The Enhanced exporter reads each required staged resource into a byte vector before passing it to its uncompressed ZIP writer. Large Enhanced track textures should flow through the existing desktop and MCP package export paths.

## Goals / Non-Goals

- Export a large supported FSH at its authored resolution with the same names, alpha and mip data that were staged.
- Keep the legacy native export budget and the existing schema 1 package layout.
- Leave texture conversion for native rendering to the loader.

## Decisions

- Separate Enhanced package staging limits from native save and export checks. Validate the FSH file and its entries against the compatible loader's documented file, referenced texture, dimension and format limits. Retain the FSH format's own image-block and offset checks.
- Stream the staged FSH to the ZIP and use fixed-size buffers when computing its CRC and copying bytes. Preserve existing ZIP size, checksum and publication guarantees.
- Use the existing acceleration preference. When acceleration is disabled, allow an otherwise valid package and state that the author is responsible for native renderer compatibility.
- Use an integration fixture representative of the verified 353 MiB archive. Keep the actual game package and captures out of version control.

## Risks / Trade-offs

- A valid FSH may exceed the renderer's resident texture budget. Validate referenced textures independently of archive size.
- Large previews and image replacement may have separate memory costs. This change covers the editor path needed to stage and export the supported package.
