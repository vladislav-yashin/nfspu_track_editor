## Why

A generated road still has an invisible wall at each asphalt edge even when a model shows a kerb, grass and a guardrail farther away. Moving EDG alone leaves no ground to support the car, while a patch behind a wall suppresses the engine's wall test.

## What Changes

- Allow an explicit local collision sidecar and placement on an Enhanced MCP export of a generated circuit.
- Reconstruct non-rendered, typed shoulder patches out to the first accessible barrier. Use that same boundary for oriented EDG records. Keep real openings and exclude trigger volumes.
- Reject invalid or misaligned inputs, expose coverage and packing measurements, and keep the original document, route, visuals and ordinary exports unchanged.

## Impact

Only opted-in exports change. No new game files, runtime hooks, installation, changes to traffic lines or renderer changes are required.
