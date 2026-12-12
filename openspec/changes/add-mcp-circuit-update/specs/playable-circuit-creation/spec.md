# Spec Delta

## ADDED Requirements

### Requirement: Stage a regenerated circuit under its existing identity

The editor SHALL stage an updated generated circuit using its current route marker, road, simulation slices, map, barriers, starts and both racing lines. It SHALL retain compatible authored content and run existing package validation before publication.

#### Scenario: Reopen a regenerated package

- **WHEN** an updated circuit with scene edits is staged successfully and reopened
- **THEN** the route, collision and directional gameplay agree with the committed revision, scene edits and registration identity survive, and the original package remains intact

#### Scenario: Withhold invalid output

- **WHEN** a regenerated package fails coverage or gameplay validation
- **THEN** the editor reports the failing location and publishes no replacement package
