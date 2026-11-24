## Context

One Rust executable provides both the graphical editor and the command-line inspection mode. Windows treats the existing build as a console application and can allocate a console before Rust enters `main`.

## Goals

- Open the Windows editor without creating a console window.
- Keep the documented inspection commands and their standard streams working.

## Decisions

- Select the Windows GUI subsystem at link time for every build profile. This lets Windows start the executable without allocating a console.
- At startup, attempt to attach to the parent's existing console. Windows can then provide standard streams for terminal launches and preserve redirected streams provided by the launcher. Continue startup when the parent has no console.
