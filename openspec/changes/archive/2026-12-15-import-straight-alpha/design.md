## Decisions

The material state, not the name of a mesh, selects the path. Only an unambiguous single-pass profile with normal straight-alpha blending, no shadow bias, view culling and proven texture/vertex stream slots is suitable. The original game may use the same FullAmbient profile for a cutout and a blended texture. The binary format does not preserve a glTF enum. Do not invent private driver flags or store metadata in unused bytes. Report native alpha testing, depth writes and sorting limitations rather than promising glTF parity.

The preview draws opaque and masked geometry first, then straight-alpha geometry with depth testing but no depth writes. Preserve transparent source runs and avoid counting reversed faces twice. Do not let new blend state leak to the next egui or off-screen draw. The same image may need different pixel data when opaque and translucent materials share it. Bound retained variants, account for them in splitting and preserve source identity for compatible uses. Bake non-unity factors into local textures in linear RGB and straight alpha. Reject per-vertex opacity and explicit track-texture substitutions that would discard a required factor.

## Verification scope

A local 117,820,872-byte mixed-mode circuit GLB passed inspection at revision 0 (519 materials including 122 BLEND), import at revision 1, whole-import undo and redo, and Enhanced staging over an isolated local MCP endpoint. An independent decoder compared the source against all 2,075,072 exported oriented triangles, including reverse faces, position/UV bits, material texture, method and order. The top-level bytes of all 141 PNG-derived entries matched after the intended opaque-alpha and BGRA conversions, including 3,636,522 intermediate-alpha pixels used by blended materials. For the other 351 JPEG entries only dimensions, alpha and mip layout were checked, not independent RGB decode. The pre-existing ZIP directory-size defect is tracked separately: these checks verified the individual staged payloads by CRC, not installation. No in-game result or screenshot comparison is implied.

### Enhanced driving confirmation

The later Nord Eifel one-file MCP import and Enhanced export inspected
544 materials, 122 with BLEND, and staged a publishable package. For the
installed combined build, the verified FSH is SHA-256
392860f1a118b7bd5f915dee8a2ec898229c1eb142d1230b4fd3fbdbc7478286.
Comparing its 686 texture records to the unmodified editor export found
one changed record, i09v (ROADPOWDER), not the fences. Separate seam, sky
and baked-lighting work does not test the original untouched package; it
does preserve the exported fence textures exercised here. On 2026-12-15
the driver confirmed fence transparency in motion in both the main view
and the rear-view mirror in Enhanced. This is not a claim about a
different renderer or arbitrary glTF material parity.
