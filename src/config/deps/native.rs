//! Native source-only subset of the local tools.deps graph.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use parenox::reader::{Form, Kind, Span};
use parenox_classpath::{
    CachedSourceJar, cached_source_jar, default_maven_repository, source_artifact_path,
};
use parenox_runtime::valid_native_namespace;

use super::{aliases, field, invalid, read_map, selected_aliases, source_paths};

const MAX_DEP_DEPTH: usize = 32;
const CORE_LIBRARY: &str = "org.clojure/clojure";
const CORE_VERSION: &str = "1.13.0-alpha11";
const DEFAULT_REPOS: [(&str, &str); 2] = [
    ("central", "https://repo.maven.apache.org/maven2/"),
    ("clojars", "https://repo.clojars.org/"),
];

pub(crate) type MavenFetch<'a> =
    dyn FnMut(&Path, &[String], &str, &str) -> Result<CachedSourceJar, String> + 'a;

pub(crate) struct NativeRunProject {
    pub paths: Vec<PathBuf>,
    pub main: Option<NativeAliasMain>,
}

pub(crate) struct NativeAliasMain {
    pub namespace: String,
    pub args: Vec<String>,
}

pub(crate) fn native_run_project(
    manifest: &Path,
    selected: &[String],
    explicit_entry: bool,
    fetch: Option<&mut MavenFetch<'_>>,
) -> Result<NativeRunProject, String> {
    let entry = if explicit_entry {
        Entry::Explicit
    } else {
        Entry::Alias
    };
    resolve_native_deps(manifest, selected, entry, fetch)
}

pub(crate) fn fetch_native_deps(
    manifest: &Path,
    selected: &[String],
    fetch: &mut MavenFetch<'_>,
) -> Result<(), String> {
    resolve_native_deps(manifest, selected, Entry::DependenciesOnly, Some(fetch)).map(|_| ())
}

#[derive(Clone, Copy)]
enum Entry {
    Explicit,
    Alias,
    DependenciesOnly,
}

fn resolve_native_deps(
    manifest: &Path,
    selected: &[String],
    entry: Entry,
    fetch: Option<&mut MavenFetch<'_>>,
) -> Result<NativeRunProject, String> {
    let parent = manifest.parent().unwrap_or_else(|| Path::new("."));
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let root = absolute(parent)?;
    let name = manifest
        .file_name()
        .ok_or_else(|| format!("{}: expected a manifest file", manifest.display()))?;
    let mut graph = Graph {
        fetch,
        ..Graph::default()
    };
    let main = graph.read(&root, &root.join(name), selected, entry)?;
    Ok(NativeRunProject {
        paths: graph.paths(root),
        main,
    })
}

fn alias_main(
    manifest: &Path,
    selected: &[&[Form]],
    entry: Entry,
) -> Result<Option<NativeAliasMain>, String> {
    if matches!(entry, Entry::DependenciesOnly) {
        return Ok(None);
    }

    let mut options = None;
    for settings in selected {
        if let Some(value) = field(manifest, settings, ":main-opts")? {
            if matches!(entry, Entry::Explicit) {
                return Err(invalid(
                    manifest,
                    value.span,
                    "Native run cannot combine alias :main-opts with a script or explicit --main",
                ));
            }
            options = Some(value);
        }
    }
    let Some(options) = options else {
        return match entry {
            Entry::Alias => Err(format!(
                "{}: specify a script, --main NAMESPACE, or an alias with :main-opts",
                manifest.display()
            )),
            _ => Ok(None),
        };
    };
    let malformed = |span| {
        invalid(
            manifest,
            span,
            "Native alias :main-opts must be [\"-m\" \"NAMESPACE\" ...] with string arguments",
        )
    };
    let Kind::Vector(items) = &options.kind else {
        return Err(malformed(options.span));
    };
    let [flag, namespace, args @ ..] = &items[..] else {
        return Err(malformed(options.span));
    };
    if !matches!(&flag.kind, Kind::String(flag) if flag == "-m") {
        return Err(malformed(flag.span));
    }
    let Kind::String(main) = &namespace.kind else {
        return Err(malformed(namespace.span));
    };
    if !valid_native_namespace(main) {
        return Err(invalid(
            manifest,
            namespace.span,
            &format!("Expected a local Clojure namespace in :main-opts, got {main:?}"),
        ));
    }
    let args = args
        .iter()
        .map(|form| match &form.kind {
            Kind::String(arg) => Ok(arg.clone()),
            _ => Err(malformed(form.span)),
        })
        .collect::<Result<_, _>>()?;
    Ok(Some(NativeAliasMain {
        namespace: main.clone(),
        args,
    }))
}

type Dependencies<'a> = BTreeMap<&'a str, &'a Form>;

fn append_deps<'a>(
    path: &Path,
    map: &'a [Form],
    key: &str,
    result: &mut Dependencies<'a>,
) -> Result<bool, String> {
    let Some(value) = field(path, map, key)? else {
        return Ok(false);
    };
    let entries = value
        .map()
        .ok_or_else(|| invalid(path, value.span, &format!("{key} must be a dependency map")))?;
    let mut seen = BTreeSet::new();
    for [lib, coordinate] in entries.as_chunks::<2>().0 {
        let name = match &lib.kind {
            Kind::Symbol(name)
                if name.split_once('/').is_some_and(|(group, artifact)| {
                    !group.is_empty() && !artifact.is_empty() && !artifact.contains('/')
                }) =>
            {
                name.as_str()
            }
            _ => {
                return Err(invalid(
                    path,
                    lib.span,
                    "expected a qualified library symbol",
                ));
            }
        };
        if !seen.insert(name) {
            return Err(invalid(
                path,
                lib.span,
                &format!("duplicate dependency {name}"),
            ));
        }
        result.insert(name, coordinate);
    }
    Ok(true)
}

fn dependencies<'a>(
    path: &Path,
    manifest: &'a [Form],
    selected: &[&'a [Form]],
) -> Result<Dependencies<'a>, String> {
    let mut deps = Dependencies::new();
    let mut replace_deps = Dependencies::new();
    let mut extra_deps = Dependencies::new();
    let mut replaced = false;

    for settings in selected {
        for key in [
            ":override-deps",
            ":default-deps",
            ":classpath-overrides",
            ":jvm-opts",
        ] {
            if let Some(value) = field(path, settings, key)? {
                return Err(invalid(
                    path,
                    value.span,
                    &format!("Native run does not support alias setting {key}"),
                ));
            }
        }
        replaced |= append_deps(path, settings, ":deps", &mut deps)?;
        replaced |= append_deps(path, settings, ":replace-deps", &mut replace_deps)?;
        append_deps(path, settings, ":extra-deps", &mut extra_deps)?;
    }

    if replaced {
        deps.extend(replace_deps);
    } else {
        append_deps(path, manifest, ":deps", &mut deps)?;
    }
    deps.extend(extra_deps);
    Ok(deps)
}

#[derive(Default)]
struct Graph<'fetch, 'state> {
    active: Vec<PathBuf>,
    libraries: BTreeMap<String, PathBuf>,
    projects: BTreeMap<PathBuf, Project>,
    repository: Option<PathBuf>,
    repositories: Option<Result<Vec<String>, String>>,
    fetch: Option<&'fetch mut MavenFetch<'state>>,
}

struct Project {
    sources: Vec<PathBuf>,
    // Constructed in qualified library symbol order.
    dependencies: Vec<PathBuf>,
}

impl Graph<'_, '_> {
    fn read(
        &mut self,
        root: &Path,
        manifest: &Path,
        selected: &[String],
        entry: Entry,
    ) -> Result<Option<NativeAliasMain>, String> {
        let forms = read_map(manifest)?;
        let aliases = aliases(manifest, &forms)?;
        let selected = selected_aliases(manifest, aliases, selected)?;
        let main = alias_main(manifest, &selected, entry)?;
        if self.active.is_empty() {
            self.repository = maven_repository(root, manifest, &forms)?;
            if self.fetch.is_some() {
                // Repositories only affect fetches, not cached artifacts.
                self.repositories = Some(maven_repositories(manifest, &forms));
            }
        }
        self.active.push(root.to_owned());
        if let Some(prep) = field(manifest, &forms, ":deps/prep-lib")? {
            return Err(invalid(
                manifest,
                prep.span,
                "Native run does not support :deps/prep-lib",
            ));
        }
        let sources = source_paths(manifest, &forms, aliases, &selected)?
            .iter()
            .map(|path| {
                let root = absolute(path)?;
                if !root.is_dir() {
                    return Err(format!(
                        "{}: native source roots must be directories",
                        path.display()
                    ));
                }
                Ok(root)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut ordered: Vec<_> = dependencies(manifest, &forms, &selected)?
            .into_iter()
            .collect();
        // tools.deps compares Clojure symbols by namespace, then name. A
        // joined string would put `vendor-extra/lib` before `vendor/lib`.
        ordered
            .sort_unstable_by_key(|(lib, _)| lib.split_once('/').expect("qualified library name"));
        let mut children = Vec::new();
        for (lib, coordinate) in ordered {
            if let Some(child) = self.visit(root, manifest, lib, coordinate)? {
                children.push(child);
            }
        }
        self.active.pop();
        self.projects.insert(
            root.to_owned(),
            Project {
                sources,
                dependencies: children,
            },
        );
        Ok(main)
    }

    fn visit(
        &mut self,
        root: &Path,
        manifest: &Path,
        lib: &str,
        coordinate: &Form,
    ) -> Result<Option<PathBuf>, String> {
        let local = match dependency_coordinate(manifest, lib, coordinate)? {
            Coordinate::BuiltinCore => return Ok(None),
            Coordinate::Local(local) => local,
            Coordinate::Maven(version) => {
                return self
                    .visit_maven(manifest, coordinate.span, lib, version)
                    .map(Some);
            }
        };
        let target = root.join(local);
        let child = absolute(&target).map_err(|error| {
            invalid(
                manifest,
                coordinate.span,
                &format!("Local dependency {lib}: {error}"),
            )
        })?;
        self.validate_link(manifest, coordinate.span, lib, &child)?;
        if !self.projects.contains_key(&child) {
            if source_archive(&child) {
                // Explicit local JARs stand alone; their POM is not used.
                self.insert_archive(&child);
            } else {
                let child_manifest = child.join("deps.edn");
                if !child_manifest.is_file() {
                    return Err(invalid(
                        manifest,
                        coordinate.span,
                        &format!(
                            "Local dependency {lib} needs a deps.edn file in {}",
                            child.display()
                        ),
                    ));
                }
                self.read(&child, &child_manifest, &[], Entry::DependenciesOnly)?;
            }
        }
        Ok(Some(child))
    }

    fn visit_maven(
        &mut self,
        manifest: &Path,
        span: Span,
        lib: &str,
        version: &str,
    ) -> Result<PathBuf, String> {
        let repo = self.repository.as_deref().ok_or_else(|| {
            invalid(
                manifest,
                span,
                &format!("Maven cache is not configured for {lib}; set :mvn/local-repo or HOME"),
            )
        })?;
        let artifact = (|| {
            let artifact = match &mut self.fetch {
                Some(fetch) if !cache_pair_exists(repo, lib, version)? => {
                    let repositories = self
                        .repositories
                        .as_ref()
                        .expect("fetch graph read the root repos")
                        .as_ref()
                        .map_err(Clone::clone)?;
                    fetch(repo, repositories, lib, version)
                }
                _ => cached_source_jar(repo, lib, version),
            }?;
            validate_native_maven_dependencies(lib, version, &artifact.dependencies)?;
            Ok(artifact)
        })()
        .map_err(|error: String| invalid(manifest, span, &error))?;
        self.validate_link(manifest, span, lib, &artifact.jar)?;
        if !self.projects.contains_key(&artifact.jar) {
            self.insert_archive(&artifact.jar);
        }
        Ok(artifact.jar)
    }

    fn insert_archive(&mut self, path: &Path) {
        self.projects.insert(
            path.to_owned(),
            Project {
                sources: vec![path.to_owned()],
                dependencies: Vec::new(),
            },
        );
    }

    fn validate_link(
        &mut self,
        manifest: &Path,
        span: Span,
        lib: &str,
        child: &Path,
    ) -> Result<(), String> {
        if !child.is_dir() && !source_archive(child) {
            return Err(invalid(
                manifest,
                span,
                &format!(
                    "Local dependency {lib} must be a source directory or .jar archive, not {}",
                    child.display()
                ),
            ));
        }
        if let Some(previous) = self.libraries.get(lib) {
            if previous != child {
                return Err(invalid(
                    manifest,
                    span,
                    &format!(
                        "Conflicting local roots for {lib}: {} and {}",
                        previous.display(),
                        child.display()
                    ),
                ));
            }
        } else {
            self.libraries.insert(lib.into(), child.to_owned());
        }
        if let Some(index) = self.active.iter().position(|active| active == child) {
            let chain = self.active[index..]
                .iter()
                .map(|path| path.display().to_string())
                .chain(std::iter::once(child.display().to_string()))
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(invalid(
                manifest,
                span,
                &format!("Cyclic local dependency {lib}: {chain}"),
            ));
        }
        if self.active.len() > MAX_DEP_DEPTH {
            return Err(invalid(
                manifest,
                span,
                &format!("Native local dependency depth limit ({MAX_DEP_DEPTH}) exceeded"),
            ));
        }
        Ok(())
    }

    fn paths(&self, root: PathBuf) -> Vec<PathBuf> {
        let mut nodes = BTreeSet::from([root.clone()]);
        let mut pending = VecDeque::from([root]);
        let mut paths = BTreeSet::new();
        let mut ordered = Vec::new();
        // Breadth first, in library order within each parent, matching classpath tree order.
        while let Some(node) = pending.pop_front() {
            let project = &self.projects[&node];
            for path in &project.sources {
                if paths.insert(path) {
                    ordered.push(path.clone());
                }
            }
            for child in &project.dependencies {
                if nodes.insert(child.clone()) {
                    pending.push_back(child.clone());
                }
            }
        }
        ordered
    }
}

fn source_archive(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jar") && path.is_file()
}

fn cache_pair_exists(repo: &Path, library: &str, version: &str) -> Result<bool, String> {
    let jar = repo.join(source_artifact_path(library, version)?);
    let present = |file: &Path| match fs::symlink_metadata(file) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("{}: {error}", file.display())),
    };
    Ok(present(&jar)? && present(&jar.with_extension("pom"))?)
}

fn maven_repository(
    root: &Path,
    manifest: &Path,
    entries: &[Form],
) -> Result<Option<PathBuf>, String> {
    let Some(repository) = field(manifest, entries, ":mvn/local-repo")? else {
        return Ok(default_maven_repository());
    };
    match &repository.kind {
        Kind::String(path) if !path.is_empty() => Ok(Some(root.join(path))),
        _ => Err(invalid(
            manifest,
            repository.span,
            ":mvn/local-repo must be a non-empty path string",
        )),
    }
}

fn maven_repositories(manifest: &Path, entries: &[Form]) -> Result<Vec<String>, String> {
    let mut repositories: BTreeMap<_, _> = DEFAULT_REPOS.into_iter().collect();
    if let Some(value) = field(manifest, entries, ":mvn/repos")? {
        let repos = value
            .map()
            .ok_or_else(|| invalid(manifest, value.span, ":mvn/repos must be a map"))?;
        let mut seen = BTreeSet::new();
        for [name, settings] in repos.as_chunks::<2>().0 {
            let Kind::String(name_value) = &name.kind else {
                return Err(invalid(
                    manifest,
                    name.span,
                    "Expected a Maven repository name string",
                ));
            };
            if name_value.is_empty() || !seen.insert(name_value) {
                return Err(invalid(
                    manifest,
                    name.span,
                    "Empty or duplicate Maven repository name",
                ));
            }
            let Some([key, url]) = settings.map() else {
                return Err(invalid(
                    manifest,
                    settings.span,
                    "Expected Maven repository settings of the form {:url \"https://…\"}",
                ));
            };
            match &url.kind {
                Kind::String(url) if key.keyword() == Some(":url") && !url.is_empty() => {
                    repositories.insert(name_value.as_str(), url);
                }
                _ => {
                    return Err(invalid(
                        manifest,
                        settings.span,
                        "Expected a non-empty :url string for the Maven repository",
                    ));
                }
            }
        }
    }

    // tools.deps tries the standard repositories before custom ones.
    let mut ordered = Vec::new();
    for (name, _) in DEFAULT_REPOS {
        if let Some(url) = repositories.remove(name) {
            ordered.push(url.into());
        }
    }
    ordered.extend(repositories.into_values().map(str::to_owned));
    Ok(ordered)
}

pub(crate) fn validate_native_maven_dependencies(
    lib: &str,
    version: &str,
    dependencies: &[(String, String)],
) -> Result<(), String> {
    for (dependency, required) in dependencies {
        // The runtime supplies its own Clojure core rather than opening a core JAR.
        if dependency != CORE_LIBRARY || !uses_supported_core(required) {
            return Err(format!(
                "Unsupported transitive Maven dependency {dependency} {required} in {lib} {version}"
            ));
        }
    }
    Ok(())
}

fn uses_supported_core(version: &str) -> bool {
    if version == CORE_VERSION {
        return true;
    }
    let Some(("1", rest)) = version.split_once('.') else {
        return false;
    };
    let Some((minor, patch)) = rest.split_once('.') else {
        return false;
    };
    !patch.is_empty()
        && patch.bytes().all(|byte| byte.is_ascii_digit())
        && minor.bytes().all(|byte| byte.is_ascii_digit())
        && minor.parse::<u32>().is_ok_and(|minor| minor <= 12)
}

enum Coordinate<'a> {
    BuiltinCore,
    Local(&'a str),
    Maven(&'a str),
}

fn dependency_coordinate<'a>(
    manifest: &Path,
    lib: &str,
    coordinate: &'a Form,
) -> Result<Coordinate<'a>, String> {
    if let Some([key, value]) = coordinate.map()
        && let Kind::String(text) = &value.kind
    {
        match (lib, key.keyword(), text.as_str()) {
            (CORE_LIBRARY, Some(":mvn/version"), CORE_VERSION) => {
                return Ok(Coordinate::BuiltinCore);
            }
            (lib, Some(":local/root"), path) if lib != CORE_LIBRARY && !path.is_empty() => {
                return Ok(Coordinate::Local(path));
            }
            (lib, Some(":mvn/version"), version) if lib != CORE_LIBRARY && !version.is_empty() => {
                return Ok(Coordinate::Maven(version));
            }
            _ => {}
        }
    }
    Err(invalid(
        manifest,
        coordinate.span,
        &format!(
            "Unsupported native dependency {lib}; expected :local/root or a fixed :mvn/version (only {CORE_VERSION} for {CORE_LIBRARY})"
        ),
    ))
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))
}
