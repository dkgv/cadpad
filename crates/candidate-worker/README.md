# cadpad-candidate-worker

Pure-Rust candidate geometry worker for the Stage 1 vertical slice behind
Cadpad's private JSON-RPC v1 worker protocol (no OCCT/C++). It evaluates one
active additive primitive per part: `box`, `cylinder`, `sphere`, truncated
`cone`, extruded sketch profiles or full-turn revolved profiles, plus a box
followed by one cut feature (`hole`, `counterbore`, `countersink` or
rectangular `pocket`) or an outward/inward box `offset`, with exact analytic
volume, area, bounds, faces, edges, roles, centroid and centroidal inertia
tensor.
Profiles cover `rectangle`, `circle`, `slot`, `polygon` (including circular
`bulges` arcs), `bezier` and `bspline` loops with optional nested inner loops
(`circle`, `polygon`, `slot`, `bezier` or `bspline` holes). Bezier curves are
evaluated with de Casteljau's algorithm and B-splines (degree 2 or 3, optional
periodic flag) with de Boor's algorithm, sampled to dense closed polygon loops
whose exact area, bounds, volume and mesh follow from the sampled boundary.

The package builds the default worker binary `cadpad-native-worker` together
with the `cadpad-native-worker-candidate` compatibility binary from the same
source, so core discovers the pure-Rust worker as the default producer.

## Run

```sh
cargo build --locked -p cadpad-candidate-worker --bin cadpad-native-worker
target/debug/cadpad-native-worker --cache /tmp/cache --generation gen-1
```

The process reads one JSON-RPC request line from stdin and writes one JSON
response line to stdout. stdout is reserved for protocol lines; diagnostics
use stderr (`CADPAD_PROGRESS ...` lines plus errors).

## Protocol

Requests carry `jsonrpc: "2.0"`, `protocol_version: 1`, the CLI
`worker_generation`, `producer: "cadpad-kernel-0.1"`, `producer_protocol:
"cadpad-native-1"` (optional, validated when present), `revision`, `method`
and object `params`. Responses echo `id` and `revision`, always report
candidate producer/protocol/generation, carry `progress: null`, `logs`,
`logs_truncated: false`, and exactly one of `result` or `error`
(`{code: -32000, message, data: {code, feature, param, entity, reason,
corrective_action, traceback}}`). `build` and `remesh` include
`display_cache_policy`, the SHA-256 of the policy string embedding producer,
kernel, fingerprint format, mesh format and deflection.

Supported methods:

- `build` — evaluates a compiled plan (`plan_version: 1`, `units: "mm"`).
  Each part must contain one active additive primitive (`operation: "add"`):
  - `box`: `params.size: [x, y, z]`, optional `params.at`,
    `params.anchor: "corner" | "center"`. A box part may accumulate further
    box features with `operation: "add" | "fuse" | "cut" | "intersect" |
    "split"` (default `add`): additive/fuse boxes union into one compound of
    axis-aligned solids, `cut` and `intersect` publish exact results, and
    `split` partitions the target along the tool planes while keeping every
    fragment as a separate solid (shared faces keep both solids closed).
    Coplanar boundary cells are merged per original source box face (never
    across distinct boxes), so overlapping unions and cuts publish one planar
    face per connected source-face region while face-contact unions keep the
    separate source faces. Empty boolean results fail with structured
    `BUILD_FAILED` naming the feature. Axis-aligned box compounds publish
    per-solid watertight meshes, summed volume/area/mass properties, union
    bounds, all additive feature roles and `<feature>/surface` roles for
    boolean-created faces; a solid with an enclosed cut cavity reports two
    shells. A following `hole` feature
    (`operation: "cut"`, `params.diameter`, `params.at`, optional `params.axis`
    and `params.through`, default `true`) cuts an exact through hole on a box.
    Multiple distinct z-axis through-hole features accumulate into a multi-hole
    box with exact volume/area, one cylindrical wall face per hole keyed to its
    own `<feature>/wall` role, `<feature>/top|bottom` roles and base
    `x_min|x_max|y_min|y_max|top|bottom` roles; feature insertion/reordering
    keeps each feature's wall role bound to its feature id. Overlapping
    z-axis through holes fail explicitly. `params.depth` without `through`, or
    with `through: false`, makes a blind hole on any solid: it starts at the
    surface under the hole, on the high side for a positive axis and the low
    side for a negative one, and adds a `<feature>/floor` role. Blind holes,
    second holes on other axes and any cut after a machined one are B-rep cuts.
    A box `operation: "cut"` after that hole removes the cylindrical hole when
    the cut box contains the whole cylinder through the full thickness: the
    result is an exact box subtraction with base roles, `<cut>/surface` cut
    walls, and no `<hole>/wall` role. A full-thickness box cut disjoint from
    the cylinder stays exact, publishing the retained `<hole>/wall` plus
    `<cut>/surface`; partial cylinder overlap, tangency, blind cuts that leave
    the cylinder, and cuts that split the solid return
    `UNSUPPORTED_OPERATION` naming the feature.
  - `hole_pattern`: `operation: "cut"` feature on a box taking `diameter`,
    `at` (first centre `[x, y]`), `columns`, `rows`, and positive `spacing_x` /
    `spacing_y` for multi-column/row grids. Builds an exact rectangular
    through-hole grid (4 holes for a 2×2 pattern) with `<base>/x_min|x_max|y_min|y_max|top|bottom`,
    `<feature>/wall` (one face id per hole), `<feature>/top|bottom` and hoisted
    `top|bottom` roles, exact volume/area, cylindrical face inspection and a
    watertight multi-hole cap mesh. Out-of-bounds holes, oversized diameters,
    overlapping holes and zero spacing fail with structured `INVALID_PARAMETER`
    errors on `at`, `diameter` or `spacing_*`.
  - `counterbore`, `countersink`, `pocket`: `operation: "cut"` features on a
    box. `counterbore` takes `diameter`, `counterbore_diameter`,
    `counterbore_depth`, `at` and optional `axis`; `countersink` takes
    `diameter`, `countersink_diameter`, optional `angle` (included, default
    `90`), `at` and optional `axis`; `pocket` takes `size: [x, y]`, `depth`
    and `at` on the top face. Roles under `<feature>/`: `wall`,
    `counterbore_wall`, `countersink`, or `floor|wall|top`.
  - `shell`: `operation: "add"` finish taking `params.thickness` (positive
    finite wall thickness) and optional `params.faces` selector (`top`
    default, `bottom` or `both`). On a box the exact solid is the outer prism
    minus the inner cavity, publishing
    `<base>/x_min|x_max|y_min|y_max|top|bottom`, hoisted `top`/`bottom`,
    `<feature>/inner`, `<feature>/outer`, `<feature>/surface` and
    `<feature>/floor` roles with planar faces and a watertight mesh;
    `faces: "all"` fails `SHELL_FAILED` on `thickness`. On a z-axis cylinder,
    z-axis extrusion/profile or box with vertical outer fillets the same
    uniform inward offset publishes a watertight hollow prism with planar and
    cylindrical faces (concave profile corners offset to arcs) and shell
    roles. A sphere with `faces: "top"` publishes the concentric sphere of
    radius `radius - thickness` with one sphere face. A non-positive
    thickness fails `INVALID_PARAMETER`; a wall that collapses the cavity
    fails `SHELL_THICKNESS_COLLAPSES` on `thickness`.
  - `offset`: `operation: "add"` finish on a box taking `params.distance`
    (positive outward, negative inward), publishing `<feature>/surface` and
    retained base roles.
  - `chamfer`/`fillet` finishes run after a supported solid. Their `edges`
    selector is either a keyword string (`all`, `vertical`, `outer_vertical`,
    `horizontal`, `top`, `bottom`, `x`, `y`, `z`) or a non-empty list of role
    queries `{"between": [roleA, roleB]}`, `{"of": role}`, optional
    `"keyword"`, `"count"`, and per-query `"distance"` (chamfer) or `"radius"`
    (fillet) overrides. Roles are `<feature-id>/<role>` looked up on the
    pre-finish shape. Supported exact cases: chamfer one edge of a box, chamfer
    the top or bottom rim of a box through-hole (conical face, published under
    `<finish>/surface`), chamfer the outer vertical edges of a shelled box
    (planar corner bevels preserving the exact volume and watertight mesh), and
    fillet one concave right-angle outer corner of an extruded profile
    (cylindrical arc). A box fillet with `edges: "outer_vertical"` rounds all
    four outer vertical corners with exact cross-section area
    `w*d - (4-pi)*r^2`, `face planes + cylinders`, `<finish>/surface` roles for
    the four cylinder faces, unchanged bounds and a watertight mesh; it also
    runs after a `hole_pattern` box, preserving the hole walls and roles.
    Further analytic fillets cover one convex box edge, all twelve cube edges
    (planar, cylindrical and spherical patches), one cylinder top rim (torus),
    one box through-hole rim (torus), a top rim over rounded box or extruded
    profiles with exact volume/area formulas and watertight meshes, and three
    unequal corner edges meeting at one vertex (cylindrical and B-spline
    vertex patch). Tangent seam edges fail with `FILLET_EDGE_SMOOTH` on
    `edges`, parallel blends whose radii exceed their face span fail with
    `FILLET_OVERLAP` on `radius`, and missing or over-counted queries fail
    with `EDGE_QUERY_MISSING` / `EDGE_QUERY_AMBIGUOUS` on `edges`; an
    oversized radius fails `FILLET_RADIUS_TOO_LARGE` on `radius`.
  - `cylinder`: `params.diameter`, `params.height`, optional `params.at`
    (base centre, default `[0, 0, 0]`) and `params.axis` (`x`, `y`, `z`,
    `-x`, `-y` or `-z`; default `z`). A following `hole` feature
    (`operation: "cut"`, `params.diameter`, `params.at`, optional `params.axis`
    and `params.through`, default `true`) cuts an exact parallel through hole
    through the full height, coaxial or off-axis. The solid is the cylinder
    minus the cylindrical hole with exact volume
    `pi*(R^2 - r^2)*H`, cylinder bounds, faces
    `<cylinder>/side|top|bottom`, hoisted `top|bottom`, `<hole>/wall` and a
    watertight mesh; the wall face inspects as a `CYLINDER` of radius `r`.
    Differently oriented through holes and through holes not fully inside the
    cylinder cross-section (outside, overlapping or tangent to the outer wall)
    fail explicitly. `operation: "cut"` on a `cylinder` also accepts a
    coaxial through `cylinder` tool and produces the same exact annular
    `CylinderWithHole` solid; the same cut on a box produces an exact
    principal-axis box hole. Two perpendicular cylinders whose axes cross and
    whose finite lengths cover the common solid support `operation: "intersect"`:
    the analytic perpendicular-cylinder intersection publishes the exact
    volume/bounds/mass properties (quadrature for unequal radii, `16r³/3` for
    the equal-radius Steinmetz solid) and a watertight mesh. Cuts, additive
    cylinders/boxes/extrudes and
    threads accumulate onto mixed solids through the compound shape, whose
    watertight shells, summed volume/faces and cut face roles publish as a
    closed solid.
  - `thread`: `operation: "cut" | "add"` feature on a `cylinder`, a coaxial
    `cylinder` + through `hole`, or a compound containing a matching coaxial
    cylinder, taking `diameter`, `pitch`, `length`, `depth`, optional `starts`
    (1–8, default 1), `handedness` (`right` default or `left`), `internal`
    (default false), `at` and `axis`. Models single- or multi-start helical
    grooves with lead `starts * pitch`, exact base cylinder/annulus-minus-groove
    volume, distinct handedness/starts/depth fingerprints, a dense watertight
    grooved mesh and `<thread>/side` roles. External `add` threads raise crests
    above the core radius, add the helical ridge volume and expand bounds to
    the major diameter; internal cuts thread the coaxial bore and internal cuts
    on compounds accumulate as threaded cut tools. Threaded STEP exports keep
    the closed solid, emit `CYLINDRICAL_SURFACE` and `B_SPLINE_SURFACE`
    markers, and round-trip through the metadata descriptor.
  - `step_import`: `params.asset` names a managed STEP asset under
    `source_root/assets/` (safe relative keys only, no traversal) and optional
    `params.component` selects one named leaf. The candidate exporter embeds a
    deterministic `/* CADPAD_STEP_METADATA v1 ... */` JSON descriptor in every
    STEP it writes; import reconstructs the exact analytic box, holed box,
    cylinder, cone, sphere, profiled/filleted box, threaded cylinder or
    compound shape with its
    occurrence names, transforms, colours and hierarchy, publishes
    `<feature>/body` roles and `step_imports[<feature>]` metadata
    (`asset`, `imported_name`, `imported_roots`, `selected_component`,
    `units`, `hierarchy`). Metadata-free external STEP assets are decoded
    through the pure-Rust STEP stack (units, topology, assembly placements)
    into exact boundary geometry with asset-keyed fingerprints, published
    face/edge arrays, watertight meshes and round-trip metadata. Corrupt,
    missing, geometry-free or unsafe assets fail with `STEP_INVALID_SOLID`
    naming the feature.
  - `sphere`: `params.diameter`, optional `params.at` (centre). On a centred
    cube whose half extent is below the sphere radius and whose face diagonal
    exceeds it, `operation: "intersect"` publishes the exact analytic
    cube-sphere solid with volume `4πR³/3 - 2π(R-a)²(2R+a)`, six planar disk
    faces plus one spherical face, exact bounds/mass properties and a
    watertight mesh.
  - `cone`: `params.bottom_diameter`, `params.top_diameter` (may be `0` for
    an apex), `params.height`, optional `params.at` and `params.axis`.
  - `extrude`: `params.profile` (local XY sketch with optional `holes`),
    `params.height`, optional `params.at`, `params.axis` and
    `params.symmetric`. Supports rectangle, circle, slot, polygon with bulge
    arcs, Bezier and B-spline (degree 2 or 3, optional periodic) profiles with
    nested holes; exact volume/area/bounds come from boundary integrals of
    lines and circular arcs, with Bezier and B-spline boundaries sampled to
    closed polygon loops (positive area, exact bounds of the sampled loop).
    Local `axis: x` and `axis: y` map the profile plane onto the requested
    principal axis. Roles: `start|end|side|inner`. With
    `operation: "add" | "fuse"` on an existing box, holed box or compound, a
    touching or disjoint extrusion accumulates as a compound of separate
    solids with summed volume/area/mass properties, union bounds, combined
    face/edge arrays and per-solid watertight meshes; overlapping additive
    extrudes on box geometry fail explicitly, while extrudes on other
    accumulated solids and compound cut tools accumulate generically. With
    `operation: "cut"` on box geometry, `params.through: true` clears the
    existing solid along the axis and `params.until: "top" | "bottom"` stops
    at that existing solid plane; axis-aligned rectangular/rectilinear
    polygon cuts use exact box-cell subtraction and full-thickness circular
    cuts publish an exact through hole. Cut-created faces are named
    `<feature>/surface` (cycles use `<feature>/wall|top|bottom`).
  - `transform`: `params.translate: [x, y, z]`, `params.rotate:
    [rx, ry, rz]` (degrees, about x then y then z), optional
    `params.mirror: "x" | "y" | "z"` and `params.about: [x, y, z]` pivot.
    Applies the exact rigid transform to the accumulated body while preserving
    volume, area, face roles, watertight mesh and a deterministic geometry
    fingerprint.
  - `pattern`: `operation: "add"` on accumulated geometry with `kind`,
    `count` (2–64) and kind-specific placement. `linear` takes `step: [x, y, z]`
    and places copies at `i * step`; overlapping or touching axis-aligned box
    copies fuse through exact box booleans (linear count 3 step 8 on a 10 mm
    cube gives 2600 mm³ and bounds max x 26), while disjoint copies publish as
    a compound of separate watertight solids. `path` takes a tagged `line` or
    `polyline` path and spaces `count` copies evenly along it; disjoint boxes
    remain a compound (count 3 along a 40 mm line gives 3000 mm³ and bounds max
    x 50). `circular` takes `count` (2–64), `center` at the origin, `axis: "z"`
    and a full-turn `angle` (`360/count` default); on an axis-z rectangular
    blade extrusion it records the repeated blades, and a following coaxial
    z-axis `cylinder` plus through `hole` unions them into one exact rotor
    solid with the hub-arc/blade-outside profile, expected volume, hub/blade/
    bore roles and watertight mesh. Circular patterns on boxes or other
    shapes, partial-turn patterns, non-origin centres, non-coaxial hubs or
    bores and overlapping non-box patterns fail with `UNSUPPORTED_OPERATION`;
    zero steps, missing paths, non-positive path lengths and out-of-range
    counts fail `INVALID_PARAMETER`. Pattern geometry fingerprints are
    deterministic.
  - `revolve`: `params.profile`, optional `params.angle` (full `360` turn),
    `params.at` and `params.axis`. Supports rectangle, circle and polygon
    profiles (including holes); the profile radial coordinate maps to radius
    and its second coordinate to the axis. Roles: `start|end|side`.
  - `sweep`: `params.profile` (circular or principal-axis straight profile),
    `params.path` (legacy `[x, y, z]` points, tagged `polyline`, `line`, `arc`,
    `circle`, `helix` or `composite`), optional `params.frame`, `params.twist`,
    `params.reverse`. Circular straight sweeps publish an exact cylinder;
    circular polylines publish one closed analytic cylinder per segment (exact
    elbow bounds and watertight mesh). Tagged `arc` and `circle` paths with a
    circular profile publish exact torus segments (`volume = profile_area *
    path_length`) and a full closed torus (`volume = profile_area *
    2*pi*center_radius`), with planar end caps and `side|start|end` roles for
    partial arcs and a single `side` role for a full circle. A tagged
    `composite` path with circular profile supports connected `line` and `arc`
    segments (including negative arc sweeps): each straight segment is an
    analytic cylinder and each arc segment a torus piece, combined into one
    watertight part with summed volume and mass properties. A tagged `helix`
    path accepts `frame: "radial"` or the default `frame: "auto"` for both an
    axis-aligned rectangular profile and a centred circular profile;
    `frame: "fixed"` is unsupported for helices. The rectangular solid is
    trimmed to the path axial span while the circular tube uses planar end caps
    normal to the radial profile plane; both publish `start|end|side` roles and
    a watertight mesh. The profile must stay clear of the path axis and its
    axial extent must not exceed the helix lead. With `operation: "cut"` on a
    coaxial `cylinder`, the helix becomes a helical groove cut: the threaded
    shaft keeps the cylinder bounds, publishes exact base-minus-groove volume,
    distinct handedness/parameter fingerprints, `>6` faces, a watertight
    grooved mesh and `<sweep>/surface` roles, and STEP round-trips through
    `step_import`. Straight non-circular
    principal-axis sweeps accept `frame: "auto" | "fixed"`, `twist` and
    `reverse` and publish an exact extrusion preserving the profile area.
    Roles: `start|end|side` (plus `top|bottom` for a single segment).
  - `loft`: `params.sections` with `profile` and `at` for coaxial circular
    sections (linear interpolation, optional per-section `scale`). Two sections
    publish an exact truncated cone; more sections publish exact piecewise
    conical frusta. General sections accept `rectangle` or `circle` profiles at
    arbitrary origins with per-section `rotation` (degrees about the section
    normal), positive `scale`, `alignment: "raw" | "center"` and optional
    2D pivot `center`. Matching outline correspondence builds piecewise-linear
    side bands between sampled section outlines with planar end caps, exact
    closed-mesh volume/area/inertia and a deterministic geometry fingerprint.
    Optional `guide` (`polyline` or `line`) with `guide_steps` (1–16, default
    4) inserts intermediate sections sampled along the guide, shifting the
    loft away from the unguided interpolation while preserving section
    endpoints and bounds. Roles: `start|end|side`.
  Occurrences support position and X/Y/Z degree rotation (plus frame rotation,
  mirror and parent composition). Unsupported features return
  `UNSUPPORTED_OPERATION` naming `feature`. Publication includes exact bounds,
  volume, area, `centroid`, `inertia` (3×3 centroidal tensor in mm⁵ with unit
  density, same rotated part-local frame as bounds), face counts/areas/
  perimeters/curved perimeters, face types (`plane=0`, `cylinder=1`, `cone=2`,
  `sphere=3`, `torus=4`), named roles (`box`: `x_min|x_max|y_min|y_max|top|bottom`;
  `cylinder`/`cone`: `side|top|bottom`; `sphere`: `surface`; holed box:
  base `x_min|x_max|y_min|y_max|top|bottom` plus hole `wall|top|bottom`, with
  unqualified `top`/`bottom` hoisted from planar caps (multi-hole boxes keep a
  separate `<feature>/wall` role per distinct hole feature); feature boxes add
  `wall|counterbore_wall|top|bottom`, `wall|countersink|top|bottom`,
  `floor|wall|top`, or `surface`; `extrude`:
  `start|end|side|inner`; `revolve`: `start|end|side`), `feature_kinds`,
  dimensions, topology, `geometry_fingerprint` (`cadpad-brep-v1-no-display-v1`,
  `cadpad-kernel-0.1`) and, unless `generate_mesh: false`, a `cadpad-mesh-v2`
  display mesh. A declared reference with `expected: "one"` that matches no
  role fails the build with `REFERENCE_UNRESOLVED` naming the reference id,
  after geometry has been evaluated, and leaves the last built model intact.
  The reply's `cache` reports per-part-definition `solid_hits`/`solid_misses`.
  Shapes are cached by geometry fingerprint, so pose-only and unrelated-part
  rebuilds hit while changed geometry misses; when `params.solid_cache` is
  supplied, the fingerprint index is shared across worker processes.
- `remesh` — rebuilds the last model's display meshes at `params.deflection`
  (`0 < deflection <= 0.1`, default `0.1`) with new policy and content-addressed
  buffers. `params.reuse_meshes` maps geometry fingerprints to previously
  published meshes: compatible format, policy and tolerance offers reuse their
  buffers (re-posing them when the occurrence frame changed, with mirror
  winding flips), while incompatible, missing or unreadable offers retessellate.
  Logs report `mesh_hits=H mesh_misses=M mesh_transforms=T`. Curved primitives
  choose circle segments from radius and deflection (at least 12 segments,
  capped at 512, inscribed chordal error within the deflection budget).
- `inspect` — reads `part:N`, `face:0..face_count-1`, `edge:0..edge_count-1`
  for a published occurrence, returning part/face/edge properties (face
  `surface_type: "PLANE" | "CYLINDER" | "CONE" | "SPHERE" | "TORUS"`, plane
  normals, cylinder/sphere/torus radii, areas; edge
  `curve_type: "LINE" | "CIRCLE"`, circle radii, lengths) and a simple
  `query: "section"` (whose radial range excludes samples at the axial end
  planes, matching the reference worker), `query: "distance"` (exact
  world-space GJK distance and witness points between two part entities,
  `accuracy: "exact"`, `units: "mm"`) and `query: "interference"`
  (`interferes`, `overlap_volume`).
- `resolve_features` — resolves role/history references against the built
  model feature map (`resolved`, `missing`, `ambiguous`, `missing_part`).
- `validate` — confirms a built model exists (`{valid: true, revision}`).
- `export` — binary STL or deterministic minimal AP214 Part 21 STEP for the
  selected occurrences. STEP writes one separate shared-vertex, shared-edge
  closed `MANIFOLD_SOLID_BREP` per occurrence (two occurrences export at least
  two solids) with exact world placement and units, plus a valid STEP comment
  carrying the exact geometry/assembly metadata consumed by `step_import`.
- `evaluate_plan_chunk` — rest-state `requirements-eval-v1` measures in world
  coordinates: `extent`, `volume`, `area`, `diameter`, `radius`, `length`,
  `valid_solid_count`, `gap`, `min_clearance`, `distance`, `clearance_along`,
  `overlap_depth`, `contact_area`, `outside_volume`, `diameter_difference`,
  `profile_size`, `profile_centre`, `axis_offset`, `axis_angle`,
  `interference`, `mount_features` (planar faces with circle openings and
  part boxes) and `thread_protrusion` (occurrence `fastener.mates` against
  exact fastener geometry). Feature filters resolve published role entities
  such as `{"part": "b", "feature": {"kind": "explicit", "name": "feat:b/side"}}`.
- `thumbnail` — binary STL bytes base64-encoded per built occurrence under
  `{"parts": {name: base64}}`, optionally filtered by `params.instance_id`.

## Display mesh

Buffers are written as content-addressed `<sha256>.bin` files in `--cache`
with descriptors `{handle, sha256, bytes}`: `vertices`, `normals`, `triangles`,
`triangles_per_face`, `face_types`, `edges`, `segments_per_edge`, `edge_types`
and `obj_vertices` (alias of `vertices`). Faces emit outward-wound triangles
with outward vertex normals; planar caps and box faces are triangulated by
fans or ear clipping with hole bridges, curved faces by deflection-sized rings,
and a box top/bottom pierced by a through hole is triangulated as an annulus
matching the cylinder wall. Extruded profiles triangulate caps with their
holes and sweep each line or arc boundary into planar or cylindrical side
faces; revolved profiles sweep boundaries into planar, cylindrical, conical or
toroidal faces with shared angular sampling. Circle edges emit sampled
polylines with circle type `1`; straight edges emit one segment with line type
`0`. Sphere and closed torus profiles have no boundary edges. The STL of each
closed primitive and profile solid is watertight. `mesh_frame` is the 9-float
row-major linear pose rotation applied to the buffers. Only mesh buffers and
exports are written to the cache; exact models live in memory for the worker
lifetime (plus optional tiny fingerprint index entries in `params.solid_cache`).

## Check

```sh
cargo test --locked -p cadpad-candidate-worker
```
