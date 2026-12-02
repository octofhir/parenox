use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

use parenox_classpath::{
    MAX_SOURCE_JAR_BYTES, SourceArchive, cached_source_jar, install_source_jar,
    source_artifact_path,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const LIB: &str = "dev.example/plugin";
const VER: &str = "1.2.3";
const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
    <modelVersion>4.0.0</modelVersion><groupId>dev.example</groupId>
    <artifactId>plugin</artifactId><version>1.2.3</version>
    <dependencies>
      <dependency><groupId>dev.example</groupId><artifactId>support</artifactId><version>0.1.0</version></dependency>
    </dependencies>
    </project>"#;
const SOURCE: &[u8] = b"(ns dev.plugin) (defn answer [] 42)";

struct Cache(PathBuf);

impl Cache {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "parenox Maven installer {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self(root)
    }

    fn jar(&self) -> PathBuf {
        self.0.join(source_artifact_path(LIB, VER).unwrap())
    }

    fn prepare_directory(&self) -> PathBuf {
        let jar = self.jar();
        let directory = jar.parent().unwrap().to_owned();
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn install(&self, jar: &[u8], pom: &str) -> Result<PathBuf, String> {
        install_source_jar(&self.0, LIB, VER, jar, pom.as_bytes(), |_| Ok(()))
            .map(|found| found.jar)
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for &(path, contents) in entries {
        archive.start_file(path, options).unwrap();
        archive.write_all(contents).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn publish_concurrently(
    cache: &Cache,
    contenders: &[(&[u8], &str)],
) -> Vec<Result<PathBuf, String>> {
    let total = contenders.len();
    let ready = (Mutex::new(0), Condvar::new());
    thread::scope(|scope| {
        contenders
            .iter()
            .map(|&(jar, pom)| {
                let ready = &ready;
                scope.spawn(move || {
                    install_source_jar(&cache.0, LIB, VER, jar, pom.as_bytes(), |_| {
                        // All callers have validated their release and are
                        // ready to publish it into the initially cold cache.
                        let mut count = ready.0.lock().unwrap();
                        *count += 1;
                        ready.1.notify_all();
                        let (count, _) = ready
                            .1
                            .wait_timeout_while(count, Duration::from_secs(5), |seen| *seen < total)
                            .unwrap();
                        (*count == total).then_some(()).ok_or_else(|| {
                            "not all concurrent installers reached publication".into()
                        })
                    })
                    .map(|found| found.jar)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    })
}

#[test]
fn publishes_verified_bytes_and_leaves_existing_identical_files_in_place() {
    let cache = Cache::new();
    assert_eq!(
        source_artifact_path(LIB, VER).unwrap(),
        PathBuf::from("dev/example/plugin/1.2.3/plugin-1.2.3.jar")
    );
    let jar = archive(&[
        ("dev/plugin.clj", SOURCE),
        ("dev/plugin__init.class", b"never read as code"),
    ]);
    let found = install_source_jar(&cache.0, LIB, VER, &jar, POM.as_bytes(), |dependencies| {
        assert_eq!(
            dependencies,
            [("dev.example/support".into(), "0.1.0".into())]
        );
        assert!(
            !cache.0.exists(),
            "publication started before dependency approval"
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(found.jar, cache.jar().canonicalize().unwrap());
    assert_eq!(fs::read(&found.jar).unwrap(), jar);
    assert_eq!(
        fs::read(found.jar.with_extension("pom")).unwrap(),
        POM.as_bytes()
    );
    assert_eq!(
        SourceArchive::open(&found.jar)
            .unwrap()
            .read_resource("dev/plugin.clj")
            .unwrap(),
        Some(std::str::from_utf8(SOURCE).unwrap().into())
    );

    assert_eq!(cache.install(&jar, POM).unwrap(), found.jar);
    assert_eq!(
        cached_source_jar(&cache.0, LIB, VER).unwrap().dependencies,
        found.dependencies
    );
    assert_eq!(
        fs::read_dir(found.jar.parent().unwrap()).unwrap().count(),
        2
    );
}

#[test]
fn concurrent_installers_of_the_same_release_reuse_the_completed_pair() {
    let cache = Cache::new();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    let results = publish_concurrently(&cache, &[(jar.as_slice(), POM); 8]);
    let path = cache.jar().canonicalize().unwrap();
    assert!(
        results.iter().all(|result| result.as_ref() == Ok(&path)),
        "{results:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), jar);
    assert_eq!(
        fs::read(path.with_extension("pom")).unwrap(),
        POM.as_bytes()
    );
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
}

#[test]
fn competing_installers_cannot_mix_different_pairs_or_overwrite_the_winner() {
    let cache = Cache::new();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    let other_jar = archive(&[("dev/plugin.clj", b"(ns dev.plugin) (defn answer [] 21)")]);
    let other_pom = format!("{POM}\n");
    let pairs = [
        (jar.as_slice(), POM),
        (other_jar.as_slice(), other_pom.as_str()),
    ];
    let results = publish_concurrently(&cache, &pairs);
    let winner = results
        .iter()
        .position(Result::is_ok)
        .expect("one installer wins");
    let error = results[1 - winner].as_ref().unwrap_err();
    assert!(error.contains("refusing to overwrite"), "{error}");
    let path = results[winner].as_ref().unwrap();
    let (jar, pom) = pairs[winner];
    assert_eq!(fs::read(path).unwrap(), jar);
    assert_eq!(
        fs::read(path.with_extension("pom")).unwrap(),
        pom.as_bytes()
    );
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
}

#[test]
fn repairs_missing_siblings_without_overwriting_different_artifacts() {
    let cache = Cache::new();
    let directory = cache.prepare_directory();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    let path = cache.jar();
    let pom_path = path.with_extension("pom");
    fs::write(&path, &jar).unwrap();
    assert!(
        cache.install(&jar, POM).is_ok(),
        "an identical existing JAR may gain its POM"
    );

    fs::remove_file(&path).unwrap();
    assert!(
        cache.install(&jar, POM).is_ok(),
        "an identical existing POM may gain its JAR"
    );

    fs::remove_file(&path).unwrap();
    let different_pom = format!("{POM}\n");
    fs::write(&pom_path, &different_pom).unwrap();
    let error = cache.install(&jar, POM).unwrap_err();
    assert!(error.contains("refusing to overwrite"), "{error}");
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(&pom_path).unwrap(), different_pom);
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);

    fs::remove_file(&pom_path).unwrap();
    let different_jar = archive(&[("dev/plugin.clj", b"(ns dev.plugin) (defn answer [] 99)")]);
    fs::write(&path, &different_jar).unwrap();
    let error = cache.install(&jar, POM).unwrap_err();
    assert!(error.contains("refusing to overwrite"), "{error}");
    assert!(!pom_path.exists());
    assert_eq!(fs::read(&path).unwrap(), different_jar);
    assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
}

#[test]
fn rejects_bad_pom_or_unapproved_dependencies_before_creating_the_cache() {
    let cache = Cache::new();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    for invalid in ["<project", &POM.replace("<version>1.2.3", "<version>1.2.4")] {
        let error = install_source_jar(&cache.0, LIB, VER, &jar, invalid.as_bytes(), |_| {
            panic!("dependency policy ran for an invalid POM");
        })
        .unwrap_err();
        assert!(error.contains("source Maven POM"), "{error}");
        assert!(!cache.0.exists());
    }

    let error = install_source_jar(&cache.0, LIB, VER, &jar, POM.as_bytes(), |deps| {
        assert_eq!(deps.len(), 1);
        Err("unsupported transitive artifact".into())
    })
    .unwrap_err();
    assert!(error.contains("unsupported transitive artifact"), "{error}");
    assert!(!cache.0.exists());
}

#[test]
fn rejects_invalid_or_non_source_archives_before_creating_the_cache() {
    let cache = Cache::new();
    let cases = [
        (b"not a zip file".to_vec(), "source Maven JAR"),
        (
            archive(&[
                ("dev/only.class", b"bytes"),
                ("project.clj", b"(defproject no-source \"1.0.0\")"),
            ]),
            "no .clj or .cljc source",
        ),
        (archive(&[("dev/wrong.clj", SOURCE)]), "matching namespace"),
        (
            archive(&[("../dev/plugin.clj", SOURCE)]),
            "expected a relative .clj or .cljc resource",
        ),
        (
            archive(&[("dev/plugin.clj", SOURCE), ("dev/other.clj", b"\xff")]),
            "not UTF-8",
        ),
        (
            archive(&[("dev/plugin.clj", &vec![b' '; 4 * 1024 * 1024 + 1])]),
            "archive source exceeds",
        ),
        (vec![0; MAX_SOURCE_JAR_BYTES + 1], "JAR exceeds"),
    ];
    for (jar, expected) in cases {
        let error = install_source_jar(&cache.0, LIB, VER, &jar, POM.as_bytes(), |_| {
            panic!("dependency policy ran for an invalid JAR");
        })
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(!cache.0.exists());
    }
}

#[test]
fn a_lock_with_an_incomplete_pair_times_out_without_removing_or_finishing_it() {
    let cache = Cache::new();
    let directory = cache.prepare_directory();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    let lock = directory.join(".parenox-install");
    fs::write(&lock, "another installer").unwrap();
    fs::write(cache.jar().with_extension("pom"), POM).unwrap();
    let error = cache.install(&jar, POM).unwrap_err();
    assert!(
        error.contains("installation is locked (wait timed out)"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(lock).unwrap(), "another installer");
    assert!(!cache.jar().exists());
    assert_eq!(
        fs::read_to_string(cache.jar().with_extension("pom")).unwrap(),
        POM
    );
    assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
}

#[test]
fn reuses_a_complete_identical_pair_with_a_leftover_lock_without_touching_it() {
    let cache = Cache::new();
    let directory = cache.prepare_directory();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    let path = cache.install(&jar, POM).unwrap();
    let lock = directory.join(".parenox-install");
    fs::write(&lock, "another installer").unwrap();
    assert_eq!(cache.install(&jar, POM).unwrap(), path);
    let error = cache.install(&jar, &format!("{POM}\n")).unwrap_err();
    assert!(error.contains("refusing to overwrite"), "{error}");
    assert_eq!(fs::read_to_string(lock).unwrap(), "another installer");
    assert_eq!(fs::read_to_string(path.with_extension("pom")).unwrap(), POM);
    assert_eq!(fs::read_dir(directory).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
fn follows_neither_cache_component_nor_destination_symlinks() {
    use std::os::unix::fs::symlink;

    let cache = Cache::new();
    let outside = Cache::new();
    fs::create_dir(&outside.0).unwrap();
    fs::create_dir(&cache.0).unwrap();
    let jar = archive(&[("dev/plugin.clj", SOURCE)]);
    let group = cache.0.join("dev");
    symlink(&outside.0, &group).unwrap();
    let error = cache.install(&jar, POM).unwrap_err();
    assert!(error.contains("not a symlink"), "{error}");
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);

    fs::remove_file(group).unwrap();
    let directory = cache.prepare_directory();
    let outside_jar = outside.0.join("do-not-touch.jar");
    fs::write(&outside_jar, b"preserve").unwrap();
    symlink(&outside_jar, cache.jar()).unwrap();
    let error = cache.install(&jar, POM).unwrap_err();
    assert!(error.contains("not a regular file"), "{error}");
    assert!(fs::symlink_metadata(cache.jar()).unwrap().is_symlink());
    assert_eq!(fs::read(outside_jar).unwrap(), b"preserve");
    assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
}
