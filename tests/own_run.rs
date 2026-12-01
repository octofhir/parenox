use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::Duration;

use parenox_runtime::Engine;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("parenox own run {name} {}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("empty")).unwrap();
        // The built-in runtime must not read the project's dependency manifest.
        fs::write(path.join("deps.edn"), "not EDN!!!").unwrap();
        Self(path)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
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
        (&["--main", "portable.script"][..], "requires a script file"),
        (&["missing.clj"][..], "expected a script file"),
        (&["script.edn"][..], "expects a .clj or .cljc file"),
        (
            &["--src-path", ".", "script.clj"][..],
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
