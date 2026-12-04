mod body_checks;
mod check_batch;
mod data_readers;
mod dependency_cycles;
mod extern_export;
mod function_checks;
mod navigation;
mod reference_checks;
mod spec_proposals;
mod symbols;

pub use navigation::{
    ArchiveDeclarations, ArgumentKeyword, BindingType, CallHierarchyCalls, CallHierarchyItem,
    CallSignature, CallSignatures, Definition, DocumentHover, InspectedReference, LocalCompletion,
    LocalHover, PrivacyDeclaration, SemanticSymbol, SemanticSymbolKind, SourceExport, SourceHover,
    SourceTestKind, SourceTestNode, VarDocumentation, VarInfo, namespace_documentation,
    namespace_exports,
};
pub use spec_proposals::{ContractProposals, SpecContractProposal};
pub use symbols::{SourceSymbol, SourceSymbolKind};

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use serde::Serialize;

use function_checks::{PendingFunction, check_pending};

use crate::checker::{
    BodyInputChanges, CheckedCall, CheckedTestBodies, Declarations, ExternCache, FunctionCheck,
    Globals, InterfaceKey, Model, ProjectCall, RuntimeLoads, SpecCache, SpecFingerprint,
    SpecSource, UnannotatedBodies,
};
use crate::reader::{self, Form, Position, Span};
use crate::source_forms::SourceForms;
use crate::suppressions::{MARKER, Suppressions, apply_project};
use crate::{
    ContractOrigin, Diagnostic, ExternChangeKind, ExternDiff, ExternSnapshot, Report, Stats,
};

const EAGER_EDITOR_SOURCE_LIMIT: usize = 16 * 1024 * 1024;
const MODEL_FORM_PREFETCH_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub path: &'a str,
    pub source: &'a str,
}

/// Source text already owned by the caller and shared with the project session.
pub struct SharedSource<'a> {
    pub path: &'a str,
    pub source: &'a Arc<str>,
}

impl<'a> SharedSource<'a> {
    pub fn as_source(&self) -> Source<'a> {
        Source {
            path: self.path,
            source: self.source,
        }
    }
}

/// An insertion at a UTF-8 byte offset in the current source snapshot.
pub struct SourceEdit {
    pub offset: usize,
    pub new_text: String,
}

/// A candidate contract. Drafts contain commented placeholders, not checked types.
pub struct FdefSuggestion {
    pub draft: bool,
    pub edits: Vec<SourceEdit>,
}

#[derive(Debug, Serialize)]
pub struct ProjectReport {
    pub version: u32,
    pub ok: bool,
    pub complete: bool,
    pub files: Vec<Report>,
    pub stats: Stats,
}

#[derive(Debug)]
pub struct ExternExport {
    pub report: ProjectReport,
    /// Standalone EDN, present only after a successful and complete check.
    pub edn: Option<String>,
}

/// Compares the new extern promises to the old ones with independent spec
/// environments. An invalid snapshot never turns missing declarations into removals.
pub fn compare_externs(before: ExternSnapshot<'_>, after: ExternSnapshot<'_>) -> ExternDiff {
    let mut old = Session::default();
    let mut new = Session::default();
    let before = old.check_snapshot(
        before.sources,
        before.externs,
        &[],
        SnapshotMode::ExternSurface,
    );
    let after = new.check_snapshot(
        after.sources,
        after.externs,
        &[],
        SnapshotMode::ExternSurface,
    );
    let valid = before.ok && before.complete && after.ok && after.complete;
    let changes = if valid {
        new.externs.changes_from(&old.externs)
    } else {
        Vec::new()
    };
    let complete = valid
        && !changes
            .iter()
            .any(|change| change.kind == ExternChangeKind::Unproven);
    let compatible = complete
        && !changes.iter().any(|change| {
            matches!(
                change.kind,
                ExternChangeKind::Removed
                    | ExternChangeKind::Breaking
                    | ExternChangeKind::ValueChanged
            )
        });
    ExternDiff {
        version: 1,
        compatible,
        complete,
        before,
        after,
        changes,
    }
}

#[derive(Default)]
struct FileCache {
    source: Arc<str>,
    // Reference results can identify the parsed source without retaining its text.
    source_revision: Arc<()>,
    source_hash: u64,
    snapshot: u64,
    parsed: bool,
    kind: FileKind,
    reader_table: bool,
    forms: Arc<SourceForms>,
    parse_error: Option<Diagnostic>,
    editor_syntax: Option<reader::EditorSyntax>,
    suppressions: Suppressions,
    declarations: Option<Declarations>,
    known_var_surface: OnceLock<bool>,
    static_macro_surface: OnceLock<bool>,
    static_requirements: OnceLock<bool>,
    root_writes: OnceLock<Box<[(String, String)]>>,
    macro_data_dependencies: OnceLock<Option<(&'static str, Vec<String>)>>,
    outline: Option<Box<[symbols::StoredSymbol]>>,
    declares_namespace: OnceLock<bool>,
    navigation_fallback: Option<Box<NavigationFallback>>,
    recovered_delimiters: OnceLock<Option<navigation::RecoveredDelimiters>>,
    hover_types: TypeQueries<String>,
    checked_calls: TypeQueries<Arc<CheckedCall>>,
    completion_types: TypeQueries<Arc<BTreeMap<String, String>>, (usize, usize, usize)>,
    gap_completions: TypeQueries<Arc<[LocalCompletion<'static>]>, (usize, usize)>,
    spec_fingerprint: Option<Arc<SpecFingerprint>>,
    model: Option<Model>,
    interface: Option<InterfaceKey>,
    checked_source: Arc<str>,
    functions: BTreeMap<String, CheckedFunction>,
    partial_diagnostics: Option<Vec<Diagnostic>>,
    unannotated_bodies: Option<UnannotatedBodies>,
    test_bodies: Option<CheckedTestBodies>,
    references: Option<reference_checks::CheckedReferences>,
}

type TypeQueries<T, K = usize> = OnceLock<Mutex<BTreeMap<K, Option<T>>>>;

struct CheckedFunction {
    ranges: Vec<Span>,
    result: FunctionCheck,
}

struct NavigationFallback {
    forms: Vec<Form>,
    declarations: Declarations,
    checked_prefix: OnceLock<Option<navigation::CheckedPrefix>>,
    recovered_keywords: TypeQueries<Arc<[ArgumentKeyword]>>,
}

impl CheckedFunction {
    fn reusable(&self, previous_source: &str, source: &str, ranges: &[Span]) -> bool {
        // Diagnostics and call-chain notes contain absolute source positions.
        if !self.result.diagnostics.is_empty() && self.ranges != ranges {
            return false;
        }
        self.ranges.len() == ranges.len()
            && self.ranges.iter().zip(ranges).all(|(old, new)| {
                previous_source[old.start.offset..old.end.offset]
                    == source[new.start.offset..new.end.offset]
            })
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum FileKind {
    #[default]
    Source,
    Externs,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotMode<'a> {
    Check {
        paths: Option<&'a BTreeSet<&'a str>>,
        prune_absent_files: bool,
        compact_closed_forms: bool,
    },
    ValidateExterns,
    ExternSurface,
}

impl SnapshotMode<'_> {
    fn compacts(self, path: &str) -> bool {
        matches!(
            self,
            Self::Check {
                compact_closed_forms: true,
                ..
            }
        ) && !self.reports(path)
    }

    fn reports(self, path: &str) -> bool {
        match self {
            Self::Check {
                paths: Some(paths), ..
            } => paths.contains(path),
            _ => true,
        }
    }
}

impl FileCache {
    fn prepare_test_bodies(&mut self, globals: &mut Globals) {
        if self.test_bodies.is_none()
            && let (Some(declarations), Some(model)) = (&self.declarations, &self.model)
            && declarations.has_test_declarations()
        {
            self.test_bodies = Some(CheckedTestBodies::new(
                declarations,
                &self.forms,
                model,
                globals,
                &self.source,
            ));
        }
    }

    fn update_runtime_loads(&mut self, loads: &RuntimeLoads) {
        let Some(declarations) = self.declarations.as_ref().and_then(|declarations| {
            declarations.with_runtime_loads(loads, self.has_static_requirements(), || &self.forms)
        }) else {
            return;
        };
        let fingerprint = declarations.spec_fingerprint(&self.source, &self.forms);
        if self.spec_fingerprint.as_deref() != fingerprint.as_ref() {
            self.spec_fingerprint = fingerprint.map(Arc::new);
        }
        self.static_requirements =
            OnceLock::from(declarations.has_static_requirements(&self.forms));
        self.declarations = Some(declarations);
        self.model = None;
        self.unannotated_bodies = None;
        self.test_bodies = None;
        self.references = None;
        self.known_var_surface.take();
        self.static_macro_surface.take();
        self.root_writes.take();
        self.macro_data_dependencies.take();
        self.outline = None;
        self.declares_namespace.take();
    }

    fn needs_read(&self, source: &str, kind: FileKind) -> bool {
        !self.parsed
            || self.kind != kind
            || (!std::ptr::eq(self.source.as_ref(), source) && self.source.as_ref() != source)
    }

    fn read(&mut self, source: &str, path: &str, kind: FileKind) {
        self.read_with_syntax(source, None, path, kind, false);
    }

    fn read_with_syntax(
        &mut self,
        source: &str,
        shared: Option<&Arc<str>>,
        path: &str,
        kind: FileKind,
        capture_syntax: bool,
    ) {
        if kind != FileKind::Source || self.kind != FileKind::Source {
            self.unannotated_bodies = None;
        }
        if self.parsed {
            self.source_revision = Arc::new(());
        }
        self.source = shared.cloned().unwrap_or_else(|| Arc::from(source));
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        self.source_hash = hasher.finish();
        self.parsed = true;
        self.kind = kind;
        self.model = None;
        self.partial_diagnostics = None;
        self.test_bodies = None;
        self.references = None;
        self.parse_error = None;
        self.editor_syntax = None;
        self.suppressions = Suppressions::default();
        self.declarations = None;
        self.known_var_surface.take();
        self.static_macro_surface.take();
        self.static_requirements.take();
        self.root_writes.take();
        self.macro_data_dependencies.take();
        self.outline = None;
        self.declares_namespace.take();
        self.navigation_fallback = None;
        let conditionals = if kind == FileKind::Source && path.ends_with(".cljc") {
            reader::Conditionals::Select(":clj")
        } else {
            reader::Conditionals::Reject
        };
        let marker = || source.contains(MARKER).then_some(MARKER);
        let (mut read, read_error) = match (kind, capture_syntax) {
            (FileKind::Source, true) => {
                let (read, error, syntax) = reader::read_for_check_recovering_with_syntax(
                    &self.source,
                    conditionals,
                    marker(),
                );
                self.editor_syntax = syntax;
                (read, error)
            }
            (FileKind::Source, false) => {
                reader::read_for_check_recovering(source, conditionals, marker())
            }
            (FileKind::Externs, _) => reader::read_externs_for_check(source),
        };
        self.reader_table =
            kind == FileKind::Source && data_readers::is_reader_table(path, &read.forms);
        let earlier_error = read_error
            .as_ref()
            .filter(|_| kind == FileKind::Source)
            .and_then(|first| {
                Declarations::earlier_reader_error(source, &mut read).filter(|error| error != first)
            });
        let reader_failed = read_error.is_some() && earlier_error.is_none();
        let parsed = match earlier_error.or(read_error) {
            Some(error) => Err(error),
            None if self.reader_table => data_readers::validate(&read).map(|()| None),
            None if kind == FileKind::Source => {
                Declarations::read_source(source, &mut read).map(Some)
            }
            None => match read.namespace_tokens.first() {
                Some(reader::NamespaceToken::Keyword(span)) => Err(reader::ReadError::invalid(
                    *span,
                    "Auto-resolved keywords are invalid in EDN externs",
                )),
                Some(reader::NamespaceToken::Map { marker, .. }) => {
                    Err(reader::ReadError::invalid(
                        *marker,
                        "Auto-resolved maps are invalid in EDN externs",
                    ))
                }
                None => Ok(None),
            },
        };
        match parsed {
            Ok(mut declarations) => {
                self.suppressions =
                    Suppressions::read(source, &read.forms, std::mem::take(&mut read.comments));
                if let Some(declarations) = &mut declarations {
                    declarations.expand_top_level_do(&mut read);
                }
                let fingerprint = declarations
                    .as_ref()
                    .and_then(|declarations| declarations.spec_fingerprint(source, &read.forms));
                if self.spec_fingerprint.as_deref() != fingerprint.as_ref() {
                    self.spec_fingerprint = fingerprint.map(Arc::new);
                }
                self.declarations = declarations;
                self.forms = Arc::new(SourceForms::parsed(read.forms));
                if self.declarations.is_none() {
                    self.unannotated_bodies = None;
                }
            }
            Err(error) => {
                self.unannotated_bodies = None;
                self.forms = Arc::default();
                if kind == FileKind::Source && !self.reader_table {
                    if !reader_failed {
                        // Preserve the valid prefix when namespace validation fails.
                        read.forms
                            .truncate(read.completed_before(error.span.start.offset).len());
                    }
                    if !read.forms.is_empty() {
                        self.navigation_fallback = Some(Box::new(NavigationFallback {
                            declarations: Declarations::read_source_declarations(&read),
                            forms: read.forms,
                            checked_prefix: OnceLock::new(),
                            recovered_keywords: OnceLock::new(),
                        }));
                    }
                }
                self.spec_fingerprint = None;
                self.parse_error = Some(error.into());
            }
        }
    }

    fn prepare_cold_facts(&mut self) {
        self.has_declared_namespace();
        self.has_static_requirements();
        self.root_writes();
        self.dependencies_without_macro_data();
        if self.outline.is_none()
            && let Some(declarations) = &self.declarations
        {
            self.outline = Some(
                declarations
                    .outline(&self.forms)
                    .into_iter()
                    .map(symbols::StoredSymbol::new)
                    .collect(),
            );
        }
    }

    fn compact_forms(&mut self) {
        if self.declarations.is_none() {
            return;
        }
        self.prepare_cold_facts();
        self.forms = Arc::new(SourceForms::compact(&self.forms, self.source.len()));
    }

    fn release_forms(&mut self, path: &str) {
        if self.declarations.is_none() || (!self.forms.is_loaded() && !self.forms.is_packed()) {
            return;
        }
        self.prepare_cold_facts();
        let conditionals = if path.ends_with(".cljc") {
            reader::Conditionals::Select(":clj")
        } else {
            reader::Conditionals::Reject
        };
        let forms = Arc::new(SourceForms::deferred(self.source.clone(), conditionals));
        if let Some(model) = &mut self.model {
            model.set_source_forms(forms.clone());
        }
        self.unannotated_bodies = None;
        self.forms = forms;
    }

    fn navigation_declarations(&self) -> Option<&Declarations> {
        self.declarations.as_ref().or_else(|| {
            self.navigation_fallback
                .as_deref()
                .map(|fallback| &fallback.declarations)
        })
    }

    fn has_declared_namespace(&self) -> bool {
        *self.declares_namespace.get_or_init(|| {
            self.navigation_source()
                .is_some_and(|(declarations, forms)| {
                    navigation::declares_namespace(forms, declarations.namespace())
                })
        })
    }

    fn has_static_requirements(&self) -> bool {
        *self.static_requirements.get_or_init(|| {
            self.navigation_source()
                .is_some_and(|(declarations, forms)| declarations.has_static_requirements(forms))
        })
    }

    fn dependencies_without_macro_data(&self) -> Option<&(&'static str, Vec<String>)> {
        self.macro_data_dependencies
            .get_or_init(|| {
                self.declarations
                    .as_ref()?
                    .dependencies_without_macro_data(&self.forms)
            })
            .as_ref()
    }

    fn root_writes(&self) -> &[(String, String)] {
        self.root_writes.get_or_init(|| {
            let mut writes = Vec::new();
            if let Some(declarations) = &self.declarations {
                declarations.collect_root_writes(&self.forms, |namespace, name| {
                    writes.push((namespace.to_owned(), name.to_owned()))
                });
            }
            writes.into_boxed_slice()
        })
    }

    fn navigation_source(&self) -> Option<(&Declarations, &[Form])> {
        if let Some(declarations) = &self.declarations {
            Some((declarations, &self.forms))
        } else {
            let recovered = self.navigation_fallback.as_deref()?;
            Some((&recovered.declarations, &recovered.forms))
        }
    }

    fn needs_delimiter_recovery(&self, offset: usize) -> bool {
        self.parse_error.is_some()
            && self
                .navigation_fallback
                .as_ref()
                .and_then(|fallback| fallback.forms.last())
                .is_none_or(|form| offset >= form.span.end.offset)
    }

    fn start_span(&self) -> Span {
        self.forms.first().map_or(
            Span {
                start: Position::new(0, 1, 1),
                end: Position::new(0, 1, 1),
            },
            |form| form.span,
        )
    }

    fn public_literals(&self) -> impl Iterator<Item = (&str, Span, Result<String, &'static str>)> {
        self.model
            .as_ref()
            .zip(self.declarations.as_ref())
            .into_iter()
            .flat_map(|(model, declarations)| {
                model.public_literals(declarations, &self.forms, &self.source)
            })
    }
}

fn read_changed_files(
    entries: &mut [(Source<'_>, FileCache)],
    shared: &[SharedSource<'_>],
    count: usize,
    mode: SnapshotMode<'_>,
) -> Vec<bool> {
    let mut parsed = vec![false; entries.len()];
    let mut changed = Vec::new();
    let mut bytes = 0usize;
    for (index, ((source, cache), parsed)) in entries.iter_mut().zip(&mut parsed).enumerate() {
        let kind = if index < count {
            FileKind::Source
        } else {
            FileKind::Externs
        };
        let capture_syntax = index < count
            && matches!(mode, SnapshotMode::Check { paths: Some(paths), .. } if paths.contains(source.path));
        if !capture_syntax {
            cache.editor_syntax = None;
        }
        if cache.needs_read(source.source, kind) {
            *parsed = true;
            bytes = bytes.saturating_add(source.source.len());
            let text = shared.get(index).map(|file| file.source);
            let release = kind == FileKind::Source && mode.compacts(source.path);
            changed.push((*source, text, cache, kind, capture_syntax, release));
        }
    }
    // Keep small batches (especially editor edits) on the caller's thread.
    let workers = if changed.len() >= 8 && bytes >= 128 * 1024 {
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8)
            .min(changed.len())
    } else {
        1
    };
    if workers == 1 {
        for (source, shared, cache, kind, capture_syntax, release) in changed {
            cache.read_with_syntax(source.source, shared, source.path, kind, capture_syntax);
            if release {
                cache.compact_forms();
            }
        }
    } else {
        // Start larger files first. Each job owns a disjoint mutable cache;
        // project resolution still consumes the original file order.
        changed.sort_unstable_by_key(|(source, _, _, _, _, _)| source.source.len());
        let work = Mutex::new(changed);
        let read = || loop {
            let job = work.lock().unwrap().pop();
            let Some((source, shared, cache, kind, capture_syntax, release)) = job else {
                break;
            };
            cache.read_with_syntax(source.source, shared, source.path, kind, capture_syntax);
            if release {
                cache.compact_forms();
            }
        };
        thread::scope(|scope| {
            for _ in 1..workers {
                // If a worker cannot start, the remaining workers take its jobs.
                if thread::Builder::new().spawn_scoped(scope, read).is_err() {
                    break;
                }
            }
            read();
        });
    }
    parsed
}

/// Decode a window of closed files ahead of dependency-ordered model construction.
fn prefetch_model_forms(entries: &[(Source<'_>, FileCache)], order: &[usize]) -> usize {
    let mut packed = Vec::new();
    let mut source_bytes: usize = 0;
    let mut covered = 0;
    for &index in order {
        let (_, file) = &entries[index];
        if file.forms.is_packed() && !file.forms.is_loaded() {
            let next_bytes = source_bytes.saturating_add(file.source.len());
            if !packed.is_empty() && next_bytes > MODEL_FORM_PREFETCH_BYTES {
                break;
            }
            source_bytes = next_bytes;
            packed.push(file.forms.as_ref());
        }
        covered += 1;
    }
    let workers = check_batch::worker_count(packed.len().div_ceil(4));
    if workers > 1 {
        check_batch::run(packed, workers, || {
            |forms: &SourceForms| {
                forms.slice();
            }
        });
    }
    covered
}

/// In-memory source snapshots. No checked project code is executed.
#[derive(Default)]
pub struct Session {
    check_unannotated: bool,
    java: Arc<crate::java::JavaAnalysis>,
    project_suppressions: BTreeMap<String, crate::ProjectSuppression>,
    files: BTreeMap<String, FileCache>,
    specs: SpecCache,
    externs: ExternCache,
    query_globals: Option<Arc<Globals>>,
    navigation_namespaces: OnceLock<BTreeMap<Box<str>, Option<Box<str>>>>,
    snapshot: u64,
}

impl Session {
    /// Refresh the ordered local JVM classpath and invalidate cached checks when
    /// an archive changes. Returns whether the classpath changed. The lazy
    /// bytecode index also uses the local JDK.
    /// Changes inside directory entries are not tracked.
    pub fn set_java_classpath(&mut self, paths: Vec<PathBuf>) -> bool {
        self.update_java_classpath(paths, false)
    }

    /// Refresh the JVM classpath after a possible rebuild. Directory entries
    /// invalidate cached bytecode and checks without scanning their contents.
    /// Returns whether caches were invalidated; source parses remain reusable.
    pub fn refresh_java_classpath(&mut self, paths: Vec<PathBuf>) -> bool {
        self.update_java_classpath(paths, true)
    }

    fn update_java_classpath(&mut self, paths: Vec<PathBuf>, refresh_directories: bool) -> bool {
        let Some(java) = self.java.refreshed(paths, refresh_directories) else {
            return false;
        };
        self.java = Arc::new(java);
        self.query_globals = None;
        for cache in self.files.values_mut() {
            cache.model = None;
            cache.interface = None;
        }
        true
    }

    /// Replace report filters without invalidating cached analysis.
    pub fn set_project_suppressions(&mut self, rules: BTreeMap<String, crate::ProjectSuppression>) {
        self.project_suppressions = rules;
    }

    /// Check recognized bodies without a signature using unknown parameter types.
    pub fn with_unannotated_bodies(mut self, enabled: bool) -> Self {
        if self.check_unannotated && !enabled {
            for cache in self.files.values_mut() {
                cache.unannotated_bodies = None;
            }
        }
        self.check_unannotated = enabled;
        self
    }

    /// Suggest an s/fdef at a top-level function in the current Clojure/JVM snapshot.
    pub fn suggest_fdef(&self, path: &str, offset: usize) -> Option<FdefSuggestion> {
        // In .cljc the selected reader branch need not be a top-level source form.
        if !path.ends_with(".clj") {
            return None;
        }
        let file = self.files.get(path).filter(|file| {
            file.snapshot == self.snapshot && file.source.is_char_boundary(offset)
        })?;
        file.declarations
            .as_ref()?
            .suggest_fdef(&file.forms, &file.source, offset)
    }

    /// Discard cached data for a path. The next check uses the supplied source.
    pub fn forget_file(&mut self, path: &str) {
        self.navigation_namespaces.take();
        self.files.remove(path);
    }

    pub fn check(&mut self, path: &str, source: &str) -> Report {
        let mut project = self.check_project(&[Source { path, source }], None);
        let mut report = project.files.remove(0);
        report.stats.elapsed_us = project.stats.elapsed_us;
        report
    }

    /// A complete project snapshot plus one optional EDN extern file.
    /// Removed sources are absent from the new environment; cached declarations never leak in.
    pub fn check_project(
        &mut self,
        sources: &[Source<'_>],
        externs: Option<Source<'_>>,
    ) -> ProjectReport {
        self.check_project_with_externs(sources, externs.as_slice())
    }

    /// Checks a complete snapshot with any number of separate EDN extern files.
    /// A qualified name declared in multiple extern files is not published.
    pub fn check_project_with_externs(
        &mut self,
        sources: &[Source<'_>],
        externs: &[Source<'_>],
    ) -> ProjectReport {
        self.check_snapshot(
            sources,
            externs,
            &[],
            SnapshotMode::Check {
                paths: None,
                prune_absent_files: true,
                compact_closed_forms: false,
            },
        )
    }

    /// Check a complete project whose callers already own shared source buffers.
    pub fn check_shared_project_with_externs(
        &mut self,
        sources: &[SharedSource<'_>],
        externs: &[Source<'_>],
    ) -> ProjectReport {
        let borrowed: Vec<_> = sources.iter().map(SharedSource::as_source).collect();
        self.check_snapshot_with_text(
            &borrowed,
            sources,
            externs,
            &[],
            SnapshotMode::Check {
                paths: None,
                prune_absent_files: true,
                compact_closed_forms: false,
            },
        )
    }

    /// Loads the complete snapshot for resolution and checks bodies for the selected paths.
    /// The report's status and diagnostics describe the selected files.
    pub fn check_project_documents(
        &mut self,
        sources: &[Source<'_>],
        externs: &[Source<'_>],
        paths: &BTreeSet<&str>,
    ) -> ProjectReport {
        self.check_snapshot(
            sources,
            externs,
            &[],
            SnapshotMode::Check {
                paths: Some(paths),
                prune_absent_files: true,
                compact_closed_forms: false,
            },
        )
    }

    /// Check the selected documents using the caller's shared source buffers.
    pub fn check_shared_project_documents(
        &mut self,
        sources: &[SharedSource<'_>],
        externs: &[Source<'_>],
        paths: &BTreeSet<&str>,
        track_contract_changes: bool,
    ) -> (ProjectReport, bool) {
        let borrowed: Vec<_> = sources.iter().map(SharedSource::as_source).collect();
        let compact_closed_forms =
            sources.iter().map(|file| file.source.len()).sum::<usize>() > EAGER_EDITOR_SOURCE_LIMIT;
        let check = |session: &mut Self| {
            session.check_snapshot_with_text(
                &borrowed,
                sources,
                externs,
                &[],
                SnapshotMode::Check {
                    paths: Some(paths),
                    prune_absent_files: true,
                    compact_closed_forms,
                },
            )
        };
        if track_contract_changes {
            self.track_document_contracts(paths, check)
        } else {
            (check(self), false)
        }
    }

    /// Move a freshly read, editor-compatible tree out of a selected source.
    /// Only document checks collect these, and a reused analysis read may not
    /// have a tree to hand off.
    pub fn take_editor_syntax(&mut self, path: &str) -> Option<reader::EditorSyntax> {
        self.files
            .get_mut(path)
            .filter(|file| file.snapshot == self.snapshot)?
            .editor_syntax
            .take()
    }

    /// Check open documents and report changes to source calling types or their availability.
    pub fn check_project_documents_with_contract_changes(
        &mut self,
        sources: &[Source<'_>],
        externs: &[Source<'_>],
        paths: &BTreeSet<&str>,
    ) -> (ProjectReport, bool) {
        self.track_document_contracts(paths, |session| {
            session.check_project_documents(sources, externs, paths)
        })
    }

    fn track_document_contracts(
        &mut self,
        paths: &BTreeSet<&str>,
        check: impl FnOnce(&mut Self) -> ProjectReport,
    ) -> (ProjectReport, bool) {
        let previous_aliases: BTreeMap<_, _> = paths
            .iter()
            .filter_map(|&path| {
                let aliases = self.document_runtime_aliases(path);
                (!aliases.is_empty()).then_some((path, aliases))
            })
            .collect();
        let previous = self.query_globals.clone();
        let report = check(self);
        let changed = previous
            .as_ref()
            .zip(self.query_globals.as_ref())
            .is_some_and(|(previous, current)| {
                !current.same_source_function_contracts(previous)
                    || paths.iter().any(|&path| {
                        let aliases = self.document_runtime_aliases(path);
                        previous_aliases
                            .get(path)
                            .map_or_else(|| !aliases.is_empty(), |old| old != &aliases)
                    })
            });
        (report, changed)
    }

    fn document_runtime_aliases(&self, path: &str) -> BTreeSet<String> {
        let Some(cache) = self
            .files
            .get(path)
            .filter(|cache| cache.snapshot == self.snapshot)
        else {
            return BTreeSet::new();
        };
        if let Some(declarations) = &cache.declarations {
            return declarations.proven_alias_libraries().clone();
        }
        cache
            .navigation_fallback
            .as_ref()
            .zip(self.query_globals.as_ref())
            .map_or_else(BTreeSet::new, |(fallback, globals)| {
                fallback
                    .declarations
                    .runtime_alias_evidence(&globals.runtime_loads, cache.has_static_requirements())
            })
    }

    /// The declaration key for an active extern function in the latest snapshot.
    pub fn extern_declaration_span(&self, origin: &ContractOrigin) -> Option<Span> {
        self.externs.declaration_span(origin)
    }

    /// Checks library source without trusting the supplied extern promises and
    /// verifies each promise against a checked public source declaration.
    /// Validation succeeds only when the resulting report is both ok and complete.
    pub fn validate_externs(
        &mut self,
        sources: &[Source<'_>],
        externs: &[Source<'_>],
    ) -> ProjectReport {
        self.validate_externs_with_dependencies(sources, externs, &[])
    }

    /// Validates the selected externs while trusting separate dependency externs.
    /// If a qualified name occurs in both groups, neither declaration is used.
    pub fn validate_externs_with_dependencies(
        &mut self,
        sources: &[Source<'_>],
        externs: &[Source<'_>],
        dependencies: &[Source<'_>],
    ) -> ProjectReport {
        self.check_snapshot(
            sources,
            externs,
            dependencies,
            SnapshotMode::ValidateExterns,
        )
    }

    fn check_snapshot(
        &mut self,
        sources: &[Source<'_>],
        externs: &[Source<'_>],
        dependencies: &[Source<'_>],
        mode: SnapshotMode<'_>,
    ) -> ProjectReport {
        self.check_snapshot_with_text(sources, &[], externs, dependencies, mode)
    }

    fn check_snapshot_with_text(
        &mut self,
        sources: &[Source<'_>],
        shared: &[SharedSource<'_>],
        externs: &[Source<'_>],
        dependencies: &[Source<'_>],
        mode: SnapshotMode<'_>,
    ) -> ProjectReport {
        let started = Instant::now();
        let previous = self
            .query_globals
            .take()
            .filter(|_| matches!(mode, SnapshotMode::Check { .. }));
        self.snapshot += 1;
        self.navigation_namespaces.take();
        let count = sources.len();
        let checked_end = count + externs.len();
        let mut entries: Vec<_> = sources
            .iter()
            .chain(externs)
            .chain(dependencies)
            .copied()
            .map(|source| (source, self.files.remove(source.path).unwrap_or_default()))
            .collect();
        if matches!(
            mode,
            SnapshotMode::Check {
                prune_absent_files: true,
                ..
            }
        ) {
            // The remaining entries are absent from the new project snapshot.
            self.files.clear();
        }
        let parsed = read_changed_files(&mut entries, shared, count, mode);
        let mut reports = Vec::with_capacity(entries.len());
        let mut paths = BTreeSet::new();
        for (index, ((source, cache), parsed)) in entries.iter_mut().zip(parsed).enumerate() {
            // Type queries can depend on externs or other edited files.
            cache.hover_types.take();
            cache.checked_calls.take();
            cache.completion_types.take();
            cache.gap_completions.take();
            cache.recovered_delimiters.take();
            if let Some(fallback) = &mut cache.navigation_fallback {
                fallback.checked_prefix.take();
                fallback.recovered_keywords.take();
            }
            let mut diagnostics: Vec<_> = cache.parse_error.iter().cloned().collect();
            let unique = paths.insert(source.path);
            cache.snapshot = if unique && index < count {
                self.snapshot
            } else {
                0
            };
            if !unique {
                diagnostics.push(Diagnostic::new(
                    "PNX2790",
                    cache.start_span(),
                    "Duplicate source path",
                ));
            }
            reports.push(Report {
                version: 1,
                path: source.path.into(),
                source_hash: format!("{:016x}", cache.source_hash),
                ok: false,
                complete: false,
                diagnostics,
                suppressed: Vec::new(),
                stats: Stats {
                    parsed_files: usize::from(parsed),
                    reused_parses: usize::from(!parsed),
                    ..Stats::default()
                },
            });
        }
        data_readers::check_conflicts(entries[..count].iter().zip(&mut reports).filter_map(
            |((source, cache), report)| {
                (cache.reader_table
                    && cache.parse_error.is_none()
                    && cache.snapshot == self.snapshot)
                    .then(|| (source.path, cache.forms.slice(), &mut report.diagnostics))
            },
        ));
        let mut namespaces = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        for (index, (_, cache)) in entries[..count].iter().enumerate() {
            if let Some(declarations) = &cache.declarations
                && namespaces
                    .insert(declarations.namespace().to_owned(), index)
                    .is_some()
            {
                ambiguous.insert(declarations.namespace().to_owned());
                reports[index].diagnostics.push(Diagnostic::new(
                    "PNX2790",
                    cache.start_span(),
                    format!("Duplicate namespace {}", declarations.namespace()),
                ));
            }
        }
        let mut pending = vec![0; count];
        let mut consumers = vec![Vec::new(); count];
        for (index, (_, cache)) in entries[..count].iter().enumerate() {
            if let Some(declarations) = &cache.declarations {
                for dependency in &declarations.dependencies {
                    if let Some(&owner) = namespaces.get(dependency) {
                        pending[index] += 1;
                        consumers[owner].push(index);
                    }
                }
            }
        }
        let mut built = vec![false; count];
        let mut order = Vec::with_capacity(count);
        dependency_cycles::schedule(&consumers, &mut pending, &mut built, &mut order);
        if order.len() != count && !namespaces.contains_key("clojure.core") {
            // The broad reference list can include names written as macro data.
            // Only revisit blocked edges; leave the normal schedule alone.
            let mut inert_edges = Vec::new();
            for (consumer, (_, cache)) in entries[..count].iter().enumerate() {
                if built[consumer] {
                    continue;
                }
                if let Some(declarations) = &cache.declarations
                    && let Some((macro_name, live)) = cache.dependencies_without_macro_data()
                {
                    for dependency in &declarations.dependencies {
                        if let Some(&owner) = namespaces.get(dependency)
                            && !built[owner]
                            && live.binary_search(dependency).is_err()
                        {
                            inert_edges.push((owner, consumer, *macro_name));
                        }
                    }
                }
            }
            if !inert_edges.is_empty() {
                let mut rebound = BTreeSet::new();
                for (_, cache) in &entries[..count] {
                    for (namespace, name) in cache.root_writes() {
                        if namespace == "clojure.core"
                            && let Some(name) = ["case", "comment", "defn"]
                                .into_iter()
                                .find(|macro_name| *macro_name == name)
                        {
                            rebound.insert(name);
                        }
                    }
                }
                inert_edges
                    .retain(|&(_, _, name)| !rebound.contains("defn") && !rebound.contains(name));
                if !inert_edges.is_empty() {
                    for (owner, consumer, _) in inert_edges {
                        consumers[owner].retain(|&index| index != consumer);
                        pending[consumer] -= 1;
                    }
                    dependency_cycles::schedule(&consumers, &mut pending, &mut built, &mut order);
                }
            }
        }
        if order.len() != count {
            let blocked = dependency_cycles::classify(&consumers, &built);
            for index in (0..count).filter(|&index| !built[index]) {
                let cycle = blocked.cycle[index];
                let message = if cycle.is_some() {
                    "Namespace dependency cycle; this file could not be checked"
                } else {
                    "This namespace depends on a cycle and could not be checked"
                };
                let cache = &entries[index].1;
                let declarations = cache.declarations.as_ref();
                let mut diagnostic = Diagnostic::new(
                    "PNX9005",
                    declarations
                        .and_then(|declarations| declarations.namespace_selection(&cache.forms))
                        .unwrap_or_else(|| cache.start_span()),
                    message,
                );
                let is_blocker = |owner: usize| {
                    owner != index
                        && !built[owner]
                        && (cycle.is_none() || cycle == blocked.cycle[owner])
                };
                let site = declarations.and_then(|declarations| {
                    declarations
                        .dependency_require_sites()
                        .filter(|(namespace, _)| {
                            namespaces
                                .get(*namespace)
                                .is_some_and(|&owner| is_blocker(owner))
                        })
                        .min_by_key(|(_, span)| span.start.offset)
                });
                let dependency = if let Some((namespace, span)) = site {
                    diagnostic.span = span;
                    Some(namespace)
                } else {
                    blocked.dependencies[index]
                        .iter()
                        .copied()
                        .filter(|&owner| cycle.is_none() || cycle == blocked.cycle[owner])
                        .filter_map(|owner| {
                            Some(entries[owner].1.declarations.as_ref()?.namespace())
                        })
                        .min()
                };
                if let Some(namespace) = dependency {
                    diagnostic.notes.push(if cycle.is_some() {
                        format!("Dependency {namespace} is in the same cycle.")
                    } else {
                        format!("Dependency {namespace} could not be checked.")
                    });
                    if site.is_none() {
                        diagnostic
                            .notes
                            .push("No explicit load site was recorded for this dependency.".into());
                    }
                }
                reports[index].diagnostics.push(diagnostic);
            }
        }
        let uses_runtime_aliases = entries[..count]
            .iter()
            .filter_map(|(_, cache)| cache.navigation_declarations())
            .any(Declarations::has_runtime_aliases);
        let runtime_loads = if uses_runtime_aliases {
            RuntimeLoads::from_sources(entries[..count].iter().enumerate().map(
                |(index, (source, cache))| {
                    let checked = built[index]
                        && cache.snapshot == self.snapshot
                        && cache.declarations.as_ref().is_some_and(|declarations| {
                            !ambiguous.contains(declarations.namespace())
                        });
                    (
                        source.path,
                        cache
                            .navigation_declarations()
                            .map(|declarations| (declarations, cache.has_static_requirements())),
                        checked,
                    )
                },
            ))
        } else {
            RuntimeLoads::default()
        };
        if uses_runtime_aliases {
            for (_, cache) in &mut entries[..count] {
                cache.update_runtime_loads(&runtime_loads);
            }
        }
        let mut globals = Globals::default();
        globals.java = Some(self.java.clone());
        for namespace in namespaces.keys() {
            globals.register_namespace(namespace);
        }
        if !namespaces.contains_key("clojure.core") {
            for (_, cache) in &entries[..count] {
                for (namespace, name) in cache.root_writes() {
                    globals.register_root_write(namespace, name);
                }
            }
        }
        self.specs.update(
            order
                .iter()
                .filter_map(|&index| {
                    let (source, cache) = &entries[index];
                    Some(SpecSource {
                        path: source.path,
                        source: source.source,
                        declarations: cache.declarations.as_ref()?,
                        fingerprint: cache.spec_fingerprint.as_ref()?,
                    })
                })
                .collect(),
            namespaces.contains_key("clojure.set"),
            namespaces.contains_key("clojure.core"),
            |namespace, local| {
                let Some(&index) = namespaces.get(namespace) else {
                    return ProjectCall::Unknown;
                };
                let cache = &entries[index].1;
                if !built[index]
                    || ambiguous.contains(namespace)
                    || cache.snapshot != self.snapshot
                    || cache.parse_error.is_some()
                    || globals.has_root_write(namespace, local)
                {
                    return ProjectCall::Unknown;
                }
                cache
                    .declarations
                    .as_ref()
                    .map_or(ProjectCall::Unknown, |declarations| {
                        let call = declarations.project_call(&cache.forms, local, 1);
                        if matches!(
                            call,
                            ProjectCall::Function {
                                expected_arity: Some(_),
                                ..
                            }
                        ) && !declarations.has_stable_arity_surface(&cache.forms)
                        {
                            ProjectCall::Unknown
                        } else {
                            call
                        }
                    })
            },
        );
        globals.load_specs(&self.specs, runtime_loads);
        for (source, cache) in &mut entries[count..] {
            if cache.parse_error.is_none()
                && cache
                    .model
                    .as_mut()
                    .is_none_or(|model| !model.refresh_external_inputs(&globals))
            {
                cache.model = Some(Model::externs(
                    &cache.forms,
                    source.path,
                    &cache.source,
                    &globals,
                ));
            }
        }
        self.externs.update(
            entries[count..]
                .iter()
                .filter_map(|(_, cache)| cache.model.as_ref()?.extern_file()),
        );
        let trusted_paths = (mode == SnapshotMode::ValidateExterns && !dependencies.is_empty())
            .then(|| {
                let mut paths: BTreeSet<_> = dependencies.iter().map(|file| file.path).collect();
                // A path being validated cannot also provide trusted declarations.
                for file in externs {
                    paths.remove(file.path);
                }
                paths
            });
        if matches!(mode, SnapshotMode::Check { .. }) {
            self.externs.publish_specs(&mut globals, None);
            self.externs.publish(&mut globals);
        } else if let Some(paths) = &trusted_paths {
            self.externs.publish_specs(&mut globals, Some(paths));
            self.externs.publish_dependencies(paths, &mut globals);
        }
        if mode != SnapshotMode::ExternSurface {
            let prefetch = matches!(
                mode,
                SnapshotMode::Check {
                    compact_closed_forms: true,
                    ..
                }
            );
            let mut prefetched_until = 0;
            for (position, &index) in order.iter().enumerate() {
                if prefetch && position == prefetched_until {
                    prefetched_until += prefetch_model_forms(&entries, &order[position..]);
                }
                let (source, cache) = &mut entries[index];
                if let Some(declarations) = &cache.declarations {
                    if cache
                        .model
                        .as_mut()
                        .is_none_or(|model| !model.refresh_external_inputs(&globals))
                    {
                        cache.test_bodies = None;
                        cache.references = None;
                        let model = Model::build(
                            declarations,
                            &cache.forms,
                            &cache.source,
                            source.path,
                            &globals,
                        );
                        if cache
                            .unannotated_bodies
                            .as_mut()
                            .is_some_and(|bodies| !bodies.retain_after_edit(&model, &cache.source))
                        {
                            cache.unannotated_bodies = None;
                        }
                        cache.model = Some(model);
                    }
                    cache
                        .model
                        .as_ref()
                        .unwrap()
                        .publish(&mut globals, !ambiguous.contains(declarations.namespace()));
                    if mode.compacts(source.path) {
                        cache.release_forms(source.path);
                    }
                }
            }
        }
        let source_literals =
            if mode == SnapshotMode::ValidateExterns && self.externs.has_literals() {
                entries[..count]
                    .iter()
                    .zip(&built)
                    .filter(|(_, built)| **built)
                    .flat_map(|((source, cache), _)| {
                        cache
                            .public_literals()
                            .map(move |(name, _, value)| (name.to_owned(), (source.path, value)))
                    })
                    .collect()
            } else {
                BTreeMap::new()
            };
        if self.check_unannotated
            || entries
                .iter()
                .map(|(_, cache)| cache)
                .chain(self.files.values())
                .any(|cache| cache.test_bodies.is_some() || cache.references.is_some())
        {
            let changes = previous
                .as_deref()
                .map_or_else(BodyInputChanges::all, |before| {
                    globals.body_input_changes(before)
                });
            if !changes.is_empty() {
                // Results from unreported or temporarily absent files may be
                // used by a later check, after the input change is no longer new.
                for cache in self
                    .files
                    .values_mut()
                    .chain(entries.iter_mut().map(|(_, cache)| cache))
                {
                    if cache
                        .references
                        .as_ref()
                        .is_some_and(|references| changes.invalidates(&references.source_reads))
                    {
                        cache.references = None;
                    }
                    if let Some(bodies) = &mut cache.unannotated_bodies {
                        bodies.invalidate(&changes);
                    }
                    if cache
                        .test_bodies
                        .as_ref()
                        .is_some_and(|tests| tests.invalidated_by(&changes))
                    {
                        cache.test_bodies = None;
                    }
                }
            }
        }
        let cache_reference_results = previous.is_some();
        drop(previous);
        let check_sources = matches!(mode, SnapshotMode::Check { .. });
        let standard_test = globals.standard_test_macros();
        let standard_assertions = check_sources
            && standard_test
            && !namespaces.contains_key("clojure.core")
            && globals.standard_test_assertion_helpers()
            && !entries[..count].iter().any(|(_, cache)| {
                cache
                    .declarations
                    .as_ref()
                    .is_some_and(|item| item.refers_to_assert_expr)
            });
        let top_level_calls = if check_sources {
            reference_checks::ReferenceInputs {
                namespaces: &namespaces,
                ambiguous: &ambiguous,
                built: &built,
                globals: &globals,
                snapshot: self.snapshot,
                standard_test,
                cache_results: cache_reference_results,
            }
            .check_files(&mut entries[..count], mode, &mut reports[..count])
        } else {
            BTreeMap::new()
        };
        let mut prepared_bodies =
            if check_sources && (self.check_unannotated || standard_assertions) {
                body_checks::check_files(
                    &mut entries[..count],
                    &built,
                    mode,
                    &globals,
                    self.check_unannotated,
                    standard_assertions,
                )
            } else {
                BTreeMap::new()
            };
        let core_in_extern_surface =
            mode == SnapshotMode::ExternSurface && namespaces.contains_key("clojure.core");
        let mut totals = Stats::default();
        let mut report_ordinals = BTreeMap::<&str, usize>::new();
        for (index, (source, mut cache)) in entries.into_iter().enumerate() {
            let file_started = Instant::now();
            let report = &mut reports[index];
            totals.parsed_files += report.stats.parsed_files;
            totals.reused_parses += report.stats.reused_parses;
            if !mode.reports(source.path) {
                if mode.compacts(source.path) {
                    cache.release_forms(source.path);
                }
                self.files.insert(source.path.into(), cache);
                continue;
            }
            let (prepared_methods, prechecked_bodies, precheck_us) = prepared_bodies
                .remove(&index)
                .map_or((None, None, 0), |prepared| {
                    let (methods, rechecked) = prepared
                        .unannotated
                        .map_or((None, None), |(methods, rechecked)| {
                            (Some(methods), Some(rechecked))
                        });
                    (methods, rechecked, prepared.elapsed_us)
                });
            let tests = if standard_assertions && index < count {
                cache.prepare_test_bodies(&mut globals);
                if let Some(tests) = &cache.test_bodies {
                    tests.append_diagnostics(&mut report.diagnostics);
                }
                cache.test_bodies.as_ref()
            } else {
                None
            };
            let specs_only = mode == SnapshotMode::ExternSurface && index < count;
            if specs_only {
                if let Some(declarations) = &cache.declarations {
                    report
                        .diagnostics
                        .extend_from_slice(declarations.diagnostics());
                    if core_in_extern_surface {
                        report
                            .diagnostics
                            .extend(declarations.reflection_flag_gaps());
                    }
                }
                if let Some(diagnostics) = self.specs.diagnostics.get(source.path) {
                    report.diagnostics.extend_from_slice(diagnostics);
                }
            } else if (index >= count || built[index])
                && let Some(model) = &cache.model
            {
                if let Some(diagnostics) = self.specs.diagnostics.get(source.path) {
                    report.diagnostics.extend(diagnostics.iter().cloned());
                }
                let calls = top_level_calls.get(&index);
                let methods = prepared_methods.or_else(|| {
                    if check_sources && index < count {
                        cache.declarations.as_ref().map(|declarations| {
                            model.check_method_bodies(declarations, source.source, &globals)
                        })
                    } else {
                        None
                    }
                });
                let unannotated = if self.check_unannotated
                    && let Some(methods) = &methods
                    && let Some(declarations) = &cache.declarations
                {
                    let rechecked = prechecked_bodies.unwrap_or_else(|| {
                        UnannotatedBodies::refresh_cached(
                            &mut cache.unannotated_bodies,
                            declarations,
                            &cache.forms,
                            model,
                            &mut globals,
                            &cache.source,
                            &methods.offsets,
                        )
                    });
                    Some((cache.unannotated_bodies.as_ref().unwrap(), rechecked))
                } else {
                    None
                };
                let declaration_start = report.diagnostics.len();
                report
                    .diagnostics
                    .extend(model.diagnostics.iter().filter_map(|diagnostic| {
                        let offset = diagnostic.span.start.offset;
                        if matches!(diagnostic.code.as_str(), "PNX9001" | "PNX9002")
                            && unannotated.is_some_and(|(checked, _)| checked.covers(offset))
                        {
                            return None;
                        }
                        if diagnostic.code == "PNX9001" {
                            if tests.is_some_and(|tests| tests.covers(offset)) {
                                return None;
                            }
                            if calls.is_some_and(|calls| calls.contains_key(&offset)) {
                                return None;
                            }
                            if methods
                                .as_ref()
                                .is_some_and(|methods| methods.offsets.contains(&offset))
                            {
                                let mut diagnostic = diagnostic.clone();
                                diagnostic.message =
                                    "Dispatch analysis for defmethod is unavailable".into();
                                return Some(diagnostic);
                            }
                        }
                        Some(diagnostic.clone())
                    }));
                if let Some(calls) = calls {
                    report.diagnostics.extend(calls.values().flatten().cloned());
                }
                let has_declaration_findings = report.diagnostics.len() != declaration_start;
                if index >= count {
                    report
                        .diagnostics
                        .extend_from_slice(self.externs.diagnostics(source.path));
                    if mode == SnapshotMode::ValidateExterns
                        && index < checked_end
                        && let Some(file) = model.extern_file()
                    {
                        report.diagnostics.extend(self.externs.validate_file(
                            file,
                            &globals,
                            &source_literals,
                        ));
                    }
                }
                let interface = model.interface_key(&globals, has_declaration_findings);
                let changes = cache
                    .interface
                    .as_ref()
                    .map(|previous| interface.changes(previous));
                let same_specs = cache
                    .interface
                    .as_ref()
                    .is_some_and(|previous| interface.same_specs(previous));
                let unchanged = Arc::ptr_eq(&cache.checked_source, &cache.source)
                    && changes
                        .as_ref()
                        .is_some_and(|changes| changes.is_unchanged())
                    && (same_specs
                        || cache
                            .functions
                            .values()
                            .all(|cached| cached.result.matches_specs(&globals)));
                if !unchanged {
                    cache.partial_diagnostics = None;
                }
                if matches!(mode, SnapshotMode::Check { .. })
                    && index < count
                    && let Some(declarations) = &cache.declarations
                    && unannotated.is_none()
                {
                    report.diagnostics.extend(
                        cache
                            .partial_diagnostics
                            .get_or_insert_with(|| {
                                declarations.check_untyped_calls(
                                    &cache.forms,
                                    model,
                                    &globals,
                                    source.source,
                                )
                            })
                            .iter()
                            .cloned(),
                    );
                }
                if unchanged {
                    report.stats.reused_functions = cache.functions.len();
                } else {
                    let mut pending = Vec::new();
                    for function in model.functions.values().filter(|f| !f.inferred()) {
                        let ranges = model.function_ranges(function);
                        if let Some(cached) =
                            cache.functions.get_mut(&function.name).filter(|cached| {
                                cached.reusable(&cache.checked_source, source.source, &ranges)
                                    && (same_specs || cached.result.matches_specs(&globals))
                                    && changes.as_ref().is_some_and(|changes| {
                                        changes.allows_reuse(model, function, &cached.result)
                                    })
                            })
                        {
                            report.stats.reused_functions += 1;
                            cached.ranges = ranges;
                        } else {
                            pending.push(PendingFunction { function, ranges });
                        }
                    }
                    report.stats.checked_functions += pending.len();
                    cache.functions.extend(check_pending(
                        pending,
                        model,
                        &globals,
                        source.source,
                        has_declaration_findings,
                    ));
                    let active = report.stats.checked_functions + report.stats.reused_functions;
                    if cache.functions.len() != active {
                        cache.functions.retain(|name, _| {
                            model
                                .functions
                                .get(name)
                                .is_some_and(|function| !function.inferred())
                        });
                    }
                    cache.checked_source = cache.source.clone();
                }
                // Read in function order regardless of worker completion order.
                report.diagnostics.extend(
                    cache
                        .functions
                        .values()
                        .flat_map(|function| function.result.diagnostics.iter().cloned()),
                );
                model.diagnose_unchecked_helpers(
                    cache.functions.values().flat_map(|function| {
                        function.result.checked_helpers.iter().map(String::as_str)
                    }),
                    &mut report.diagnostics,
                );
                if let Some(methods) = methods {
                    report.stats.checked_functions += methods.offsets.len();
                    report.diagnostics.extend(methods.diagnostics);
                }
                if let Some((checked, rechecked)) = unannotated {
                    let count = checked.len();
                    if count > 0 {
                        report.stats.checked_functions += rechecked;
                        report.stats.reused_functions += count - rechecked;
                        report.diagnostics.extend(checked.diagnostics().cloned());
                        report.diagnostics.push(Diagnostic::analysis_gap(
                            "PNX9002",
                            cache.start_span(),
                            format!("Checked {count} unannotated bodies with unknown parameter types; coverage is partial"),
                        ));
                    }
                }
                cache.interface = Some(interface);
            }
            if !specs_only {
                report
                    .diagnostics
                    .extend(cache.suppressions.invalid.iter().cloned());
            }
            if !report.diagnostics.is_empty() || (!specs_only && cache.suppressions.has_rules()) {
                // A caller can supply duplicate paths in an invalid snapshot. Their
                // reports must not share IDs even when the diagnostics are identical.
                let ordinal = report_ordinals.entry(source.path).or_default();
                identify_diagnostics(source.path, *ordinal, &mut report.diagnostics);
                if !specs_only {
                    let mut unused = cache.suppressions.apply(report);
                    if !unused.is_empty() {
                        // Only this step emits PNX9007; these IDs cannot collide
                        // with IDs assigned before filtering.
                        identify_diagnostics(source.path, *ordinal, &mut unused);
                        report.diagnostics.append(&mut unused);
                        report.diagnostics.sort_by(diagnostic_order);
                    }
                }
                *ordinal += 1;
            }
            if index < count && matches!(mode, SnapshotMode::Check { .. }) {
                apply_project(&self.project_suppressions, report);
            }
            report.ok = report.diagnostics.is_empty();
            report.complete = report.suppressed.is_empty()
                && !report
                    .diagnostics
                    .iter()
                    .any(|d| d.code.starts_with("PNX9"));
            report.stats.elapsed_us = precheck_us + file_started.elapsed().as_micros() as u64;
            totals.checked_functions += report.stats.checked_functions;
            totals.reused_functions += report.stats.reused_functions;
            self.files.insert(source.path.into(), cache);
        }
        if matches!(mode, SnapshotMode::Check { paths: Some(_), .. }) {
            reports.retain(|report| mode.reports(&report.path));
        }
        if matches!(mode, SnapshotMode::Check { .. }) {
            self.query_globals = Some(Arc::new(globals));
        }
        totals.elapsed_us = started.elapsed().as_micros() as u64;
        ProjectReport {
            version: 1,
            ok: reports.iter().all(|r| r.ok),
            complete: reports.iter().all(|r| r.complete),
            files: reports,
            stats: totals,
        }
    }
}

fn identify_diagnostics(path: &str, report: usize, diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(diagnostic_order);

    // Assign IDs after merging cached and fresh diagnostics. Stable sorting keeps
    // the original analysis order among diagnostics with identical spans and rules.
    let mut previous = None;
    let mut ordinal = 0;
    for diagnostic in diagnostics {
        let (start, end) = (diagnostic.span.start.offset, diagnostic.span.end.offset);
        let code = diagnostic.code.as_str();
        let current = (start, end, code);
        if previous != Some(current) {
            previous = Some(current);
            ordinal = 0;
        }
        diagnostic.id = Some(format!("{path}:{start}-{end}:{code}:{report}:{ordinal}"));
        ordinal += 1;
    }
}

fn diagnostic_order(a: &Diagnostic, b: &Diagnostic) -> std::cmp::Ordering {
    (a.span.start.offset, &a.code, a.span.end.offset).cmp(&(
        b.span.start.offset,
        &b.code,
        b.span.end.offset,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Session, SnapshotMode, Source};
    use std::collections::BTreeSet;

    #[test]
    fn reference_search_keeps_closed_callers_unloaded() {
        let library = Source {
            path: "library.clj",
            source: "(ns library) (defn label [] :label)",
        };
        let aliased = Source {
            path: "aliased.cljc",
            source: "(ns aliased (:require [library :as lib :refer [label] :rename {label tag}]))
                     (defn labels [] #?(:clj [(lib/label) (tag) #::lib{label 1}] :cljs []))",
        };
        let qualified = Source {
            path: "qualified.clj",
            source: "(ns qualified) (defn labels [] [(library/label) #:library{label 1}])",
        };
        let unrelated = Source {
            path: "unrelated.clj",
            source: "(ns unrelated) (def label :unrelated)",
        };
        let sources = [library, aliased, qualified, unrelated];
        let paths = BTreeSet::from([library.path]);
        let mode = SnapshotMode::Check {
            paths: Some(&paths),
            prune_absent_files: true,
            compact_closed_forms: true,
        };
        let mut compact = Session::default();
        compact.check_snapshot(&sources, &[], &[], mode);
        let offset = library.source.find("label").unwrap();
        let references = compact.references(library.path, offset, true);
        let mut eager = Session::default();
        eager.check_project_documents(&sources, &[], &paths);
        assert_eq!(references, eager.references(library.path, offset, true));
        for (source, sites) in [
            (
                aliased,
                &[
                    ("lib/label", "lib/label"),
                    ("(tag)", "tag"),
                    ("#::lib{label", "label"),
                ][..],
            ),
            (
                qualified,
                &[
                    ("library/label", "library/label"),
                    ("#:library{label", "label"),
                ][..],
            ),
        ] {
            for &(site, spelling) in sites {
                let start = source.source.find(site).unwrap() + site.find(spelling).unwrap();
                assert!(
                    references.iter().any(|reference| {
                        reference.path == source.path
                            && reference.span.start.offset == start
                            && reference.span.end.offset == start + spelling.len()
                    }),
                    "missing {site} in {}",
                    source.path
                );
            }
            assert!(!compact.files[source.path].forms.is_loaded());
        }
        assert!(
            references
                .iter()
                .all(|reference| reference.path != unrelated.path)
        );
        assert!(!compact.files[unrelated.path].forms.is_loaded());
    }

    #[test]
    fn namespace_provider_index_follows_removed_sources_and_new_snapshots() {
        let first = Source {
            path: "first.clj",
            source: "(ns library) (defn label [] :first)",
        };
        let second = Source {
            path: "second.clj",
            source: "(ns library) (defn label [] :second)",
        };
        let caller = Source {
            path: "caller.clj",
            source: "(ns caller (:require [library :as lib])) (lib/label)",
        };
        let offset = caller.source.rfind("label").unwrap();
        let mut session = Session::default();
        session.check_project(&[first, second, caller], None);
        assert!(session.definition(caller.path, offset).is_none());
        session.forget_file(second.path);
        assert_eq!(
            session.definition(caller.path, offset).unwrap().path,
            first.path
        );
        session.check_project(&[second, caller], None);
        assert_eq!(
            session.definition(caller.path, offset).unwrap().path,
            second.path
        );
    }

    #[test]
    fn closed_forms_can_be_released_while_checks_and_symbols_remain_available() {
        let library = Source {
            path: "library.clj",
            source: "(ns library) (do (defn label {:t/sig '[:-> string?]} [] \"ready\"))",
        };
        let app = Source {
            path: "app.clj",
            source: "(ns app (:require [library :as lib]))
                     (defn run {:t/sig '[:-> string?]} [] (inc (lib/label)))",
        };
        let unrelated = Source {
            path: "unrelated.clj",
            source: "(ns unrelated) (def data [:unrelated])",
        };
        let paths = BTreeSet::from([app.path]);
        let mode = SnapshotMode::Check {
            paths: Some(&paths),
            prune_absent_files: true,
            compact_closed_forms: true,
        };
        let mut session = Session::default();
        for source in [
            app.source,
            "(ns app (:require [library :as lib]))
             (defn run {:t/sig '[:-> string?]} [] (lib/label))",
        ] {
            let sources = [library, unrelated, Source { source, ..app }];
            let bounded = session.check_snapshot(&sources, &[], &[], mode);
            let regular = Session::default().check_project_documents(&sources, &[], &paths);
            assert_eq!(bounded.ok, regular.ok);
            assert_eq!(
                serde_json::to_value(&bounded.files[0].diagnostics).unwrap(),
                serde_json::to_value(&regular.files[0].diagnostics).unwrap()
            );
            assert!(!session.files[library.path].forms.is_loaded());
            let label = session
                .project_symbols()
                .find(|(path, namespace, symbol)| {
                    *path == library.path && *namespace == "library" && symbol.name == "label"
                })
                .unwrap()
                .2;
            assert_eq!(
                &library.source[label.selection.start.offset..label.selection.end.offset],
                "label"
            );
            assert!(!session.files[library.path].forms.is_loaded());
            assert!(
                session
                    .complete_require_namespace(app.path, "unr", 20)
                    .contains(&"unrelated")
            );
            assert!(!session.files[unrelated.path].forms.is_loaded());
            let reference = source.rfind("label").unwrap();
            let target = session.definition(app.path, reference).unwrap();
            assert_eq!(target.path, library.path);
            assert_eq!(target.span, label.selection);
            assert!(!session.files[unrelated.path].forms.is_loaded());
        }
    }
}
