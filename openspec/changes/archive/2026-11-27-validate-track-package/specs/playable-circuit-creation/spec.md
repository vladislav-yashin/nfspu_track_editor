# Spec Delta

## ADDED Requirements

### Requirement: Gate circuit publication on package validation

The circuit generator and staging operation SHALL run package validation on the prepared scratch package before publishing it. A package with an error diagnostic SHALL remain unpublished, and the result SHALL identify the diagnostics and the scratch location for correction.

#### Scenario: Publish after successful validation

- **WHEN** the prepared package passes validation
- **THEN** the generator or staging operation publishes the package as before
- **AND** the result includes the validation summary

#### Scenario: Keep a failed package unpublished

- **WHEN** the prepared package has an error diagnostic
- **THEN** the generator or staging operation publishes nothing
- **AND** the source installation and previously published packages remain unchanged
- **AND** the result identifies the failing validation codes and locations

#### Scenario: Preserve the existing success behavior

- **WHEN** a valid package passes validation
- **THEN** the existing track resources and registration outputs are unchanged by the validation step
