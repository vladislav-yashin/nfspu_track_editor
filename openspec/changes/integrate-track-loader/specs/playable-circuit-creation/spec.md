## MODIFIED Requirements

### Requirement: Prepare circuit registration for each installation

The editor SHALL stage target-specific registration from the selected installation data while preserving existing track records and localized strings. MCP SHALL accept explicit registration targets. The desktop editor SHALL provide the standard **Stage track…** action without a dedicated menu action for selecting additional registration targets.

#### Scenario: Stage an open circuit from the toolbar

- **WHEN** a generated circuit is active
- **THEN** the Track menu offers **Create circuit from JSON…** and **Export track loader package…** and omits **Stage circuit for installations…**
- **AND** **Stage track…** asks for the staging folder and uses the circuit's existing registration data when available

#### Scenario: Select a registered circuit in either engine

- **WHEN** the staged registration is applied to its matching installation
- **THEN** the track list and selector heading display the circuit name and the selected entry starts the intended circuit
- **AND** existing tracks and saved records remain available

#### Scenario: Register a circuit with a locale override

- **WHEN** the selected installation uses a supported locale override for the active language
- **THEN** the staged registration includes the name entries used by the track list and selector heading in that override
- **AND** the override's existing translations are preserved

## ADDED Requirements

### Requirement: Create and install a desktop circuit through Track Loader

The desktop editor SHALL create a schema 1 package under `CustomTracks/<track-id>/` in the selected game folder without asking for a staging folder. It SHALL require `nfs5_enhanced.asi` next to `Porsche.exe` and provide an actionable diagnostic when the plugin is missing. It SHALL install the supplied `nfs5_custom_tracks.asi` next to the executable if absent and preserve an existing loader. Stock resources, registration tables, and saves SHALL remain untouched.

#### Scenario: Create a circuit on an Enhanced installation

- **WHEN** an author submits a valid new route on an Enhanced installation
- **THEN** the editor publishes the validated package to `CustomTracks/<track-id>/`, updates the track list, and opens it subject to the existing unsaved-changes confirmation
- **AND** the loader ASI is present next to the executable

#### Scenario: NFS5 Enhanced is missing

- **WHEN** the selected game folder lacks `nfs5_enhanced.asi`
- **THEN** the editor identifies the missing file and where to install it before retrying, and links to the official releases
- **AND** it publishes no package or loader

#### Scenario: Keep an existing Track Loader

- **WHEN** the game folder already contains `nfs5_custom_tracks.asi`
- **THEN** desktop creation uses that file without overwriting it
- **AND** the installed manifest uses explicit circuit metadata when the loader supports it, or the loader's default race type otherwise

#### Scenario: The track ID is already in use

- **WHEN** the new route matches an installed ID or its destination folder already exists
- **THEN** the editor reports the conflict and preserves existing resources
