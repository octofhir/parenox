//! JSON Lines requests and an optional in-memory project for incremental edits.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf, absolute};

use parenox::{ProjectReport, Session, Source, VarInfo};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::cli::ProjectOptions;
use crate::workspace::{DiskProject, FileSnapshot};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRequest {
    #[serde(default)]
    id: Value,
    path: String,
    source: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ExternSnapshots {
    One(FileSnapshot),
    Many(Vec<FileSnapshot>),
}

fn deserialize_externs<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<FileSnapshot>, D::Error> {
    Option::<ExternSnapshots>::deserialize(deserializer).map(|files| match files {
        None => Vec::new(),
        Some(ExternSnapshots::One(file)) => vec![file],
        Some(ExternSnapshots::Many(files)) => files,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectRequest {
    #[serde(default)]
    id: Value,
    files: Vec<FileSnapshot>,
    #[serde(default, deserialize_with = "deserialize_externs")]
    externs: Vec<FileSnapshot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenProjectRequest {
    #[serde(default)]
    id: Value,
    root: String,
    #[serde(default)]
    aliases: Vec<String>,
    classpath: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRequest {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    changes: Vec<FileSnapshot>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    externs: ExternsChange,
}

#[derive(Default)]
enum ExternsChange {
    #[default]
    Keep,
    Replace(Vec<FileSnapshot>),
}

impl<'de> Deserialize<'de> for ExternsChange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_externs(deserializer).map(Self::Replace)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryRequest {
    #[serde(default)]
    id: Value,
    path: String,
    offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshProjectRequest {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    release: BTreeSet<String>,
    #[serde(default)]
    release_externs: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ProjectOperation {
    Open(ProjectRequest),
    OpenProject(OpenProjectRequest),
    RefreshProject(RefreshProjectRequest),
    Update(UpdateRequest),
    Definition(QueryRequest),
    Hover(QueryRequest),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    File(FileRequest),
    Project(ProjectRequest),
    Tracked(ProjectOperation),
}

#[derive(Default)]
struct TrackedProject {
    files: BTreeMap<String, String>,
    externs: Vec<FileSnapshot>,
    session: Session,
    disk: Option<DiskState>,
}

struct DiskState {
    root: PathBuf,
    root_alias: Option<PathBuf>,
    overlay_aliases: BTreeMap<PathBuf, String>,
    options: ProjectOptions,
    overlays: BTreeSet<String>,
    externs_overridden: bool,
}

impl DiskState {
    fn through_opened_root(&self, path: &Path) -> Option<PathBuf> {
        let suffix = path.strip_prefix(self.root_alias.as_ref()?).ok()?;
        if suffix.as_os_str().is_empty() {
            return None;
        }
        let mut resolved = self.root.clone();
        for component in suffix.components() {
            let Component::Normal(name) = component else {
                return None;
            };
            // Pushing a drive prefix would replace the root on Windows.
            if cfg!(windows)
                && !matches!(
                    Path::new(name).components().next(),
                    Some(Component::Normal(_))
                )
            {
                return None;
            }
            resolved.push(name);
        }
        Some(resolved)
    }
}

impl TrackedProject {
    fn open(
        files: Vec<FileSnapshot>,
        externs: Vec<FileSnapshot>,
        session: Session,
    ) -> Result<Self, String> {
        let mut project = Self {
            session,
            ..Self::default()
        };
        project.update(files, Vec::new(), ExternsChange::Replace(externs))?;
        Ok(project)
    }

    fn open_project(
        root: &str,
        aliases: Vec<String>,
        classpath: Option<String>,
        session: Session,
    ) -> Result<Self, String> {
        let requested = absolute(root).map_err(|error| format!("{root}: {error}"))?;
        let path = requested
            .canonicalize()
            .map_err(|error| format!("{root}: {error}"))?;
        if !path.is_dir() {
            return Err(format!("{root}: expected a project directory"));
        }
        let options = ProjectOptions {
            aliases,
            classpath,
            ..ProjectOptions::default()
        };
        let mut settings = options.load_for_check_at(&path)?;
        let suppressions = std::mem::take(&mut settings.suppressions);
        let classpath = settings.classpath.take().unwrap_or_default();
        let project = DiskProject::read(settings)?;
        project.require_source_files()?;
        let mut tracked = Self {
            files: project.files,
            session,
            ..Self::default()
        };
        tracked.session.set_project_suppressions(suppressions);
        tracked.session.set_java_classpath(classpath);
        let externs = project
            .externs
            .into_iter()
            .chain(project.dependency_externs)
            .collect();
        tracked.update(Vec::new(), Vec::new(), ExternsChange::Replace(externs))?;
        tracked.disk = Some(DiskState {
            root_alias: (requested != path).then_some(requested),
            overlay_aliases: BTreeMap::new(),
            root: path,
            options,
            overlays: BTreeSet::new(),
            externs_overridden: false,
        });
        Ok(tracked)
    }

    fn source_path<'a>(&self, path: &'a str) -> Cow<'a, str> {
        let Some(disk) = &self.disk else {
            return path.into();
        };
        if self.has_source_label(disk, path) {
            return path.into();
        }
        let path_on_client = Path::new(path);
        // An alias that supplied an overlay keeps naming that overlay until
        // release, even if the symlink has since disappeared or retargeted.
        if let Some(label) = disk.overlay_aliases.get(path_on_client) {
            return Cow::Owned(label.clone());
        }
        let through_root = disk.through_opened_root(path_on_client);
        if let Some(label) = through_root
            .as_deref()
            .and_then(|resolved| self.reported_source_label(disk, resolved))
        {
            return Cow::Owned(label);
        }
        let candidate = through_root.as_deref().unwrap_or(path_on_client);
        if candidate.is_absolute()
            && !candidate
                .components()
                .any(|part| part == Component::ParentDir)
            && let Ok(on_disk) = candidate.canonicalize()
            && let Some(label) = self.reported_source_label(disk, &on_disk)
        {
            return Cow::Owned(label);
        }
        match through_root {
            Some(path) => Cow::Owned(path.to_string_lossy().into_owned()),
            None => Cow::Borrowed(path),
        }
    }

    fn has_source_label(&self, disk: &DiskState, path: &str) -> bool {
        self.files.contains_key(path) || disk.overlays.contains(path)
    }

    fn reported_source_label(&self, disk: &DiskState, path: &Path) -> Option<String> {
        let label = path.to_str()?;
        if self.has_source_label(disk, label) {
            return Some(label.to_owned());
        }
        // A configured root such as `./src` can appear in disk report keys.
        self.files
            .keys()
            .chain(&disk.overlays)
            .find(|key| Path::new(key) == path)
            .cloned()
    }

    fn refresh_disk(
        &mut self,
        release: &BTreeSet<String>,
        release_externs: bool,
    ) -> Result<(), String> {
        let release: BTreeSet<_> = release.iter().map(|path| self.source_path(path)).collect();
        let disk = self
            .disk
            .as_mut()
            .ok_or("Open a disk project before refreshing")?;
        let retain_externs = disk.externs_overridden && !release_externs;
        let mut settings = disk.options.load_for_check_at(&disk.root)?;
        let suppressions = std::mem::take(&mut settings.suppressions);
        let classpath = settings.classpath.take().unwrap_or_default();
        if retain_externs {
            settings.externs.clear();
            settings.dependency_externs.clear();
        }
        let DiskProject {
            mut files,
            externs,
            dependency_externs,
        } = DiskProject::read(settings)?;
        for path in disk
            .overlays
            .iter()
            .filter(|path| !release.contains(path.as_str()))
        {
            if disk.root_alias.is_some()
                && !files.contains_key(path)
                && let Some(spelling) = files
                    .keys()
                    .find(|key| Path::new(key) == Path::new(path))
                    .cloned()
            {
                // A new virtual file may now exist on disk with a different spelling.
                files.remove(&spelling);
            }
            if let Some(source) = self.files.get(path) {
                files.insert(path.clone(), source.clone());
            } else {
                files.remove(path);
            }
        }
        let disk_externs: Vec<_> = externs.into_iter().chain(dependency_externs).collect();
        let active_externs = if retain_externs {
            &self.externs
        } else {
            &disk_externs
        };
        let active_paths = extern_paths(active_externs, |path| files.contains_key(path))?;

        for path in self.files.keys().filter(|path| !files.contains_key(*path)) {
            self.session.forget_file(path);
        }
        for file in self
            .externs
            .iter()
            .filter(|file| !active_paths.contains(file.path.as_str()))
        {
            self.session.forget_file(&file.path);
        }
        self.files = files;
        self.session.set_project_suppressions(suppressions);
        if disk.options.classpath.is_none() {
            self.session.refresh_java_classpath(classpath);
        } else {
            self.session.set_java_classpath(classpath);
        }
        if !retain_externs {
            self.externs = disk_externs;
        }
        disk.overlays
            .retain(|path| !release.contains(path.as_str()));
        disk.overlay_aliases
            .retain(|_, label| disk.overlays.contains(label));
        disk.externs_overridden = retain_externs;
        Ok(())
    }

    fn update(
        &mut self,
        mut changes: Vec<FileSnapshot>,
        mut remove: Vec<String>,
        externs: ExternsChange,
    ) -> Result<(), String> {
        let mut aliases = BTreeMap::new();
        for path in changes
            .iter_mut()
            .map(|file| &mut file.path)
            .chain(&mut remove)
        {
            if let Cow::Owned(resolved) = self.source_path(path) {
                let original = std::mem::replace(path, resolved.clone());
                aliases.insert(PathBuf::from(original), resolved);
            }
        }
        let mut updated = BTreeSet::new();
        for file in &changes {
            if !updated.insert(file.path.as_str()) {
                return Err(format!("Duplicate source path {:?}", file.path));
            }
        }
        let removed: BTreeSet<_> = remove.iter().map(String::as_str).collect();
        if let Some(path) = removed.intersection(&updated).next() {
            return Err(format!("Source path {path:?} is both changed and removed"));
        }
        match &externs {
            ExternsChange::Keep => {
                // Existing pairs have already been validated. Only newly
                // supplied sources can introduce a path collision.
                if !updated.is_empty()
                    && let Some(file) = self
                        .externs
                        .iter()
                        .find(|file| updated.contains(file.path.as_str()))
                {
                    return Err(extern_path_conflict(&file.path));
                }
            }
            ExternsChange::Replace(files) => {
                let paths = extern_paths(files, |path| {
                    updated.contains(path)
                        || (!removed.contains(path) && self.files.contains_key(path))
                })?;
                for previous in &self.externs {
                    if !paths.contains(previous.path.as_str()) {
                        self.session.forget_file(&previous.path);
                    }
                }
            }
        }

        if let Some(disk) = &mut self.disk {
            disk.overlay_aliases.extend(aliases);
            disk.overlays.extend(remove.iter().cloned());
            disk.overlays
                .extend(changes.iter().map(|file| file.path.clone()));
            disk.externs_overridden |= matches!(externs, ExternsChange::Replace(_));
        }
        for path in &remove {
            if self.files.remove(path).is_some() {
                self.session.forget_file(path);
            }
        }
        self.files
            .extend(changes.into_iter().map(|file| (file.path, file.source)));
        if let ExternsChange::Replace(files) = externs {
            self.externs = files;
        }
        Ok(())
    }

    fn check(&mut self) -> ProjectReport {
        let sources: Vec<_> = self
            .files
            .iter()
            .map(|(path, source)| Source { path, source })
            .collect();
        let externs: Vec<_> = self.externs.iter().map(FileSnapshot::as_source).collect();
        self.session.check_project_with_externs(&sources, &externs)
    }
}

fn extern_paths(
    files: &[FileSnapshot],
    mut is_source: impl FnMut(&str) -> bool,
) -> Result<BTreeSet<&str>, String> {
    let mut paths = BTreeSet::new();
    for file in files {
        if !paths.insert(file.path.as_str()) {
            return Err(format!("Duplicate externs path {:?}", file.path));
        }
        if is_source(&file.path) {
            return Err(extern_path_conflict(&file.path));
        }
    }
    Ok(paths)
}

fn extern_path_conflict(path: &str) -> String {
    format!("Externs path {path:?} is also a source path")
}

#[derive(Serialize)]
struct CheckResponse<T> {
    id: Value,
    result: T,
}

#[derive(Serialize)]
struct HoverResponse {
    #[serde(flatten)]
    info: VarInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    documentation: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    arglists: Vec<String>,
}

#[derive(Serialize)]
struct ErrorResponse {
    id: Value,
    error: RequestError,
}

#[derive(Serialize)]
struct RequestError {
    code: &'static str,
    message: String,
}

fn write_check<T: Serialize>(
    output: &mut impl Write,
    id: Value,
    result: T,
) -> serde_json::Result<()> {
    serde_json::to_writer(output, &CheckResponse { id, result })
}

fn write_error(output: &mut impl Write, id: Value, message: String) -> serde_json::Result<()> {
    serde_json::to_writer(
        output,
        &ErrorResponse {
            id,
            error: RequestError {
                code: "invalid_request",
                message,
            },
        },
    )
}

fn write_tracked(
    output: &mut impl Write,
    tracked: &mut Option<TrackedProject>,
    op: ProjectOperation,
    check_unannotated: bool,
) -> serde_json::Result<()> {
    let session = || Session::default().with_unannotated_bodies(check_unannotated);
    match op {
        ProjectOperation::Open(request) => {
            match TrackedProject::open(request.files, request.externs, session()) {
                Ok(project) => write_check(output, request.id, tracked.insert(project).check()),
                Err(message) => write_error(output, request.id, message),
            }
        }
        ProjectOperation::OpenProject(request) => {
            match TrackedProject::open_project(
                &request.root,
                request.aliases,
                request.classpath,
                session(),
            ) {
                Ok(project) => write_check(output, request.id, tracked.insert(project).check()),
                Err(message) => write_error(output, request.id, message),
            }
        }
        ProjectOperation::RefreshProject(request) => match tracked {
            Some(project) => {
                match project.refresh_disk(&request.release, request.release_externs) {
                    Ok(()) => write_check(output, request.id, project.check()),
                    Err(message) => write_error(output, request.id, message),
                }
            }
            None => write_error(
                output,
                request.id,
                "Open a disk project before refreshing".into(),
            ),
        },
        ProjectOperation::Update(request) => {
            let Some(project) = tracked else {
                return write_error(
                    output,
                    request.id,
                    "Open a project before sending updates".into(),
                );
            };
            match project.update(request.changes, request.remove, request.externs) {
                Ok(()) => write_check(output, request.id, project.check()),
                Err(message) => write_error(output, request.id, message),
            }
        }
        ProjectOperation::Definition(request) => match tracked {
            Some(project) => write_check(
                output,
                request.id,
                project
                    .session
                    .definition(&project.source_path(&request.path), request.offset),
            ),
            None => write_error(
                output,
                request.id,
                "Open a project before querying a definition".into(),
            ),
        },
        ProjectOperation::Hover(request) => match tracked {
            Some(project) => write_check(
                output,
                request.id,
                project
                    .session
                    .hover_at(&project.source_path(&request.path), request.offset)
                    .map(|hover| HoverResponse {
                        info: hover.info,
                        documentation: hover.documentation,
                        arglists: hover.arglists,
                    }),
            ),
            None => write_error(
                output,
                request.id,
                "Open a project before querying hover information".into(),
            ),
        },
    }
}

pub(super) fn run(check_unannotated: bool) -> Result<u8, String> {
    let mut snapshot_session = Session::default().with_unannotated_bodies(check_unannotated);
    let mut tracked = None;
    let mut input = io::stdin().lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut line = Vec::new();
    while input
        .read_until(b'\n', &mut line)
        .map_err(|e| e.to_string())?
        != 0
    {
        match serde_json::from_slice::<Request>(&line) {
            Ok(Request::File(request)) => write_check(
                &mut output,
                request.id,
                snapshot_session.check(&request.path, &request.source),
            ),
            Ok(Request::Project(request)) => {
                let sources: Vec<_> = request.files.iter().map(FileSnapshot::as_source).collect();
                let externs: Vec<_> = request
                    .externs
                    .iter()
                    .map(FileSnapshot::as_source)
                    .collect();
                let report = snapshot_session.check_project_with_externs(&sources, &externs);
                write_check(&mut output, request.id, report)
            }
            Ok(Request::Tracked(op)) => {
                write_tracked(&mut output, &mut tracked, op, check_unannotated)
            }
            Err(error) => {
                let id = serde_json::from_slice::<Value>(&line)
                    .ok()
                    .and_then(|mut request| request.as_object_mut()?.remove("id"))
                    .unwrap_or(Value::Null);
                write_error(&mut output, id, error.to_string())
            }
        }
        .map_err(|e| e.to_string())?;
        writeln!(output).map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
        line.clear();
    }
    Ok(0)
}
