# Chapter 7 Layers: GDS Numbers, Aliases, and System Layers

This chapter specifies the underlying identity of layers in Laylark (GDS numbers), the partitioning of the numbering space across ordinary layers, negative layers, and special layers, `.neg` negative-layer derivation rules, layer alias and comparison semantics, layers and layer maps provided by process implementations together with numbering checks, and string formatting and structure-name encoding of layer values. Negative-layer clipping, readback, external GDS mapping, connectivity rules, and assertions all operate strictly on the underlying numbers defined in this chapter (explicit structure bounding boxes are declared via `set_bbox(box)` in Chapter 8, 8.5.1; the language no longer defines a `BOUNDARY` bounding-box pseudo-layer).

## 7.1 Nature of Layers and Numbering Space

7.1.1 A layer value (built-in type `Layer`, `type()` equal to `"layer"`) is an immutable domain value whose underlying identity is a pair of discrete integers `(L, D)`, where `L` is the layer number and `D` is the datatype number (corresponding to GDS `TEXTTYPE`, `BOXTYPE`, and `NODETYPE` on `TEXT`, `BOX`, and `NODE` elements respectively, uniformly referred to as datatype in this chapter).

7.1.2 The numbering space of integer pairs `(L, D)` is partitioned strictly into three pairwise disjoint domains (any integer pair outside these three domains—such as `L > 65535`, `D > 65535`, `D < -65536`, or `L < 0` with `D < 0`—is an illegal number and reports an error at construction time, 7.1.4):

1. **Ordinary layers (output layers)**: `0 <= L <= 65535` and `0 <= D <= 65535`. Both numbers are non-negative integers; shapes placed on an ordinary layer are clipped by its negative layer and written out to GDS;
2. **Negative layers (system layers)**: `0 <= L <= 65535` and `-65536 <= D <= -1`. Specifically derived from an ordinary layer `(L, d)` via `.neg` as `(L, ~d) = (L, -d - 1)`, in one-to-one correspondence with 16-bit unsigned ordinary datatypes. Negative layers are not written out to GDS;
3. **Special layers (non-output auxiliary and checking layers)**: `L <= -1` and `0 <= D <= 65535` (a negative layer number, making them naturally disjoint from ordinary and negative layers where `L >= 0`; datatype must be non-negative, and layer number `-1`, formerly reserved for a bounding-box pseudo-layer, has been released into the general special-layer space). Special layers are not written out to GDS; they are constructed via `layer(L, D)` (7.1.4, e.g. `layer(-1, 0)`, `layer(-2, 0)`, `layer(-3, 1)`) and are conventionally used by process implementations or designs as non-output auxiliary layers for readback, connectivity, or assertion checking only (such as blockage layers or internal conductive marker layers).

7.1.3 **Unsigned Decoding of GDS Numbers**: When reading external GDS files, the 2-byte `LAYER`, `DATATYPE`, `TEXTTYPE`, `BOXTYPE`, and `NODETYPE` fields in GDS records must always be decoded as unsigned 16-bit integers in `0..65535`, and must never be decoded as signed negative integers (for example, `0xFFFF` decodes to `65535` and never falls into the special-layer or negative-layer space).

7.1.4 **Direct Numbered Construction `layer(L, D)`**: Source code may construct layer values directly using the built-in constructor `layer(L, D)`, where both `L` and `D` must have runtime type **`int`** (discrete integer; passing `num`—even `10.0`—or any other non-`int` type reports `E7-1`) and satisfy one of the following:

- `0 <= L <= 65535` and `0 <= D <= 65535`: an ordinary layer;
- `L <= -1` and `0 <= D <= 65535`: a special layer (7.1.2, item 3), used by process implementations or checking code to allocate non-output layers not written to GDS, such as blockage layers or auxiliary marker layers.

All other arguments are basic errors (`E7-1`), including non-`int` types, `L > 65535`, `D > 65535`, or negative datatypes `D < 0` (consequently, negative layers cannot be constructed via `layer()` and can only be derived via `.neg`, 7.2.1). The former constructor name `gds` and the former predeclared constant `BOUNDARY` have both been removed; unshadowed references to `gds` or `BOUNDARY` report `E3-1` per Chapter 3, 3.1.4.

7.1.5 Layer numbers written directly via `layer(L, D)` in source code belong to a specific process; code intended for reuse across processes should read layer values from its declared process interface via `tech()` (Chapter 18, 18.4.4). The language does not partition release or portability tiers (Chapter 18, 18.6.1; toolchains may provide separate static cleanliness linters to flag bare `layer(...)` calls in portable packages).

7.1.6 The language defines no other layer primitives: layer values consist solely of ordinary layers and special layers constructed via `layer(L, D)`, plus negative layers derived from ordinary layers via `.neg`. A cell that reads no process data declares `tech=BaseTech` (Chapter 18, 18.4.1) and writes its layers directly with `layer(L, D)`; when such a cell reads external GDS, auxiliary layers that need not be emitted may be read as ordinary layers `layer(L, D)`, mapped to special layers constructed via `layer(L, D)` (`L <= -1`), or explicitly discarded in the input layer map (Chapter 12).

Example: Fictitious layer construction and negative-layer numbering relationship:

```python
l_m1: Layer = layer(10, 0)    # ordinary layer, underlying number (10, 0)
m1_neg: Layer = l_m1.neg      # negative layer, underlying number (10, -1), not emitted
l_aux: Layer = layer(-1, 0)   # special layer (layer -1 released as an ordinary special layer), not emitted
l_blk: Layer = layer(-2, 0)   # special layer (e.g. blockage layer), not emitted
# layer(10, -1)               # error E7-1: negative layers can only be derived via .neg
# layer(10, 70000)            # error E7-1: out of 0..65535 range
# layer(10.0, 0)              # error E7-1: layer number and datatype must be int
```

## 7.2 Negative Layer Derivation and Replacement by Explicit Bounding Boxes

7.2.1 **Negative Layer Derivation (`.neg`)**: For any ordinary layer `L` (with underlying number `(l, d)` satisfying `0 <= l <= 65535` and `0 <= d <= 65535`), the attribute `L.neg` returns the corresponding negative layer, whose underlying number is `(l, ~d) = (l, -d - 1)` (bitwise inversion maps `d = 0` to `-1` and `d = 65535` to `-65536`, providing a non-overlapping bijection across the entire 16-bit unsigned non-negative datatype range).

7.2.2 `.neg` **may only** be applied to ordinary layers (layers whose two numbers are both non-negative); accessing `.neg` again on a negative layer (such as `M1.neg.neg`) or accessing `.neg` on a special layer (`L <= -1`) is always a basic error (`E7-2`).

7.2.3 **Removal of the System Bounding-Box Pseudo-Layer `BOUNDARY` and `boundary_output`**: The predeclared bounding-box layer constant `BOUNDARY` and the `BaseTech.boundary_output` output-remapping mechanism from earlier drafts have been removed—explicit structure bounding boxes are now uniformly declared by calling `set_bbox(box)` inside an active `@cell` (Chapter 8, 8.5.1, occupying no layer number and emitting no GDS records); designs such as standard cells that need to emit physical `prBoundary` outline shapes to GDS place ordinary geometry directly onto the appropriate process layer (e.g. `place(outline, layer=self.l_prbndry)`).

## 7.3 Aliases and Layer Value Comparison

7.3.1 **Aliases Permitted**: A layer value's identity is solely its `(L, D)` number; design code obtains layer values through names (such as attributes on a process implementation class, `tech().m1`, 7.4.1). Two or more distinct names are permitted to hold layer values with the same `(L, D)` number, known as **aliases**—for example, a process implementation binding `mtop` to its top metal layer; the mapping from names to GDS numbers is not required to be injective.

7.3.2 **Uniform Computation by Number**: Two aliased layer names refer to the exact same layer. All of the following language mechanisms operate by underlying `(L, D)` number rather than by layer name:

- Negative-layer clipping (Chapter 8, 8.3.4);
- Readback and flattening (Chapter 9);
- Layer operations and connections in connectivity rules (Chapter 15);
- Assertions and selections (Chapter 16);
- Layer equality comparison and dictionary-key / set deduplication (7.3.3; Chapter 2, 2.5.3 and 2.5.5).

7.3.3 **Layer Value Comparison**: Within a single evaluation, two layer values compare via `==` and `!=` by their underlying `(L, D)` numbers: `==` returns `True` if and only if both have identical underlying `(L, D)` numbers (so two aliased layer names compare equal). Layer values do not support ordered comparisons `<`, `<=`, `>`, `>=` (reporting `E2-5`). Layer numbers from different process implementations have no meaningful comparability.

Note: If two layer names defined by an interface are aliases in Process A but have distinct numbers in Process B, the exact same design source code using only interface names may take different branches under `if L1 == L2:`, readback, or negative-layer clipping—or even succeed on one process and fail on the other; any aliasing relationship that can affect basic errors should therefore be documented in the process interface contract and verified by comparing layer values in the interface's initializer method (Chapter 18, 18.2.5).

## 7.4 Layers and Layer Maps Provided by Process Implementations

7.4.1 **Layer Values in Implementation Classes and `tech().layer_map`**: A process implementation provides layer values as class attributes (constructed with `layer(L, D)`, 7.1.4), which design code reads at evaluation time via `tech()`, e.g. `tech().l_m1` (Chapter 18, 18.4.4; Note: prefixing layer attribute names with `l_` is a recommended engineering convention, not enforced by the language). The standard member `layer_map` (Chapter 18, 18.1.3) defaults to an empty map on `BaseTech` (Appendix I) and may be overridden by an implementation: it is a read-only `layer_map` value (built-in type `LayerMap`) as specified in Chapter 12, 12.4.2, mapping source GDS `(layer, datatype)` discrete integer pairs `(int, int)` to target layers or `None`; design code may read, iterate, print, and compare it by content, pass it to cells, or use it directly as an external GDS input layer map or in layer-map unions (Chapter 12).

7.4.2 **Visibility Scope**: Inside a cell, `tech()` may only read members declared on the class(es) specified in that cell's `tech=` (including their ancestors; when a tuple of classes is declared, the union of their members), and reading any layer name outside that set reports `E18-12`; inside an entry body (with no active cell), all members of the bound implementation may be read (Chapter 18, 18.4.4). Which layer names a cell can read is therefore determined by its declared process interface. Pin marker layers and pin label layers are read via `self` inside the implementation's pin-rendering method (Chapter 18, 18.1.5, 18.1.7) and need not be listed on the interface; portable design code should express pins exclusively through pin objects. Layer values returned to design code by implementation methods may be passed around, placed on, read back, and flattened as usual.

7.4.3 **Numbering Validation**: Layer numbers are checked at construction time: `layer(L, D)` accepts only the `int` numbers for ordinary layers (`0 <= L <= 65535, 0 <= D <= 65535`) and special layers (`L <= -1, 0 <= D <= 65535`) listed in 7.1.4, reporting `E7-1` otherwise. Beyond that, the language does not check whether different layers of a process implementation collide in number: which layers must be distinct and which may alias is checked by the process interface in its initializer method (`E2-9`, Chapter 18, 18.2.5).

## 7.5 String Formatting of Layer Values

7.5.1 **Textual Representation of Layer Values**: Whenever `str()`, `repr()`, f-strings, `str.format()`, `%` interpolation, or container-nested formatting is performed on a layer value inside a program, it always formats in plain text by underlying number; `str` and `repr` are identical and character-for-character consistent across all conforming implementations (Chapter 2, 2.3.4):

1. **Ordinary layers and special layers (including `L == -1`)**: formatted as `layer(L, D)`, where `L` and `D` are decimal integers per Chapter 2, 2.3.2 with a single space after the comma—for example, `str(layer(68, 20)) == "layer(68, 20)"`, `str(layer(-1, 0)) == "layer(-1, 0)"`, and `repr(layer(-2, 0)) == "layer(-2, 0)"`.
2. **Negative layers**: formatted as the corresponding ordinary layer's representation followed by `.neg`, e.g. `str(layer(68, 20).neg) == "layer(68, 20).neg"`; the internal datatype `-d - 1` is not written out (7.2.1).

Every such representation is a valid Laylark expression that evaluates back to that layer value (7.1.4, 7.2.1). Layer values have only their `(L, D)` number as identity and carry no origin name: whether a layer value comes from `layer(L, D)`, a process implementation class attribute (such as `tech().l_m1`), or an implementation method's return value, its formatted text is identical; two aliased layer values format identically and act as the exact same key in dictionaries or sets per Chapter 2, 2.4.4–2.4.5. Layer maps format layer numbers in the same way, e.g. `layer_map({(91, 0): layer(91, 0), (99, 0): None})` (Chapter 2, 2.3.4; Chapter 12, 12.4.2).

7.5.2 **Determinism and Structure-Name Interpolation**: The representation in 7.5.1 is an ordinary deterministic `string` value determined solely by underlying numbers without hidden provenance tags, ensuring that string comparisons, length calculations, and mask generation never diverge across interpreters. Because the representation contains layer numbers, binding the same source code to different process implementations produces different strings from layer values; code depending on those strings is therefore tied to the bound process. Because the `str()` representations of ordinary, special, and negative layers all contain parentheses, commas, and spaces—which are outside the legal character set for structure names (Chapter 11, Section 11.2)—interpolating a bare layer value directly into a newly generated structure name reports `E11-3` as ordinary illegal characters during output structure-name validation; to encode a layer value into a legal structure-name fragment, call the built-in function `name_layer(layer)` (Chapter 11, 11.1.2). Error messages, off-grid diagnostics, evaluation reports, and other diagnostic text are not constrained by 7.5.1 (Chapter 2, 2.3.5).

## 7.6 Basic Errors in This Chapter

This chapter defines the following basic errors (uniformly numbered in Chapter 20):

- **E7-1 (Illegal direct layer number)**: an argument to `layer(L, D)` has a runtime type other than `int` (including passing `num` such as `10.0`), `L > 65535`, `D > 65535`, or `D < 0`—that is, the arguments form neither an ordinary layer number (`0 <= L <= 65535, 0 <= D <= 65535`) nor a special layer number (`L <= -1, 0 <= D <= 65535`) (7.1.4, 7.4.3).
- **E7-2 (Negative layer requested on non-ordinary layer)**: accessing `.neg` on a negative layer (`D < 0`) or a special layer (`L <= -1`) (7.2.2).
- **E7-3** [Retired] formerly "Layer-table load check failed". Process layer tables have been removed: number domains are checked at `layer(L, D)` construction time (`E7-1`), and layer-number collisions are checked by process interfaces in their initializer methods (`E2-9`) (7.4.3).
