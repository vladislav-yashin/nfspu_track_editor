# Spec Delta

## ADDED Requirements

### Requirement: Navigate the viewport with WASD and mouse look

The editor SHALL move the viewport camera with WASD and turn it from its current position while the user drags with the right mouse button. The wheel and middle mouse button SHALL have no viewport navigation action.

#### Scenario: Move while looking around

- **WHEN** the user holds W or S with the pointer over the 3D view or while right-dragging from it
- **THEN** the viewport camera moves continuously forward or backward along the current view direction
- **AND** A and D strafe left and right at the same speed, including when combined with forward or backward motion

#### Scenario: Turn in place

- **WHEN** the user drags with the right mouse button and no movement keys are held
- **THEN** the viewing direction changes while the viewport camera stays in place

#### Scenario: Protect other interactions

- **WHEN** a text field has focus, the editor window loses focus, or a gizmo drag is in progress
- **THEN** holding WASD does not move the camera

## MODIFIED Requirements

### Requirement: Guard against accidental object changes

The editor SHALL change an object only through an explicit gizmo handle, an inspector action, or an MCP request. Viewport navigation, selection clicks, and short or interrupted drags SHALL NOT modify the object.

#### Scenario: Navigate over an object

- **WHEN** the user moves with WASD or turns with a right-button drag while the pointer is over a selected object
- **THEN** the view changes and the object's transform and the document revision stay unchanged

#### Scenario: Drag below the threshold

- **WHEN** the user presses a gizmo handle and releases it without moving beyond the activation threshold
- **THEN** no edit is recorded and the object keeps its committed transform

#### Scenario: Drag the object body

- **WHEN** the user left-drags an object's rendered mesh instead of a gizmo handle
- **THEN** the object may become selected but its transform does not change
