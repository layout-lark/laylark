use laylark_diag::VPath;
use laylark_eval::{Config, EvalError, Project, load};
use laylark_host::{MemHost, RootKind};
use laylark_testkit::record_equal;
const MARKER: &str = "from __future__ import laylark_0_2\n";
#[test]
fn project_is_read_only_and_does_not_select_an_entry() -> std::io::Result<()> {
    fn shared<T: Send + Sync>() {}
    shared::<Project>();
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = |file: &str| VPath::new(root, file).unwrap();
    let cfg = Config::new(path("top.lyk"));
    host.insert_file(
        &path("interface.lyk"),
        format!(
            "{MARKER}@abstract\nclass Api(BaseTech):\n    metal=ABSTRACT\n    alias=ABSTRACT\n"
        ),
    )
    .unwrap();
    let body = r#"load("interface.lyk","Api")
class Tech(Api):
    dbu=nm
    grid=nm
    metal=layer(1+1,3)
    alias=metal
    other=layer(4,5)
    style={"metal":"blue"}
    def draw(self, n: int=3, *, pitch: num=nm) -> int: return n
bound=Tech.draw
@cell(name="never",tech=Tech)
def cell_body():
    fail("cell was called")
@entry(tech=Tech,dbu=nm,grid=nm)
def main():
    fail("entry was called")
"#;
    host.insert_file(&cfg.entry_path().unwrap(), format!("{MARKER}{body}")).unwrap();
    let project = load(&host, &cfg).unwrap();
    assert_eq!(project.sources().len(), 2);
    assert_eq!(project.sources()[0].path(), &path("interface.lyk"));
    let api = project.export(0, "Api").unwrap();
    let tech = project.export(project.entry(), "Tech").unwrap();
    assert_eq!(api.is_abstract(), Some(true));
    assert_eq!(tech.is_abstract(), Some(false));
    assert_eq!(tech.class_name(), Some("Tech"));
    assert!(project.evaluation().module.members().any(|(name, _)| name == "Tech"));
    assert!(
        tech.members()
            .any(|(name, v)| name == "metal" && v.as_layer().unwrap().physical() == Some((2, 3)))
    );
    let sig = project.export(project.entry(), "bound").unwrap().signature().unwrap();
    assert_eq!(sig.returns.as_deref(), Some("int"));
    let mut params = sig.parameters();
    assert_eq!(params.len(), 2);
    let n = params.next().unwrap();
    assert_eq!(n.annotation.as_deref(), Some("int"));
    assert_eq!(n.default.unwrap().as_number().unwrap().to_i64(), Some(3));
    assert_eq!(params.next().unwrap().kind, laylark_eval::ParameterKind::KeywordOnly);
    assert_eq!(
        project.export(project.entry(), "cell_body").unwrap().signature().unwrap().kind,
        laylark_eval::FunctionKind::Cell
    );
    assert_eq!(
        project.export(project.entry(), "main").unwrap().signature().unwrap().kind,
        laylark_eval::FunctionKind::Entry
    );
    assert!(api.member("metal").is_none());
    assert!(tech.member("layer_map").unwrap().as_layer_map().unwrap().is_empty());
    assert_eq!(tech.member("style").unwrap().entry(0).unwrap().1.as_str(), Some("blue"));
    let fields =
        tech.interface_layers(api).map(|(name, l)| (name, l.physical())).collect::<Vec<_>>();
    assert_eq!(fields, [("alias", Some((2, 3))), ("metal", Some((2, 3)))]);
    assert!(project.export(100, "Tech").is_none());
    assert!(project.evaluation().events.is_empty());
    record_equal!("load-layers.txt", format!("{fields:?}\n").as_bytes())?;
    host.insert_file(&cfg.entry_path().unwrap(), format!("{MARKER}x=1/0\n")).unwrap();
    assert!(matches!(load(&host,&cfg),Err(EvalError::Diagnostic(d)) if d.code.as_str()=="E2-1"));
    Ok(())
}

#[test]
fn imported_members_and_signed_layers_are_queryable() {
    let mut host = MemHost::new();
    let root = host.add_root(RootKind::Workspace, "");
    let path = |p: &str| VPath::new(root, p).unwrap();
    let cfg = Config::new(path("caller.lyk"));
    host.insert_file(
        &cfg.entry_path().unwrap(),
        format!("{MARKER}load('./libs/p/p.lyk','mask','scale')\n"),
    )
    .unwrap();
    host.insert_file(
        &path("libs/p/p.lyk"),
        format!("{MARKER}mask=layer(-1,2)\ndef scale(x: int=3): return x\n"),
    )
    .unwrap();
    let project = load(&host, &cfg).unwrap();
    let module = &project.evaluation().module;
    assert_eq!(project.sources()[0].root(), "workspace");
    let layer = module.get("mask").unwrap().as_layer().unwrap();
    assert_eq!(layer.number().to_i64(), Some(-1));
    assert_eq!(layer.datatype(), 2);
    assert!(layer.physical().is_none());
    let sig = module.get("scale").unwrap().signature().unwrap();
    assert_eq!(sig.path, &path("libs/p/p.lyk"));
    assert_eq!(sig.parameters().next().unwrap().annotation.as_deref(), Some("int"));
}
