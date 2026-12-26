# I-09 v2 migration notes for Laylark 0.1

Use the [I-09 v2 contract](../../interfaces/I-09-v2-proposal.md) for the
current API and status. These notes explain migration from
[frozen I-09 v1](../../interfaces/I-09-syntax.md) for W15, W18, W19 and W24.
The language baseline is Laylark 0.1 at `ccab6c9`. Interface revision v2
requires explicit entry points throughout this review.

## Source marker and generation

| Entry points | Accepted or generated marker | Checked AST version |
| --- | --- | --- |
| Historical `parse`, `scan_package` on package candidates, `ModuleBuilder::new` and `Default` | `from __future__ import laylark_1_0` (`FILE_MARKER`) | `(1, 0)` |
| `parse_v2`, `scan_package_v2`, `ModuleBuilder::new_v2` | `from __future__ import laylark_0_1` (`FILE_MARKER_V2`) | `(0, 1)` |

Both v2 readers reject the historical marker with `E1-1` and suggest the 0.1
marker, even when the scan finds no package. The scanner ignores unrelated
markerless files and validates package headers independently of later syntax
errors. Always parse the full source before execution. Read `Ast::language_version()`
after checking the file. The lossless CST retains the supplied bytes.
`write_module` uses the builder's choice and records the emitted marker range
when `PrintOptions::record_ranges` is enabled.
Callers migrating generated files must select the corresponding builder and
reader together. Only the differential tests adapt copies of old fixtures.

## Decisions and compatibility

The table describes observable changes when callers select the 0.1 front end.

| Area | v1 behavior | v2 behavior and migration |
| --- | --- | --- |
| Layer construction | `gds` is predeclared. | Predeclare `layer` and the type `Layer`. An unbound `gds` gets `E3-1` with a migration hint. Rewrite only references to the old builtin. Preserve user bindings, attributes, argument labels, strings, paths and `gds_file`. |
| System constants | `REQUIRED` is reserved and can be the full RHS of a class attribute. | Replace it with `ABSTRACT`. Unbound `REQUIRED` gets `E3-1` and a hint. Mark the declaring class `@abstract` and migrate each placeholder in context. Check writes to the new system constant, including attribute writes, first (`E3-12`). User-defined old names resolve normally. |
| Annotations | Assignment annotations become excluded statements. Parameter and return annotations leave presence flags. | Accept initialized single-name annotations in module, local and class scopes, annotated parameters (including variadic parameters) and returns. Preserve the annotation itself. A missing initializer or annotated attribute, subscript or unpacking target gets `E1-5`. Suggest a concrete initializer, or `= ABSTRACT` for an abstract attribute. Lambdas keep unannotated parameters. |
| Type expressions | Subscripts, tuples and bitwise OR are ordinary expressions. | Preserve ordered type arguments, dotted class names, unions, `None` and all ranges. Distinguish type positions from ordinary expressions, including `list[Box](raw)`. A union inside a container slot reaches evaluation for `E2-2`. Preserve ordinary subscripts, slices and bitwise OR. |
| Classes and methods | Class decorators and decorated methods get `E1-6`. | Accept one bare `@abstract` on a top-level class. Record class membership and the exact position of each ordinary or cell method. Accept method `@cell` and `@cell(...)` with optional `name=` and `check_flatten=`. Invalid or stacked class decorators and forbidden method decorators get `E1-6`. Retain `E5-2` for a cell returning a value. |
| Placeholders | The resolver permits the old constant on a class assignment only. | Mark an abstract attribute's complete RHS or a non-initializer method's sole body statement after an optional docstring. Include abstract cell methods. Record parentheses and reject other uses of `ABSTRACT` at resolution with `E2-12`, even in dead code. An explicitly abstract class may have no placeholders. |
| Numeric source | `NumberLiteral::value` returns an exact rational. The canonical builder can print an integral value as `1`. | W15 must read the source category as well as the exact value. W18 and W24 must choose the intended category when generating values. Preserve the existing canonical builder and its output. An explicit integral-valued `num` prints as `1.0`. Runtime display and evidence text are separate operations. |

The default predeclared block must also cover `num` and the domain type names in the
baseline §1, including `Shape`. Follow that table's distinction between type names, callable
constructors, `type(x)` strings and display text. A domain type name in an expression is
not a geometry constructor. The declaration stub is for tools. Runtime startup uses the
prelude alone. The `l_` prefix is a case convention.

## Information shared with consumers

- Preserve source-order CST leaves, trivia ownership, UTF-8 byte spans and original literal
  spelling. The existing colon, arrow, brackets, dot, ellipsis, bar and decorator tokens
  suffice. A generated annotation must have an independently selectable range. Keep both
  a method's decorator range and the range starting at its `def` keyword for diagnostics.
- Keep the assignment's target and RHS accessible to existing binding, import and export
  logic. Attach an optional type expression to each annotated binding site, parameter and
  return position. Expose its tree and ranges through accessors. Preserve repeated writes
  in different branches, including which RHS is a direct literal or comprehension. A slot
  alone cannot describe which annotated assignment executed. Link each write to its
  lexical slot, including parameter rebinding, unpacking, augmented assignment and loop
  targets. W15 tracks whether the declaration executed on the current path and applies
  its constraint to subsequent writes (§3.3).
- Preserve type arguments in written order, with nesting, qualification, union branches,
  and the difference between an omitted annotation and an explicit `None`. Expose type
  references separately from value reads. W19 needs the spelling and declaration reached
  at each reference. W15 needs the type expression, defining module and original site.
  In `def f(list, x: list[Box])`, the annotation lookup sees the builtin
  container type. The body expression `list[Box](raw)` uses the local parameter.
  Resolve qualified class names through the actual import binding so two package
  versions with the same class spelling can identify different classes at load time.
- Expose the declaring class and method IDs, class decorator and abstract status, method
  kind, placeholder site, original method body, and optional decoded name template with
  its source anchor. Preserve the receiver and every parameter's spelling, normalized
  name, order, kind, default expression, annotation and location, plus the return
  annotation. Keep the defining signature distinct from the implementation signature.
  An inherited implementation may execute on a different receiver.
- Class bodies have their own lookup rules. Method bodies and template locals need the
  receiver parameter and access to the defining module. A bare decorator has no call
  arguments. Resolve decorator arguments in their definition context. Preserve
  each permitted argument form in source order.
- Add dedicated construction paths for type expressions, initialized annotations,
  annotated signatures, abstract classes and class cell methods. Keep existing parameter
  struct literals and ordinary top-level builder calls usable. Avoid silently supplying
  `tech=` or synthesizing an executable placeholder body. W18 needs fragment precedence,
  exact source boundaries and per-occurrence output ranges. W24 needs direct typed
  construction of `layer(68, 20)`, annotated attributes and methods without source splicing.
  Review new public enum variants and fields for exhaustive matches and struct literals.

## Checks by phase

W14 checks the syntax and binding rules in the table, including the first system-constant
write before duplicate definitions or invalid placeholder uses. The spellings `abstract`
and `cell` are contextual. Preserve `E2-8` for the existing removed Starlark builtins.

Under §1.3.6, W14 reports `E18-7` during syntax validation for bare top-level `@cell`
and `@entry`. A class cell may use bare `@cell` or `@cell(...)`. Its first parameter
must be an ordinary parameter without a default. A same-name initializer requires
exactly one such parameter and cannot carry `@cell`. Violations get `E1-6`. The receiver
may have any legal name subject to the cell parameter reservation of `name` (`E5-3`).
Ordinary non-initializer methods have no syntactic receiver count or default restriction.

For both `@cell(tech=P, check_flatten=True)` and method `@cell(check_flatten=flag)`,
W14 resolves option expressions in the enclosing scope. Read
`Definition::decorators` and the ordered `Expr::Call` arguments. Each
`Argument::Named` preserves the label's `Name::span` and a separate value
expression ID. Code generation rejects duplicate keywords and explicit
method `tech=` before printing.

### Argument order and decorator binding

W14 checks argument order before interpreting special forms, including
`load`, `use`, `package`, class bases and decorators. A positional argument
after a keyword, a keyword after `**` or a second `**` gives `E1-3`.
Ordinary calls preserve all argument occurrences. W15 evaluates arguments
left to right in written order, including `*args` and `**kwargs`, before
checking duplicate bindings, including duplicates introduced by expansion
(§§3.4.2–3). Read `Argument::named_span(ast)` for each complete named item.
It includes internal trivia and grouping and excludes trailing trivia and
commas. It returns `None` for positional and expansion arguments.

For `@cell` and `@entry`, W14 rejects `Argument::Star` at the star (`E1-3`)
and retains a final `Argument::DoubleStar` with its operand for static checks.
W14 checks the string literal and decoded field syntax of **every** cell
`name=` (`E5-3`). Only the **last** template is retained for field name
resolution. Each field has a separate CST and AST in a parenthesized decoded
snapshot. Map `Resolution::template_fields` by definition and part index.
Anchor field diagnostics at the original literal. An unbound name gives
`E5-3`. System constant writes, removed builtins and invalid `ABSTRACT` uses
retain `E3-12`, `E2-8` and `E2-12` respectively. Thus
`@cell(name="{missing}", name="ok")` reaches loading and fails with `E3-8`.
Reversing those arguments gives static `E5-3`.

At definition time W15 binds from the ordered decorator arguments
(§§5.2.6–7, 5.6.2). Use `E3-8` for cell argument errors and `E5-4` for entry
argument errors in steps 1 and 2.

1. Reject any `Argument::Positional` before evaluating options. Treat any
   surviving `Argument::Star` the same way.
2. Visit **all** remaining arguments left to right. On `Argument::DoubleStar`
   stop immediately without evaluating its operand. Reject unknown keys
   and, for cells, repeated keys when reached, without evaluating that item.
   Cells recognize `name`, `tech` and `check_flatten`. Evaluate each accepted
   option once before advancing. In `@cell(tech=fail("earlier"), **{})`,
   the earlier `E2-9` wins. In `@cell(tech=BaseTech, **fail("late"))`,
   the result is `E3-8`.
3. After all options succeed, require valid top-level `tech=` or, for a cell
   method, a `BaseTech` owner and no explicit `tech=` (`E18-7`). Thus a
   top-level `@cell(check_flatten=1)` gives `E18-7`.
4. Finally require the saved cell `check_flatten` value to be strictly
   `bool` (`E2-2`, default `False`). In
   `@cell(tech=BaseTech, check_flatten=1, other=0)`, step 2 gives `E3-8`.

Decorator checks point to the start of the decorator call. Errors evaluating
an argument point to the failing subexpression. W15 evaluates cell template
fields at call time only when the caller omitted the reserved `name` override
(§5.2.3). `check_flatten` remains available as an ordinary user parameter.

### Evaluation and class completion

W15 retains the effective implementation’s `check_flatten` setting.

W15 evaluates bases and types, rejects inheritance from builtin value types and checks
cell returns against `Structure`. At class completion during `ModuleLoad`, step 3
follows the completeness and attribute checks. It
compares each effective C3 non-initializer method against every defining ancestor.
Exclude the implicit receiver from user parameter name matching. Preserve required
versus optional status under §9.25 and require defaults on added trailing parameters.
For `E3-13`, W14 supplies the keyword and assignment ranges. W15 retains the
last executed binding of each member, including replacements inside and outside the
class. Point to that statement (`def`, `m = ...` or `C.m = ...`) and relate the conflicting
ancestor's effective binding. For an inherited conflict without an explicit
override, point to the subclass's `class` and relate both effective bindings. Complete
these checks across all classes before initialization and freezing. Entry compatibility
later rejects an abstract implementation with `E18-11`.

Under §9.2, W15 checks an annotated default as its `def`
executes (`E2-2` at the default expression). The override check compares default
presence without comparing default values. Under the reporting rules
in §9.1 and appendix E, a successful `int(num)` conversion emits `warning:int-from-num`
at the call start. W01 owns diagnostic registration.

W15 retains the declaration-visible signature when a bound method is read. For
`fn = tech().NMOS` followed by `fn(*args, **kw)`, the stored handle must enforce the
original interface even through a helper function. Bind the expanded arguments against
that signature before applying implementation defaults. Reject private arguments with
`E3-8`. Check the selected process receiver at the class cell call (`E18-4`) before
evaluating its name template. Keep class methods out of the top-level cell preflight.

W15 owns numeric promotions, operator results, conversion warnings, typed container
creation and mutation through aliases, and runtime identity. In particular, `1` and `1.0`,
and `[]` and `list[int]()`, can lead to different results inside an unannotated cell.
Preserve the actual post-binding numeric kinds, nested container labels, representative
keys, defining method and receiver in snapshots where observable. Content equality and
the public `arg_hash()` text cannot establish cache identity. I-02 continues to supply
exact values and bit budgets. W14 needs no change to its numeric representation.
W15 and the domain packages check the actual layer arguments, shape values and anchors.

Keep the difference between `floor(x)`, `floor(x, 1)`, `floor(x, grid=1)` and
`floor(*args, **kw)` in the ordered argument tree. W15 records whether the caller
supplied the grid after argument expansion and before filling defaults. That bit
selects the result kind for `trunc`, `floor`, `ceil`, `round`, `sqrt_floor` and `sqrt_ceil`,
including indirect calls. When an override inherits a type, W15 rechecks the
stored default and promotes its slot if needed. Preserve the original default
location for `E2-2` and never evaluate its expression a second time.

## Numeric source and declaration identity

`NumberLiteral::is_int_literal(cst)` distinguishes source forms independently of
`NumberLiteral::value(cst, max_bits)`. To regenerate a value with a known category,
choose `FragmentBuilder::int` or `FragmentBuilder::num`. The existing `number` method
continues to emit canonical I-02 text. Source-preserving edits use the original CST.

The review tests check the exact CST of annotated abstract and concrete cell declarations.
They also check existing value lookups, slot reuse, ordinary method owners and argument
forms. Explicit v2 tests check semantic acceptance of annotated declarations, class
cell binding and their diagnostics. They check the declaration
IDs of both `Interface.VIA` and `Impl.VIA`. W15 must also check the inherited
method case where the runtime receiver differs from the defining class.

## Opt-in implementation

Use `parse_v2` and `scan_package_v2` explicitly. Resolution follows the checked tree.
Existing entry points and historical fixtures retain v1 behavior. Keep value
shadowing lexical, including for the new predeclared builtins `trunc` and
`fixed_num_str`. Allow `tuple[()]`, fixed slots
and `tuple[T, ...]`. Other ellipses get `E1-5` with a spelling hint.

### Static type roots and class lookup

The reference here is Laylark 0.1, §§1.3.7, 1.4.2,
3.1.4, 3.1.9–10 and 3.7.1/6. Unqualified builtin type names bind directly to
the builtin, even with a same-name class member or variable. Other names and
the roots of dotted paths skip all function and comprehension locals. A class
attribute annotation or a method signature can read the class namespace, with
module and then predeclared fallback. An annotation in the method body skips
the class, just as an ordinary method-body read does.

Resolve every root statically, including nested type arguments, dead branches
and uncalled functions. An unbound root fails with `E3-1`, an unshadowed removed
builtin with `E2-8` and a suggestion, and an `ABSTRACT` root with `E2-12`.
The module-wide `E3-12` check remains first, including comprehension targets
in decoded name templates. Reading `GRID` in such a template remains legal.
After checking duplicate definitions, visit each parameter's annotation and
then its default expression in written order, including variadic and keyword-only
parameters. Visit the return annotation last, before the body. The removed-name
sentinel takes priority over an undefined-name error for that same name only.
This static pass reads no values. W15 evaluates definitions under §3.4.4.

Within a comprehension check the first iterable in the enclosing block, then
the clauses and finally the output in the comprehension block. An inner lambda
can capture the iteration variable even in a class body. Only a bare identifier
may be subscripted in type syntax. A dotted path without a subscript still
requires static root lookup.

For multiple system bindings in one cell name template, select the first by
field order and then by decoded byte offset within that field. The primary
location remains the opening quote of the original string (§§3.6.3 and 5.2.3).
The resolver keeps this ordering key only during the system-constant scan.

### Contextual imports

Under §§1.2.3 and 4.3.1, v2 checks bindings within each lexical block.
Only a binding of `use` in the module block itself, including control-flow
targets and names introduced by `load`, disables module import recognition.
In that case `p = use(...)` is an ordinary assignment even before `use`
is initialized. W15 checks the module slot for `E3-2` at the read.

A local binding shadows the contextual name within its scope and any capturing
scope. Defaults use the defining block. A class member is visible to a method
default but invisible to the method body. The first iterable of a comprehension
uses the outer scope. Cell templates see parameters and module bindings.
An unshadowed `use` requires a direct module-level single-name import.
Other value reads and calls fail with `E4-1`. V1 retains its file-wide test.

Remove `BOUNDARY` from system and predeclared names. Add `set_bbox`, `name_layer`,
`sel` and the following complete assertion set alongside `waiver`:
`assert_keepout`, `assert_symmetric`, `assert_inside_ring`, `assert_connected`,
`assert_isolated`, `assert_param_match`, `assert_count`, `assert_width`,
`assert_space`, `assert_enclosure`. No aliases for `assert_open`, `assert_short` or
`assert_same_net`. Keep `stop`, `within`, `pin_map` and `own` ordinary labels or
attributes. Repeated bbox declarations, assertion guards and geometry belong downstream.
The system constants are `ABSTRACT`, `DBU` and `GRID`. The standard package `geometry`
uses ordinary package loading.

Preserve the direct list/dict display or comprehension at each positional and keyword
argument and recursively at each nested element, key and value. Grouping is transparent.
A tuple literal carries context to its children without acquiring a mutable label.
A comprehension retains the source of each iteration's element or key/value pair.
A reference, returned value or star expansion cuts propagation. Keep the operand and
the expansion kind for ordinary evaluation. W15 chooses the visible formal after
binding and applies contextual tags only along direct edges. Keep `set[T](...)`
explicit. H2 encodes post-binding numeric kinds and container labels downstream.
Formatting must preserve `1.0` as a num even when it compares equal to `1`.

## Consumer API examples

- Obtain an `Ast` via `parse_v2`. When `file.module()` returns `Some(module)`,
  call `resolve(module, &options)`.
  `predeclared_v2()` iterates the default names before any caller extensions.
  `Ast::assignment_annotation`, `Parameter::annotation` and
  `Definition::return_annotation` return optional expression IDs. Follow ordinary
  expression children in source order. Use `Ast::is_ellipsis` for the terminal
  `tuple[T, ...]` marker represented by `Expr::Excluded` in the shared enum.
  `Resolution::type_reference` gives the root lookup plan. For
  `TypeReference::Class(id)`, read
  `resolution.class_accesses[id.index()]` for its class slot and optional
  outer fallback. In `class C`, a preceding `T = A` supplies the type in
  `def f(self, x: T) -> T`. Before that assignment, use the outer binding if
  available. W15 handles slot availability, the class under construction,
  member lookup on a resolved package or class, and type-value checks.
  Value references retain lexical slots.
- For each name target, `Resolution::target_binding` returns scope and slot.
  `Ast::member` gives the defining class, cell flag and optional placeholder.
  Pair the syntax tree identity with the statement ID. Use `Ast::binding_span`
  for each executed binding and `Parameter::default_span` for its ungrouped default.
- Query `Argument::direct_container` at the call boundary. Recurse through the returned
  child IDs via `Ast::direct_container`. Save each witness beside the evaluated value.
  This avoids propagating through an expansion even when its operand is a literal.
- Build types with `type_name`, `union_type` and `container_type`. Use
  `annotated_assign`, `define_v2` with `AnnotatedParameter` and `FunctionStyle`,
  and `abstract_class`. `FunctionStyle::ClassCell(None)` prints bare `@cell`.
  `number_literal` carries the source category through exact conversion.
  Existing module and fragment writers record each type expression occurrence.

The 16-byte AST head is unchanged. The optional review table uses one pointer per
tree, with ordered sparse indexes for annotated assignments, members, markers
and type references. IDs use 32 bits. Queries are logarithmic in index size.
Argument views borrow existing slices and allocate nothing. Each parse and resolution
owns its tables independently, with no shared mutable state.

For a differential run, set `LAYLARK_EQ_DIR` to a fresh absolute directory, run
`cargo test --locked -p laylark-syntax`, then run
`python -I -B tools/replay_v2.py <same-directory>` from this crate. The script
reads the pinned Python sources through a temporary archive. It compares ordered
changes against the original fixtures and separately checks the review probes.
The frozen prototype at `ccab6c9` and the opt-in Rust resolver share all 104
predeclared names. Probes cover direct and keyword calls, shadowing by
parameters and module definitions, and decorator option binding sites.

## Sign-off checklist for freezing v2

- [ ] W14 verifies syntax, slots, phase/position, source fidelity and both targets.
- [ ] W15 verifies declaration identity, effective bindings, argument origins and H2.
- [ ] W18 verifies category-safe regeneration, precedence, ranges and edits.
- [ ] W19 verifies type/value lookup, references and migration diagnostics.
- [ ] W24 verifies typed construction and legacy source compatibility.
- [ ] Project manager records all approvals and schedules a separate status-only freeze.

## Acceptance and rollout

1. Keep the original 2,369 S3 sources and 1,177 resolver inputs as a historical baseline.
   Review each changed outcome against the revised standard and a pinned updated prototype.
   Compare phase, primary code and source location, annotated tree shape, binding roles
   and lossless bytes. Retain the old expectation and record the specific reason for
   each approved delta. The v1 normalized number dump alone loses integral-valued decimals.
2. Review S3 `gen/g086_fault.lyk` and test files `t_1f1039be0c`, `t_2702edfc60`,
   `t_5e5205ba71` and `t_9ff39e21d1` for annotation acceptance or changed suggestions.
   Check resolver chapter 1 cases 126, 140, 169 and 170 and the 15 chapter 3 inputs using
   `REQUIRED` individually. Check the method with explicit `tech=` in S3 `t_0236a6ff2a`
   and chapter 1 case 114 for a phase change. A spelling occurrence alone never authorizes
   a fixture change.
3. Reparse generated modules and edited fragments. Include `0xFE`, `1`, `1.0`, `1e0`,
   negative powers, `4 / 2`, direct and copied typed containers, aliased methods and
   expanded arguments. Check annotated and unannotated declarations, shadowing, invalid
   targets and missing initializers. Check both kinds of class cell, template access to
   the receiver, optional signature tails, and the positive program and independent
   negative cases from baseline §8 in their assigned phases.
4. Collect explicit responses from W14, W15, W18, W19, W24 and the project manager.
   Allow two working days for review and freeze in a separate status-only PR.
   A freeze leaves v1 entry points intact. Any incompatible change to defaults
   requires separate agreement under the interface rules.
