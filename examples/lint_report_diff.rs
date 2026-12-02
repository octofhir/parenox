//! Compare two source-only lint JSON reports in physical UTF-8 byte ranges.

use std::{collections::BTreeSet, env, error::Error, fs, path::Path};

use parenox_lsp::text::{Lines, Position};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Finding {
    path: String,
    rule: String,
    level: String,
    start_byte: usize,
    end_byte: usize,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [root, parenox, kondo] = args.as_slice() else {
        return Err("Usage: lint_report_diff <source-root> <parenox.json> <clj-kondo.json>".into());
    };
    let root = Path::new(root).canonicalize()?;
    let ours = findings(&root, Path::new(parenox), false)?;
    let theirs = findings(&root, Path::new(kondo), true)?;
    let result = serde_json::json!({
        "matched": ours.intersection(&theirs).collect::<Vec<_>>(),
        "parenox_only": ours.difference(&theirs).collect::<Vec<_>>(),
        "clj_kondo_only": theirs.difference(&ours).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

fn findings(root: &Path, report: &Path, kondo: bool) -> Result<BTreeSet<Finding>, Box<dyn Error>> {
    let report: Value = serde_json::from_slice(&fs::read(report)?)?;
    let entries = report["findings"]
        .as_array()
        .ok_or("Expected findings array")?;
    entries
        .iter()
        .map(|entry| {
            let at = |field: &str| {
                entry[field]
                    .as_str()
                    .ok_or_else(|| format!("Expected string {field}: {entry}"))
            };
            let path = Path::new(at(if kondo { "filename" } else { "path" })?);
            let absolute = root.join(path).canonicalize()?;
            let relative = absolute.strip_prefix(root)?;
            let source = fs::read_to_string(&absolute)?;
            let (start_byte, end_byte) = if kondo {
                // clj-kondo JSON uses one-based UTF-16 columns. Offsets in
                // Parenox JSON are already bytes in the original file.
                let lines = Lines::new(&source);
                let convert = |row: &str, col: &str| -> Result<_, Box<dyn Error>> {
                    let one_based = |key| -> Result<usize, Box<dyn Error>> {
                        let n = usize::try_from(entry[key].as_u64().ok_or("Missing coordinate")?)?;
                        n.checked_sub(1)
                            .ok_or("Expected one-based coordinate".into())
                    };
                    let pos = Position {
                        line: one_based(row)?,
                        character: one_based(col)?,
                    };
                    let offset = lines
                        .offset(pos)
                        .filter(|&offset| lines.position(offset) == Some(pos))
                        .ok_or_else(|| format!("Invalid UTF-16 position in {entry}"))?;
                    Ok(offset)
                };
                (convert("row", "col")?, convert("end-row", "end-col")?)
            } else {
                let offset = |end| -> Result<usize, Box<dyn Error>> {
                    let n = entry["span"][end]["offset"]
                        .as_u64()
                        .ok_or("Missing Parenox byte offset")?;
                    Ok(usize::try_from(n)?)
                };
                (offset("start")?, offset("end")?)
            };
            if source.get(start_byte..end_byte).is_none() {
                return Err(
                    format!("Invalid byte range {start_byte}..{end_byte} in {entry}").into(),
                );
            }
            Ok(Finding {
                path: relative.to_string_lossy().into_owned(),
                rule: at(if kondo { "type" } else { "code" })?.to_owned(),
                level: at("level")?.to_owned(),
                start_byte,
                end_byte,
            })
        })
        .collect()
}
