use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

const VERSION: &str = "1.13.0-alpha11";
const SCRIPT: &str = "generated.clj";
const ROUNDS: usize = 64;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "parenox-native-differential-{name}-{}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let project = Self(directory);
        for dir in ["clj-config", "empty"] {
            fs::create_dir(project.0.join(dir)).unwrap();
        }

        project
    }

    fn pinned(name: &str) -> Self {
        Self::pinned_with(name, ":paths []")
    }

    fn pinned_with(name: &str, settings: &str) -> Self {
        let project = Self::new(name);
        // Use the ordinary Maven cache by default, or an explicitly seeded
        // one. The empty local repositories prevent fetching missing files.
        let cache = std::env::var_os("PARENOX_DIFFERENTIAL_MAVEN_CACHE")
            .map(PathBuf::from)
            .or_else(parenox_classpath::default_maven_repository)
            .expect("set PARENOX_DIFFERENTIAL_MAVEN_CACHE to a seeded Maven cache")
            .canonicalize()
            .expect("pinned JVM Clojure must be in an existing local Maven cache");
        let cache = serde_json::to_string(cache.to_str().expect("UTF-8 Maven cache path")).unwrap();
        let empty = reqwest::Url::from_directory_path(project.0.join("empty")).unwrap();
        fs::write(
            project.0.join("deps.edn"),
            format!(
                r#"{{{settings}
                     :deps {{org.clojure/clojure {{:mvn/version "{VERSION}"}}}}
                     :mvn/local-repo {cache}
                     :mvn/repos {{"central" {{:url "{empty}"}} "clojars" {{:url "{empty}"}}}}}}
"#
            ),
        )
        .unwrap();
        project
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_parenox"));
        command.current_dir(&self.0);
        command
    }

    fn runtime(&self, backend: &str) -> Command {
        let mut command = self.cli();
        command.args(["run", "--backend", backend, "--timeout-ms", "30000"]);
        if backend == "parenox" {
            command
                .env_clear()
                .env("PATH", self.0.join("empty"))
                .arg("--offline");
        } else {
            command.env("CLJ_CONFIG", self.0.join("clj-config"));
        }
        command
    }

    fn run(&self, backend: &str, args: &[&str]) -> Output {
        let mut command = self.runtime(backend);
        command.arg(SCRIPT);
        if !args.is_empty() {
            command.arg("--").args(args);
        }
        command.output().unwrap()
    }

    fn format(&self) -> Vec<u8> {
        let output = self
            .cli()
            .args(["fmt", "--write", SCRIPT])
            .output()
            .unwrap();
        assert!(output.status.success(), "fmt --write failed: {output:?}");
        fs::read(self.0.join(SCRIPT)).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn generate() -> (String, Vec<String>) {
    // Enumerate small integers, truthiness inputs and argument counts. The
    // same input shapes exercise interpreted and compiled call sites.
    let mut cases = Vec::new();
    for i in 0..ROUNDS as i32 {
        let x = i % 17 - 8;
        let y = (i * 11) % 19 - 9;
        let n = i % 6;
        let flag = ["nil", "false", "true", "0", "\"\"", "[]", ":yes"][i as usize % 7];
        let rest = match i % 4 {
            0 => String::new(),
            1 => format!(" {y}"),
            2 => format!(" {y} nil"),
            _ => format!(" {y} nil \"λ🙂\""),
        };
        cases.extend([
            format!("(let [x {x}, y {y}] (if (< x y) (+ x y) (- x y)))"),
            format!("(let [flag {flag}] (if flag [true {x}] [false {y}]))"),
            format!("((fn [a b] (+ (* a a) (* b b))) {x} {y})"),
            format!(
                "(let [outer {x} make (fn [x] (fn [arg] [outer (+ x arg)]))\n\
                 capture (make {y}) outer (+ outer 1)] (capture outer))"
            ),
            format!("((fn again [n acc] (if (< 0 n) (again (- n 1) (+ acc n)) acc)) {n} {x})"),
            format!("((fn [n acc] (if (< 0 n) (recur (- n 1) (- acc n)) acc)) {n} {y})"),
            format!("((fn [& xs] [(if xs :present :empty) (first xs) (count xs) xs]){rest})"),
            format!(
                "(let [build (fn [base & xs] (fn [n] [(+ base n) xs (count xs)]))]\n\
                  ((build {x}{rest}) {y}))"
            ),
            format!(
                "((fn [base] (let [f (fn [x & xs] [(+ base x) (= xs '({y})) xs])]\n\
                   (f {x}{rest}))) {n})"
            ),
            format!(
                "(let [arg {x}] (-> arg ((fn [x] (+ x {y}))) (* 2) ((fn [x] [x '(:literal 0)]))))"
            ),
        ]);
    }

    let mut source = String::from(";; Generated from bounded, portable Clojure forms.\n\n");
    for (id, expression) in cases.iter().enumerate() {
        writeln!(source, "(prn   [:case {id}\n{expression}])").unwrap();
    }
    (source, cases)
}

fn output_lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n')
}

fn assert_same(stage: &str, expected: &Output, actual: &Output, cases: &[String]) {
    if expected.stdout != actual.stdout {
        let reference: Vec<_> = output_lines(&expected.stdout).collect();
        let observed: Vec<_> = output_lines(&actual.stdout).collect();
        let id = (0..reference.len().max(observed.len()))
            .find(|&id| reference.get(id) != observed.get(id))
            .expect("stdout bytes differ");
        panic!(
            "{stage}: first differing case {id}: {}\nJVM: {:?}\nObserved: {:?}\nObserved exit: {}; stderr: {}",
            cases
                .get(id)
                .map_or("unexpected extra output", String::as_str),
            reference.get(id).map(|line| String::from_utf8_lossy(line)),
            observed.get(id).map(|line| String::from_utf8_lossy(line)),
            actual.status,
            String::from_utf8_lossy(&actual.stderr),
        );
    }
    assert_eq!(
        actual.status,
        expected.status,
        "{stage}: different exit status after matching case outputs; stderr: {}",
        String::from_utf8_lossy(&actual.stderr)
    );
    assert_eq!(
        actual.stderr,
        expected.stderr,
        "{stage}: different stderr after matching case outputs: {}",
        String::from_utf8_lossy(&actual.stderr)
    );
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn generated_native_cases_match_pinned_jvm_before_and_after_formatting() {
    let project = Project::pinned("generated");
    let (source, cases) = generate();
    fs::write(project.0.join(SCRIPT), &source).unwrap();
    let jvm = project.run("jvm", &[]);
    assert!(
        jvm.status.success() && jvm.stderr.is_empty(),
        "pinned JVM failed; last case output: {:?}; stderr: {}",
        String::from_utf8_lossy(&jvm.stdout).lines().last(),
        String::from_utf8_lossy(&jvm.stderr)
    );
    assert_eq!(output_lines(&jvm.stdout).count(), cases.len());
    assert_same(
        "original native script",
        &jvm,
        &project.run("parenox", &[]),
        &cases,
    );

    let formatted = project.format();
    assert_ne!(
        formatted,
        source.as_bytes(),
        "fixture was already formatted"
    );
    let jvm_after = project.run("jvm", &[]);
    assert_same("formatted JVM script", &jvm, &jvm_after, &cases);
    assert_same(
        "formatted native script",
        &jvm_after,
        &project.run("parenox", &[]),
        &cases,
    );
    assert_eq!(
        project.format(),
        formatted,
        "a second --write changed the generated script"
    );
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn multi_arity_calls_match_pinned_jvm() {
    let project = Project::pinned("multi-arity");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-multi-arity.clj"),
    )
    .unwrap();
    let args = ["two words", "", "--flag", "λ🙂"];
    let jvm = project.run("jvm", &args);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:zero [:fixed \"x\"] [:variadic \"x\" (nil \"y\")]]\n",
            "(\"two words\" \"\" \"--flag\" \"λ🙂\")\n",
            "[[:left \"outer\" \"outer\"] [:left 0 \"outer\"] [:right 3 4 \"inner\"]]\n",
            "12502500\n",
            "(:a :b)\n",
            "nil\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &args);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn multi_arity_failures_match_pinned_jvm() {
    let project = Project::pinned("multi-arity-errors");
    for (fixture, expected_output, diagnostic) in [
        (
            include_str!("fixtures/native-multi-arity-wrong.clj"),
            b":target\n:first-argument\n:second-argument\n".as_slice(),
            "Wrong number of args (2) passed to:",
        ),
        (
            include_str!("fixtures/native-multi-arity-duplicate.clj"),
            b"".as_slice(),
            "Can't have 2 overloads with same arity",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), fixture).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
        assert_eq!(own.status, jvm.status, "{own:?}");
        assert_eq!(jvm.stdout, expected_output, "{jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{own:?}");
        // Exception classes, names and report paths are backend-specific.
        for output in [jvm, own] {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(diagnostic), "{stderr}");
        }
    }
}

#[test]
fn offline_runtime_scope_is_not_treated_as_provided() {
    for (scope, accepted) in [("provided", true), ("runtime", false)] {
        let project = Project::new(scope);
        let release = project.0.join("repository/demo/scoped/1.0");
        fs::create_dir_all(&release).unwrap();
        fs::write(
            project.0.join("deps.edn"),
            r#"{:mvn/local-repo "repository" :deps {demo/scoped {:mvn/version "1.0"}}}"#,
        )
        .unwrap();
        fs::write(
            release.join("scoped-1.0.pom"),
            format!(
                "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>\
                 <artifactId>scoped</artifactId><version>1.0</version>\
                 <dependencyManagement><dependencies/></dependencyManagement>\
                 <dependencies><dependency><groupId>demo</groupId><artifactId>base</artifactId>\
                 <version>1.0</version><scope>{scope}</scope></dependency></dependencies></project>"
            ),
        )
        .unwrap();
        let mut jar =
            zip::ZipWriter::new(fs::File::create(release.join("scoped-1.0.jar")).unwrap());
        jar.start_file("demo/scoped.clj", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut jar, b"(ns demo.scoped)\n(def result :loaded)").unwrap();
        jar.finish().unwrap();
        fs::write(
            project.0.join(SCRIPT),
            "(ns probe (:require [demo.scoped :as scoped]))\n(prn scoped/result)\n",
        )
        .unwrap();

        let output = project.run("parenox", &[]);
        if accepted {
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert_eq!(output.stdout, b":loaded\n");
            assert!(output.stderr.is_empty(), "{output:?}");
        } else {
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            assert!(
                diagnostic.contains(
                    "Unsupported transitive Maven dependency demo/base 1.0 in demo/scoped 1.0"
                ),
                "{diagnostic}"
            );
        }
        assert!(!project.0.join("repository/demo/base").exists());
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn reduce_list_vector_and_nil_match_pinned_jvm() {
    let project = Project::pinned("reduce");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-reduce.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:sources 6 6 16 16 0 10]\n",
            ":zero-call\n",
            "[:no-steps true :empty true true :unused :single]\n",
            "[:wrappers true false true true :wrapped :plain]\n",
            "[:step 2]\n[:step 3]\n[:stopped-list 6]\n",
            "[:step 3]\n[:stopped-vector 13]\n",
            "[:one-unwrap true]\n[:nil-result nil]\n[:nested 4]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn reduce_arity_failures_match_pinned_jvm() {
    let project = Project::pinned("reduce-arity");
    for (fixture, expected_output, diagnostic, callee) in [
        (
            include_str!("fixtures/native-reduce-wrong.clj"),
            b":reducer\n:init\n:collection\n".as_slice(),
            "Wrong number of args (2) passed to:",
            "only-one",
        ),
        (
            "(reduce (do (prn :reducer) +))",
            b":reducer\n".as_slice(),
            "Wrong number of args (1) passed to:",
            "reduce",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), fixture).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
        assert_eq!(own.status, jvm.status, "{own:?}");
        assert_eq!(jvm.stdout, expected_output, "{jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{own:?}");
        for output in [jvm, own] {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr
                    .lines()
                    .any(|line| line.contains(diagnostic) && line.ends_with(callee)),
                "{stderr}"
            );
        }
    }
}

#[test]
fn reduce_rejects_unsupported_collection_without_calling_the_reducer() {
    let project = Project::new("reduce-unsupported");
    // The pinned JVM also accepts maps; this is a native subset boundary.
    fs::write(
        project.0.join(SCRIPT),
        "(reduce (fn [_ x] (prn :callback x)) nil (do (prn :collection) {:x 1}))",
    )
    .unwrap();
    let own = project.run("parenox", &[]);
    assert_eq!(own.status.code(), Some(1), "{own:?}");
    assert_eq!(own.stdout, b":collection\n", "{own:?}");
    let stderr = String::from_utf8_lossy(&own.stderr);
    assert!(
        stderr.contains("Parenox reduce supports nil, lists and vectors"),
        "{stderr}"
    );
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn if_let_patterns_and_sequence_predicates_match_pinned_jvm() {
    let project = Project::pinned("if-let");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-if-let.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            ":init\n[:then nil]\n[:then nil]\n",
            "[:else :outer]\n[:else :outer]\n[:else :outer]\nnil\n",
            "[:unpack [1 2 (3 4)] [1 nil nil] [nil nil nil] [1 2 nil] [1 2]]\n",
            "[:seq nil nil nil (nil) (1 2) (false)]\n",
            "[:empty true true true true false false]\n",
            ":compiled-init\n:compiled-init\n[:captures [1 nil (3 4)] :outside]\n",
            "[:tail 16 4501510]\n[[:shadow :local] [:shadow :local] (1)]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
fn rejects_sequence_and_binding_shapes_outside_the_native_subset() {
    let project = Project::new("unsupported-if-let");
    for (fixture, stdout, diagnostic) in [
        (
            "(if-let [[[x]] (do (prn :init) [[1]])] x :none)",
            "",
            "Parenox if-let vector binding requires simple symbol names",
        ),
        (
            "(fn [xs] (if-let [[[x]] xs] x :none))",
            "",
            "Parenox if-let vector binding requires simple symbol names",
        ),
        (
            "(if-let [[x] (do (prn :init) \"ab\")] (prn :then x) (prn :else))",
            ":init\n",
            "Parenox vector binding supports nil, lists, vectors and map entries",
        ),
        (
            "((fn [xs] (if-let [[x] xs] (prn :then x) (prn :else))) true)",
            "",
            "Parenox vector binding supports nil, lists, vectors and map entries",
        ),
        ("(prn (seq 42))", "", "Parenox seq supports"),
        (
            "(prn (empty? \"\"))",
            "",
            "Parenox empty? supports nil, lists, vectors, maps and queues",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), fixture).unwrap();
        let own = project.run("parenox", &[]);
        assert_eq!(own.status.code(), Some(1), "{fixture}: {own:?}");
        assert_eq!(own.stdout, stdout.as_bytes(), "{fixture}: {own:?}");
        let stderr = String::from_utf8_lossy(&own.stderr);
        assert!(stderr.contains("generated.clj:"), "{fixture}: {stderr}");
        assert!(stderr.contains(diagnostic), "{fixture}: {stderr}");
    }
}

fn private_var_project(name: &str) -> Project {
    let project = Project::pinned_with(name, r#":paths ["src"]"#);
    let source = project.0.join("src/portable/private_lib.clj");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(source, include_str!("fixtures/native-private-var-lib.clj")).unwrap();
    project
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn private_vars_and_redefinitions_match_pinned_jvm() {
    let project = private_var_project("private-vars");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-private-vars.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            ":lib-loaded\n",
            "[:public [11 12 13 14]]\n",
            "[:compiled-internal [2 3 4 5]]\n",
            "[:internal 2 3 true]\n",
            "[:late-read [21 22 23 24]]\n",
            "[:republished :republished-value :republished-function]\n",
            "[:public-again [31 32 33 34] 35]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn private_vars_reject_new_outside_references_like_pinned_jvm() {
    let project = private_var_project("private-var-rejections");
    for name in ["lib/hidden", "portable.private-lib/hidden"] {
        let call = format!("({name} (do (prn :unexpected) 0))");
        for form in [
            format!("(prn {name})"),
            call.clone(),
            format!("(fn [] {name})"),
            format!("(fn [] {call})"),
        ] {
            fs::write(
                project.0.join(SCRIPT),
                format!(
                    "(ns portable.private-client (:require [portable.private-lib :as lib]))\n\
                     (prn :before)\n\
                     {form}\n"
                ),
            )
            .unwrap();
            let jvm = project.run("jvm", &[]);
            let own = project.run("parenox", &[]);
            assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
            assert_eq!(own.status, jvm.status, "{form}: {own:?}");
            assert_eq!(jvm.stdout, b":lib-loaded\n:before\n", "{form}: {jvm:?}");
            assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");

            // The JVM may mention the written alias in a value reference.
            let jvm_error = String::from_utf8_lossy(&jvm.stderr);
            assert!(
                jvm_error.contains("/hidden is not public"),
                "{form}: {jvm_error}"
            );
            let own_error = String::from_utf8_lossy(&own.stderr);
            assert!(
                own_error.contains("generated.clj:3:"),
                "{form}: {own_error}"
            );
            assert!(
                own_error.contains("var: #'portable.private-lib/hidden is not public"),
                "{form}: {own_error}"
            );
        }
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn private_main_alias_matches_pinned_jvm_without_java() {
    let project = Project::pinned_with(
        "private-main",
        r#":paths ["src"]
           :aliases {:app {:main-opts ["-m" "portable.private-app" "from alias"]}}"#,
    );
    let source = project.0.join("src/portable/private_app.clj");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(source, include_str!("fixtures/native-private-main.clj")).unwrap();

    let run = |backend| {
        project
            .runtime(backend)
            .args(["--alias", "app", "--", "", "--flag", "λ🙂"])
            .output()
            .unwrap()
    };
    let jvm = run("jvm");
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:load (\"from alias\" \"\" \"--flag\" \"λ🙂\")]\n",
            "[:main \"from alias\" (\"\" \"--flag\" \"λ🙂\") ",
            "(\"from alias\" \"\" \"--flag\" \"λ🙂\") \"NO_SOURCE_PATH\"]\n",
        )
        .as_bytes()
    );
    let own = run("parenox");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn compiled_loop_bindings_and_recur_match_pinned_jvm() {
    let project = Project::pinned("compiled-loop");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-compiled-loop.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:init-a 40]\n[:init-b 0]\n[:init-n 10]\n",
            "[:left 10]\n[:right 1]\n[:left 1]\n[:right 11]\n[:left 11]\n[:right 2]\n",
            "[:sequential [12 2 0 40]]\n[:captures [12 11]]\n[:nested [20 10]]\n",
            "[:staged [:vector-before [:arg-before :middle :arg-after] :second-loop [1 5]]]\n",
            "[:zero [:ok :also-ok nil nil]]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn compiled_loop_rejects_bad_recur_before_effects_like_pinned_jvm() {
    let project = Project::pinned("compiled-loop-errors");
    for (body, diagnostic) in [
        (
            "(loop [x (do (prn :init) n)] (recur (do (prn :arg) x) 0))",
            "Mismatched argument count to recur, expected: 1 args, got: 2",
        ),
        (
            "(loop* [x (do (prn :init) n)] [(recur (do (prn :arg) x))])",
            "Can only recur from tail position",
        ),
        (
            "(loop [x (recur n spare)] x)",
            "Can only recur from tail position",
        ),
    ] {
        fs::write(
            project.0.join(SCRIPT),
            format!(
                "(prn :before)\n\
                 (defn invalid [n spare]\n\
                   (prn :body)\n\
                   {body})\n\
                 (invalid 1 2)\n"
            ),
        )
        .unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{body}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{body}: {own:?}");
        assert_eq!(jvm.stdout, b":before\n", "{body}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{body}: {own:?}");
        for output in [jvm, own] {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(diagnostic), "{body}: {stderr}");
        }
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn known_class_values_and_predicates_match_pinned_jvm() {
    let project = Project::pinned("class-values");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-class-values.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:classes java.lang.Object java.lang.Object java.lang.Class java.lang.Class ",
            "java.lang.Long java.lang.Long java.lang.Boolean java.lang.Boolean ",
            "java.lang.String java.lang.String clojure.lang.IEditableCollection]\n",
            "[:scalars true false true false true false false true true false]\n",
            "[:editable true true true true false false false false]\n",
            "[:nil true false false]\n[:shadow :local java.lang.String]\n",
            "[:compiled [java.lang.String true true] [java.lang.String false false]]\n",
            "[:text \"class java.lang.String\" \"interface clojure.lang.IEditableCollection\"]\n",
            "java.lang.Long clojure.lang.IEditableCollection\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn transient_map_aliases_and_results_match_pinned_jvm() {
    let project = Project::pinned("transient-map");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-transient-map.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:aliases 6 6]\n[:edited 8 8]\n",
            "[:live 10 :nil-key nil :fallback]\n",
            "[:frozen 8 10 2 :nil-key true nil]\n",
            "[:original 5 1 false false]\n[:direct 1 1 true]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn frozen_transient_aliases_fail_like_pinned_jvm() {
    let project = Project::pinned("transient-map-errors");
    for (form, expected_output) in [
        ("(count t)", b"[:frozen 2]\n".as_slice()),
        ("(get t :a)", b"[:frozen 2]\n".as_slice()),
        (
            "((fn [alias] (let [again persistent!] (again alias))) t)",
            b"[:frozen 2]\n".as_slice(),
        ),
        (
            "((fn [alias] (assoc! alias :a (do (prn :arg) 9))) t)",
            b"[:frozen 2]\n:arg\n".as_slice(),
        ),
    ] {
        fs::write(
            project.0.join(SCRIPT),
            format!(
                "(let [t (transient {{:a 1}})\n\
                   alias (assoc! t :b 2)\n\
                   frozen (persistent! alias)]\n\
                 (prn [:frozen (count frozen)])\n\
                 {form})\n\
                 (prn :unreachable)\n"
            ),
        )
        .unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output, "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        for output in [jvm, own] {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("Transient used after persistent! call"),
                "{form}: {stderr}"
            );
        }
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn sequence_steps_and_tail_views_match_pinned_jvm() {
    let project = Project::pinned("sequence-steps");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-next.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:nil [nil nil nil]]\n",
            "[:empty [nil nil nil] [nil nil nil]]\n",
            "[:single [nil nil nil] [nil nil nil]]\n",
            "[:two [(nil) nil nil] [(false) false nil]]\n",
            "[:seq [(nil 3 4) nil (3 4)] [(nil 3 4) nil (3 4)]]\n",
            "[:direct (false) :keep (:tail)]\n",
            "[:visible-tail 3 20 true (20 30 40) 90]\n",
            "[:nested [(1 nil false :last) 1 (:last)] (false :last) nil]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn let_vector_destructuring_matches_pinned_jvm() {
    let project = Project::pinned("let-destructure");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-let-destructure.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            ":initializer\n[:second 3]\n",
            "[:interpreted [3 nil 5 (3 4)] [false nil] [nil nil nil] :empty-pattern 2]\n",
            "[:compiled [1 2 3 (2 3 4)] [:first [1 (2 3)] :outer]]\n",
            "[:tails 3 3]\n",
            "[:map-entry [:k 41 nil] [:a (nil)]]\n",
            "[:raw-let :symbol]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn compiled_transient_and_entry_pipeline_matches_pinned_jvm() {
    let project = Project::pinned("wide-pipeline");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-wide-pipeline.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:pipeline {:total 42, :missing nil} {:source :example} {:total 10, :missing nil} [:missing nil] [:total 42] true]\n",
            "[:collection 42 31 [[:total 42] [:missing nil]] {:total 42} {:source :example} false true]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn anonymous_literals_and_quoted_symbols_match_pinned_jvm() {
    let project = Project::pinned("anonymous-literals");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-anonymous.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:fixed 11 0 :called]\n[1 nil]\n[:rest nil 2]\n",
            "[:captures 42 [:argument :source-name] 11]\n",
            "[:quoted true true true true true true]\n",
            "[:stable-symbol true]\n[:distinct-literals true]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn lazy_map_demands_the_same_callbacks_as_pinned_jvm() {
    let project = Project::pinned("lazy-map");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-lazy-map.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:list-created :truthy]\n[:step 0]\n[:seq false]\n[:first 1]\n",
            "[:step 1]\n[:second 2]\n[:next 2]\n[:step 2]\n[:nnext 3]\n",
            "[:step 3]\n[:count 4 4]\n:vector-created\n",
            "[:step 4]\n[:step 5]\n[:step 6]\n[:vector [5 5 false]]\n",
            ":entry-created\n[:step 7]\n[:step 8]\n[:entry 8 9 true]\n",
            "[:nil :truthy nil true]\n[:step 9]\n[:step 10]\n[:apply [:given 10 11]]\n",
            ":slice-created\n[:slice-step 1]\n[:slice-step 31]\n[:slice-first 1]\n",
            "[:slice-step 32]\n[:slice-step 35]\n[:slice-count 35]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn apply_forces_a_finite_map_before_fixed_arity_error() {
    let project = Project::pinned("lazy-apply");
    fs::write(
        project.0.join(SCRIPT),
        "(apply (fn [x] x) (map #(do (prn [:step %]) %) '(0 1 2)))",
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    let own = project.run("parenox", &[]);
    assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(jvm.stdout, b"[:step 0]\n[:step 1]\n[:step 2]\n", "{jvm:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    for output in [jvm, own] {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Wrong number of args (3)"), "{stderr}");
    }
}

#[test]
fn rejects_lazy_map_as_an_apply_tail_for_builtins_without_forcing_it() {
    let project = Project::new("lazy-apply-builtin");
    fs::write(
        project.0.join(SCRIPT),
        "(apply + (map #(do (prn :not-called) %) '(1 2)))",
    )
    .unwrap();
    let own = project.run("parenox", &[]);
    assert_eq!(own.status.code(), Some(1), "{own:?}");
    assert!(own.stdout.is_empty(), "{own:?}");
    let stderr = String::from_utf8_lossy(&own.stderr);
    assert!(stderr.contains("requires a compiled function"), "{stderr}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn every_short_circuits_like_pinned_jvm() {
    let project = Project::pinned("every");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-every.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:seen 0]\n[:seen []]\n[:seen false]\n[:false false]\n",
            "[:seen 0]\n[:seen nil]\n[:nil false]\n",
            "[:empty true true true true]\n",
            "[:entry :zero 0]\n[:entry :vector []]\n[:entry :stop nil]\n[:map false]\n",
            "[:seen 0]\n[:seen []]\n[:indirect true]\n[:reduced-is-truthy true]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn complement_captures_predicates_and_matches_pinned_truthiness() {
    let project = Project::pinned("complement");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-complement.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:predicate nil]\n[:predicate (false)]\n[:predicate (0 nil)]\n",
            "[:predicate ([] 1 2)]\n[:negated true true false false]\n",
            "[:before false false]\n[:after true true]\n[:builtin false true]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn complement_reports_call_errors_after_argument_effects() {
    let project = Project::pinned("complement-errors");
    for (form, expected_output, jvm_error, native_error) in [
        (
            "(let [f (complement nil)] (prn :created) (f (do (prn :argument) 1)))",
            b":created\n:argument\n".as_slice(),
            "NullPointerException",
            "value is not a supported function",
        ),
        (
            "(let [f (complement (fn [x] (prn x)))]\n\
               (prn :created) (f (do (prn :first) 1) (do (prn :second) 2) (do (prn :third) 3)))",
            b":created\n:first\n:second\n:third\n".as_slice(),
            "Wrong number of args (3)",
            "Wrong number of args (3)",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output, "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        assert!(
            String::from_utf8_lossy(&jvm.stderr).contains(jvm_error),
            "{form}: {jvm:?}"
        );
        assert!(
            String::from_utf8_lossy(&own.stderr).contains(native_error),
            "{form}: {own:?}"
        );
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn apply_variadic_lazy_tail_bounds_and_memoization_match_pinned_jvm() {
    let project = Project::pinned("lazy-variadic");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-lazy-variadic.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:step 0]\n[:step 1]\n:body\n[:rest-only :unused]\n",
            "[:step 0]\n[:step 1]\n[:step 2]\n[:step 3]\n[:body 0 1 false]\n[:two :unused]\n",
            "[:step 0]\n[:step 1]\n[:step 2]\n[:body :a 0 false]\n[:prefix-one :unused]\n",
            "[:step 0]\n[:step 1]\n[:body :a :b false]\n[:prefix-two :unused]\n",
            "[:step 0]\n[:step 1]\n[:body 0 1 true]\n[:exact-two :unused]\n",
            "[:fixed-zero :fixed-zero]\n[:step 7]\n[:fixed-one [:fixed-one 7]]\n",
            "[:step 8]\n[:step 9]\n[:step 10]\n[:var-overload [:variadic 8 9]]\n",
            "[:step 0]\n[:body :a :b]\n:returned\n[:step 1]\n[:tail :prefix 0 0 1 1]\n",
            "[:vector-step 0]\n[:vector-step 31]\n[:vector-first 1]\n",
            "[:vector-step 32]\n[:vector-count 34]\n",
            "[:step 0]\n[:step 1]\n[:step 2]\n[:step 3]\n[:read 0 1]\n[:composed false]\n",
            "[:step 0]\n[:body :a :b]\n:returned-four\n[:step 1]\n",
            "[:tail-four :first-prefix :second-prefix 0 1 0]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn apply_variadic_short_lazy_tail_reports_arity_like_pinned_jvm() {
    let project = Project::pinned("lazy-variadic-arity");
    fs::write(
        project.0.join(SCRIPT),
        "(apply (fn [a b & xs] (prn :unreached a b xs)) (map #(do (prn [:step %]) %) '(7)))",
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    let own = project.run("parenox", &[]);
    assert_eq!(jvm.status.code(), Some(1), "{jvm:?}");
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(jvm.stdout, b"[:step 7]\n", "{jvm:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    for output in [jvm, own] {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Wrong number of args (1)"), "{stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn persistent_queue_operations_match_pinned_jvm() {
    let project = Project::pinned("persistent-queue");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-queue.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:empty false :truthy true 0 nil nil nil 0 nil nil]\n",
            "[:class true true true false true true]\n",
            ":put-nil\n:put-first\n",
            "[:fifo [(nil :first :middle) 3 nil :first (:first :middle :last) nil]]\n",
            "[:reads nil :a (:a :b) (:b) 2]\n",
            "[:into (:new nil) [nil :a :b] (:b :a nil :existing) (:old nil :a :b)]\n",
            "[:equality true true false true]\n",
            "[:meta {:keep true} {:keep true} {:keep true} {:keep true} {:keep true} nil]\n",
            "[:empty-keeps-class true nil]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
fn recognizing_the_queue_field_does_not_enable_other_java_fields() {
    let project = Project::new("unsupported-java-fields");
    // JVM Clojure can resolve the Long field. The native runner supports
    // only the explicit PersistentQueue/EMPTY literal, not Java reflection.
    for (form, symbol) in [
        ("(prn java.lang.Long/MAX_VALUE)", "java.lang.Long/MAX_VALUE"),
        ("((fn [] (prn Long/MAX_VALUE)))", "Long/MAX_VALUE"),
        (
            "(prn clojure.lang.PersistentQueue/NOT_A_FIELD)",
            "clojure.lang.PersistentQueue/NOT_A_FIELD",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let own = project.run("parenox", &[]);
        assert_eq!(own.status.code(), Some(1), "{form}: {own:?}");
        assert!(own.stdout.is_empty(), "{form}: {own:?}");
        let stderr = String::from_utf8_lossy(&own.stderr);
        assert!(stderr.contains("Unable to resolve symbol:"), "{stderr}");
        assert!(stderr.contains(symbol), "{stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn long_signs_and_compare_match_pinned_jvm() {
    let project = Project::pinned("numeric-predicates");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-numeric-predicates.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:signs [true false] [true false] [false false] [false true] [false true]]\n",
            "[:crossed -1 1 0 0 -1 -1]\n[:nil 0 -1 1]\n",
            ":script-left\n:script-right\n:compiled-left\n:compiled-right\n",
            "[:effects 1 -1]\n[:indirect [true false -1] [false true 1]]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn numeric_arity_errors_match_pinned_jvm() {
    let project = Project::pinned("numeric-arity");
    for (form, expected_output, diagnostic) in [
        ("(neg?)", ":before\n", "Wrong number of args (0)"),
        (
            "(pos? (do (prn :unreached) 1) (do (prn :also-unreached) 2))",
            ":before\n",
            "Wrong number of args (2)",
        ),
        (
            "(defn cannot-compile [] (compare (do (prn :unreached) 1)))",
            ":before\n",
            "Wrong number of args (1)",
        ),
        (
            "((fn [cmp] (cmp (do (prn :argument) 1))) compare)",
            ":before\n:argument\n",
            "Wrong number of args (1)",
        ),
        (
            "(let [sign pos?] (sign (do (prn :first) 1) (do (prn :second) 2)))",
            ":before\n:first\n:second\n",
            "Wrong number of args (2)",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        for output in [jvm, own] {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(diagnostic), "{form}: {stderr}");
        }
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn numeric_type_errors_follow_argument_effects() {
    let project = Project::pinned("numeric-type");
    for (form, expected_output, native_error) in [
        (
            "(neg? (do (prn :number) \"not a Long\"))",
            ":number\n",
            "Expected Long",
        ),
        (
            "((fn [p] (p (do (prn :value) false))) pos?)",
            ":value\n",
            "Expected Long",
        ),
        (
            "((fn [cmp] (cmp (do (prn :left) false) (do (prn :right) 1))) compare)",
            ":left\n:right\n",
            "Parenox compare supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        assert!(
            String::from_utf8_lossy(&jvm.stderr).contains("ClassCastException"),
            "{form}: {jvm:?}"
        );
        assert!(
            String::from_utf8_lossy(&own.stderr).contains(native_error),
            "{form}: {own:?}"
        );
    }
}

#[test]
fn compare_rejects_ordering_outside_long_and_nil() {
    let project = Project::new("unsupported-compare");
    // JVM compares String/String and permits nil against any object.
    // The native runner deliberately supports only Long and nil.
    for form in [r#"(prn (compare "z" "a"))"#, "(prn (compare nil []))"] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let own = project.run("parenox", &[]);
        assert_eq!(own.status.code(), Some(1), "{form}: {own:?}");
        assert!(own.stdout.is_empty(), "{form}: {own:?}");
        let stderr = String::from_utf8_lossy(&own.stderr);
        assert!(stderr.contains("Parenox compare supports"), "{stderr}");
        assert!(stderr.contains("Long"), "{stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn lazy_seq_concat_rest_and_when_let_match_pinned_jvm() {
    let project = Project::pinned("lazy-concat");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-concat.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:capture-force :local]\n[:captured :local :updated :local]\n",
            ":prepare-empty\n:prepare-left\n:prepare-right\n[:created :truthy]\n",
            "[:force :empty]\n[:force :left]\n:after-rest\n[:first nil nil]\n",
            "[:left-tail :a]\n:after-second-rest\n[:force :right]\n[:right-tail :b :b]\n",
            "[:force :trailing]\n[:all 4 4]\n",
            "[:force :next-left]\n[:force :next-right]\n[:next 2]\n",
            "[:map-step 0]\n:after-map-rest\n[:map-step 1]\n[:mapped-tail 1 1 0]\n",
            ":chunk-created\n[:chunk-step 0]\n[:chunk-step 31]\n[:chunk-first 0 1]\n",
            "[:chunk-step 32]\n[:force :after-chunk]\n[:chunk-count 35]\n",
            "[:empty false true 0 () () () (1 2) (2) :one]\n",
            ":when-init\n:when-body\n:nil-init\n[:walk 0]\n[:walk 1]\n",
            "[:when-let [nil 0] nil nil]\n",
            ":outer-created\n:outer-forced\n[:force :inner]\n[:outer-first :head]\n",
            ":outer-rest-created\n[:force :tail]\n[:outer-tail :tail]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn lazy_non_seqable_values_fail_only_when_demanded() {
    let project = Project::pinned("lazy-non-seqable");
    for (form, expected_output) in [
        (
            "(let [xs (lazy-seq (prn :thunk) 42)] (prn :created) (first xs))",
            b":created\n:thunk\n".as_slice(),
        ),
        (
            "(let [xs (concat '(1) 42)] (prn :created) (prn [:first (first xs)]) (second xs))",
            b":created\n[:first 1]\n".as_slice(),
        ),
    ] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output, "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_error = String::from_utf8_lossy(&jvm.stderr);
        let own_error = String::from_utf8_lossy(&own.stderr);
        assert!(
            jvm_error.contains("Don't know how to create ISeq"),
            "{jvm_error}"
        );
        assert!(
            own_error.contains("Parenox lazy sequence supports"),
            "{own_error}"
        );
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn letfn_groups_and_escaping_members_match_pinned_jvm() {
    let project = Project::pinned("letfn");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-letfn.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:mutual [:even :odd :even :odd]]\n",
            "[:escaped 42 true true]\n[:identity [true true false]]\n",
            "[:shadow :outer [:member :parameter] :outer]\n[:duplicates [:last :last]]\n",
            "[:arity [:zero [:fixed 1] [:variadic 1 (2 3)]]]\n",
            "[:member-recur [5000 (:x :y)]]\n[:enclosing-recur 3 3]\n[:empty nil]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn letfn_errors_match_pinned_effect_timing() {
    let project = Project::pinned("letfn-errors");
    for (form, expected_output, jvm_error, native_error) in [
        (
            "(letfn [(choose ([] :zero) ([a b] [a b]))]\n\
               (prn :body) (choose (do (prn :argument) 7)))",
            ":before\n:body\n:argument\n",
            "Wrong number of args (1)",
            "Wrong number of args (1)",
        ),
        (
            "((fn [] (letfn [(choose [a b & xs] xs)]\n\
                        (prn :body) (choose (do (prn :argument) 7)))))",
            ":before\n:body\n:argument\n",
            "Wrong number of args (1)",
            "Wrong number of args (1)",
        ),
        (
            "(letfn [(valid [] :value) (unused [] (future-global))]\n\
               (prn :unreached) (valid))\n\
             (defn future-global [] :too-late)",
            ":before\n",
            "Unable to resolve symbol: future-global",
            "future-global",
        ),
        (
            "(letfn [(looping [n] [(recur n)])] (prn :unreached))",
            ":before\n",
            "Can only recur from tail position",
            "Can only recur from tail position",
        ),
        (
            "(letfn [invalid] (prn :unreached))",
            ":before\n",
            "macroexpanding letfn",
            "letfn",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        assert!(
            String::from_utf8_lossy(&jvm.stderr).contains(jvm_error),
            "{form}: {jvm:?}"
        );
        assert!(
            String::from_utf8_lossy(&own.stderr).contains(native_error),
            "{form}: {own:?}"
        );
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn map_entry_sequences_and_cons_demand_match_pinned_jvm() {
    let project = Project::pinned("map-seq-cons");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-map-seq-cons.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:map-predicate false true false false false false true]\n",
            "[:views [([:a nil] [nil :found] [:b false]) :a nil true [:a nil] [nil :found] ",
            "([nil :found] [:b false]) ([nil :found] [:b false]) ([:b false])]]\n",
            "[:metadata {:source :keep} nil nil]\n",
            "[:empty nil nil nil () nil nil () nil]\n",
            "[:into [[:a nil] [nil :found] [:b false]] {nil :found, :b false}]\n",
            "[:lazy-map-head :a nil]\n[:concat :a nil [:b false] 4]\n",
            "[:map-tail :start :a nil 4]\n",
            ":head-argument\n:tail-argument\n:constructed\n[:head :head]\n",
            ":rest-taken\n[:force :rest]\n[:rest-first :tail :tail]\n[:second :tail 3]\n",
            ":next-constructed\n[:force :next]\n[:next :tail]\n",
            "[:single false nil 1 0 nil]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn cons_invalid_types_fail_at_the_same_demand_boundary_as_jvm() {
    let project = Project::pinned("cons-invalid-tail");
    for (form, expected_output, native_error) in [
        (
            "(cons (do (prn :head) 1) (do (prn :tail) 42))",
            b":head\n:tail\n".as_slice(),
            "Parenox cons tail supports",
        ),
        (
            "(let [xs (cons 1 (lazy-seq (prn :forced) 42))]\n\
               (prn [:first (first xs)]) (rest xs) (prn :after-rest) (next xs))",
            b"[:first 1]\n:after-rest\n:forced\n".as_slice(),
            "Parenox lazy sequence supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output, "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_error = String::from_utf8_lossy(&jvm.stderr);
        let own_error = String::from_utf8_lossy(&own.stderr);
        assert!(
            jvm_error.contains("Don't know how to create ISeq"),
            "{jvm_error}"
        );
        assert!(own_error.contains(native_error), "{own_error}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn last_and_butlast_match_pinned_jvm_demand_and_chunking() {
    let project = Project::pinned("sequence-ends");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-sequence-ends.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    let mut expected = concat!(
        "[:empty [nil nil] [nil nil] [nil nil] [nil nil] [nil nil]]\n",
        "[:one [nil nil] [7 nil] [:only nil] [nil nil]]\n",
        "[:nil-last [nil (1)] [nil (1)] [nil (1)]]\n",
        "[:map :b false true ([:a nil] [nil :found]) :a :found true]\n",
        "[:entry [1 (:k)]]\n[:indirect [3 (1 2)]]\n",
        ":map-created\n[:mapped 0]\n[:mapped 1]\n[:mapped nil]\n",
        "[:mapped-last nil]\n[:mapped-memo (0 1) nil (0 1)]\n",
        ":streams-created\n:start-last\n[:terminal :last]\n[:stream-last :final :final]\n",
        ":start-butlast\n[:terminal :butlast]\n[:stream-butlast (nil) (nil)]\n",
    )
    .to_owned();
    for label in [":list", ":mapped", ":stream"] {
        writeln!(
            expected,
            "[:chunk-created {label}]\n[:chunk-step {label} 0]\n[:chunk-step {label} 31]\n\
             [:chunk-first {label} 0]\n[:chunk-step {label} 32]\n[:chunk-count {label} 34]"
        )
        .unwrap();
    }
    assert_eq!(jvm.stdout, expected.as_bytes());
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn last_and_butlast_report_errors_after_argument_effects() {
    let project = Project::pinned("sequence-ends-errors");
    for (form, expected_output, jvm_error, native_error) in [
        (
            "(last)",
            ":before\n",
            "Wrong number of args (0)",
            "Wrong number of args (0)",
        ),
        (
            "(butlast (do (prn :left) '(1)) (do (prn :right) nil))",
            ":before\n:left\n:right\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
        (
            "((fn [op] (op (do (prn :left) nil) (do (prn :right) nil))) last)",
            ":before\n:left\n:right\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
        (
            "(last (do (prn :scalar) 42))",
            ":before\n:scalar\n",
            "Don't know how to create ISeq",
            "Parenox last supports",
        ),
        (
            "((fn [op] (op (do (prn :scalar) 42))) butlast)",
            ":before\n:scalar\n",
            "Don't know how to create ISeq",
            "Parenox butlast supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, expected_output.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_stderr = String::from_utf8_lossy(&jvm.stderr);
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(jvm_stderr.contains(jvm_error), "{form}: {jvm_stderr}");
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn identity_preserves_values_and_lazy_demand_on_pinned_jvm() {
    let project = Project::pinned("identity");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-identity.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            ":one-argument\n[:plain nil false 0]\n",
            "[:values true {:source :original} :k nil true]\n",
            "[:functions true true 41 42]\n",
            ":map-created\n[:mapped nil]\n[:map-first nil nil nil]\n",
            "[:mapped :value]\n[:map-last :value :value]\n",
            ":lazy-created\n:thunk\n[:lazy-first :head :head]\n",
            "[:lazy-last :tail :tail]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn identity_wrong_arities_follow_argument_effects_on_pinned_jvm() {
    let project = Project::pinned("identity-errors");
    for (form, arity, effects) in [
        ("(identity)", 0, ":before\n"),
        (
            "(identity (do (prn :left) nil) (do (prn :right) false))",
            2,
            ":before\n:left\n:right\n",
        ),
        (
            "((fn [] (clojure.core/identity (prn :left) (prn :right))))",
            2,
            ":before\n:left\n:right\n",
        ),
        (
            "((fn [op] (op (prn :left) (prn :right))) identity)",
            2,
            ":before\n:left\n:right\n",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, effects.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        for stderr in [&jvm.stderr, &own.stderr] {
            let error = String::from_utf8_lossy(stderr);
            assert!(
                error.contains(&format!("Wrong number of args ({arity})"))
                    && error.contains("identity"),
                "{form}: {error}"
            );
        }
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn keep_matches_pinned_jvm_chunking_and_memoization() {
    let project = Project::pinned("keep");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-keep.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            ":created\n[:empty nil nil nil]\n",
            "[:list-step nil]\n[:list-step false]\n[:first false false]\n",
            "[:list-step nil]\n[:list-step :kept]\n[:next :kept :kept]\n",
            "[:list-step nil]\n[:end nil nil]\n",
            ":vector-created\n[:vector-step 0]\n[:vector-step 31]\n[:vector-first 0 0]\n",
            "[:vector-step 32]\n[:vector-step 63]\n[:vector-step 64]\n[:vector-step 67]\n",
            "[:vector-next 64 64]\n[:vector-end nil]\n",
            ":slice-created\n[:slice-step 1]\n[:slice-step 31]\n[:slice-first 1]\n",
            "[:slice-step 32]\n[:slice-step 35]\n[:slice-next 32]\n[:slice-end nil]\n",
            ":entry-created\n[:list-step :k]\n[:list-step nil]\n[:entry-first :k]\n[:entry-end nil]\n",
            ":map-created\n[:map-step :a]\n[:map-step :b]\n[:map-first :b false true]\n[:map-end nil]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn keep_errors_match_pinned_jvm_effect_boundaries() {
    let project = Project::pinned("keep-errors");
    for (form, effects, jvm_error, native_error) in [
        (
            "(keep)",
            ":before\n",
            "Wrong number of args (0)",
            "Wrong number of args (0)",
        ),
        (
            "(keep (prn :callback) (prn :source) (prn :extra))",
            ":before\n:callback\n:source\n:extra\n",
            "Wrong number of args (3)",
            "Wrong number of args (3)",
        ),
        (
            "((fn [op] (op (prn :callback) (prn :source) (prn :extra))) keep)",
            ":before\n:callback\n:source\n:extra\n",
            "Wrong number of args (3)",
            "Wrong number of args (3)",
        ),
        (
            "(let [xs (keep identity 42)] (prn :created) (first xs))",
            ":before\n:created\n",
            "Don't know how to create ISeq",
            "Parenox keep source supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, effects.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_stderr = String::from_utf8_lossy(&jvm.stderr);
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(jvm_stderr.contains(jvm_error), "{form}: {jvm_stderr}");
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn keep_reports_unsupported_transducers_and_lazy_sources() {
    let project = Project::pinned("keep-unsupported");
    for (form, jvm_effects, native_effects, native_error) in [
        (
            "(keep (do (prn :callback-expression) identity))",
            ":callback-expression\n",
            ":callback-expression\n",
            "Parenox keep transducers are unsupported",
        ),
        (
            "(let [xs (keep identity (lazy-seq (prn :forced) [1]))]\n\
               (prn :created) (prn (first xs)))",
            ":created\n:forced\n1\n",
            ":created\n",
            "Parenox keep source supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), form).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(0), "{form}: {jvm:?}");
        assert_eq!(own.status.code(), Some(1), "{form}: {own:?}");
        assert_eq!(jvm.stdout, jvm_effects.as_bytes(), "{form}: {jvm:?}");
        assert!(jvm.stderr.is_empty(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, native_effects.as_bytes(), "{form}: {own:?}");
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn volatiles_match_pinned_jvm_reads_writes_and_swap_evaluation_order() {
    let project = Project::pinned("volatiles");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-volatiles.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:initial nil nil true false]\n[:prefix nil :shadow]\n",
            "[:reset false false]\n[:previous false]\n[:swap nil nil]\n",
            "[:target 1]\n[:function 10 20]\n[:target 2]\n[:arg 30]\n[:suffix 10]\n",
            "[:callback 30 2 :done 10 40]\n[:done 32 32 40 2]\n",
            "[:retained 5 5 10 10]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn volatile_errors_match_pinned_jvm_effect_boundaries() {
    let project = Project::pinned("volatile-errors");
    for (form, effects, jvm_error, native_error) in [
        (
            "(volatile!)",
            ":before\n",
            "Wrong number of args (0)",
            "Wrong number of args (0)",
        ),
        (
            "(volatile! (prn :left) (prn :right))",
            ":before\n:left\n:right\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
        (
            "((fn [op] (op (prn :left) (prn :right))) deref)",
            ":before\n:left\n:right\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
        (
            "(vreset! (prn :target))",
            ":before\n:target\n",
            "Wrong number of args (1)",
            "Wrong number of args (1)",
        ),
        (
            "(vswap!)",
            ":before\n",
            "Wrong number of args (0)",
            "vswap! requires a volatile expression and a function",
        ),
        (
            "((fn [] (prn :unreached) (vswap! (prn :target))))",
            ":before\n",
            "Wrong number of args (1)",
            "vswap! requires a volatile expression and a function",
        ),
        (
            "((fn [] (let [cell (do (prn :unreached) (volatile! 0))] (vswap! cell))))",
            ":before\n",
            "Wrong number of args (1)",
            "vswap! requires a volatile expression and a function",
        ),
        (
            "(let [v (volatile! 1)] (deref v (prn :timeout) (prn :default)))",
            ":before\n:timeout\n:default\n",
            "java.util.concurrent.Future",
            "Parenox timed deref is unsupported",
        ),
        (
            "(let [turn (volatile! 0) v (volatile! 10)]\n\
               (vswap! (do (vreset! turn (inc @turn)) (prn [:target @turn])\n\
                           (if (= @turn 1) nil v))\n\
                       (do (prn :function) (fn [x y] (prn [:callback x y]) x))\n\
                       (do (prn :arg) 9)))",
            ":before\n[:target 1]\n:function\n[:target 2]\n:arg\n[:callback 10 9]\n",
            "NullPointerException",
            "Parenox vreset! requires a volatile",
        ),
        (
            "(let [v (volatile! 1)]\n\
               (vswap! v (fn [x] (prn [:previous x @v])\n\
                                 (identity (vreset! v :inner) :extra))))",
            ":before\n[:previous 1 1]\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, effects.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_stderr = String::from_utf8_lossy(&jvm.stderr);
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(jvm_stderr.contains(jvm_error), "{form}: {jvm_stderr}");
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}

#[test]
fn interpreted_let_reports_bad_volatile_swap_when_evaluation_reaches_it() {
    let project = Project::new("volatile-interpreted-let");
    fs::write(
        project.0.join(SCRIPT),
        "(prn :before)\n\
         (let [cell (do (prn :initializer) (volatile! 0))] (vswap! cell))\n",
    )
    .unwrap();
    let own = project.run("parenox", &[]);
    assert_eq!(own.status.code(), Some(1), "{own:?}");
    // Unlike the Clojure compiler, the native script evaluator does not
    // expand the whole let body before running the initializer.
    assert_eq!(own.stdout, b":before\n:initializer\n");
    let error = String::from_utf8_lossy(&own.stderr);
    assert!(
        error.contains("vswap! requires a volatile expression and a function"),
        "{error}"
    );
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn persistent_sets_match_pinned_jvm_membership_and_equality() {
    let project = Project::pinned("sets");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-sets.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            ":add-left\n:add-right\n",
            "[:original true true false true]\n",
            "[:changed true true true false false]\n",
            "[:quoted true true true true false]\n",
            "[:structural true true true true true true false]\n",
            "[:compiled [true true false true] true]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn duplicate_set_forms_fail_during_reading_like_pinned_jvm() {
    let project = Project::pinned("sets-reader-errors");
    for form in [
        "#{1 1}",
        "#{nil nil}",
        "#{false false}",
        "#{(1 2) [1 2]}",
        "#{{:a 1 :b 2} {:b 2 :a 1}}",
        "#{'name (quote name)}",
        "'#{1 1}",
        "#{(do (prn :unreached) 1) (do (prn :unreached) 1)}",
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, b":before\n", "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_error = String::from_utf8_lossy(&jvm.stderr);
        let own_error = String::from_utf8_lossy(&own.stderr);
        assert!(
            jvm_error.contains("Syntax error reading source")
                && jvm_error.contains("Duplicate key"),
            "{form}: {jvm_error}"
        );
        assert!(
            own_error.contains("Duplicate element in set literal"),
            "{form}: {own_error}"
        );
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn duplicate_set_values_fail_only_after_all_element_effects() {
    let project = Project::pinned("sets-runtime-errors");
    for (form, jvm_effects, native_effects) in [
        (
            "#{(do (prn :z) 1) (do (prn :a) 1) (do (prn :m) 1)}",
            ":before\n:m\n:z\n:a\n",
            ":before\n:z\n:a\n:m\n",
        ),
        (
            "((fn [] #{(do (prn :a) [1 2]) (do (prn :b) '(1 2))}))",
            ":before\n:b\n:a\n",
            ":before\n:a\n:b\n",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        // The JVM compiles element forms in read-time hash-set order.
        // Parenox preserves source order, but both evaluate every element
        // before reporting a duplicate.
        assert_eq!(jvm.stdout, jvm_effects.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, native_effects.as_bytes(), "{form}: {own:?}");
        let jvm_error = String::from_utf8_lossy(&jvm.stderr);
        let own_error = String::from_utf8_lossy(&own.stderr);
        assert!(
            jvm_error.contains("IllegalArgumentException") && jvm_error.contains("Duplicate key:"),
            "{form}: {jvm_error}"
        );
        assert!(own_error.contains("Duplicate key:"), "{form}: {own_error}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn vector_as_preserves_original_values_and_recur_matches_pinned_jvm() {
    let project = Project::pinned("vector-as");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-vector-as.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:shapes [nil nil (:added)] [1 (1 2) (:added 1 2)] [1 [1 2] [1 2 :added]]]\n",
            "[:entry [:k nil true]]\n",
            "[:recur [[1 [1 2]] [2 [2 :initial]] (:initial :discarded)]]\n",
            "[:letfn [a (a b) [a (a b)]]]\n",
            "[:modes [:fixed 1 [1 2]] [:variadic 1 (1 2) :mark nil nil nil] ",
            "[:variadic 1 (1 2) :mark :first (:second :third) (:first :second :third)]]\n",
            "[:rest-recur [:initial (:initial)] [7 [7 9]]]\n",
            "[:shadow [1 2] [2 [1 2]] [1 [1 2]] [3 [1 2] [3 4]]]\n",
            "[:let 1 (2 3) [1 2 3] 42]\n",
            ":init\n[:when-let nil []]\n:false-init\n[:if-let :outer]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn vector_as_errors_match_pinned_jvm_arity_and_effect_boundaries() {
    let project = Project::pinned("vector-as-errors");
    for (form, effects, jvm_error, native_error) in [
        (
            "((fn [[x :as xs]] x) (prn :left) (prn :right))",
            ":before\n:left\n:right\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
        (
            "((fn [[x :as xs]] (recur x xs)) (prn :unreached))",
            ":before\n",
            "Mismatched argument count to recur, expected: 1 args, got: 2",
            "Mismatched argument count to recur, expected: 1 args, got: 2",
        ),
        (
            "((fn* [[x :as xs]] x) (prn :unreached))",
            ":before\n",
            "fn params must be Symbols",
            "simple symbol parameters",
        ),
        (
            "((fn [[x :as xs & r]] x) (prn :unreached))",
            ":before\n",
            "Syntax error macroexpanding",
            "vector binding",
        ),
        (
            "((fn [[x :as]] x) (prn :unreached))",
            ":before\n",
            "Syntax error macroexpanding",
            "vector binding",
        ),
        (
            "(letfn [(pick [[x :as [xs]]] x)] (prn :unreached))",
            ":before\n",
            "Syntax error macroexpanding",
            "vector binding",
        ),
        (
            "((fn [[x :as xs]] (prn :unreached)) (do (prn :argument) 42))",
            ":before\n:argument\n",
            "nth not supported on this type: Long",
            "Parenox vector binding supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, effects.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_stderr = String::from_utf8_lossy(&jvm.stderr);
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(jvm_stderr.contains(jvm_error), "{form}: {jvm_stderr}");
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn vector_as_rejects_jvm_only_string_destructuring() {
    let project = Project::pinned("vector-as-string");
    fs::write(
        project.0.join(SCRIPT),
        r#"(prn ((fn [[x :as xs]] [x xs]) (do (prn :input) "abc")))"#,
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    let own = project.run("parenox", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(jvm.stdout, b":input\n[\\a \"abc\"]\n");
    assert_eq!(own.status.code(), Some(1), "{own:?}");
    assert_eq!(own.stdout, b":input\n");
    let own_stderr = String::from_utf8_lossy(&own.stderr);
    assert!(
        own_stderr.contains("Parenox vector binding supports"),
        "{own_stderr}"
    );
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn transducer_sequence_matches_pinned_jvm_prefetch_chunks_and_completion() {
    let project = Project::pinned("transducer-sequence");
    fs::write(
        project.0.join(SCRIPT),
        include_str!("fixtures/native-transducer-sequence.clj"),
    )
    .unwrap();
    let jvm = project.run("jvm", &[]);
    assert_eq!(jvm.status.code(), Some(0), "{jvm:?}");
    assert!(jvm.stderr.is_empty(), "{jvm:?}");
    assert_eq!(
        jvm.stdout,
        concat!(
            "[:setup nil :identity]\n[:step nil nil]\n[:step nil :drop]\n[:step nil false]\n",
            ":constructed\n[:step nil :emit-nil]\n[:complete nil]\n",
            "[:first false false]\n[:tail nil :finish 3]\n",
            "[:setup nil :identity]\n[:complete nil]\n:empty-constructed\n",
            "[:empty-emission :finish :finish nil]\n",
            ":discard-setup\n[:discard-step 1]\n[:discard-step 2]\n[:discard-step 3]\n",
            "[:discard-complete nil]\n:discard-constructed\n[:no-output :truthy nil nil 0]\n",
            ":stopped-setup\n[:stopped-step nil :stop]\n[:rf-results :left :right]\n",
            "[:stopped-complete nil]\n:stopped-constructed\n[:stopped-output :alpha :beta :closed 3 :alpha]\n",
            "[:running-complete 2]\n[:running-complete 2]\n[:running-complete 1]\n",
            "[:state [1 10] [1 100] [1 999] [2 20] [2 200] [1 10]]\n",
            ":chunk-setup\n[:chunk-step 0]\n[:chunk-step 1]\n:chunk-constructed\n",
            "[:chunk-step 31]\n[:chunk-step 32]\n[:chunk-step 33]\n[:chunk-first 1 2 1]\n",
            "[:chunk-step 34]\n[:chunk-step 35]\n:chunk-complete\n[:chunk-last 35 35 35]\n",
            ":emit-setup\n:emit-constructed\n[:emit-step 1]\n:emit-complete\n",
            "[:emit-output :setup-output 1 nil]\n",
            ":unary-created\n:unary-thunk\n[:unary () 9 9]\n",
        )
        .as_bytes()
    );
    let own = project.run("parenox", &[]);
    assert_eq!(own.status, jvm.status, "{own:?}");
    assert_eq!(own.stdout, jvm.stdout, "{own:?}");
    assert_eq!(own.stderr, jvm.stderr, "{own:?}");
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn transducer_sequence_errors_match_pinned_jvm_call_phases() {
    let project = Project::pinned("transducer-sequence-errors");
    for (form, effects, jvm_error, native_error) in [
        (
            "(sequence)",
            ":before\n",
            "Wrong number of args (0)",
            "Wrong number of args (0)",
        ),
        (
            "(sequence (do (prn :transform-expression) (fn [rf] (prn :setup) rf))\n\
                       (do (prn :source-expression) 42))",
            ":before\n:transform-expression\n:source-expression\n",
            "Don't know how to create ISeq",
            "Parenox sequence source supports",
        ),
        (
            "(let [out (sequence (fn [rf] (prn :setup)\n\
                                   (fn [acc input] (prn :step) (rf acc input))) [])]\n\
               (prn :unreached))",
            ":before\n:setup\n",
            "Wrong number of args (1)",
            "Wrong number of args (1)",
        ),
        (
            "(let [out (sequence (fn [rf] (prn :setup)\n\
                                   (fn [acc] (prn :completion) (rf acc))) [1])]\n\
               (prn :unreached))",
            ":before\n:setup\n",
            "Wrong number of args (2)",
            "Wrong number of args (2)",
        ),
        (
            "(let [out (sequence (fn [rf] (prn :setup) 42) [])]\n\
               (prn :unreached))",
            ":before\n:setup\n",
            "clojure.lang.IFn",
            "Parenox sequence transducer must return a supported function",
        ),
        (
            "(let [out (sequence (fn [rf] (prn :setup)\n\
                                   (fn [acc input] (prn :step)\n\
                                     (rf (prn :acc) (prn :input) (prn :extra)))) [1])]\n\
               (prn :unreached))",
            ":before\n:setup\n:step\n:acc\n:input\n:extra\n",
            "Wrong number of args (3)",
            "Wrong number of args (3)",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(1), "{form}: {jvm:?}");
        assert_eq!(own.status, jvm.status, "{form}: {own:?}");
        assert_eq!(jvm.stdout, effects.as_bytes(), "{form}: {jvm:?}");
        assert_eq!(own.stdout, jvm.stdout, "{form}: {own:?}");
        let jvm_stderr = String::from_utf8_lossy(&jvm.stderr);
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(jvm_stderr.contains(jvm_error), "{form}: {jvm_stderr}");
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}

#[test]
#[ignore = "requires Clojure CLI and cached Clojure 1.13.0-alpha11 (optional PARENOX_DIFFERENTIAL_MAVEN_CACHE)"]
fn transducer_sequence_rejects_jvm_only_lazy_and_multiple_sources() {
    let project = Project::pinned("transducer-sequence-unsupported-sources");
    for (form, jvm_effects, native_error) in [
        (
            "(sequence (fn [rf] (prn :setup)\n\
                         (fn ([acc] (rf acc)) ([acc a b] (rf acc [a b])))) [1] [2])",
            ":before\n:setup\n",
            "Parenox sequence only supports one input collection",
        ),
        (
            "(let [out (sequence (fn [rf] (prn :setup) rf)\n\
                                  (lazy-seq (prn :source-demand) [1]))]\n\
               (prn :created) (prn (first out)))",
            ":before\n:setup\n:source-demand\n:created\n1\n",
            "Parenox sequence source supports",
        ),
    ] {
        fs::write(project.0.join(SCRIPT), format!("(prn :before)\n{form}\n")).unwrap();
        let jvm = project.run("jvm", &[]);
        let own = project.run("parenox", &[]);
        assert_eq!(jvm.status.code(), Some(0), "{form}: {jvm:?}");
        assert_eq!(jvm.stdout, jvm_effects.as_bytes(), "{form}: {jvm:?}");
        assert!(jvm.stderr.is_empty(), "{form}: {jvm:?}");
        assert_eq!(own.status.code(), Some(1), "{form}: {own:?}");
        assert_eq!(own.stdout, b":before\n", "{form}: {own:?}");
        let own_stderr = String::from_utf8_lossy(&own.stderr);
        assert!(own_stderr.contains(native_error), "{form}: {own_stderr}");
    }
}
