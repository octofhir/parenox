//! An explicit baseline for CLI checks of existing source type findings.
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use parenox::{Diagnostic, Report, Session};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const VERSION: u32 = 1;

#[derive(Clone, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
struct FindingKey {
    path: String,
    form: String,
    range: [usize; 2],
    code: String,
    message: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    finding: FindingKey,
    count: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    entries: Vec<Entry>,
}

pub(super) struct Baseline {
    cwd: PathBuf,
    emit: bool,
    entries: BTreeMap<FindingKey, usize>,
    matched: BTreeMap<String, Vec<Diagnostic>>,
}

impl Baseline {
    pub(super) fn load(path: Option<&Path>, emit: bool) -> Result<Option<Self>, String> {
        if path.is_none() && !emit {
            return Ok(None);
        }
        let cwd = std::env::current_dir()
            .map_err(|error| format!("Cannot determine the baseline root: {error}"))?;
        let mut entries = BTreeMap::new();
        if let Some(path) = path {
            let file = std::fs::File::open(path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let snapshot: Snapshot = serde_json::from_reader(io::BufReader::new(file))
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if snapshot.version != VERSION {
                return Err(format!(
                    "{}: unsupported baseline version {}",
                    path.display(),
                    snapshot.version
                ));
            }
            for Entry { finding, count } in snapshot.entries {
                if count == 0 || entries.insert(finding, count).is_some() {
                    return Err(format!(
                        "{}: invalid baseline count or duplicate finding",
                        path.display()
                    ));
                }
            }
        }
        Ok(Some(Self {
            cwd,
            emit,
            entries,
            matched: BTreeMap::new(),
        }))
    }

    pub(super) fn apply(&mut self, session: &Session, report: &mut Report, source: &str) {
        if !self.emit && self.entries.is_empty() {
            return;
        }
        let path = &report.path;
        let Ok(absolute) = std::path::absolute(self.cwd.join(path)) else {
            return;
        };
        let file = if let Ok(relative) = absolute.strip_prefix(&self.cwd) {
            relative
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        } else {
            absolute.to_string_lossy().into_owned()
        };
        let matched: Vec<_> = report
            .diagnostics
            .extract_if(.., |finding| {
                if !finding.is_suppressible_type_finding() {
                    return false;
                }
                let Some(span) = session.containing_source_form(path, finding.span) else {
                    return false;
                };
                let start = span.start.offset;
                let Some(form) = source.get(start..span.end.offset) else {
                    return false;
                };
                let key = FindingKey {
                    path: file.clone(),
                    form: form.to_owned(),
                    range: [
                        finding.span.start.offset - start,
                        finding.span.end.offset - start,
                    ],
                    code: finding.code.clone(),
                    message: finding.message.clone(),
                };
                if self.emit {
                    *self.entries.entry(key).or_default() += 1;
                    return true;
                }
                if let Some(count) = self.entries.get_mut(&key)
                    && *count != 0
                {
                    *count -= 1;
                    return true;
                }
                false
            })
            .collect();
        if !matched.is_empty() {
            report.ok = report.diagnostics.is_empty();
            self.matched.insert(path.clone(), matched);
        }
    }

    pub(super) fn is_emitting(&self) -> bool {
        self.emit
    }

    pub(super) fn emit(&self) -> Result<bool, String> {
        if !self.emit {
            return Ok(false);
        }
        let snapshot = Snapshot {
            version: VERSION,
            entries: self
                .entries
                .iter()
                .map(|(key, count)| Entry {
                    finding: key.clone(),
                    count: *count,
                })
                .collect(),
        };
        let mut output = io::stdout().lock();
        serde_json::to_writer_pretty(&mut output, &snapshot).map_err(|error| error.to_string())?;
        writeln!(output).map_err(|error| error.to_string())?;
        Ok(true)
    }

    pub(super) fn matched(&self, path: &str) -> &[Diagnostic] {
        self.matched
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(super) fn count(&self) -> usize {
        self.matched.values().map(Vec::len).sum()
    }

    pub(super) fn json(&self, report: &impl Serialize) -> Result<String, serde_json::Error> {
        let mut value = serde_json::to_value(report)?;
        if let Some(files) = value.get_mut("files").and_then(Value::as_array_mut) {
            for file in files {
                self.annotate_file(file)?;
            }
        } else {
            self.annotate_file(&mut value)?;
        }
        serde_json::to_string(&value)
    }

    fn annotate_file(&self, file: &mut Value) -> Result<(), serde_json::Error> {
        if let Some(known) = file
            .get("path")
            .and_then(Value::as_str)
            .and_then(|path| self.matched.get(path))
        {
            file["baselined"] = serde_json::to_value(known)?;
        }
        Ok(())
    }
}
