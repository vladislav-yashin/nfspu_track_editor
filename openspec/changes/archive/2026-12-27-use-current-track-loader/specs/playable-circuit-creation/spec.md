## MODIFIED Requirements

### Requirement: Create and install a desktop circuit through Track Loader

The desktop editor SHALL create a schema 1 package under `CustomTracks/<track-id>/` in the selected game folder without asking for a staging folder. It SHALL require `nfs5_enhanced.asi` next to `Porsche.exe` and provide an actionable diagnostic when the plugin is missing. It SHALL install the supplied `nfs5_track_loader.asi` next to the executable if absent and preserve an existing loader. Stock resources, registration tables, and saves SHALL remain untouched.

#### Scenario: Create a circuit on an Enhanced installation

- **WHEN** an author submits a valid new route on an Enhanced installation
- **THEN** the editor publishes the validated package to `CustomTracks/<track-id>/`, updates the track list, and opens it subject to the existing unsaved-changes confirmation
- **AND** the loader ASI is present next to the executable

#### Scenario: NFS5 Enhanced is missing

- **WHEN** the selected game folder lacks `nfs5_enhanced.asi`
- **THEN** the editor identifies the missing file and where to install it before retrying, and links to the official releases
- **AND** it publishes no package or loader

#### Scenario: Keep an existing Track Loader

- **WHEN** the game folder already contains `nfs5_track_loader.asi`
- **THEN** desktop creation uses that file without overwriting it
- **AND** the installed manifest uses explicit circuit metadata when the loader supports it, or the loader's default race type otherwise

#### Scenario: The track ID is already in use

- **WHEN** the new route matches an installed ID or its destination folder already exists
- **THEN** the editor reports the conflict and preserves existing resources

#### Scenario: Embed the current loader

- **WHEN** a build has no explicit loader override and the sibling distribution provides `dist/nfs5_track_loader.asi`
- **THEN** the editor SHALL embed those bytes and install them without requiring a sidecar
- **AND** automatic discovery SHALL use only the current filename
