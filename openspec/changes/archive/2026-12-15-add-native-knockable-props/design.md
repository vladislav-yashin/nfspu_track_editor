## Native runtime contract

The installed Skidpad library `CONE` is the verified donor. The original game
registers its FourCC as `kSmackable` in `GameData/Track/animdefs.txt`; scripts
and physics are not replaced. A race placement is a world CRP article using
the native instance flags (`0x601`) and local preview/vertex data from the donor.
The donor's uniform size is baked into the local vertices and bounds, so the
instance transform carries only rotation and translation. No GEOM SCN, EDG or
simulation collision record is authored for the cone.

The original PC world spawn looks up the placed article's FourCC in a separate
library table before constructing the collider. One matching `0x8000` library
article is exported per tag and reused by every instance. It supplies the
collider's local points. An existing stocked or baked cone library is preserved;
new placements use its matching fixed local size. Duplicate or incompatible
same-tag library entries are rejected instead of replacing existing physics.

New native articles are emitted after static layout generation, before the
non-article CRP root siblings, with the original metadata and material binding
revalidated. Stock-equivalent textures/materials are reused when possible;
otherwise the exporter uses a free texture key rather than overwriting one.
Names never use the Track Loader static accelerator prefix. Existing assets
are retained and redistributable packages include only what they reference.
