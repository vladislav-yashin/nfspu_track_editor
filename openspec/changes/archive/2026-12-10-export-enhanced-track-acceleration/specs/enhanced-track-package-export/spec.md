## ADDED Requirements

### Requirement: Author the exported acceleration preference

The Enhanced export SHALL offer a checked-by-default Accelerated rendering checkbox in the desktop dialog. The schema 1 ZIP manifest SHALL serialize an explicit selection as the top-level Boolean `accelerate_rendering`. MCP SHALL accept the same optional Boolean. The installation instructions SHALL identify the required loader support when the field is present.

#### Scenario: Export from the desktop with the default selection

- **WHEN** an author opens the Enhanced export dialog and exports with its initial acceleration selection
- **THEN** the checkbox is checked and the ZIP manifest contains `"accelerate_rendering": true`

#### Scenario: Export with acceleration disabled

- **WHEN** the author clears the checkbox or supplies `false` through MCP
- **THEN** the ZIP manifest contains `"accelerate_rendering": false`

#### Scenario: Preserve an existing MCP caller

- **WHEN** an MCP export request omits the acceleration setting
- **THEN** the ZIP manifest omits the setting and the loader can apply its enabled default

#### Scenario: Reject an invalid MCP value

- **WHEN** an MCP request supplies a non-Boolean acceleration setting
- **THEN** the editor reports invalid input and writes no ZIP
