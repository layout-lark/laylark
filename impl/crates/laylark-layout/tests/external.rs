//! Chapter 12. The test input is encoded independently of the mount pipeline.
use laylark_diag::{RootId, VPath};
use laylark_gds::{
    reader::{Input, ReadLimits, index_library},
    real8::Real8,
    writer::{
        Element, ElementBody as Body, LibraryHeader, PathFields, StructureHeader, Transform, Writer,
    },
};
use laylark_geom::{GeomContext, Point};
use laylark_layout::*;
use laylark_num::Num;
use laylark_record::{
    Hash, RecordError,
    blob::{BlobStore, MemoryBlobStore},
};
use laylark_testkit::record_equal;
use std::{collections::BTreeMap, fmt::Write, sync::Arc};

type Test = std::result::Result<(), Box<dyn std::error::Error>>;
const LIMITS: ReadLimits = ReadLimits {
    max_bytes: 2_000_000,
    max_records: 1024,
    max_structures: 10,
    max_reference_depth: 8,
    max_record_bytes: 65534,
};
fn grid(dbu: i32, step: i32) -> Grid {
    Grid::new(dbu.into(), step.into(), UnitSpec::Generated).unwrap()
}
fn header(g: &Grid) -> LibraryHeader<'static> {
    LibraryHeader {
        version: 600,
        timestamps: [0; 12],
        name: b"EXT",
        units: g.units(),
        attribute_table: None,
        fonts: None,
        reference_libraries: None,
        generations: None,
    }
}
fn elem(body: Body<'_>) -> Element<'_> {
    Element { body, flags: None, plex: None, properties: &[] }
}
fn sref(target: &[u8]) -> Element<'_> {
    elem(Body::SRef { target, origin: [0, 0], transform: None })
}
type Definition<'a> = (&'a [u8], Option<u16>, &'a [Element<'a>]);
fn library(dbu: i32, defs: &[Definition<'_>]) -> Vec<u8> {
    let mut w = Writer::new(Vec::new());
    w.write_library_header(header(&grid(dbu, dbu))).unwrap();
    for &(name, class, elements) in defs {
        w.begin_structure(StructureHeader { timestamps: [0; 12], name, class }).unwrap();
        for &e in elements {
            w.write_element(e).unwrap();
        }
        w.end_structure().unwrap();
    }
    w.end_library().unwrap();
    w.finish().unwrap()
}
#[derive(Default)]
struct Store {
    pages: BTreeMap<Hash, Arc<[u8]>>,
    blobs: MemoryBlobStore,
}
impl Store {
    fn load(&self, h: Hash) -> laylark_record::Result<Arc<[u8]>> {
        if let Some(page) = self.pages.get(&h) {
            return Ok(page.clone());
        }
        let blob = self.blobs.get(h)?.ok_or(RecordError::MissingBlob(h))?;
        let len = usize::try_from(blob.length()).map_err(|_| RecordError::Capacity)?;
        let mut bytes = vec![0; len];
        let mut offset = 0;
        while offset < len {
            let n = blob.read_at(offset as u64, &mut bytes[offset..])?;
            if n == 0 {
                return Err(RecordError::Format("truncated test blob"));
            }
            offset += n;
        }
        Ok(bytes.into())
    }
    fn mount(&mut self, g: &Grid, b: &[u8], opts: &MountOptions) -> Result<Mounted> {
        let src = ExternalSource {
            path: VPath::new(RootId(0), "ip.gds").unwrap(),
            input: Input::Slice(b),
            limits: LIMITS,
        };
        opts.mount(&mut GeomContext::default(), g, src, &self.blobs, |h, b| {
            self.pages.insert(h, Arc::from(b));
            Ok(())
        })
    }
    fn export(&self, cells: &[&FrozenCell]) -> Result<Vec<u8>> {
        let roots: Vec<_> = cells
            .iter()
            .enumerate()
            .map(|(id, cell)| Root { id: id as u64, cell, binding: None })
            .collect();
        let mut load = |h| self.load(h);
        let mut ctx = GeomContext::default();
        let read = &mut ReadContext::new(&mut ctx, &mut load);
        let assembly = Assembly::new(read, &roots)?;
        assert!(assembly.select_bytes(read, cells[0].name_bytes())?.is_some());
        Ok(assembly.write(Vec::new(), header(cells[0].grid()), &self.blobs, |h| self.load(h))?.0)
    }
}
fn error<T>(r: Result<T>, code: &str) {
    let e = r.err().expect("expected failure");
    assert_eq!(e.diagnostic().unwrap_or_else(|| panic!("{e}")).code.as_str(), code);
}
fn options() -> MountOptions {
    MountOptions {
        layers: BTreeMap::from([
            ((65535, 40000), Some(Layer::new(1, 0).unwrap())),
            ((3, 4), Some(Layer::new(2, 5).unwrap())),
            ((7, 0), None),
        ]),
        ..Default::default()
    }
}
fn ip(leaf: &[u8]) -> Vec<u8> {
    let angle = |n: i32| Some(Real8::encode_exact(&Num::from(n)).unwrap());
    let layer = (3, 4);
    library(
        2,
        &[
            (
                leaf,
                Some(1),
                &[
                    Element {
                        properties: &[(9, b"x"), (3, b"\xff")],
                        ..elem(Body::Path {
                            layer: (65535, 40000),
                            points: &[[0, 0], [3, 0]],
                            fields: PathFields { path_type: Some(4), width: Some(2) },
                            begin_extension: Some(1),
                            end_extension: Some(2),
                        })
                    },
                    elem(Body::Text {
                        layer,
                        origin: [1, 1],
                        text: b"\xff\0t",
                        presentation: Some(0),
                        fields: PathFields { width: Some(-1), path_type: None },
                        transform: Some(Transform {
                            flags: 0,
                            magnification: angle(1),
                            angle: angle(0),
                        }),
                    }),
                    elem(Body::Box { layer, points: &[[0, 0], [0, 1], [1, 1], [1, 0], [0, 0]] }),
                    elem(Body::Node { layer, points: &[[5, 6]] }),
                    elem(Body::Node { layer: (7, 0), points: &[[1, 2]] }),
                ],
            ),
            (
                b"Root",
                None,
                &[
                    elem(Body::SRef {
                        target: leaf,
                        origin: [5, 1],
                        transform: Some(Transform { angle: angle(90), ..Default::default() }),
                    }),
                    elem(Body::ARef {
                        target: leaf,
                        columns: 2,
                        rows: 1,
                        points: [[0, 0], [20, 0], [0, 0]],
                        transform: None,
                    }),
                ],
            ),
        ],
    )
}

// §12.3–5. Check edited records against the prototype, including both
// SNAMEs, raw text, property order and explicit transformation defaults.
#[test]
fn oracle_external_names_scaling_and_hierarchy() -> Test {
    let mut lines = String::new();
    for (case, name) in [("raw", b"\xff.A".as_slice()), ("rename", b"Leaf")] {
        let mut store = Store::default();
        let mut opt = options();
        if case == "rename" {
            opt.prefix = b"P_".to_vec();
            opt.rename.insert(name.to_vec(), b"IP".to_vec());
            opt.declared_dbu = Some(2.into());
        }
        // Grid 3 deliberately excludes some retained coordinates and widths.
        let mounted = store.mount(&grid(1, 3), &ip(name), &opt)?;
        assert_eq!(mounted.source_dbu, Num::from(2));
        assert_eq!(mounted.used[&(3, 4)], 3);
        assert_eq!(mounted.dropped[&(7, 0)], 1);
        let root = mounted.root;
        let child = root.instances().next().unwrap().target();
        assert_eq!(child.strclass(), Some(1));
        assert_eq!(child.external().unwrap().original_name.as_ref(), name);
        assert!(child.events()[0].source_offset.is_some());
        let mut ctx = GeomContext::default();
        let mut load = |h| store.load(h);
        let r = &mut ReadContext::new(&mut ctx, &mut load);
        let labels = root.texts(r, &Layer::new(2, 5)?, Window::All)?;
        assert_eq!(labels.len(), 3);
        assert_eq!(labels[0].text, b"\xff\0t");
        assert_eq!(labels[0].utf8(), None);
        assert!(labels.iter().any(|l| l.position == Point::new(8, 4)));
        assert_eq!(child.region(r, &Layer::new(1, 0)?, Window::All)?.area(r.geom)?, 48.into());
        assert!(child.region(r, &Layer::new(2, 5)?, Window::All)?.is_empty(r.geom)?);
        let gds = store.export(&[&root])?;
        write!(&mut lines, "{case}")?;
        for s in index_library(Input::Slice(&gds), LIMITS)?.structures {
            lines.push(' ');
            for b in &gds[usize::try_from(s.range.start)? + 28..usize::try_from(s.range.end)?] {
                write!(&mut lines, "{b:02x}")?;
            }
        }
        lines.push('\n');
    }
    assert_eq!(
        lines.lines().collect::<Vec<_>>(),
        include_str!("oracle.txt").lines().skip(16).take(2).collect::<Vec<_>>()
    );
    record_equal!("layout/external", lines.as_bytes())?;
    Ok(())
}

// §12.6. Inaccessible bad links do not poison a selected empty definition.
// Malformed records and duplicate definitions still invalidate the whole file.
#[test]
fn graph_validation_scope_and_empty_root() -> Test {
    let g = grid(1, 1);
    let store = &mut Store::default();
    let mut opt = MountOptions::default();
    let mut data = library(
        1,
        &[
            (b"ok", None, &[]),
            (b"bad", None, &[sref(b"lost")]),
            (b"cycle", None, &[sref(b"cycle")]),
        ],
    );
    error(store.mount(&g, &data, &opt), "E12-3");
    for (name, code) in [("absent", "E12-3"), ("bad", "E12-8"), ("cycle", "E12-8")] {
        opt.root = Some(name.as_bytes().to_vec());
        error(store.mount(&g, &data, &opt), code);
    }
    opt.root = Some(b"ok".to_vec());
    let empty = store.mount(&g, &data, &opt)?.root;
    assert!(empty.events().is_empty());
    assert_eq!(index_library(Input::Slice(&store.export(&[&empty])?), LIMITS)?.structures.len(), 1);
    opt.rename.insert(b"bad".to_vec(), b"new".to_vec());
    error(store.mount(&g, &data, &opt), "E12-9");
    data.truncate(data.len() - 1);
    error(store.mount(&g, &data, &opt), "E10-4");
    let mut duplicate = library(1, &[(b"ok", None, &[]), (b"aa", None, &[]), (b"bb", None, &[])]);
    let at = duplicate.windows(2).position(|b| b == b"bb").unwrap();
    duplicate[at..at + 2].copy_from_slice(b"aa");
    error(store.mount(&g, &duplicate, &opt), "E10-4");
    Ok(())
}

// §12.3.3. Verify error precedence across records and definitions.
#[test]
fn mount_validation_and_dbu_priority() -> Test {
    let g = grid(2, 2);
    let store = &mut Store::default();
    let big = elem(Body::Node { layer: (3, 4), points: &[[i32::MAX - 1, 0]] });
    let odd = elem(Body::Node { layer: (7, 0), points: &[[1, 0]] });
    let data = library(3, &[(b"L", None, &[big]), (b"Top", None, &[sref(b"L"), odd])]);
    let mut opt = options();
    opt.prefix = b".".to_vec();
    error(store.mount(&g, &data, &opt), "E10-1");
    opt.layers.insert((7, 0), Some(Layer::new(-1, 0)?));
    error(store.mount(&g, &data, &opt), "E10-7");
    opt.layers.remove(&(7, 0));
    error(store.mount(&g, &data, &opt), "E12-4");
    opt.declared_dbu = Some(Num::ONE);
    error(store.mount(&g, &data, &opt), "E12-6");
    opt.declared_dbu = Some(Num::ZERO);
    error(store.mount(&g, &[], &opt), "E12-9");
    opt.declared_dbu = None;
    opt.layers.insert((99, 0), Some(Layer::new(1, 0)?.negative()?));
    error(store.mount(&g, &[], &opt), "E12-5");
    let mut opt = options();
    opt.prefix = b"A".to_vec();
    error(store.mount(&g, &ip(b"\xff.A"), &opt), "E11-3");
    opt.rename.insert(b"\xff.A".to_vec(), b"ok".to_vec());
    assert_eq!(store.mount(&g, &ip(b"\xff.A"), &opt)?.root.name_bytes(), b"ARoot");
    Ok(())
}

// §11.3, §12.7. Logical records remain visible after removal from the output.
#[test]
fn special_rows_rewrite_conflicts_and_explicit_defaults() -> Test {
    let store = &mut Store::default();
    let g = grid(1, 1);
    let mut opts = options();
    let special = Layer::new(-7, 4)?;
    opts.layers.insert((3, 4), Some(special.clone()));
    let mut cells = Vec::new();
    for (presentation, bytes) in [(None, b"one"), (Some(0), b"one"), (Some(0), b"two")] {
        let text = elem(Body::Text {
            layer: (3, 4),
            origin: [3, 4],
            text: bytes,
            presentation,
            fields: PathFields::default(),
            transform: None,
        });
        let data = library(1, &[(b"L", None, &[text])]);
        let cell = store.mount(&g, &data, &opts)?.root;
        assert_eq!(cell.usage().elements, 0);
        let mut ctx = GeomContext::default();
        let mut load = |h| store.load(h);
        let labels =
            cell.texts(&mut ReadContext::new(&mut ctx, &mut load), &special, Window::All)?;
        assert_eq!(labels[0].text, bytes);
        cells.push(cell);
    }
    store.export(&[&cells[0], &cells[1]])?;
    error(store.export(&[&cells[0], &cells[2]]), "E11-1");
    opts.rename.insert(b"Leaf".to_vec(), b"Root".to_vec());
    let collision = store.mount(&g, &ip(b"Leaf"), &opts)?.root;
    error(store.export(&[&collision]), "E11-1");
    Ok(())
}

// §12.5. A property-heavy row crosses the inline page limit. Its original
// framing and all bytes survive a staged blob and streaming export.
#[test]
fn oversized_external_row_streams_through_blob() -> Test {
    let g = grid(1, 1);
    let store = &mut Store::default();
    let value = vec![0xab; 60000];
    let props: Vec<_> = (1..=5).map(|i| (i, value.as_slice())).collect();
    let body = Body::Text {
        layer: (3, 4),
        origin: [11, -9],
        text: b"large",
        presentation: None,
        fields: PathFields::default(),
        transform: None,
    };
    let data = library(
        1,
        &[(b"raw", None, &[Element { body, properties: &props, flags: Some(1), plex: Some(12) }])],
    );
    let mut opt = options();
    opt.layers.insert((3, 4), Some(Layer::new(3, 4)?));
    let root = store.mount(&g, &data, &opt)?.root;
    let segment = root.segment();
    let page = segment.open_page(0, &store.pages[&segment.directory()[0].hash])?;
    assert!(matches!(
        page.elements().next().unwrap()?.data,
        laylark_record::ElementData::External { .. }
    ));
    // The row resides only in the staged store. A second mount forces
    // record comparison between distinct objects, including the raw values.
    let other = store.mount(&g, &data, &opt)?.root;
    let mut ctx = GeomContext::default();
    let mut load = |h| store.load(h);
    let r = &mut ReadContext::new(&mut ctx, &mut load);
    let layer = Layer::new(3, 4)?;
    assert!(root.region(r, &layer, Window::All)?.is_empty(r.geom)?);
    let labels = root.texts(r, &layer, Window::All)?;
    assert_eq!(labels.len(), 1);
    assert_eq!(labels[0].position, Point::new(11, -9));
    assert_eq!(labels[0].utf8(), Some("large"));
    let output = store.export(&[&root, &other])?;
    assert_eq!(index_library(Input::Slice(&output), LIMITS)?.structures.len(), 1);
    let start =
        usize::try_from(index_library(Input::Slice(&data), LIMITS)?.structures[0].range.start)?
            + 28;
    assert_eq!(&output[start..], &data[start..]);
    record_equal!("layout/staged", &output)?;
    Ok(())
}

// §11.3.2. Even byte names with the same human-readable spelling are distinct.
// An unmodified long name outside the generated grammar also survives a new SREF.
#[test]
fn opaque_byte_identity_and_generated_reference() -> Test {
    let g = grid(1, 1);
    let mut store = Store::default();
    let mut leaves = Vec::new();
    for name in [b"\xff".as_slice(), br"\xff", b"not.a.generated.name.longer.than.32.bytes"] {
        let bytes = library(1, &[(name, None, &[])]);
        leaves.push(store.mount(&g, &bytes, &MountOptions::default())?.root);
    }
    let info = CellInfo {
        name: "Top".into(),
        cell_source: Some(CellSource {
            root: DefinitionRoot::workspace(),
            module: "top.lyk".into(),
            definition: "Top".into(),
        }),
        check_flatten: false,
    };
    let ctx = &mut GeomContext::default();
    let mut b = CellBuilder::new(info, g.clone(), Limits::default());
    for leaf in &leaves {
        b.place_ref(ctx, leaf.clone(), Reference::default())?;
    }
    let top = b.freeze(ctx, |h, b| {
        store.pages.insert(h, Arc::from(b));
        Ok(())
    })?;
    let data = store.export(&[&top])?;
    let index = index_library(Input::Slice(&data), LIMITS)?;
    assert_eq!(index.structures.len(), 4);
    assert_eq!(index.structures[0].references.len(), 3);
    for (r, leaf) in index.structures[0].references.iter().zip(leaves) {
        assert_eq!(r.name.as_ref(), leaf.name_bytes());
    }
    let ext = store.mount(&g, &library(1, &[(b"Top", None, &[])]), &MountOptions::default())?.root;
    error(store.export(&[&top, &ext]), "E11-2");
    Ok(())
}

// §12.6.2. Releasing a valid chain must not consume one call frame per SREF.
#[test]
fn deep_imported_chain_drop() -> Test {
    const LINKS: u64 = 6000;
    let g = grid(1, 1);
    let mut w = Writer::new(Vec::new());
    w.write_library_header(header(&g))?;
    for i in 0..=LINKS {
        w.begin_structure(StructureHeader {
            timestamps: [0; 12],
            name: format!("{i:04}").as_bytes(),
            class: None,
        })?;
        if i < LINKS {
            w.write_element(sref(format!("{:04}", i + 1).as_bytes()))?;
        }
        w.end_structure()?;
    }
    w.end_library()?;
    let bytes = w.finish()?;
    let src = ExternalSource {
        path: VPath::new(RootId(0), "chain.gds")?,
        input: Input::Slice(&bytes),
        limits: ReadLimits {
            max_structures: LINKS + 1,
            max_records: 50000,
            max_reference_depth: LINKS + 1,
            ..LIMITS
        },
    };
    let mounted = MountOptions::default().mount(
        &mut GeomContext::default(),
        &g,
        src,
        &MemoryBlobStore::default(),
        |_, _| Ok(()),
    )?;
    let mut cell = mounted.root.as_ref();
    for _ in 0..LINKS {
        cell = cell.instances().next().unwrap().target();
    }
    assert_eq!(cell.name_bytes(), b"6000");
    let weak = Arc::downgrade(&mounted.root);
    drop(mounted);
    assert!(weak.upgrade().is_none());
    Ok(())
}

// §10.4.5, §11.3.2. PLEX has no default. ELFLAGS defaults to zero.
#[test]
fn external_plex_presence_matters() -> Test {
    let mut store = Store::default();
    let mut make = |flags, plex| {
        let row = Element {
            flags,
            plex,
            properties: &[],
            body: Body::Node { layer: (3, 4), points: &[[1, 2]] },
        };
        store.mount(&grid(1, 1), &library(1, &[(b"A", None, &[row])]), &options())
    };
    let plain = make(None, None)?.root;
    let flags = make(Some(0), None)?.root;
    let plex = make(None, Some(0))?.root;
    store.export(&[&plain, &flags])?;
    error(store.export(&[&plain, &plex]), "E11-1");
    Ok(())
}

// §11.3.2 and §12.4.3. A non-output destination preserves the source
// pair as well as the logical layer. A physical rewrite replaces the pair.
#[test]
fn source_pair_is_significant_only_for_special_imports() -> Test {
    let node = |layer| elem(Body::Node { layer, points: &[[2, 3]] });
    let data = library(
        1,
        &[
            (b"Top", None, &[sref(b"A"), sref(b"B")]),
            (b"A", None, &[node((3, 4))]),
            (b"B", None, &[node((8, 4))]),
        ],
    );
    for number in [-7, 7] {
        let mut store = Store::default();
        let target = Layer::new(number, 4)?;
        let opts = MountOptions {
            rename: BTreeMap::from([(b"B".to_vec(), b"A".to_vec())]),
            layers: BTreeMap::from([((3, 4), Some(target.clone())), ((8, 4), Some(target))]),
            ..Default::default()
        };
        let root = store.mount(&grid(1, 1), &data, &opts)?.root;
        let pairs: Vec<_> = root.instances().map(|i| i.target().events()[0].source_layer).collect();
        if number < 0 {
            assert_eq!(pairs, [Some((3, 4)), Some((8, 4))]);
            error(store.export(&[&root]), "E11-1");
        } else {
            assert_eq!(pairs, [None, None]);
            let output = store.export(&[&root])?;
            assert_eq!(index_library(Input::Slice(&output), LIMITS)?.structures.len(), 2);
        }
    }
    Ok(())
}
