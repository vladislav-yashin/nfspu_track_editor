## Context

The editor already uses eframe NativeOptions and a build script for the optional bundled Track Loader. Its stable icon should be available even when no track is loaded.

## Decisions

- Keep the approved PNG and seven-size ICO as checked-in assets; the window uses the PNG and Windows Explorer uses the executable resource.
- Emit the Windows resource tree into a COFF object using the pure Rust object crate, without an external resource compiler. A resource compilation failure must fail the Windows build instead of silently publishing an unbranded executable.
- Preserve the existing Track Loader bundling and non-Windows build behavior.

## Verification

Decode the PNG with eframe; check dimensions, alpha, and ICO directory sizes. Build the Windows release and inspect its embedded icon group and images. Run existing tests. No game installation changes are needed.
