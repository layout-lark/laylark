//! A host that keeps its files in memory: for the browser, tests and embedding.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{Blob, Entry, Host, HostError, HostErrorKind, Root, RootId, RootKind, VPath};

/// The most links followed while resolving one path, as on common operating systems.
const MAX_LINKS: usize = 40;

#[derive(Clone, Debug)]
enum Node {
    File(Blob, Arc<()>),
    /// Entries by name; `BTreeMap` keeps them sorted by UTF-8 bytes.
    Dir(BTreeMap<String, Node>),
    /// The link's text as written: a relative POSIX path read from the link's directory.
    Link(String),
}

impl Drop for Node {
    fn drop(&mut self) {
        let Self::Dir(children) = self else { return };
        if children.is_empty() {
            return;
        }

        // Empty each child directory before dropping its node. Only branches with
        // unvisited siblings need space on the traversal stack.
        let mut siblings = Vec::new();
        let mut children = std::mem::take(children).into_values();
        loop {
            if let Some(mut node) = children.next() {
                if let Self::Dir(dir) = &mut node
                    && !dir.is_empty()
                {
                    let next = std::mem::take(dir).into_values();
                    if children.len() == 0 {
                        children = next;
                    } else {
                        siblings.push(std::mem::replace(&mut children, next));
                    }
                }
            } else if let Some(next) = siblings.pop() {
                children = next;
            } else {
                break;
            }
        }
    }
}

/// Files, directories and symbolic links in memory, one tree per root.
///
/// Built with `&mut self` methods, then shared (`Arc<MemHost>`) and read through [`Host`].
/// Adding a file, directory or link adds its missing parent directories; it never goes through
/// a link. Memory: one tree node per entry, file contents shared [`Blob`]s; looking a path up
/// costs one map search per segment, listing a directory costs its entries.
#[derive(Clone, Debug, Default)]
pub struct MemHost {
    roots: Vec<Root>,
    /// The tree of each root, a `Node::Dir`, at the root's index.
    trees: Vec<Node>,
}

impl MemHost {
    pub fn new() -> MemHost {
        MemHost::default()
    }

    /// Adds an empty root; roots are numbered 0, 1, 2, ... in the order added.
    pub fn add_root(&mut self, kind: RootKind, name: impl Into<String>) -> RootId {
        let id = RootId(u32::try_from(self.roots.len()).unwrap_or(u32::MAX));
        self.roots.push(Root::new(id, kind, name));
        self.trees.push(Node::Dir(BTreeMap::new()));
        id
    }

    /// Puts a file at `path`, replacing whatever was there (a directory with all it holds).
    pub fn insert_file(&mut self, path: &VPath, bytes: impl AsRef<[u8]>) -> Result<(), HostError> {
        self.insert(path, Node::File(Arc::from(bytes.as_ref()), Arc::new(())))
    }

    /// Like [`MemHost::insert_file`], sharing `blob` instead of copying it.
    pub fn insert_blob(&mut self, path: &VPath, blob: Blob) -> Result<(), HostError> {
        self.insert(path, Node::File(blob, Arc::new(())))
    }

    /// Give an existing file a second authorized name, possibly in another root.
    /// Replacing either directory entry later leaves the other entry intact.
    pub fn insert_hard_link(&mut self, path: &VPath, target: &VPath) -> Result<(), HostError> {
        let Some((_, file @ Node::File(..))) = self.walk(target, true)? else {
            return Err(HostError::new(HostErrorKind::NotAFile, target, "hard-link target"));
        };
        self.insert(path, file.clone())
    }

    /// Puts a directory at `path`; a directory already there keeps what it holds.
    pub fn insert_dir(&mut self, path: &VPath) -> Result<(), HostError> {
        self.insert(path, Node::Dir(BTreeMap::new()))
    }

    /// Puts a symbolic link at `path` whose text is `target`: a POSIX path read from the link's
    /// directory, where `..` goes up. An absolute text points out of every root.
    pub fn insert_link(&mut self, path: &VPath, target: &str) -> Result<(), HostError> {
        self.insert(path, Node::Link(target.to_string()))
    }

    /// Removes what is at `path`, with everything under it, not following links; emptying the
    /// root when `path` is the root. Whether there was something to remove.
    pub fn remove(&mut self, path: &VPath) -> bool {
        let segs: Vec<&str> = path.segments().collect();
        let Ok(mut cur) = self.top_mut(path) else { return false };
        let Some((last, ancestors)) = segs.split_last() else {
            let had = matches!(cur, Node::Dir(c) if !c.is_empty());
            *cur = Node::Dir(BTreeMap::new());
            return had;
        };
        for seg in ancestors {
            let Node::Dir(children) = cur else { return false };
            let Some(next) = children.get_mut(*seg) else { return false };
            cur = next;
        }
        let Node::Dir(children) = cur else { return false };
        children.remove(*last).is_some()
    }

    fn top(&self, path: &VPath) -> Result<&Node, HostError> {
        let i = usize::try_from(path.root().0).ok();
        i.and_then(|i| self.trees.get(i))
            .ok_or_else(|| HostError::new(HostErrorKind::NoSuchRoot, path, ""))
    }

    fn top_mut(&mut self, path: &VPath) -> Result<&mut Node, HostError> {
        let i = usize::try_from(path.root().0).ok();
        i.and_then(|i| self.trees.get_mut(i))
            .ok_or_else(|| HostError::new(HostErrorKind::NoSuchRoot, path, ""))
    }

    fn insert(&mut self, path: &VPath, node: Node) -> Result<(), HostError> {
        let segs: Vec<&str> = path.segments().collect();
        let not_dir = |upto: usize| {
            HostError::new(
                HostErrorKind::NotADirectory,
                path,
                format!("{} is not a directory", segs[..upto].join("/")),
            )
        };
        let mut cur = self.top_mut(path)?;
        let Some((last, ancestors)) = segs.split_last() else {
            return match node {
                Node::Dir(_) => Ok(()),
                _ => Err(HostError::new(HostErrorKind::NotAFile, path, "the root is a directory")),
            };
        };
        for (i, seg) in ancestors.iter().enumerate() {
            let Node::Dir(children) = cur else { return Err(not_dir(i)) };
            cur = children.entry((*seg).to_string()).or_insert_with(|| Node::Dir(BTreeMap::new()));
        }
        let Node::Dir(children) = cur else { return Err(not_dir(ancestors.len())) };
        if !(matches!(node, Node::Dir(_)) && matches!(children.get(*last), Some(Node::Dir(_)))) {
            children.insert((*last).to_string(), node);
        }
        Ok(())
    }

    /// Follows `path` to the node it names: links on the way always, a link at the end only if
    /// `follow_last`. Gives the real path (no link in it, as segments) and the node, or `None`
    /// when something on the way does not exist.
    fn walk(
        &self,
        path: &VPath,
        follow_last: bool,
    ) -> Result<Option<(Vec<String>, &Node)>, HostError> {
        let top = self.top(path)?;
        let err = |kind, detail: String| Err(HostError::new(kind, path, detail));
        if path.touches_git() {
            return err(HostErrorKind::Git, String::new());
        }
        // Segments still to go, the next one last; `.` and `..` come only from links' texts.
        let mut todo: Vec<String> = path.segments().map(str::to_string).collect();
        todo.reverse();
        let mut at: Vec<String> = Vec::new();
        let mut node = top;
        let mut hops = 0;
        // The last link followed, as `path -> text`, to say which link led astray.
        let mut via = String::new();
        while let Some(seg) = todo.pop() {
            if seg == ".git" {
                return err(HostErrorKind::Git, via);
            }
            // A file has no descendants, including the implicit entries `.` and `..`.
            let Node::Dir(children) = node else { return Ok(None) };
            match seg.as_str() {
                "." => continue,
                ".." => {
                    if at.pop().is_none() {
                        return err(HostErrorKind::Escapes, via);
                    }
                    let Some(up) = descend(top, &at) else { return Ok(None) };
                    node = up;
                    continue;
                }
                _ => {}
            }
            let Some(next) = children.get(&seg) else { return Ok(None) };
            match next {
                Node::Link(text) if follow_last || !todo.is_empty() => {
                    hops += 1;
                    if hops > MAX_LINKS {
                        return err(
                            HostErrorKind::LinkLoop,
                            format!("more than {MAX_LINKS} links"),
                        );
                    }
                    via.clear();
                    for s in &at {
                        via.push_str(s);
                        via.push('/');
                    }
                    via.push_str(&seg);
                    via.push_str(" -> ");
                    via.push_str(text);
                    let Some(segs) = link_segments(text) else {
                        return err(HostErrorKind::Escapes, via);
                    };
                    // Read from the directory the link is in: `at` stays.
                    todo.extend(segs.into_iter().rev());
                }
                _ => {
                    at.push(seg);
                    node = next;
                }
            }
        }
        Ok(Some((at, node)))
    }
}

/// The node at the real path `segs` below `top`.
fn descend<'a>(top: &'a Node, segs: &[String]) -> Option<&'a Node> {
    segs.iter().try_fold(top, |n, s| match n {
        Node::Dir(children) => children.get(s),
        _ => None,
    })
}

/// The segments of a link's text, or `None` when it cannot stay in a root: absolute, with a
/// drive prefix, a backslash or a NUL, or empty. A trailing slash makes the last component
/// resolve as a directory, just as an appended `.` does. Repeated separators are otherwise
/// skipped.
fn link_segments(text: &str) -> Option<Vec<String>> {
    let b = text.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if text.is_empty() || text.starts_with('/') || drive || text.contains(['\\', '\0']) {
        return None;
    }
    let mut segments: Vec<_> =
        text.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
    if text.ends_with('/') {
        segments.push(".".into());
    }
    Some(segments)
}

fn entry(node: &Node) -> Entry {
    match node {
        Node::File(b, _) => Entry::File { len: u64::try_from(b.len()).unwrap_or(u64::MAX) },
        Node::Dir(_) => Entry::Dir,
        Node::Link(_) => Entry::Link,
    }
}

impl Host for MemHost {
    fn roots(&self) -> &[Root] {
        &self.roots
    }

    fn stat(&self, path: &VPath) -> Result<Option<Entry>, HostError> {
        Ok(self.walk(path, false)?.map(|(_, node)| entry(node)))
    }

    fn read(&self, path: &VPath) -> Result<Option<Blob>, HostError> {
        let Some((_, node)) = self.walk(path, true)? else { return Ok(None) };
        match node {
            Node::File(b, _) => Ok(Some(Arc::clone(b))),
            _ => Err(HostError::new(HostErrorKind::NotAFile, path, "")),
        }
    }

    fn list(&self, path: &VPath) -> Result<Option<Vec<(String, Entry)>>, HostError> {
        let Some((_, node)) = self.walk(path, true)? else { return Ok(None) };
        let Node::Dir(children) = node else {
            return Err(HostError::new(HostErrorKind::NotADirectory, path, ""));
        };
        Ok(Some(children.iter().map(|(name, n)| (name.clone(), entry(n))).collect()))
    }

    fn same_file(&self, a: &VPath, b: &VPath) -> Result<bool, HostError> {
        Ok(matches!((self.walk(a,true)?,self.walk(b,true)?),
            (Some((_,Node::File(_,x))),Some((_,Node::File(_,y)))) if Arc::ptr_eq(x,y)))
    }

    fn canonical(&self, path: &VPath) -> Result<Option<VPath>, HostError> {
        let Some((at, _)) = self.walk(path, true)? else { return Ok(None) };
        VPath::new(path.root(), &at.join("/"))
            .map(Some)
            .map_err(|e| HostError::new(HostErrorKind::Io, path, e.to_string()))
    }
}
