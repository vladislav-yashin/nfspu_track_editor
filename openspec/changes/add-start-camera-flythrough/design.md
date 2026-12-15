## Goals

Author a short pre-race flythrough without hand-editing game resources. The editor must support creating and editing a shot, previewing the authored path where practical, and undoing and redoing its changes.

## Decisions

Use a native track resource only after establishing its runtime behavior from stock evidence. Do not equate replay camera locations with intro keyframes. Do not silently export data advertised as playable before establishing where the game reads it. Prefer one editor command per committed edit and preserve untouched source bytes.

## Risks

- The stock effect may be built in, engine-generated, or draw from more than one resource. Keep the hardware/game compatibility claim separate from the editor preview.
- Changes to camera assets must not move the start lineup or replace other camera behavior.
