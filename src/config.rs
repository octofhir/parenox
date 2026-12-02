//! Inert EDN project settings for command-line checks.
mod deps;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use parenox::ProjectSuppression;
use parenox::formatter::{FormatOptions, IndentRule};
use parenox::reader::{self, Form, Kind, Span};

use crate::cli::ProjectOptions;

const DEFAULT_PATH: &str = "parenox.edn";
pub(super) use deps::{
    NativeRunProject, deps_paths, fetch_native_deps, native_run_project,
    validate_native_maven_dependencies,
};

#[derive(Default)]
pub(super) struct ProjectConfig {
    pub paths: Vec<String>,
    pub classpath: Option<Vec<PathBuf>>,
    pub dependency_sources: Vec<String>,
    pub externs: Vec<String>,
    pub dependency_externs: Vec<String>,
    pub format: FormatOptions,
    pub suppressions: BTreeMap<String, ProjectSuppression>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadFor {
    Discovery,
    Format,
    Check,
}

impl ProjectOptions {
    pub(super) fn load(&self) -> Result<ProjectConfig, String> {
        self.load_required_paths(LoadFor::Discovery)
    }

    pub(super) fn load_for_check(&self) -> Result<ProjectConfig, String> {
        self.load_required_paths(LoadFor::Check)
    }

    fn load_required_paths(&self, purpose: LoadFor) -> Result<ProjectConfig, String> {
        let settings = self.load_context(Path::new(""), purpose)?;
        if settings.paths.is_empty() {
            return Err(
                "No source paths. Specify paths or configure :paths in parenox.edn or deps.edn"
                    .into(),
            );
        }
        Ok(settings)
    }

    pub(super) fn manifests(&self, root: &Path) -> [PathBuf; 2] {
        let config = self
            .config
            .as_ref()
            .map_or_else(|| root.join(DEFAULT_PATH), |path| root.join(path));
        let deps = self.deps.as_ref().map_or_else(
            || config.parent().unwrap_or(root).join("deps.edn"),
            |path| root.join(path),
        );
        [config, deps]
    }

    pub(super) fn load_for_check_at(&self, root: &Path) -> Result<ProjectConfig, String> {
        self.load_context(root, LoadFor::Check)
    }

    pub(super) fn dependency_classpath(&self, root: &Path) -> Result<Vec<PathBuf>, String> {
        let [_, manifest] = self.manifests(root);
        parenox_classpath::editor_manifest_classpath(&manifest, &self.aliases)
    }

    pub(super) fn load_for_format(&self, root: &Path) -> Result<ProjectConfig, String> {
        self.load_context(root, LoadFor::Format)
    }

    fn load_context(&self, root: &Path, purpose: LoadFor) -> Result<ProjectConfig, String> {
        let [config, manifest] = self.manifests(root);
        if self.classpath.is_some()
            && (!self.paths.is_empty() || self.deps.is_some() || !self.aliases.is_empty())
        {
            return Err(
                "Classpath input cannot be combined with source paths, deps or aliases".into(),
            );
        }
        let mut settings = if self.config.is_some()
            || ((purpose == LoadFor::Format || self.paths.is_empty()) && file_exists(&config)?)
        {
            ProjectConfig::read(&config)?
        } else {
            ProjectConfig::default()
        };
        if let Some(file) = &self.classpath {
            let path = root.join(file);
            let entries = parenox_classpath::explicit_entries(root, &path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            settings.paths = entries
                .iter()
                .filter(|entry| entry.is_dir())
                .map(|entry| entry.to_string_lossy().into_owned())
                .collect();
            settings.classpath = Some(entries);
        } else if !self.paths.is_empty() {
            settings.paths = self
                .paths
                .iter()
                .map(|path| root.join(path).to_string_lossy().into_owned())
                .collect();
        } else if self.deps.is_some()
            || !self.aliases.is_empty()
            || (settings.paths.is_empty() && file_exists(&manifest)?)
        {
            let entries = read_map(&manifest)?;
            settings.paths = deps::deps_paths_from(&manifest, &entries, &self.aliases)?;
            if purpose == LoadFor::Check {
                let dependencies = parenox_classpath::declared_manifest_classpath(
                    &manifest,
                    &entries,
                    &self.aliases,
                )?;
                // Project directories precede dependency JARs on the JVM.
                // A class under one of these roots can shadow a cached dependency.
                settings.classpath = Some(
                    settings
                        .paths
                        .iter()
                        .map(PathBuf::from)
                        .filter(|root| root.is_dir())
                        .chain(dependencies)
                        .collect(),
                );
            }
        }
        Ok(settings)
    }
}

fn file_exists(path: &Path) -> Result<bool, String> {
    path.try_exists()
        .map_err(|error| format!("{}: {error}", path.display()))
}

impl ProjectConfig {
    pub fn analysis_paths(&self) -> impl Iterator<Item = &String> {
        self.paths.iter().chain(&self.dependency_sources)
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let (source, entries) = read_map_with_source(path)?;
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        let mut config = Self::default();
        for [key, value] in entries.as_chunks::<2>().0 {
            let Kind::Keyword(name) = &key.kind else {
                return Err(invalid(
                    path,
                    key.span,
                    "configuration keys must be keywords",
                ));
            };
            let slot = match name.as_str() {
                ":paths" => &mut config.paths,
                ":dependency-sources" => &mut config.dependency_sources,
                ":externs" => &mut config.externs,
                ":dependency-externs" => &mut config.dependency_externs,
                ":format" => {
                    config.format = format_options(path, &source, value)?;
                    continue;
                }
                ":suppress" => {
                    read_suppressions(path, value, &mut config.suppressions)?;
                    continue;
                }
                _ => {
                    return Err(invalid(
                        path,
                        key.span,
                        &format!("unknown configuration key {name}"),
                    ));
                }
            };
            let Kind::Vector(values) = &value.kind else {
                return Err(invalid(
                    path,
                    value.span,
                    &format!("{name} must be a vector of paths"),
                ));
            };
            for entry in values {
                if let Kind::String(value) = &entry.kind
                    && !value.is_empty()
                {
                    slot.push(parent.join(value).to_string_lossy().into_owned());
                } else {
                    return Err(invalid(
                        path,
                        entry.span,
                        &format!("{name} requires non-empty path strings"),
                    ));
                }
            }
        }
        Ok(config)
    }
}

fn read_suppressions(
    path: &Path,
    form: &Form,
    rules: &mut BTreeMap<String, ProjectSuppression>,
) -> Result<(), String> {
    let Some(entries) = form.map() else {
        return Err(invalid(path, form.span, ":suppress must be an EDN map"));
    };
    for [key, value] in entries.as_chunks::<2>().0 {
        let Kind::String(code) = &key.kind else {
            return Err(invalid(
                path,
                key.span,
                ":suppress keys must be diagnostic code strings",
            ));
        };
        if !matches!(code.strip_prefix("PNX"), Some(digits)
            if digits.len() == 4 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return Err(invalid(
                path,
                key.span,
                "expected a diagnostic code such as PNX9002",
            ));
        }
        let Kind::String(reason) = &value.kind else {
            return Err(invalid(
                path,
                value.span,
                ":suppress requires a non-empty reason",
            ));
        };
        if reason.trim().is_empty() {
            return Err(invalid(
                path,
                value.span,
                ":suppress requires a non-empty reason",
            ));
        }
        let rule = ProjectSuppression {
            config_path: path.to_string_lossy().into_owned(),
            directive: key.span,
            reason: reason.trim().into(),
        };
        if rules.insert(code.clone(), rule).is_some() {
            return Err(invalid(
                path,
                key.span,
                &format!("duplicate suppression for {code}"),
            ));
        }
    }
    Ok(())
}

fn format_options(path: &Path, source: &str, form: &Form) -> Result<FormatOptions, String> {
    let Some(entries) = form.map() else {
        return Err(invalid(path, form.span, ":format must be an EDN map"));
    };
    let mut options = FormatOptions::default();
    for [key, value] in entries.as_chunks::<2>().0 {
        match key.keyword() {
            Some(":indent-width") => {
                let digits = &source[value.span.start.offset..value.span.end.offset];
                options.indent_width = digits
                    .parse::<u8>()
                    .ok()
                    .filter(|width| (1..=8).contains(width))
                    .ok_or_else(|| {
                        invalid(
                            path,
                            value.span,
                            ":indent-width must be an integer from 1 to 8",
                        )
                    })?;
            }
            Some(":insert-final-newline?") => {
                let Kind::Bool(enabled) = value.kind else {
                    return Err(invalid(
                        path,
                        value.span,
                        ":insert-final-newline? must be a Boolean",
                    ));
                };
                options.insert_final_newline = enabled;
            }
            Some(":preserve-comment-forms?") => {
                let Kind::Bool(enabled) = value.kind else {
                    return Err(invalid(
                        path,
                        value.span,
                        ":preserve-comment-forms? must be a Boolean",
                    ));
                };
                options.preserve_comment_forms = enabled;
            }
            Some(":indent-rules") => {
                let Some(rules) = value.map() else {
                    return Err(invalid(
                        path,
                        value.span,
                        ":indent-rules must be an EDN map",
                    ));
                };
                for [name, rule] in rules.as_chunks::<2>().0 {
                    let Some(name) = name.symbol() else {
                        return Err(invalid(path, name.span, "indent rule keys must be symbols"));
                    };
                    options
                        .indent_rules
                        .insert(name.into(), format_indent_rule(path, source, rule)?);
                }
            }
            _ => return Err(invalid(path, key.span, "unknown :format setting")),
        }
    }
    Ok(options)
}

fn format_indent_rule(path: &Path, source: &str, rule: &Form) -> Result<IndentRule, String> {
    match rule.keyword() {
        Some(":block") => Ok(IndentRule::Block),
        Some(":align") => Ok(IndentRule::Align),
        _ => {
            if let Some([key, count]) = rule.map()
                && key.keyword() == Some(":body-after")
            {
                let raw = &source[count.span.start.offset..count.span.end.offset];
                return raw.parse().map(IndentRule::BodyAfter).map_err(|_| {
                    invalid(
                        path,
                        count.span,
                        ":body-after must be a non-negative decimal integer",
                    )
                });
            }
            Err(invalid(
                path,
                rule.span,
                "indent rules must be :block, :align, or {:body-after N}",
            ))
        }
    }
}

fn read_map(path: &Path) -> Result<Vec<Form>, String> {
    read_map_with_source(path).map(|(_, forms)| forms)
}

fn read_map_with_source(path: &Path) -> Result<(String, Vec<Form>), String> {
    let source = fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let mut forms =
        reader::read_edn(&source).map_err(|err| invalid(path, err.span, &err.message))?;
    if forms.len() == 1
        && let Kind::Map(entries) = forms.remove(0).kind
    {
        return Ok((source, entries));
    }
    Err(format!(
        "{}: expected one EDN configuration map",
        path.display()
    ))
}

fn invalid(path: &Path, span: Span, message: &str) -> String {
    format!(
        "{}:{}:{}: {message}",
        path.display(),
        span.start.line,
        span.start.column
    )
}
