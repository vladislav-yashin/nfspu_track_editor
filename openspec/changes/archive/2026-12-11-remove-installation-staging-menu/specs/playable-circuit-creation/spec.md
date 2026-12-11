## MODIFIED Requirements

### Requirement: Prepare circuit registration for each installation

The editor SHALL stage target-specific registration from the selected installation data while preserving existing track records and localized strings. MCP SHALL accept explicit registration targets. The desktop editor SHALL provide the standard **Stage track…** action without a dedicated menu action for selecting additional registration targets.

#### Scenario: Stage an open circuit from the toolbar

- **WHEN** a generated circuit is active
- **THEN** the Track menu offers **Create circuit from JSON…** and **Export Enhanced package…** and omits **Stage circuit for installations…**
- **AND** **Stage track…** asks for the staging folder and uses the circuit's existing registration data

#### Scenario: Select a registered circuit in either engine

- **WHEN** the staged registration is applied to its matching installation
- **THEN** the track list and selector heading display the circuit name and the selected entry starts the intended circuit
- **AND** existing tracks and saved records remain available

#### Scenario: Register a circuit with a locale override

- **WHEN** the selected installation uses a supported locale override for the active language
- **THEN** the staged registration includes the name entries used by the track list and selector heading in that override
- **AND** the override's existing translations are preserved
