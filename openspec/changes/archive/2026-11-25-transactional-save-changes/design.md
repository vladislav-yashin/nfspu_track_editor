# Design

## Context

See `proposal.md` for motivation. `Document::save_changes` currently serializes each resource independently and calls `save_resource` per file; a failure after one file leaves earlier files replaced. Imported assets stay in `Document::imports`, are excluded from in-place serialization, and imported placements are marked `staged_only` so the save path skips them. `Stage track` already prepares CRP, FSH, and SCN together but publishes a directory snapshot rather than the installed files.

The installed track resources discovered by `Installation::discover` share the track directory, so temporary files and backups can be created on the same volume as every target.

## Goals / Non-Goals

**Goals:**

- Include imported assets and imported placements in an in-place save.
- Make one Save changes action all-or-nothing across camera, SCN, CRP, and FSH.
- Detect external changes before writing anything.
- Recover a previous complete resource set after an interrupted save.
- Keep Stage track as an independent snapshot action with unchanged snapshot semantics.

**Non-Goals:**

- Merging conflicting external edits.
- Atomic visibility of multiple files to another process during publication; the journal provides recovery, not a cross-file filesystem transaction.
- Changing MCP import semantics or adding an MCP save tool.
- Changing the snapshot format produced by Stage track.

## Decisions

### Compose every resource from the loaded source plus current document state

Keep the loaded camera bytes, `object_scene`, `track_geometry`, and `TextureCatalog::source` unchanged. Serialize the current state as:

- camera scene: `camera_bytes()`;
- forward scene: `objects::write_scn_objects(object_scene, objects)`;
- CRP: `crp_export::append_assets(crp_export::write(track_geometry, objects), imports)`;
- FSH: `fsh_export::write(fsh_export::append_entries(catalog.source(), import_textures), current_replacements)`.

Keeping the loaded source as the base makes repeated saves deterministic and lets Undo reconstruct a state that can remove a previously saved import. It also means a created placement or imported asset is appended from the source on every save instead of being marked as an original record.

Alternative considered: update the in-memory source after each save. This would require re-reading record offsets and distinguishing appended records from loaded ones, and would complicate Undo. Rejected.

### Track saved imports separately from replacements

Add a `saved_imports` snapshot of the import list. `imports_changed()` compares the current list with that snapshot. The save-eligible replacement set includes entries for the current imported assets, while `export_textures` keeps using only replacements in the original FSH range.

`Saved<T>` remains the last successfully saved state and bytes for each resource. After a successful transaction, update every `Saved` value and `saved_imports`; after staging, update neither. `has_unsaved_changes` and `has_in_place_changes` include `imports_changed()`. Imported placements no longer need `staged_only`; the field and the exclusion filters are removed.

Alternative considered: compare serialized bytes on every UI frame to decide whether Save is enabled. Serializing a large FSH and its mip chain every frame is too expensive. Rejected.

### Prepare all changed resources, then publish one transaction

`save_changes` builds a list of pending writes. A resource is serialized when its tracked state changed or imports changed; the resulting bytes are compared with the last saved bytes (or the loaded source) and unchanged resources are omitted. Cross-resource validation from `stage_track` is shared so a save cannot publish a CRP whose imported textures are missing from the FSH.

Before writing, every pending target is canonicalized, checked to be inside the installation, read from disk, and compared with the expected last-saved or loaded bytes. Any mismatch aborts the whole save before any target is touched.

Publication uses the following durable protocol:

1. Write a journal in the track directory listing each target and its backup path.
2. Write each new resource to a temporary file beside its target and flush it.
3. Copy every target to its backup and flush the backup.
4. Replace each target with its prepared temporary file.
5. Remove the journal, then remove the backups.

If step 4 fails, restore every target from its backup, remove the journal and backups, and report that the installation was left unchanged. If restoring a target fails, keep the journal and backups and report the affected file.

Alternative considered: replace files without backups and report a partial save. Rejected because the new requirement is all-or-nothing.

Alternative considered: swap the whole track directory. Rejected because the track directory contains unrelated resources and may be in use.

### Recover interrupted transactions on open

A transaction journal left on disk means the previous save did not finish. Before a track is loaded, scan its directory for the editor's journal prefix. For each entry, if the backup exists, restore it over the target. If no backup exists, the target was never replaced, so leave it. Remove the journal only after every recovery step succeeds; otherwise report the failure and refuse to open the track so the editor does not use mixed resources.

The journal records installation-relative target paths and backup names so it remains meaningful if the installation is moved between the crash and the next open. Backups are placed beside their targets with a transaction-specific prefix.

Alternative considered: a commit marker. Removing the journal after all replacements is sufficient: if the journal survives, the transaction is treated as interrupted and rolled back; if it is gone, the new set is complete. This favors restoring the previous complete state over keeping a possibly partial save.

### Keep Stage track unchanged except for shared preparation

`Stage track` continues to create a temporary sibling directory and publish it under a new name. It uses the same composition helper and current replacements, including imported textures, but it never updates `Saved` state or `saved_imports`. This keeps staging available before and after an in-place save.

## Risks / Trade-offs

- [Crash between journal removal and backup removal leaves harmless backup files] → Use a recognizable prefix and remove stale backups when the track is opened if no journal references them.
- [A backup copy can be large for an FSH] → Copies are bounded to changed resources only and are deleted after success; correctness takes priority over peak temporary disk use.
- [Another process can observe a mixed set during publication] → The game is not expected to read the installation while the editor saves; the journal guarantees recovery for the next editor open.
- [An imported asset can be undone after it was saved] → Re-serialization from the loaded source removes it from all three resources, matching the existing Undo-and-save behavior for created placements.
- [Replacing a texture on an imported object changes FSH content whose entry is appended at save time] → The save-eligible replacement set includes current imported indices, and indices for removed imports are filtered out.

## Migration Plan

No data migration is required. The first save after upgrading writes the same formats as before, with imports included. If a journal from a crashed save is present, the editor recovers it before opening the track. Rolling back the code leaves the saved resources valid and the journal format unused.

## Integration verification

The ignored `installed_alps_import_save_in_place` test imported and saved the asymmetric GLB into an isolated Alps copy, then reopened the installation and found the imported article tag and its SCN placement. A matched OpenUnleashed replay rendered the candidate with the imported model, and its recorded vehicle trace matched the baseline. The source copy's `alps.crp` hash remained unchanged, and staging tests left the source installation intact.
