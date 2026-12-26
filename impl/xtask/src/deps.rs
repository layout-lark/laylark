//! The layer rules and the bans of the pure crates, on the dependency graph that
//! `cargo tree` prints (normal and build dependencies, every target; dev-dependencies are free).
//!
//! - A crate depends only on crates of its own layer or below (toolchain.md 2.1).
//! - `laylark-host-fs` is for the applications (L6) only (toolchain.md 2.1, rule 2).
//! - `laylark-check` depends on L0 to L2 and `laylark-netlist` only: never on the interpreter
//!   or the layout model, so it stays an independent checker (toolchain.md 2.1, rule 1).
//! - `laylark-testkit` and `xtask` are never a normal or build dependency.
//! - A pure crate's tree holds no other crate's I/O, and none of [`PURE_BANS`].

use std::collections::{BTreeMap, BTreeSet};

use crate::crates::{Kind, Layer, by_name};

/// Crates the tree of a pure crate may not contain: they do network, async or threaded work,
/// read a clock or randomness, or tie the core to JavaScript (toolchain.md 1, 2.1, 11).
pub(crate) const PURE_BANS: &[&str] = &[
    // HTTP and TLS
    "reqwest",
    "ureq",
    "curl",
    "curl-sys",
    "isahc",
    "surf",
    "attohttpc",
    "minreq",
    "http_req",
    "ehttp",
    "awc",
    "hyper",
    "hyper-util",
    "h2",
    "hyper-tls",
    "hyper-rustls",
    "native-tls",
    "rustls",
    "openssl",
    "openssl-sys",
    // async runtimes and thread pools
    "tokio",
    "async-std",
    "smol",
    "async-executor",
    "futures-executor",
    "rayon",
    "rayon-core",
    "threadpool",
    // clocks and randomness
    "chrono",
    "time",
    "rand",
    "rand_core",
    "getrandom",
    // JavaScript glue: the binding uses plain extern "C" functions (toolchain.md 11)
    "wasm-bindgen",
    "js-sys",
    "web-sys",
];

/// The dependency graph: package name to the names it depends on.
pub(crate) type Graph = BTreeMap<String, BTreeSet<String>>;

/// Reads `cargo tree --workspace -e normal,build --target all --prefix depth -f {p}`.
pub(crate) fn parse_tree(text: &str) -> Graph {
    let mut graph = Graph::new();
    let mut stack: Vec<String> = Vec::new();
    for line in text.lines() {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(depth) = line[..digits].parse::<usize>() else { continue };
        let Some(name) = line[digits..].split_whitespace().next() else { continue };
        stack.truncate(depth);
        graph.entry(name.to_string()).or_default();
        if let Some(parent) = stack.last() {
            graph.entry(parent.clone()).or_default().insert(name.to_string());
        }
        stack.push(name.to_string());
    }
    graph
}

/// Everything `root` depends on, directly or not.
fn closure(graph: &Graph, root: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![root.to_string()];
    while let Some(n) = todo.pop() {
        for d in graph.get(&n).into_iter().flatten() {
            if seen.insert(d.clone()) {
                todo.push(d.clone());
            }
        }
    }
    seen
}

/// The problems found in the graph.
pub(crate) fn check(graph: &Graph) -> Vec<String> {
    let mut problems = Vec::new();
    for (from, deps) in graph {
        let Some(a) = by_name(from) else { continue };
        for to in deps {
            let Some(b) = by_name(to) else { continue };
            if let Some(why) = edge_rule(a.name, a.layer, b.name, b.layer, b.kind) {
                problems.push(format!("{from} -> {to}: {why}"));
            }
        }
        if a.is_pure() {
            for d in closure(graph, from) {
                if PURE_BANS.contains(&d.as_str()) {
                    problems.push(format!("{from} is pure but depends on {d}"));
                }
                if by_name(&d).is_some_and(|c| matches!(c.kind, Kind::Io | Kind::Dev)) {
                    problems.push(format!("{from} is pure but depends on {d}, which does I/O"));
                }
            }
        }
    }
    problems
}

fn edge_rule(a: &str, la: Layer, b: &str, lb: Layer, kb: Kind) -> Option<&'static str> {
    if kb == Kind::Dev {
        return Some("the test kit and xtask are dev-dependencies only");
    }
    if lb > la {
        return Some("depends on a higher layer");
    }
    if b == "laylark-host-fs" && la != Layer::App {
        return Some("laylark-host-fs is for the applications only");
    }
    if a == "laylark-check" && !(lb <= Layer::Base || b == "laylark-netlist") {
        return Some("the checker depends on the base layer and laylark-netlist only");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TREE: &str = "\
0laylark-geom v0.0.0 (D:\\impl\\crates\\laylark-geom)
1laylark-num v0.0.0 (D:\\impl\\crates\\laylark-num)
2dashu-int v0.4.1
3rand_core v0.6.4
1laylark-diag v0.0.0 (D:\\impl\\crates\\laylark-diag)

0laylark-check v0.0.0 (D:\\impl\\crates\\laylark-check)
1laylark-eval v0.0.0 (D:\\impl\\crates\\laylark-eval)
2laylark-num v0.0.0 (D:\\impl\\crates\\laylark-num) (*)
1laylark-host-fs v0.0.0 (D:\\impl\\crates\\laylark-host-fs)
";

    #[test]
    fn the_tree_is_read() {
        let g = parse_tree(TREE);
        assert_eq!(g["laylark-geom"].iter().collect::<Vec<_>>(), ["laylark-diag", "laylark-num"]);
        assert_eq!(g["laylark-num"].iter().collect::<Vec<_>>(), ["dashu-int"]);
        assert!(closure(&g, "laylark-check").contains("rand_core"));
    }

    #[test]
    fn the_rules_catch_what_they_should() {
        let problems = check(&parse_tree(TREE));
        let has = |s: &str| problems.iter().any(|p| p.contains(s));
        assert!(has("laylark-geom is pure but depends on rand_core"));
        assert!(has("laylark-check -> laylark-eval: the checker"));
        assert!(has("laylark-check -> laylark-host-fs: depends on a higher layer"));
        assert!(has("laylark-check is pure but depends on laylark-host-fs, which does I/O"));
        assert!(!has("laylark-geom -> laylark-num"));
    }
}
