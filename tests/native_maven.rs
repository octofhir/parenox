use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use zip::{ZipWriter, write::SimpleFileOptions};

const RELEASE: &str = "1.2.3";
const CORE_DEPENDENCY: &str = "<dependencies><dependency>\
    <groupId>org.clojure</groupId><artifactId>clojure</artifactId>\
    <version>1.11.1</version></dependency></dependencies>";

struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "parenox native Maven {name} {}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        let workspace = Self(path);
        fs::create_dir(workspace.0.join("empty")).unwrap();
        fs::create_dir_all(workspace.repo(".m2/repository")).unwrap();
        workspace.file("entry.clj", "(prn :unexpected)");
        workspace.file(
            "with-lib.clj",
            "(ns demo.consumer (:require [demo.units.helpers :as lib]))\n(prn (lib/change 37))",
        );
        workspace
    }

    fn file(&self, name: &str, body: &str) {
        fs::write(self.0.join(name), body).unwrap();
    }

    fn repo(&self, name: &str) -> PathBuf {
        self.0.join("home").join(name)
    }

    fn install(&self, repo: &Path, pom_group: &str, dependencies: &str) -> (PathBuf, PathBuf) {
        let directory = repo.join("demo/units/helpers").join(RELEASE);
        fs::create_dir_all(&directory).unwrap();
        let jar = directory.join(format!("helpers-{RELEASE}.jar"));
        let mut archive = ZipWriter::new(fs::File::create(&jar).unwrap());
        archive
            .start_file("demo/units/helpers.cljc", SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(
                b"(ns demo.units.helpers)\n\
                  (defn change [n] #?(:clj (+ n 5) :cljs 0))\n",
            )
            .unwrap();
        archive.finish().unwrap();

        let pom = directory.join(format!("helpers-{RELEASE}.pom"));
        fs::write(
            &pom,
            format!(
                r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
                     <modelVersion>4.0.0</modelVersion>
                     <groupId>{pom_group}</groupId>
                     <artifactId>helpers</artifactId>
                     <version>{RELEASE}</version>
                     {dependencies}
                   </project>"#
            ),
        )
        .unwrap();
        (jar, pom)
    }

    fn cli(&self, command: &[&str], args: &[&str]) -> Output {
        let empty = self.0.join("empty");
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&empty)
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env("PATH", empty)
            .args(command)
            .arg("--project")
            .arg(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cli(&["run", "--backend", "parenox"], args)
    }

    fn fetch(&self, args: &[&str]) -> Output {
        self.cli(&["deps", "fetch"], args)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn manifest(workspace: &Workspace, version: &str) {
    workspace.file(
        "deps.edn",
        &format!(
            r#"{{:mvn/repos {{"central" {{:url "file:/not-a-remote-repository"}}}}
                 :deps {{org.clojure/clojure {{:mvn/version "1.13.0-alpha11"}}
                         demo.units/helpers {{:mvn/version "{version}"}}}}}}"#
        ),
    );
}

fn assert_usage_error(output: &Output, expected: &str) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("deps.edn:") && error.contains(expected),
        "{error}"
    );
    error.into_owned()
}

#[test]
fn reports_an_invalid_script_before_resolving_its_dependencies() {
    let workspace = Workspace::new("invalid script");
    manifest(&workspace, RELEASE);
    workspace.file("data.edn", "{:data true}");

    for (script, message) in [
        ("data.edn", "expects a .clj or .cljc file"),
        ("missing.clj", "missing.clj: expected a script file"),
    ] {
        for args in [[script].as_slice(), ["--offline", script].as_slice()] {
            let output = workspace.run(args);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(message), "{stderr}");
            assert!(!stderr.contains("cached Maven"), "{stderr}");
        }
    }
    assert!(!workspace.repo(".m2/repository/demo").exists());
}

#[test]
fn runs_a_cached_maven_source_jar_without_a_java_environment() {
    let workspace = Workspace::new("default cache");
    workspace.file(
        "deps.edn",
        r#"{:mvn/repos :not-a-repository-map
            :deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}
                   demo.units/helpers {:mvn/version "1.2.3"}}}"#,
    );
    workspace.install(&workspace.repo(".m2/repository"), "demo.units", "");

    for args in [
        ["with-lib.clj"].as_slice(),
        ["--offline", "with-lib.clj"].as_slice(),
    ] {
        let output = workspace.run(args);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(output.stdout, b"42\n");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
    let fetch = workspace.fetch(&[]);
    assert_eq!(fetch.status.code(), Some(0), "{fetch:?}");
    assert_eq!(fetch.stdout, b"Fetched 0 Maven artifact(s)\n");
    assert!(fetch.stderr.is_empty(), "{fetch:?}");
}

#[test]
fn reads_selected_alias_from_a_project_relative_cache_and_uses_builtin_core() {
    let workspace = Workspace::new("alternate cache");
    workspace.file(
        "deps.edn",
        r#"{:mvn/local-repo "build/cache"
            :aliases {:helpers {:extra-deps {demo.units/helpers {:mvn/version "1.2.3"}}}}}"#,
    );
    workspace.install(
        &workspace.0.join("build/cache"),
        "demo.units",
        CORE_DEPENDENCY,
    );

    let absent = workspace.run(&["with-lib.clj"]);
    assert_eq!(absent.status.code(), Some(1), "{absent:?}");
    assert!(
        String::from_utf8_lossy(&absent.stderr)
            .contains("Cannot find namespace demo.units.helpers"),
        "{absent:?}"
    );
    let output = workspace.run(&["--alias", "helpers", "with-lib.clj"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"42\n");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn requires_both_cached_files_and_matching_pom_coordinates() {
    let workspace = Workspace::new("missing or mismatched");
    manifest(&workspace, RELEASE);
    let repo = workspace.repo(".m2/repository");
    let (jar, pom) = workspace.install(&repo, "demo.units", "");
    fs::remove_file(&pom).unwrap();
    assert_usage_error(&workspace.run(&["entry.clj"]), "expected an HTTPS URL");
    assert!(!pom.exists());
    let missing_pom = assert_usage_error(
        &workspace.run(&["--offline", "entry.clj"]),
        "missing cached Maven POM",
    );
    assert!(missing_pom.contains("helpers-1.2.3.pom"), "{missing_pom}");

    workspace.install(&repo, "demo.units", "");
    fs::remove_file(&jar).unwrap();
    assert_usage_error(&workspace.run(&["entry.clj"]), "expected an HTTPS URL");
    assert!(!jar.exists());
    let missing_jar = assert_usage_error(
        &workspace.run(&["--offline", "entry.clj"]),
        "missing cached Maven JAR",
    );
    assert!(missing_jar.contains("helpers-1.2.3.jar"), "{missing_jar}");

    workspace.install(&repo, "different.group", "");
    assert_usage_error(
        &workspace.run(&["entry.clj"]),
        "POM coordinates do not match",
    );
}

#[test]
fn rejects_non_core_transitive_dependencies_even_when_cached() {
    let workspace = Workspace::new("transitive");
    manifest(&workspace, RELEASE);
    let repo = workspace.repo(".m2/repository");
    workspace.install(
        &repo,
        "demo.units",
        "<dependencies><dependency><groupId>demo</groupId>\
         <artifactId>base</artifactId><version>1.0</version></dependency></dependencies>",
    );
    // The rejection is about the dependency model, not cache availability.
    let base = repo.join("demo/base/1.0");
    fs::create_dir_all(&base).unwrap();
    let mut jar = ZipWriter::new(fs::File::create(base.join("base-1.0.jar")).unwrap());
    jar.start_file("demo/base.clj", SimpleFileOptions::default())
        .unwrap();
    jar.write_all(b"(ns demo.base)").unwrap();
    jar.finish().unwrap();
    fs::write(
        base.join("base-1.0.pom"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>\
         <artifactId>base</artifactId><version>1.0</version></project>",
    )
    .unwrap();
    assert_usage_error(
        &workspace.run(&["entry.clj"]),
        "Unsupported transitive Maven dependency demo/base 1.0 in demo.units/helpers 1.2.3",
    );
}

#[test]
fn rejects_non_release_versions_without_loading_the_script() {
    let workspace = Workspace::new("release versions");
    for version in [
        "1.2.3-SNAPSHOT",
        "1.2.3-20260203.040506-1",
        "[1.0,2.0)",
        "LATEST",
        "RELEASE",
        "../1.0",
    ] {
        manifest(&workspace, version);
        let output = workspace.run(&["entry.clj"]);
        let error = assert_usage_error(&output, "fixed release version");
        assert!(
            error.contains(&format!("demo.units/helpers {version}")),
            "{error}"
        );
    }
}

#[test]
fn fetch_uses_the_same_aliases_local_roots_and_cache_as_native_run() {
    let workspace = Workspace::new("fetch aliases and local roots");
    fs::create_dir(workspace.0.join("local")).unwrap();
    workspace.file(
        "deps.edn",
        r#"{:mvn/local-repo "build/cache"
            :mvn/repos {"central" {:url "file:/not-a-remote-repository"}}
            :aliases {:helpers {:extra-deps {demo.units/local {:local/root "local"}}}}}"#,
    );
    workspace.file(
        "local/deps.edn",
        r#"{:deps {demo.units/helpers {:mvn/version "1.2.3"}}}"#,
    );

    let fetch = workspace.fetch(&[]);
    assert_eq!(fetch.status.code(), Some(0), "{fetch:?}");
    assert_eq!(fetch.stdout, b"Fetched 0 Maven artifact(s)\n");
    assert!(!workspace.0.join("build").exists());
    assert_usage_error(
        &workspace.fetch(&["--alias", "helpers"]),
        "expected an HTTPS URL",
    );
    assert_usage_error(
        &workspace.run(&["--alias", "helpers", "with-lib.clj"]),
        "expected an HTTPS URL",
    );
    assert!(!workspace.0.join("build").exists());

    workspace.install(
        &workspace.0.join("build/cache"),
        "demo.units",
        CORE_DEPENDENCY,
    );
    // The non-HTTPS URL never gets used or validated when no request is needed.
    let fetch = workspace.fetch(&["--alias", "helpers"]);
    assert_eq!(fetch.status.code(), Some(0), "{fetch:?}");
    assert_eq!(fetch.stdout, b"Fetched 0 Maven artifact(s)\n");
    assert!(fetch.stderr.is_empty(), "{fetch:?}");
    let run = workspace.run(&["--alias", "helpers", "with-lib.clj"]);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert_eq!(run.stdout, b"42\n");
}

#[test]
fn offline_run_does_not_consult_repositories_and_fetch_does_not_replace_a_bad_cache_pair() {
    let workspace = Workspace::new("offline and already cached");
    workspace.file(
        "deps.edn",
        r#"{:mvn/repos :not-a-repository-map
            :deps {demo.units/helpers {:mvn/version "1.2.3"}}}"#,
    );
    assert_usage_error(&workspace.run(&["entry.clj"]), ":mvn/repos must be a map");
    assert_usage_error(
        &workspace.run(&["--offline", "entry.clj"]),
        "missing cached Maven JAR",
    );

    let (jar, pom) = workspace.install(&workspace.repo(".m2/repository"), "different.group", "");
    let existing = (fs::read(&jar).unwrap(), fs::read(&pom).unwrap());
    assert_usage_error(&workspace.fetch(&[]), "POM coordinates do not match");
    assert_eq!((fs::read(jar).unwrap(), fs::read(pom).unwrap()), existing,);
}
