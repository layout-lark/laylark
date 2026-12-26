//! Unix realpath can retain the caller's spelling on a case-insensitive volume.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::{HostError, VPath, io_error, utf8};

pub(super) fn relative(root: &Path, rel: &Path, path: &VPath) -> Result<String, HostError> {
    let mut dir = root.to_owned();
    let mut result = Vec::new();
    for part in rel {
        let name = utf8(part, path)?;
        let actual = spelling(&dir, name, path)?;
        dir.push(&actual);
        result.push(actual);
    }
    Ok(result.join("/"))
}

fn spelling(dir: &Path, name: &str, path: &VPath) -> Result<String, HostError> {
    // Avoid scanning the parent on ordinary case-sensitive volumes. Probe only
    // the same directory and never follow the alternate name through a link.
    let lower = name.to_lowercase();
    let other = if lower == name { name.to_uppercase() } else { lower.clone() };
    if other == name || fs::symlink_metadata(dir.join(other)).is_err() {
        return Ok(name.to_owned());
    }
    let meta = fs::symlink_metadata(dir.join(name)).map_err(io_error(path))?;
    let mut alias = None;
    for row in fs::read_dir(dir).map_err(io_error(path))? {
        let row = row.map_err(io_error(path))?;
        let file = row.file_name();
        if file == name {
            return Ok(name.to_owned());
        }
        if let Some(s) = file.to_str()
            && s.to_lowercase() == lower
        {
            let found = row.metadata().map_err(io_error(path))?;
            if (found.dev(), found.ino()) == (meta.dev(), meta.ino()) {
                alias = Some(s.to_owned());
            }
        }
    }
    Ok(alias.unwrap_or_else(|| name.to_owned()))
}
