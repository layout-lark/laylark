use laylark_raster::*;
use laylark_view::{
    budget::Usage,
    session::{Grid, Ratio},
};

pub(crate) const PLANES: [Plane; 9] = [
    Plane::Interior,
    Plane::Top,
    Plane::Bottom,
    Plane::Left,
    Plane::Right,
    Plane::TextOrigin,
    Plane::CrossHorizontal,
    Plane::CrossVertical,
    Plane::Vertex,
];

pub(crate) fn budget(limit: u64) -> Budget<'static> {
    Budget::new(Usage { limit, ..Usage::default() }, None).unwrap()
}

pub(crate) fn grid(twice_dpr: i64) -> Grid {
    Grid {
        center: [Ratio { num: 0, den: 1 }; 2],
        dbu_per_pixel: Ratio { num: 2, den: 3 },
        dpr: Ratio { num: twice_dpr, den: 2 },
        offset: [0; 2],
        cross_width: u32::try_from(twice_dpr - 1).unwrap(),
        halo: true,
    }
}

pub(crate) fn spec() -> Spec {
    Spec {
        revision: u64::MAX - 1,
        view: u64::MAX,
        layer: Layer(11, 2),
        group: 17,
        origin: [0, 0],
        width: 16,
        height: 16,
        step: 1,
        planes: ALL_PLANES,
        k: 1,
        cross_width: 1,
    }
}
