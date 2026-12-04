//! Route open buffers to the configured project or a nested project.
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use parenox_linter::Config as LintConfig;
use parenox_lsp::{project_tree, structural::FoldingOptions};
use serde_json::Value;

use super::extern_buffers::{ExternBuffers, physical_path};
use super::symbols;
use super::text::{file_path, normalize};
use super::workspace::file_rename::FileRename;
use super::workspace::{DocumentParams, WatchedFiles, Workspace, is_edn};
use crate::cli::ProjectOptions;
use crate::workspace::is_clojure_source;

pub(super) struct Projects {
    root: PathBuf,
    primary: Workspace,
    nested: BTreeMap<PathBuf, Workspace>,
    owners: BTreeMap<PathBuf, PathBuf>,
    client: ClientFeatures,
    check_unannotated: bool,
    extern_buffers: Option<ExternBuffers>,
    lint: Option<Rc<LintConfig>>,
}

pub(super) struct ClientFeatures {
    pub apply_edit: bool,
    pub versioned_edits: bool,
    pub snippets: bool,
    pub markdown_hover: bool,
    pub hierarchical_symbols: bool,
    pub folding: FoldingOptions,
    pub test_tree: bool,
    pub related_information: bool,
    pub pull_diagnostics: bool,
    pub semantic_token_delta: bool,
}

impl Projects {
    pub fn load(
        root: PathBuf,
        options: &ProjectOptions,
        watch: bool,
        check_unannotated: bool,
        client: ClientFeatures,
        lint: Option<Rc<LintConfig>>,
    ) -> Self {
        let root = normalize(&root);
        let extern_buffers = client.related_information.then(ExternBuffers::default);
        Self {
            primary: Workspace::load(
                root.clone(),
                options,
                watch,
                check_unannotated,
                &client,
                extern_buffers.clone(),
                lint.clone(),
            ),
            root,
            nested: BTreeMap::new(),
            owners: BTreeMap::new(),
            client,
            check_unannotated,
            extern_buffers,
            lint,
        }
    }

    pub fn snippets(&self) -> bool {
        self.client.snippets
    }

    pub fn apply_edit(&self) -> bool {
        self.client.apply_edit
    }

    pub fn markdown_hover(&self) -> bool {
        self.client.markdown_hover
    }

    pub fn hierarchical_symbols(&self) -> bool {
        self.client.hierarchical_symbols
    }

    pub fn folding(&self) -> &FoldingOptions {
        &self.client.folding
    }

    pub fn workspace_symbols(
        &mut self,
        query: &str,
        output: &mut impl Write,
    ) -> io::Result<Vec<Value>> {
        for workspace in std::iter::once(&mut self.primary).chain(self.nested.values_mut()) {
            workspace.ensure_index(output)?;
        }
        let candidates = std::iter::once(&self.primary)
            .chain(self.nested.values())
            .flat_map(Workspace::symbol_candidates);
        Ok(symbols::search(query, candidates))
    }

    pub fn initialized(&mut self, output: &mut impl Write) -> io::Result<()> {
        self.primary.initialized(output)
    }

    pub fn take_diagnostic_refresh(&mut self) -> bool {
        let mut needed = self.primary.take_diagnostic_refresh();
        for workspace in self.nested.values_mut() {
            needed |= workspace.take_diagnostic_refresh();
        }
        needed
    }

    pub fn project_tree(
        &mut self,
        query: Option<project_tree::Leaf>,
        output: &mut impl Write,
    ) -> io::Result<Option<Value>> {
        if query.as_ref().is_some_and(project_tree::Leaf::needs_index) {
            self.primary.ensure_index(output)?;
        }
        Ok(self.primary.project_tree(query))
    }

    pub fn dependency_contents(&self, uri: &str) -> Option<String> {
        std::iter::once(&self.primary)
            .chain(self.nested.values())
            .find_map(|workspace| workspace.dependency_contents(uri))
    }

    pub fn will_rename_files(
        &mut self,
        files: &[FileRename],
        output: &mut impl Write,
    ) -> io::Result<Result<Value, String>> {
        let mut project = None;
        for file in files {
            let (Some(old), Some(new)) = (file_path(&file.old_uri), file_path(&file.new_uri))
            else {
                continue;
            };
            if !is_clojure_source(&old) || old == new {
                continue;
            }
            let owner = self.source_owner(&old);
            if owner != self.source_owner(&new) || project.is_some_and(|root| root != owner) {
                return Ok(Err("File rename edits cannot span multiple projects".into()));
            }
            project = Some(owner);
        }
        let Some(project) = project else {
            return Ok(Ok(Value::Null));
        };
        let workspace = match project.cloned() {
            Some(root) => self.nested.get_mut(&root).unwrap(),
            None => &mut self.primary,
        };
        workspace.ensure_index(output)?;
        Ok(workspace.will_rename_files(files))
    }

    pub fn did_rename_files(
        &mut self,
        files: &[FileRename],
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let mut hints_changed = false;
        for workspace in std::iter::once(&mut self.primary).chain(self.nested.values_mut()) {
            hints_changed |= workspace.did_rename_files(files, track_contract_changes, output)?;
        }
        for file in files {
            if let (Some(old), Some(new)) = (file_path(&file.old_uri), file_path(&file.new_uri))
                && !old.exists()
                && let Some(root) = self.owners.remove(&old)
            {
                if new.is_file() && self.nested[&root].contains_project_source(&new) {
                    self.owners.entry(new).or_insert(root);
                } else if !self.owners.values().any(|owner| *owner == root) {
                    self.nested.remove(&root);
                }
            }
        }
        Ok(hints_changed)
    }

    fn source_owner(&self, path: &Path) -> Option<&PathBuf> {
        self.owners.get(path).or_else(|| {
            self.nested
                .iter()
                .filter(|(_, workspace)| workspace.contains_project_source(path))
                .max_by_key(|(root, _)| root.components().count())
                .map(|(root, _)| root)
        })
    }

    pub fn for_document(&self, uri: Option<&str>) -> &Workspace {
        self.owner(uri)
            .map_or(&self.primary, |root| &self.nested[root])
    }

    pub fn for_document_mut(&mut self, uri: Option<&str>) -> &mut Workspace {
        match self.owner(uri).cloned() {
            Some(root) => self.nested.get_mut(&root).unwrap(),
            None => &mut self.primary,
        }
    }

    pub fn track_open(&mut self, uri: Option<&str>, output: &mut impl Write) -> io::Result<()> {
        let Some(path) = uri.and_then(file_path) else {
            return Ok(());
        };
        if !path.starts_with(&self.root)
            || self.owners.contains_key(&path)
            || self.primary.contains_project_source(&path)
        {
            return Ok(());
        }
        let options = ProjectOptions::default();
        // Only look within the IDE workspace. A neighboring checkout never
        // receives the primary project's paths or contributes its specs.
        let Some(root) = path
            .ancestors()
            .skip(1)
            .take_while(|dir| *dir != self.root)
            .find(|dir| options.manifests(dir).iter().any(|path| path.is_file()))
            .map(PathBuf::from)
        else {
            return Ok(());
        };
        if !self.nested.contains_key(&root) {
            let mut project = Workspace::load(
                root.clone(),
                &options,
                false,
                self.check_unannotated,
                &self.client,
                self.extern_buffers.clone(),
                self.lint.clone(),
            );
            project.initialized(output)?;
            self.nested.insert(root.clone(), project);
        }
        self.owners.insert(path, root);
        Ok(())
    }

    pub fn track_close(&mut self, uri: Option<&str>) {
        if let Some(root) = uri
            .and_then(file_path)
            .and_then(|path| self.owners.remove(&path))
            && !self.owners.values().any(|owner| *owner == root)
        {
            self.nested.remove(&root);
        }
    }

    pub fn update_extern_buffer(
        &mut self,
        uri: Option<&str>,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let Some(buffers) = &self.extern_buffers else {
            return Ok(());
        };
        let Some(path) = uri.and_then(file_path).filter(|path| is_edn(path)) else {
            return Ok(());
        };
        let source = self
            .for_document(uri)
            .open_edn_source(&path)
            .map(str::to_owned);
        let previous = buffers
            .previous_physical(&path)
            .filter(|prior| *prior != physical_path(&path));
        let dirty = |workspace: &Workspace| {
            (
                workspace.extern_buffer_dirty(&path),
                previous
                    .as_deref()
                    .is_some_and(|prior| workspace.extern_buffer_dirty(prior)),
            )
        };
        let before: Vec<_> = std::iter::once(&self.primary)
            .chain(self.nested.values())
            .map(dirty)
            .collect();
        buffers.update(path.clone(), source);
        for (workspace, was_dirty) in std::iter::once(&mut self.primary)
            .chain(self.nested.values_mut())
            .zip(before)
        {
            if dirty(workspace) != was_dirty {
                workspace.refresh_extern_links(output)?;
            }
        }
        Ok(())
    }

    pub fn save(
        &mut self,
        params: DocumentParams,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        // A project input can be saved without a corresponding open buffer,
        // and two projects may intentionally share an input on disk.
        let mut hints_changed = false;
        for workspace in std::iter::once(&mut self.primary).chain(self.nested.values_mut()) {
            hints_changed |= workspace.save(&params, track_contract_changes, output)?;
        }
        Ok(hints_changed)
    }

    pub fn changed_files(
        &mut self,
        params: WatchedFiles,
        track_contract_changes: bool,
        output: &mut impl Write,
    ) -> io::Result<bool> {
        let mut hints_changed = false;
        for workspace in std::iter::once(&mut self.primary).chain(self.nested.values_mut()) {
            hints_changed |= workspace.changed_files(&params, track_contract_changes, output)?;
        }
        Ok(hints_changed)
    }

    fn owner(&self, uri: Option<&str>) -> Option<&PathBuf> {
        self.owners.get(&file_path(uri?)?)
    }
}
