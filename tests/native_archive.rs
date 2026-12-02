use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("parenox-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("empty")).unwrap();
        Self(path)
    }

    fn run(&self, backend: &str, script: &str) -> Output {
        self.run_args(backend, &[script])
    }

    fn run_args(&self, backend: &str, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command
            .current_dir(&self.0)
            .args(["run", "--backend", backend])
            .args(args);
        if backend == "parenox" {
            command.env_clear().env("PATH", self.0.join("empty"));
        }
        command.output().unwrap()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires PARENOX_DYNALOAD_JAR at 0.3.5 and the pinned Clojure CLI"]
fn published_dynaload_archive_reaches_the_explicit_native_macro_gap() {
    let artifact = std::env::var_os("PARENOX_DYNALOAD_JAR").expect("PARENOX_DYNALOAD_JAR");
    let workspace = Workspace::new("dynaload");
    fs::copy(artifact, workspace.0.join("dynaload-0.3.5.jar")).unwrap();
    fs::write(
        workspace.0.join("deps.edn"),
        r#"{:deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}
                  borkdude/dynaload {:local/root "dynaload-0.3.5.jar"}}}"#,
    )
    .unwrap();
    fs::write(
        workspace.0.join("probe.clj"),
        "(ns demo.probe (:require [borkdude.dynaload :as dyn]))\n\
         (prn ((dyn/dynaload 'clojure.core/inc) 41))",
    )
    .unwrap();
    let jvm = workspace.run("jvm", "probe.clj");
    assert!(jvm.status.success(), "{jvm:?}");
    assert_eq!(jvm.stdout, b"42\n");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");

    let own = workspace.run("parenox", "probe.clj");
    assert_eq!(own.status.code(), Some(1), "{own:?}");
    assert!(own.stdout.is_empty(), "{own:?}");
    let error = String::from_utf8_lossy(&own.stderr);
    assert!(
        error.contains("dynaload-0.3.5.jar!/borkdude/dynaload.cljc:"),
        "{error}"
    );
    assert!(error.contains("macro"), "{error}");
}

#[test]
#[ignore = "requires PARENOX_MEDLEY_JAR at 1.9.0 and the pinned Clojure CLI"]
fn published_medley_archive_reaches_the_drop_while_boundary() {
    let artifact = std::env::var_os("PARENOX_MEDLEY_JAR").expect("PARENOX_MEDLEY_JAR");
    let workspace = Workspace::new("medley");
    let archive = workspace.0.join("medley-1.9.0.jar");
    let original = fs::read(artifact).unwrap();
    fs::write(&archive, &original).unwrap();
    fs::write(
        workspace.0.join("deps.edn"),
        r#"{:deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}
                  dev.weavejester/medley {:local/root "medley-1.9.0.jar"}}}"#,
    )
    .unwrap();
    fs::write(
        workspace.0.join("probe.clj"),
        "(ns demo.probe (:require [medley.core :as medley]))\n\
         (prn [(medley/find-first even? [1 2 3])\n\
               (transduce (medley/find-first even?) conj [] [1 2 4])\n\
               *command-line-args*])\n",
    )
    .unwrap();
    let args = ["probe.clj", "--", "two words", "λ🙂", "", "--dash"];
    let jvm = workspace.run_args("jvm", &args);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        "[2 [2] (\"two words\" \"λ🙂\" \"\" \"--dash\")]\n".as_bytes()
    );
    assert!(jvm.stderr.is_empty(), "{jvm:?}");

    let first = workspace.run_args("parenox", &args);
    let second = workspace.run_args("parenox", &args);
    for own in [&first, &second] {
        assert_eq!(own.status.code(), Some(1), "{own:?}");
        assert!(own.stdout.is_empty(), "{own:?}");
        let error = String::from_utf8_lossy(&own.stderr);
        assert!(
            error.ends_with(
                "medley-1.9.0.jar!/medley/core.cljc:447:11: Unsupported function or macro: drop-while\n"
            ),
            "{error}"
        );
    }
    assert_eq!(first.stderr, second.stderr);
    assert_eq!(fs::read(&archive).unwrap(), original);
}

#[test]
#[ignore = "requires PARENOX_PLIERS_JAR at 0.1.0 and the pinned Clojure CLI"]
fn published_pliers_archive_matches_the_pinned_jvm_without_java() {
    let artifact = std::env::var_os("PARENOX_PLIERS_JAR").expect("PARENOX_PLIERS_JAR");
    let workspace = Workspace::new("pliers");
    fs::copy(artifact, workspace.0.join("pliers-0.1.0.jar")).unwrap();
    fs::write(
        workspace.0.join("deps.edn"),
        r#"{:deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}
                  dev.chrisodonnell/pliers {:local/root "pliers-0.1.0.jar"}}}"#,
    )
    .unwrap();
    assert_pliers_parity(&workspace);
}

#[test]
#[ignore = "requires PARENOX_PLIERS_MAVEN_CACHE with the published Pliers JAR/POM and the pinned Clojure CLI cache"]
fn published_cached_pliers_maven_matches_the_pinned_jvm_without_java() {
    let workspace = cached_pliers_workspace("cached-pliers", "");
    assert_pliers_parity(&workspace);
}

#[test]
#[ignore = "requires PARENOX_MEDLEY_MAVEN_CACHE with the published Medley JAR/POM and the pinned Clojure CLI cache"]
fn published_cached_medley_maven() {
    let seed = PathBuf::from(
        std::env::var_os("PARENOX_MEDLEY_MAVEN_CACHE").expect("PARENOX_MEDLEY_MAVEN_CACHE"),
    );
    let workspace = Workspace::new("cached-medley");
    let repository = workspace.0.join("repository");
    for (stem, jar) in [
        ("dev/weavejester/medley/1.9.0/medley-1.9.0", true),
        (
            "org/clojure/clojure/1.13.0-alpha11/clojure-1.13.0-alpha11",
            true,
        ),
        ("org/clojure/spec.alpha/0.6.249/spec.alpha-0.6.249", true),
        (
            "org/clojure/core.specs.alpha/0.6.148-alpha12/core.specs.alpha-0.6.148-alpha12",
            true,
        ),
        ("org/clojure/pom.contrib/1.4.0/pom.contrib-1.4.0", false),
        ("org/clojure/pom.contrib/1.4.5/pom.contrib-1.4.5", false),
    ] {
        let pom = format!("{stem}.pom");
        let target = repository.join(&pom);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(seed.join(pom), target).unwrap();
        if jar {
            let jar = format!("{stem}.jar");
            fs::copy(seed.join(&jar), repository.join(jar)).unwrap();
        }
    }
    let empty_repo = format!("file:{}/", workspace.0.join("empty").display());
    fs::write(
        workspace.0.join("deps.edn"),
        format!(
            r#"{{:mvn/local-repo "repository"
                  :mvn/repos {{"central" {{:url {empty_repo:?}}} "clojars" {{:url {empty_repo:?}}}}}
                  :deps {{org.clojure/clojure {{:mvn/version "1.13.0-alpha11"}}
                          dev.weavejester/medley {{:mvn/version "1.9.0"}}}}}}"#,
        ),
    )
    .unwrap();
    fs::write(
        workspace.0.join("probe.clj"),
        "(ns demo.medley (:require [medley.core :as medley]))\n\
         (prn (medley/find-first even? [1 2 3]))\n",
    )
    .unwrap();
    let clj_config = workspace.0.join("clj-config");
    fs::create_dir(&clj_config).unwrap();
    let jvm = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&workspace.0)
        .env("CLJ_CONFIG", clj_config)
        .args(["run", "--backend", "jvm", "probe.clj"])
        .output()
        .unwrap();
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert_eq!(jvm.stdout, b"2\n");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");

    let own = workspace.run_args("parenox", &["--offline", "probe.clj"]);
    assert_eq!(own.status.code(), Some(1), "{own:?}");
    assert!(own.stdout.is_empty(), "{own:?}");
    let error = String::from_utf8_lossy(&own.stderr);
    assert!(
        error.contains(
            "medley-1.9.0.jar!/medley/core.cljc:447:11: Unsupported function or macro: drop-while"
        ),
        "{error}"
    );
}

#[test]
#[ignore = "requires PARENOX_PLIERS_MAVEN_CACHE with the published Pliers JAR/POM and the pinned Clojure CLI cache"]
fn published_pliers_main_alias_matches_the_pinned_jvm_without_java() {
    let workspace = cached_pliers_workspace(
        "cached-pliers-alias",
        r#":paths ["src"]
           :aliases {
             :app {:main-opts ["-m" "demo.published-pliers-alias" "two words" "λ🙂"]}
             :defaults {:main-opts ["-m" "demo.published-pliers-alias" "two words" "λ🙂" "alias-only" "--dash"]}
             :variadic {:main-opts ["-m" "demo.pliers-variadic" "two words"]}
             :no-args {:main-opts ["-m" "demo.pliers-variadic"]}}"#,
    );
    let app = workspace.0.join("src/demo/published_pliers_alias.clj");
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(app, include_str!("fixtures/native-pliers-alias.clj")).unwrap();
    fs::write(
        workspace.0.join("src/demo/pliers_variadic.clj"),
        "(ns demo.pliers-variadic (:refer-clojure :exclude [get]) (:require dev.chrisodonnell.pliers))\n\
         (defn get [x] (clojure.core/get {:value x} :value))\n\
         (defn -main [& args]\n\
           (prn [args *command-line-args* (dev.chrisodonnell.pliers/then> 41 (fn [x] (get (+ x 1))))]))",
    )
    .unwrap();

    for (args, extra) in [
        (&["--alias", "app", "--", "", "--dash"][..], ""),
        (&["--alias", "defaults"][..], "alias-only"),
    ] {
        let expected = format!(
            "[\"two words\" \"λ🙂\" {extra:?} \"--dash\" (\"two words\" \"λ🙂\" {extra:?} \"--dash\") \"NO_SOURCE_PATH\"]\n\
             [:seen 14]\n42\n[:tail 8]\n35\n"
        );
        let jvm = workspace.run_args("jvm", args);
        assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
        assert_eq!(jvm.stdout, expected.as_bytes());
        assert!(jvm.stderr.is_empty(), "{jvm:?}");

        let own = workspace.run_args("parenox", args);
        assert_eq!(own.status, jvm.status, "{own:?}");
        assert_eq!(own.stdout, jvm.stdout);
        assert_eq!(own.stderr, jvm.stderr);
    }

    for (args, expected) in [
        (
            &["--alias", "variadic", "--", "--dash", ""][..],
            "[(\"two words\" \"--dash\" \"\") (\"two words\" \"--dash\" \"\") 42]\n",
        ),
        (&["--alias", "no-args"][..], "[nil nil 42]\n"),
    ] {
        let jvm = workspace.run_args("jvm", args);
        assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
        assert_eq!(jvm.stdout, expected.as_bytes());
        assert!(jvm.stderr.is_empty(), "{jvm:?}");

        let own = workspace.run_args("parenox", args);
        assert_eq!(own.status, jvm.status, "{own:?}");
        assert_eq!(own.stdout, jvm.stdout);
        assert_eq!(own.stderr, jvm.stderr);
    }

    let jvm = workspace.run_args("jvm", &["--alias", "app"]);
    let own = workspace.run_args("parenox", &["--alias", "app"]);
    assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert!(jvm.stdout.is_empty(), "{jvm:?}");
    assert_eq!(own.stdout, jvm.stdout);
    let error = String::from_utf8_lossy(&own.stderr);
    assert!(
        error.contains("Wrong number of args") && error.contains("-main"),
        "{error}"
    );
}

#[test]
#[ignore = "requires PARENOX_PLIERS_MAVEN_CACHE with the published Pliers JAR/POM and the pinned Clojure CLI cache"]
fn published_pliers_main_alias_survives_the_check_lint_and_format_workflow() {
    let workspace = cached_pliers_workspace(
        "pliers-workflow",
        r#":paths ["src"] :aliases {:app {:main-opts ["-m" "pilot.app" "preset"]}}"#,
    );
    let file = workspace.0.join("src/pilot/app.clj");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let broken = "(ns pilot.app (:require dev.chrisodonnell.pliers) (:import java.time.Instant))\n\
                  (defn answer [] (+ 40 \"2\"))\n\
                  (defn -main [& args]\n (prn [args (dev.chrisodonnell.pliers/then> (answer) (fn [n] n))]))\n";
    fs::write(&file, broken).unwrap();
    fs::write(
        workspace.0.join("lint.edn"),
        "{:rules {:unused-import :warning}}",
    )
    .unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&workspace.0)
            .args(args)
            .output()
            .unwrap()
    };
    let check = [
        "check",
        "--alias",
        "app",
        "--allow-incomplete",
        "--check-unannotated",
        "--format",
        "json",
    ];
    let lint = [
        "lint",
        "--config",
        "lint.edn",
        "--fail-level",
        "error",
        "--format",
        "json",
    ];
    let before = cli(&check);
    assert_eq!(before.status.code(), Some(1), "{before:?}");
    let before: Value = serde_json::from_slice(&before.stdout).unwrap();
    assert!(
        before["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "PNX2322")
    );
    let before = cli(&lint);
    assert_eq!(before.status.code(), Some(0), "{before:?}");
    let before: Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(before["findings"][0]["code"], "unused-import");

    let fixed = broken
        .replace(" (:import java.time.Instant)", "")
        .replace("\"2\"", "2");
    let mut serve = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&workspace.0)
        .args(["serve", "--check-unannotated"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let root = workspace.0.canonicalize().unwrap();
    let mut input = serve.stdin.take().unwrap();
    for request in [
        json!({"id":1,"op":"open_project","root":root,"aliases":["app"]}),
        json!({"id":2,"op":"update","changes":[{"path":file.canonicalize().unwrap(),"source":fixed}]}),
    ] {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let report = serve.wait_with_output().unwrap();
    assert!(report.status.success(), "{report:?}");
    let replies: Vec<Value> = String::from_utf8(report.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for (reply, still_broken) in replies.iter().zip([true, false]) {
        let files = reply["result"]["files"].as_array().unwrap();
        let diagnostics = files
            .iter()
            .find(|report| report["path"] == json!(file.canonicalize().unwrap()))
            .unwrap()["diagnostics"]
            .as_array()
            .unwrap();
        assert_eq!(
            diagnostics.iter().any(|d| d["code"] == "PNX2322"),
            still_broken,
            "{reply}"
        );
    }
    assert_eq!(replies.len(), 2);
    assert_eq!(fs::read_to_string(&file).unwrap(), broken);
    fs::write(&file, fixed).unwrap();
    assert_eq!(cli(&["fmt", "--check"]).status.code(), Some(1));
    assert!(cli(&["fmt", "--write"]).status.success());
    assert!(cli(&["fmt", "--check"]).status.success());
    let after = cli(&check);
    assert_eq!(after.status.code(), Some(0), "{after:?}");
    let after: Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after["complete"], false);
    let after = cli(&lint);
    assert_eq!(after.status.code(), Some(0), "{after:?}");
    let after: Value = serde_json::from_slice(&after.stdout).unwrap();
    assert_eq!(after["findings"], json!([]));

    let args = ["--alias", "app", "--", "from CLI"];
    let jvm = workspace.run_args("jvm", &args);
    let native = workspace.run_args("parenox", &[&["--offline"][..], &args].concat());
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert_eq!(native.status, jvm.status, "{native:?}");
    assert_eq!(jvm.stdout, b"[(\"preset\" \"from CLI\") 42]\n");
    assert_eq!(native.stdout, jvm.stdout);
    assert!(native.stderr.is_empty() && jvm.stderr.is_empty());
}

fn cached_pliers_workspace(name: &str, project_fields: &str) -> Workspace {
    let cache = std::env::var_os("PARENOX_PLIERS_MAVEN_CACHE").expect("PARENOX_PLIERS_MAVEN_CACHE");
    let cache = fs::canonicalize(cache).unwrap();
    let workspace = Workspace::new(name);
    // Both configured repositories point to an empty local directory:
    // this fixture must never succeed by fetching a missing dependency.
    let empty_repo = format!("file:{}/", workspace.0.join("empty").display());
    fs::write(
        workspace.0.join("deps.edn"),
        format!(
            r#"{{:mvn/local-repo {cache:?}
                  :mvn/repos {{"central" {{:url {empty_repo:?}}} "clojars" {{:url {empty_repo:?}}}}}
                  :deps {{org.clojure/clojure {{:mvn/version "1.13.0-alpha11"}}
                          dev.chrisodonnell/pliers {{:mvn/version "0.1.0"}}}}
                  {project_fields}}}"#,
        ),
    )
    .unwrap();
    workspace
}

fn assert_pliers_parity(workspace: &Workspace) {
    fs::write(
        workspace.0.join("probe.clj"),
        include_str!("fixtures/native-pliers.clj"),
    )
    .unwrap();
    let jvm = workspace.run("jvm", "probe.clj");
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        b"[:seen 14]\n42\n[:tail 8]\n35\n:input\n6\n:again\n[:seen 6]\n:again\n6\n(pliers/then> 100 inc)\n"
    );
    assert!(jvm.stderr.is_empty(), "{jvm:?}");

    let own = workspace.run("parenox", "probe.clj");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert_eq!(own.stderr, jvm.stderr);

    fs::write(
        workspace.0.join("wrong-arity.clj"),
        "(ns demo.wrong-arity (:require [dev.chrisodonnell.pliers :as pliers]))\n\
         (pliers/then> 42)",
    )
    .unwrap();
    let jvm = workspace.run("jvm", "wrong-arity.clj");
    let own = workspace.run("parenox", "wrong-arity.clj");
    assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert!(jvm.stdout.is_empty(), "{jvm:?}");
    assert_eq!(own.stdout, jvm.stdout);
    assert!(
        String::from_utf8_lossy(&own.stderr).contains("then>"),
        "{own:?}"
    );
}
