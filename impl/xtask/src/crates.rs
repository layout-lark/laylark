//! The crates of the workspace, their layers and kinds (impl/README.md "Layers").
//!
//! This table is the source of truth for the layer rules; `cargo xtask ci` fails when it and the
//! `members` list of impl/Cargo.toml disagree.

/// The layers, from the bottom. A crate may depend on crates of its own layer or below
/// (toolchain.md 2.1), with the exceptions in `deps.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Layer {
    Diag = 0,
    Host = 1,
    Base = 2,
    Layout = 3,
    Language = 4,
    Tool = 5,
    App = 6,
    Dev = 7,
}

/// What the rules ask of a crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Base and language layers (L0 to L4): pure, `#![forbid(unsafe_code)]`, never any float.
    Strict,
    /// Pure tools and the WebAssembly binding: no files, clocks, threads; display code may
    /// lift the float ban for its own crate.
    Pure,
    /// Does input and output: the conformance runner and the applications.
    Io,
    /// Development only: the test kit (dev-dependency only) and xtask.
    Dev,
}

pub(crate) struct Krate {
    pub(crate) name: &'static str,
    pub(crate) dir: &'static str,
    pub(crate) layer: Layer,
    pub(crate) kind: Kind,
}

impl Krate {
    /// Builds for `wasm32-unknown-unknown` and runs its tests on `wasm32-wasip1`.
    pub(crate) fn is_pure(&self) -> bool {
        matches!(self.kind, Kind::Strict | Kind::Pure)
    }
}

const fn k(name: &'static str, dir: &'static str, layer: Layer, kind: Kind) -> Krate {
    Krate { name, dir, layer, kind }
}

use Kind::{Dev, Io, Pure, Strict};
use Layer::{App, Base, Diag, Host, Language, Tool};

pub(crate) const CRATES: &[Krate] = &[
    k("laylark-diag", "crates/laylark-diag", Diag, Strict),
    k("laylark-host", "crates/laylark-host", Host, Strict),
    k("laylark-num", "crates/laylark-num", Base, Strict),
    k("laylark-geom", "crates/laylark-geom", Base, Strict),
    k("laylark-gds", "crates/laylark-gds", Base, Strict),
    k("laylark-compare", "crates/laylark-compare", Base, Strict),
    k("laylark-syntax", "crates/laylark-syntax", Base, Strict),
    k("laylark-evidence", "crates/laylark-evidence", Base, Strict),
    k("laylark-record", "crates/laylark-record", Base, Strict),
    k("laylark-layout", "crates/laylark-layout", Layer::Layout, Strict),
    k("laylark-eval", "crates/laylark-eval", Language, Strict),
    k("laylark-check", "crates/laylark-check", Language, Strict),
    k("laylark-netlist", "crates/laylark-netlist", Language, Strict),
    k("laylark-fmt", "crates/laylark-fmt", Tool, Pure),
    k("laylark-edit", "crates/laylark-edit", Tool, Pure),
    k("laylark-view", "crates/laylark-view", Tool, Pure),
    k("laylark-import", "crates/laylark-import", Tool, Pure),
    k("laylark-raster", "crates/laylark-raster", Tool, Pure),
    k("laylark-conformance", "crates/laylark-conformance", Tool, Io),
    k("laylark-cli", "crates/laylark-cli", App, Io),
    k("laylark-lsp", "crates/laylark-lsp", App, Io),
    k("laylark-render", "crates/laylark-render", App, Io),
    k("laylark-serve", "crates/laylark-serve", App, Io),
    k("laylark-host-fs", "crates/laylark-host-fs", App, Io),
    k("laylark-wasm", "bindings/laylark-wasm", App, Pure),
    k("laylark-testkit", "crates/laylark-testkit", Layer::Dev, Dev),
    k("xtask", "xtask", Layer::Dev, Dev),
];

pub(crate) fn by_name(name: &str) -> Option<&'static Krate> {
    CRATES.iter().find(|c| c.name == name)
}

/// The `members` entries of impl/Cargo.toml, in order.
pub(crate) fn members(cargo_toml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in cargo_toml.lines() {
        let line = line.trim();
        if !inside {
            inside = line.starts_with("members") && line.ends_with('[');
            continue;
        }
        if line.starts_with(']') {
            break;
        }
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some(rest) = line.strip_prefix('"')
            && let Some(end) = rest.find('"')
        {
            out.push(rest[..end].to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_read() {
        let toml = "[workspace]\nmembers = [\n  # a\n  \"crates/a\",\n  \"b\", # c\n]\nx = 1\n";
        assert_eq!(members(toml), ["crates/a", "b"]);
    }

    #[test]
    fn the_table_is_ordered_by_layer() {
        assert!(CRATES.windows(2).all(|w| w[0].layer <= w[1].layer));
        assert!(CRATES.iter().all(|c| (c.kind == Kind::Strict) == (c.layer <= Language)));
    }
}
