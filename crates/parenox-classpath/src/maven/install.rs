//! Validate supplied source artifacts before publishing them in a trusted cache.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use zip::ZipArchive;

use super::cached::{CachedSourceJar, source_artifact_path, source_pom_dependencies};
use crate::{JarSource, MAX_SOURCE_BYTES, namespace_resource, tree, try_read_source_text};

pub const MAX_SOURCE_JAR_BYTES: usize = 32 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 8_192;
const MAX_ARCHIVE_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_POLL: Duration = Duration::from_millis(10);

/// Install an exact source artifact after validating all input bytes and its
/// dependency policy. This does not fetch files, extract the archive, or execute code.
///
/// The repository is a trusted caller-selected directory. Parenox installers
/// take a per-version lock, waiting briefly for another writer or reusing its
/// completed identical pair. Existing files are never overwritten: the
/// supplied bytes must match each existing sibling exactly. The POM is
/// published first, so a failed second link can leave only a validated
/// missing-sibling repair. Temporary files and the owner's lock are removed
/// on exit; a timed-out waiter never removes another writer's lock.
pub fn install_source_jar(
    repository: &Path,
    library: &str,
    version: &str,
    jar: &[u8],
    pom: &[u8],
    validate: impl FnOnce(&[(String, String)]) -> Result<(), String>,
) -> Result<CachedSourceJar, String> {
    let relative = source_artifact_path(library, version)?;
    let coordinate = format!("{library} {version}");
    let dependencies = source_pom_dependencies(pom, library, version)
        .map_err(|error| format!("{coordinate}: source Maven POM: {error}"))?;
    validate_archive(jar).map_err(|error| format!("{coordinate}: source Maven JAR: {error}"))?;
    validate(&dependencies)?;

    let jar = publish(repository, &relative, jar, pom)
        .map_err(|error| format!("{coordinate}: installing into Maven cache: {error}"))?;
    Ok(CachedSourceJar { jar, dependencies })
}

fn validate_archive(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_SOURCE_JAR_BYTES {
        return Err(format!("JAR exceeds {MAX_SOURCE_JAR_BYTES} bytes"));
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|error| error.to_string())?;
    if archive.has_duplicate_names() {
        return Err("JAR contains duplicate resource names".into());
    }
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!("JAR exceeds {MAX_ARCHIVE_ENTRIES} entries"));
    }
    let mut remaining = MAX_ARCHIVE_SOURCE_BYTES;
    let mut found = false;
    for index in 0..archive.len() {
        let name = archive
            .name_for_index(index)
            .expect("index in archive")
            .map_err(|error| error.to_string())?;
        if !name.ends_with(".clj") && !name.ends_with(".cljc") {
            continue;
        }
        let portable = tree::source_resource(&name)
            .ok_or_else(|| format!("{name}: expected a relative .clj or .cljc resource"))?;
        let name = name.into_owned();
        let file = archive
            .by_index(index)
            .map_err(|error| format!("{name}: {error}"))?;
        let text = try_read_source_text(file, remaining.min(MAX_SOURCE_BYTES))
            .map_err(|error| format!("{name}: {error}"))?;
        remaining -= text.len() as u64;
        if !found {
            found = tree::declared_namespace(&JarSource { text, portable })
                .and_then(|namespace| namespace_resource(&namespace, portable))
                .is_some_and(|resource| resource == name);
        }
    }
    if found {
        Ok(())
    } else {
        Err("JAR contains no .clj or .cljc source with a matching namespace".into())
    }
}

fn publish(
    repository: &Path,
    relative: &Path,
    jar_bytes: &[u8],
    pom_bytes: &[u8],
) -> Result<PathBuf, String> {
    let directory = cache_directory(repository, relative.parent().expect("Maven version path"))?;
    let jar = directory.join(relative.file_name().expect("Maven JAR name"));
    let pom = jar.with_extension("pom");
    let lock = directory.join(".parenox-install");
    let deadline = Instant::now() + LOCK_WAIT;
    let _lock = loop {
        match Lock::take(&lock) {
            Ok(lock) => break lock,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                // Under normal contention publication only adds completed
                // files. Do not compare/reuse an incomplete pair, and never
                // remove a lock that may still have a live owner.
                if fs::symlink_metadata(&jar).is_ok()
                    && fs::symlink_metadata(&pom).is_ok()
                    && matches_existing(&jar, jar_bytes)?
                    && matches_existing(&pom, pom_bytes)?
                {
                    return Ok(jar);
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(at(
                        &lock,
                        "cache artifact installation is locked (wait timed out)",
                    ));
                }
                thread::sleep(remaining.min(LOCK_POLL));
            }
            Err(error) => return Err(at(&lock, error)),
        }
    };
    let jar_present = matches_existing(&jar, jar_bytes)?;
    let pom_present = matches_existing(&pom, pom_bytes)?;
    if jar_present && pom_present {
        return Ok(jar);
    }

    let stage = Stage::create(&directory)?;
    if !jar_present {
        stage.write("artifact.jar", jar_bytes)?;
    }
    if !pom_present {
        stage.write("artifact.pom", pom_bytes)?;
    }
    if !pom_present {
        stage.link("artifact.pom", &pom)?;
    }
    if !jar_present {
        stage.link("artifact.jar", &jar)?;
    }
    Ok(jar)
}

fn cache_directory(repository: &Path, relative: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(repository).map_err(|error| at(repository, error))?;
    let mut directory = repository
        .canonicalize()
        .map_err(|error| at(repository, error))?;
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err("invalid relative Maven cache directory".into());
        };
        directory.push(part);
        if matches!(fs::symlink_metadata(&directory), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            match fs::create_dir(&directory) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(at(&directory, error)),
            }
        }
        let metadata = fs::symlink_metadata(&directory).map_err(|error| at(&directory, error))?;
        if !metadata.file_type().is_dir() {
            return Err(at(
                &directory,
                "expected a cache directory, not a symlink or file",
            ));
        }
    }
    Ok(directory)
}

fn matches_existing(path: &Path, expected: &[u8]) -> Result<bool, String> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(at(path, error)),
    };
    if !info.file_type().is_file() {
        return Err(at(path, "existing cache artifact is not a regular file"));
    }
    let differs = || {
        at(
            path,
            "existing cache artifact differs; refusing to overwrite",
        )
    };
    if info.len() != expected.len() as u64 {
        return Err(differs());
    }
    let mut file = File::open(path).map_err(|error| at(path, error))?;
    let mut buffer = [0; 8 * 1024];
    for expected in expected.chunks(buffer.len()) {
        let read = &mut buffer[..expected.len()];
        file.read_exact(read).map_err(|error| at(path, error))?;
        if read != expected {
            return Err(differs());
        }
    }
    if file
        .read(&mut buffer[..1])
        .map_err(|error| at(path, error))?
        != 0
    {
        return Err(differs());
    }
    Ok(true)
}

struct Lock(PathBuf);

impl Lock {
    fn take(path: &Path) -> io::Result<Self> {
        OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Self(path.to_owned()))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct Stage(PathBuf);

impl Stage {
    fn create(directory: &Path) -> Result<Self, String> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..16 {
            let path = directory.join(format!(
                ".parenox-stage-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(at(&path, error)),
            }
        }
        Err(at(
            directory,
            "cannot allocate an artifact staging directory",
        ))
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.0.join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| at(&path, error))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| at(&path, error))
    }

    fn link(&self, name: &str, destination: &Path) -> Result<(), String> {
        // hard_link fails if another writer creates the destination. rename
        // is not suitable: on some platforms it would replace their file.
        fs::hard_link(self.0.join(name), destination).map_err(|error| {
            at(
                destination,
                format!("cannot publish without overwriting: {error}"),
            )
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("artifact.jar"));
        let _ = fs::remove_file(self.0.join("artifact.pom"));
        let _ = fs::remove_dir(&self.0);
    }
}

fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}
