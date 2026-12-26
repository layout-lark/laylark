# I-03 GDS record model, reading and writing

| | |
| --- | --- |
| Status | frozen v1 |
| Provider | W04, `laylark-gds` (L2) |
| Users | W06 (comparison), W11 (layout), W13 (applications), W24 (import), W25 (evaluation record) |
| Machine-readable part | `crates/laylark-gds/src/{lib,record,reader,writer,real8,units,error}.rs` and the reader/writer segment adapters |
| Design sources | Spec chapters 10 and 12, spec 19.2 and 19.3, work-breakdown §3.3, eval-record §2.1 and §2.5 |
| Implementation | Record views, readers, reference checks, exact units, streaming output, and I-06 segment adapters are available. |

## 1. Record model

`Record<'a>` borrows an encoded record, including the four-byte header, the raw type
codes, and the entire payload. `RecordKind` classifies the codes supported by spec
10.6.2. Unknown and unsupported codes keep their numeric identity in a raw record.
Offsets are zero-based `u64` byte positions in the original library, including for reads
of individual structure ranges. `ByteRange` is half-open.

The record sequence preserves field presence, storage order, timestamps, ordered
property pairs, original `REAL8` bytes, and the raw string payload. `Record::logical_bytes`
borrows a single string with at most one terminal pad byte removed (spec 10.4.3).
`REFLIBS` and `FONTS` use fixed-width slots accessible through the raw payload.
Names and logical strings are byte sequences.
Coordinates and widths are signed `i32`. Layer, layer type, and property attribute
fields are unsigned `u16`. `AREF` keeps its three original points and `COLROW`.

Equivalent representations in spec 10.2.3, 10.4.5, and chapter 19 remain distinct
in this API. W06 reads the records and applies the comparison rules independently.

## 2. Input and validation

| Surface | Contract |
| --- | --- |
| `Input::Slice` | Borrow a whole source snapshot, with zero-copy record payloads. |
| `Input::Source`, `ByteSource::read_at` | Read from the same immutable snapshot by absolute offset into a caller-supplied buffer. Accept short reads, with zero for EOF. Applications may adapt I-01 or a store. |
| `RawReader::next_record` | Frame a supplied record span without a semantic check. The caller supplies the span before any block padding. |
| `Reader::next_event` | Validate and lend one record at a time. `Scope::Library` checks the whole library. `Scope::Structure` checks exactly one structure over its indexed byte range. |
| `index_library` | Validate the whole stream and retain the units, `BGNSTR` to `ENDSTR` ranges, logical structure names, and distinct reference targets with their first `SNAME` offsets. |
| `validate_references` | Check missing targets, cycles, and depth from a specified root using the index. |

A strict record event carries the enclosing `BGNSTR` offset and the element's offset
and zero-based ordinal when applicable. The framing records themselves (`BGNSTR`,
`ENDSTR`, the element opener, and `ENDEL`) carry their corresponding context. `ENDLIB`
may be followed by all-zero block padding, emitted as separate `Event::Padding`
chunks. A borrowed result lasts until the next mutable access to the reader. Completion
requires consuming the whole scope. A failed read ends its scan.

The strict library reader rejects duplicate `STRNAME` values, including in structures
unreachable from a selected root. Reference validation is a separate graph operation
and only checks the requested reachable graph (spec 12.6.2). Whole-library byte
round trips support empty libraries and libraries with zero or several top structures.

Strict reading enforces chapter 10, including the two supported record tiers, field
size and grammar, reserved bits, normalized `REAL8`, `FORMAT` dependencies, closed
`BOUNDARY`, rectangular `BOX`, and positive `MAG`. Unsupported codes, types, and
formats return `E10-4`. `GdsError::Invalid` carries the applicable code and a record-start
offset. If a required record is absent at EOF, the offset is the expected next record
start. A duplicate name also exposes its first definition as a related offset. Source
I/O faults, deterministic limits, and unimplemented operations have distinct variants.
The caller supplies the logical path for I-00 diagnostics and the evaluation context.

`ReadLimits` counts bytes (including padding), records, structures, the size of any
single record (including its header), and the maximum reference chain depth. Depth
counts reference edges from the selected root. A record length over the caller's limit
is rejected before decoding its payload. The range reader may prefetch into a bounded
window and probe one byte at the total-byte limit to distinguish EOF. Each scope
checks the limits relative to the work it requests. The wire maximum for an
even-length record is 65,534 bytes.

## 3. Output and exact units

`Writer<W: Write>` addresses a caller-owned sink. Feed one complete library with its
structures and elements in the order supplied by the caller. `write_library_header`,
`begin_structure`, and `write_element` emit their typed fields in spec record order,
preserving optional field presence and ordered properties. `write_record(kind, payload)`
encodes one typed record. `copy_record` writes a record from validated input unchanged.
The two record methods return the absolute output offset. `begin_structure` returns
the absolute `BGNSTR` offset, and `write_element` returns the element opener offset.

Call `begin_page` after structure metadata or the preceding `ENDEL` and `end_page`
after at least one complete element to obtain a `PageOffset`. It contains the absolute
`BGNSTR` offset, the first element ordinal, element count, and the absolute source byte
offset and length. The caller supplies page boundaries and can stream these reports.

`write_padding` accepts optional zero padding after `ENDLIB`. `finish` requires a complete
stream and flushes the sink. After a failed write or page operation the writer rejects
further operations and the caller discards partial output and its offset reports. The
reader and writer have independent entry points and share the wire types and validator.

`Real8` exposes normalized wire bytes, exact decoding to an I-02 `Num`, exact encoding
for transforms, and the nearest-even positive rounding rule for `UNITS`. The latter
covers the zero-to-minimum gap, mantissa carry, and exponent overflow. Normalization
and positivity checks in the strict reader attach the chapter 10 error code to the
offending stream record.

`Units` retains the validated original 16 bytes and exposes exact user units per dbu
and metres per dbu. `from_dbu_um` produces the standard new-library pair with a
one-micrometre user unit. `identify_source_dbu_um` and `convert_dbu` provide the exact
arithmetic for spec 10.2.6 mode 3 and 12.5.1. When converting multiple fields the caller
applies the error precedence in 12.5.1 across the retained values. The library model
chooses the output `UNITS` when mixing sources. Record comparison uses the original
16 bytes. Physical unit recognition uses the exact rule of its own spec section.

## 4. I-06 segment bridge

W04 validates the input stream and feeds the segment codec records in original order.
W25 owns compact field presence, canonical record order, paging, and content addresses.
The compact candidate must reproduce the original element byte for byte. Raw rows retain
all original records. Structure framing and library metadata belong to the caller.

`reader::read_segment(input, range, limits, blobs, save_page)` validates one complete
structure range. It feeds one record at a time to `SegmentBuilder::begin_gds_element`
and finishes each append after `ENDEL`. It saves sealed pages by content address as it
scans, and returns the segment, its absolute `BGNSTR` offset, and page ranges in directory
order. A failed scan returns no segment or ranges. Successfully stored pages or blobs
can remain reusable in the content-addressed store.

`Writer::write_segment(segment, blobs, load_page)` writes the elements of the current
structure after the caller supplies its header. It opens and verifies one page at a
time. `ElementView::write_gds_stream` supplies arbitrary byte chunks. The adapter
borrows complete records within a chunk, assembles split headers and payloads in one
reusable record buffer, and sends complete records through the writer's chapter 10
validator. Each row must end at exactly one `ENDEL`. For every page the writer checks
`PageOffset.first_element` and `element_count` against the segment directory. The
caller supplies a staged output sink and publishes the GDS and its index only after
`Writer::finish` succeeds. On failure the writer stops and the caller discards the
staged bytes and all provisional offsets.

A page's half-open GDS range starts at its first element opener and ends just after
its last `ENDEL`. Static `Segment::rebuild_page` reads exactly that range and verifies
the rebuilt page hash using the original segment dictionaries. A page whose layer indices
fit in 16 bits uses a narrow column. Any index above 65,535 widens its page. Rebuilding
a low-index page of the same segment reproduces its original narrow column.

W25 stages a raw row that cannot fit in an empty 256 KiB page as a blob. It publishes
the content address after `ENDEL` and a successful blob commit. Export verifies an
immutable blob snapshot's length and hash before streaming the same snapshot to the
writer. Both directions use bounded byte buffers for a single large element.
[I-06](I-06-eval-record.md) defines the segment representation and its version.

## 5. Memory and ordering

The scan's working storage is one input window, bounded validation state for the
current element, and a logical name table for detecting duplicate structures. A record
that crosses a window is assembled within the same buffer. The library index keeps names,
ranges, and distinct reference targets. It does not retain element payloads. The writer
uses one record of reusable encoding scratch, a name table for duplicate structure
checks, and constant-size page offset state. Segment import retains one source range
per sealed page in addition to the I-06 builder's tables and directory. Segment export
retains one decoded page, a blob copy buffer of at most 64 KiB, at most one partial
record, and one offset report per page of the current structure. The output order is fixed
by the supplied library and structure sequence. The application may share an immutable
input and schedule independent structure imports or page reconstruction in parallel.

## 6. Review before freezing

W06 and W24 should check the borrowed record and single-structure reader against the
fields and offsets they need. W11 and W13 should check the sink, units and failure
handling. W25 should confirm the segment bridge and bounded blob handoff.
