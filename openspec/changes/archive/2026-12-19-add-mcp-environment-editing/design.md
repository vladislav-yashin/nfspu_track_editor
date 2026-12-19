# Design

## Context

The pinned OpenUnleashed sources decode `.env` as a texture pack. `nfs_formats::sky::SkyBin` reads sun offsets, colour records and track B keys. Its `fog_at` cubes interpolated fog strengths. `nfs-game/src/weather.rs` samples rain and snow from track B. The editor currently copies these files without a field writer.

## Goals / Non-Goals

Edit existing complete sky groups, preserving unrelated bytes. Exclude general lighting rebakes, day/night conversion, new weather simulation, creation of missing skies and a promise of editor viewport parity.

## Decisions

- Extend the `get_editor_context` response with supported controls, current values, units, bounds and available record selectors for the active revision. Resolve native Sky files or manifest aliases through the existing track resource mapping. Expose unsupported reasons for absent or unverified variants.
- Use named patches for sun offset, sky RGB endpoints and existing track B keys. Address fog separately for scene and sky using pre-cube strengths and RGB. Verify rain and snow channels against the pinned engine before exposing them. Allow explicit all-key updates. Reject conflicting selectors, invalid values and unknown fields.
- Parse the original buffer, patch only verified fields, preserve packed colour bits outside RGB, reparse and compare engine samples. Commit a single history entry after all checks. Keep supported values and bytes together through undo and redo. Detect changed source resources before staging.
- Stage the complete group even for supported stock documents outside the generated-circuit copy branch. Route pending bytes into both generated and installed package snapshots with original aliases. Keep the edit marked pending across staging and export and prevent unsupported desktop saves from silently clearing it.

## Risks / Trade-offs

Formats and render settings differ. Require binary fixtures and isolated OpenUnleashed checks for each exposed field. An unsupported layout must return a diagnostic. Preserve the existing partial-sky publication gate.
