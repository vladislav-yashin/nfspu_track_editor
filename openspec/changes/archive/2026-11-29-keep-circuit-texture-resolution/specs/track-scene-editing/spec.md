# Spec Delta

## ADDED Requirements

### Requirement: Use one FSH serialization for saving and staging

In-place saving and staging SHALL produce the same FSH entry names, dimensions, pixels, alpha, and mip data for the same document state. Neither path SHALL reduce a texture's dimensions unless the user explicitly replaces that texture with a smaller image.

#### Scenario: Save and stage the same texture state

- **WHEN** the user saves a track in place and stages the same unchanged document state
- **THEN** both FSH files contain the same entries with the same dimensions and pixels

#### Scenario: Stage a pending import

- **WHEN** an imported asset has a 1024×1024 embedded texture and the user stages without saving first
- **THEN** the staged FSH keeps that entry at 1024×1024
- **AND** saving the same state later produces the same texture entry

### Requirement: Regenerate replacement mip levels from the output dimensions

When a texture replacement changes the image dimensions, the editor SHALL rebuild a complete mip chain for the new dimensions. It SHALL NOT inherit the previous entry's mip-level count.

#### Scenario: Replace a small texture with a larger one

- **WHEN** the user replaces a 64×64 texture with a 256×256 PNG at the same aspect ratio
- **THEN** the saved and exported FSH entry is 256×256 with a mip chain generated for 256×256
- **AND** Save changes and stage both serialize the regenerated chain

#### Scenario: Preserve the original chain for an untouched entry

- **WHEN** no replacement is pending for an entry
- **THEN** saving or staging preserves the entry's original dimensions and mip chain
