# Chapter 9 Readback and Flattening

This chapter specifies the semantics of area geometry readback and text readback in Laylark, the three readable target categories, matching by GDS number and exact bounding-box queries on readback regions, the canonical ordering of text readback, exact readback through pass-through references, exact decision formulas for opaque content, rules for flattened placement and readback-and-place, and runtime readback dependency tracking.

## 9.1 Area Geometry Readback and the Three Readable Targets

9.1.1 **Nature of Readback and Absence of Electrical Attributes**: Area geometry readback queries the geometric content of a target on a given layer within an optional window, returning the exact `Region` (two-dimensional regular closed set, Chapter 6, Section 6.3) of the intersection between that layer and the window. Readback does not return GDS shape elements, does not require writing a GDS file first, and **carries no** declarative information such as nets, pins, device associations, assertions, or GDS `props` ("readback carries no nets").

9.1.2 **Window Parameter**: The optional `window` parameter defaults to `None` (denoting the entire plane $\mathbb{R}^2$); when given explicitly, it accepts an axis-aligned rectangle `Box` or any rational `Region` (passing any other type reports `E9-3`). In **area readback**, if the supplied `window` is an empty region or a zero-area degenerate rectangle ($w_{x0} == w_{x1}$ or $w_{y0} == w_{y1}$, whose interior is empty, $\operatorname{int}(W) = \emptyset$), the query short-circuits immediately to the empty region `∅` (constructible via `region([])` or `region()`, 9.1.4) and **never** triggers opaque-content errors (`E9-1`/`E9-2`); in **text readback**, point boxes and line-segment boxes select points as unregularized closed rectangles (9.2.2).

9.1.3 **Logical Runtime Layer View, Matching by GDS Number, and Readable Layer Range**: Readback is defined over the **logical runtime layer view**—that is, the expanded view indexed by underlying `(L, D)` numbers after each cell has completed its own negative-layer clipping (Chapter 8, Section 8.3) and before non-output special layers are filtered out. Readback always matches by underlying `(L, D)` layer number (Chapter 7, 7.3.2), so reading back a layer includes all shapes placed onto that same `(L, D)` number through every aliased layer name. Both ordinary layers (`0 <= L, D <= 65535`) and all non-output special layers (`L <= -1, 0 <= D <= 65535`, including the released `(-1, 0)` and process-allocated blockage layers, Chapter 7, 7.1.2) are readable; reading back a negative layer (`D < 0`) directly is forbidden and reports `E9-4`. Any non-negative layer value held by design code may be read back: directly constructed `layer(L, D)`, process implementation class attributes read via `tech()`, and layer values returned by process implementation methods (Chapter 7, 7.4.2).

9.1.4 **Global `region(...)` Overload Dispatch and the Three Readable Targets**: The global built-in name `region` serves both **pure geometry-to-region / empty-region construction** and **active-cell layer readback**, dispatching unambiguously on the form and type of its first argument:

- **Pure geometry construction and empty-region overloads (do not require an active `@cell`; passing a `window` keyword argument is forbidden and reports `E3-8`)**:
  - `region()` (no arguments) or `region([])` (empty list): returns the empty region `∅`;
  - `region(components)` (a list of `(outer_pts, hole_pts_list)` tuples matching the `repr` format of Chapter 6, 6.3.7, allowing the empty list `[]`): reconstructs and canonicalizes a `Region` per Chapter 6, 6.3.4–6.3.5 (round-tripping strictly with `repr(r)`; reporting `E6-1`/`E6-3` if self-intersecting or containing rings with fewer than 3 points);
  - `region(geom)` (`geom` being `Box`, `Polygon`, `Path`, `Region`, `boundary_rec`, or `path_rec`): converts to an exact `Region` per Chapter 6, Sections 6.2–6.3 (self-intersecting polygons report `E6-1`; paths in categories P1/P2/P6/P7 report `E6-2`); if `geom` is `Text`, `text_rec`, `box_rec`, or `node_rec`, reports `E6-4` per Chapter 6, 6.2.6–6.2.7;
- **Layer readback overload (first argument is a `Layer` value)**: dispatches to item 1 below, active-cell area readback (requires an active `@cell`, otherwise `E3-6`; negative layers report `E9-4`; accepts optional `window=`, reporting `E9-3` for invalid windows);
- **Other first-argument types**: passing a value to global `region(...)` that is neither one of the geometry/list construction inputs above nor a `Layer` reports a type error (`E2-2`). Receiver methods `s.region(layer, window=None)` and `p.region(layer, window=None)` perform layer readback exclusively, reporting `E9-4` whenever their first argument is not a `Layer` or is a negative layer.

Area readback is supported on three targets (for ordinary layers `0 <= L, D <= 65535` emitted to GDS, the logical runtime view agrees with flattening and querying the output GDS; for non-output special layers `L <= -1`, the logical runtime layer view of 9.1.3 governs):

1. **The currently active cell (`region(layer, window=None)`)**: callable only inside an active `@cell` context (otherwise `E3-6`, Chapter 3, 3.5.2). Returns the expanded content on layer `(L, D)` of the current cell's logical runtime view **up to the current statement**:
   - For an ordinary layer `(L, D)`: the union of positive area shapes placed by the current cell onto `(L, D)` up to the current statement, minus the union of negative shapes placed by the current cell onto `(L, ~D)` up to the current statement, unioned with the `(L, D)` contents of all structure placements executed up to the current statement expanded and transformed into the current cell's coordinate system, and finally intersected (regularized) with `window`;
   - For a special layer (`L < 0, D >= 0`): no negative layer exists, so take the union of current-cell placements and expanded child-structure placements up to the current statement and intersect with `window`;
2. **A language-generated or external GDS structure (`s.region(layer, window=None)`)**: regardless of whether structure `s` has been placed (covering trial-generated structures and external GDS structures), returns—in `s`'s own local coordinate system—the intersection of `window` with all hierarchically expanded content on `(L, D)` of the fully sealed structure `s` (`s`'s own positive shapes minus its own negative shapes, unioned with the recursively expanded contents of all `SREF`/`AREF` inside `s`), independent of statement order;
3. **A placement handle (`p.region(layer, window=None)`)**: on a single effective orthogonal unit-scale `SREF` handle `p`, a single-element virtual handle `arr[col, row]` of an effective orthogonal unit-scale `AREF`, or an entire effective orthogonal unit-scale `AREF` handle `arr` (Chapter 8, 8.1.4–8.1.5; every `AREF` instance translation $P_0 + i \cdot \text{col\_step} + j \cdot \text{row\_step}$ is an exact rational vector and thus readable exactly, including fractional array steps inside external GDS), transforms the placed structure's expanded content into the **current cell's coordinate system** and intersects with `window`; if `p` itself is a pass-through placement (8.1.5), its expanded content is likewise transformed into the current cell's coordinate system by its exact effective transformation and evaluated per 9.3.2 (reporting `E9-1` in conservative mode or rounding per configuration in lenient mode when the result cannot be represented as an exact `Region`).

Hierarchical expansion across all three targets includes pass-through `SREF`/`AREF` references (Chapter 8, 8.1.5): their contents are transformed exactly and included per 9.3.2; the language requires only that any successfully returned `Region` be the exact geometric result.

9.1.5 **Elements Excluded from Area Readback**: Text (`Text`/`text_rec`), `NODE` (`node_rec`), pass-through `BOX` (`box_rec`, Chapter 6, 6.2.7 and Chapter 10, 10.3.3), zero-area `Box`, collinear zero-area `Polygon`, and degenerate paths in categories P3 and P4 of Chapter 6, 6.2.5 contribute zero area (`∅` in area readback).

9.1.6 **Bounding-Box Queries on Readback Regions**: The return value of area readback is an ordinary `Region` geometry value (Chapter 6, Section 6.3), so calling `.bbox()` on it strictly follows Chapter 6, 6.5.1: **it returns a `Box` geometry value with exact rational coordinates (`None` for an empty region), equipped with read-only attributes and directly placeable or usable in geometry operations, and never rounds outward to the grid on a `Region` returned here** (leaving intact both the outward-rounding exception for calling `.bbox()` directly on an unexhausted P6 irrational diagonal path in Chapter 6, 6.5.1 and the uniform outward-rounding-to-`GRID` rule for structure bounding boxes in Chapter 8, Section 8.5).

## 9.2 Text Readback and Canonical Ordering

9.2.1 **Text Readback Interfaces and Expansion**: Text has no area and does not appear in area readback; instead, text is queried per layer through dedicated text readback interfaces: `texts(layer, window=None)` on the active cell (requiring an active `@cell`, otherwise `E3-6`), `s.texts(layer, window=None)` on a structure, and `p.texts(layer, window=None)` on a placement handle. Text readback matches by underlying `(L, D)` number (including aliases, corresponding to GDS `TEXTTYPE`; reporting `E9-4` if the first argument is not a `Layer` or is a negative layer) on the logical runtime layer view of 9.1.3, recursively expands all `SREF` and `AREF` references (including external GDS arrays with fractional steps; pass-through references follow 9.3.3), collects all `Text` and `text_rec` elements (including labels placed by pin rendering), and transforms each text element's registration point `(x, y)` exactly into the reader's coordinate system.

Text is not geometrically clipped by negative layers, but labels whose registration point falls inside the interior of a same-numbered negative layer in the same cell are deleted (Chapter 8, 8.3.6, item 1). Text readback handles deletion consistently with how 9.1.4 area readback handles negative layers: on a sealed structure `s` or placement handle `p`, deletion in every structure has already finished at cell completion, so readback excludes deleted labels; on the currently active cell, `texts(layer, ...)` returns those texts placed by the current cell up to the current statement whose registration points do not lie in the interior of the union of same-numbered negative shapes placed up to the current statement, unioned with expanded texts (already post-deletion) from structure placements executed up to the current statement. Mid-cell text readback therefore reflects only the state up to the current statement, and negative shapes placed later in the cell may still delete previously read labels at cell completion (9.5.1).

9.2.2 **Window Filtering in Text Readback**: Whether a text element is selected by `window` is determined by the exact position $(x, y)$ of its registration point in the reader's coordinate system (see 9.3.3 for exactness inside pass-through references):

- When `window is None`, all expanded text elements are retained;
- When `window` is a `Box` (including a point box $w_{x0} == w_{x1} \land w_{y0} == w_{y1}$ or a line-segment box $w_{x0} == w_{x1}$ or $w_{y0} == w_{y1}$), registration-point containment is tested against the **unregularized closed rectangle** ($w_{x0} \le x \le w_{x1} \land w_{y0} \le y \le w_{y1}$);
- When `window` is a `Region`, containment is tested via closed-set point containment `window.contains_point((x, y))` per Chapter 6, 6.5.2 (an empty region selects no text and immediately returns `[]`).

9.2.3 **Return Item Form and Unified UTF-8 Return Type**: Text readback returns an untagged list of heterogeneous 2-tuples `((x, y), text_val)`, where `(x, y)` is the exact rational coordinate pair in the reader's coordinate system (both components **always having runtime type `num`**), and the type of `text_val` is determined **solely by byte content regardless of text origin** (applying uniformly to source `Text`, source `text_rec`, and external GDS `TEXT`): whenever the payload is a valid UTF-8 byte sequence, `text_val` is returned as a `string` (for instance, both `text_rec(..., b"OK")` and external `TEXT` `b"OK"` return `"OK"`), and only when the payload is an invalid UTF-8 raw byte sequence is it preserved verbatim as `bytes`.

9.2.4 **Canonical Text Readback Ordering and Multiplicity Preservation (Position, String, Hierarchy Path)**: Text readback **preserves the full multiplicity of all matching text elements** (multiple text elements at the same position with identical content must not be deduplicated), and the returned list must be sorted strictly in ascending order by the following three-level composite key:

1. **Position `(x, y)`**: ascending by exact rational coordinate $x$ first, then ascending by exact rational coordinate $y$;
2. **String content**: ascending by Unicode code-point lexicographical order (Chapter 2, 2.3.1; if invalid-UTF-8 raw `bytes` values are present, compare uniformly by byte-by-byte lexicographical order over UTF-8-encoded byte sequences and raw byte sequences);
3. **Hierarchy path**: the tuple of placement segments from the readback target root down to the structure owning the text element (empty tuple `()` for elements directly in the readback target; each placement level encoded as a 3-tuple `(placement_seq, col, row)`, where `placement_seq` is the zero-based dynamic placement sequence number of that placement within the owning structure's logical generation per Chapter 8, 8.2.5—numbered sequentially across all `place(...)` calls rather than per statement—or the element index within an external GDS structure; `(seq, 0, 0)` for `SREF`, `(seq, col, row)` for `AREF`).

If multiple text elements within the same structure share identical position, string content, and hierarchy path, all occurrences are retained, and because their 2-tuples `((x, y), text_val)` are completely identical, their relative order is unobservable.

## 9.3 Exact Readback Through Pass-Through References and Exact Decisions for Opaque Content

9.3.1 **Four Content Categories Requiring Dedicated Readback Decisions**: The following content categories can prevent a readback result from being representable as a straight-edged regular closed region with rational vertices (Chapter 0, 0.6.22), and whether they trigger a readback error is governed by the exact decision rules of 9.3.2–9.3.6:

1. **Pass-through references** as classified in Chapter 8, 8.1.5 (`SREF`/`AREF` with `mag != 1`, `angle % 90 != 0`, `abs_mag == True`, or `abs_angle == True`): their contents are transformed exactly and included per 9.3.2–9.3.3 rather than being rejected wholesale by bounding envelope;
2. Unexhausted single-segment diagonal paths of irrational length on queried layer `(L, D)` belonging to category **P6** of Chapter 6, 6.2.5;
3. Non-negative-width non-degenerate round-ended paths (`pathtype == 1`) on queried layer `(L, D)` belonging to category **P2** of Chapter 6, 6.2.5;
4. **Self-intersecting polygons** (Chapter 6, 6.2.3) and paths in categories **P1** (negative absolute width `path_rec`) and **P7** (multi-segment non-axis-aligned square-ended paths) on queried layer `(L, D)`.

9.3.2 **Exact Area Readback Through Pass-Through References**: When expanded content in area readback includes pass-through references, evaluation proceeds as follows:

1. **Exact transformation**: contents inside pass-through references are transformed exactly into the reader's coordinate system according to the effective GDS transformation (reflection, magnification `mag`, and rotation `angle`, composed across arbitrarily nested pass-through references). For references carrying `abs_mag` or `abs_angle` bits, the effective transformation is evaluated with the reader's coordinate system as the hierarchy root, so readback does not depend on how the reader's enclosing structure may later be placed;
2. **Decision target**: effective transformations are composed exactly along each placement path first (multiplying magnifications and adding rotation angles with appropriate sign flips across reflections per GDS semantics) before testing—for example, nested 30° and 60° rotations compose to 90° and are treated as orthogonal. The readback result is the regularized intersection of window $W$ (the entire plane when `window is None`) with the union of all expanded shapes on the queried layer—an exact point set $X$. If $X$ can be represented as a `Region` (all canonical contour vertices having rational coordinates, Chapter 6, Section 6.3), that `Region` is returned;
3. **Conservative mode (default, Chapter 0, 0.4.3)**: if $X$ cannot be represented exactly as a `Region`, `E9-1` is reported; rounding is forbidden;
4. **Lenient mode (Chapter 0, 0.4.3)**: if $X$ cannot be represented exactly, it is rounded according to the evaluation configuration, returning a `Region` that describes the rounded geometry; rounding rules and intermediate steps are implementation-defined and recorded in the evaluation report per 0.4.3;
5. **Actual contribution only**: decisions depend strictly on the actual intersection $X$. When a pass-through reference and all of its descendants have no shapes on the queried layer, or when their transformed shapes do not intersect the interior of the window, they contribute nothing to $X$ and never trigger this error; implementations must decide this exactly and must not substitute axis-aligned bounding boxes, bounding circles, or other conservative approximations. For instance, if a macro rotated by 30° contains only M1 shapes, reading back M2 is unaffected even when the window falls inside the macro's bounding box;
6. **Example**: rotating vertex `(2, 0)` by 30° around the reference origin yields $(\sqrt{3}, 1)$. If that vertex survives in the readback result, conservative mode reports `E9-1` while lenient mode rounds per configuration. References that scale without non-orthogonal rotation (e.g. `mag = 2`, `angle = 0`) preserve rational coordinates and can always be read back exactly;
7. **Interaction with opaque shapes**: P1/P2/P6/P7 paths and self-intersecting polygons on the queried layer inside a pass-through reference are still governed by 9.3.4–9.3.6, testing exactly whether their transformed true outlines intersect the window's interior (when transformed endpoints are no longer rational, the rational formulas of 9.3.4–9.3.5 do not apply directly and implementations must decide using an equivalent exact method); if a single readback simultaneously triggers both `E9-2` and `E9-1`, the primary error code is `E9-2`. Lenient mode does not relax `E9-2`.

Internal computation steps are up to the implementation; the language specifies only that any successfully returned `Region` is the exact geometric value. By 9.1.2, a zero-area window immediately returns the empty region without entering these checks.

9.3.3 **Text, Anchors, and Pins Through Pass-Through References**:

- **Text readback**: registration points of text elements inside pass-through references are transformed exactly into the reader's coordinate system per 9.3.2 item 1 and tested for window selection per 9.2.2 (exact test, including boundary points). If a selected text element's transformed position is not an exact rational coordinate pair, conservative mode reports `E9-1` while lenient mode rounds per configuration; unselected text elements never trigger an error;
- **Anchor and pin queries**: when reading `p.anchors[name]` or `p.pins[name]` on a pass-through placement handle (Chapter 8, 8.1.7; Chapter 13, 13.4.6 and 13.6.2), anchors and each pin's `shape` and `label_pos` are transformed entry by entry on demand via the exact effective transformation: conservative mode reports `E9-1` (and lenient mode rounds per configuration under Chapter 0, 0.4.3) only when reading a specific entry whose transformed value cannot be represented exactly (e.g. `p.pins["g"]` or `p.anchors["axis"]`); operations that do not read entry values—such as `len(p.pins)`, `p.pins.keys()`, and `name in p.pins`—do not report an error. The placement origin `p.pos` comes directly from the placement arguments and is unaffected.

9.3.4 **Exact Quadratic-Radical Decision Formula for Window Intersection with an Irrational Diagonal Path Outline (P6)**: Suppose queried layer `(L, D)` (already transformed into the reader's coordinate system) contains an unexhausted single-segment diagonal path of irrational length in category P6 of Chapter 6, 6.2.5 whose single merged segment is $a \to b$, with $\vec{u} = b - a = (u_x, u_y) \in \mathbb{Q}^2$, $s = u_x^2 + u_y^2 \in \mathbb{Q}_{>0}$ ($\sqrt{s} \notin \mathbb{Q}$), $\vec{p} = (-u_y, u_x)$, half-width $h = \text{width}/2 \in \mathbb{Q}_{>0}$, and effective end extensions $(e_b, e_e)$ (Chapter 6, 6.2.4):

1. **Exact four corners of the outline**: the four vertices of the path's true closed rectangular outline $O$ are $Q_k = P_k + \frac{V_k}{s}\sqrt{s}$ ($k = 1, 2, 3, 4$), where $(P_k, V_k)$ are respectively:
   - $(a,\; -e_b\vec{u} - h\vec{p})$
   - $(b,\; +e_e\vec{u} - h\vec{p})$
   - $(b,\; +e_e\vec{u} + h\vec{p})$
   - $(a,\; -e_b\vec{u} + h\vec{p})$
2. **Exact quadratic-radical sign function**: for any rationals $A, B \in \mathbb{Q}$ and fixed $s \in \mathbb{Q}_{>0}$, define $\operatorname{sgn}_{\sqrt{s}}(A, B) = \operatorname{sgn}(A + B\sqrt{s}) \in \{-1, 0, +1\}$ using pure exact rational arithmetic:
   - If $B = 0$, return $\operatorname{sgn}(A)$;
   - If $A = 0$ or $\operatorname{sgn}(A) = \operatorname{sgn}(B)$, return $\operatorname{sgn}(B)$;
   - If $\operatorname{sgn}(A) = -\operatorname{sgn}(B)$, compute $\Delta = A^2 - B^2 s \in \mathbb{Q}$: return `0` if $\Delta = 0$, $\operatorname{sgn}(A)$ if $\Delta > 0$, and $\operatorname{sgn}(B)$ if $\Delta < 0$;
3. **Exact separating-axis interior-intersection criterion**: for a rational convex polygon window $W$ with non-empty interior (of which an axis-aligned rectangle $W = [w_{x0}, w_{x1}] \times [w_{y0}, w_{y1}]$ is a special case; for a general non-convex `Region` window, partition $W$ into rational convex polygons using existing vertices first, declaring intersection if and only if at least one convex piece satisfies the criterion below), take the separating-axis normal set $\mathcal{M} = \{\vec{u},\, \vec{p}\} \cup \{\text{all edge normals of } W\}$ (reducing to $\mathcal{M} = \{\vec{u},\, \vec{p},\, (1, 0),\, (0, 1)\}$ for an axis-aligned rectangle). For each axis $\vec{m} \in \mathcal{M}$:
   - Compute the four projections of $O$, $\pi_k = A_k + B_k\sqrt{s}$ where $A_k = P_k \cdot \vec{m}$ and $B_k = (V_k \cdot \vec{m}) / s$, and determine the exact minimum projection $\text{lo}_1 = A_{\text{lo}_1} + B_{\text{lo}_1}\sqrt{s}$ and maximum projection $\text{hi}_1 = A_{\text{hi}_1} + B_{\text{hi}_1}\sqrt{s}$ via $\operatorname{sgn}_{\sqrt{s}}(A_i - A_j,\, B_i - B_j)$;
   - Compute the rational projection interval of $W$'s vertices, $[\text{lo}_2, \text{hi}_2] = [\min_{v \in W}(v \cdot \vec{m}),\; \max_{v \in W}(v \cdot \vec{m})]$;
   - The window and the P6 path's true outline **intersect in interior** ($\operatorname{int}(O) \cap \operatorname{int}(W) \neq \emptyset$) if and only if for **every** $\vec{m} \in \mathcal{M}$ simultaneously:

$$\operatorname{sgn}_{\sqrt{s}}(A_{\text{hi}_1} - \text{lo}_2,\; B_{\text{hi}_1}) > 0 \quad \land \quad \operatorname{sgn}_{\sqrt{s}}(A_{\text{lo}_1} - \text{hi}_2,\; B_{\text{lo}_1}) < 0$$

Thus the criterion decides exact interior intersection.

When `window is None` or the exact criterion above holds, readback reports a basic error (`E9-2`); otherwise (including boundary-only contact) no error may be reported, and implementations must not approximate this exact formula with an axis-aligned bounding box.

9.3.5 **Exact Decisions for Window Intersection with Round-Ended Paths (P2) and Self-Intersecting Polygons**:

- **P2 non-negative-width round-ended path (`pathtype == 1`)**: if `width == 0`, its area readback contribution is `∅` without error (converting it directly to a region still reports `E6-2` per 6.2.5); when half-width $h = \text{width}/2 > 0$, let $S$ be its set of centerline segments (a single point if all vertices coincide). For a regular closed window $W$ with non-empty interior (possibly with holes), the round-ended path's true outline $S \oplus \overline{B}(0, h)$ **intersects $W$ in interior** if and only if the minimum Euclidean squared distance between point set $S$ and solid closed set $W$ is strictly less than $h^2$, i.e. $d^2(S, W) < h^2$, where $d^2(S, W)$ is computed in exact rational arithmetic as follows:
  1. If any vertex $v$ of $S$ satisfies `W.contains_point(v)` (Chapter 6, 6.5.2, accounting for holes) or any segment of $S$ intersects any canonical boundary edge of $W$ (across all outer and hole contours), then $S \cap W \neq \emptyset$ and $d^2(S, W) = 0$ (note: when $S$ lies completely inside solid $W$, one must not merely compute distances from $S$ to $\partial W$);
  2. Otherwise $S$ and $W$ are disjoint (lying completely outside $W$ or completely inside the open interior of a hole of $W$), and $d^2(S, W) = \min_{e_1 \in S,\, e_2 \in \partial W} d^2(e_1, e_2)$ ($\partial W$ ranging over all canonical outer-contour edges and hole-contour edges of $W$, taking the minimum rational segment-to-segment squared distance per Chapter 6, 6.5.3).
  When `window is None` or $d^2(S, W) < h^2$, `E9-2` is reported; otherwise (including tangent boundary contact $d^2(S, W) = h^2$), no error is reported;
- **Self-intersecting polygon (Chapter 6, 6.2.3)**: because no fill rule is chosen for self-intersecting polygons, let $B_P$ be the exact rational axis-aligned bounding rectangle of all its vertices; when `window is None` or `W.intersects(B_P)` (interior intersection), area readback reports a basic error with **`E9-2`** as its sole primary error code (calling `region(poly)` directly or performing region Boolean operations still reports `E6-1` per Chapter 6, 6.2.3); otherwise no error is reported.

9.3.6 **Conservative Rejection of P1 and P7 Paths in Readback**: Paths in categories P1 (negative absolute width `path_rec`) and P7 (multi-segment non-axis-aligned square-ended paths) of Chapter 6, 6.2.5 have undefined outlines in 0.2; if the expanded content of a readback target contains any P1 or P7 path on queried layer `(L, D)`, any area readback with a non-degenerate window or full-plane window conservatively reports a basic error (`E9-2`).

## 9.4 Flattened Placement and Readback-and-Place

9.4.1 **Flattened Placement `place(s, ..., flatten=True)`**: Placing a structure `s` with `flatten=True` inside an active `@cell` (Chapter 8, 8.1.2, item 2) is called **flattened placement**, or **flattening** for short. Rather than emitting a structure reference, it copies `s`'s elements one by one into the current cell at the moment the placement executes: each copy preserves the element's own type (rectangle, polygon, path, text, record-level shape, or structure reference) and applies the placement's orientation and translation using the exact same transformation rules as `obj.oriented(orient).moved(x, y)` in geometry placement (Chapter 6, 6.4.2–6.4.4). Thereafter, those copies are ordinary elements belonging to the current cell itself:

- Negative layers of the current cell clip them per Chapter 8, 8.3.6, and delete text labels by registration point;
- Active-cell readback (9.1.4 item 1, 9.2.1) and readback on the current structure after sealing treat them as the current cell's own shapes and text;
- The implicit bounding box of the current cell includes them under Chapter 8, 8.5.2 item 1.

Throughout this specification, "flattening" refers exclusively to flattened placement. Reading back a child structure layer by layer and placing the resulting geometry as geometry values of the current cell is called **readback-and-place** (9.4.7), not flattening.

9.4.2 **Copying Sealed Elements of `s`, One Level Only**: What gets copied into the current cell is the sequence of elements written to `s`'s GDS when `s` was sealed—except for text rendered by pins (item 4)—in `s`'s element order. `s`'s own negative-layer clipping and text deletion have already completed (Chapter 8, 8.3.6) and are not re-run on `s`'s negative layers:

1. **Geometry and text**:
   - Placements not clipped by `s`'s negative layers whose emitted GDS element corresponds one-to-one with the placed value are copied as that placed value, preserving type and fields: `Box` remains `Box`, `Polygon` remains `Polygon`, `Path` remains `Path`, and text and record-level shapes remain values of the same kind;
   - Placements whose emitted GDS elements do not correspond one-to-one with a single placed value are copied as one `Polygon` per `BOUNDARY` emitted by `s`, with the exact emitted vertex sequence. This covers placements clipped by `s`'s negative layers, `Region` placements (whose polygon decomposition is implementation-defined per Chapter 6, 6.7.2), and any other value split at output time (such as an ordinary `Polygon` exceeding 8191 points split as a region per Chapter 10, 10.3.2). Copying the emitted polygons ensures that the result does not depend on the current cell's orientation and allows write-time expansion (Appendix F, F.2 item 4) to match byte for byte;
   - Text deleted by `s`'s negative layers is not copied.
2. **Structure references copy only the reference, without recursive flattening**: each `SREF` or `AREF` inside `s` is copied into the current cell as a reference of the same kind targeting the same structure. Its origin and array step vectors are transformed by the placement's orientation and then translated; reflection bits and rotation angle compose with the placement's orientation per GDS semantics while `mag` is unchanged; the composed `angle` is normalized into `[0, 360)` (even when the placement orientation is identity) and checked per Chapter 10, 10.3.8, reporting `E10-3` if not exactly representable as a normalized `REAL8`. Angle normalization matches the composed-angle rule for `text_rec` in Chapter 6, 6.4.3. Remaining record fields (`elflags`, `plex`) are copied verbatim. When deeper flattening is desired, flatten child structures inside `s`'s own definition body.
3. **Special layers and explicit bounding boxes**:
   - Shapes on negative layers are not elements of `s` and are not copied; their effect is already reflected in item 1;
   - Shapes on non-output special layers (`L <= -1`, including the released `(-1, 0)` and process-allocated blockage layers, Chapter 7, 7.1.2) are copied as usual;
   - `s`'s own explicit bounding-box declaration `set_bbox(box)` is a structure-level declaration (9.4.3) and **is not inherited through flattening** into the current cell (Chapter 8, 8.5.1).
4. **Pin rendering output copies shapes only, omitting text**: placements produced inside `s` by `render_pin` during `place(p)` constitute pin rendering output (Chapter 13, 13.4.2) and are split into two cases:
   - Non-text placements (rectangles, polygons, paths, regions, record-level area shapes, etc.) are copied normally per item 1, whether drawn on a drawing layer or on a dedicated process pin-marker layer;
   - Text placements (`Text` and `text_rec`) are not copied, regardless of whether their string equals the pin name or which layer they occupy: logical ports do not carry over across flattening (9.4.3), so keeping the label would leave an orphan port label without a port;
   - Provenance is determined strictly by placement-time fact: placements executed during `render_pin` while generating `s` are pin rendering output (Chapter 8, 8.3.8), recorded by the implementation at placement time rather than guessed from GDS layer numbers, text strings, or properties. Text placed directly by `s` via `text()` is copied normally per item 1 even if its string matches a pin name on the same layer;
   - Elements copied into the current cell no longer count as pin rendering output: the current cell does not own that pin, so neither the pin-rendering exemption of Chapter 8, 8.3.8 nor the "pin-rendered shape clipped" warning of Chapter 17, 17.2.7 applies to them; because copies carry no declarations, clipping them to empty does not report `E8-6` (9.4.5); if copied text is deleted by a negative layer of the current cell, it emits the ordinary "label deleted" warning of 17.2.7.

   Logical pins themselves do not carry over (9.4.3). Two edge cases likewise follow placement-time fact: if the flattened placement itself executes while the current cell's `render_pin` is running, the copies belong to that current-cell pin's rendering output (13.4.2); if `s`'s `render_pin` placed a structure reference, it is not text and is copied per item 2.

Copying does not mutate `s`: `s` remains an immutable structure that may be flattened again or placed by reference.

9.4.3 **Elements Only, Without Declarations**: Explicit bounding-box declarations (`set_bbox`), logical pins, anchors, obstructions (`obstruction`), net declarations, device declarations and associations, assertions, and waivers on `s` never carry over through flattening; netlist correspondences (`inst`, `netmap`, `devmap`) on references inside `s` likewise do not carry over. Laylark 0.2 provides no option to propagate pins or anchors automatically on flattening. Copies drop GDS `props` while retaining all other fields of record-level shapes. When the current cell needs to expose pins or anchors externally, it calls `place(pin(...))` or `anchor(...)` explicitly—for instance by reading `s.pins` or `s.anchors` (Chapter 13, 13.4.6 and 13.6.2), transforming them by the placement transformation, and placing them, e.g. via `from_pin` (13.4.5).

9.4.4 **Structures Eligible for Flattening and Placement Parameter Restrictions**:

- Only structures generated by the language can be flattened. Placing an external GDS structure (Chapter 12) with `flatten=True` reports `E9-5`; to extract geometry from an external structure, use readback-and-place (9.4.7). If `s` contains any reference carrying `abs_mag` or `abs_angle` bits, flattening likewise reports `E9-5`;
- The effective transformation of a flattened placement must be effective orthogonal unit-scale (Chapter 8, 8.1.5), written either via `orient` or via equivalent native fields such as `angle=90`. Having `mag != 1`, `angle` not an integer multiple of 90, or `abs_mag` or `abs_angle` true reports `E8-10`;
- Because flattened placement emits no reference, it rejects array parameters (`cols`, `rows`, `col_step`, `row_step`), reference record fields (`elflags`, `plex`, `props`), and netlist correspondence parameters (`inst`, `netmap`, `devmap`), reporting `E8-10` whenever any non-`None` value is given; passing `None` explicitly is identical to omitting them (Chapter 8, 8.1.2). To flatten an array, flatten individual instances inside a loop;
- `flatten` belongs exclusively to structure placement. The signatures of geometry placement, pin placement, and entry-level `place` do not include `flatten`, so passing it is an error regardless of value (including `flatten=False`): reporting `E8-10` on a geometry value or pin object (Chapter 8, 8.1.2) and `E5-5` on entry-level `place` inside an `@entry` body (Chapter 5, 5.6.3). In structure placement, a non-`bool` `flatten` reports `E2-2`, and `flatten=False` is identical to omitting it.

Placement-time errors on a flattened placement are reported in precedence order `E8-10` → `E9-5` → `E8-1` → `E8-2`.

9.4.5 **Grid Checks, Negative Layers, and Diagnostics**:

- **Grid check at placement time**: each copied element is checked against the grid at this placement time according to its own type (Chapter 8, 8.2.2)—geometry by its GDS fields, references by origin and step vectors. The placement translation `(x, y)` itself is not checked separately. An on-grid `s` transformed by an orthogonal orientation and an on-grid translation always yields on-grid copies;
- **At cell completion**: copies are clipped by same-layer negative layers of the current cell just like shapes placed directly by the current cell, and are checked per Chapter 8, 8.2.3 and 8.3.6 (including `E8-3`, `E8-4`, `E8-5`). Because copies carry no net declarations, clipping a copy to empty never reports `E8-6`;
- **Sequence numbers and diagnostics**: a flattened placement consumes a single dynamic placement sequence number (Chapter 8, 8.2.5), with its individual copies ordered underneath that sequence number in `s`'s element order. Cell-completion checks iterate in that exact order; if an off-grid error occurs at placement time, diagnostics report the first off-grid copy in that order along with that copy's minimum off-grid item and total off-grid field count under the sort key of 8.2.5. Copied text becomes text of the current cell itself, with an empty hierarchy-path tuple `()` in text readback (9.2.4).

9.4.6 **Return Value and Output Reachability**:

- **Return value**: flattened placement returns `None` and produces no placement handle. When bounding boxes, pins, or anchors are needed, read them from `s` and transform them explicitly, e.g. `s.bbox().oriented(o).moved(x, y)`;
- **Output reachability**: flattening establishes no structure reference and therefore does not make `s` output-reachable (Chapter 5, 5.5.1). A structure `s` that is only ever flattened and never placed by reference into an output-reachable structure is a trial generation: it is not written to GDS (Chapter 10, 10.5.1), does not participate in same-name conflict checks or merging in Chapter 11, does not enter the structure manifest (11.6.1), and assertions or waivers registered inside it produce no assertion instances (Chapter 5, 5.5.2);
- **Child structures referenced by copied references**: references copied under 9.4.2 item 2 belong to the current cell, so the structures they reference become output-reachable through the current cell as usual.

9.4.7 **Readback-and-Place**: Whenever only specific layers of a child structure are needed or the target cannot be flattened, design code can read back layer geometry (Section 9.1), apply orthogonal orientations and translations as needed (Chapter 6, 6.4.2–6.4.3), and place the result as the current cell's own geometry value (Chapter 8, 8.1.2, item 1). Shapes placed this way belong to the current cell and can be clipped by the current cell's negative layers (Chapter 8, 8.3.3). It differs from flattened placement as follows:

- It obtains only the explicitly read-back layer point sets as `Region` values, without preserving original element types;
- Net declarations, pins, anchors, device associations, assertions, waivers, and GDS `props` on the source structure do not carry over (Laylark 0.2 provides no declaration-preserving attributed shape-set copy);
- Readback targets may include external GDS structures and pass-through placement handles, subject to the readback rules of Section 9.3;
- Any layer value held by design code can be read back and placed: directly constructed `layer(L, D)`, process implementation class attributes read via `tech()`, and layer values returned by implementation methods (Chapter 7, 7.4.2). Placement checks the grid per Chapter 8, Section 8.2 as usual.

9.4.8 **Where to Use Flattening (Informative)**: Flattened placement is designed for a process implementation's own device pcells: small self-contained helper cells—such as via stacks, contact pads, or resistor heads—can be drawn cleanly at the origin and flattened into the device so the device's negative layers and readback treat them as native device geometry. Above the pcell level (arrays, routing, circuit blocks), generator logic shared across processes places child cells by reference: generate the child cell first, inspect its pins, anchors, geometry, and bounding box, compute positions and interconnects, and place by reference without flattening (Chapter 18, 18.2.4). This is an architectural recommendation; the language imposes no restriction on where flattening may be used.

Two practical guidelines regarding pins:

- **Use anchors rather than pins to mark connection points on helper cells intended for flattening**: logical ports and pin labels are dropped on flattening, leaving behind only rendered pin shapes (9.4.2, item 4). Helper cells built specifically for flattening should mark connection points with anchors (Chapter 13, 13.6.2) rather than pins: anchors emit no GDS output, and the device simply reads `s.anchors` and transforms coordinates by the placement;
- **Shapes on pin marker layers are still copied**: if a process's `render_pin` draws an extra shape on a dedicated pin marker layer (such as `met1.pin` in SKY130), flattening copies that shape into the current cell as an ordinary portless, labelless shape. The language cannot distinguish it from ordinary shapes and reports no error; helper cells that use anchors instead of pins avoid producing such marker shapes.

Example: Flattening a small helper cell and clipping a copy with the current cell's negative layer (pure numbers, fictitious layers `M1 = layer(20, 0)`, `V12 = layer(21, 0)`, `M2 = layer(22, 0)`):

```python
@cell(tech=BaseTech, name="via12")
def VIA12():                                   # small helper cell drawn at the origin
    place(box((0, 0), (4, 4)), layer=M1)
    place(box((1, 1), (3, 3)), layer=V12)
    place(box((0, 0), (4, 4)), layer=M2)

@cell(tech=BaseTech, name="strap")
def STRAP():
    v = VIA12()
    for i in range(3):
        place(v, x=6 * i, y=0, flatten=True)   # three copies become this cell's own Boxes; returns None
    place(box((1, 0), (3, 1)), layer=M1.neg)   # current cell's negative layer clips M1 of the first copy
    # via12 was only flattened, so it is a trial generation not written to GDS; strap's GDS contains no SREF
```

Example: Flattening a helper cell carrying both a pin and `text()` text (pure numbers, same fictitious layers, using `BaseTech`'s default `render_pin`):

```python
@cell(tech=BaseTech, name="via12p")
def VIA12P():
    place(box((0, 0), (4, 4)), layer=M1)
    place(box((1, 1), (3, 3)), layer=V12)
    place(pin("top", layer=M2, shape=box((0, 0), (4, 4)), label_pos=(2, 2)))   # renders Box on M2 plus label "top"
    place(text((2, 2), "v12"), layer=M1)      # text placed directly via text()
    anchor("c", (2, 2))                        # connection point for flattening

@cell(tech=BaseTech, name="pair")
def PAIR():
    v = VIA12P()
    place(v, x=0, y=0, flatten=True)
    place(v, x=10, y=0, flatten=True)
    # this cell receives two copies of M1 and V12 shapes, two copies of the pin-rendered M2 shape, and two "v12" texts;
    # the two "top" pin labels are not copied, and pair has no pin named "top". If via12p is also placed by reference elsewhere, its GDS retains "top"
    cx, cy = v.anchors["c"]                    # read anchor and translate by placement offset to expose a port on pair
    place(pin("a", layer=M2, shape=box((10, 0), (14, 4)), label_pos=(cx + 10, cy)))
```

Example: Readback-and-place followed by slotting with the current cell's negative layer (pure numbers, fictitious layer `M3 = layer(30, 0)`):

```python
seg = BUS_SEG(w=4, l=20)                        # trial generation, not placed by reference
place(seg.region(M3).moved(10, 0), layer=M3)    # readback-and-place: becomes this cell's own M3 geometry
place(box((12, 1), (18, 3)), layer=M3.neg)      # current cell's negative layer can clip it
```

## 9.5 Readback Dependencies and Ordering Trade-Offs

9.5.1 **Acknowledged Order Dependency**: Active-cell readback (9.1.4, item 1) includes only shapes and structures placed prior to executing that readback statement; subsequent placements may render an earlier readback region "stale". This order dependency is a deliberate design choice; the language does not classify stale readback as an error, relying instead on assertions checked uniformly across the final layout (Chapter 16; implementation-level advisory hints belong to informative Appendix F).

9.5.2 **Runtime Readback Dependency Tracking**: Reading back a child structure or external GDS from a parent cell establishes a dependency on the target structure's actual geometric content; implementations track readback dependencies at evaluation time to support incremental recomputation (Appendix F), and any incremental cache must strictly satisfy the cold-versus-warm equivalence requirement of Chapter 5, 5.4.3.

## 9.6 Basic Errors in This Chapter

This chapter defines the following basic errors (uniformly numbered in Chapter 20):

- **E9-1 (Readback result through pass-through reference not exactly representable)**: in conservative mode, during area readback, text readback, or anchor/pin queries on a pass-through placement handle, the exact transformed result across a pass-through `SREF`/`AREF` (non-orthogonal, non-unit-scale, or carrying absolute transformation bits) cannot be represented exactly—an area readback result cannot be represented exactly as a `Region`, or a selected text position or queried anchor/pin coordinate is not an exact rational value (9.1.4, 9.3.2, 9.3.3; Chapter 8, 8.1.7). Lenient mode rounds per configuration without reporting this error (Chapter 0, 0.4.3); pass-through references making no actual contribution to the result never trigger this error.
- **E9-2 (Readback window encounters irrational, self-intersecting, or undefined outline)**: area readback on the queried layer (including inside pass-through references) encounters a P6 irrational diagonal path or P2 round-ended path satisfying the exact interior-intersection decision formula, a self-intersecting polygon whose vertex bounding box intersects the window in interior (self-intersecting polygons cannot be read back as area, with `E9-2` as the sole primary error code in area readback, while direct geometry-to-region conversion uses `E6-1`), or any P1/P7 path with undefined outline (9.3.2 item 7, 9.3.4, 9.3.5, 9.3.6). Takes precedence as primary error code when co-occurring with `E9-1`; not relaxed in lenient mode.
- **E9-3 (Illegal readback window parameter)**: passing a `window` argument to `region()` or `texts()` that is neither `None` nor a `Box`/`Region` (9.1.2).
- **E9-4 (Reading back a negative layer or invalid layer argument)**: passing a negative layer (`D < 0`) to a layer readback interface, or passing a non-`Layer` value to `s.region()`, `p.region()`, or `texts()`/`s.texts()`/`p.texts()` (when the first argument to global `region(x)` is neither a valid geometry/list construction input nor a `Layer`, `E2-2` is reported per 9.1.4) (9.1.3, 9.1.4, 9.2.1).
- **E9-5 (Target cannot be flattened)**: placing an external GDS structure with `flatten=True`, or flattening a structure that contains references carrying `abs_mag` or `abs_angle` bits (9.4.4).
