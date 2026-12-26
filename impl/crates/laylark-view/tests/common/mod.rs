use laylark_record::{Bounds, Layer, display::Capabilities};
use laylark_view::{budget::Budget, session::*};

pub(crate) const LAYER: Layer = Layer(1, 2);
pub(crate) const BOX: Bounds = Bounds { min: [0, 0], max: [256, 256] };
pub(crate) const SCOPE: Scope =
    Scope { covered_box: BOX, layer: LAYER, group: 9, target: Target::Vectors, step: 1 };
pub(crate) const OFFER: Offer = Offer {
    lldb_version: 1,
    filter_groups: true,
    vectors: VECTOR_KINDS,
    planes: ALL_PLANES,
    electrical: Capabilities { connectivity: true, assertions: true, check_full: true },
};

pub(crate) fn session<'a>(budget: &'a Budget<'a>) -> Session<'a> {
    let one = Ratio { num: 1, den: 1 };
    let grid = Grid {
        center: [one; 2],
        dbu_per_pixel: one,
        dpr: Ratio { num: 3, den: 2 },
        offset: [0; 2],
        cross_width: 2,
        halo: false,
    };
    let view = Viewport { grid, device_box: BOX, credit: 1_000_000 };
    Session::open(budget, view, OFFER, OFFER, Default::default()).unwrap()
}

pub(crate) fn key(session: &Session<'_>, n: u64) -> Key {
    Key { stamp: session.stamp(), request: n, tx_id: n + 100 }
}
