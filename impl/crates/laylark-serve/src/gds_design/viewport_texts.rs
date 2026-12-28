//! Lightweight viewport-visible TEXT query for desktop RGBA overlay rendering.
//!
//! Delegates the OS-free query kernel to `laylark_raster::viewport_texts` while supplying
//! native `Source::File` / `Source::Packed` / `Source::Spilled` backing storage.
use super::*;
pub use laylark_raster::viewport_texts::{
    ViewportTextItem, ViewportTextReply, ViewportTextRequest, ViewportTextStep,
};
use laylark_raster::viewport_texts::{ViewportTextSource, query_viewport_texts};
use laylark_record::{blob::ReadAt as _, prov::DefaultProvenance};

pub type TextSnapshot = Box<
    dyn FnOnce(&ViewportTextRequest, &AtomicBool) -> io::Result<ViewportTextReply> + Send,
>;

impl ViewportTextSource for Shared<'_> {
    fn graph(&self) -> &Graph {
        self.graph
    }

    fn cells(&self) -> &[CellInfo] {
        self.cells
    }

    fn segment(&self, hash: Hash) -> Option<&Segment> {
        self.segments.get(&hash).copied()
    }

    fn load_raw_bytes(
        &self,
        h: Hash,
        len: u64,
        page: Option<(u32, usize)>,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Stale);
        }
        let index = self.index;
        match self.source {
            Source::Packed(src) => {
                let side = Sidecar::open(&src, src.len() as u64)?;
                Ok(index.packed_bytes(&side, h, len)?)
            }
            Source::Spilled(store, blocks, _) => Ok(index.packed_bytes_at(&store, blocks, h, len)?),
            Source::File(file, ..) => {
                if let Some((node, p)) = page {
                    let seg = self
                        .segments
                        .get(&index.structures.get(&node).ok_or(Error::Stale)?.segment)
                        .ok_or(Error::Stale)?;
                    Ok(index.rebuild_gds_page(
                        node,
                        p,
                        seg,
                        &file::LocalReader { file, cancel: Some(cancel), abort: None },
                        file,
                    )?)
                } else {
                    let blob = file.get(h)?.ok_or(Error::Stale)?;
                    let mut bytes = vec![0; usize::try_from(len).map_err(|_| Error::Capacity)?];
                    let mut at = 0;
                    while at < bytes.len() {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(Error::Stale);
                        }
                        let n = blob.read_at(at as u64, &mut bytes[at..])?;
                        if n == 0 {
                            return Err(Error::Stale);
                        }
                        at += n;
                    }
                    if Hash::of(&bytes) != h {
                        return Err(Error::Stale);
                    }
                    Ok(bytes)
                }
            }
        }
    }

    fn load_provenance(&self, node: u32) -> Result<Option<DefaultProvenance>> {
        let Some(&block) = self.index.provenance.get(&node) else {
            return Ok(None);
        };
        let payload = match self.source {
            Source::Packed(src) => {
                let side = Sidecar::open(&src, src.len() as u64)?;
                side.block_bytes(block as usize, src.len() as u64)?
            }
            Source::Spilled(store, blocks, _) => {
                let desc = blocks.get(block as usize).ok_or(Error::Stale)?;
                let len = usize::try_from(desc.length).map_err(|_| Error::Capacity)?;
                let mut buf = vec![0u8; len];
                let mut got = 0usize;
                while got < len {
                    let n = store.read_at(desc.offset + got as u64, &mut buf[got..])?;
                    if n == 0 {
                        return Err(Error::Stale);
                    }
                    got += n;
                }
                buf
            }
            Source::File(..) => return Ok(None),
        };
        let info = self.graph.node(node).ok_or(Error::Stale)?;
        let count = info
            .counts
            .iter()
            .try_fold(0u64, |a, &n| a.checked_add(n))
            .ok_or(Error::Capacity)?;
        Ok(Some(DefaultProvenance::decode(&payload, count)?))
    }

    fn companion(&self, node: u32, page: u32) -> Option<&[Placement]> {
        let Source::File(_, payloads, ..) = self.source else {
            return None;
        };
        payloads.placements.get(&(node, page)).map(Vec::as_slice)
    }

    fn read_chunk_edges(
        &self,
        chunk: &Chunk,
        cancel: &AtomicBool,
    ) -> Result<Option<Vec<Placement>>> {
        let Source::File(file, _, names, _) = self.source else {
            return Ok(None);
        };
        let edges = file.with_chunk(chunk.range.clone(), cancel, |buf| {
            build::read_chunk(laylark_gds::reader::Input::Slice(buf), names, chunk)
        })?;
        Ok(Some(edges))
    }
}

impl Shared<'_> {
    pub(crate) fn query_viewport_texts(
        &self,
        req: &ViewportTextRequest,
        dbu_um: f64,
        cancel: &AtomicBool,
    ) -> Result<ViewportTextReply> {
        query_viewport_texts(self, req, dbu_um, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laylark_view::query::{CellDisplay, ObjectFilter};
    use std::sync::atomic::AtomicUsize;

    const IDENT: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

    fn rec(code: u8, ty: u8, data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(4 + data.len()).unwrap();
        [&len.to_be_bytes()[..], &[code, ty], data].concat()
    }

    fn cell_rec(name: &[u8], body: Vec<u8>) -> Vec<u8> {
        [rec(5, 2, &[0; 24]), rec(6, 6, name), body, rec(7, 0, &[])].concat()
    }

    #[test]
    fn viewport_texts_gds_and_lyk_filters_vf_and_limit() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ll-vtexts-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        // Part A: standalone GDS (Source::File) with styled TEXT + rotated child SREF.
        let top_text = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &1u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x17, 1, &0x0005u16.to_be_bytes()),          // PRESENTATION = 5
            rec(0x1a, 1, &0x8000u16.to_be_bytes()),          // STRANS = reflect
            rec(0x1b, 5, &[0x41, 0x20, 0, 0, 0, 0, 0, 0]),   // MAG = 2.0
            rec(0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]),   // ANGLE = 90.0
            rec(0x10, 3, &[10i32.to_be_bytes(), 20i32.to_be_bytes()].concat()),
            rec(0x19, 6, b"TOP_LBL\0"),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let sref_ch = [
            rec(0x0a, 0, &[]),
            rec(0x12, 6, b"CH"),
            rec(0x1a, 1, &0u16.to_be_bytes()),
            rec(0x1c, 5, &[0x42, 0x5a, 0, 0, 0, 0, 0, 0]), // R90
            rec(0x10, 3, &[100i32.to_be_bytes(), 200i32.to_be_bytes()].concat()),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let ch_text = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &2u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x10, 3, &[10i32.to_be_bytes(), 0i32.to_be_bytes()].concat()),
            rec(0x19, 6, b"CH_LBL"),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let mut gds = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"LL"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        gds.extend(cell_rec(b"CH", ch_text));
        gds.extend(cell_rec(b"TOP\0", [top_text, sref_ch].concat()));
        gds.extend(rec(4, 0, &[]));
        let gds_path = dir.join("texts.gds");
        std::fs::write(&gds_path, &gds).unwrap();

        let budget = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let gds_design = GdsDesign::open(&budget, gds_path).unwrap();
        let cancel = AtomicBool::new(false);
        let full_req = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-1000, -1000], max: [1000, 1000] },
            layers: vec![Layer(1, 0), Layer(2, 0)],
            object_filter: ObjectFilter::default(),
            limit: 100,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let reply = gds_design.text_snapshot()(&full_req, &cancel).unwrap();
        assert!(!reply.truncated);
        assert_eq!(reply.items.len(), 2);
        let top_it = reply.items.iter().find(|i| i.text == "TOP_LBL").unwrap();
        assert_eq!(top_it.world, [10.0, 20.0]);
        let attrs = top_it.attrs.expect("styled GDS TEXT must keep TextAttrs");
        assert_eq!(attrs.presentation, Some(5));
        assert!(attrs.reflect);
        assert_eq!(attrs.mag, Some(2.0));
        assert_eq!(attrs.angle, Some(90.0));
        let ch_it = reply.items.iter().find(|i| i.text == "CH_LBL").unwrap();
        assert_eq!(ch_it.world, [100.0, 210.0]);
        assert_eq!(ch_it.path.len(), 1);

        // Layer filter, max_depth, cells=Frame, text=false, and limit truncation
        let l1_only = gds_design.text_snapshot()(
            &ViewportTextRequest { layers: vec![Layer(1, 0)], ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(l1_only.items.len(), 1);
        assert_eq!(l1_only.items[0].text, "TOP_LBL");

        let depth0 = gds_design.text_snapshot()(
            &ViewportTextRequest { max_depth: Some(0), ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert!(depth0.items.is_empty());

        let depth1 = gds_design.text_snapshot()(
            &ViewportTextRequest { max_depth: Some(1), ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(depth1.items.len(), 1);
        assert_eq!(depth1.items[0].text, "TOP_LBL");
        assert!(!depth1.truncated, "user max_depth must not mark truncated=true");

        let exact_limit = gds_design.text_snapshot()(
            &ViewportTextRequest { limit: 2, ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(exact_limit.items.len(), 2);
        assert!(!exact_limit.truncated, "exact match count == limit must not mark truncated=true");

        let frame_cells = gds_design.text_snapshot()(
            &ViewportTextRequest {
                object_filter: ObjectFilter { cells: CellDisplay::Frame, ..Default::default() },
                ..full_req.clone()
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(frame_cells.items.len(), 1);

        let no_text = gds_design.text_snapshot()(
            &ViewportTextRequest {
                object_filter: ObjectFilter { text: false, ..Default::default() },
                ..full_req.clone()
            },
            &cancel,
        )
        .unwrap();
        assert!(no_text.items.is_empty());

        let capped = gds_design.text_snapshot()(
            &ViewportTextRequest { limit: 1, ..full_req.clone() },
            &cancel,
        )
        .unwrap();
        assert_eq!(capped.items.len(), 1);
        assert!(capped.truncated);

        // Part A2 (V-R1): standalone GDS with >4096 SREF placements spills to GraphPayloads reference_pages.
        let mut big_top = Vec::new();
        for idx in 0..4_200i32 {
            let x = idx * 100;
            big_top.extend(
                [
                    rec(0x0a, 0, &[]),
                    rec(0x12, 6, b"CH"),
                    rec(0x10, 3, &[x.to_be_bytes(), 0i32.to_be_bytes()].concat()),
                    rec(0x11, 0, &[]),
                ]
                .concat(),
            );
        }
        let mut big_gds = [
            rec(0, 2, &600u16.to_be_bytes()),
            rec(1, 2, &[0; 24]),
            rec(2, 6, b"LL"),
            rec(
                3,
                5,
                &[
                    0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0,
                    0x9b, 0x5a, 0x53,
                ],
            ),
        ]
        .concat();
        let ch_text2 = [
            rec(0x0c, 0, &[]),
            rec(0x0d, 2, &2u16.to_be_bytes()),
            rec(0x16, 2, &0u16.to_be_bytes()),
            rec(0x10, 3, &[10i32.to_be_bytes(), 0i32.to_be_bytes()].concat()),
            rec(0x19, 6, b"CH_LBL"),
            rec(0x11, 0, &[]),
        ]
        .concat();
        big_gds.extend(cell_rec(b"CH", ch_text2));
        big_gds.extend(cell_rec(b"TOP\0", big_top));
        big_gds.extend(rec(4, 0, &[]));
        let big_gds_path = dir.join("paged_refs.gds");
        std::fs::write(&big_gds_path, &big_gds).unwrap();
        let big_design = GdsDesign::open(&budget, big_gds_path).unwrap();
        let top_root = big_design.data.graph.roots()[0];
        assert!(
            !big_design.data.graph.reference_pages(top_root).unwrap().is_empty(),
            "4200 SREFs must spill into reference_pages"
        );
        // Query specifically around placement #4150 (x = 415000, text world = [415010, 0]).
        let paged_reply = big_design.text_snapshot()(
            &ViewportTextRequest {
                root: None,
                max_depth: None,
                window: Bounds { min: [414_995, -20], max: [415_025, 20] },
                layers: vec![Layer(2, 0)],
                object_filter: ObjectFilter::default(),
                limit: 10,
                min_height_dbu: None,
                default_text_height_dbu: None,
                fixed_px_layers: Vec::new(),
                layer_default_height_dbu: Vec::new(),
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(paged_reply.items.len(), 1, "must find text inside 4096+ reference_pages");
        assert_eq!(paged_reply.items[0].text, "CH_LBL");
        assert_eq!(paged_reply.items[0].world, [415_010.0, 0.0]);
        assert!(!paged_reply.truncated);

        // Part B: .lyk (Source::Packed) with render_pin + virtual flatten (R90 + MX pose check, V-R5).
        let lyk_path = dir.join("texts.lyk");
        std::fs::write(
            &lyk_path,
            r#"from __future__ import laylark_0_2
M1 = layer(1, 0)
M1_PIN = layer(1, 1)
class T(BaseTech):
    dbu = nm
    grid = nm
    def render_pin(self, p):
        place(p.shape, layer=p.layer)
        place(text(p.label_pos, p.name), layer=M1_PIN)

@cell(name="donor", tech=T)
def donor():
    place(pin("DONOR_PIN", layer=M1, shape=box((0, 0), (4, 2)), label_pos=(2, 1)))
    place(text((6, 1), "DONOR_TXT"), layer=M1)

@cell(name="host", tech=T)
def host():
    place(pin("HOST_PIN", layer=M1, shape=box((0, 10), (4, 12)), label_pos=(2, 11)))
    place(text((8, 11), "HOST_TXT"), layer=M1)
    place(donor(), x=20, y=0, orient="R90", flatten=True)

@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(host())
"#,
        )
        .unwrap();

        let mut lyk_design = crate::Design::new(&budget, lyk_path).unwrap();
        let lyk_req = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-100_000, -100_000], max: [100_000, 100_000] },
            layers: vec![Layer(1, 0), Layer(1, 1)],
            object_filter: ObjectFilter::default(),
            limit: 100,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let lyk_all = lyk_design.text_snapshot().unwrap()(&lyk_req, &cancel).unwrap();
        let names_all: BTreeSet<&str> = lyk_all.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names_all.contains("HOST_TXT"), "missing HOST_TXT: {names_all:?}");
        assert!(names_all.contains("HOST_PIN"), "missing HOST_PIN: {names_all:?}");
        assert!(names_all.contains("DONOR_TXT"), "missing DONOR_TXT: {names_all:?}");
        assert!(
            !names_all.contains("DONOR_PIN"),
            "stripped donor pin label must stay omitted under virtual flatten: {names_all:?}"
        );
        // V-R5: R90 virtual-flattened donor text at (6 um, 1 um) + offset (20 um, 0) lands at
        // host-local (19 um, 6 um) = [19_000, 6_000] dbu (dbu = nm) and keeps host's identity
        // matrix (no rel_m rotation applied to text pose!).
        let donor_txt = lyk_all.items.iter().find(|i| i.text == "DONOR_TXT").unwrap();
        assert_eq!(donor_txt.local, [19_000, 6_000]);
        assert_eq!(donor_txt.world, [19_000.0, 6_000.0]);
        assert_eq!(donor_txt.matrix, IDENT);

        let lyk_no_pins = lyk_design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                object_filter: ObjectFilter { pins: false, ..Default::default() },
                ..lyk_req.clone()
            },
            &cancel,
        )
        .unwrap();
        let names_no_pins: BTreeSet<&str> =
            lyk_no_pins.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names_no_pins.contains("HOST_TXT"));
        assert!(names_no_pins.contains("DONOR_TXT"));
        assert!(
            !names_no_pins.contains("HOST_PIN"),
            "pins=false must hide host render_pin text: {names_no_pins:?}"
        );

        // .lyk Virtual Flatten text-height pruning: at default_text_height_dbu = 1000 (1 um),
        // min_height_dbu = 1500 skips all default-size texts; min_height_dbu = 500 keeps them.
        let lyk_pruned = lyk_design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                min_height_dbu: Some(1500.0),
                default_text_height_dbu: Some(1000.0),
                ..lyk_req.clone()
            },
            &cancel,
        )
        .unwrap();
        assert!(lyk_pruned.items.is_empty(), "VF default texts < min_height_dbu must prune");
        assert!(!lyk_pruned.truncated);

        let lyk_kept = lyk_design.text_snapshot().unwrap()(
            &ViewportTextRequest {
                min_height_dbu: Some(500.0),
                default_text_height_dbu: Some(1000.0),
                ..lyk_req
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(lyk_kept.items.len(), lyk_all.items.len());
    }

    #[test]
    fn viewport_texts_height_pruning_abs_mag_cache_and_shallow_first_bfs() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ll-vtexts-bfs-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        // Real8 helpers: 0.001 = 1e-3, 1.0 = [0x41, 0x10, ..], 2.0 = [0x41, 0x20, ..],
        // 5.0 = [0x41, 0x50, ..], 0.25 = [0x40, 0x40, ..], 0.0625 = [0x40, 0x10, ..].
        let make_text = |layer: u16, x: i32, y: i32, strans: Option<u16>, mag: Option<[u8; 8]>, s: &[u8]| {
            let mut v = Vec::new();
            v.extend(rec(0x0c, 0, &[]));
            v.extend(rec(0x0d, 2, &layer.to_be_bytes()));
            v.extend(rec(0x16, 2, &0u16.to_be_bytes()));
            if let Some(st) = strans.or_else(|| mag.map(|_| 0u16)) {
                v.extend(rec(0x1a, 1, &st.to_be_bytes()));
            }
            if let Some(m) = mag {
                v.extend(rec(0x1b, 5, &m));
            }
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x19, 6, s));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_sref = |name: &[u8], x: i32, y: i32, mag: Option<[u8; 8]>| {
            let mut v = Vec::new();
            v.extend(rec(0x0a, 0, &[]));
            v.extend(rec(0x12, 6, name));
            if let Some(m) = mag {
                v.extend(rec(0x1a, 1, &0u16.to_be_bytes()));
                v.extend(rec(0x1b, 5, &m));
            }
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x11, 0, &[]));
            v
        };

        // 1) DEEP_LEAF: 20 small default-size texts (no MAG -> 1 um = 1000 dbu at dbu=0.001).
        let mut leaf_body = Vec::new();
        for i in 0..20i32 {
            let mut name = format!("LEAF_{i:02}").into_bytes();
            if name.len() % 2 == 1 {
                name.push(0);
            }
            leaf_body.extend(make_text(1, i * 10, 0, None, None, &name));
        }

        // 2) HEAVY_D1: 1 own text (MAG = 5.0 um = 5000 dbu) + SREF to DEEP_LEAF.
        let heavy_body = [
            make_text(1, 0, 100, None, Some([0x41, 0x50, 0, 0, 0, 0, 0, 0]), b"HEAVY_D1"),
            make_sref(b"DEEP_LEAF\0", 0, 0, None),
        ]
        .concat();

        // 3) PEER_D1: 1 own text (default-size, 1 um) placed AFTER HEAVY_D1 in TOP.
        let peer_body = make_text(1, 0, 200, None, None, b"PEER_D1\0");

        // 4) ABS_CHILD: 1 text with abs_mag (STRANS=0x0004) + MAG=2.0 um, placed under SREF MAG=0.0625!
        // Even though SREF scales parent by 1/16, abs_mag keeps physical height = 2.0 um = 2000 dbu!
        let abs_body =
            make_text(1, 0, 0, Some(0x0004), Some([0x41, 0x20, 0, 0, 0, 0, 0, 0]), b"ABS_KEEP");

        // 5) TINY_CHILD: 1 text with MAG=0.25 um = 250 dbu (relative, no abs_mag).
        let tiny_body =
            make_text(1, 0, 0, None, Some([0x40, 0x40, 0, 0, 0, 0, 0, 0]), b"TINY_MAG");

        // 6) TOP: own TOP_LBL (MAG=5.0 um), HEAVY_D1, PEER_D1, ABS_CHILD (mag=0.0625), TINY_CHILD.
        let top_body = [
            make_text(1, 0, 300, None, Some([0x41, 0x50, 0, 0, 0, 0, 0, 0]), b"TOP_LBL\0"),
            make_sref(b"HEAVY_D1", 0, 0, None),
            make_sref(b"PEER_D1\0", 0, 0, None),
            make_sref(b"ABS_CHILD\0", 500, 0, Some([0x40, 0x10, 0, 0, 0, 0, 0, 0])),
            make_sref(b"TINY_CHILD", 800, 0, None),
        ]
        .concat();

        // dbu = 0.001 um (1e-9 m).
        let units = [
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ];
        let mut gds = Vec::new();
        gds.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds.extend(rec(1, 2, &[0; 24]));
        gds.extend(rec(2, 6, b"LIB\0"));
        gds.extend(rec(3, 5, &units));
        gds.extend(cell_rec(b"DEEP_LEAF\0", leaf_body));
        gds.extend(cell_rec(b"HEAVY_D1", heavy_body));
        gds.extend(cell_rec(b"PEER_D1\0", peer_body));
        gds.extend(cell_rec(b"ABS_CHILD\0", abs_body));
        gds.extend(cell_rec(b"TINY_CHILD", tiny_body));
        gds.extend(cell_rec(b"TOP\0", top_body));
        gds.extend(rec(4, 0, &[]));

        let gds_path = dir.join("bfs_prune.gds");
        std::fs::write(&gds_path, &gds).unwrap();
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let opts = GdsOptions {
            cache: Some(GdsCacheConfig { dir: cache_dir, max_bytes: 32 << 20 }),
            ..Default::default()
        };
        let budget = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let cancel = AtomicBool::new(false);

        // Verify both cold open (build.rs) and warm cache reload (cache.rs v4).
        for pass in 0..2 {
            let design = GdsDesign::open_with_options(&budget, gds_path.clone(), opts.clone()).unwrap();
            let base_req = ViewportTextRequest {
                root: None,
                max_depth: None,
                window: Bounds { min: [-10_000, -10_000], max: [10_000, 10_000] },
                layers: vec![Layer(1, 0)],
                object_filter: ObjectFilter::default(),
                limit: 100,
                min_height_dbu: None,
                default_text_height_dbu: Some(1000.0), // 1 um = 1000 dbu
                fixed_px_layers: Vec::new(),
                layer_default_height_dbu: Vec::new(),
            };

            // (a) Shallow-first BFS: with limit = 5, TOP (depth 0) and ALL 4 depth-1 children
            // (HEAVY_D1, PEER_D1, ABS_KEEP, TINY_MAG) MUST appear before ANY depth-2 LEAF_*!
            let bfs = design.text_snapshot()(
                &ViewportTextRequest { limit: 5, ..base_req.clone() },
                &cancel,
            )
            .unwrap();
            assert!(bfs.truncated, "pass {pass}: 20 depth-2 leaves remain so truncated must be true");
            let names: Vec<&str> = bfs.items.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(
                names,
                vec!["TOP_LBL", "HEAVY_D1", "PEER_D1", "ABS_KEEP", "TINY_MAG"],
                "pass {pass}: shallow-first BFS must emit depth 0 & all depth 1 labels before depth 2 leaves"
            );

            // (b) Physical height pruning at min_height_dbu = 1500 (1.5 um):
            // - TOP_LBL (5 um) -> KEPT
            // - HEAVY_D1 (5 um) -> KEPT
            // - ABS_KEEP (abs_mag 2 um despite 0.0625x SREF!) -> KEPT (never falsely pruned!)
            // - PEER_D1 (1 um default), DEEP_LEAF (1 um default), TINY_MAG (0.25 um) -> PRUNED!
            let pruned = design.text_snapshot()(
                &ViewportTextRequest {
                    min_height_dbu: Some(1500.0),
                    default_text_height_dbu: Some(1000.0),
                    ..base_req.clone()
                },
                &cancel,
            )
            .unwrap();
            assert!(!pruned.truncated, "pass {pass}: only 3 texts pass height threshold");
            let kept_names: BTreeSet<&str> =
                pruned.items.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(
                kept_names,
                BTreeSet::from(["TOP_LBL", "HEAVY_D1", "ABS_KEEP"]),
                "pass {pass}: abs_mag text must survive while small MAG and small default texts prune"
            );

            // (c) Raising default_text_height_dbu to 2000 (2 um) brings back PEER_D1 & DEEP_LEAF
            // while TINY_MAG (explicit 0.25 um) stays pruned!
            let bigger_def = design.text_snapshot()(
                &ViewportTextRequest {
                    min_height_dbu: Some(1500.0),
                    default_text_height_dbu: Some(2000.0),
                    ..base_req.clone()
                },
                &cancel,
            )
            .unwrap();
            let bigger_names: BTreeSet<&str> =
                bigger_def.items.iter().map(|i| i.text.as_str()).collect();
            assert!(bigger_names.contains("PEER_D1"), "pass {pass}: default 2um >= 1.5um must appear");
            assert!(bigger_names.contains("LEAF_00"), "pass {pass}: leaf default 2um must appear");
            assert!(
                !bigger_names.contains("TINY_MAG"),
                "pass {pass}: explicit 0.25um MAG must stay pruned"
            );

            // (d) Fixed-size mode (`min_height_dbu: None`) keeps all 25 texts including TINY_MAG.
            let all = design.text_snapshot()(&base_req, &cancel).unwrap();
            assert_eq!(all.items.len(), 25, "pass {pass}: min_height_dbu=None must return all texts");
            assert!(!all.truncated);
        }
    }

    #[test]
    fn viewport_texts_tr1_enqueue_cap_preserves_queued_siblings_and_tr3_per_layer_heights() {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ll-vtexts-tr13-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        let make_text = |layer: u16, x: i32, y: i32, mag: Option<[u8; 8]>, s: &[u8]| {
            let mut v = Vec::new();
            v.extend(rec(0x0c, 0, &[]));
            v.extend(rec(0x0d, 2, &layer.to_be_bytes()));
            v.extend(rec(0x16, 2, &0u16.to_be_bytes()));
            if let Some(m) = mag {
                v.extend(rec(0x1a, 1, &0u16.to_be_bytes()));
                v.extend(rec(0x1b, 5, &m));
            }
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x19, 6, s));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_sref = |name: &[u8], x: i32, y: i32| {
            let mut v = Vec::new();
            v.extend(rec(0x0a, 0, &[]));
            v.extend(rec(0x12, 6, name));
            v.extend(rec(0x10, 3, &[x.to_be_bytes(), y.to_be_bytes()].concat()));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let make_aref = |name: &[u8], cols: u16, rows: u16, dx: i32, dy: i32| {
            let mut v = Vec::new();
            v.extend(rec(0x0b, 0, &[]));
            v.extend(rec(0x12, 6, name));
            v.extend(rec(0x13, 2, &[cols.to_be_bytes(), rows.to_be_bytes()].concat()));
            let pts = [
                0i32.to_be_bytes(),
                0i32.to_be_bytes(),
                (i32::from(cols) * dx).to_be_bytes(),
                0i32.to_be_bytes(),
                0i32.to_be_bytes(),
                (i32::from(rows) * dy).to_be_bytes(),
            ]
            .concat();
            v.extend(rec(0x10, 3, &pts));
            v.extend(rec(0x11, 0, &[]));
            v
        };
        let units = [
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ];

        // --- T-R1: enqueue budget exhaustion must NOT drop already-queued depth-1 siblings ---
        let leaf_body = make_text(1, 0, 0, None, b"LEAF_T");
        let array_host_body = [
            make_text(1, 0, 0, None, b"HOST_TXT"),
            make_aref(b"LEAF", 500, 600, 10, 10), // 300,000 instances > MAX_VISIT_BUDGET (250,000)
        ]
        .concat();
        let sibling_body = make_text(1, 100, 100, None, b"SIBLING_B\0");
        let top_body = [
            make_text(1, 50, 50, None, b"TOP_TXT\0"),
            make_sref(b"ARRAY_HOST", 0, 0),
            make_sref(b"SIBLING_B\0", 0, 0),
        ]
        .concat();
        let mut gds1 = Vec::new();
        gds1.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds1.extend(rec(1, 2, &[0; 24]));
        gds1.extend(rec(2, 6, b"LIB1"));
        gds1.extend(rec(3, 5, &units));
        gds1.extend(cell_rec(b"LEAF", leaf_body));
        gds1.extend(cell_rec(b"ARRAY_HOST", array_host_body));
        gds1.extend(cell_rec(b"SIBLING_B\0", sibling_body));
        gds1.extend(cell_rec(b"TOP\0", top_body));
        gds1.extend(rec(4, 0, &[]));
        let gds1_path = dir.join("tr1_bfs.gds");
        std::fs::write(&gds1_path, &gds1).unwrap();

        let budget = Budget::new(Usage { limit: 512 << 20, ..Default::default() }, None).unwrap();
        let design1 = GdsDesign::open(&budget, gds1_path).unwrap();
        let cancel = AtomicBool::new(false);
        let req1 = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-1000, -1000], max: [10_000, 10_000] },
            layers: vec![Layer(1, 0)],
            object_filter: ObjectFilter::default(),
            limit: 10,
            min_height_dbu: None,
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let reply1 = design1.text_snapshot()(&req1, &cancel).unwrap();
        assert!(reply1.truncated, "300k AREF must report truncated=true");
        let names1: Vec<&str> = reply1.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(names1[0], "TOP_TXT");
        assert_eq!(names1[1], "HOST_TXT");
        assert_eq!(
            names1[2], "SIBLING_B",
            "T-R1: already-queued depth-1 sibling must still be consumed after enqueue cap: {names1:?}"
        );
        let pre_canceled = AtomicBool::new(true);
        assert!(design1.text_snapshot()(&req1, &pre_canceled).is_err());

        // --- T-R3: per-layer fixed_px_layers & layer_default_height_dbu prevent quota starvation ---
        let mut ord_cell = Vec::new();
        for i in 0..20i32 {
            let mut s = format!("ORD_{i:02}").into_bytes();
            if s.len() % 2 == 1 {
                s.push(0);
            }
            ord_cell.extend(make_text(1, i * 10, 0, None, &s));
        }
        let um_cell = make_text(2, 200, 0, None, b"BIG_UM");
        let px_cell = [
            make_text(3, 300, 0, None, b"FIXED_PX"),
            make_text(3, 310, 0, Some([0x40, 0x40, 0, 0, 0, 0, 0, 0]), b"PX_TINY_MAG\0"), // MAG=0.25 um
        ]
        .concat();
        let mix_top = [
            make_sref(b"ORD_CELL", 0, 0),
            make_sref(b"UM_CELL\0", 0, 0),
            make_sref(b"PX_CELL\0", 0, 0),
        ]
        .concat();
        let mut gds3 = Vec::new();
        gds3.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds3.extend(rec(1, 2, &[0; 24]));
        gds3.extend(rec(2, 6, b"LIB3"));
        gds3.extend(rec(3, 5, &units));
        gds3.extend(cell_rec(b"ORD_CELL", ord_cell));
        gds3.extend(cell_rec(b"UM_CELL\0", um_cell));
        gds3.extend(cell_rec(b"PX_CELL\0", px_cell));
        gds3.extend(cell_rec(b"TOP\0", mix_top));
        gds3.extend(rec(4, 0, &[]));
        let gds3_path = dir.join("tr3_mixed.gds");
        std::fs::write(&gds3_path, &gds3).unwrap();

        let design3 = GdsDesign::open(&budget, gds3_path).unwrap();
        let req3 = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-1000, -1000], max: [10_000, 10_000] },
            layers: vec![Layer(1, 0), Layer(2, 0), Layer(3, 0)],
            object_filter: ObjectFilter::default(),
            limit: 5,
            min_height_dbu: Some(1500.0), // 1.5 um
            default_text_height_dbu: Some(1000.0), // ordinary layer 1/0 = 1 um (< 1.5 um -> pruned!)
            fixed_px_layers: vec![Layer(3, 0)],
            layer_default_height_dbu: vec![(Layer(2, 0), 20_000.0)], // layer 2/0 = 20 um
        };
        let reply3 = design3.text_snapshot()(&req3, &cancel).unwrap();
        assert!(!reply3.truncated, "ordinary <2px layer 1/0 must not consume quota");
        let names3: BTreeSet<&str> = reply3.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(
            names3,
            BTreeSet::from(["BIG_UM", "FIXED_PX"]),
            "T-R3: layer 2/0 (20um) and non-MAG layer 3/0 (fixed px) survive while 1/0 (1um) and explicit tiny MAG prune"
        );
    }

    #[test]
    fn tapeout_compat_gds_opens_decodes_caches_and_preserves_bytes() {
        use crate::{GdsCacheConfig, GdsOptions, Scene};
        use laylark_gds::ReadPolicy;
        use laylark_view::budget::{Budget, Usage};

        fn rec(code: u8, ty: u8, payload: &[u8]) -> Vec<u8> {
            let len = (4 + payload.len()) as u16;
            [&len.to_be_bytes()[..], &[code, ty], payload].concat()
        }
        fn cell_rec(name: &[u8], body: Vec<u8>) -> Vec<u8> {
            [rec(5, 2, &[0; 24]), rec(6, 6, name), body, rec(7, 0, &[])].concat()
        }
        fn make_text(layer: u16, x: i32, y: i32, mag: [u8; 8], text: &[u8]) -> Vec<u8> {
            let mut xy = [0u8; 8];
            xy[0..4].copy_from_slice(&x.to_be_bytes());
            xy[4..8].copy_from_slice(&y.to_be_bytes());
            [
                rec(0x0c, 0, &[]),
                rec(0x0d, 2, &layer.to_be_bytes()),
                rec(0x16, 2, &0u16.to_be_bytes()),
                rec(0x1a, 1, &0u16.to_be_bytes()),
                rec(0x1b, 5, &mag),
                rec(0x10, 3, &xy),
                rec(0x19, 6, text),
                rec(0x11, 0, &[]),
            ]
            .concat()
        }
        let units: [u8; 16] = [
            0x3e, 0x41, 0x89, 0x37, 0x4b, 0xc6, 0xa7, 0xf0, 0x39, 0x44, 0xb8, 0x2f, 0xa0, 0x9b,
            0x5a, 0x53,
        ];
        // Child has TEXT with MAG=0.0 and TEXT with non-normalized zero MAG=0x4000...
        let child_body = [
            make_text(1, 100, 200, [0x00, 0, 0, 0, 0, 0, 0, 0], b"ZERO_MAG"),
            make_text(1, 300, 400, [0x40, 0, 0, 0, 0, 0, 0, 0], b"DENORM_MAG"),
        ]
        .concat();
        // Top places CHILD with SREF having non-normalized zero ANGLE=0x4000...
        let top_body = [
            rec(0x0a, 0, &[]),
            rec(0x12, 6, b"CH"),
            rec(0x1a, 1, &0u16.to_be_bytes()),
            rec(0x1c, 5, &[0x40, 0, 0, 0, 0, 0, 0, 0]),
            rec(0x10, 3, &[0; 8]),
            rec(0x11, 0, &[]),
        ]
        .concat();
        let mut gds = Vec::new();
        gds.extend(rec(0, 2, &600u16.to_be_bytes()));
        gds.extend(rec(1, 2, &[0; 24]));
        gds.extend(rec(2, 6, b"TP"));
        gds.extend(rec(3, 5, &units));
        gds.extend(cell_rec(b"CH", child_body));
        gds.extend(cell_rec(b"TP", top_body));
        gds.extend(rec(4, 0, &[]));

        let dir = std::env::temp_dir().join(format!(
            "laylark_tapeout_compat_vt_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache_dir = dir.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let gds_path = dir.join("tapeout.gds");
        std::fs::write(&gds_path, &gds).unwrap();

        let budget = Budget::new(Usage { limit: 64 << 20, ..Default::default() }, None).unwrap();
        let cache_cfg = GdsCacheConfig { dir: cache_dir.clone(), max_bytes: 16 << 20 };

        // 1. Default (TapeoutCompat) opens cleanly, populates .llcache, preserves exact GDS bytes.
        let mut design = GdsDesign::open_with_options(
            &budget,
            gds_path.clone(),
            GdsOptions { cache: Some(cache_cfg.clone()), ..Default::default() },
        )
        .expect("TapeoutCompat must open commercial tapeout GDS");
        let crate::Response::Data(downloaded) = design.request("/gds", &[]).unwrap() else {
            panic!("expected /gds bytes");
        };
        assert_eq!(downloaded.as_ref(), gds.as_slice(), "original GDS bytes must be unmodified");

        // 2. /inventory and lazy exact decode succeed without E10-3/E10-4, and viewport_texts returns both labels.
        let crate::Response::Json(inv) = design.request("/inventory", &[]).unwrap() else {
            panic!("expected /inventory json");
        };
        assert!(inv.contains(r#""name":"CH""#) && inv.contains(r#""name":"TP""#));
        let cancel = AtomicBool::new(false);
        let req = ViewportTextRequest {
            root: None,
            max_depth: None,
            window: Bounds { min: [-100, -100], max: [1000, 1000] },
            layers: vec![Layer(1, 0)],
            object_filter: ObjectFilter::default(),
            limit: 16,
            min_height_dbu: Some(500.0), // 0.5 um < default 1.0 um -> both visible
            default_text_height_dbu: None,
            fixed_px_layers: Vec::new(),
            layer_default_height_dbu: Vec::new(),
        };
        let reply = design.text_snapshot()(&req, &cancel).unwrap();
        let names: BTreeSet<&str> = reply.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(names, BTreeSet::from(["ZERO_MAG", "DENORM_MAG"]));
        // Lazy exact inspect of both TEXT elements (ordinal 0 and 1 in child node) must succeed.
        let child_node = reply.items[0].path[0].child;
        let offer = laylark_view::session::Offer {
            lldb_version: 1,
            vectors: laylark_view::session::VECTOR_KINDS,
            planes: laylark_view::session::ALL_PLANES,
            filter_groups: true,
            electrical: Default::default(),
        };
        let mut session = laylark_view::session::Session::open(
            &budget,
            laylark_view::session::Viewport {
                grid: laylark_view::session::Grid {
                    center: [laylark_view::session::Ratio { num: 0, den: 1 }; 2],
                    offset: [0, 0],
                    dbu_per_pixel: laylark_view::session::Ratio { num: 1, den: 1 },
                    dpr: laylark_view::session::Ratio { num: 1, den: 1 },
                    cross_width: 1,
                    halo: true,
                },
                device_box: Bounds { min: [0, 0], max: [64, 64] },
                credit: u64::MAX,
            },
            offer,
            offer,
            laylark_record::display::VerifiedInputs::default(),
        )
        .unwrap();
        let Some(crate::QuerySource::Live(feed)) = design.query_source() else {
            panic!("expected live query source");
        };
        let mut req_id = 0u64;
        for ord in [0u64, 1] {
            loop {
                req_id += 1;
                let ticket = laylark_view::query::Ticket {
                    stamp: session.stamp(),
                    request: req_id,
                    group: 0,
                };
                let res = session.with_query(ticket, |s| {
                    let q = s.query(ticket, feed.snapshot(ticket.stamp.revision))?;
                    q.exact_with_work(child_node, ord, 100_000, |e| {
                        let raw = e.raw.as_ref().expect("raw TEXT must be decoded");
                        assert_eq!(raw.kind_name(), "text");
                        Ok(())
                    })
                });
                match res {
                    Ok(()) => break,
                    Err(laylark_view::Error::Need(need)) => feed.supply_query(need).unwrap(),
                    Err(e) => panic!("lazy exact decode failed for ordinal {ord}: {e:?}"),
                }
            }
        }

        // 3. Same cache dir under Strict policy MUST NOT hit the TapeoutCompat cache and MUST reject.
        let strict_res = GdsDesign::open_with_options(
            &budget,
            gds_path.clone(),
            GdsOptions {
                cache: Some(cache_cfg),
                read_policy: ReadPolicy::Strict,
                ..Default::default()
            },
        );
        assert!(strict_res.is_err(), "Strict policy must reject and bypass TapeoutCompat cache");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
