//! Read local JVM classpath metadata without loading classes or downloading dependencies.
mod classfile;
mod jvm;
mod maven;
mod tree;

pub use classfile::{JavaMember, JavaMemberKind};
pub use jvm::{JavaClassSource, JavaClasspath, JavaFields, JavaOverloads, JavaSurface};
pub use maven::{
    CachedSourceJar, MAX_SOURCE_JAR_BYTES, MAX_SOURCE_POM_BYTES, cached_source_jar,
    declared_manifest_classpath, default_maven_repository, editor_manifest_classpath,
    install_source_jar, source_artifact_path,
};
pub use tree::{JarNamespace, jar_namespaces, jar_source, namespace_resource};

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek};
use std::path::{Path, PathBuf};

use zip::{ZipArchive, result::ZipError};

const MAX_SOURCE_BYTES: u64 = 4 * 1024 * 1024;

pub struct JarSource {
    pub text: String,
    pub portable: bool,
}

pub struct NamespaceSource<'a> {
    pub archive: &'a Path,
    pub resource: String,
    pub source: JarSource,
}

/// An open JAR that exposes only bounded Clojure source entries, without extraction.
pub struct SourceArchive(ZipArchive<File>);

impl SourceArchive {
    pub fn open(path: &Path) -> io::Result<Self> {
        ZipArchive::new(File::open(path)?)
            .map(Self)
            .map_err(Into::into)
    }

    /// Read one exact resource name; an absent entry is not an archive error.
    pub fn read_resource(&mut self, resource: &str) -> io::Result<Option<String>> {
        if tree::source_resource(resource).is_none() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "expected a relative .clj or .cljc resource",
            ));
        }
        match self.0.by_name(resource) {
            Ok(file) => try_read_source_text(file, MAX_SOURCE_BYTES).map(Some),
            Err(ZipError::FileNotFound) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

/// Resolve directories and archives in the order written by Clojure CLI.
pub fn explicit_entries(root: &Path, manifest: &Path) -> io::Result<Vec<PathBuf>> {
    let classpath = fs::read_to_string(manifest)?;
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for entry in env::split_paths(classpath.trim_end_matches(['\r', '\n'])) {
        if entry.as_os_str().is_empty() {
            continue;
        }
        let path = root.join(entry);
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !(metadata.is_dir()
            || metadata.is_file() && path.extension().is_some_and(|ext| ext == "jar"))
        {
            continue;
        }
        let resolved = path.canonicalize()?;
        if seen.insert(resolved.clone()) {
            entries.push(if metadata.is_dir() { path } else { resolved });
        }
    }
    Ok(entries)
}

fn existing_classpath_entries(paths: impl IntoIterator<Item = (PathBuf, bool)>) -> Vec<PathBuf> {
    let mut visited = BTreeSet::new();
    paths
        .into_iter()
        .filter_map(|(path, allow_directory)| {
            if !(path.extension().is_some_and(|ext| ext == "jar") && path.is_file()
                || allow_directory && path.is_dir())
            {
                return None;
            }
            let resolved = path.canonicalize().ok()?;
            visited.insert(resolved.clone()).then_some(resolved)
        })
        .collect()
}

/// Find the JVM source resource in classpath order. Clojure tries .clj
/// before .cljc. Compiled classes and data files are outside this index.
pub fn namespace_source<'a>(jars: &'a [PathBuf], namespace: &str) -> Option<NamespaceSource<'a>> {
    let clj = namespace_resource(namespace, false)?;
    let cljc = namespace_resource(namespace, true)?;
    let mut portable = None;
    for jar in jars {
        let Some(mut archive) = File::open(jar)
            .ok()
            .and_then(|file| ZipArchive::new(file).ok())
        else {
            continue;
        };
        if let Ok(file) = archive.by_name(&clj) {
            return read_source(file, false).map(|source| NamespaceSource {
                archive: jar,
                resource: clj,
                source,
            });
        }
        if portable.is_none()
            && let Ok(file) = archive.by_name(&cljc)
        {
            portable = Some(read_source(file, true).map(|source| NamespaceSource {
                archive: jar,
                resource: cljc.clone(),
                source,
            }));
        }
    }
    portable.flatten()
}

fn read_source(file: zip::read::ZipFile<'_, File>, portable: bool) -> Option<JarSource> {
    Some(JarSource {
        text: read_source_text(file)?,
        portable,
    })
}

fn read_source_text(file: zip::read::ZipFile<'_, File>) -> Option<String> {
    try_read_source_text(file, MAX_SOURCE_BYTES).ok()
}

fn try_read_source_text(
    file: zip::read::ZipFile<'_, impl Read + Seek>,
    limit: u64,
) -> io::Result<String> {
    if !file.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "archive entry is not a regular source file",
        ));
    }
    let oversized = || {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("archive source exceeds {limit} bytes"),
        )
    };
    if file.size() > limit {
        return Err(oversized());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(oversized());
    }
    String::from_utf8(bytes).map_err(|error| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("archive source is not UTF-8: {error}"),
        )
    })
}
