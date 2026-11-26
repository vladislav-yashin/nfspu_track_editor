## Context

OpenUnleashed reads road triangles and race slices from the CRP, barriers from EDG, and racing lines from LSP. The editor already reads, edits and stages scene assets.

## Goals / Non-Goals

Generate a continuous circuit, drivable surfaces, walls and an AI line in both directions. Preserve the existing in-place editor workflow. The initial runtime target is OpenUnleashed direct race launch.

## Decisions

- Accept a JSON loop in game-space metres with an explicit track ID. Allow a centerline and constant width or a sequence of paired left and right model edges. Resample it approximately every six metres and use the same sample frames for the render mesh, race slices, and AI lines.
- Reuse CRP stream encoding. Use a selected installed track for compatible road materials and lighting assets. Generate circuit-specific camera and scene data, and append a circuit entry to the staged track catalogue.
- Stage in a fresh directory. Use a scratch directory beside the output while preparing and validating all resources. Publish the directory only when preparation succeeds.
- Expose the same builder to UI and MCP. Load the resulting scene for ordinary track edits and a subsequent staged export. Use the existing static GLB import for additional visual meshes authored in the same coordinate system.
- Let a manifest request an imported visual road. Keep the generated track visible while authoring and suppress its road draw parts in staged exports that contain a placed GLB. Keep the generated collision mesh and AI data in those exports.

## Risks / Trade-offs

Tight bends and crossing ribbons can yield ambiguous slices and collision. Reject invalid source paths before emitting a package. Verify the actual runtime because format parsing alone cannot establish that opponent navigation and collision work.
