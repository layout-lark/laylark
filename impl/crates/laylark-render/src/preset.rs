use super::*;
const CLASSIC: [&str; 16] = [
    "left_hatched",
    "right_hatched",
    "lightly_left_hatched",
    "lightly_right_hatched",
    "dotted",
    "coarsely_dotted",
    "cross_hatched",
    "lightly_cross_hatched",
    "hatch_22_5_down",
    "hatch_22_5_up",
    "vertical",
    "horizontal",
    "grid_sparse",
    "strongly_left_hatched_sparse",
    "strongly_right_hatched_sparse",
    "zig_zag",
];
const METALS: [&str; 8] = [
    "lightly_left_hatched",
    "lightly_right_hatched",
    "hatch_22_5_down",
    "hatch_22_5_up",
    "strongly_left_hatched_sparse",
    "strongly_right_hatched_sparse",
    "hatch_67_5_down",
    "hatch_67_5_up",
];
pub(super) fn index(Layer(l, d): Layer) -> usize {
    (5 * usize::from(l) + 3 * usize::from(d) + usize::from(d / 16)) % 16
}
/// (bitmap, line, cross) in Viewer precedence order.
pub(super) fn stipple(name: &str, ld: Layer) -> (&'static str, &'static str, bool) {
    let name = name.to_ascii_lowercase();
    let word = |list: &str| name.split('_').any(|w| list.split(' ').any(|k| w == k));
    let has = |list: &str| list.split(' ').any(|k| name.contains(k));
    let numbered = |list: &str| {
        name.split('_')
            .any(|w| list.split(' ').any(|k| w.trim_end_matches(|c: char| c.is_ascii_digit()) == k))
    };
    let dashed = ("hollow", "dashed", false);
    if word("pin port") {
        return dashed;
    }
    if word("lbl label txt text") {
        return ("hollow", "dotted", false);
    }
    if numbered("cont licon mcon ct") {
        return ("dotted", "solid", true);
    }
    if numbered("via")
        || word("cut")
        || name.split('_').any(|w| {
            w.strip_prefix('v')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        return ("hollow", "solid", true);
    }
    if has("prbound prbndry boundary bbox areaid") {
        return dashed;
    }
    let metal = name.split('_').find_map(|w| {
        ["metal", "met", "m"].iter().find_map(|k| {
            let n = w.strip_prefix(k)?;
            if n == "top" {
                Some("cross_hatched_22_5")
            } else {
                Some(METALS[n.parse::<usize>().ok()?.saturating_sub(1) % 8])
            }
        })
    });
    let p = if has("nwell") {
        "coarsely_dotted"
    } else if has("pwell dnwell well sub iso") {
        "grid_sparse"
    } else if has("nsdm nplus nimp") {
        "horizontal_sparse"
    } else if has("psdm pplus pimp") {
        "vertical_sparse"
    } else if has("implant sab salicide npc hvi hvntm urpm dualgate dg hv mv") {
        return ("lightly_cross_hatched", "dashed", false);
    } else if word("tap") {
        "cross_hatched"
    } else if word("diff ndiff pdiff active act od comp") {
        "dotted"
    } else if numbered("poly po") || word("gate") {
        "strongly_right_hatched_dense"
    } else if numbered("li") || word("m0") {
        "left_hatched"
    } else if let Some(p) = metal {
        p
    } else if word("metal met") {
        "left_hatched"
    } else if has("mim cap") {
        "checkerboard_2px"
    } else if word("res") {
        "zig_zag"
    } else if word("ind") {
        "grid"
    } else {
        CLASSIC[index(ld)]
    };
    (p, "solid", false)
}
