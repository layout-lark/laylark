# GDS comparison

`compare_record` implements spec 19.2.2 using the strict I-03 reader and an
independent model of compared records. Both selected scopes are validated before a
comparison result is returned. Reference fields are compared as records.

- `RecordScope::Library` compares the supported library header fields, the original
  16 `UNITS` bytes, and all structures by logical byte name. It accepts empty
  libraries and libraries with zero or multiple top structures.
- `RecordScope::Structure` accepts two absolute half-open ranges, from `BGNSTR`
  through `ENDSTR`. This is the comparison of final same-name external definitions.
  The caller supplies the ranges after the import pipeline has applied its mappings
  and conversions. The surrounding library header is outside the selected scope.

Both scopes ignore timestamps and compare each same-name structure's elements as a
multiset. Property pairs within an element retain their order. The only implicit
values are the spec 10.2.3 and 10.4.5 defaults. In particular, `PLEX` and `STRCLASS`
have presence semantics. `REFLIBS` and `FONTS` preserve their fixed-width slot bytes.

Pass an optional `RenameMap` built from logical byte names. It rewrites left-side
`STRNAME` and `SNAME` once, simultaneously. The library scope detects collisions
across all its definitions. The structure scope sees only the selected definitions,
so it can reuse a complete import map containing entries outside that scope.
`rename_map_applied` records whether a map was provided. `applied_count` counts
distinct entries matched by a definition or reference in the selected left scope.
An empty source name matches only a present, zero-length logical name. It is not a
wildcard. The final target must match `[A-Za-z0-9_]{1,32}` (spec 11.2). Missing
name records still fail reader validation.

`RecordReport::write_json` emits one compact result. It reports the first difference
in library fields, structure names, or same-name structures, in deterministic order.
When two differently encoded elements remain after equal occurrences are cancelled,
the report includes the first differing field. Each observation gives its absolute
record offset and enclosing element position when applicable. A null observation
denotes an absent field after default normalization. Numbers and byte fields use I-05.
W13 can use the report and error exit categories at the command boundary.

The initial scan retains the headers and structure indexes. The element pass retains
only the two current structures and sorts their field keys in place. The logical
model budget charges payloads and fixed per-item costs before retention and is the
same on native and wasm32. I-03 read limits apply independently to each selected
snapshot scope. The second pass rereads only the matched structure ranges.

## Geometry comparison

`compare_geometry` compares complete libraries under spec 19.2.1. It pairs structure
names by their original logical bytes. The index retains only the unit record and
structure ranges for this mode. Without a supplied `PhysicalUnits` target it identifies
each user-unit and micrometre value separately as the simplest rational in its
§10.2.6 mode 3 interval. With a target, both readings must meet the inclusive
mode 2 relative bound for both fields.

The comparator classifies each `BOUNDARY` with I-04. Nonempty regions are grouped by
layer, datatype and unordered properties, unioned in batches and compared by XOR
emptiness. Successful empty regions and the `E6-1` winding rejection use the same
normalized field multiset as the other element kinds. That multiset sorts properties
by attribute and retains native coordinate sequences and reference records. Geometry
errors preserve their category and attach the structure name, with the input side and
element offset for per-element failures. The supplied geometry context meters work
across the job, including the temporary point buffers and the kernel's union and XOR.

The first area difference includes the group, canonical XOR contours and exact
bounding box in dbu. The geometry report uses the same I-05 scalar encodings as
record comparison. The [read-only KLayout driver](../../tools/difftest/drivers/compare/README.md)
cross-checks geometry on synthetic and open-process pairs.

## Flat comparison

`compare_flat` compares two roots under import-gds §4.2. Supply a `RootPair` or
let the tool select the unique top of each library. A missing requested root or
an ambiguous top returns the usage category. The comparator validates reachable
definitions before placing instances, including descendants of unsupported
references. A dangling reference or a cycle returns an input error at its SNAME.

Expansion uses a stack of active placements and caches decoded structures. Each
AREF reserves its complete instance count before yielding any child and produces
placements one at a time, using exact parent-space row and column vectors.
`FlatLimits` bounds the model, placed children per side, and the number of
reference edges on any path. Graph validation retains bounded traversal state
and meters work per reachable reference record. The supplied geometry context
also bounds kernel work and scratch use throughout the job.

Equal physical dbu values use native coordinates, retaining the integer path
where possible and exact fractions for off-grid array placements. Across different
dbu values both roots use exact micrometres. The report names that coordinate unit.
Areas compare by layer and datatype, including PATH classes P3–P5. The internal
`path_v0` adapter handles their exact outlines until I-04 v1 supplies them.
Other PATH classes, degenerate or rejected-winding boundaries, BOX, NODE and
TEXT retain their effective fields and root-space positions in a multiset.
Structure names, hierarchy and property pairs are absent from the equivalence key.
Flat TEXT compares effective angle and reflection after applying the absolute
transform flags. Those flags, ELFLAGS and PLEX grouping are excluded from its comparison.
An inherited orientation observation identifies the source record by byte offset,
keeps the TEXT element position, and includes a `text_orientation` object with
contributing offsets. The reference ANGLE offset is an anchor on the placement
path for the effective inherited rotation.

A non-orthogonal, scaled or absolute reference marks the report `uncompared`
with exit category 5. The report lists each reachable unsupported reference site
once per side. Supported branches still run through the same read and resource
checks, and an incomplete result never supplies an equality verdict.
