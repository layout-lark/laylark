/// Laylark 0.2 predeclared names. None, True and False are AST literals.
pub const DEFAULT_PREDECLARED: &[&str] = &[
    "abs",
    "all",
    "any",
    "bool",
    "bytes",
    "dict",
    "enumerate",
    "fail",
    "hash",
    "int",
    "len",
    "list",
    "max",
    "min",
    "print",
    "range",
    "repr",
    "reversed",
    "set",
    "sorted",
    "str",
    "tuple",
    "type",
    "zip",
    "floor",
    "ceil",
    "round",
    "sqrt_floor",
    "sqrt_ceil",
    "name_num",
    "arg_hash",
    "box",
    "polygon",
    "path",
    "text",
    "region",
    "boundary_rec",
    "box_rec",
    "node_rec",
    "path_rec",
    "text_rec",
    "encloses",
    "grid_sites",
    "layer_map",
    "gds_file",
    "place",
    "texts",
    "pin",
    "device",
    "obstruction",
    "anchor",
    "netlist",
    "connectivity",
    "derive_layer",
    "connect",
    "layer_and",
    "layer_or",
    "layer_not",
    "layer_grow",
    "layer_shrink",
    "chip_bounds",
    "assert_keepout",
    "waiver",
    "tech",
    "um",
    "nm",
    "mm",
    "layer",
    "num",
    "ABSTRACT",
    "set_bbox",
    "name_layer",
    "trunc",
    "fixed_num_str",
    "sel",
    "assert_width",
    "assert_space",
    "assert_enclosure",
    "assert_area",
    "assert_symmetric",
    "assert_inside_ring",
    "assert_isolated",
    "assert_connected",
    "assert_param_match",
    "assert_count",
    "DBU",
    "GRID",
    "BaseTech",
    "Layer",
    "Shape",
    "Box",
    "Polygon",
    "Path",
    "Text",
    "Region",
    "RecordShape",
    "Pin",
    "Structure",
    "Placement",
    "LayerMap",
    "Connectivity",
    "DerivedLayer",
    "ConnectRule",
    "NetlistView",
    "Selection",
];

pub(super) fn builtin_type(name: &str) -> bool {
    matches!(
        name,
        "Layer"
            | "Shape"
            | "Box"
            | "Polygon"
            | "Path"
            | "Text"
            | "Region"
            | "RecordShape"
            | "Pin"
            | "Structure"
            | "Placement"
            | "LayerMap"
            | "Connectivity"
            | "DerivedLayer"
            | "ConnectRule"
            | "NetlistView"
            | "Selection"
            | "bool"
            | "int"
            | "num"
            | "str"
            | "bytes"
            | "list"
            | "tuple"
            | "dict"
            | "set"
            | "range"
    )
}

/// Laylark 0.2 names supplied by I-09 v2, before explicit extensions.
pub fn predeclared_v2() -> impl Iterator<Item = &'static str> {
    DEFAULT_PREDECLARED.iter().copied()
}

pub(super) fn system(name: &str) -> bool {
    matches!(name, "ABSTRACT" | "DBU" | "GRID")
}

pub(super) fn removed(name: &str) -> Option<&'static str> {
    Some(match name {
        "float" => "use exact decimal literals or exact division /",
        "dir" => "list names explicitly, or use a dict's .keys()",
        "getattr" => "use d[k] or d.get(k, default) on dicts, or static attribute access",
        "hasattr" => "use k in d on dicts, or the documented attributes of the value",
        _ => return None,
    })
}
