# Spec Delta

## ADDED Requirements

### Requirement: Author the exported track type

The Enhanced export SHALL let authors choose Circuit or Sprint in the desktop dialog and through MCP. The ZIP manifest SHALL retain schema 1 and serialize an explicit selection as the top-level `track_type` string `circuit` or `sprint`. The desktop dialog SHALL preselect Circuit for generated circuits.

#### Scenario: Export a circuit from the desktop

- **WHEN** an author exports from the desktop with Circuit selected
- **THEN** the ZIP manifest contains `track_type` set to `circuit`
- **AND** the installation instructions identify the required loader support for this field

#### Scenario: Export a sprint through either entry point

- **WHEN** the author selects Sprint in the dialog or supplies `sprint` through MCP
- **THEN** the ZIP manifest contains `track_type` set to `sprint`

#### Scenario: Preserve an existing MCP caller

- **WHEN** an MCP export request omits the track type
- **THEN** the export omits the `track_type` key and retains its prior manifest behavior

#### Scenario: Reject an unsupported MCP value

- **WHEN** an MCP request supplies an unsupported track type
- **THEN** the editor reports the invalid input and writes no ZIP
