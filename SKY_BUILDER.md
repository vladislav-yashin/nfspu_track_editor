# Creating a native sky

The editor builds a **new, static, dry** sky. It does not import a cubemap or an
equirectangular panorama. No donor files are required. The cap is a gradient;
the separate horizon ring is either generated haze or your PNG atlas.

## MCP input

Use the current document ID and revision from `get_editor_context` for
`create_sky`. These are tool arguments, not a JSON-RPC envelope:

```json
{
  "document_id": "<document-id>",
  "expected_revision": 7,
  "zenith": [69, 124, 193],
  "horizon": [192, 220, 241],
  "horizon_png_path": "C:\\Art\\horizon-atlas.png"
}
```

The two optional colours are RGB triplets of integers from 0 to 255. The example
shows their defaults. **Omit `horizon_png_path` to generate the entire sky**:
the upper edge of the haze fades into the dome, and the strip darkens below
eye height. A supplied but invalid image fails the operation; it never silently
selects the procedural version.

## Preparing the optional horizon

Supply an absolute path on the editor machine to a single 256 × 256 PNG, at
most 1 MiB, 8 bits per channel, RGB or straight RGBA. RGB is opaque; RGBA alpha
is preserved. Palette, grayscale, 16-bit, colour-key transparency and animation
are not supported. There is no resizing, colour-profile conversion, automatic
rotation, vertical flip, horizon detection or retinting.

The PNG is a **4 × 2 atlas of 64 × 128 tiles**, not one full 360° photograph.
Pixels are indexed from the upper left. Each tile spans 22.5° of heading.
The first 180° are repeated once without mirroring.

```text
          x = 0..63    64..127    128..191    192..255
y =   0..127    0          1          2           3
y = 128..255    4          5          6           7
ring order: 0 1 2 3 4 5 6 7 | 0 1 2 3 4 5 6 7
```

Tile 0 starts at +Z, then the ring turns towards +X. Increasing local X
advances the heading. The top of **each tile** is up. The native V inset
samples 0.01 to 0.98 within a tile (about rows 1 to 125), with eye height
around local row 68. Make the right and left edges of neighbouring tiles meet,
including 3 to 4 and 7 to 0. For a skyline, taper alpha to zero at the top
of each tile to avoid an opaque rectangular edge over the cap.

## What the three files contain

`sky_builder::build(Options)` is pure and returns `(fsh, bin, txt)` in that
order. File access, change history, resource naming and publication belong to
the caller. The builder does not touch the installation.

* **FSH**: SHPI/GIMX with three uncompressed, single-level ARGB8888 (`0x7d`)
  entries. `st1a` colours the 16 × 16 dome vertices by elevation. Its four
  central vertices use `zenith`. `hzcl` is a neutral white 16 × 2 ring tint
  (top row then bottom row). `horz` is the 256 × 256 atlas. The existing FSH
  writer decodes the result and compares every RGBA pixel before returning.
* **BIN**: 29,148 bytes, version 9. The two cap records, scale, vertical
  extent and tile sequence follow the stock Canyon layout. The ring starts at
  zero turns with no colour rotation. The clear colour is the same in both
  views; its native 0–254 range caps 255 at 254 only in this fallback, not
  in the FSH. The weather tables are constant, with no fog, precipitation,
  lightning or active sun flare. Creating a sky replaces the previous sky's
  weather and sun settings, not just its image.
* **TXT**: a single static `basic` layer per Normal/MEDIUM and HIGH level.
  Both weather regions use `st1a`, no alpha map and `flat` (a reserved word
  for no additional cloud texture). As on the stock tracks, LOW/off has no
  dome layer: expect the clear colour and horizon, not the zenith gradient.
  There are no animated clouds or independent weather-region controls.

## Checks

`cargo test --locked sky_builder::` includes synthetic PNG fixtures with X, Y,
tile number and alpha encoded per pixel, checks both native views, and rejects
oversized, unsupported, corrupt and truncated input. The reader bounds the
input and decoder budget and checks IHDR before allocating any frame buffer.

To compare with original files, read-only, on a machine with a stock game:

```powershell
$env:TRACK_EDITOR_TEST_INSTALLATION = "E:\Games\Need For Speed - Porsche Unleashed"
cargo test --locked installed_canyon_geometry_layers_and_alps_maps_match -- --ignored
```

The fixture compares all 16 UV ranges, both cap records and the parsed layer
settings with Canyon, and the three image block headers with Alps. It uses
the pinned `nfs_formats::sky` and `nfs_assets::texture` readers. These checks
exercise the native data contract; they do not launch the game.
