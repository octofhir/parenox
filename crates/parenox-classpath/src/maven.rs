//! The locally cached portion of direct tools.deps coordinates.
mod cached;
mod install;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use parenox_frontend::reader::{self, Form};

use super::existing_classpath_entries;

pub use cached::{CachedSourceJar, MAX_SOURCE_POM_BYTES, cached_source_jar, source_artifact_path};
pub use install::{MAX_SOURCE_JAR_BYTES, install_source_jar};

pub fn default_maven_repository() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".m2/repository"))
}

/// Resolve the editor's local classpath, with the installed Clojure CLI's
/// cached core JAR as a fallback when the project does not declare one.
pub fn editor_manifest_classpath(
    manifest: &Path,
    aliases: &[String],
) -> Result<Vec<PathBuf>, String> {
    let forms = read_map(manifest).unwrap_or_default();
    let entries = forms.first().and_then(Form::map).unwrap_or_default();
    resolve_manifest_classpath(manifest, entries, aliases, install_core_dependency)
}

/// Find existing JARs and explicit overrides for direct project coordinates.
/// Unlike editor discovery, this does not look for an installed Clojure CLI
/// or add a core JAR that the project did not declare.
pub fn declared_manifest_classpath(
    manifest: &Path,
    entries: &[Form],
    aliases: &[String],
) -> Result<Vec<PathBuf>, String> {
    resolve_manifest_classpath(manifest, entries, aliases, || None)
}

fn resolve_manifest_classpath(
    manifest: &Path,
    entries: &[Form],
    aliases: &[String],
    installed_core: impl FnOnce() -> Option<String>,
) -> Result<Vec<PathBuf>, String> {
    let root = manifest.parent().unwrap_or_else(|| Path::new("."));
    let repo = maven_repository(root, entries);
    let (mut deps, overrides) = dependency_coordinates(entries, aliases);
    // Validate against the declared coordinates, not the editor's inferred core.
    let paths = classpath_overrides(entries, aliases, &deps).map_err(|why| {
        format!(
            "{}: {why}; use --classpath for the resolved JVM classpath",
            manifest.display()
        )
    })?;
    let core = if deps.contains_key("org.clojure/clojure") {
        None
    } else {
        installed_core()
    };
    if core.is_some()
        && let Some(override_core) = overrides.get("org.clojure/clojure")
    {
        deps.entry("org.clojure/clojure").or_insert(override_core);
    }
    let fallback = if deps.contains_key("org.clojure/clojure") {
        None
    } else {
        core.and_then(|version| maven_jar(repo.as_deref()?, "org.clojure/clojure", &version))
    };
    // tools.deps orders same-depth libraries by Symbol, comparing the
    // namespace and then the name, not a joined `namespace/name` string.
    let mut ordered: Vec<_> = deps.into_iter().collect();
    ordered.sort_unstable_by_key(|(name, _)| {
        name.split_once('/')
            .map_or((None, *name), |(group, artifact)| (Some(group), artifact))
    });
    Ok(existing_classpath_entries(
        ordered
            .into_iter()
            .filter_map(|(name, options)| {
                if let Some(path) = paths.get(name) {
                    // An empty override removes the lib from the classpath.
                    // Even a missing override never falls back to the original JAR.
                    return (!path.is_empty()).then(|| (root.join(path), true));
                }
                let options = overrides.get(name).copied().unwrap_or(options);
                dependency_jar(root, repo.as_deref(), name, options).map(|path| (path, false))
            })
            .chain(fallback.map(|path| (path, false))),
    ))
}

fn maven_repository(root: &Path, entries: &[Form]) -> Option<PathBuf> {
    field(entries, ":mvn/local-repo")
        .and_then(string)
        .map(|location| root.join(location))
        .or_else(default_maven_repository)
}

type Coordinates<'a> = BTreeMap<&'a str, &'a Form>;

fn dependency_coordinates<'a>(
    entries: &'a [Form],
    aliases: &[String],
) -> (Coordinates<'a>, Coordinates<'a>) {
    let mut extra = BTreeMap::new();
    let mut replacements = None;
    let mut overrides = BTreeMap::new();
    for (options, _) in alias_options(entries, aliases) {
        if field(options, ":replace-deps").is_some() || field(options, ":deps").is_some() {
            let replace = replacements.get_or_insert_with(BTreeMap::new);
            replace.extend(coordinates(options, ":deps"));
            replace.extend(coordinates(options, ":replace-deps"));
        }
        extra.extend(coordinates(options, ":extra-deps"));
        overrides.extend(coordinates(options, ":override-deps"));
    }
    let mut deps = replacements.unwrap_or_else(|| coordinates(entries, ":deps"));
    deps.extend(extra);
    (deps, overrides)
}

fn alias_options<'a, 'b>(
    entries: &'a [Form],
    aliases: &'b [String],
) -> impl Iterator<Item = (&'a [Form], &'b str)> {
    let options = field(entries, ":aliases").and_then(Form::map);
    aliases.iter().filter_map(move |alias| {
        let keyword = format!(":{}", alias.trim_start_matches(':'));
        Some((field(options?, &keyword)?.map()?, alias.as_str()))
    })
}

fn classpath_overrides<'a>(
    entries: &'a [Form],
    aliases: &[String],
    deps: &Coordinates<'a>,
) -> Result<BTreeMap<&'a str, &'a str>, String> {
    let mut overrides = BTreeMap::new();
    for (options, alias) in alias_options(entries, aliases) {
        let Some(form) = field(options, ":classpath-overrides") else {
            continue;
        };
        let invalid = || {
            format!(
                "alias {alias} requires a :classpath-overrides map from library symbols to path strings"
            )
        };
        for [key, value] in form.map().ok_or_else(invalid)?.as_chunks::<2>().0 {
            let name = key.symbol().ok_or_else(invalid)?;
            let path = string(value).ok_or_else(invalid)?;
            if !deps.contains_key(name) {
                return Err(format!(
                    "alias {alias} overrides the classpath of {name}, which is not a direct dependency"
                ));
            }
            overrides.insert(name, path);
        }
    }
    Ok(overrides)
}

fn dependency_jar(
    root: &Path,
    repo: Option<&Path>,
    name: &str,
    coordinate: &Form,
) -> Option<PathBuf> {
    let map = coordinate.map()?;
    if let Some(local) = field(map, ":local/root").and_then(string) {
        Some(root.join(local))
    } else {
        maven_jar(repo?, name, field(map, ":mvn/version").and_then(string)?)
    }
}

fn maven_jar(repo: &Path, name: &str, version: &str) -> Option<PathBuf> {
    let (group, artifact) = name.split_once('/')?;
    let (artifact, classifier) = artifact
        .split_once('$')
        .map_or((artifact, None), |(artifact, classifier)| {
            (artifact, Some(classifier))
        });
    if !group.split('.').all(valid_component)
        || !valid_component(artifact)
        || !valid_component(version)
        || !classifier.is_none_or(valid_component)
    {
        return None;
    }
    let jar = classifier.map_or_else(
        || format!("{artifact}-{version}.jar"),
        |classifier| format!("{artifact}-{version}-{classifier}.jar"),
    );
    Some(
        group
            .split('.')
            .fold(repo.to_path_buf(), |path, part| path.join(part))
            .join(artifact)
            .join(version)
            .join(jar),
    )
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
}

fn read_map(path: &Path) -> Option<Vec<Form>> {
    let forms = reader::read_edn(&fs::read_to_string(path).ok()?).ok()?;
    (matches!(forms.as_slice(), [entry] if entry.map().is_some())).then_some(forms)
}

fn coordinates<'a>(map: &'a [Form], name: &str) -> BTreeMap<&'a str, &'a Form> {
    field(map, name)
        .and_then(Form::map)
        .into_iter()
        .flat_map(|entries| entries.as_chunks::<2>().0)
        .filter_map(|[name, options]| Some((name.symbol()?, options)))
        .collect()
}

fn field<'a>(map: &'a [Form], name: &str) -> Option<&'a Form> {
    map.as_chunks::<2>()
        .0
        .iter()
        .find_map(|[key, value]| (key.keyword() == Some(name)).then_some(value))
}

fn string(form: &Form) -> Option<&str> {
    match &form.without_metadata().kind {
        reader::Kind::String(value) => Some(value),
        _ => None,
    }
}

fn install_core_dependency() -> Option<String> {
    // Recognize the CLI's installed EDN. Never run a tool found on PATH.
    let path = env::var_os("PATH")?;
    for directory in env::split_paths(&path) {
        let Ok(cli) = directory.join("clojure").canonicalize() else {
            continue;
        };
        let Some(prefix) = cli.parent().and_then(Path::parent) else {
            continue;
        };
        for config in [prefix.join("deps.edn"), prefix.join("lib/clojure/deps.edn")] {
            if let Some(forms) = read_map(&config)
                && let Some(options) =
                    coordinates(forms[0].map()?, ":deps").get("org.clojure/clojure")
                && let Some(version) = options
                    .map()
                    .and_then(|map| field(map, ":mvn/version"))
                    .and_then(string)
            {
                return Some(version.into());
            }
        }
        break;
    }
    None
}
