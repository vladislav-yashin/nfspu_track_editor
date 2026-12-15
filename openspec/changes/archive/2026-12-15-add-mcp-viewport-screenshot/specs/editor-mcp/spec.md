## ADDED Requirements

### Requirement: Capture the live editor viewport through MCP

`get_viewport_screenshot` SHALL return one inline `image/png` block and `document_id`, `track_id`, `revision`, `width` and `height` for the next complete active viewport. Optional `document_id` and `expected_revision` SHALL be checked together when supplied. The tool SHALL accept optional `max_dimension` from 1 to 2048 and preserve orientation and aspect ratio. It SHALL leave view, selection, history, document and files unchanged.

#### Scenario: Inspect a committed edit

- **WHEN** a client requests an image after an object move with the returned revision
- **THEN** the image shows the new placement from the current view, including visible selection and viewport overlays, without controls outside the viewport

#### Scenario: Exclude unrelated pixels

- **WHEN** a high-DPI viewport is resized or partially covered by a dialog
- **THEN** the response contains only correctly clipped viewport pixels or a structured unavailable error without an image

#### Scenario: Reject stale frames

- **WHEN** the document changes between request and reply
- **THEN** a conflict is returned without an image

#### Scenario: Handle unavailable capture

- **WHEN** no document, an active drag, busy queue, missing renderer, invalid size, resource limit or deadline prevents capture
- **THEN** the client receives a bounded structured failure and subsequent captures remain possible
