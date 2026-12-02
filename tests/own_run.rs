use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::Duration;

use parenox_runtime::Engine;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const CLOSURES: &str = include_str!("fixtures/native-closures.clj");
const CLOSURES_OUTPUT: &str = concat!(
    "[12 \"outer\" \"inner\" true false]\n",
    "[3000 10 {:answer 42}]\n3\n",
    ":target\n:argument-one\n:argument-two\n[:callee 1 2]\n8\n"
);
const MAIN_OUTPUT: &str = concat!(
    ":loaded-base\n",
    "[:load \"demo/entry_point.cljc\" (\"two words\" \"--flag\")]\n",
    "[:main 18 \"two words\" \"--flag\" (\"two words\" \"--flag\") \"NO_SOURCE_PATH\"]\n"
);

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("parenox own run {name} {}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("empty")).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn jar(
        &self,
        name: &str,
        entries: &[(&str, &[u8])],
        compression: CompressionMethod,
    ) -> PathBuf {
        let path = self.0.join(name);
        let mut archive = ZipWriter::new(fs::File::create(&path).unwrap());
        let options = SimpleFileOptions::default().compression_method(compression);
        for &(name, bytes) in entries {
            archive.start_file(name, options).unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
        path
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(self.0.join("empty"))
            .env_clear()
            .env("PATH", self.0.join("empty"))
            .args(["run", "--backend", "parenox", "--project"])
            .arg(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

fn multi_file_project(name: &str) -> Project {
    let project = Project::new(name);
    for (name, source) in [
        ("main.clj", include_str!("fixtures/native-project/main.clj")),
        (
            "src/demo/calculator.clj",
            include_str!("fixtures/native-project/src/demo/calculator.clj"),
        ),
        (
            "src/demo/base_math.cljc",
            include_str!("fixtures/native-project/src/demo/base_math.cljc"),
        ),
    ] {
        project.file(name, source);
    }
    project
}

#[test]
fn loads_explicit_namespaces_once_and_resolves_aliases_inside_closures() {
    let project = multi_file_project("local namespaces");
    let native = project.run(&["--src-path", "src", "main.clj"]);
    assert!(native.status.success(), "{native:?}");
    assert!(native.stderr.is_empty(), "{native:?}");
    assert_eq!(
        native.stdout,
        b":loaded-base\n[9 9 :demo.base-math/result :demo.calculator/result]\n"
    );
    let missing = project.run(&["main.clj"]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(missing.stdout.is_empty(), "{missing:?}");
    let error = String::from_utf8_lossy(&missing.stderr);
    assert!(error.contains("main.clj:2:"), "{error}");
    assert!(
        error.contains("Cannot find namespace demo.calculator"),
        "{error}"
    );
}

#[test]
#[ignore = "requires the Clojure CLI and pinned JVM Clojure"]
fn multi_file_project_matches_the_pinned_jvm() {
    let project = multi_file_project("JVM local namespace parity");
    project.file(
        "deps.edn",
        &format!("{{:paths [\"src\"] {}", &include_str!("../deps.edn")[1..]),
    );
    let own = project.run(&["main.clj"]);
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&project.0)
        .args(["run", "main.clj"])
        .output()
        .unwrap();
    assert!(jvm.status.success(), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stderr, jvm.stderr);
}

fn manifest_project(name: &str) -> Project {
    let project = multi_file_project(name);
    for (name, source) in [
        ("deps.edn", include_str!("fixtures/native-project/deps.edn")),
        (
            "deps-main.clj",
            include_str!("fixtures/native-project/deps-main.clj"),
        ),
        (
            "dev/demo/dev.clj",
            include_str!("fixtures/native-project/dev/demo/dev.clj"),
        ),
        (
            "dev/demo/entry_point.cljc",
            include_str!("fixtures/native-project/dev/demo/entry_point.cljc"),
        ),
        (
            "libs/extra/deps.edn",
            include_str!("fixtures/native-project/libs/extra/deps.edn"),
        ),
        (
            "libs/extra/src/demo/extra.clj",
            include_str!("fixtures/native-project/libs/extra/src/demo/extra.clj"),
        ),
        (
            "libs/shared/deps.edn",
            include_str!("fixtures/native-project/libs/shared/deps.edn"),
        ),
        (
            "libs/shared/src/demo/shared.cljc",
            include_str!("fixtures/native-project/libs/shared/src/demo/shared.cljc"),
        ),
    ] {
        project.file(name, source);
    }
    project
}

#[test]
fn reads_the_manifest_by_default_but_explicit_source_roots_bypass_it() {
    let project = multi_file_project("manifest lookup");
    project.file("deps.edn", "{");
    let broken = project.run(&["main.clj"]);
    assert_eq!(broken.status.code(), Some(2), "{broken:?}");
    assert!(broken.stdout.is_empty(), "{broken:?}");
    assert!(
        String::from_utf8_lossy(&broken.stderr).contains("deps.edn:1:"),
        "{broken:?}"
    );

    let explicit = project.run(&["--src-path", "src", "main.clj"]);
    assert!(explicit.status.success(), "{explicit:?}");
    assert!(explicit.stderr.is_empty(), "{explicit:?}");
    assert_eq!(
        explicit.stdout,
        b":loaded-base\n[9 9 :demo.base-math/result :demo.calculator/result]\n"
    );
}

#[test]
fn loads_edn_paths_aliases_and_transitive_local_libs_without_java() {
    let project = manifest_project("native deps fixture");
    let own = project.run(&["--alias", "dev", "deps-main.clj"]);
    assert!(own.status.success(), "{own:?}");
    assert_eq!(own.stdout, b":loaded-base\n18\n");
    assert!(own.stderr.is_empty(), "{own:?}");

    let unselected = project.run(&["deps-main.clj"]);
    assert_eq!(unselected.status.code(), Some(1), "{unselected:?}");
    let error = String::from_utf8_lossy(&unselected.stderr);
    assert!(error.contains("Cannot find namespace demo.dev"), "{error}");
}

#[test]
#[ignore = "requires the Clojure CLI and pinned JVM Clojure"]
fn native_deps_project_matches_the_pinned_jvm() {
    let project = manifest_project("JVM deps parity");
    let own = project.run(&["--alias", "dev", "deps-main.clj"]);
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&project.0)
        .args(["run", "--alias", "dev", "deps-main.clj"])
        .output()
        .unwrap();
    assert!(jvm.status.success(), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stderr, jvm.stderr);
}

#[test]
fn runs_a_namespace_main_with_automatic_manifest_paths_and_positional_arguments() {
    let project = manifest_project("main namespace");
    let result = project.run(&[
        "--alias",
        "dev",
        "--main",
        "demo.entry-point",
        "--",
        "two words",
        "--flag",
    ]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, MAIN_OUTPUT.as_bytes());
    assert!(result.stderr.is_empty(), "{result:?}");

    let missing_alias = project.run(&["--main", "demo.entry-point"]);
    assert_eq!(missing_alias.status.code(), Some(1), "{missing_alias:?}");
    assert!(missing_alias.stdout.is_empty(), "{missing_alias:?}");
    assert!(
        String::from_utf8_lossy(&missing_alias.stderr)
            .contains("Cannot find namespace demo.entry-point"),
        "{missing_alias:?}"
    );
}

#[test]
fn runs_the_last_main_alias_with_defaults_before_cli_arguments() {
    let project = Project::new("alias main");
    project.file(
        "deps.edn",
        r#"{:paths []
            :aliases
            {:paths-and-old-main {:extra-paths ["app"] :main-opts ["-e" "(prn :old)"]}
             :run {:main-opts ["-m" "demo.app" "" "from alias"]}
             :paths-only {:extra-paths ["other"]}}}"#,
    );
    project.file(
        "app/demo/app.clj",
        "(ns demo.app) (defn -main [a b c d] (prn [a b c d *command-line-args*]))",
    );
    let output = project.run(&[
        "--alias",
        "paths-and-old-main",
        "--alias",
        ":run",
        "--alias",
        "paths-only",
        "--",
        "λ",
        "--flag",
    ]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        output.stdout,
        "[\"\" \"from alias\" \"λ\" \"--flag\" (\"\" \"from alias\" \"λ\" \"--flag\")]\n"
            .as_bytes()
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn dispatches_private_archived_main_after_combining_alias_and_cli_arguments() {
    let project = Project::new("multi-arity alias main");
    project.file(
        "deps.edn",
        r#"{:paths []
            :deps {demo/app {:local/root "app.jar"}}
            :aliases {:app {:main-opts ["-m" "demo.app" "from alias"]}}}"#,
    );
    project.jar(
        "app.jar",
        &[(
            "demo/app.clj",
            br#"(ns demo.app)
(prn [:load *command-line-args*])
(defn- -main
  ([] (prn [:zero *file*]))
  ([a b] (prn [:fixed a b *file*]))
  ([a b c & more] (prn [:rest a b c more *file*])))"#,
        )],
        CompressionMethod::Stored,
    );

    for (args, expected) in [
        (
            &["--main", "demo.app"][..],
            r#"[:load nil]
[:zero "NO_SOURCE_PATH"]
"#,
        ),
        (
            &["--alias", "app", "--", ""][..],
            r#"[:load ("from alias" "")]
[:fixed "from alias" "" "NO_SOURCE_PATH"]
"#,
        ),
        (
            &["--alias", "app", "--", "", "--flag"][..],
            r#"[:load ("from alias" "" "--flag")]
[:rest "from alias" "" "--flag" nil "NO_SOURCE_PATH"]
"#,
        ),
        (
            &["--alias", "app", "--", "", "--flag", "λ"][..],
            r#"[:load ("from alias" "" "--flag" "λ")]
[:rest "from alias" "" "--flag" ("λ") "NO_SOURCE_PATH"]
"#,
        ),
    ] {
        let output = project.run(args);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        assert_eq!(output.stdout, expected.as_bytes(), "{args:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    }

    let wrong = project.run(&["--alias", "app"]);
    assert_eq!(wrong.status.code(), Some(1), "{wrong:?}");
    assert_eq!(wrong.stdout, b"[:load (\"from alias\")]\n");
    let error = String::from_utf8_lossy(&wrong.stderr);
    assert!(error.contains("app.jar!/demo/app.clj"), "{error}");
    assert!(
        error.contains("Wrong number of args (1) passed to: -main"),
        "{error}"
    );
}

#[test]
fn rejects_unsupported_alias_entry_points_before_resolving_dependencies() {
    let project = Project::new("alias entry selection");
    project.file(
        "deps.edn",
        r#"{:mvn/local-repo "repository"
            :mvn/repos {"central" {:url "file:/unused"}}
            :deps {example/missing {:mvn/version "1.2.3"}}
            :aliases {:paths-only {:extra-paths ["app"]}
                      :run {:main-opts ["-m" "demo.app"]}
                      :expressions {:main-opts ["-e" "(prn :unexpected)"]}
                      :missing-ns {:main-opts ["-m"]}
                      :bad-ns {:main-opts ["-m" "demo/app"]}
                      :bad-args {:main-opts ["-m" "demo.app" 3]}
                      :not-a-vector {:main-opts ("-m" "demo.app")}}}"#,
    );
    project.file("script.clj", "(prn :unexpected)");
    for args in [
        &["--alias", "paths-only"][..],
        &["--alias", "run", "--alias", "expressions"],
        &["--alias", "missing-ns"],
        &["--alias", "bad-ns"],
        &["--alias", "bad-args"],
        &["--alias", "not-a-vector"],
        &["--alias", "run", "script.clj"],
        &["--alias", "run", "--main", "demo.other"],
    ] {
        let output = project.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(":main-opts"), "{args:?}: {error}");
        assert!(!error.contains("example/missing"), "{args:?}: {error}");
    }
    assert!(!project.0.join("repository").exists());
}

#[test]
#[ignore = "requires the Clojure CLI and pinned JVM Clojure"]
fn namespace_main_matches_the_pinned_jvm() {
    let project = manifest_project("JVM namespace main");
    for (args, code) in [(&["--", "two words", "--flag"][..], 0), (&[][..], 1)] {
        let args = [&["--alias", "dev", "--main", "demo.entry-point"], args].concat();
        let own = project.run(&args);
        let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&project.0)
            .arg("run")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(jvm.status.code(), Some(code), "{jvm:?}");
        assert_eq!(own.status, jvm.status, "{own:?}");
        assert_eq!(own.stdout, jvm.stdout);
        if code == 0 {
            assert_eq!(own.stderr, jvm.stderr);
        } else {
            assert!(String::from_utf8_lossy(&own.stderr).contains("Wrong number of args (0)"));
            assert!(String::from_utf8_lossy(&jvm.stderr).contains("Wrong number of args (0)"));
        }
    }
}

#[test]
fn reports_invalid_main_targets_and_execution_locations() {
    let project = Project::new("main namespace failures");
    project.file("src/demo/not_main.clj", "(ns demo.not-main) (def value 42)");
    project.file(
        "src/demo/not_callable.clj",
        "(ns demo.not-callable) (def -main 42)",
    );
    project.file(
        "src/demo/wrong_ns.clj",
        "(ns demo.different) (prn :unexpected)",
    );
    project.file(
        "src/demo/wrong_arity.clj",
        "(ns demo.wrong-arity) (defn -main [x] (prn x))",
    );
    project.file(
        "src/demo/failure.clj",
        "(ns demo.failure)\n(defn -main []\n  (inc nil))",
    );
    for (name, code, message) in [
        ("demo/not-main", 2, "Expected a local Clojure namespace"),
        ("nil", 2, "Expected a local Clojure namespace"),
        ("demo.missing", 1, "Cannot find namespace demo.missing"),
        (
            "demo.not-main",
            1,
            "Namespace demo.not-main needs a -main function",
        ),
        (
            "demo.not-callable",
            1,
            "Namespace demo.not-callable needs a -main function",
        ),
        (
            "demo.wrong-ns",
            1,
            "Expected namespace demo.wrong-ns, found demo.different",
        ),
        (
            "demo.wrong-arity",
            1,
            "Wrong number of args (0) passed to: -main",
        ),
        ("demo.failure", 1, "src/demo/failure.clj:3:3: Expected Long"),
    ] {
        let result = project.run(&["--src-path", "src", "--main", name]);
        assert_eq!(result.status.code(), Some(code), "{name}: {result:?}");
        assert!(result.stdout.is_empty(), "{name}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(message), "{name}: {error}");
    }
}

#[test]
fn observes_the_run_deadline_inside_namespace_main() {
    let project = Project::new("main namespace deadline");
    project.file(
        "src/demo/main.clj",
        "(ns demo.main) (defn -main [] (recur))",
    );
    let result = project.run(&[
        "--src-path",
        "src",
        "--timeout-ms",
        "25",
        "--main",
        "demo.main",
    ]);
    assert_eq!(result.status.code(), Some(124), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("timed out"),
        "{result:?}"
    );
}

#[test]
fn validates_effective_deps_after_selected_alias_composition() {
    let project = Project::new("effective native deps");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (prn lib/source)",
    );
    project.file("local/deps.edn", "{:paths [\"sources\"]}");
    project.file(
        "local/sources/demo/lib.clj",
        "(ns demo.lib) (def source :local)",
    );
    project.file("override/deps.edn", "{:paths [\"src\"]}");
    project.file(
        "override/src/demo/lib.clj",
        "(ns demo.lib) (def source :override)",
    );
    project.file(
        "deps.edn",
        r#"{:paths []
            :deps {demo/lib {:mvn/version "0.0.0"}}
            :aliases
            {:portable {:extra-deps {demo/lib {:local/root "local"}}}
             :replace {:replace-deps {demo/lib {:local/root "local"}}}
             :override {:extra-deps {demo/lib {:local/root "override"}}}
             :unused {:extra-deps {demo/unavailable {:git/url "https://example.invalid/repo" :git/sha "abc"}}}}}"#,
    );
    let base = project.run(&["main.clj"]);
    assert_eq!(base.status.code(), Some(2), "{base:?}");
    assert!(
        String::from_utf8_lossy(&base.stderr).contains("Maven cache is not configured"),
        "{base:?}"
    );
    for (aliases, expected) in [
        (&["--alias", "portable"][..], &b":local\n"[..]),
        (&["--alias", ":replace"][..], &b":local\n"[..]),
        (
            &["--alias", "replace", "--alias", "override"][..],
            &b":override\n"[..],
        ),
    ] {
        let output = project.run(&[aliases, &["main.clj"]].concat());
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected);
    }
}

#[test]
fn rejects_unsupported_manifest_dependencies_before_script_effects() {
    let project = Project::new("unsupported native deps");
    project.file("main.clj", "(prn :unexpected)");
    project.file("lib.bin", "");
    for (manifest, args, expected) in [
        (
            "{:deps {test/lib {:git/url \"https://example.invalid/repo\" :git/sha \"abc\"}}}",
            &["main.clj"][..],
            "Unsupported native dependency test/lib",
        ),
        (
            "{:deps {org.clojure/clojure {:mvn/version \"1.12.0\"}}}",
            &["main.clj"],
            "Unsupported native dependency org.clojure/clojure",
        ),
        (
            "{:deps {org.clojure/clojure {:mvn/version \"1.13.0-alpha11\" :exclusions [foo/bar]}}}",
            &["main.clj"],
            "Unsupported native dependency org.clojure/clojure",
        ),
        (
            "{:deps {test/lib {:local/root \"lib.bin\"}}}",
            &["main.clj"],
            "must be a source directory",
        ),
        (
            "{:deps {test/lib {:local/root \"local\" :deps/manifest :pom}}}",
            &["main.clj"],
            "Unsupported native dependency test/lib",
        ),
        (
            "{:aliases {:dev {:classpath-overrides {test/lib \"src\"}}}}",
            &["--alias", "dev", "main.clj"],
            "does not support alias setting :classpath-overrides",
        ),
    ] {
        project.file("deps.edn", manifest);
        let result = project.run(args);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("deps.edn:1:") && error.contains(expected),
            "{error}"
        );
    }
}

#[test]
fn rejects_cycles_and_conflicting_roots_in_the_local_dependency_graph() {
    let project = Project::new("cyclic native deps");
    project.file("main.clj", "(prn :unexpected)");
    project.file(
        "deps.edn",
        "{:deps {demo/a {:local/root \"a\"} demo/b {:local/root \"b\"}}}",
    );
    project.file("a/deps.edn", "{:deps {demo/b {:local/root \"../b\"}}}");
    project.file("b/deps.edn", "{:deps {demo/a {:local/root \"../a\"}}}");
    let cycle = project.run(&["main.clj"]);
    assert_eq!(cycle.status.code(), Some(2), "{cycle:?}");
    let error = String::from_utf8_lossy(&cycle.stderr);
    assert!(
        error.contains("b/deps.edn:1:") && error.contains("Cyclic local dependency demo/a"),
        "{error}"
    );

    project.file("b/deps.edn", "{}");
    project.file("a/deps.edn", "{:deps {demo/b {:local/root \"../b2\"}}}");
    project.file("b2/deps.edn", "{}");
    let conflict = project.run(&["main.clj"]);
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");
    let error = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        error.contains("Conflicting local roots for demo/b"),
        "{error}"
    );
}

#[test]
fn orders_manifest_roots_before_local_libs_and_direct_libs_before_transitive_libs() {
    let project = Project::new("native dependency root precedence");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (prn lib/source)",
    );
    project.file(
        "deps.edn",
        "{:paths [\"project\"] :deps {demo/a {:local/root \"a\"} demo/b {:local/root \"b\"}}}",
    );
    project.file(
        "a/deps.edn",
        "{:paths [\"src\"] :deps {demo/shared {:local/root \"../shared\"}}}",
    );
    project.file("b/deps.edn", "{:paths [\"src\"]}");
    project.file("shared/deps.edn", "{:paths [\"src\"]}");
    project.file(
        "shared/src/demo/lib.clj",
        "(ns demo.lib) (def source :transitive)",
    );
    project.file("b/src/demo/lib.clj", "(ns demo.lib) (def source :direct-b)");

    let direct = project.run(&["main.clj"]);
    assert!(direct.status.success(), "{direct:?}");
    assert_eq!(direct.stdout, b":direct-b\n");
    project.file("a/src/demo/lib.clj", "(ns demo.lib) (def source :direct-a)");
    let same_depth = project.run(&["main.clj"]);
    assert!(same_depth.status.success(), "{same_depth:?}");
    assert_eq!(same_depth.stdout, b":direct-a\n");
    project.file(
        "project/demo/lib.clj",
        "(ns demo.lib) (def source :project)",
    );
    let project_sources = project.run(&["main.clj"]);
    assert!(project_sources.status.success(), "{project_sources:?}");
    assert_eq!(project_sources.stdout, b":project\n");
}

#[test]
fn native_manifest_orders_same_depth_libs_by_namespace_before_name() {
    let project = Project::new("native library symbol precedence");
    project.file(
        "deps.edn",
        r#"{:paths [] :deps {vendor/counter {:local/root "first"}
                             vendor-extra/counter {:local/root "second"}}}"#,
    );
    project.file(
        "main.clj",
        "(ns demo.main (:require demo.choose)) (prn demo.choose/result)",
    );
    for (root, source) in [("first", ":first"), ("second", ":second")] {
        project.file(&format!("{root}/deps.edn"), r#"{:paths ["src"]}"#);
        project.file(
            &format!("{root}/src/demo/choose.clj"),
            &format!("(ns demo.choose) (def result {source})"),
        );
    }
    let output = project.run(&["--offline", "main.clj"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b":first\n");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn searches_for_clj_before_cljc_and_respects_root_order() {
    let project = Project::new("namespace precedence");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (prn lib/source)",
    );
    project.file("first/demo/lib.cljc", "(ns demo.lib) (def source :cljc)");
    project.file(
        "second/demo/lib.clj",
        "(ns demo.lib) (def source :second-clj)",
    );
    let first = project.run(&["--src-path", "first", "--src-path", "second", "main.clj"]);
    assert!(first.status.success(), "{first:?}");
    assert_eq!(first.stdout, b":second-clj\n");

    project.file(
        "first/demo/lib.clj",
        "(ns demo.lib) (def source :first-clj)",
    );
    let first = project.run(&["--src-path", "first", "--src-path", "second", "main.clj"]);
    assert!(first.status.success(), "{first:?}");
    assert_eq!(first.stdout, b":first-clj\n");
}

#[test]
fn runs_archived_main_and_source_only_dependencies_without_java() {
    let project = Project::new("source jar main");
    project.jar(
        "application.jar",
        &[
            ("demo/main__init.class", b"not a JVM class"),
            (
                "demo/main.cljc",
                br#"(ns demo.main (:require [demo.lib :as lib]))
(prn [:loaded *file*])
(defn -main [x] (prn [(lib/score #?(:clj 3 :default 100)) x]))"#,
            ),
            ("demo/lib.clj", b"(ns demo.lib) (defn score [x] (+ x 39))"),
        ],
        CompressionMethod::Deflated,
    );
    let output = project.run(&[
        "--src-path",
        "application.jar",
        "--main",
        "demo.main",
        "--",
        "λ",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        output.stdout,
        "[:loaded \"demo/main.cljc\"]\n[42 \"λ\"]\n".as_bytes()
    );

    project.jar(
        "class-only.jar",
        &[("demo/main__init.class", b"not a JVM class")],
        CompressionMethod::Stored,
    );
    let output = project.run(&["--src-path", "class-only.jar", "--main", "demo.main"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Cannot find namespace demo.main"),
        "{output:?}"
    );
}

#[test]
fn prefers_clj_globally_and_respects_directory_archive_order_for_same_extension() {
    let project = Project::new("mixed source precedence");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (prn lib/source)",
    );
    project.file(
        "src/demo/lib.cljc",
        "(ns demo.lib) (def source :directory-cljc)",
    );
    project.jar(
        "lib.jar",
        &[("demo/lib.clj", b"(ns demo.lib) (def source :jar-clj)")],
        CompressionMethod::Stored,
    );
    let directory_first = ["--src-path", "src", "--src-path", "lib.jar", "main.clj"];
    let output = project.run(&directory_first);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b":jar-clj\n");

    project.file(
        "src/demo/lib.clj",
        "(ns demo.lib) (def source :directory-clj)",
    );
    let output = project.run(&directory_first);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b":directory-clj\n");
    let output = project.run(&["--src-path", "lib.jar", "--src-path", "src", "main.clj"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b":jar-clj\n");
}

#[test]
fn rejects_bad_archive_members_instead_of_falling_through_to_later_roots() {
    let project = Project::new("source jar errors");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (prn :unexpected)",
    );
    project.file("fallback/demo/lib.clj", "(ns demo.lib)");
    project.file("broken.jar", "not a ZIP file");
    project.jar(
        "invalid-text.jar",
        &[("demo/lib.clj", b"\xff")],
        CompressionMethod::Stored,
    );
    let large = vec![b' '; 4 * 1024 * 1024 + 1];
    project.jar(
        "too-large.jar",
        &[("demo/lib.clj", &large)],
        CompressionMethod::Deflated,
    );
    let stored_source = b"(ns demo.lib) (def source :crc-payload)";
    let path = project.jar(
        "bad-crc.jar",
        &[("demo/lib.clj", stored_source)],
        CompressionMethod::Stored,
    );
    // Keep a valid central directory but corrupt the stored source payload.
    let mut bytes = fs::read(&path).unwrap();
    let offset = bytes
        .windows(stored_source.len())
        .position(|w| w == stored_source)
        .unwrap();
    bytes[offset + stored_source.len() - 3] ^= 1;
    fs::write(path, bytes).unwrap();

    for (name, error) in [
        ("broken.jar", "cannot open source jar"),
        ("invalid-text.jar", "archive source is not utf-8"),
        ("too-large.jar", "archive source exceeds 4194304 bytes"),
        ("bad-crc.jar", "checksum"),
    ] {
        let output = project.run(&["--src-path", name, "--src-path", "fallback", "main.clj"]);
        assert_eq!(output.status.code(), Some(1), "{name}: {output:?}");
        assert!(output.stdout.is_empty(), "{name}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("main.clj:1:")
                && stderr.contains(name)
                && stderr.to_lowercase().contains(error),
            "{name}: {stderr}"
        );
    }
}

#[test]
fn reports_source_spans_inside_archived_functions() {
    let project = Project::new("source jar location");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (lib/fail)",
    );
    project.jar(
        "lib.jar",
        &[(
            "demo/lib.clj",
            b"(ns demo.lib)\n(defn fail []\n  (inc nil))",
        )],
        CompressionMethod::Stored,
    );
    let output = project.run(&["--src-path", "lib.jar", "main.clj"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("lib.jar!/demo/lib.clj:3:3: Expected Long"),
        "{stderr}"
    );
}

#[test]
fn rejects_malformed_namespaces_before_running_their_bodies() {
    let project = Project::new("malformed namespaces");
    project.file("src/demo/lib.clj", "(ns demo.lib) (prn :should-not-load)");
    for (source, expected) in [
        (
            "(ns demo.main (:require [demo.lib :as lib]) (:import java.lang.Math))",
            "supports only :require and :refer-clojure",
        ),
        (
            "(ns demo.main (:require [demo.lib :refer [x]]))",
            "requires namespace, [namespace], or [namespace :as alias]",
        ),
        (
            "(ns demo.main (:require [..demo.lib :as lib]))",
            "requires a local namespace name",
        ),
        (
            "(ns demo.main (:require [demo.lib :as duplicate] [demo.other :as duplicate]))",
            "Alias duplicate already refers to demo.lib",
        ),
    ] {
        project.file("main.clj", source);
        let output = project.run(&["--src-path", "src", "main.clj"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{error}");
    }

    project.file("main.clj", "(ns demo.main (:require [demo.lib :as lib]))");
    for (source, expected) in [
        (
            "(prn :before-ns) (ns demo.lib)",
            "must begin with (ns demo.lib",
        ),
        (
            "(ns demo.wrong) (prn :after-ns)",
            "Expected namespace demo.lib, found demo.wrong",
        ),
        (
            "(ns demo.lib)\n(ns demo.other) (prn :after-ns)",
            "may declare ns only once",
        ),
    ] {
        project.file("src/demo/lib.clj", source);
        let output = project.run(&["--src-path", "src", "main.clj"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("src/demo/lib.clj:") && error.contains(expected),
            "{error}"
        );
    }
}

#[test]
fn reports_cycles_and_library_errors_at_the_require_site_or_definition() {
    let project = Project::new("require failures");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.a :as a])) (a/boom)",
    );
    project.file("src/demo/a.clj", "(ns demo.a (:require [demo.b :as b]))");
    project.file("src/demo/b.clj", "(ns demo.b (:require [demo.a :as a]))");
    let cycle = project.run(&["--src-path", "src", "main.clj"]);
    assert_eq!(cycle.status.code(), Some(1), "{cycle:?}");
    let error = String::from_utf8_lossy(&cycle.stderr);
    assert!(error.contains("src/demo/b.clj:1:"), "{error}");
    assert!(
        error.contains("demo.main -> demo.a -> demo.b -> demo.a"),
        "{error}"
    );

    project.file("src/demo/a.clj", "(ns demo.a)\n(defn boom [] (inc nil))");
    let execution = project.run(&["--src-path", "src", "main.clj"]);
    assert_eq!(execution.status.code(), Some(1), "{execution:?}");
    let error = String::from_utf8_lossy(&execution.stderr);
    assert!(error.contains("src/demo/a.clj:2:15"), "{error}");
    assert!(error.contains("Expected Long"), "{error}");
}

#[test]
fn observes_the_script_deadline_while_loading_a_dependency() {
    let project = Project::new("namespace deadline");
    project.file(
        "main.clj",
        "(ns demo.main (:require [demo.lib :as lib])) (prn :done)",
    );
    project.file(
        "src/demo/lib.clj",
        "(ns demo.lib) (loop [i 0] (if (< i 1) (recur i) i))",
    );
    let output = project.run(&["--src-path", "src", "--timeout-ms", "25", "main.clj"]);
    assert_eq!(output.status.code(), Some(124), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("timed out"),
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn does_not_follow_a_namespace_resource_outside_its_explicit_root() {
    let project = Project::new("escaped dependency");
    project.file("main.clj", "(ns demo.main (:require [demo.lib :as lib]))");
    let outside = project.file("private/lib.clj", "(ns demo.lib) (prn :outside)");
    let inside = project.0.join("src/demo");
    fs::create_dir_all(&inside).unwrap();
    std::os::unix::fs::symlink(outside, inside.join("lib.clj")).unwrap();
    let output = project.run(&["--src-path", "src", "main.clj"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("resolves outside source root"), "{error}");
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn runs_a_file_without_java_and_exposes_arguments_and_file_path() {
    let project = Project::new("streams");
    let script = project.file(
        "script with spaces.clj",
        r#"#!/usr/bin/env bb
(ns portable.script)
(def base 40)
(let [first-arg (first *command-line-args*)]
  (println "result" (+ base (count "🙂")) first-arg))
(prn clojure.core/*command-line-args*)
(println *file*)
:do-not-print-the-last-value"#,
    );
    let result = project.run(&["script with spaces.clj", "--", "two words", "-n"]);
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    assert!(result.stderr.is_empty(), "{result:?}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        format!(
            "result 42 two words\n(\"two words\" \"-n\")\n{}\n",
            script.canonicalize().unwrap().display()
        ),
    );
}

#[test]
fn runs_fixed_arity_closures_without_java() {
    let project = Project::new("closures");
    project.file("closures.clj", CLOSURES);
    let output = project.run(&["closures.clj"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, CLOSURES_OUTPUT.as_bytes());
    assert!(output.stderr.is_empty(), "{output:?}");
}

const OVERLOADS: &str = include_str!("fixtures/native-overloads.clj");
const OVERLOAD_ARGS: &[&str] = &["overloads.clj", "--", "two words", "λ🙂"];

#[test]
fn runs_overloaded_closures_without_java() {
    let project = Project::new("overloaded closures");
    project.file("overloads.clj", OVERLOADS);
    let output = project.run(OVERLOAD_ARGS);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        "[:seed [:seed \"two words\"] [:seed \"two words\" (\"two words\" \"λ🙂\")] [:fast \"two words\"]]\n".as_bytes()
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
#[ignore = "requires the Clojure CLI and pinned JVM Clojure"]
fn overloaded_closures_match_the_pinned_jvm() {
    let project = Project::new("JVM overload parity");
    project.file("deps.edn", include_str!("../deps.edn"));
    project.file("overloads.clj", OVERLOADS);
    let own = project.run(OVERLOAD_ARGS);
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&project.0)
        .arg("run")
        .args(OVERLOAD_ARGS)
        .output()
        .unwrap();
    assert!(jvm.status.success(), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stderr, jvm.stderr);
}

#[test]
fn function_boundaries_fail_explicitly() {
    let project = Project::new("function boundaries");
    for (source, expected, printed) in [
        (
            "((fn [x] x) (prn :first) (prn :second))",
            "Wrong number of args (2)",
            ":first\n:second\n",
        ),
        (
            "(defn swap [& xs extra] xs)",
            "requires exactly one rest parameter",
            "",
        ),
        (
            "(fn [x & xs] (recur x))",
            "Mismatched argument count to recur, expected: 2 args, got: 1",
            "",
        ),
        (
            "(defn select ([x] x) ([y] y))",
            "Can't have 2 overloads with same arity",
            "",
        ),
        (
            "(defn select ([x & more] x) ([x y] y))",
            "Can't have fixed arity function with more params than variadic function",
            "",
        ),
        (
            "(fn [x] {:pre [(number? x)]} x)",
            "does not support function pre/post",
            "",
        ),
        (
            "(fn* [[x :as xs]] x)",
            "requires simple symbol parameters",
            "",
        ),
        (
            "(fn [] (java.time.LocalDate/now))",
            "Unsupported function or macro: java.time.LocalDate/now",
            "",
        ),
        (
            "(fn [x] (+ 1 (recur x)))",
            "Can only recur from tail position",
            "",
        ),
        (
            "(fn [x] (if false (recur) x))",
            "Mismatched argument count to recur",
            "",
        ),
        ("((fn again [] (again)))", "Parenox call depth limit", ""),
        (
            "(loop [f nil i 0] (if (< i 200) (recur (fn [] f) (inc i)) i))",
            "Parenox value nesting limit",
            "",
        ),
    ] {
        project.file("unsupported.clj", source);
        let output = project.run(&["unsupported.clj"]);
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert_eq!(output.stdout, printed.as_bytes(), "{source}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{source}: {output:?}"
        );
    }
}

#[test]
#[ignore = "requires the Clojure CLI and pinned JVM Clojure"]
fn closures_match_the_pinned_jvm() {
    let project = Project::new("JVM closure parity");
    project.file("deps.edn", include_str!("../deps.edn"));
    project.file("closures.clj", CLOSURES);
    let own = project.run(&["closures.clj"]);
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&project.0)
        .args(["run", "closures.clj"])
        .output()
        .unwrap();
    assert!(jvm.status.success(), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stderr, jvm.stderr);
}

#[test]
fn loads_portable_conditionals_only_in_cljc_and_binds_empty_args_to_nil() {
    let project = Project::new("conditional");
    let source =
        "(prn [*command-line-args* (first *command-line-args*) #?(:clj :clojure :default :other)])";
    project.file("script.cljc", source);
    project.file("script.clj", source);
    let ok = project.run(&["script.cljc"]);
    assert!(ok.status.success(), "{ok:?}");
    assert_eq!(ok.stdout, b"[nil nil :clojure]\n");
    assert!(ok.stderr.is_empty(), "{ok:?}");
    let failed = project.run(&["script.clj"]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert!(failed.stdout.is_empty(), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("script.clj:1:"));
}

#[test]
fn preserves_stdout_before_an_error_and_reports_its_source_location() {
    let project = Project::new("errors");
    project.file(
        "unsupported.clj",
        "(println \"before\")\n  (require 'clojure.set)\n(println \"after\")",
    );
    project.file(
        "malformed.clj",
        "(println \"before\")\n)\n(println \"after\")",
    );
    for (name, location) in [("unsupported.clj", ":2:4"), ("malformed.clj", ":2:1")] {
        let result = project.run(&[name]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(result.stdout, b"before\n");
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(log.contains(&format!("{name}{location}")), "{log}");
    }
}

#[test]
fn rejects_options_that_require_an_external_runtime() {
    let project = Project::new("selections");
    for (args, expected) in [
        (&[][..], "requires a script, --main NAMESPACE or an alias"),
        (&["missing.clj"][..], "expected a script file"),
        (&["script.edn"][..], "expects a .clj or .cljc file"),
        (
            &["--cljrs", "cljrs", "script.clj"][..],
            "does not accept external runtime",
        ),
    ] {
        let result = project.run(args);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
    }
}

#[test]
fn looks_up_nested_collections_without_confusing_nil_false_and_missing() {
    let project = Project::new("lookup");
    project.file(
        "script.clj",
        r#"(let [config {:flags [false nil] nil :nil-key}]
  (prn [(get config nil) (get config :absent :fallback)
        (get-in config [:flags 1] :fallback)
        (get-in config '(:flags 0) :fallback)
        (get-in config [:flags 1 :nested] :fallback)
        (contains? config :flags) (contains? config :absent)
        (get [false] 4294967296 :fallback)
        (contains? [nil] 4294967296)
        (contains? [nil] 2147483648)
        (contains? [nil] "0")
        (contains? "🙂" 1) (contains? "🙂" 2)]))
(prn (get '(:not-indexed) 0 :fallback)
     (get-in :root [] :fallback)
     (get-in :root nil :fallback))
(prn (get {:k nil} :k (do (prn :computed-default) :unused)))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        result.stdout,
        b"[:nil-key :fallback nil false :fallback true false false true false false true false]\n:fallback :root :root\n:computed-default\nnil\n",
    );
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn reports_unsupported_lookup_operations_at_the_call() {
    let project = Project::new("unsupported lookup");
    for (name, form, message) in [
        (
            "char.clj",
            r#"(get "abc" 0 :fallback)"#,
            "Character results",
        ),
        (
            "list.clj",
            "(contains? '(1 2) 0)",
            "contains? is only supported",
        ),
        (
            "path.clj",
            "(get-in {} :path)",
            "get-in supports nil, vector and list paths",
        ),
        (
            "arity.clj",
            "(get {})",
            "Wrong number of args (1) passed to: get",
        ),
    ] {
        project.file(name, &format!("(prn :before)\n  {form}"));
        let result = project.run(&[name]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(result.stdout, b":before\n");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(&format!("{name}:2:3")), "{error}");
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn associates_and_removes_entries_without_mutating_previous_values() {
    let project = Project::new("persistent updates");
    project.file(
        "script.clj",
        r#"(let [old {:a 1 :b nil}
      updated (assoc old :b false :c 3 :c 4)]
  (prn old updated (dissoc updated :a :missing)))
(prn (assoc nil nil :value))
(let [old [nil]
      updated (assoc old 1 :append 2 :second 4294967296 :replace)]
  (prn old updated (dissoc old) (dissoc nil :x)))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        result.stdout,
        b"{:a 1, :b nil} {:a 1, :b false, :c 4} {:b false, :c 4}\n{nil :value}\n[nil] [:replace :append :second] [nil] nil\n",
    );
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn reports_invalid_collection_updates_without_printing_a_result() {
    let project = Project::new("invalid updates");
    for (form, message) in [
        ("(assoc {} :k 1 :odd)", "found odd number"),
        ("(assoc [] :key 10)", "Key must be integer"),
        ("(assoc [] 1 10)", "Vector assoc index out of bounds"),
        ("(assoc {} [:key] 10)", "supports scalar map keys"),
        ("(dissoc [nil] 0)", "dissoc with keys supports maps and nil"),
        (
            "(assoc {:a 1 :b 2 :c 3 :d 4 :e 5 :f 6 :g 7 :h 8} :i 9)",
            "supports up to 8 entries in a map",
        ),
    ] {
        project.file("script.clj", &format!("(prn :before)\n  {form}"));
        let result = project.run(&["script.clj"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(result.stdout, b":before\n");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("script.clj:2:3"), "{error}");
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn checks_a_script_deadline_before_running_its_first_form() {
    let project = Project::new("timeout");
    let script = project.file("script.clj", "(println \"never\")");
    let mut output = Vec::new();
    let result =
        Engine::default().run_script(&project.0, &script, &[], &mut output, Some(Duration::ZERO));
    let error = result.expect_err("zero budget must time out");
    assert_eq!(error.exit_code(), Some(124));
    assert!(error.to_string().contains("Clojure run timed out"));
    assert!(output.is_empty());
}

#[test]
fn repeats_loop_bindings_without_growing_the_stack_or_leaking_locals() {
    let project = Project::new("loop");
    project.file(
        "script.clj",
        r#"(def a :outside)
(prn (loop [a 1 b (inc a) i 0]
       (if (< i 3)
         (let [n (loop [n i] (if (< n 1) (recur (inc n)) n))]
           (do (recur b (+ a b) (+ i n))))
         [a b i '(recur :not-code)])))
(prn a (loop [i 0] (if (< i 50000) (recur (inc i)) i)))
(prn (loop [] (if false (comment (recur :opaque)) :ok)))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        result.stdout,
        b"[5 8 4 (recur :not-code)]\n:outside 50000\n:ok\n"
    );
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn repeats_pure_long_loops_with_simultaneous_rebinding_and_lexical_shadowing() {
    let project = Project::new("long loop");
    project.file(
        "script.clj",
        r#"(prn (loop [a 1 b (inc a) i 0]
       (if (< i 3) (recur b (+ a b) (inc i)) (+ a b))))
(prn (loop [inc 1 x 5 x 10 i 0]
       (if (clojure.core/< i 1)
         (recur inc 500 (clojure.core/+ x 1) (clojure.core/inc i))
         x)))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"13\n11\n");
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn evaluates_subtraction_and_multiplication_in_expressions_and_loops() {
    let project = Project::new("integer arithmetic");
    project.file(
        "script.clj",
        r#"(prn [(*) (* 2 3 4) (- 7) (- 14 2 3)
       (- -9223372036854775808 -9223372036854775808)])
(prn (loop [n 5 out 1]
       (if (< 1 n) (recur (- n 1) (* out n)) (- out))))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"[1 24 -7 9 0]\n-120\n");
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn compares_sequences_by_items_and_maps_without_key_order() {
    let project = Project::new("equality");
    project.file(
        "script.clj",
        r#"(prn [(= []) (= [] '()) (= [nil false] '(nil false))
       (= [1 2] '(2 1)) (= [] {})
       (= {:a [1 2] :b false} {:b false :a '(1 2)})
       (= {:x nil} {}) (= {:x nil} {:y nil})
       (= :a/x :b/x) (= 'symbol "symbol")
       (= 1 1 1) (not= 1) (not= 1 1 2)
       (not nil) (not false) (not 0) (not "")])
(prn (= 1 2 (do (prn :still-evaluated) 3)))
(prn (loop [i 0] (if (= i 50000) i (recur (inc i)))))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        result.stdout,
        b"[true true true false false true false false false false true false true true true false false]\n:still-evaluated\nfalse\n50000\n",
    );
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn compares_deep_collections_with_separately_shared_subtrees() {
    use std::fmt::Write as _;

    let project = Project::new("shared equality");
    let mut source = String::from("(def left [0])\n(def right '(0))\n(def different [1])\n");
    for _ in 0..24 {
        for name in ["left", "right", "different"] {
            writeln!(source, "(def {name} [{name} {name}])").unwrap();
        }
    }
    source.push_str("(prn (= left right) (not= left different))\n");
    project.file("script.clj", &source);
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"true true\n");
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn equality_and_not_report_invalid_arity_at_the_call() {
    let project = Project::new("equality arity");
    for (form, count, name) in [
        ("(=)", 0, "="),
        ("(not=)", 0, "not="),
        ("(not 1 2)", 2, "not"),
    ] {
        project.file("script.clj", &format!("(prn :before)\n  {form}"));
        let result = project.run(&["script.clj"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(result.stdout, b":before\n");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("script.clj:2:3"), "{error}");
        assert!(
            error.contains(&format!("Wrong number of args ({count}) passed to: {name}")),
            "{error}",
        );
    }
}

#[test]
fn logical_forms_short_circuit_and_return_the_original_value() {
    let project = Project::new("logical forms");
    project.file(
        "script.clj",
        r#"(prn [(and) (or) (and 0 [] :keep) (or nil false "")
       (and false (prn :unexpected)) (and nil (prn :unexpected))
       (or :first (prn :unexpected))
       (when false (prn :unexpected)) (when 0)
       (when-not [] (prn :unexpected)) (when-not nil :first :last)])
(prn (and (do (prn :left) true) (do (prn :right) [1])))
(prn (let [and :shadow] (clojure.core/and :qualified)))"#,
    );
    let result = project.run(&["script.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        result.stdout,
        b"[true nil :keep \"\" false nil :first nil nil nil :last]\n:left\n:right\n[1]\n:qualified\n",
    );
    assert!(result.stderr.is_empty(), "{result:?}");
}

#[test]
fn logical_forms_preserve_recur_only_in_tail_positions() {
    let project = Project::new("logical recur");
    project.file(
        "good.clj",
        "(prn (loop [i 0] (if (< i 3) (or nil (and true (when-not false (recur (inc i))))) i)))",
    );
    let result = project.run(&["good.clj"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"3\n");

    for (form, message) in [
        ("(when)", "when requires a test"),
        (
            "(loop [] (or (recur) :bad))",
            "Can only recur from tail position",
        ),
        (
            "(loop [] (when (recur) :bad))",
            "Can only recur from tail position",
        ),
        (
            "(loop [] (and false (recur :bad)))",
            "Mismatched argument count to recur",
        ),
        (
            "(loop [and :shadow] (if false (and (recur :bad)) :ok))",
            "Can only recur from tail position",
        ),
    ] {
        project.file("bad.clj", form);
        let result = project.run(&["bad.clj"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{result:?}"
        );
    }
}

#[test]
fn reports_long_arithmetic_overflow_in_general_and_loop_evaluation() {
    let project = Project::new("integer overflow");
    for (form, message) in [
        ("(-)", "Wrong number of args (0) passed to: -"),
        ("(- -9223372036854775808)", "long overflow"),
        ("(- -9223372036854775808 1)", "long overflow"),
        ("(* 9223372036854775807 2)", "long overflow"),
        (
            "(loop [i 0 x 9223372036854775807] (if (< i 1) (recur (inc i) (* x 2)) x))",
            "long overflow",
        ),
    ] {
        project.file("script.clj", &format!("(prn :before)\n  {form}"));
        let result = project.run(&["script.clj"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(result.stdout, b":before\n");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("script.clj:2:"), "{error}");
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn reports_the_first_overflow_in_long_recur_arguments_at_the_original_span() {
    let project = Project::new("long overflow");
    project.file(
        "script.clj",
        r#"(prn :before)
(loop [x 9223372036854775807 i 0]
  (if (< i 1)
    (recur (inc x)
           (+ x 1))
    i))
(prn :after)"#,
    );
    let result = project.run(&["script.clj"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stdout, b":before\n");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(error.contains("script.clj:4:12"), "{error}");
    assert!(error.contains("long overflow"), "{error}");
}

#[test]
fn preserves_effects_and_rejects_shadowed_calls_in_general_loops() {
    let project = Project::new("general loop");
    project.file(
        "script.clj",
        r#"(let [limit 2]
  (loop [i 0] (if (< i limit) (do (prn i) (recur (inc i))) i)))
(loop [i 0 inc :not-callable] (if (< i 1) (recur (inc i) inc) i))"#,
    );
    let result = project.run(&["script.clj"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stdout, b"0\n1\n");
    assert!(String::from_utf8_lossy(&result.stderr).contains("Parenox cannot call inc here"));
}

#[test]
fn rejects_invalid_recursion_in_loop_before_running_its_initializers() {
    let project = Project::new("invalid recur");
    for (name, source, message) in [
        (
            "arity.clj",
            "(loop [x (prn :unexpected)]\n  (if false (recur) x))",
            "Mismatched argument count to recur, expected: 1 args, got: 0",
        ),
        (
            "tail.clj",
            "(loop []\n  (if false (+ 1 (recur)) :ok))",
            "Can only recur from tail position",
        ),
        (
            "local-call.clj",
            "(loop [f (fn [x] x) effect (prn :unexpected)]\n  (if false (f (recur f effect)) :ok))",
            "Can only recur from tail position",
        ),
        (
            "initializer.clj",
            "(loop [x (recur 1)] x)",
            "Can only recur from tail position",
        ),
    ] {
        project.file(name, source);
        let result = project.run(&[name]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains(message) && stderr.contains(name),
            "{stderr}"
        );
    }
}

#[test]
fn times_out_an_infinite_loop() {
    let project = Project::new("loop timeout");
    project.file("script.clj", "(loop [i 0] (if (< i 1) (recur (+ i 0)) i))");
    let result = project.run(&["--timeout-ms", "10", "script.clj"]);
    assert_eq!(result.status.code(), Some(124), "{result:?}");
    assert!(result.stdout.is_empty(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("Clojure run timed out"));
}

#[test]
#[ignore = "requires the Clojure CLI and pinned JVM Clojure"]
fn file_output_and_status_agree_with_the_pinned_jvm() {
    let project = Project::new("JVM parity");
    project.file("deps.edn", include_str!("../deps.edn"));
    project.file(
        "example.cljc",
        r#"#!/usr/bin/env bb
(ns demo.script)
(prn [(first *command-line-args*) (count *command-line-args*) (count "🙂")
      #?(:clj (+ 20 22) :default :no)])
(prn (loop [a 1 b (inc a) i 0]
       (if (< i 3)
         (let [n (loop [n i] (if (< n 1) (recur (inc n)) n))]
           (do (recur b (+ a b) (+ i n))))
         [a b i '(recur :not-code)])))
(prn (loop [x 1 x (inc x) go true] (if go (recur 10 "s" false) x)))
(prn (loop [x 0 acc 0]
       (if (< x 1000) (recur (inc x) (+ acc x)) acc)))
(let [m {:v [nil false]}]
  (prn [(get-in m [:v 4294967296] :miss) (get-in m '(:v 1))
        (get-in m [:v 2] :miss) (get nil :k :miss) (contains? "🙂" 1)]))
(let [m (assoc nil :a nil :b 2 :a false)
      v (assoc [nil] 1 :append 4294967296 :replace)]
  (prn [m (dissoc m :b :absent) v (dissoc nil :key)]))
(prn [(*) (* 2 3 4) (- 7) (- 14 2 3)
       (loop [n 5 out 1]
         (if (< 1 n) (recur (- n 1) (* out n)) (- out)))])
(prn [(= [] '()) (= {:a [1 2] :b false} {:b false :a '(1 2)})
      (not= 0 false) (not 0) (not nil)
      (loop [i 0] (if (= i 17) i (recur (inc i))))])
(prn [(and) (or) (and 0 false (prn :unexpected)) (or nil false "")
      (when-not nil :first :last)
      (loop [i 0] (if (< i 3) (or nil (and true (when-not false (recur (inc i))))) i))])
:unprinted"#,
    );
    let own = project.run(&["example.cljc", "--", "two words", "-n"]);
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&project.0)
        .args(["run", "example.cljc", "--", "two words", "-n"])
        .output()
        .unwrap();
    assert!(jvm.status.success(), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stderr, jvm.stderr);

    project.file("bad.clj", "(prn :before)\n(+ 1 \"wrong\")\n(prn :after)");
    let own = project.run(&["bad.clj"]);
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&project.0)
        .args(["run", "bad.clj"])
        .output()
        .unwrap();
    assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stdout, b":before\n");
    assert!(!own.stderr.is_empty() && !jvm.stderr.is_empty());
}
