//! Cache source reference checks against the provider files they inspected.
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{FileCache, Report, SnapshotMode, Source, check_batch};
use crate::Diagnostic;
use crate::checker::{Declarations, Globals, ProjectCall, SourceReads};

const MIN_FILES: usize = 16;
const MIN_BYTES: usize = 256 * 1024;
const FILES_PER_WORKER: usize = 8;

type ProviderRevisions = BTreeMap<String, Option<Arc<()>>>;
type TopLevelCalls = BTreeMap<usize, Vec<Diagnostic>>;

pub(super) struct CheckedReferences {
    providers: ProviderRevisions,
    pub(super) source_reads: SourceReads,
    calls: TopLevelCalls,
    diagnostics: Vec<Diagnostic>,
}

pub(super) struct ReferenceInputs<'a> {
    pub(super) namespaces: &'a BTreeMap<String, usize>,
    pub(super) ambiguous: &'a BTreeSet<String>,
    pub(super) built: &'a [bool],
    pub(super) globals: &'a Globals,
    pub(super) snapshot: u64,
    pub(super) standard_test: bool,
    pub(super) cache_results: bool,
}

impl ReferenceInputs<'_> {
    fn provider<'a>(
        &self,
        entries: &'a [(Source<'_>, FileCache)],
        namespace: &str,
    ) -> Option<(&'a FileCache, &'a Declarations)> {
        let &index = self.namespaces.get(namespace)?;
        let (_, file) = &entries[index];
        let declarations = file.declarations.as_ref()?;
        (self.built[index] && file.snapshot == self.snapshot && !self.ambiguous.contains(namespace))
            .then_some((file, declarations))
    }

    pub(super) fn check_files(
        &self,
        entries: &mut [(Source<'_>, FileCache)],
        mode: SnapshotMode<'_>,
        reports: &mut [Report],
    ) -> BTreeMap<usize, TopLevelCalls> {
        let mut calls = BTreeMap::new();
        let mut jobs = Vec::new();
        for (index, (source, file)) in entries.iter().enumerate() {
            if !mode.reports(source.path) || file.declarations.is_none() || file.model.is_none() {
                continue;
            }
            if let Some(cached) = &file.references
                && cached.providers.iter().all(|(namespace, previous)| {
                    let now = self
                        .provider(entries, namespace)
                        .map(|(file, _)| &file.source_revision);
                    match (previous, now) {
                        (Some(previous), Some(now)) => Arc::ptr_eq(previous, now),
                        (None, None) => true,
                        _ => false,
                    }
                })
            {
                if !cached.calls.is_empty() {
                    calls.insert(index, cached.calls.clone());
                }
                reports[index]
                    .diagnostics
                    .extend_from_slice(&cached.diagnostics);
            } else {
                jobs.push((index, source.source.len()));
            }
        }
        if jobs.is_empty() {
            return calls;
        }
        let workers = if jobs.len() >= MIN_FILES
            && jobs.iter().map(|(_, bytes)| bytes).sum::<usize>() >= MIN_BYTES
        {
            check_batch::worker_count(jobs.len().div_ceil(FILES_PER_WORKER))
        } else {
            1
        };
        if workers > 1 {
            jobs.sort_unstable_by_key(|(_, bytes)| *bytes);
        }
        let checked = check_batch::run(jobs, workers, || {
            let entries: &[_] = entries;
            let mut recorder = self.cache_results.then(|| self.globals.clone());
            move |(index, _)| {
                let result = if let Some(globals) = &mut recorder {
                    let (mut result, reads) = globals
                        .record_source_reads(|globals| self.check_file(entries, index, globals));
                    result.source_reads = reads;
                    result
                } else {
                    self.check_file(entries, index, self.globals)
                };
                (index, result)
            }
        });
        for (index, result) in checked {
            // A new session can emit its first report without retaining
            // reference results or their provider revisions.
            let (file_calls, diagnostics) = if self.cache_results {
                let output = (result.calls.clone(), result.diagnostics.clone());
                entries[index].1.references = Some(result);
                output
            } else {
                (result.calls, result.diagnostics)
            };
            if !file_calls.is_empty() {
                calls.insert(index, file_calls);
            }
            reports[index].diagnostics.extend(diagnostics);
        }
        calls
    }

    fn check_file(
        &self,
        entries: &[(Source<'_>, FileCache)],
        index: usize,
        globals: &Globals,
    ) -> CheckedReferences {
        let (source, file) = &entries[index];
        let declarations = file.declarations.as_ref().unwrap();
        let model = file.model.as_ref().unwrap();
        let providers = self.cache_results.then(|| RefCell::new(BTreeMap::new()));
        let provider = |namespace: &str| {
            let Some(providers) = &providers else {
                return self.provider(entries, namespace);
            };
            let mut providers = providers.borrow_mut();
            if let Some(found) = providers.get(namespace) {
                return *found;
            }
            let found = self.provider(entries, namespace);
            providers.insert(namespace.to_owned(), found);
            found
        };
        let known_provider = |namespace: &str| {
            provider(namespace).filter(|(file, declarations)| {
                !globals.has_incomplete_var_inventory(namespace)
                    && *file
                        .known_var_surface
                        .get_or_init(|| declarations.has_known_var_surface(&file.forms))
            })
        };
        let calls = declarations.top_level_call_diagnostics(
            &file.forms,
            !self.namespaces.contains_key("clojure.core"),
            |namespace, name| {
                provider(namespace).is_some_and(|(file, declarations)| {
                    declarations.source_macro(name, None)
                        || (globals.describes_generated_macro(namespace, name)
                            && !declarations.has_written_var(&file.forms, name))
                })
            },
            |namespace, name, actual| {
                let Some((file, declarations)) = provider(namespace) else {
                    return ProjectCall::Unknown;
                };
                let call = declarations.project_call(&file.forms, name, actual);
                // An arity mismatch needs a known provider Var surface.
                if matches!(
                    call,
                    ProjectCall::Function {
                        expected_arity: Some(_),
                        ..
                    }
                ) && known_provider(namespace).is_none()
                {
                    ProjectCall::Unknown
                } else {
                    call.with_source_proof(Some(globals), namespace, name)
                }
            },
            |form, name, source_macro| {
                model.check_top_level_contract_call(
                    form,
                    name,
                    globals,
                    source.source,
                    source_macro,
                )
            },
        );
        let mut diagnostics = declarations.check_referrals(|namespace, local| {
            known_provider(namespace).is_some_and(|(provider, declarations)| {
                declarations.missing_public_var(&provider.forms, local)
            })
        });
        diagnostics.extend(declarations.check_untyped_references(
            &file.forms,
            model,
            globals,
            self.standard_test,
            |namespace, local, actual| {
                known_provider(namespace).map_or(
                    ProjectCall::Unknown,
                    |(provider, declarations)| {
                        declarations
                            .project_call(&provider.forms, local, actual)
                            .with_source_proof(Some(globals), namespace, local)
                    },
                )
            },
        ));
        CheckedReferences {
            providers: providers
                .map(RefCell::into_inner)
                .unwrap_or_default()
                .into_iter()
                .map(|(name, provider)| {
                    (name, provider.map(|(file, _)| file.source_revision.clone()))
                })
                .collect(),
            source_reads: SourceReads::default(),
            calls,
            diagnostics,
        }
    }
}
