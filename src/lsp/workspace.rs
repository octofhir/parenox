//! One workspace and its in-memory editor overlays.
#[path = "call_hierarchy.rs"]
mod call_hierarchy;
#[path = "file_rename.rs"]
pub(super) mod file_rename;
#[path = "inspection.rs"]
pub(super) mod inspection;

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use parenox::formatter::{FormatOptions, FormatSnapshot, Language};
use parenox::{
    ContractKind, Definition, Diagnostic, DocumentHover, Session, SharedSource, Source,
    output::{callback_contract_note, contract_note},
    reader::validate_edn,
    syntax::SyntaxNode,
};
use parenox_linter::{Config as LintConfig, Finding};
use parenox_lsp::diagnostics::{self, DiagnosticSnapshot, RelatedInformation};
use parenox_lsp::structural::{self, FoldingOptions};
use parenox_lsp::{
    document_links, hover, inlay_hints, lenses, project_tree, refactor, rename, semantic,
    signatures, test_tree,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::WATCH_REQUEST_ID;
use super::completion;
use super::contract_locations::ContractLocations;
use super::extern_buffers::{ExternBuffers, physical_path};
use super::lint;
use super::projects::ClientFeatures;
use super::protocol::write_message;
use super::symbols;
use super::text::{Lines, Position, Range, file_path, file_uri, normalize};
use crate::cli::ProjectOptions;
use crate::lint_cli;
use crate::workspace::{DiskProject, FileSnapshot, is_clojure_source};

pub(super) struct Workspace {
    root: PathBuf,
    options: ProjectOptions,
    source_roots: Vec<PathBuf>,
    editable_roots: Vec<PathBuf>,
    source_aliases: Vec<(PathBuf, PathBuf)>,
    register_watches: bool,
    watched_archives: BTreeSet<PathBuf>,
    versioned_edits: bool,
    test_tree: bool,
    format_options: FormatOptions,
    dependency_completions: completion::DependencyCompletions,
    documents: BTreeMap<String, Document>,
    externs: Vec<FileSnapshot>,
    extern_buffers: Option<ExternBuffers>,
    lint: Option<Rc<LintConfig>>,
    check_unannotated: bool,
    pull_diagnostics: bool,
    diagnostic_refresh: bool,
    semantic_token_delta: bool,
    semantic_revision: u64,
    session: Session,
    session_ready: bool,
    load_issue: Option<ProjectLoadIssue>,
}

enum ProjectLoadIssue {
    Fatal(String),
    Classpath(String),
}

struct Document {
    source: FormatSnapshot<'static>,
    indexed: bool,
    standalone: Option<Box<Session>>,
    editor: Option<Editor>,
}

struct Editor {
    uri: String,
    version: i64,
    diagnostics: Option<DiagnosticSnapshot>,
    semantic_tokens: RefCell<Option<SemanticTokenCache>>,
    lint_findings: OnceCell<Vec<Finding>>,
    test_tree: Option<Value>,
}

struct SemanticTokenCache {
    revision: u64,
    version: i64,
    snapshot: semantic::Snapshot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Open {
    text_document: OpenDocument,
}

#[derive(Deserialize)]
struct OpenDocument {
    uri: String,
    version: i64,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Change {
    text_document: VersionedUri,
    content_changes: Vec<ContentChange>,
}

#[derive(Deserialize)]
struct VersionedUri {
    uri: String,
    version: i64,
}

#[derive(Deserialize)]
struct ContentChange {
    text: String,
    range: Option<Range>,
}

#[derive(Deserialize)]
struct DocumentUri {
    uri: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DocumentParams {
    text_document: DocumentUri,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SemanticDeltaParams {
    text_document: DocumentUri,
    previous_result_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DiagnosticParams {
    text_document: DocumentUri,
    previous_result_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SelectionQuery {
    text_document: DocumentUri,
    positions: Vec<Position>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RangeQuery {
    text_document: DocumentUri,
    range: Range,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OnTypeQuery {
    text_document: DocumentUri,
    position: Position,
    ch: String,
}

#[derive(Deserialize)]
pub(super) struct WatchedFiles {
    changes: Vec<FileEvent>,
}

#[derive(Deserialize)]
struct FileEvent {
    uri: String,
    #[serde(rename = "type")]
    kind: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TextQuery {
    text_document: DocumentUri,
    position: Position,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RenameQuery {
    #[serde(flatten)]
    query: TextQuery,
    new_name: String,
}

#[derive(Deserialize)]
pub(super) struct ReferenceQuery {
    #[serde(flatten)]
    query: TextQuery,
    context: ReferenceContext,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceContext {
    include_declaration: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CodeActionQuery {
    text_document: DocumentUri,
    range: Range,
    context: CodeActionContext,
}

#[derive(Deserialize)]
struct CodeActionContext {
    only: Option<Vec<String>>,
    #[serde(default)]
    diagnostics: Vec<Value>,
}

impl Workspace {
    pub fn load(
        root: PathBuf,
        options: &ProjectOptions,
        register_watches: bool,
        check_unannotated: bool,
        client: &ClientFeatures,
        extern_buffers: Option<ExternBuffers>,
        lint: Option<Rc<LintConfig>>,
    ) -> Self {
        let mut workspace = Self {
            root,
            options: options.clone(),
            source_roots: Vec::new(),
            editable_roots: Vec::new(),
            source_aliases: Vec::new(),
            register_watches,
            watched_archives: BTreeSet::new(),
            versioned_edits: client.versioned_edits,
            test_tree: client.test_tree,
            format_options: FormatOptions::default(),
            dependency_completions: completion::DependencyCompletions::default(),
            documents: BTreeMap::new(),
            externs: Vec::new(),
            extern_buffers,
            lint,
            check_unannotated,
            pull_diagnostics: client.pull_diagnostics,
            diagnostic_refresh: false,
            semantic_token_delta: client.semantic_token_delta,
            semantic_revision: 0,
            session: Session::default().with_unannotated_bodies(check_unannotated),
            session_ready: false,
            load_issue: None,
        };
        workspace.load_issue = match workspace.reload() {
            Ok((_, warning)) => warning.map(ProjectLoadIssue::Classpath),
            Err(error) => Some(ProjectLoadIssue::Fatal(error)),
        };
        workspace
    }

    fn standalone_session(&self) -> Box<Session> {
        Box::new(Session::default().with_unannotated_bodies(self.check_unannotated))
    }

    pub fn initialized(&mut self, output: &mut impl Write) -> io::Result<()> {
        if std::mem::take(&mut self.register_watches) {
            let mut watchers = vec![
                json!({"globPattern":"**/*.clj"}),
                json!({"globPattern":"**/*.cljc"}),
                json!({"globPattern":"**/*.edn"}),
            ];
            let root = physical_path(&self.root);
            for jar in self.dependency_completions.jars() {
                if let Some(glob) = archive_glob(jar, &root) {
                    watchers.push(json!({"globPattern":glob}));
                    self.watched_archives.insert(jar.clone());
                }
            }
            write_message(
                output,
                &json!({
                    "jsonrpc":"2.0", "id":WATCH_REQUEST_ID, "method":"client/registerCapability",
                    "params":{"registrations":[{
                        "id":WATCH_REQUEST_ID, "method":"workspace/didChangeWatchedFiles",
                        "registerOptions":{"watchers":watchers}
                    }]}
                }),
            )?;
        }
        if let Some(issue) = self.load_issue.take() {
            log_load_issue(output, issue)?;
        }
        Ok(())
    }

    fn reload(&mut self) -> Result<(bool, Option<String>), String> {
        let mut settings = self.options.load_for_format(&self.root)?;
        let suppressions = std::mem::take(&mut settings.suppressions);
        let format_options = settings.format.clone();
        let editable_roots = settings
            .paths
            .iter()
            .map(|path| normalize(Path::new(path)))
            .collect();
        let source_roots: Vec<_> = settings
            .analysis_paths()
            .map(|path| normalize(Path::new(path)))
            .collect();
        let (classpath, classpath_warning) = match settings.classpath.take() {
            Some(explicit) => (explicit, None),
            None => {
                let mut classpath = source_roots.clone();
                let warning = match self.options.dependency_classpath(&self.root) {
                    Ok(entries) => {
                        classpath.extend(entries);
                        None
                    }
                    Err(error) => Some(error),
                };
                (classpath, warning)
            }
        };
        let source_aliases: Vec<_> = source_roots
            .iter()
            .filter_map(|root| {
                let physical = root.canonicalize().ok()?;
                (physical != *root).then(|| (physical, root.clone()))
            })
            .collect();
        let mut project = DiskProject::read(settings)?;
        project.externs.append(&mut project.dependency_externs);
        let externs_changed = self.externs != project.externs;
        let mut documents: BTreeMap<_, _> = project
            .files
            .into_iter()
            .map(|(path, source)| {
                let path = normalize(Path::new(&path)).to_string_lossy().into_owned();
                let source = self.source_snapshot(&path, source, Language::Clojure);
                (
                    path,
                    Document {
                        source,
                        indexed: true,
                        standalone: None,
                        editor: None,
                    },
                )
            })
            .collect();
        for (path, mut document) in std::mem::take(&mut self.documents) {
            if let Some(editor) = &mut document.editor {
                let editor_path = file_path(&editor.uri);
                let indexed = editor_path
                    .as_deref()
                    .and_then(|file| indexed_document(&documents, &source_aliases, file));
                document.indexed = indexed.is_some();
                let key = indexed
                    .or_else(|| editor_path.map(|path| path.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| path.clone());
                if Path::new(&key).extension() != Path::new(&path).extension() {
                    editor.lint_findings.take();
                }
                if key != path
                    && let Some(language) = Language::for_path(Path::new(&key))
                {
                    document.source.set_language(language);
                }
                if document.indexed
                    || in_source_roots(Path::new(&key), &source_roots, &source_aliases)
                {
                    document.standalone = None;
                } else if is_clojure_source(Path::new(&key)) {
                    document
                        .standalone
                        .get_or_insert_with(|| self.standalone_session());
                }
                if key != path || document.standalone.is_some() {
                    self.session.forget_file(&path);
                }
                if key != path {
                    editor.semantic_tokens.get_mut().take();
                }
                documents.insert(key, document);
            } else if !documents.contains_key(&path) {
                self.session.forget_file(&path);
            }
        }
        for externs in &self.externs {
            if !project.externs.iter().any(|file| file.path == externs.path) {
                self.session.forget_file(&externs.path);
            }
        }
        self.documents = documents;
        self.source_roots = source_roots;
        self.editable_roots = editable_roots;
        self.source_aliases = source_aliases;
        self.externs = project.externs;
        self.format_options = format_options;
        self.session.set_project_suppressions(suppressions);
        let classpath_changed = self.session.set_java_classpath(classpath.clone());
        self.dependency_completions = completion::DependencyCompletions::new(classpath);
        self.session_ready = false;
        Ok((externs_changed || classpath_changed, classpath_warning))
    }

    fn source_snapshot(
        &self,
        path: &str,
        source: String,
        language: Language,
    ) -> FormatSnapshot<'static> {
        let source = self
            .documents
            .get(path)
            .and_then(|document| document.source.shared_source())
            .filter(|text| text.as_ref() == source)
            .cloned()
            .unwrap_or_else(|| source.into());
        FormatSnapshot::with_shared_source(source, language)
    }

    pub fn open(
        &mut self,
        params: Open,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let OpenDocument { uri, version, text } = params.text_document;
        let Some(path) = self.document_key(&uri) else {
            return Ok(false);
        };
        let indexed = self
            .documents
            .get(&path)
            .is_some_and(|document| document.indexed);
        let file = Path::new(&path);
        let standalone = (!indexed
            && is_clojure_source(file)
            && !in_source_roots(file, &self.source_roots, &self.source_aliases))
        .then(|| self.standalone_session());
        let source = self.source_snapshot(
            &path,
            text,
            Language::for_path(file).unwrap_or(Language::Clojure),
        );
        self.documents.insert(
            path.clone(),
            Document {
                source,
                indexed,
                standalone,
                editor: Some(Editor {
                    uri,
                    version,
                    diagnostics: None,
                    semantic_tokens: RefCell::new(None),
                    lint_findings: OnceCell::new(),
                    test_tree: None,
                }),
            },
        );
        self.check_document(&path, track_contract_changes, output)
    }

    pub fn change(
        &mut self,
        params: Change,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let VersionedUri { uri, version } = params.text_document;
        let Some(path) = self.document_key(&uri) else {
            return Ok(false);
        };
        let Some(document) = self.documents.get_mut(&path) else {
            return Ok(false);
        };
        let Some(editor) = &mut document.editor else {
            return Ok(false);
        };
        if version <= editor.version {
            return Ok(false);
        }
        // Each range refers to the source after the preceding change in this batch.
        let mut snapshot = None;
        for change in params.content_changes {
            if let Some(range) = change.range {
                let source = snapshot.get_or_insert_with(|| document.source.to_string());
                let Some(bytes) = Lines::new(source).byte_range(range) else {
                    return Ok(false);
                };
                source.replace_range(bytes, &change.text);
            } else {
                snapshot = Some(change.text);
            }
        }
        let Some(snapshot) = snapshot else {
            return Ok(false);
        };
        if editor.lint_findings.get().is_none() || snapshot != *document.source {
            document.source.replace_text(snapshot);
            editor.lint_findings.take();
        }
        editor.version = version;
        if !self.pull_diagnostics {
            editor.diagnostics = None;
        }
        self.check_document(&path, track_contract_changes, output)
    }

    pub fn contains_project_source(&self, path: &Path) -> bool {
        !self.source_roots.is_empty()
            && in_source_roots(path, &self.source_roots, &self.source_aliases)
    }

    pub fn save(
        &mut self,
        params: &DocumentParams,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let Some(file) = file_path(&params.text_document.uri) else {
            return Ok(false);
        };
        let new_source = is_clojure_source(&file)
            && self
                .document_key(&params.text_document.uri)
                .and_then(|key| self.documents.get(&key))
                .is_some_and(|doc| !doc.indexed && doc.editor.is_some());
        if new_source
            || self.is_project_input(&file)
            || (self.is_changed_source(&file, 2) && file.is_file())
        {
            return self.refresh(track_contract_changes, output);
        }
        Ok(false)
    }

    pub fn changed_files(
        &mut self,
        params: &WatchedFiles,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        for event in &params.changes {
            let Some(path) = file_path(&event.uri) else {
                continue;
            };
            if matches!(event.kind, 1..=3)
                && (self.is_project_input(&path)
                    || self.is_changed_source(&path, event.kind)
                    || self.is_dependency_archive(&path))
            {
                return self.refresh(track_contract_changes, output);
            }
        }
        Ok(false)
    }

    fn is_changed_source(&self, path: &Path, kind: u8) -> bool {
        if !is_clojure_source(path) {
            return false;
        }
        if let Some(document) = indexed_document(&self.documents, &self.source_aliases, path)
            .and_then(|key| self.documents.get(&key))
        {
            // A change to an open document arrives through its editor overlay.
            return kind != 2 || document.editor.is_none();
        }
        // A newly created source can also create a previously absent manifest root.
        let workspace = (kind == 1).then_some(&self.root);
        self.source_roots
            .iter()
            .chain(self.source_aliases.iter().map(|(physical, _)| physical))
            .chain(workspace)
            .any(|root| visible_under(path, root))
    }

    fn is_project_input(&self, file: &Path) -> bool {
        self.options
            .manifests(&self.root)
            .iter()
            .any(|manifest| normalize(manifest) == file)
            || self
                .options
                .classpath
                .as_ref()
                .is_some_and(|path| normalize(&self.root.join(path)) == file)
            || self.extern_inputs(file).next().is_some()
    }

    fn is_dependency_archive(&self, file: &Path) -> bool {
        if file.extension().is_none_or(|extension| extension != "jar") {
            return false;
        }
        let jars = self.dependency_completions.jars();
        // Keep accepting creation events for watched archives after deletion,
        // when they are no longer in the resolved classpath.
        let matches = |file: &Path| {
            self.watched_archives.contains(file) || jars.iter().any(|jar| jar == file)
        };
        matches(file)
            || ((!jars.is_empty() || !self.watched_archives.is_empty())
                && matches(&physical_path(file)))
    }

    fn extern_inputs<'a>(&'a self, file: &'a Path) -> impl Iterator<Item = &'a FileSnapshot> {
        let physical = (!self.externs.is_empty() && is_edn(file)).then(|| physical_path(file));
        self.externs.iter().filter(move |snapshot| {
            let path = Path::new(&snapshot.path);
            normalize(path) == file
                || physical
                    .as_ref()
                    .is_some_and(|key| physical_path(path) == *key)
        })
    }

    pub fn open_edn_source(&self, file: &Path) -> Option<&str> {
        let document = self.documents.get(file.to_str()?)?;
        document.editor.as_ref()?;
        Some(&document.source)
    }

    pub fn extern_buffer_dirty(&self, file: &Path) -> bool {
        self.extern_buffers.as_ref().is_some_and(|buffers| {
            self.extern_inputs(file)
                .any(|snapshot| buffers.is_dirty(Path::new(&snapshot.path), &snapshot.source))
        })
    }

    pub fn refresh_extern_links(&mut self, output: &mut impl Write) -> io::Result<()> {
        if self.session_ready {
            self.check(output)?;
        }
        Ok(())
    }

    fn refresh(
        &mut self,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        match self.reload() {
            Ok((project_inputs_changed, classpath_warning)) => {
                if let Some(message) = classpath_warning {
                    log_load_issue(output, ProjectLoadIssue::Classpath(message))?;
                }
                let contracts_changed =
                    self.check_with_contract_changes(track_contract_changes, None, output)?;
                for (path, document) in &mut self.documents {
                    document.check_standalone(
                        path,
                        self.extern_buffers.as_ref(),
                        self.lint.as_deref(),
                        self.pull_diagnostics,
                        output,
                    )?;
                }
                if self.test_tree {
                    let paths: Vec<_> = self
                        .documents
                        .iter()
                        .filter(|(path, document)| {
                            document.editor.is_some() && is_clojure_source(Path::new(path))
                        })
                        .map(|(path, _)| path.clone())
                        .collect();
                    for path in paths {
                        self.publish_test_tree(&path, output)?;
                    }
                }
                Ok(project_inputs_changed || contracts_changed)
            }
            Err(message) => {
                log_load_issue(output, ProjectLoadIssue::Fatal(message))?;
                Ok(false)
            }
        }
    }

    pub fn close(
        &mut self,
        params: DocumentParams,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let Some(path) = self.document_key(&params.text_document.uri) else {
            return Ok(false);
        };
        let Some(document) = self.documents.get_mut(&path) else {
            return Ok(false);
        };
        let Some(editor) = document.editor.take() else {
            return Ok(false);
        };
        let standalone = document.standalone.is_some();
        if document.indexed
            && let Ok(source) = fs::read_to_string(&path)
        {
            document.source.replace_text(source);
        } else {
            self.documents.remove(&path);
            self.session.forget_file(&path);
        }
        if !self.pull_diagnostics {
            publish(output, json!({"uri":editor.uri, "diagnostics":[]}))?;
        }
        if standalone || !is_clojure_source(Path::new(&path)) {
            Ok(false)
        } else {
            self.check_with_contract_changes(track_contract_changes, Some(&path), output)
        }
    }

    pub fn diagnostic_report(&self, params: DiagnosticParams) -> Option<Value> {
        if !self.pull_diagnostics {
            return None;
        }
        let snapshot = self
            .document_key(&params.text_document.uri)
            .and_then(|path| self.documents.get(&path))
            .and_then(|document| document.editor.as_ref())
            .and_then(|editor| editor.diagnostics.as_ref());
        Some(match snapshot {
            Some(snapshot) => snapshot.report(params.previous_result_id.as_deref()),
            None => json!({"kind":"full","items":[]}),
        })
    }

    pub fn take_diagnostic_refresh(&mut self) -> bool {
        std::mem::take(&mut self.diagnostic_refresh)
    }

    pub fn definition(&self, params: TextQuery) -> Option<Value> {
        let (path, offset) = self.query_offset(params)?;
        let session = self.session_for(&path)?;
        session
            .definition(&path, offset)
            .and_then(|target| self.location(&target))
            .or_else(|| {
                self.dependency_completions
                    .definition(session, &path, offset)
            })
    }

    pub fn document_links(&self, params: DocumentParams) -> Option<Vec<Value>> {
        let path = self.document_key(&params.text_document.uri)?;
        let portable = match Path::new(&path).extension()?.to_str()? {
            "clj" => false,
            "cljc" => true,
            _ => return None,
        };
        let document = self.documents.get(&path)?;
        let session = self.session_for(&path)?;
        Some(document_links::namespace_requires(
            &document.source,
            &document.syntax(Language::Clojure),
            portable,
            |name, offset| {
                let target = session.definition(&path, offset)?;
                let declaration = self.documents.get(&target.path)?;
                let span = target.span.start.offset..target.span.end.offset;
                (declaration.source.get(span)? == name).then(|| declaration.uri(&target.path))
            },
        ))
    }

    pub fn declaration(&self, params: TextQuery) -> Option<Value> {
        let (path, offset) = self.query_offset(params)?;
        let target = self.session_for(&path)?.declaration(&path, offset)?;
        self.location(&target)
    }

    pub fn implementations(&self, params: TextQuery) -> Option<Vec<Value>> {
        let (path, offset) = self.query_offset(params)?;
        Some(
            self.session_for(&path)?
                .implementations(&path, offset)
                .iter()
                .filter_map(|target| self.location(target))
                .collect(),
        )
    }

    fn location(&self, target: &Definition) -> Option<Value> {
        let document = self.documents.get(&target.path)?;
        let range = Lines::new(&document.source).range(target.span)?;
        Some(json!({"uri":document.uri(&target.path),"range":range}))
    }

    pub fn references(&self, params: ReferenceQuery) -> Vec<Value> {
        let Some((path, offset)) = self.query_offset(params.query) else {
            return Vec::new();
        };
        let Some(session) = self.session_for(&path) else {
            return Vec::new();
        };
        let usages = session.references(&path, offset, params.context.include_declaration);
        let mut values = Vec::with_capacity(usages.len());
        for group in usages.chunk_by(|a, b| a.path == b.path) {
            let path = &group[0].path;
            let Some(document) = self.documents.get(path) else {
                continue;
            };
            let lines = Lines::new(&document.source);
            let uri = document.uri(path);
            values.extend(group.iter().filter_map(|Definition { span, .. }| {
                Some(json!({"uri":uri,"range":lines.range(*span)?}))
            }));
        }
        values
    }

    pub fn highlights(&self, params: TextQuery) -> Option<Vec<Value>> {
        let (path, offset) = self.query_offset(params)?;
        let document = self.documents.get(&path)?;
        let lines = Lines::new(&document.source);
        Some(
            self.session_for(&path)?
                .document_highlights(&path, offset)
                .into_iter()
                .filter_map(|usage| Some(json!({"range":lines.range(usage.span)?,"kind":1})))
                .collect(),
        )
    }

    pub fn prepare_rename(&self, params: TextQuery) -> Option<Value> {
        let (path, offset) = self.query_offset(params)?;
        let session = self.session_for(&path)?;
        let target = session.definition(&path, offset);
        self.rename_document(target.as_ref().map_or(path.as_str(), |item| &item.path))?;
        rename::prepare(session, &path, offset, &self.documents.get(&path)?.source)
    }

    pub fn rename(&self, params: RenameQuery) -> Result<Value, String> {
        let (path, offset) = self
            .query_offset(params.query)
            .ok_or("No source at the rename position")?;
        let session = self.session_for(&path).ok_or("No source project")?;
        rename::edits(
            session,
            &path,
            offset,
            &params.new_name,
            self.versioned_edits,
            |file| self.rename_document(file),
        )
    }

    pub fn linked_editing(&self, params: TextQuery) -> Option<Value> {
        let (path, offset) = self.query_offset(params)?;
        let document = self.rename_document(&path)?;
        rename::linked(self.session_for(&path)?, &path, offset, document.source)
    }

    fn rename_document(&self, path: &str) -> Option<rename::Document<'_>> {
        let document = self.documents.get(path)?;
        if document.standalone.is_none()
            && !self
                .editable_roots
                .iter()
                .any(|root| visible_under(Path::new(path), root))
        {
            return None;
        }
        Some(rename::Document {
            source: &document.source,
            uri: document.uri(path),
            version: document.editor.as_ref().map(|editor| editor.version),
        })
    }

    pub fn document_symbols(
        &self,
        params: DocumentParams,
        hierarchical: bool,
    ) -> Option<Vec<Value>> {
        let path = self.document_key(&params.text_document.uri)?;
        let document = self.documents.get(&path)?;
        let (namespace, entries) = self.session_for(&path)?.document_symbols(&path)?;
        Some(symbols::document(
            entries,
            namespace,
            &document.uri(&path),
            &document.source,
            hierarchical,
        ))
    }

    pub fn folding_ranges(
        &self,
        params: DocumentParams,
        options: &FoldingOptions,
    ) -> Option<Vec<Value>> {
        let path = self.document_key(&params.text_document.uri)?;
        let document = self.documents.get(&path)?;
        let (_, symbols) = self.session_for(&path)?.document_symbols(&path)?;
        Some(structural::folding_ranges(
            &document.source,
            symbols,
            options,
        ))
    }

    pub fn selection_ranges(&self, params: SelectionQuery) -> Option<Vec<Value>> {
        let path = self.document_key(&params.text_document.uri)?;
        let document = self.documents.get(&path)?;
        let language = Language::for_path(Path::new(&path))?;
        Some(structural::selection_ranges(
            &document.source,
            &document.syntax(language),
            &params.positions,
        ))
    }

    pub fn inlay_hints(&self, params: RangeQuery) -> Option<Vec<inlay_hints::InlayHint>> {
        let path = self.document_key(&params.text_document.uri)?;
        let document = self.documents.get(&path)?;
        let lines = Lines::new(&document.source);
        let range = lines.byte_range(params.range)?;
        let types = self.session_for(&path)?.binding_types(&path, range);
        Some(inlay_hints::bindings(types, &lines))
    }

    pub fn semantic_tokens_full(&self, params: DocumentParams) -> Option<Value> {
        self.semantic_token_report(&params.text_document.uri, None)
    }

    pub fn semantic_tokens_delta(&self, params: SemanticDeltaParams) -> Option<Value> {
        if !self.semantic_token_delta {
            return None;
        }
        self.semantic_token_report(&params.text_document.uri, Some(&params.previous_result_id))
    }

    pub fn code_lenses(&self, params: DocumentParams) -> Option<Vec<Value>> {
        let path = self.document_key(&params.text_document.uri)?;
        let document = self.documents.get(&path)?;
        lenses::list(
            self.session_for(&path)?,
            &path,
            &document.source,
            &document.uri(&path),
        )
    }

    pub fn resolve_code_lens(&self, query: lenses::Query) -> Option<Value> {
        let path = self.document_key(&query.data.0)?;
        let document = self.documents.get(&path)?;
        lenses::resolve(self.session_for(&path)?, &path, &document.source, query)
    }

    pub fn semantic_tokens_range(&self, params: RangeQuery) -> Option<Value> {
        let path = self.document_key(&params.text_document.uri)?;
        let document = self.documents.get(&path)?;
        let data = self.semantic_token_data(&path, document, Some(params.range))?;
        Some(json!({"data":data}))
    }

    fn semantic_token_report(&self, uri: &str, previous_result_id: Option<&str>) -> Option<Value> {
        let path = self.document_key(uri)?;
        let document = self.documents.get(&path)?;
        let Some(editor) = document
            .editor
            .as_ref()
            .filter(|_| self.semantic_token_delta)
        else {
            let data = self.semantic_token_data(&path, document, None)?;
            return Some(json!({"data":data}));
        };
        let mut cache = editor.semantic_tokens.borrow_mut();
        if let Some(tokens) = cache.as_ref()
            && tokens.revision == self.semantic_revision
            && tokens.version == editor.version
        {
            return Some(tokens.snapshot.response(previous_result_id));
        }
        let data = self.semantic_token_data(&path, document, None)?;
        if let Some(tokens) = cache.as_mut() {
            tokens.revision = self.semantic_revision;
            tokens.version = editor.version;
            return Some(tokens.snapshot.update(data, previous_result_id));
        }
        let snapshot = semantic::Snapshot::new(data);
        let response = snapshot.response(None);
        *cache = Some(SemanticTokenCache {
            revision: self.semantic_revision,
            version: editor.version,
            snapshot,
        });
        Some(response)
    }

    fn semantic_token_data(
        &self,
        path: &str,
        document: &Document,
        range: Option<Range>,
    ) -> Option<Vec<usize>> {
        let file = Path::new(path);
        if Language::for_path(file)? != Language::Clojure {
            return None;
        }
        let bytes = match range {
            Some(range) => Some(Lines::new(&document.source).byte_range(range)?),
            None => None,
        };
        if bytes.as_ref().is_some_and(std::ops::Range::is_empty) {
            return Some(Vec::new());
        }
        // ClojureScript gets syntax tokens, not JVM symbol resolution.
        let symbols = if is_clojure_source(file) {
            self.session_for(path)?.semantic_symbols(path)
        } else {
            Vec::new()
        };
        Some(semantic::token_data(
            &document.source,
            &document.syntax(Language::Clojure),
            symbols,
            bytes,
        ))
    }

    pub fn symbol_candidates(&self) -> impl Iterator<Item = symbols::Candidate<'_>> {
        self.session
            .project_symbols()
            .filter_map(|(path, namespace, symbol)| {
                let document = self.documents.get(path)?;
                Some(symbols::Candidate {
                    path,
                    namespace,
                    symbol,
                    source: &document.source,
                    editor_uri: document.editor.as_ref().map(|editor| editor.uri.as_str()),
                })
            })
    }

    pub fn ensure_index(&mut self, output: &mut impl Write) -> io::Result<()> {
        if !self.session_ready {
            self.check(output)?;
        }
        Ok(())
    }

    pub fn hover(
        &self,
        params: TextQuery,
        markdown: bool,
        clojuredocs: &parenox_lsp::clojuredocs::ClojureDocs,
    ) -> Option<Value> {
        let (path, offset) = self.query_offset(params)?;
        let session = self.session_for(&path)?;
        let source = &self.documents.get(&path)?.source;
        let range = |span| Lines::new(source).range(span);
        if let Some((proposal, span)) = session.hover_spec_at(&path, offset) {
            return Some(hover::spec(&proposal, markdown, range(span)));
        }
        let source = match session.document_hover_at(&path, offset) {
            Some(DocumentHover::Local(local)) => {
                let range = range(local.span);
                return Some(hover::local(local, markdown, range));
            }
            Some(DocumentHover::Lookup {
                key,
                inferred_type,
                span,
            }) => {
                return Some(hover::inferred(key, inferred_type, markdown, range(span)));
            }
            Some(DocumentHover::Var(source)) => source,
            None => {
                return hover::dependency(
                    session,
                    &path,
                    offset,
                    &self.dependency_completions,
                    markdown,
                    session.hover_symbol_span(&path, offset).and_then(range),
                    clojuredocs,
                );
            }
        };
        let mut checked = source.info.signatures;
        checked.push(source.value_type.map_or_else(
            || {
                source.info.contract.as_ref().map_or_else(
                    || "Checked type information unavailable".into(),
                    contract_note,
                )
            },
            |ty| format!("Value type {ty}"),
        ));
        Some(hover::render(
            &source.info.name,
            &source.arglists,
            &checked,
            source.documentation.as_deref(),
            markdown,
            session.hover_symbol_span(&path, offset).and_then(range),
            clojuredocs.find(&source.info.name),
        ))
    }

    pub fn signature_help(&self, params: TextQuery) -> Option<Value> {
        let (path, offset) = self.query_offset(params)?;
        let info = self.session_for(&path)?.call_signatures(&path, offset)?;
        let origin = info.contract.as_ref().map(contract_note);
        Some(signatures::render(&info, origin.as_deref()))
    }

    pub fn project_tree(&self, query: Option<project_tree::Leaf>) -> Option<Value> {
        project_tree::nodes(
            &self.root,
            &self.editable_roots,
            self.dependency_completions.jars(),
            self.symbol_candidates(),
            query,
        )
    }

    pub fn dependency_contents(&self, uri: &str) -> Option<String> {
        self.dependency_completions.dependency_contents(uri)
    }

    pub fn completion(&self, params: TextQuery, snippets: bool) -> Option<Value> {
        let path = self.document_key(&params.text_document.uri)?;
        if !is_clojure_source(Path::new(&path)) {
            return None;
        }
        let document = self.documents.get(&path)?;
        document.editor.as_ref()?;
        let lines = Lines::new(&document.source);
        let offset = lines.offset(params.position)?;
        completion::complete(
            self.session_for(&path)?,
            &path,
            &params.text_document.uri,
            completion::CompletionPosition {
                lines: &lines,
                syntax: &document.source.syntax(),
                offset,
            },
            snippets,
            &self.dependency_completions,
        )
    }

    pub fn resolve_completion(&self, item: Value) -> Value {
        let Some(path) = completion::resolve_uri(&item).and_then(|uri| self.document_key(uri))
        else {
            return item;
        };
        match self.session_for(&path) {
            Some(session) => completion::resolve(session, &path, item),
            None => item,
        }
    }

    pub fn format_document(&self, params: DocumentParams) -> Option<Value> {
        self.format(&params.text_document.uri, None)
    }

    pub fn format_range(&self, params: RangeQuery) -> Option<Value> {
        self.format(&params.text_document.uri, Some(params.range))
    }

    pub fn indent_after_enter(&self, params: OnTypeQuery) -> Option<Value> {
        if params.ch != "\n" {
            return None;
        }
        let path = self.document_key(&params.text_document.uri)?;
        Language::for_path(Path::new(&path))?;
        let document = self.documents.get(&path)?;
        document.editor.as_ref()?;
        let lines = Lines::new(&document.source);
        let cursor = lines.offset(params.position)?;
        if lines.position(cursor)? != params.position {
            return None;
        }
        let (range, indent) = document
            .source
            .indent_after_enter(&self.format_options, cursor)?;
        Some(json!([lines.text_edit(range, &indent)?]))
    }

    fn format(&self, uri: &str, range: Option<Range>) -> Option<Value> {
        let path = self.document_key(uri)?;
        Language::for_path(Path::new(&path))?;
        let document = self.documents.get(&path)?;
        document.editor.as_ref()?;
        let lines = Lines::new(&document.source);
        let text = if let Some(range) = range {
            document
                .source
                .format_lines(&self.format_options, lines.line_selection(range)?)
        } else {
            document.source.format(&self.format_options)
        }
        .ok()?;
        if text == *document.source {
            return None;
        }
        Some(json!(lines.formatting_edits(&text)))
    }

    pub fn code_actions(&self, params: CodeActionQuery) -> Vec<Value> {
        let only = params.context.only.as_deref();
        let quick_fix = refactor::action_allowed(diagnostics::QUICK_FIX_KIND, only);
        let rewrite = refactor::action_allowed(refactor::REWRITE_KIND, only);
        let allow_refactor = rewrite
            || refactor::action_allowed(refactor::REFACTOR_KIND, only)
            || refactor::action_allowed(refactor::EXTRACT_KIND, only);
        if !quick_fix && !allow_refactor {
            return Vec::new();
        }
        let Some(path) = self.document_key(&params.text_document.uri) else {
            return Vec::new();
        };
        let Some(document) = self.documents.get(&path) else {
            return Vec::new();
        };
        let lines = Lines::new(&document.source);
        let Some(selection) = lines.byte_range(params.range) else {
            return Vec::new();
        };
        let offset = selection.start;
        let mut actions = Vec::new();
        if rewrite {
            actions.extend(self.fdef_action(&path, &lines, offset));
            if let Some(edit) =
                self.refactor_edit(&path, &lines, offset, refactor::Command::CyclePrivacy, None)
            {
                actions.push(json!({"title":refactor::CYCLE_PRIVACY_TITLE,"kind":refactor::REWRITE_KIND,"edit":edit}));
            }
        }
        if is_clojure_source(Path::new(&path))
            && let Some(editable) = self.rename_document(&path)
            && let Some(session) = self.session_for(&path)
        {
            if quick_fix
                && let Some(snapshot) = document
                    .editor
                    .as_ref()
                    .and_then(|editor| editor.diagnostics.as_ref())
            {
                actions.extend(diagnostics::quick_fix_actions(
                    session,
                    &path,
                    &editable,
                    selection,
                    &snapshot.items,
                    &params.context.diagnostics,
                    self.versioned_edits,
                ));
            }
            if allow_refactor {
                actions.extend(refactor::command_actions(
                    session,
                    &path,
                    &lines,
                    offset,
                    &params.text_document.uri,
                    only,
                ));
            }
        }
        actions
    }

    pub fn refactor(
        &self,
        uri: &str,
        position: Position,
        command: refactor::Command,
        collection: Option<refactor::Collection>,
    ) -> Option<Value> {
        let path = self.document_key(uri)?;
        let lines = Lines::new(&self.documents.get(&path)?.source);
        self.refactor_edit(&path, &lines, lines.offset(position)?, command, collection)
    }

    fn refactor_edit(
        &self,
        path: &str,
        lines: &Lines<'_>,
        offset: usize,
        command: refactor::Command,
        collection: Option<refactor::Collection>,
    ) -> Option<Value> {
        if !is_clojure_source(Path::new(path)) {
            return None;
        }
        let document = self.rename_document(path)?;
        let edits = command.edits(self.session_for(path)?, path, lines, offset, collection)?;
        Some(document.workspace_edit(edits, self.versioned_edits))
    }

    fn fdef_action(&self, path: &str, lines: &Lines<'_>, offset: usize) -> Option<Value> {
        let editor = self.documents.get(path)?.editor.as_ref()?;
        let suggestion = self.session_for(path)?.suggest_fdef(path, offset)?;
        let title = if suggestion.draft {
            "Draft s/fdef (review unknown types)"
        } else {
            "Generate s/fdef"
        };
        let edits = suggestion.edits.into_iter().map(|edit| {
            let position = lines.position(edit.offset)?;
            Some(json!({"range": {"start": position, "end": position}, "newText": edit.new_text}))
        }).collect::<Option<Vec<_>>>()?;
        let document = rename::Document {
            source: lines.source(),
            uri: editor.uri.clone(),
            version: Some(editor.version),
        };
        let edit = document.workspace_edit(edits, self.versioned_edits);
        Some(json!({"title":title,"kind":"refactor.rewrite","edit":edit}))
    }

    fn session_for(&self, path: &str) -> Option<&Session> {
        Some(
            self.documents
                .get(path)?
                .standalone
                .as_deref()
                .unwrap_or(&self.session),
        )
    }

    fn query_offset(&self, params: TextQuery) -> Option<(String, usize)> {
        let path = self.document_key(&params.text_document.uri)?;
        if !is_clojure_source(Path::new(&path)) {
            return None;
        }
        let document = self.documents.get(&path)?;
        let offset = Lines::new(&document.source).offset(params.position)?;
        Some((path, offset))
    }

    fn document_key(&self, uri: &str) -> Option<String> {
        let path = document_path(uri)?;
        if self.documents.contains_key(&path) || is_edn(Path::new(&path)) {
            return Some(path);
        }
        Some(
            indexed_document(&self.documents, &self.source_aliases, Path::new(&path))
                .unwrap_or(path),
        )
    }

    fn check_document(
        &mut self,
        path: &str,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let document = self.documents.get_mut(path).unwrap();
        let lint = self.lint.as_deref();
        let mut contracts_changed = false;
        if is_edn(Path::new(path)) {
            let diagnostic = validate_edn(&document.source).err().map(Diagnostic::from);
            document.publish(
                path,
                diagnostic.as_slice(),
                None,
                self.pull_diagnostics,
                output,
            )?;
            return Ok(false);
        } else if !is_clojure_source(Path::new(path)) {
            if lint.is_some() && lint_cli::language(Path::new(path)).is_some() {
                document.publish(path, &[], lint, self.pull_diagnostics, output)?;
            }
            return Ok(false);
        } else if document.standalone.is_some() {
            document.check_standalone(
                path,
                self.extern_buffers.as_ref(),
                lint,
                self.pull_diagnostics,
                output,
            )?;
            self.semantic_revision += 1;
        } else {
            contracts_changed =
                self.check_with_contract_changes(track_contract_changes, Some(path), output)?;
        }
        self.publish_test_tree(path, output)?;
        Ok(contracts_changed)
    }

    fn publish_test_tree(&mut self, path: &str, output: &mut impl Write) -> io::Result<()> {
        if !self.test_tree {
            return Ok(());
        }
        let Some(document) = self.documents.get_mut(path) else {
            return Ok(());
        };
        let Some(editor) = &mut document.editor else {
            return Ok(());
        };
        let session = document.standalone.as_deref().unwrap_or(&self.session);
        let tree = test_tree::params(session, path, &editor.uri, &document.source);
        if tree != editor.test_tree {
            if let Some(params) = &tree {
                write_message(
                    output,
                    &json!({
                        "jsonrpc":"2.0","method":"clojure/textDocument/testTree","params":params
                    }),
                )?;
            }
            editor.test_tree = tree;
        }
        Ok(())
    }

    fn check(&mut self, output: &mut impl Write) -> io::Result<()> {
        self.check_with_contract_changes(false, None, output)
            .map(|_| ())
    }

    fn check_with_contract_changes(
        &mut self,
        track_contract_changes: bool,
        edited_path: Option<&str>,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let mut sources = Vec::new();
        let mut shared = Vec::new();
        let mut open = BTreeSet::new();
        for (path, doc) in &self.documents {
            if doc.standalone.is_some() || !is_clojure_source(Path::new(path)) {
                continue;
            }
            sources.push(Source {
                path,
                source: &doc.source,
            });
            if let Some(source) = doc.source.shared_source() {
                shared.push(SharedSource { path, source });
            }
            if doc.editor.is_some() {
                open.insert(path.as_str());
            }
        }
        let externs: Vec<_> = self.externs.iter().map(FileSnapshot::as_source).collect();
        let track = track_contract_changes && open.iter().any(|&path| Some(path) != edited_path);
        let (report, contracts_changed) = if sources.len() == shared.len() {
            self.session
                .check_shared_project_documents(&shared, &externs, &open, track)
        } else if track {
            self.session
                .check_project_documents_with_contract_changes(&sources, &externs, &open)
        } else {
            (
                self.session
                    .check_project_documents(&sources, &externs, &open),
                false,
            )
        };
        self.session_ready = true;
        self.semantic_revision += 1;
        for path in open {
            if let Some(syntax) = self.session.take_editor_syntax(path) {
                self.documents[path].source.adopt_checked_syntax(syntax);
            }
        }
        let mut locations =
            ContractLocations::new(&self.session, &self.externs, self.extern_buffers.as_ref());
        for file in report.files {
            if let Some(document) = self.documents.get(&file.path) {
                let rendered = document.render_diagnostics(
                    &file.path,
                    &file.diagnostics,
                    self.lint.as_deref(),
                    |finding| {
                        locations.related(finding, |path| {
                            self.documents
                                .get(path)
                                .map_or_else(|| file_uri(path), |doc| doc.uri(path))
                        })
                    },
                );
                let changed = self
                    .documents
                    .get_mut(&file.path)
                    .unwrap()
                    .update_rendered(rendered, self.pull_diagnostics, output)?;
                if self.pull_diagnostics && changed && edited_path != Some(file.path.as_str()) {
                    self.diagnostic_refresh = true;
                }
            }
        }
        Ok(contracts_changed)
    }
}

fn in_source_roots(path: &Path, roots: &[PathBuf], aliases: &[(PathBuf, PathBuf)]) -> bool {
    roots.is_empty()
        || roots
            .iter()
            .chain(aliases.iter().map(|(physical, _)| physical))
            .any(|root| visible_under(path, root))
}

fn visible_under(path: &Path, root: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|tail| {
        !tail
            .components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    })
}

fn archive_glob(archive: &Path, root: &Path) -> Option<String> {
    let path = archive.strip_prefix(root).ok()?;
    let mut glob = String::new();
    for (index, part) in path.iter().enumerate() {
        if index != 0 {
            glob.push('/');
        }
        for ch in part.to_str()?.chars() {
            if matches!(ch, '[' | ']' | '{' | '}' | '*' | '?') {
                glob.extend(['[', ch, ']']);
            } else {
                glob.push(ch);
            }
        }
    }
    Some(glob)
}

fn indexed_document(
    documents: &BTreeMap<String, Document>,
    aliases: &[(PathBuf, PathBuf)],
    path: &Path,
) -> Option<String> {
    let indexed = |path: &Path| {
        let key = path.to_str()?;
        documents
            .get(key)
            .is_some_and(|document| document.indexed)
            .then(|| key.to_owned())
    };
    let through_alias = |path: &Path| {
        aliases.iter().find_map(|(physical, logical)| {
            let tail = path.strip_prefix(physical).ok()?;
            if tail.as_os_str().is_empty() {
                indexed(logical)
            } else {
                indexed(&logical.join(tail))
            }
        })
    };
    indexed(path).or_else(|| through_alias(path)).or_else(|| {
        let canonical = path.canonicalize().ok()?;
        indexed(&canonical).or_else(|| through_alias(&canonical))
    })
}

impl Document {
    fn syntax(&self, language: Language) -> SyntaxNode {
        if self.editor.is_some() {
            self.source.syntax()
        } else {
            FormatSnapshot::new(&*self.source, language).syntax()
        }
    }

    fn uri(&self, path: &str) -> String {
        self.editor
            .as_ref()
            .map_or_else(|| file_uri(path), |editor| editor.uri.clone())
    }

    fn check_standalone(
        &mut self,
        path: &str,
        buffers: Option<&ExternBuffers>,
        lint: Option<&LintConfig>,
        pull: bool,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let Some(session) = self.standalone.as_deref_mut() else {
            return Ok(());
        };
        let project = session.check_project_documents(
            &[Source {
                path,
                source: &self.source,
            }],
            &[],
            &BTreeSet::from([path]),
        );
        if let Some(syntax) = session.take_editor_syntax(path) {
            self.source.adopt_checked_syntax(syntax);
        }
        let report = &project.files[0];
        let mut locations =
            ContractLocations::new(self.standalone.as_deref().unwrap(), &[], buffers);
        let rendered = self.render_diagnostics(path, &report.diagnostics, lint, |finding| {
            locations.related(finding, |path| self.uri(path))
        });
        self.update_rendered(rendered, pull, output).map(|_| ())
    }

    fn publish(
        &mut self,
        path: &str,
        diagnostics: &[Diagnostic],
        lint: Option<&LintConfig>,
        pull: bool,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let rendered = self.render_diagnostics(path, diagnostics, lint, |_| Vec::new());
        self.update_rendered(rendered, pull, output).map(|_| ())
    }

    fn render_diagnostics(
        &self,
        path: &str,
        diagnostics: &[Diagnostic],
        lint: Option<&LintConfig>,
        mut related: impl FnMut(&Diagnostic) -> Vec<RelatedInformation>,
    ) -> Vec<Value> {
        let Some(editor) = &self.editor else {
            return Vec::new();
        };
        let findings = lint
            .and_then(|config| {
                let language = lint_cli::language(Path::new(path))?;
                let findings = editor.lint_findings.get_or_init(|| {
                    parenox_linter::lint_with_config(&self.source, language, config)
                });
                Some(findings.as_slice())
            })
            .unwrap_or_default();
        if diagnostics.is_empty() && findings.is_empty() {
            return Vec::new();
        }
        let lines = Lines::new(&self.source);
        let mut rendered: Vec<_> = diagnostics
            .iter()
            .filter_map(|diagnostic| {
                Some(diagnostics::render(
                    lines.range(diagnostic.span)?,
                    diagnostic,
                    &diagnostic_message(diagnostic),
                    related(diagnostic),
                ))
            })
            .collect();
        rendered.extend(
            findings
                .iter()
                .filter_map(|finding| lint::render(finding, diagnostics, &lines)),
        );
        rendered
    }

    fn update_rendered(
        &mut self,
        rendered: Vec<Value>,
        pull: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let Some(editor) = &mut self.editor else {
            return Ok(false);
        };
        let prior = editor.diagnostics.as_ref();
        if prior.is_some_and(|snapshot| snapshot.items == rendered) {
            return Ok(false);
        }
        let changed = prior.is_some();
        if !pull {
            publish(
                output,
                json!({"uri":editor.uri,"version":editor.version,"diagnostics":rendered}),
            )?;
        }
        editor.diagnostics = Some(DiagnosticSnapshot::new(rendered, pull));
        Ok(changed)
    }
}

fn diagnostic_message(diagnostic: &Diagnostic) -> Cow<'_, str> {
    if diagnostic.mismatch_path.is_empty()
        && diagnostic.callback_contract.is_none()
        && diagnostic.code != "PNX9010"
        && !(diagnostic.code == "PNX2322" && !diagnostic.notes.is_empty())
        && !diagnostic.contract.as_ref().is_some_and(|origin| {
            diagnostic.code == "PNX2322" && origin.kind == ContractKind::Extern
        })
    {
        return Cow::Borrowed(&diagnostic.message);
    }
    let mut message = diagnostic.message.clone();
    for note in &diagnostic.notes {
        message.push('\n');
        message.push_str(note);
    }
    if let Some(origin) = &diagnostic.contract {
        message.push('\n');
        message.push_str(&contract_note(origin));
    }
    if let Some(origin) = &diagnostic.callback_contract {
        message.push('\n');
        message.push_str(&callback_contract_note(origin));
    }
    Cow::Owned(message)
}

pub(super) fn is_edn(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "edn")
}

fn document_path(uri: &str) -> Option<String> {
    let path = file_path(uri)?;
    Language::for_path(&path)?;
    Some(path.to_string_lossy().into_owned())
}

fn publish(output: &mut impl Write, params: Value) -> io::Result<()> {
    write_message(
        output,
        &json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":params}),
    )
}

fn log_load_issue(output: &mut impl Write, issue: ProjectLoadIssue) -> io::Result<()> {
    let (level, message) = match issue {
        ProjectLoadIssue::Fatal(message) => {
            (1, format!("Could not load Parenox project ({message})"))
        }
        ProjectLoadIssue::Classpath(message) => (
            2,
            format!(
                "Could not resolve Parenox dependency classpath ({message}); using project sources without inferred dependencies"
            ),
        ),
    };
    write_message(
        output,
        &json!({
            "jsonrpc":"2.0",
            "method":"window/logMessage",
            "params":{"type":level,"message":message}
        }),
    )
}
