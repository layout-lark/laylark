# laylark-geom

The geometry kernel uses exact coordinates in the caller's units. It provides basic shapes
(spec 6.2), orthogonal transforms (6.4.2–4), segment predicates, signed double area,
exact polygon booleans, canonical contours, rectangular morphology, point-set queries,
closed BOUNDARY records and E.1 JSON envelopes.
The [I-04 v0 draft](../../interfaces/I-04-geom.md)
lists public signatures, implementation status, resource callbacks and canonical JSON examples.

## Values

A `Polygon` stores the input sequence after removing one closure sentinel. A `RecordShape`
stores the complete closed XY of a boundary or box record. Its field types preserve the
difference between an omitted field and an explicit zero, property order, and the distinction
between text and raw bytes. `Transform` applies the orientation before the offset. Calling
`inverse` gives the transform for conversion to local coordinates. `xy_bounds` on a record
returns the extent of its stored positions; for a path, these are its centre-line vertices.

Coordinate sequences are contiguous arrays shared with `Arc`. A clone or identity transform
shares the array. A nonidentity transform writes one new array. A point uses two I-02 numbers
(currently up to 32 bytes together); an exact box stores two points. Large number digits and
record strings are shared. Each cell can drop its geometry independently or share immutable
values with another generation. Mutable state belongs to the caller's `GeomContext`.

## Predicates and limits

Integer determinant and dot product calculations widen the coordinates before subtraction and
use checked signed 128-bit products, sums and differences. If any intermediate overflows, that
operation is repeated exactly with `laylark_num::Num`. Nonintegral intersections also use
`Num`. Collinear overlaps return the two endpoints in numeric lexicographic order. Degenerate
segments follow the same closed-set rule. The segment predicates take a constant number of
arithmetic operations. Shoelace accumulation and bounding-box queries take linear time in the
number of vertices. Arbitrary-precision arithmetic also depends on the operand bit lengths.

Limits are inclusive. Work measures logical operations such as a determinant, a point visited
in a sequence, or a byte inspected in a string. The vertex counter counts requested point
slots in owned arrays, including reservations made before a later error. Scratch space is
charged in fixed logical bytes before an operation acquires its temporary buffer and released
when it returns. The numeric limit (333 bits by default) applies to admitted coordinates
and returned numbers. The usage peak also records wider internal predicate intermediates.
These measures are independent of host pointer width and allocator overhead. A caller can attach its source and execution context to the returned
diagnostic. Limit failures have kind `resource_abort`.

## Rectangle union and canonical contours

`Region::union_all` accepts a batch of boxes. Binary `Region::union` shares the two operands
in a forest of perfect binary trees. A rank-i tree holds 2^i batches. Combining equal ranks
like a binary carry takes O(log n) work per call, preserves snapshots and bounds tree depth.
Both entry points materialize with `Region::contours`. The returned canonical value owns
contiguous point, ring-range and component tables. Consumers can retain that value and borrow
its rings. Its equality compares the complete canonical structure.

The sweep sorts and deduplicates the two coordinate axes separately. Integral dictionaries use
`i64`; other inputs use I-02's exact numeric order. Subsequent geometry works on the ranks.
For each distinct x, sort the interval endpoints of *all* sides starting or ending there and
apply the net changes on disjoint y intervals. The coverage tree stores a minimum, maximum and
lazy offset per node. Entirely covered subtrees that stay covered need just one update; entirely
empty subtrees becoming covered (or vice versa) emit a whole interval. Mixed subtrees descend
only to identify actual coverage changes. Adjacent emitted intervals with the same interior
side coalesce. Swapping the axes gives the horizontal edges.

Boundary walks keep the filled side on the left. At a four-way corner the first outgoing edge
clockwise from the reversed incoming ray continues around the same interior sector. This
separates point-touching components and joins point-touching voids. Straight runs are already
maximal. At the lexicographically smallest point of an orthogonal ring only north and east arms
are possible, so that point occurs once and determines its canonical rotation and winding. To
assign a hole, probe the open slab at an upward edge on its leftmost x. A leftward ray meets
the wall bounding the same filled interval. If that wall belongs to another hole, its owner
was resolved at a strictly smaller x. Range writes and point queries on y ranks find these
walls in O(log n) work each. Holes sort by their open point sequences and blocks by their
bounds and outer sequences (spec 6.3.4–5).

For n positive-area rectangles and k final boundary edges, the combined sweeps and assembly
take O((n+k) log(n+k)) comparison and tree operations and O(n+k) storage. A node visit to find
a changed interval is charged to an update endpoint or to a reported run. The net intervals at
one coordinate add at most linear input subdivisions of the final runs. In a grid of crossing
bars the number of actual holes can be quadratic in the input. Exact comparison costs also
depend on coordinate bit lengths.

Workspace is local to materialization. Each rectangle uses four ranks (up to 32 bytes), each
side event up to 32 bytes and the coverage tree at most four 24-byte nodes per transverse
interval. The two passes run successively. Edge and ring storage grows with the boundary and
is released when assembly ends. Fixed logical scratch reservations use conservative slot sizes
on both targets. `rect_events` counts four sides per nondegenerate input and `tree_visits`
counts every coverage node examined, including pruned nodes.

The scale tests check complete outlines and deterministic operation counts on 25k, 50k and
100k inputs. The `rectangle_oracle.py` driver in `tools/difftest/drivers/geom/` checks 640
complete outline records against the Python kernel. The adjacent `rectangle_bench.py` runs
the host release benchmark and the prototype with the same inputs and timing boundaries.

## General polygon overlay

Normalize each input edge to ascending endpoint order and accumulate its signed traversal
count per operand. In increasing x order an active interval tree reports overlapping closed
y bounds. Split candidate pairs at exact intersections, T junctions and the endpoints of
collinear overlaps. Each edge stores its distinct cuts in order. Summing traversals on the
resulting atomic segments cancels bridges and zero-width spikes.

Sweep the cut arrangement in lexicographic vertex order (equivalent to the symbolic shear
x + εy). At a vertex an implicit AVL sequence replaces the contiguous ending segments with
the starting segments in slope order. The predecessor supplies the winding of the lowest
incident strip; moving up across each segment adds its two signed counts. This labels every
open face, starting outside at zero. Polygon construction checks the global winding range
for the entire ring group. Boolean operations retain edges where membership changes.

Each atomic segment has a lower and an upper side. A disjoint-set forest joins adjacent
filled strips and joins both sides of a filled internal edge. Following the clockwise
successor of the reverse incoming ray links boundary visits around individual filled
sectors. A ring's interior-side representative therefore identifies its component and hole
owner even at point contacts. Simplification keeps all repeated visits in that ring.
Least cyclic rotation handles repeated minimal vertices in linear time.

For e input edges, c candidate pairs and s cut pieces, the overlay costs
O((e+c+s) log(e+s+1)) ordered operations and O(e+s) temporary slots. Arithmetic costs also
depend on coordinate bit lengths. Candidate pairs are streamed; only distinct cuts are
retained. Each call charges work, logical scratch and output vertices, including candidate
and cut counters in the caller's usage snapshot. The input map reserves 192 logical bytes
per ring edge, the candidate index 352 per distinct input segment, each retained cut 176,
and the face/ring sweep 640 per cut-segment entry. These reservations cover slot storage;
I-02 tracks the bit size of exact numbers separately. Temporary arrays and trees are per job.
Validated regions share immutable canonical tables; mixed unions collect their operands
in the same balanced forest as rectangle unions.

For an offset, each boundary edge sweeps a convex hull of up to eight translated endpoint
candidates. Grow unions all swept hulls with the region; shrink subtracts their union.
Growing a retained rectangular batch can instead grow each box and use the rectangle sweep.
Point containment uses a closed-boundary test and half-open winding crossings. The
intersection sweep also records contacts between the two operands at atomic endpoints;
touching combines this with an empty regularized intersection.

### Prototype difference vectors

From the repository root, run `cargo xtask ci` inside `impl/`, then compare each target's
complete per-operation record:

```sh
python -I -B impl/tools/difftest/drivers/geom/overlay.py --compare impl/target/equality/native/laylark-geom/overlay/operations
python -I -B impl/tools/difftest/drivers/geom/overlay.py --compare impl/target/equality/wasm32-wasip1/laylark-geom/overlay/operations
```

The Rust test and Python driver read the same compact JSONL instruction arrays. Each step
checks ordered vertices and holes, an exact query result or an error code. Regenerate the
kept batch with `overlay.py --generate --output impl/tools/difftest/drivers/geom/overlay.expected`
using the same isolated Python invocation. The generator accepts `--seed` and `--count`.
Independent point-in-triangle signs, Boolean identities and rectangle/general-path comparisons
also run on both targets.

## Writing BOUNDARY records and JSON

`visit_boundaries` visits one component at a time. A short hole-free outer takes one
linear copy with its closing vertex. For a holed component, enumerate vertex pairs in
(hole index, walk index) order and keep the shortest admissible pair found so far.
Equal lengths retain the first pair. Visibility examines both strict interior cones,
closed intersections with the current walk and all remaining holes, and exact midpoint
windings. This uses constant candidate storage. For a hole with h vertices, a walk of m
vertices and n total obstacle edges, one bridge search takes at most O(h m n) arithmetic
operations. An exact tie, overlap or shared endpoint can change the emitted record.

For an overlong walk, enumerate offsets outwards from half its length, then start vertices
in ascending order. A visible diagonal divides the signed area into two positive parts.
An explicit stack visits the left part first. A walk of length n can require O(n²)
diagonal trials, each taking O(n) arithmetic operations. A cut duplicates two endpoints.
The total number of live point slots is linear in the bridged component size, even for
unbalanced cuts. The caller can cap work separately from storage. Scratch charges use 32
logical bytes per closed point on the simple path and 384 per open bridged point on the
general path, covering copies, hole references and pending walks. All workers can read
the same immutable contours. Each worker has its own scratch, meter and output callback.

`GeometryRef::to_json` appends compact UTF-8 in I-04 field order. Its context charges
input inspection, E.1 number formatting and each output byte, including the envelope.
TEXT and property values use the I-05 logical-byte spelling. The crate retains its
existing dependency tree. The shared examples include equal delivery bytes for distinct
in-memory string and bytes values.

## Differential and performance evidence

After `cargo xtask ci`, run the following from the repository root (POSIX shell shown).
The keyhole driver checks every successful region in the shared programs and compares all
closed records of the comb and both real point-limit vectors. Each Rust program also checks
source vertex membership and an empty XOR after re-reading its emitted records.

```sh
driver=impl/tools/difftest/drivers/geom
eq=impl/target/equality
for target in native wasm32-wasip1; do
  dir=$eq/$target/laylark-geom
  python -I -B "$driver/rectangle_oracle.py" --compare "$dir/rectangles/oracle"
  python -I -B "$driver/overlay.py" --compare "$dir/overlay/operations"
  python -I -B "$driver/keyhole.py" "$dir/split"
done
python -I -B "$driver/s2.py" --compare "$eq/native/laylark-geom/s2" "$eq/wasm32-wasip1/laylark-geom/s2"
```

S2 uses the smoke card's SplitMix64 seeds, pitches and 1/21 coordinate table at 10,000
and 100,000 rectangles. The two passes are union and square expansion (300,000 integer
units or 1,000,000/3). An independent Python implementation marks exact compressed grid
cells and feeds their exposed sides to the prototype's ring assembler. For each pass it
compares all components, holes and coordinates, the area and the sum of x·y over vertex
visits. The binary contour stream uses signed little-endian 64-bit words: component count,
then per component hole count, then per outer/hole its length and ordered coordinate pairs
multiplied by 21. The Python drivers can regenerate the checked-in vectors with
`keyhole.py --output` and `s2.py --output`, each taking the destination file.

Run `s2_bench.py --toolchain <version-host>` with the same isolated Python invocation.
The native and WASI release programs share the CI workload. Each sample times generation
through contour packing and the exact summaries. The host checks the stream against Python
and computes SHA-256 after timing. The default is five fresh processes per target and case.
Reported RSS is the largest process peak (including Node for WASI). Logical scratch is the
geometry context's architecture-independent high-water mark. `rectangle_bench.py` takes
the same toolchain argument and times the 1,000-square kernel and prototype baselines.
