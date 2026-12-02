//! A bounded virtual source buffer for non-interactive CLI commands.

use std::io::{self, Read};
use std::path::Path;

pub(super) fn filename<'a>(
    paths: &[impl AsRef<Path>],
    label: Option<&'a Path>,
    command: &str,
) -> Result<Option<&'a Path>, String> {
    let stdin = paths.iter().any(|path| path.as_ref().as_os_str() == "-");
    match (stdin, label) {
        (false, None) => Ok(None),
        (false, Some(_)) => Err("--stdin-filename is only valid with '-'".into()),
        (true, _) if paths.len() != 1 => Err(format!(
            "Use one '-' by itself with {command} to read stdin"
        )),
        (true, None) => Err(format!(
            "Use {command} --stdin-filename FILE - to read stdin"
        )),
        (true, Some(path)) => Ok(Some(path)),
    }
}

/// Compare an input label to a disk selection without reading either file.
pub(super) fn same_location(first: &Path, second: &Path) -> bool {
    first == second
        || std::path::absolute(first)
            .ok()
            .is_some_and(|first| std::path::absolute(second).is_ok_and(|second| first == second))
        || first
            .canonicalize()
            .is_ok_and(|first| second.canonicalize().is_ok_and(|second| first == second))
}

pub(super) fn read(label: &Path) -> Result<String, String> {
    const LIMIT: usize = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{}: cannot read stdin: {error}", label.display()))?;
    if bytes.len() > LIMIT {
        return Err(format!(
            "{}: stdin source exceeds the 4 MiB limit",
            label.display()
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{}: stdin source must be UTF-8", label.display()))
}
