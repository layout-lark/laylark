//! laylark-layer-styles/1. Tables merge by key, entries by stable id.
use super::*;
use laylark_serve::ArgumentJson as J;
type Map = BTreeMap<String, J>;
const BUILTIN: &str = include_str!("../../../../viewer/styles/builtin.json");
const DEFAULT: &str = include_str!("../../../../viewer/styles/default.styles.json");
trait Json {
    fn get(&self, k: &str) -> &J;
    fn string(&self) -> Option<&str>;
    fn items(&self) -> &[J];
    fn fields(&self) -> Option<&Map>;
    fn num(&self, d: f64) -> Result<f64>;
    fn flag(&self, d: bool) -> Result<bool>;
}
impl Json for J {
    fn get(&self, k: &str) -> &J {
        self.fields().and_then(|m| m.get(k)).unwrap_or(&J::Null)
    }
    fn fields(&self) -> Option<&Map> {
        if let J::Object(m) = self { Some(m) } else { None }
    }
    fn string(&self) -> Option<&str> {
        if let J::String(s) = self { Some(s) } else { None }
    }
    fn items(&self) -> &[J] {
        if let J::Array(a) = self { a } else { &[] }
    }
    fn num(&self, d: f64) -> Result<f64> {
        match self {
            J::Null => Ok(d),
            J::Number(n) => {
                n.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or(bad("invalid style number"))
            }
            _ => Err(bad("expected number")),
        }
    }
    fn flag(&self, d: bool) -> Result<bool> {
        match self {
            J::Null => Ok(d),
            J::Bool(b) => Ok(*b),
            _ => Err(bad("expected boolean")),
        }
    }
}
fn parse(text: &str) -> Result<J> {
    let j = J::parse(text).map_err(err)?;
    if j.get("format").string() != Some("laylark-layer-styles/1")
        || !matches!(j.get("layers"), J::Array(_))
    {
        return Err(bad("expected laylark-layer-styles/1 and layers array"));
    }
    Ok(j)
}
fn file(p: &Path) -> Result<J> {
    fs::read_to_string(p).and_then(|s| parse(&s)).map_err(|e| bad(format!("{}: {e}", p.display())))
}
fn discover(o: &StyleSpec, tool: Option<(String, Vec<u8>)>) -> Result<(Vec<J>, Vec<String>)> {
    let mut docs = vec![];
    let mut paths = vec![];
    let root = o.workspace.as_deref().unwrap_or(Path::new("."));
    let p = root.join("laylark.styles.json");
    let project = if o.workspace.is_some() && p.is_file() && o.file.as_ref() != Some(&p) {
        Some(file(&p)?)
    } else {
        None
    };
    if let Some(f) = &o.file {
        docs.push(file(f)?);
        paths.push(f.display().to_string());
    } else {
        if let Some(j) = &project {
            let list = j.get("use");
            for name in
                list.string().into_iter().chain(list.items().iter().filter_map(Json::string))
            {
                let path = root.join(name);
                if let Ok(doc) = file(&path) {
                    docs.push(doc);
                    paths.push(path.display().to_string());
                    break;
                }
            }
        }
        if docs.is_empty()
            && let Some((name, bytes)) = tool
        {
            docs.push(parse(std::str::from_utf8(&bytes).map_err(err)?)?);
            paths.push(name);
        }
    }
    if let Some(j) = project {
        docs.push(j);
        paths.push(p.display().to_string())
    }
    Ok((docs, paths))
}
fn merge(to: &mut Map, from: &J) -> Result<()> {
    for (k, v) in from.fields().ok_or(bad("expected style object"))? {
        if k == "text"
            && let Some(J::Object(t)) = to.get_mut(k)
            && let Some(x) = v.fields()
        {
            t.extend(x.clone());
            continue;
        }
        to.insert(k.clone(), v.clone());
    }
    Ok(())
}
#[derive(Default)]
struct Tables {
    colors: Map,
    patterns: Map,
    lines: Map,
    styles: BTreeMap<String, Map>,
    entries: Vec<(String, Map)>,
    hidden: BTreeSet<String>,
}
fn id(e: &J) -> Result<String> {
    if let Some(s) = e.get("id").string() {
        return Ok(s.into());
    }
    let src = e.get("source");
    if let [J::Number(l), J::Number(d)] = src.get("ld").items() {
        return Ok(format!("{l}/{d}"));
    }
    src.get("name").string().map(|n| format!("name:{n}")).ok_or(bad("layer selector requires id"))
}
fn groups(items: &J, hidden: bool, set: &mut BTreeSet<String>) -> Result<()> {
    for it in items.items() {
        if let Some(s) = it.string() {
            if hidden {
                set.insert(s.into());
            }
        } else {
            groups(it.get("items"), hidden || !it.get("visible").flag(true)?, set)?
        }
    }
    Ok(())
}
impl Tables {
    fn apply(&mut self, j: &J) -> Result<()> {
        for (k, t) in [
            ("colors", &mut self.colors),
            ("patterns", &mut self.patterns),
            ("lines", &mut self.lines),
        ] {
            if let Some(m) = j.get(k).fields() {
                t.extend(m.clone())
            }
        }
        for (name, s) in j.get("styles").fields().into_iter().flatten() {
            merge(self.styles.entry(name.clone()).or_default(), s)?
        }
        if let Some(m) = j.get("layers").fields() {
            for (name, e) in &mut self.entries {
                if let Some(x) = m.get(name) {
                    merge(e, x)?
                }
            }
        }
        let mut seen = BTreeSet::new();
        for e in j.get("layers").items() {
            let name = id(e)?;
            if !seen.insert(name.clone()) {
                return Err(bad(format!("duplicate style id {name}")));
            }
            if e.get("removed").flag(false)? {
                self.entries.retain(|(n, _)| n != &name);
                continue;
            }
            if let Some((_, old)) = self.entries.iter_mut().find(|(n, _)| n == &name) {
                merge(old, e)?
            } else if e.get("source").fields().is_some() {
                self.entries.push((name, e.fields().unwrap().clone()))
            }
        }
        if let J::Array(panels) = j.get("panels") {
            self.hidden.clear();
            for p in panels {
                groups(p.get("items"), false, &mut self.hidden)?
            }
        }
        Ok(())
    }
    fn flatten(&self, entry: &J) -> Result<J> {
        let mut chain = vec![entry.clone()];
        let mut seen = BTreeSet::new();
        while let Some(s) = chain.last().and_then(|j| j.fields()?.get("style")) {
            let next = if let Some(n) = s.string() {
                if !seen.insert(n.to_string()) {
                    return Err(bad("cycle in style packages"));
                }
                J::Object(
                    self.styles.get(n).ok_or_else(|| bad(format!("unknown style {n}")))?.clone(),
                )
            } else {
                s.clone()
            };
            chain.push(next)
        }
        let mut out = Map::new();
        for j in chain.iter().rev() {
            merge(&mut out, j)?
        }
        Ok(J::Object(out))
    }
    fn color(&self, j: &J) -> Result<Option<Color>> {
        if *j == J::Null {
            return Ok(None);
        }
        let j = if let Some(n) = j.string().filter(|s| !s.starts_with('#')) {
            self.colors.get(n).ok_or_else(|| bad(format!("unknown colour {n}")))?
        } else {
            j
        };
        color::parse(j.string().or_else(|| j.get("rgb").string()).ok_or(bad("invalid colour"))?)
            .map(Some)
    }
    fn pass(&self, s: &J, auto: Color, adjust: Option<bool>) -> Result<Pass> {
        let f = s.fields().unwrap();
        let convert = |c| adjust.map_or(c, |light| color::adjust(c, light));
        let channel = |key: &str| -> Result<Option<Color>> {
            let c = if !["fill", "frame", "color"].iter().any(|k| f.contains_key(*k)) {
                Some(auto)
            } else {
                self.color(f.get(key).unwrap_or(s.get("color")))?
            };
            let b = int(s.get(&format!("{key}_brightness")), 0, -255, 255)?;
            Ok(c.map(|c| convert(color::brighten(c, b))))
        };
        let mut fill = channel("fill")?;
        let width = int(s.get("width"), 1, 0, 16)? as u32;
        let frame = if width == 0 { None } else { channel("frame")? };
        let cross = match s.get("cross") {
            J::Bool(true) => frame,
            J::Bool(false) | J::Null => None,
            v => self.color(v)?.map(convert),
        };
        let pattern = lookup(&self.patterns, s.get("pattern")).get("bitmap");
        let mut rows = vec![];
        for r in pattern.items() {
            let row = bits(r, 64)?;
            if rows.first().is_some_and(|v: &Vec<u8>| v.len() != row.len()) {
                return Err(bad("unequal bitmap rows"));
            }
            rows.push(row)
        }
        if rows.len() > 64 || (pattern != &J::Null && rows.is_empty()) {
            return Err(bad("expected 1..64 bitmap rows"));
        }
        if rows.is_empty() {
            rows.push(vec![b'*'])
        }
        if !rows.iter().flatten().any(|&b| b == b'*') {
            fill = None
        }
        let dash = lookup(&self.lines, s.get("line")).get("dash");
        let dash = if *dash == J::Null { vec![b'*'] } else { bits(dash, 32)? };
        let opacity = s.get("opacity").num(1.)?;
        if !(0.0..=1.0).contains(&opacity) {
            return Err(bad("opacity must be 0..1"));
        }
        let text = s.get("text");
        let ink = self.color(text.get("color"))?.map(convert).or(frame).or(fill).unwrap_or(GRAY);
        Ok(Pass {
            fill,
            frame,
            cross,
            opacity,
            rows,
            dash,
            width: width.max(1),
            dash_scale: s.get("dash_scale").flag(true)?,
            text: text.get("visible").flag(true)?.then_some(ink),
            ..Default::default()
        })
    }
}
fn int(v: &J, d: i32, lo: i32, hi: i32) -> Result<i32> {
    let x = v.num(f64::from(d))?;
    if x.fract().abs() > 0. || !(f64::from(lo)..=f64::from(hi)).contains(&x) {
        return Err(bad(format!("expected integer in {lo}..{hi}")));
    }
    Ok(x as i32)
}
fn bits(v: &J, max: usize) -> Result<Vec<u8>> {
    v.string()
        .filter(|s| !s.is_empty() && s.len() <= max && s.bytes().all(|b| matches!(b, b'.' | b'*')))
        .map(|s| s.as_bytes().to_vec())
        .ok_or(bad("invalid bitmap or dash"))
}
fn lookup<'a>(t: &'a Map, mut v: &'a J) -> &'a J {
    for _ in 0..9 {
        let Some(def) = v.string().and_then(|n| t.get(n)) else { break };
        v = def
    }
    v
}
fn selector(v: &J, n: u16) -> bool {
    match v {
        J::Null => true,
        J::Number(x) => x.parse() == Ok(n),
        J::String(x) => {
            x == "*"
                || x.split_once("..").is_some_and(|(a, b)| {
                    a.parse::<u16>().is_ok_and(|a| a <= n) && b.parse::<u16>().is_ok_and(|b| n <= b)
                })
        }
        J::Array(a) => a.iter().any(|v| selector(v, n)),
        _ => false,
    }
}
fn matches(src: &J, ld: Layer, names: &[String]) -> bool {
    let exact = match src.get("ld") {
        J::Null => true,
        J::Array(a) if a.len() == 2 => selector(&a[0], ld.0) && selector(&a[1], ld.1),
        _ => false,
    };
    exact
        && selector(src.get("layer"), ld.0)
        && selector(src.get("datatype"), ld.1)
        && src.get("name").string().is_none_or(|n| names.iter().any(|k| k == n))
        && src.get("special") == &J::Null
        && src.get("props") == &J::Null
}
const GRAY: Color = [128; 3];
#[derive(Default, Clone, Debug)]
pub struct Pass {
    pub layers: Vec<Layer>,
    pub shapes: bool,
    pub texts: bool,
    pub visible: bool,
    pub name: Option<String>,
    pub fill: Option<Color>,
    pub opacity: f64,
    pub frame: Option<Color>,
    pub cross: Option<Color>,
    pub text: Option<Color>,
    pub width: u32,
    pub rows: Vec<Vec<u8>>,
    pub dash: Vec<u8>,
    pub dash_scale: bool,
    pub order: f64,
}
impl Pass {
    pub(crate) fn ink(&self) -> Color {
        self.frame.or(self.fill).or(self.cross).or(self.text).unwrap_or(GRAY)
    }
    pub(crate) fn period(&self, k: u32) -> u32 {
        if self.dash_scale { k * self.width } else { k }
    }
}
pub struct Styles {
    pub passes: Vec<Pass>,
    pub files: Vec<String>,
    pub layers: Vec<LayerInfo>,
}
pub type Names = BTreeMap<Layer, Vec<String>>;
pub fn resolve(o: &StyleSpec, names: &Names, tool: Option<(String, Vec<u8>)>) -> Result<Styles> {
    let (docs, files) = discover(o, tool)?;
    let defaults = parse(DEFAULT)?;
    let builtin = J::parse(BUILTIN).map_err(err)?;
    let mut t = Tables::default();
    for (k, m) in [("patterns", &mut t.patterns), ("lines", &mut t.lines)] {
        for x in builtin.get(k).items() {
            m.insert(x.get("name").string().unwrap().into(), x.clone());
        }
    }
    let auto = |ld| defaults.get("colors").get(&format!("auto{}", preset::index(ld))).clone();
    if docs.is_empty() {
        for (&ld, ns) in names {
            let mut m = Map::from([
                ("color".into(), auto(ld)),
                (
                    "source".into(),
                    J::Object(Map::from([(
                        "ld".into(),
                        J::Array([ld.0, ld.1].map(|n| J::Number(n.to_string())).to_vec()),
                    )])),
                ),
            ]);
            if o.preset == Preset::Stipple {
                let (p, l, c) = preset::stipple(ns.first().map_or("", String::as_str), ld);
                m.insert("pattern".into(), J::String(p.into()));
                m.insert("line".into(), J::String(l.into()));
                m.insert("cross".into(), J::Bool(c));
            } else {
                merge(&mut m, defaults.get("styles").get("auto"))?
            }
            t.entries.push((ldstr(ld), m))
        }
    }
    for j in &docs {
        t.apply(j)?
    }
    let light = o.theme != Theme::Dark;
    let mut adjust = (docs.first().is_some_and(|j| j.get("base").string() == Some("light"))
        != light)
        .then_some(light);
    for medium in if o.theme == Theme::Print {
        &["light", "print"][..]
    } else if light {
        &["light"]
    } else {
        &["dark"]
    } {
        for j in &docs {
            let v = j.get("variants").get(medium);
            if v.fields().is_some() {
                t.apply(v)?;
                adjust = None
            }
        }
    }
    let mut passes = vec![];
    for (pos, (id, m)) in t.entries.iter().enumerate() {
        let e = J::Object(m.clone());
        let src = e.get("source");
        if !["ld", "name", "layer", "datatype", "special"].iter().any(|k| src.get(k) != &J::Null) {
            return Err(bad("missing layer selector"));
        }
        let layers: Vec<_> =
            names.iter().filter(|(ld, n)| matches(src, **ld, n)).map(|(&ld, _)| ld).collect();
        let Some(&ld) = layers.first() else { continue };
        let entry = match e.get("paint").items().last() {
            Some(J::String(n)) => J::Object(Map::from([("style".into(), J::String(n.clone()))])),
            Some(p) => p.clone(),
            None => e.clone(),
        };
        let mut p =
            t.pass(&t.flatten(&entry)?, color::parse(auto(ld).string().unwrap())?, adjust)?;
        let kind = |k| {
            src.get("kinds").items().is_empty()
                || src.get("kinds").items().iter().any(|x| x.string() == Some(k))
        };
        p.layers = layers;
        p.name = e.get("name").string().map(String::from);
        p.shapes = kind("shapes");
        p.texts = kind("texts");
        p.visible = e.get("visible").flag(true)? && !t.hidden.contains(id);
        p.order = e.get("order").num(pos as f64)?;
        passes.push(p)
    }
    for &ld in names.keys() {
        if !passes.iter().any(|p| p.shapes && p.layers.contains(&ld)) {
            passes.push(Pass {
                layers: vec![ld],
                visible: true,
                shapes: true,
                texts: true,
                frame: Some(GRAY),
                text: Some(GRAY),
                width: 1,
                dash: vec![b'*'],
                rows: vec![vec![b'*']],
                order: f64::MAX,
                ..Default::default()
            })
        }
    }
    passes.sort_by(|a, b| a.order.total_cmp(&b.order));
    let layers = names
        .iter()
        .map(|(&ld, ns)| {
            let ps = || passes.iter().filter(|p| p.layers.contains(&ld));
            let name = ps()
                .find_map(|p| p.name.clone())
                .or_else(|| ns.first().cloned())
                .unwrap_or_else(|| ldstr(ld));
            let best = ps().find(|p| p.visible && p.shapes).or_else(|| ps().next()).unwrap();
            let text = ps()
                .find(|p| p.visible && p.texts)
                .or_else(|| ps().find(|p| p.visible && p.shapes))
                .and_then(|p| p.text);
            LayerInfo { ld, name, visible: ps().any(|p| p.visible), color: best.ink(), text }
        })
        .collect();
    Ok(Styles { passes, files, layers })
}
