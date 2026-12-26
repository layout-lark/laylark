use super::{
    BuildDecl, BuildError, BuildLimits, BuildStmt, Built, FragmentBuilder, check_identifier,
};
use crate::source::offset;

/// Mandatory Laylark 0.2 file marker.
pub const FILE_MARKER: &str = "from __future__ import laylark_0_2";
pub const FILE_MARKER_V2: &str = FILE_MARKER;

#[derive(Clone, Copy, Debug)]
pub struct LoadItem<'a> {
    pub alias: Option<&'a str>,
    pub symbol: &'a str,
}

type LoadEntries = Box<[(Option<Box<str>>, Box<str>)]>;

#[derive(Debug)]
pub(super) struct Declaration {
    pub(super) path: Box<str>,
    pub(super) items: LoadEntries,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ModuleItem {
    Statement(BuildStmt),
    Declaration(BuildDecl),
}

/// Builds a module with an implicit file marker before the ordered items.
#[derive(Debug, Default)]
pub struct ModuleBuilder {
    arena: FragmentBuilder,
    body: Vec<ModuleItem>,
}

#[derive(Debug)]
pub struct BuiltModule {
    pub(super) marker: &'static str,
    pub(super) arena: FragmentBuilder,
    pub(super) body: Vec<ModuleItem>,
}

impl ModuleBuilder {
    pub fn new(limits: BuildLimits) -> Self {
        Self { arena: FragmentBuilder::new(limits), body: Vec::new() }
    }

    /// Emit a Laylark 0.2 module for parse_v2.
    pub fn new_v2(limits: BuildLimits) -> Self {
        Self::new(limits)
    }

    pub fn syntax(&mut self) -> &mut FragmentBuilder {
        &mut self.arena
    }

    pub fn push(&mut self, statement: BuildStmt) -> Built<()> {
        if matches!(self.arena.stmt(statement)?, super::Statement::Def(d) if d.method) {
            return Err(BuildError::Invalid("cell method requires a class"));
        }
        self.arena.charge(8)?;
        self.body.push(ModuleItem::Statement(statement));
        Ok(())
    }

    pub fn finish(self) -> BuiltModule {
        BuiltModule { marker: FILE_MARKER, arena: self.arena, body: self.body }
    }

    pub fn load(&mut self, path: &str, items: &[LoadItem<'_>]) -> Built<BuildDecl> {
        if items.is_empty() || crate::LoadPath::parse(path).is_none() {
            return Err(BuildError::Invalid("load requires a path and at least one symbol"));
        }
        let mut bytes = path.len().saturating_add(items.len().saturating_mul(32));
        let mut named = false;
        for item in items {
            if let Some(alias) = item.alias {
                check_identifier(alias)?;
                bytes = bytes.saturating_add(alias.len());
                named = true;
            } else if named {
                return Err(BuildError::Invalid("positional load symbol follows an alias"));
            } else {
                check_identifier(item.symbol)?;
            }
            bytes = bytes.saturating_add(item.symbol.len());
        }
        self.declaration(bytes, || Declaration {
            path: path.into(),
            items: items.iter().map(|i| (i.alias.map(Into::into), i.symbol.into())).collect(),
        })
    }

    fn declaration(
        &mut self,
        bytes: usize,
        make: impl FnOnce() -> Declaration,
    ) -> Built<BuildDecl> {
        self.arena.admit(bytes.saturating_add(8))?;
        let id = BuildDecl(offset(self.arena.declarations.len()));
        self.arena.declarations.push(make());
        self.body.push(ModuleItem::Declaration(id));
        Ok(id)
    }
}
