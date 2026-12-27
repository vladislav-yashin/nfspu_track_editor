# Verification in OpenUnleashed

Procedures for verifying edits against OpenUnleashed using isolated game data, saves, and replays.

## Verify a collision edge in OpenUnleashed

Use a full isolated game-data copy and separate saves as in the [scene verification procedure](#verify-a-scene-in-openunleashed). Choose a replay that contacts the selected edge in the baseline. A useful test edge lies at a drivable boundary, where the car can cross it into an area without a drivable patch.

1. Record the source and isolated EDG hashes with `Get-FileHash`. Keep a baseline copy of the isolated EDG. Set `RUST_LOG=info` for the `walls` counts in the autotest log and `NFS_PA_TRACE` to the path for the per-tick vehicle CSV. Run the replay and capture both around the selected edge.
2. Change the endpoints, stage the track, and copy only the staged EDG over its game-relative path in the isolated copy. Rerun the same replay with the same executable, start state, duration, and settings. Compare contact timing and the vehicle trace with the baseline.
3. Restore the isolated baseline EDG and rerun the replay. Verify that contacts and the trace return to baseline behavior and that the source hashes are unchanged.

## Verify a scene in OpenUnleashed

Use a separate copy of the game data and a replay for the edited track that activates the edited camera. Point OpenUnleashed at that copy and isolate its saves. Keep the game data, replay, and rendered frames outside version control.

```powershell
$env:NFS5_GAME_PATH = "<isolated-game-data>"
$env:NFS5_SAVE_DIR = "<temporary-saves>"
$env:NFS_VIEW = "12"
& "<OpenUnleashed.exe>" --replay "<track-replay.prpl>" --autotest 8 --screenshot "<baseline.png>"
```

1. Record the baseline scene's hash with `Get-FileHash` and save a copy of the scene. Render the baseline at a time when the edited camera is active. Adjust the `--autotest` duration for your replay if necessary.
2. Open the track from the isolated copy in the editor, edit the camera, and click **Save changes**. Render `<candidate.png>` using the same replay, duration, and camera mode. Check that the framing reflects the edit.
3. Restore the baseline scene and verify its original hash. Render once more and compare that frame with the baseline.
