# Design

## Context

The editor has a ZIP writer and test-only reader, a schema 1 manifest parser, validation and package discovery. Desktop creation can install an ASI. That write path is outside this MCP contract.

## Goals / Non-Goals

Produce a removable `CustomTracks/<track-id>/` in a dedicated staging root. Do not install into a game, update plugins, register tracks, switch documents or delete arbitrary paths.

## Decisions

- Let the local user configure an isolated staging root outside installations and a permitted ZIP inbox. Accept a plain ZIP filename and expected archive digest for installation. Return an opaque receipt, ID, warnings and staging-relative path. Uninstall accepts only that receipt and ID. Neither operation participates in document history or batches.
- Use a bounded ZIP reader and validate the same bytes that will be installed. Accept the editor layout with one schema 1 manifest, declared resources and the exporter README variant. Reject duplicate Windows names, links, reparse points, traversal, extra entries, invalid sizes and unsupported formats. Enforce documented entry, expanded-byte and resource budgets compatible with valid exports.
- Prepare a private sibling directory. Apply distributable checks to declared resources, respecting optional files and custom filenames. Use `supports_track_type` only as a read-only hint when an installed loader is available. Check the requested Track Loader compatibility profile against schema, supported track type and acceleration metadata and texture limits. Report the checked profile and prerequisites without claiming an installed ASI is present. Keep ownership metadata outside the package with root identity, ID, complete file inventory and content digests. Publish via no-overwrite rename. Serialize by root and persist a recoverable transaction record.
- Recheck ownership and file identities under the lock. Rename the verified directory into private quarantine and verify again before removing owned files. Fail closed on drift. Resume interrupted operations only for matching managed state.

## Risks / Trade-offs

Archive expansion and concurrent filesystem changes can bypass naive path checks. Bound actual output, use root-relative no-follow operations and test interruptions. Staged packages do not appear in the live installation list.
