## 1. Implementation

- [x] 1.1 Model BLEND independently and preserve alpha including shared images and base-color factors.
- [x] 1.2 Render transparent runs without depth writes and restore GL state.
- [x] 1.3 Gate straight-alpha CRP profiles on state and streams. Surface limitations to the user.

## 2. Verification

- [x] 2.1 Check regression fixtures, formatting, clippy, locked tests, strict OpenSpec and release build.
- [x] 2.2 Verify a mixed full-track GLB through an isolated MCP endpoint and inspect staged resources.
- [x] 2.3 Verify target-renderer behavior separately in an actual race (Nord Eifel, Enhanced main and mirror; see design).
