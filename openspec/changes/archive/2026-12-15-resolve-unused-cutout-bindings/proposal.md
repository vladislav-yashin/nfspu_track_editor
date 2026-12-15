## Why

A generated road-only circuit may declare the cutout template without any native cutout draw. Its first masked import then fails before it can be staged.

## What Changes

- Permit unambiguous semantic stream keys from observed bindings in the same CRP to resolve a declared but unused cutout method.
- Retain all native-evidence and staged verification checks. Accept a packed cutout with intentionally absent diffuse data when baking circuit visuals.

## Impact

Affects same-document imports and staging, not renderer binaries, method records or game files.
