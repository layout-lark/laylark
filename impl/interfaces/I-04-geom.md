# I-04 Exact geometry kernel, v0 and v1

| | |
| --- | --- |
| Status | frozen v0 |
| [v1 additions](#v1-additions) | frozen v1 |
| Provider | W03, `laylark-geom` (L2) |
| Consumers | W06 comparison, W11 layout, W15 evaluation, W16 view, W21 checks, W24 import |
| Dependencies | [I-00 diagnostics](I-00-diagnostics.md), [I-02 exact numbers](I-02-numbers.md) |
| Public Rust API | [crate exports](../crates/laylark-geom/src/lib.rs), [region operations](../crates/laylark-geom/src/operations.rs), [offsets](../crates/laylark-geom/src/offset.rs), [canonical views](../crates/laylark-geom/src/canonical.rs), [splitter and JSON signatures](../crates/laylark-geom/src/interface.rs) |
| Executable contract | [consumer tests](../crates/laylark-geom/tests/interface_v0.rs), [canonical JSON examples](../crates/laylark-geom/tests/data/i04-v0.jsonl) |
| Sources | [spec chapter 6](../../docs/spec/06-geometry.md), [chapter 9](../../docs/spec/09-readback.md), [E.1](../../docs/spec/appendix-e-delivery.md), [evaluation record §2.1](../../docs/design/eval-record.md) |

W06 can run its per-layer comparison against v0. An empty **successful** XOR is
the test for equal regularized point sets (19.2.1). W06 owns the layer grouping, record-level
comparisons and the conversion from decoded GDS coordinates into a common exact unit.

For one structurally valid BOUNDARY, `Region::from_boundaries(ctx, &[xy])` has three
geometric outcomes. A nonempty result contributes to its layer's region. A successful
empty result (zero area) and a winding rejection (`E6-1`) both send that single record to
field comparison under 19.2.1. Resource aborts, other diagnostics and development
`NotImplemented` errors propagate independently.

For orthogonal unit-scale `flat` comparison, W06 can apply `Transform` and
`RecordShape::transformed` under its geometry budget. W06 composes reference chains,
expands AREFs and charges its external buffers. Signed record PATH widths survive those
transforms. I-04 v1 provides full PATH classification and region conversion. The
comparator distinguishes inputs outside its exact flattening scope from resource aborts
and development stubs.

```rust
use laylark_geom::{GeomContext, GeomResult, Region};

fn same_layer(ctx: &mut GeomContext, a: &Region, b: &Region) -> GeomResult<bool> {
    a.xor(ctx, b)?.is_empty(ctx)
}
```

### Values, units and ownership

A point has two `laylark_num::Num` coordinates in caller units (μm at the language boundary).
Values may lie off the placement grid. The kernel has no layer, cell, DBU, net or host state.
The caller supplies limits and owns the results; borrowed point sequences retain their order.

| Value | Construction and observation |
| --- | --- |
| `Point`, `Box2` | `Point::new(x,y)`; numeric lexicographic order compares x, then y. `Box2::new(ctx,a,b)` normalizes each axis. It exposes `lower_left`, `upper_right`, the four extrema, `width`, `height`, `cx`, `cy`, `center` and `is_degenerate`. A box is its own bbox, including when one extent is zero. |
| `Polygon` | `Polygon::new(ctx,pts)` strips exactly one terminal closure sentinel and requires at least three remaining points. `points()` retains the stored order, repeated visits, winding and collinear vertices. Conversion to a region performs the winding check. |
| `Path`, `Text` | `Path::new(ctx,pts,width,pathtype,bgnext,endext)` and `Text::new(ctx,position,text)` preserve centre-line points or the registration point. `PathEnd` encodes 0, 1, 2 and 4. Text's geometric bbox is a point box. |
| `RecordShape` | `from_xy(ctx,kind,pts,common)` covers BOUNDARY, BOX, NODE and PATH; `from_text(ctx,pos,content,fields,common)` covers TEXT. XY, record kind, omitted fields, ordered properties and string/bytes identity survive construction. `xy_bounds` returns the stored-position extrema; a PATH's outline bbox depends on its classification. |
| `Orient`, `Transform` | `R0, R90, R180, R270, MX, MXR90, MY, MYR90` follow 6.4.3. `Transform::new(orient,dx,dy)` and `apply(ctx,p)` compute `O(p)+(dx,dy)`. `inverse(ctx)` maps parent to local coordinates. Pure translation uses `R0`; pure orientation uses zero offset. `transformed(ctx,&t)` preserves the source shape type. Section 6.4.3 governs TEXT record field composition. |
| `Region`, `CanonicalRegion` | `Region::default()` is empty. A region denotes the closure of its interior. `contours(ctx)` materializes an owned canonical value whose equality compares the complete point set. Cloning the canonical value shares its point and range tables. |

The [exact primitives](../crates/laylark-geom/src/exact.rs) are ready.
`cross(ctx,a,b,c)`, `dot(ctx,a,b,c)` and `signed_double_area(ctx,ring)` return
`GeomResult<Num>`. `intersect_segments(ctx,a,b,c,d)` returns
`GeomResult<SegmentIntersection>`: `Disjoint`, `Point(p)` or `Overlap(lo,hi)` in numeric
lexicographic order. Endpoints and degenerate segments take part in the closed-segment test.

### v0 operation surface and availability

The signatures below use `ctx` for `&mut GeomContext`, `R` for `Region` and `Result<T>` for
`GeomResult<T>`. Instance operations take `&self`. All listed operations are callable.

| Rust operation | Result and contract | Draft |
| --- | --- | --- |
| `R::from_box(ctx, Box2)`, `R::union_all(ctx, &[Box2])` | `Result<R>`; zero-area boxes contribute nothing. Batch and continuous unions give the same canonical value. | Ready |
| `R::from_polygon(ctx, &Polygon)`, `R::from_boundaries(ctx, &[&[Point]])` | `Result<R>`; the latter reads separate closed XY sequences (each 4..8191 points including closure), validates each winding and unions the resulting regions. | Ready |
| `R::from_components(ctx, &[ContourInput])` | `Result<R>`; each input borrows an open outer ring and a slice of open hole rings. Validate all windings of each group together per 6.3.7, then union the groups. | Ready |
| `union(ctx, &R)`, `R::union_regions(ctx, &[R])` | `Result<R>`; regularized union (language `|`) and its bulk form for already constructed regions. | Ready |
| `intersection(ctx, &R)`, `difference(ctx, &R)`, `xor(ctx, &R)` | `Result<R>`; regularized intersection (language `&`), ordered difference (language `-`), and exact symmetric difference for W06. Line- or point-only intersections regularize to empty. | Ready |
| `contours(ctx)`, `is_empty(ctx)` | `Result<CanonicalRegion>`, `Result<bool>`. The canonical value exposes `components()` as borrowed views and `edges()` as directed `(&Point,&Point)` pairs. | Ready |
| `components(ctx)` | `Result<Vec<R>>`, one independently usable region per interior component in canonical order (6.6.1). | Ready |
| `bbox(ctx)`, `area(ctx)` | `Result<Option<Box2>>` (empty gives `None`), `Result<Num>` (sum signed double areas, halve once; empty gives zero). Bounds and areas stay exact. | Ready |
| `contains_point(ctx,&Point)`, `contains(ctx,&R)`, `intersects(ctx,&R)`, `touches(ctx,&R)` | `Result<bool>` per 6.5.2. Containment includes the boundary. Intersection needs interior overlap. Touching needs boundary contact and disjoint interiors. | Ready |
| `transformed(ctx, &Transform)` | `Result<R>` for Region; re-canonicalize after transforming. Basic and record shapes preserve the original point order. | Ready |
| `fill_holes(ctx)` | `Result<R>`; fill each component's bounded voids and take the regularized union (6.4.7). | Ready |
| `grow(ctx, dx: &Num, dy: Option<&Num>)`, `shrink(ctx, dx, dy)` | `Result<R>` on Region, `Result<Box2>` on Box2. Both distances are nonnegative; `None` uses dx for both. Expand by the axis-aligned rectangle of half-extents (dx,dy); shrink by the dual erosion and regularize. A region may shrink to empty. | Ready |
| `visit_boundaries(ctx, emit)` | `Result<(), E>` where `E: From<GeomError>` and `emit: FnMut(&[Point]) -> Result<(), E>`. See below. | Ready |
| `GeometryRef::to_json(self, ctx)` | `Result<String>`, the UTF-8 envelope specified below. | Ready |

Section 6.2.3 admits polygon windings wholly in {0, +1} or wholly in {0, −1}, including a
keyhole with cancelling bridge edges. Mixed signs or magnitude greater than one give `E6-1`
on direct conversion. A contour input with fewer than three points gives `E6-3`; malformed
closed BOUNDARY XY gives `E6-6`. W15 dispatches explicit `region(boundary_rec)` to
`from_boundaries`; text, NODE and record-level BOX have no area (`E6-4`).
For Box2 offsets, check degeneracy (`E6-8`), then the parameters
(`E6-5`), then collapse under shrink (`E6-8`); include the box, dx and dy for `E6-8`.
W11 applies the distinct chapter 9 window and readback diagnostic rules.

### Contour, edge and record order

1. Form components as closures of the open interior components. A common positive-length side
   connects interiors. A shared isolated point leaves them separate. Empty space around each
   component includes its boundary, so two voids meeting at one point form one hole. A C-shape
   pinched against itself at one point opens to the exterior there.
2. Keep filled area on the left. Pair each incoming edge with the first outgoing edge clockwise
   from its reverse ray through the interior sector. Remove consecutive duplicates and ordinary
   same-direction collinear intermediates; preserve every visit to a self-contact.
3. Outer rings are counterclockwise and holes clockwise. Rotate to the lexicographically least
   whole cyclic sequence of (x,y) vertices. Sort holes by that sequence and blocks by
   `(xmin,ymin,xmax,ymax,outer,holes)`. A `Component` borrows its bbox and open outer ring;
   `holes()` borrows open hole rings. Edges visit outer then holes, including last→first
   separately for each ring.
4. `BOUNDARY_SPLITTER = "laylark-proto-keyhole/1"`. In component order, bridge the first
   connectable remaining hole in canonical order to the current polygon. Among visible pairs use
   (exact squared length, hole vertex index, current polygon vertex index). Both endpoint cones,
   obstacle intersections and midpoint winding follow the [reference splitter](../../prototype/laylark/geom/split.py).
   Walk every bridge in both directions. `MAX_BOUNDARY_POINTS = 8191` includes the closing point.
   For an overlong open walk of length n, try internal diagonals by
   `(abs(offset − floor(n/2)), offset, start_index)`; visit the first subwalk before the second.
   Emit only existing canonical vertices. The union of emitted closed records equals the input.
5. Empty regions emit zero records. Each callback borrows one complete closed XY for its call.
   Stop at the first kernel or sink error. A caller that publishes output atomically stages
   successful callbacks until completion. W04 encodes GDS bytes; W11 applies placement and grid
   checks. When flattening, W11 transforms each previously emitted record in order (9.4.2).
   Changes that alter the split records require a new algorithm version.

### Diagnostics and resource callback

`GeomResult<T> = Result<T, GeomError>`. The non-exhaustive enum distinguishes
`Diagnostic(Box<Diagnostic>)`, development `NotImplemented { operation: &'static str }`
and `SplitterInvariant(&'static str)`. The last signals an internal failure to bridge or
split a canonical component; consumers propagate it and keep the input for reproduction.
`diagnostic()` and `into_diagnostic()` return `Option`. W11/W15 attach the source and execution
context. A language error has I-00 kind `Error`; exceeding a limit has kind `ResourceAbort`
and a `limit:*` code. The development-only unsupported result maps to exit 3 at the application
boundary. The documented operation strings match the qualified Rust function names.

`GeomContext::new(GeomLimits)` applies inclusive `u64` limits for work, materialized vertices,
live logical scratch bytes and exact-number bits. `usage()` returns a copy of `GeomUsage`
(work, vertices, rectangle events, coverage-tree visits, general candidate pairs, distinct cut points per edge, peak scratch bytes and maximum number
bits). Wide integer `requested` and `limit` extras are E.1 exact integers, including a rejected
sum above `u64::MAX`. Capacity failures use `limit:geometry-capacity`.

`GeomContext::with_budget_hook(limits, hook)` accepts an owned
`FnMut(GeomUsage) -> bool + Send + Sync + 'static`. After local limit checks and before committing a
charge, the hook sees the proposed cumulative job counters, including any new high-water mark.
Returning false vetoes that charge with `limit:geometry-budget`. Earlier accepted charges stay
visible. Scratch reservations are released on normal return and on errors; a peak stays
recorded. The callback is synchronous, runs on the calling thread, and should use deterministic
decisions when reproducible limits are required. The default context has no hook. Geometry
values can be shared by independent jobs; each job owns its context and scratch space.

### Wire format

Standalone values use this compact JSON envelope, with keys in the order shown:

```json
{"schema":"laylark-geometry","schema_version":"1.0-draft","kind":"point","value":[{"num":"9007199254740993","den":"1","text":"9007199254740993"},{"num":"-3","den":"2","text":"-1.5"}]}
```

E.1 encodes every coordinate, distance, angle, width and magnitude as
`{"num":"p","den":"q","text":"t"}`. Use reduced decimal integer strings, q positive, and the
I-02 canonical text (`1/3` or `-1.5`, for example). A point is [x,y]. A point sequence retains
its supplied order and all repeats. Region payloads are arrays of `{"outer":[points…],"holes":[rings…]}`
in canonical order, including `[]` for empty. Embedding a value uses the payload directly.

| Envelope kind | Payload and key order |
| --- | --- |
| `number`, `point`, `points` | An exact scalar, a point, or an ordered array of points. A BOUNDARY XY sequence includes its closing point. |
| `box`, `polygon`, `region` | [lower_left,upper_right]; the stored polygon point array after stripping one input sentinel; the canonical component array. |
| `path`, `text`, `transform` | Objects with keys (pts,width,pathtype,bgnext,endext), (pos,string), and (orient,offset), respectively. Orient is one of the eight names above. |
| `boundary_rec`, `box_rec`, `node_rec` | (pts,elflags,plex,props). Record XY is unchanged. |
| `path_rec` | (pts,width,pathtype,bgnext,endext,elflags,plex,props). |
| `text_rec` | (pos,string,presentation,pathtype,width,reflect,abs_mag,abs_angle,mag,angle,elflags,plex,props). |

The plain text shape carries a JSON string. Record TEXT and PROPVALUE follow the
[I-05 logical byte rule](I-05-evidence.md). A valid NUL-free UTF-8 sequence, including
empty, uses `{"utf8":"…"}`. An embedded NUL or invalid UTF-8 uses `{"bytes_hex":"…"}`
with two lowercase digits per byte. Both language `"A"` and `b"A"` encode as
`{"utf8":"A"}`. Readers also accept `{"bytes_hex":"41"}` for this value. The envelope
round-trips logical bytes. `RecordString` retains the language type in memory; a caller
that needs to persist that type carries it in separate metadata.
Emit optional fields as `null` when absent.
Keep explicit zero, false, and the order of [attribute,value] property pairs. An omitted
property list differs from an explicit empty array. Record flags, pathtype, plex and property
numbers are JSON integers; reflection and absolute flags are booleans. Emit UTF-8 without BOM,
whitespace or trailing LF. Escape quote and backslash, use JSON's short control escapes where
available and lowercase four-digit Unicode escapes for remaining U+0000…001F. The
[JSONL vectors](../crates/laylark-geom/tests/data/i04-v0.jsonl) use LF between envelopes.
The first five lines give the scalar 1/3, the point above, a closed triangle XY sequence,
the empty region, and a counterclockwise rectangular outer with one clockwise hole. Line 6
shows the stored polygon from a double-closed triangle input `[A,B,C,A,A]`: construction strips
one sentinel, leaving `[A,B,C,A]` (6.2.2).

### Scope and review

v1 adds P1–P7 path classification and the dependent path-to-region and outline-bbox operations,
Euclidean measurements and predicates, exact quadratic-surd sign tests and lazy per-layer
spatial indexes. W11 owns hierarchy, grid policy and flattening; W15 owns language dispatch.
W06/W11/W15/W16/W21/W24 review the signatures, orders, resource and wire contracts for two
working days before a separate freeze PR. See the [v1 review checklist](#v1-review-checklist).

## v1 additions

These additions preserve every v0 signature and wire value. The tables below use the v0
conventions for `ctx` and `Result`. An edge is a pair `(&Point, &Point)` in traversal order.
Lengths and grid steps use the caller's coordinate units. Squared distances use squared units.

### Available in PR1

| Operation | Result | Meaning |
| --- | --- | --- |
| [`quadratic_sign(ctx, a, b, s)`](../crates/laylark-geom/src/measure/root.rs) | `Result<i8>` | Sign of a + b√s for three borrowed `Num` values. Returns −1, 0 or 1. Requires s > 0 (invalid domain gives `E2-3`). Opposite signs compare a² with b²s, including exact cancellation (9.3.4, F.1.5). |
| [`Path::classify(ctx)`](../crates/laylark-geom/src/path.rs) | `Result<PathClass>` | First match in 6.2.5, enum variants `P1` through `P7`. |
| `RecordShape::path_class(ctx)` | `Result<Option<PathClass>>` | `Some` for PATH with missing fields evaluated as zero, `None` for all other records. |
| [`edges_face(ctx, e, f, side)`](../crates/laylark-geom/src/measure/segment.rs) | `Result<bool>` | Strictly negative direction dot product and mutual strict left (`Facing::Inner`) or right (`Facing::Outer`) endpoint tests (6.5.5). |
| `segment_distance_squared(ctx, e, f)` | `Result<Num>` | Minimum squared distance of two closed segments, including point segments. Contact gives zero. |
| `segment_distance_cmp(ctx, e, f, d)` | `Result<std::cmp::Ordering>` | Compare Euclidean distance with the **linear** threshold `d: &Num`. Equality meets a minimum-distance rule. |
| [`a.min_distance(ctx, &b, mode)`](../crates/laylark-geom/src/measure.rs) | `Result<Option<Num>>` | Minimum between two closed regions, zero for overlap, containment or contact. Either empty yields `None`. |
| `r.min_width(ctx, mode)`, `r.min_space(ctx, mode)` | `Result<Option<Num>>` | Minimum for inner or outer facing edge pairs over all canonical rings. No pair yields `None`. A measured zero yields `Some(Num::ZERO)`. |
| `a.encloses(ctx, &b, d)` | `Result<bool>` | Containment and boundary separation ≥ d. Empty b succeeds. Both threshold APIs require d ≥ 0 (`E6-5`), checked before empty cases. |

Classification reads original XY without mutating points, source fields or field presence.
Negative record width precedes round caps, which precede zero width and a walk with no
segment. Adjacent repeats are skipped and consecutive collinear runs merge only in the
same direction. Exhaustion of a single run includes exact equality (P4). A Manhattan
walk or single rational-length segment is P5. A single irrational diagonal is P6. All
remaining walks are P7. An out-and-back diagonal therefore remains P7.

`Measure<'a>` is `Exact` (default), `Floor(&'a Num)`, `Ceil(&'a Num)` or `Round(&'a Num)`.
`Measure::from_args(grid: Option<&Num>, rounding: Option<&str>)` returns `Result<Measure>`.
Both absent select exact measurement. One absent gives `E3-8`. An explicit pair needs
a positive grid and one of `floor`, `ceil`, `round` (`E6-5` otherwise). W15 handles
argument binding, promotion and any permissive-mode defaults before this call (6.5.7).
Measure the winning square only. Exact mode requires a rational root (`E6-7` otherwise).
Grid rounding compares exact squares and rounds a tie up. For example, √2 with step
1/1000 gives 1.414 for floor and round, 1.415 for ceil. I-02 already provides the
standalone `sqrt_floor_to` and `sqrt_ceil_to` operations for 6.4.6.

For [W21](../../docs/spec/appendix-b-assertions.md), filter pairs with `edges_face`
where the rule requires it and `segment_distance_cmp(...)? == Ordering::Less`.
Chapter 6 measurements include adjacent pairs. The checker owns same-ring adjacency
exclusions, visibility, artificial window edges, rule-specific selection and markers.
For [connectivity](../../docs/spec/15-connectivity.md), apply each rule's stop and
within masks before splitting via v0 `components`. Closed point contact can attach a pin.
It does not bridge conductor interiors. W21 owns the graph and pin policy.

### Path outlines available in PR2

[`PathOutline<'a>`](../crates/laylark-geom/src/path/outline.rs) borrows the original XY
and fields, keeps the first matching class and holds no job state. Its methods recheck
the input against the supplied context, so a caller can reuse the view under a tighter
budget. All operations below use the same exact coordinate system for the path and window.

| Rust call | Result and use |
| --- | --- |
| `path.outline(ctx)`, `record.path_outline(ctx)` | `Result<PathOutline<'_>>` and `Result<Option<PathOutline<'_>>>`. Non-PATH records return `None`. The view's `class()` returns `PathClass`. |
| `view.to_region(ctx)`, `Region::from_path(ctx, &path)` | `Result<Region>`. P3/P4 give the empty region. P5 gives the exact regularized union, possibly empty after endpoint trimming. P1/P2/P6/P7 give `E6-2`. |
| `Region::from_record(ctx, &record)` | Explicit conversion under 9.1.4. PATH follows the same table. BOUNDARY uses the v0 winding check. TEXT, NODE and pass-through BOX give `E6-4`. |
| `view.bbox(ctx, grid)`, `path.bbox(ctx, grid)`, `record.bbox(ctx, grid)` | `Result<Option<Box2>>` for the geometry value (6.5.1). `grid: Option<&Num>` is consulted only for P6. Non-PATH records return the stored-position extrema, including spikes. The existing `xy_bounds` always measures raw positions. |
| `view.p6_corners(ctx)` | `Result<Option<SurdRectangle>>`. P6 returns four exact corners in [9.3.4](../../docs/spec/09-readback.md) order. Other classes return `None`. Each `SurdCorner` denotes `base + coefficient * sqrt(radicand)` componentwise. The shared `Num` radicand is s and the coefficient is V/s. |
| `view.intersects_interior(ctx, &window)` | `Result<bool>` for a rational `Region`. P2 and P6 test the true outline. P5 tests its regular area. P3/P4 always return false. P1/P7 have undefined outlines and give `E6-2`. Boundary-only contact returns false. |

For a geometry bbox P1/P7 give `E6-2`, while P3/P4 and an empty P5 give `None`.
P2 expands the centre-line extrema by half the width on each side. At zero width,
the bbox is absent only if all points coincide. P5 uses exact rational extrema. P6
rounds the actual corners outward to GRID. A missing P6 grid gives `E3-11` and a
nonpositive grid gives `E6-5`. The structure's outer rounding and `E8-9` policy belong
to W11. Polygon and BOUNDARY structure bounds come from their regularized area.

#### W11 placement and readback

For [8.3.6](../../docs/spec/08-placement.md) the caller must remember whether any
same-layer negative was placed, even if the union is empty. With a negative placement,
P1/P2/P7 give `E8-4` unconditionally. For P6, use the following test on either kind of
path and raise `E8-5` on true. Otherwise keep the native PATH and its original XY.

```rust
use laylark_geom::{GeomContext, GeomResult, PathClass, PathOutline, Region};

fn p6_cut(ctx: &mut GeomContext, view: PathOutline<'_>, negative: &Region) -> GeomResult<bool> {
    debug_assert_eq!(view.class(), PathClass::P6);
    view.intersects_interior(ctx, negative)
}
```

For P5, W11 clips ordinary paths using the region and rejects a record path only
on interior overlap. P3/P4 contribute no area. Negative placement itself requires
a convertible shape (8.3.5). Keep resource aborts distinct from placement diagnostics.

For area readback, short-circuit empty windows first. A positive-width P2 or a P6
triggers `E9-2` for an unbounded query or a true interior hit. A zero-width P2 contributes
no area even for an unbounded query. Pass a finite box through `Region::from_box`.
The caller handles undefined outlines and reference transforms under 9.3.

### Grid sites available in PR3

[`r.grid_sites(ctx, size, pitch, origin)`](../crates/laylark-geom/src/grid.rs)
returns `Result<Vec<Box2>>`. All three arguments after the context are `&Point`.
W15 converts the receiver to a region (6.6.4), promotes scalar size and pitch to
equal pairs, supplies the default origin (0,0) in the current coordinates and tags
the result as `list[Box]` even when empty. W15 also owns language formatting (6.2.8).
All size and pitch components must be positive (`E6-5`, checked before emptiness).

The lower-left corner is origin + (i × pitch.x, j × pitch.y), with signed integer
indices of arbitrary precision. An accepted box must lie in the closed solid.
Boundary contact is allowed. A hole strictly inside the candidate disqualifies it.
Results are in ascending (y,x) order across all components. No placement or grid
snapping follows enumeration. The grid is independent of GRID and DBU.

### Edge witnesses available in PR3

The [witness functions](../crates/laylark-geom/src/witness.rs) use borrowed edges
`(&Point, &Point)`. All projections for a pair use the **same first edge** as axis.
For an axis (a,b), the scalar coordinate is t = p · (b − a), in squared coordinate
units. Reversing the axis negates t. No length normalization or square root is used.

| Rust operation | Result and contract |
| --- | --- |
| `closest_points(ctx, e, f)` | `Result<(Point, Point)>` in operand order. Ties choose the lexicographically least unordered pair in numeric (x,y) order. A shared interval gives its least point twice. Point segments are valid. |
| `parallel_projection(ctx, e, f)` | `Result<Option<ProjectionInterval>>`. The closed common projection has public `Num` fields `lo` and `hi`. Equal endpoints denote a single connector. Nonparallel, disjoint-projection or zero-length edges yield `None`. |
| `projection_interval(ctx, axis, points)` | `Result<Option<ProjectionInterval>>` over `&[Point]`. Empty input or a zero axis gives `None`. Project each connected blocker component's outer ring separately. |
| `point_at_projection(ctx, edge, axis, &t)` | `Result<Option<Point>>`. Invert t on the closed edge. Returns `None` outside the interval or for constant projection. |
| [`r.segment_coverage(ctx, e)`](../crates/laylark-geom/src/coverage.rs) | `Result<SegmentCoverage>` with three booleans. `contained` tests inclusion in the closed solid. `meets_interior` tests for any point in its interior. `intersects` includes isolated contact. A point segment tests the point itself. |
| `r.segment_pieces(ctx, e)` | `Result<Vec<SegmentPiece>>`. Cut at boundary contacts and overlap endpoints in input direction. Each piece has `start`, `end` and a relative-interior `SegmentLocation` of `Exterior`, `Boundary` or `Interior`. A point gives one degenerate piece. A tangent contact can separate two exterior pieces. |

#### W21 selection, visibility and reporting

W03 supplies geometry. W21 owns [B.2](../../docs/spec/appendix-b-assertions.md)
selection, expanded windows, ring and edge provenance, same-ring adjacency exclusions,
removal of artificial clipping edges, threshold policy, occlusion, final markers,
uncertainty and counting. In particular, W21 can use the following sequence.

1. Retain real edges or their in-window pieces. Apply the relevant exclusions,
   `edges_face` and the strict `segment_distance_cmp` threshold. Keep the separate
   two-selection overlap and closed contact rules, using v0 `intersect_segments`
   for contact points and segments.
2. For a positive common projection, invert both extrema on both edges to form
   the strip. W21 computes the strip difference with the solid for width or the
   strip intersection with metal for space. Project each resulting component,
   merge and subtract the blocked intervals, then reconstruct the surviving strips.
3. Otherwise take the nearest pair. For width, require `contained`. For space,
   a nonzero connector must have `!meets_interior`. The open connector of a
   coincident pair is empty. Preserve point and line markers through the final
   closed-window contact test. Regularizing them as areas would lose them.

### Cost and determinism

Each job owns its context. Immutable inputs can be shared across jobs. Classification
scans n points in O(n) work with a constant number of numeric temporaries. Each edge
test uses a bounded number of exact operations. Root tests charge by operand bit length.
The measurement pass streams edge pairs in canonical order after contour materialization
and any containment/contact overlay. Its worst case is O(mn) for two boundaries and
O(n²) for a single boundary. Width and space charge 16 logical scratch bytes per directed
edge for a fallibly allocated table of borrowed endpoints. No pair matrix is stored.
The v0 work, vertex, scratch and peak-bit hooks remain active. Exact temporary projections,
products and predicate-only overlay vertices can exceed the number limit. Supplied
values and returned numbers, including an explicitly requested square, must fit. The
comparison API avoids materializing a wide square as a public result.

Grid square roots charge the bit size of the squared distance plus twice the grid bit
size. The peak hook includes a conservative bound for the internal quotient, the sum
of the bit sizes of the squared distance and squared grid.
[P5](../crates/laylark-geom/src/path/rational.rs) streams forward runs in input
order, preserving reversals. Only positive extended lengths contribute. Bounds take
linear work and constant extra space. Region conversion reserves 128 logical scratch
bytes per retained Manhattan rectangle and 8 per reference before the v0 sweep.
A rational diagonal uses four exact vertices. P2 tests the first point for containment,
then the connected walk against boundary edges with a strict squared-distance test
(O(nm) for n points and m edges). [P6](../crates/laylark-geom/src/path/diagonal/intersection.rs)
uses strict segment/rectangle separating axes on each canonical edge. If no edge enters,
the open rectangle lies in one face, determined by winding at its exact algebraic centre.
This costs O(m) after classification and window materialization, with constant extra
space for projections and the winding count. Both predicates work on holes and nonconvex
windows. Only explicit corner export requires the coefficients and s to fit the public
number limit. Predicate and bbox callers can keep them as wider temporaries.

A positive-area site has connected interior. Its entire interior must belong to one
component. Enumerating component boxes independently skips empty space between them.
The kernel precharges candidate work per component in u64 units. Rectangles accept
all candidates in linear time. For other components each candidate costs O(m) for
m boundary edges, testing the open box against the boundary and locating its centre.
Multiple components require a final O(k log k) sort for k sites. Each output box
charges 128 logical bytes and two vertices.

Nearest pairs and parallel overlaps use constant space. Projection of a ring is linear.
After canonicalization, segment queries take O(m + k log k) for m edges and k boundary
events. The winding ray follows the segment. A single scan of sorted cuts updates the
winding and coincident boundary count together at each point. Each cut reserves 80
logical bytes. Materialized pieces add 136 bytes and two vertices each. Coverage flags
can be queried without exporting wide cut coordinates. Dynamic buffers reserve fallibly.

The [oracle driver](../crates/laylark-geom/tests/measure_oracle.py) checks the committed
corpus against the frozen prototype. After `cargo xtask ci`, run from `impl/`

```sh
python -I -B crates/laylark-geom/tests/measure_oracle.py --compare target/equality/native/laylark-geom/v1/measurements target/equality/wasm32-wasip1/laylark-geom/v1/measurements
python -I -B crates/laylark-geom/tests/path_oracle.py --compare target/equality/native/laylark-geom/v1/outlines target/equality/wasm32-wasip1/laylark-geom/v1/outlines
python -I -B crates/laylark-geom/tests/sites_oracle.py --compare target/equality/native/laylark-geom/v1/sites target/equality/wasm32-wasip1/laylark-geom/v1/sites
```

### Lazy local spatial queries available in PR4

The [layer index](../crates/laylark-geom/src/spatial.rs) implements the local
candidate search in [F.2.1](../../docs/spec/appendix-f-implementation.md).
The caller identifies the structure or import, immutable version, signed layer
and purpose, and coverage domain. Allocate a slot only for a queried key. Keep
active prefixes, sealed generations and special layers distinct. Changing the
source or its interpretation requires a fresh slot. A snapshot must outlive
the slot and all workers borrowing it.

Each `LayerItem` carries a stable `ordinal: u64` and `content_envelope: ContentEnvelope`.
Use actual retained content in a common local coordinate system, including
overhang and array members. `set_bbox` describes alignment and cannot cull
physical content. Follow [I-06 §§1, 3.2 and 5.2](I-06-eval-record.md) when
choosing bounds. For instance, text-only content can be empty for area evidence
while a text query still needs its anchors and display may require a glyph margin.

| Value | Candidate rule |
| --- | --- |
| `Empty` | Proven empty for this domain. Skip it even for a whole-plane query. |
| `Known(Box2)` | Include on closed box overlap. Equality at any extremum counts, including a point, line, shared corner or coincident edge. |
| `Unknown` | Always include. Use this when a conservative bound is unavailable, including unsupported transforms or unresolved absolute widths. |

| Rust operation | Contract |
| --- | --- |
| `LayerIndex::new(source: &'a [LayerItem]) -> LayerIndex<'a>` | Borrow the immutable snapshot in O(1). No scan, allocation or global cache. |
| `slot.prepare(ctx) -> Result<&PackedLayer<'a>>` | Build once via mutable access. A failed build leaves the slot cold. Further calls borrow the complete tree. The immutable result is Send + Sync. |
| `slot.query(ctx, window)`, `packed.query(ctx, window)` | `Result<Vec<u64>>`. The slot builds on demand. The packed form needs only shared access. `Some(&Box2)` tests the supplied closed window and `None` selects the whole plane. Each matching ordinal occurs once in strictly increasing order. Multiple fragments may share an ordinal. |
| `slot.resident_bytes()`, `packed.resident_bytes()` | Logical resident bytes as `u64`. Zero on a cold slot. Count the packed payload once across shared readers. |

For example, reuse the same local slot for orthogonal placements. Apply exact
geometry predicates to the resulting candidates. A window in a hole can meet
the envelope and miss the entire solid.

```rust
use laylark_geom::{Box2, GeomContext, GeomResult, LayerIndex, Transform};

fn candidates(ctx: &mut GeomContext, slot: &mut LayerIndex<'_>,
              placement: &Transform, parent: &Box2) -> GeomResult<Vec<u64>> {
    let inverse = placement.inverse(ctx)?;
    let local = parent.transformed(ctx, &inverse)?;
    slot.query(ctx, Some(&local))
}
```

W11 and W21 own hierarchy traversal, conservative window conversion and exact
filtering. Visit conservatively if the inverse window cannot be bounded. Propagate
resource aborts. Empty area windows short-circuit in the caller. Point and line
windows remain meaningful for closed contact. W21 applies each rule's stop and
within masks before component extraction. Candidates alone prove no connectivity.

#### Determinism, accounting and scaling

The [packed R-tree](../crates/laylark-geom/src/spatial/pack.rs) uses fanout 16.
For each level with more than one output group, sort by (xmin, ymin, xmax, ymax,
tie), then tile into columns and sort each by (ymin, xmin, ymax, xmax, tie).
With g groups, use ceil(sqrt(g)) columns and ceil(g / columns) groups per full
column. Ties use source ordinal for entries and the first child offset for nodes.
All coordinates are borrowed exact numbers. There are no centre sums, floating
keys, coordinate quantization or target-width ordering decisions. Parent boxes
refer to child extrema. Unknown ordinals are stored separately.

For N source items, K known and U unknown, define L₁ = ceil(K/16) and
Lᵢ₊₁ = ceil(Lᵢ/16) through the first root. Let T be the sum of these levels,
zero for K = 0. Resident storage B is **96 + 16K + 8U + 48T** logical bytes
(header, known entries, unknown ordinals, nodes). The owner separately budgets
the input snapshot, numeric backing storage, cache slots, allocator overhead and
retained query results. These portable slot charges measure neither host RSS
nor allocator capacity. The tree borrows all points, so it consumes no new
materialized vertices. Reserve each vector fallibly after logical admission.

Construction costs O(N + K log K) exact comparisons and linear storage. Both
scans, level reductions and in-place sorts charge work. The [query](../crates/laylark-geom/src/spatial/query.rs)
counts hits before reserving the output, then fills it in a second traversal when
there are known hits. Recursion is bounded by 16 levels. An unbounded query reads
the tables directly. For V visited nodes, E tested entries and H raw hits
including unknowns and duplicates, work is O(V + E + H log(H+1)). A dense or
heavily overlapping layer can require a full scan. Numeric sorting and deduplication
remove traversal order from results. Query output needs 8H logical bytes before
deduplication.

The context checks B during build and B + 8H during query, in addition to enclosing
scratch. Each operation restores the previous live scratch count on success or
error. `peak_scratch_bytes` retains the peak. `GeomUsage::index_build_bytes` sums
admissions before allocation, including attempts that fail later. It is not a live
cache total. Use `resident_bytes()` for retention and eviction. The owner accounts
for other cached layers outside the current operation. `index_node_visits` counts
node tests on both passes, separate from rectangle sweep `tree_visits`. These
charges reach the v0 budget hook. Every query rechecks the snapshot's maximum
coordinate bit size and the supplied window against its own job limits. A query
abort returns no partial vector and leaves any completed tree available.

The default [scale guard](../crates/laylark-geom/tests/spatial_scale.rs) uses
K disjoint boxes, one unknown, one empty and 64 closed corner queries plus a
whole-plane query. Construction work is bounded by 48K and B by 20K on this
fixture. The following counts are logical units across native and WASI builds.

| K | Build work | B (bytes) | Local work | Local node tests | Whole-plane peak (bytes) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 25,000 | 732,351 | 480,216 | 9,398 | 6,358 | 680,224 |
| 50,000 | 1,518,567 | 960,184 | 9,520 | 6,704 | 1,360,192 |
| 100,000 | 3,250,052 | 1,920,216 | 10,170 | 7,642 | 2,720,224 |

Run from `impl/`. The full CI command includes these tests on native and WASI.
The equality case `laylark-geom/v1/spatial-scale` has the columns above.

```sh
cargo test --locked -p laylark-geom --test spatial_scale --test spatial_scan --test spatial_limits
cargo xtask ci
```

### v1 review checklist

Consumer review covers the following contracts. Track decisions outside the
interface so the separate freeze PR can change only status.

| Reviewer | Verify before freeze |
| --- | --- |
| W06 comparison | Preserve v0 XOR and record fallback. Check v1 path classification, signed widths and explicit conversion in exact flattening. |
| W11 layout | Confirm path bounds, P6 strict intersection, P2 placement versus readback, immutable prefix keys, inverse windows, special layers and separate cache accounting. |
| W15 evaluation | Confirm argument conversion, default grids, measurement errors and return types, site order and list tag, input/output bit limits and job hooks. |
| W16 view | Use actual conservative page coverage, outward transformed bounds and absolute-width safeguards. W03 emits closed keyhole XY. W16 removes bridge edges and proven same-placement split seams only on display copies, retaining source ordinals. See [evaluation record §2.1](../../docs/design/eval-record.md). |
| W21 checks | Verify per-rule clipping before splitting, point attachment, strict threshold comparisons, witness orientation, visibility policy and conservative unknowns. |
| W24 import | Verify exact coordinate conversion, native record identity, undefined PATH handling, array coverage and snapshot replacement when imported content changes. |
