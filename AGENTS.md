# Agent instructions

## OpenSpec workflow

- Read the relevant requirements in `openspec/specs/` and inspect active changes before editing behavior. Use a separate OpenSpec change for each new capability or planned behavior change.
- Agree on the scope and acceptance criteria before implementation. Keep the proposal, design, delta specs, and tasks consistent. Mark tasks complete after their acceptance checks pass.
- When asked to archive a completed change, sync its delta specs into the main specs and validate the result.

## Documentation and game resources

- Write documentation, OpenSpec artifacts, and skills in English. Use placeholders for installation paths and other machine-local settings.
- Treat game installations as read-only. Export to a separate staging folder. Keep game resources, saves, replays, staged exports, build output, and local settings out of Git.

## Computer Use

- After the final UI check, reset the Computer Use session before ending the turn so Windows releases the screen capture and removes the yellow border. For `@oai/sky`, call `mcp__node_repl__js_reset`. For `cua_repl`, call `mcp__cua_repl.js_reset`. Do this automatically, including when UI work is interrupted.

## Verification

- Always build the release binary with `cargo build --release --locked` after completing a change and before reporting it as finished.
- Run `cargo test --locked` for implementation changes. Run `openspec validate <change> --strict` before closing a change and `openspec validate --specs --strict` after syncing main specs.
- Verify camera export changes in OpenUnleashed using isolated game data and the matched replay procedure in [the verification guide](docs/VERIFICATION.md#verify-a-scene-in-openunleashed).
