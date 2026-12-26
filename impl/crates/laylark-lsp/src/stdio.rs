//! Native raw-command adapter.
use std::io::{Read, Write};

use crate::{Server, Workspace, workspace::encode};
use laylark_host::RootKind;
use laylark_host_fs::FsHost;
use std::sync::Arc;

/// Native adapter for I-14 Raw. The CLI maps this byte to its private exit enum.
/// Returns 0 after shutdown/exit, 1 on abnormal exit, or 4 on usage/host failure.
pub fn run_stdio(args: &[String]) -> u8 {
    let Some(server) = configured(args) else { return 4 };
    drive(server, std::io::stdin().lock(), std::io::stdout().lock()).unwrap_or(4)
}

fn configured(args: &[String]) -> Option<Server> {
    if args.is_empty() {
        return Some(Server::new());
    }
    let [flag, root, rest @ ..] = args else { return None };
    if flag != "--workspace" || !std::path::Path::new(root).is_absolute() {
        return None;
    }
    let spelling = root.replace(std::path::MAIN_SEPARATOR, "/");
    if spelling.starts_with("//") || spelling.contains('\\') {
        return None;
    }
    let uri = encode(spelling.strip_prefix('/').unwrap_or(&spelling)).ok()?;
    let mut host = FsHost::new();
    host.add_root(RootKind::Workspace, root).ok()?;
    for pair in rest.chunks(2) {
        let [flag, path] = pair else { return None };
        if flag != "--allow-root"
            || !std::path::Path::new(path).is_absolute()
            || path.starts_with("//")
            || path.starts_with(r"\\")
        {
            return None;
        }
        host.add_root(RootKind::Mounted, path).ok()?;
    }
    Some(Server::with_workspace(Workspace::new(Arc::new(host), &uri).ok()?))
}

/// Drive independent binary streams without logging on either channel.
pub fn serve(input: impl Read, output: impl Write) -> std::io::Result<u8> {
    drive(Server::new(), input, output)
}

fn drive(mut server: Server, mut input: impl Read, mut output: impl Write) -> std::io::Result<u8> {
    let mut bytes = [0; 8192];
    loop {
        let n = match input.read(&mut bytes) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let reply = if n == 0 { server.finish() } else { server.feed(&bytes[..n]) }
            .map_err(std::io::Error::other)?;
        if !reply.is_empty() {
            output.write_all(&reply)?;
            output.flush()?;
        }
        if let Some(code) = server.exit_code() {
            return Ok(code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_roots_only() {
        for root in ["relative", r"\\host\share", r"\\?\UNC\host\share", "//host/share"] {
            assert!(configured(&["--workspace".into(), root.into()]).is_none());
        }
        let dir = env!("CARGO_MANIFEST_DIR");
        assert!(configured(&["--workspace".into(), dir.into()]).is_some());
    }
}
