# Interfaces

The interfaces between work packages (`docs/design/work-breakdown.md` section 3). Each has one
document here, `I-NN-<name>.md`, saying who provides it, who uses it, its status and where its
machine-readable part (Rust traits and types, JSON Schemas) lives: always in the provider's
crate.

Rules (work-breakdown section 1, rules 4 and 5; section 6.5):

- Status is one of *not started*, *draft*, *frozen vN*.
- A freeze is its own PR that only changes the status, sent to every user's session; the users
  get two working days to comment before it.
- With the freeze the provider hands over a stub that compiles: whatever is not implemented yet
  returns a "not implemented" error, so users can build against the interface at once.
- A frozen interface only grows by backward-compatible additions. An incompatible change needs
  the provider, every user and the project manager to agree, and raises the version.

| No. | Interface | Provider | Main users | Document | Status |
| --- | --- | --- | --- | --- | --- |
| I-00 | Diagnostics, source positions, logical paths | W01 `laylark-diag` | all | [I-00](I-00-diagnostics.md) | frozen v1 |
| I-01 | Host paths, overlays and file identity | W01 `laylark-host` | W12, W13, W15, W17, W20, W24 | [I-01](I-01-host.md) | frozen v1 |
| I-02 | Exact numbers | W02 `laylark-num` | W03, W05, W11, W14, W15 | [I-02](I-02-numbers.md) | frozen v1 |
| I-03 | GDS record model, reading and writing | W04 `laylark-gds` | W06, W11, W13, W24, W25 | [I-03](I-03-gds.md) | frozen v1 |
| I-04 | Geometry kernel (v1) | W03 `laylark-geom` | W06, W11, W15, W16, W21, W24 | [I-04](I-04-geom.md) | frozen v1 |
| I-05 | Appendix E JSON, preflight validation and snapshots | W05 `laylark-evidence` | W06, W07, W12, W15, W21, W23–W25 | [I-05](I-05-evidence.md) | frozen v1 (E.1 helpers) |
| I-06 | Evaluation record and display blocks¹ | W25 `laylark-record` (with W08 and W16) | W04, W08, W09, W10, W15, W16, W17, W26 | [I-06](I-06-eval-record.md) | frozen v1 |
| I-07 | Viewer session and replacement transactions | W16 `laylark-view` | W09, W10, W17, W20, W26 | [I-07](I-07-session.md) | Laylark 0.2 |
| I-08 | Layout model | W11 `laylark-layout` | W15 | [I-08](I-08-layout.md) | Laylark 0.2 |
| I-09 | Syntax trees, builder and printer | W14 `laylark-syntax` | W15, W18, W19, W24 | [I-09](I-09-syntax.md), [v2](I-09-v2-proposal.md) | frozen v1, frozen v2 |
| I-10a | In-process evaluation | W15 `laylark-eval` | W13, W17, W19, W20, W24, W07, W16 | [I-10a](I-10a-evaluation.md) | Laylark 0.2 |
| I-10 | Load without evaluating an entry | W15 `laylark-eval` | W19, W24, W10, W17 | [I-10](I-10-load.md) | Laylark 0.2 |
| I-11 | Netlist views, replay and rounding events | W12 `laylark-netlist` | W15, W21 | [I-11](I-11-netlist.md) | frozen v1 |
| I-12 | GDS import, mapping manifest and verification report | W24 `laylark-import` | W13, embedded clients | [I-12](I-12-import.md) | draft (Laylark 0.2) |
| I-13 | Independent checking and connectivity | W21 `laylark-check` | W13, W17, W20 | [I-13](I-13-check.md) | frozen v1 |
| I-14 | Subcommand registration | W13 `laylark-cli` | W04–W07, W12, W15, W18–W21, W24 | [I-14](I-14-subcommands.md) | frozen v1 |
| I-15 | Viewer embedding | W10 | outside pages, W20 | | not started |

¹ Was `laylark-scene/1` and `laylark-trace/1`; `eval-record.md` section 8 (decided in §9.21)
turns it into `laylark-record/1` with display block messages.
