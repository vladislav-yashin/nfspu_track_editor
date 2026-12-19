## Decisions

Split only between complete triangle units and keep adjacent doubled faces together. Never reorder through a draw, material or placement boundary. This protects blend order even when a method name alone cannot prove opacity. Coalesce only adjacent windows with equivalent draw metadata. End a sufficiently populated local window on a large horizontal jump; fill already dispersed windows up to the format cap instead of exploding the number of draws. Keep compact and dispersed groups separate within bounded article counts.

Intern identical transformed position tuples per draw, independently of corner UV and diffuse data. Do not change the shading policy for baked visuals. Preserve the existing generated road and physics path. Compute padded article boxes, centres and enclosing spheres from emitted geometry, never from unused source vertices. Confirm the staged descriptors with the production verifier.

## Verification

Fixture tests cover order-sensitive transparency, two-sided faces, transformed bounds and limits. Compare a staged, real mixed package to a prior working export by oriented corner sequence, materials, texture bytes and gameplay resources. Native performance remains a separate player test, not a result inferred from counts.

## Large mixed circuit observations

The staged visual CRP (SHA-256 prefix `1E30D296`) retained all 2,063,144 oriented triangles while reducing draws from 68,965 to 29,346. All 12 independent semantic comparisons passed. A separate x86 D3D11 harness matched all 20 pixel hashes across five fixed viewpoints, main and mirror, 1× and 4× MSAA.

The player confirmed a noticeable improvement on a live Enhanced drive with this export. The same accelerated loader submitted all 3,502 observed mirror passes to the GPU. The average of the main/early request-interval window medians was 9.76 ms, versus 34.84 ms in a prior run with bounds-only tightening. These were different driving samples, not a controlled FPS measurement. This does not verify every camera, track switch or engine.
