# Design

## Context

Native staging and Track Loader packages use different layouts. The editor's ZIP writer already defines the schema 1 manifest and maps staged resources to package filenames.

## Decisions

- Discover manifests alongside stock candidates. Keep package-relative paths for editing and normalize filenames in temporary directories for the shared asset reader and native staging.
- Share circuit generation and package file mapping with the existing workflows. Desktop creation publishes the package after validation, without building a native registration overlay. Keep the route as editor metadata in the installed directory so the generated circuit can be reopened and exported.
- Use a locally supplied Track Loader distribution ASI for offline installation. Embed it at build time when available and support a sidecar in standalone editor distributions. Preserve existing ASIs and use no-clobber publication for new ones.
- Use the installed loader's track-type parser as the capability signal for explicit circuit metadata. Omit the optional field when the capability cannot be identified, so older strict schema 1 parsers can discover the track in their default race mode.
- Keep staged MCP creation and the existing MCP ZIP export tool name for clients that rely on them.

## Risks

- External manifests can name unexpected paths. Validate references and constrain resource reads to the package directory.
- A selected installation can contain incomplete or duplicate packages. Skip those candidates so other tracks remain accessible.
- The game reads the package catalogue at startup. Installation completes on disk before the editor adds the entry to its track list.
