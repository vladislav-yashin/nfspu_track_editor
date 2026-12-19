# Design

## Context

The workspace draws `Preview::paint` through an egui Glow callback followed by editor overlays. MCP already forwards open requests to the UI using a one-shot reply. The worker has no GL context.

## Goals / Non-Goals

Show the committed scene with the current view, selection and viewport annotations. Exclude desktop capture, other windows, panels, dialogs, file output, camera motion and uncommitted drags.

## Decisions

Enqueue a bounded request and wake the UI. Bind the document and revision when accepting it, recheck at draw and delivery, and capture the next complete viewport after texture and import refresh. Use a final viewport paint callback after scene overlays and before unrelated UI. Read only the clipped physical viewport, account for DPI and GL row order, and restore GL state. Refuse covered or incomplete frames. Capturing the whole desktop would expose unrelated information.

Return one MCP image block plus structured metadata. Preserve aspect ratio without upscaling. Default the long side to 1280 pixels, allow 1–2048, cap source readback at 16 megapixels and PNG at 8 MiB. Check dimensions before allocation. Encode away from the render thread without holding the document mutex. Give the queue one pending slot and a five-second deadline, dropping expired replies.

## Risks / Trade-offs

Asynchronous paint can race edits, resizing and shutdown. Tag each reply, reject stale frames and test queue cleanup on timeout. GPU tests need a real editor window in addition to deterministic pixel fixtures.
