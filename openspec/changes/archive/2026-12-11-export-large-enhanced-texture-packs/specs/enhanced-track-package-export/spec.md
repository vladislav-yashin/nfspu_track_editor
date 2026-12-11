## ADDED Requirements

### Requirement: Export a single high-resolution track texture archive

Enhanced package export SHALL support a valid high-resolution circuit FSH above the legacy 64 MiB decoded texture budget when it is within the compatible loader's documented limits. Desktop and MCP exports SHALL preserve the staged FSH bytes in the package's single declared schema 1 track texture resource. The ZIP step SHALL use bounded additional memory with respect to the staged FSH size.

#### Scenario: Export a supported large FSH

- **WHEN** an author exports an accelerated Enhanced package with a supported FSH larger than the native texture budget
- **THEN** the ZIP contains one declared track texture FSH with the same bytes as staging
- **AND** the installation instructions identify the loader support required for large FSH files

#### Scenario: Export with acceleration disabled

- **WHEN** the author disables acceleration and exports an otherwise valid large FSH
- **THEN** the ZIP preserves the same texture archive and the disabled acceleration preference
- **AND** the instructions state that native texture compatibility is the author's responsibility

#### Scenario: Reject an unsupported input

- **WHEN** the FSH is malformed or exceeds a documented Enhanced export limit
- **THEN** export reports the failing condition and publishes no ZIP
