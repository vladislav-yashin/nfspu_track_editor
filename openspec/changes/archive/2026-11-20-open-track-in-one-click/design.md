## Context

The Track menu stores a selected catalog row and waits for a second button. The separate confirmation protects applied edits when opening a replacement.

## Decisions

- Make each track row an action that closes the menu and sends its track ID through the existing open path. Keep the active track label tied to the loaded document.
- Store a pending track ID only while replacement confirmation is required. Show the target in the dialog and discard the pending ID on cancellation. Reuse the track loader for startup and menu activation.
- Keep installation discovery separate from opening a track so choosing a game folder still lets the user decide which track to load.
