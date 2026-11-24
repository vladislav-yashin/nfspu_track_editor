# Design

## Context

The inspector and MCP both commit replacements through the document, and the viewport already uploads replacement pixels using their stored dimensions. The texture catalog currently supplies original dimensions to PNG validation and to every preview and texture state. The FSH writer also requires those dimensions.

## Goals

Keep validation, history, and persistence consistent between the two entry points. Preserve entry identity, surface mapping, mip count, and unrelated FSH payloads.

## Decisions

- Compare the PNG header against the loaded dimensions with integer cross multiplication. Any exact proportional enlargement can qualify, including fractional scale factors that yield whole pixel dimensions. A later replacement may return to the loaded size.
- Retain the shared 1 MiB PNG limit and bound each decoded dimension to 2048 pixels, allowing the corresponding loaded dimension when it already exceeds 2048. Check the 24-bit FSH block length when an image has a retained attachment. Validate these bounds before allocating the decoded image.
- Use both dimensions and pixels to identify a repeated image or the loaded original. Store the decoded dimensions with each history image and regenerate the original number of mip levels from those dimensions.
- Report current dimensions in the existing size fields and expose loaded dimensions in explicit fields. Reuse that state for previews so their upload dimensions match their pixel buffer.
- Write the replacement dimensions into the FSH image header, keep the mip count, and verify dimensions and pixels after reparsing the archive.

## Risks / Trade-offs

PNG compression varies by content. The existing 1 MiB transfer limit can exclude detailed images even when their dimensions qualify. The decoded bound also keeps compressed inputs from expanding to an unbounded pixel buffer.
