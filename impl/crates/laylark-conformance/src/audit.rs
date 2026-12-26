//! Helpers for comparing required fields of already schema-validated documents.
use super::Json;
use laylark_evidence::Md5State;

pub(super) type Audit<T = ()> = Result<T, String>;
pub(super) fn parse(bytes: &[u8]) -> Audit<Json> {
    Json::parse(std::str::from_utf8(bytes).map_err(|_| "invalid UTF-8")?)
        .map_err(|_| "invalid JSON".into())
}
pub(super) fn digest(bytes: &[u8]) -> Audit<Json> {
    let mut h = Md5State::new().map_err(debug)?;
    h.update(bytes).map_err(debug)?;
    let mut out = String::new();
    h.finish().map_err(debug)?.write_hex(&mut out).map_err(debug)?;
    Ok(Json::String(out))
}
pub(super) fn debug(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}
pub(super) fn count(n: impl ToString) -> Json {
    Json::Number(n.to_string())
}
pub(super) fn same(label: &str, a: &Json, b: &Json) -> Audit {
    if a != b {
        return Err(format!("{label}: expected {b:?}, got {a:?}"));
    }
    Ok(())
}
impl JsonFields for Json {
    fn at(&self, name: &str) -> Audit<&Json> {
        super::field(self, name)
    }
    fn list(&self) -> Audit<&[Json]> {
        if let Json::Array(a) = self { Ok(a) } else { Err("expected array".into()) }
    }
    fn text(&self) -> Audit<&str> {
        if let Json::String(s) = self { Ok(s) } else { Err("expected string".into()) }
    }
    fn num(&self) -> Audit<u64> {
        if let Json::Number(n) = self {
            return n.parse().map_err(debug);
        }
        Err("expected unsigned integer".into())
    }
}
pub(super) trait JsonFields {
    fn at(&self, name: &str) -> Audit<&Json>;
    fn list(&self) -> Audit<&[Json]>;
    fn text(&self) -> Audit<&str>;
    fn num(&self) -> Audit<u64>;
    fn rows(&self, key: &str) -> Audit<&[Json]> {
        self.at(key)?.list()
    }
    fn is(&self, key: &str, want: &Json) -> Audit {
        same(key, self.at(key)?, want)
    }
    fn name(&self, key: &str) -> Audit<&str> {
        self.at(key)?.text()
    }
    fn opt(&self, key: &str) -> Option<&Json> {
        self.at(key).ok()
    }
    fn flag(&self, key: &str) -> bool {
        self.opt(key) == Some(&Json::Bool(true))
    }
}
pub(super) fn location(loc: &Json, site: &Json, file: &str) -> Audit {
    if let Some(root) = site.opt("root") {
        loc.is("root", root)?;
    }
    if loc.name("file")?.rsplit('/').next() != Some(file) {
        return Err(format!("wrong file for {loc:?}"));
    }
    loc.is("line", site.at("line")?)?;
    if let Some(col) = site.opt("col").or_else(|| site.opt("column")) {
        loc.is("col", col)?;
    }
    Ok(())
}
pub(super) fn coordinates(v: &Json) -> Audit<Json> {
    match v {
        Json::Array(a) => Ok(Json::Array(a.iter().map(coordinates).collect::<Audit<_>>()?)),
        Json::Object(_) => Ok(v.at("text")?.clone()),
        Json::Number(n) => Ok(Json::String(n.clone())),
        _ => Ok(v.clone()),
    }
}
