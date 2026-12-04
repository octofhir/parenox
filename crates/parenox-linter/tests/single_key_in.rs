use parenox_linter::{Code, Config, Finding, Language, lint, lint_with_config};

const RULE: Code = Code::SingleKeyIn;

fn findings(source: &str, language: Language, both: bool) -> Vec<Finding> {
    let branches = if both { ":both" } else { ":clj" };
    let config = Config::from_edn(&format!(
        "{{:rules {{:single-key-in :warning}} :cljc-branches {branches}}}"
    ))
    .unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .filter(|finding| finding.code == RULE)
        .collect()
}

fn paths(source: &str) -> Vec<&str> {
    findings(source, Language::Clojure, false)
        .into_iter()
        .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
        .collect()
}

#[test]
fn finds_single_key_paths_in_stock_when_let_expression_positions() {
    let source = r#"(ns example)
(defn extract [m]
  (when-let [{:keys [x] :or {x (get-in m [:binding-default])}} (get-in m [:test])]
    (get-in m [:body])
    (opaque-macro (get-in m [:data]))))
"#;
    assert_eq!(paths(source), ["[:test]", "[:body]"]);
}

#[test]
fn reports_the_written_path_in_known_expression_positions() {
    let source = r#"(ns example (:require [example.options :refer [fast=]]))
(defn ^:private cli-println [options & msg]
  (when-not (:raw? options)
    (apply cli-print (update-in (vec msg) [(dec (count msg))] str "\n"))))
(defn extract [m]
  (let [x (get-in m [:setting] :default)]
    (clojure.core/assoc-in m [x] 42)))
"#;
    assert!(lint(source, Language::Clojure).is_empty());
    let findings = findings(source, Language::Clojure, false);
    assert_eq!(
        findings
            .iter()
            .map(|finding| {
                let span = finding.span;
                (
                    span.start.line(),
                    span.start.column(),
                    span.end.column(),
                    &source[span.start.offset..span.end.offset],
                    finding.message.as_str(),
                )
            })
            .collect::<Vec<_>>(),
        [
            (
                4,
                43,
                62,
                "[(dec (count msg))]",
                "Consider clojure.core/update for a one-key path"
            ),
            (
                6,
                21,
                31,
                "[:setting]",
                "Consider clojure.core/get for a one-key path"
            ),
            (
                7,
                30,
                33,
                "[x]",
                "Consider clojure.core/assoc for a one-key path"
            ),
        ]
    );
}

#[test]
fn skips_unknown_macro_arguments_and_paths_that_are_not_plain_singleton_vectors() {
    let source = r#"(ns example)
(defn check [m]
  (get-in m [])
  (get-in m [:outer :inner])
  (get-in m (vector :runtime))
  (get-in m '[:quoted-path])
  (get-in m ^{:tag Foo} [:metadata])
  (assoc-in m [:missing-value])
  '(clojure.core/get-in m [:quoted-call])
  (quote (clojure.core/get-in m [:quoted-call-2]))
  `(clojure.core/get-in m [:syntax-quote])
  #_(clojure.core/get-in m [:discarded])
  (unknown-macro (clojure.core/get-in m [:macro-data]))
  (get-in m [:known]))
"#;
    assert_eq!(paths(source), ["[:known]"]);
    assert!(paths("(get-in m [:no-namespace])").is_empty());
}

#[test]
fn a_local_binding_or_a_definition_can_hide_an_unqualified_core_name() {
    let source = r#"(ns example)
(defn get-in [_ _path] nil)
(defn hidden [m]
  (let [{:keys! (assoc-in)} m
        update-in identity
        apply identity]
    (get-in m [:root-shadow])
    (assoc-in m [:destructure-shadow] :x)
    (update-in m [:local-shadow] str)
    (apply ignore (clojure.core/get-in m [:opaque-shadowed-call]))
    (clojure.core/get-in m [:explicit])
    (clojure.core/update-in m [:explicit-update] str)))
"#;
    assert_eq!(paths(source), ["[:explicit]", "[:explicit-update]"]);
}

#[test]
fn respects_referred_names_and_the_core_qualifier() {
    for declaration in [
        "(:require [other :refer [get-in]])",
        "(:require [other :refer (get-in)])",
        "(:require [other :refer [find] :rename {find get-in}])",
        "(:require [other :refer :all])",
        "(:refer-clojure :exclude [get-in])",
        "(:import custom.get-in)",
    ] {
        let source = format!(
            r#"(ns example {declaration})
(def x (get-in {{}} [:unqualified]))
(def y (clojure.core/get-in {{}} [:qualified]))
"#,
        );
        assert_eq!(paths(&source), ["[:qualified]"], "{declaration}");
    }
    let source = r#"(ns example (:require [other :as clojure.core]))
(def x (clojure.core/get-in {} [:aliased]))
(def y (get-in {} [:core]))
"#;
    assert_eq!(paths(source), ["[:core]"]);
}

#[test]
fn does_not_enter_a_referred_macro_or_guess_about_dynamic_namespace_changes() {
    let source = r#"(ns example (:require [other :refer [when-not]]))
(when-not true (clojure.core/get-in {} [:macro-data]))
(def x (clojure.core/get-in {} [:core]))
"#;
    assert_eq!(paths(source), ["[:core]"]);

    let source = r#"(ns example)
(require '[other :refer [get-in]])
(def x (get-in {} [:ambiguous]))
"#;
    assert!(paths(source).is_empty());

    let source = r#"(ns example (:refer-clojure :exclude [replace]))
(remove-ns 'example)
(get-in {} [:runtime-opaque])
(clojure.core/get-in {} [:qualified])
"#;
    assert_eq!(paths(source), ["[:qualified]"]);
}

#[test]
fn checks_only_the_selected_jvm_branch() {
    let source = r#"(ns example)
#?(:clj (def x (get-in {} [:jvm]))
   :cljs (def x (get-in {} [:cljs])))
"#;
    let jvm = findings(source, Language::Cljc, true);
    assert_eq!(jvm.len(), 1);
    let span = jvm[0].span;
    assert_eq!(&source[span.start.offset..span.end.offset], "[:jvm]");
    assert!(paths("(ns example) (def x (get-in {} [:jvm]))").len() == 1);
    assert!(
        findings(
            "(ns example) (def x (get-in {} [:cljs]))",
            Language::ClojureScript,
            false,
        )
        .is_empty()
    );
    let config =
        Config::from_edn("{:rules {:single-key-in :warning} :cljc-branches :cljs}").unwrap();
    assert!(lint_with_config(source, Language::Cljc, &config).is_empty());
}

#[test]
fn skips_a_namespace_with_an_unmodeled_prefix_require() {
    let source = r#"(ns example (:require (foo [bar :refer :all])))
(defn reader [m]
  (get-in m [:ambiguous])
  (clojure.core/get-in m [:not-visited]))
"#;
    assert!(paths(source).is_empty());
}

#[test]
fn checks_a_stock_nil_assertion_in_referred_and_aliased_test_bodies() {
    let source = r#"(ns example (:require [clojure.test :as t :refer [deftest testing is]]))
(deftest other-test
  (with-redefs [fixture/load (constantly nil)]
    (is (nil? (get-in {} [:opaque])))))
(deftest completion-test
  (testing "a context"
    (t/is (nil? (get-in {} [:missing])) "diagnostic message"))
  (t/testing "nested context"
    (is (clojure.core/nil? (get-in {} [:another]))))
  (clojure.test/is (nil? (get-in {} [:fully-qualified]))))
"#;
    assert_eq!(
        paths(source),
        ["[:missing]", "[:another]", "[:fully-qualified]"],
    );
}

#[test]
fn skips_assertion_data_and_non_stock_predicates() {
    let source = r#"(ns example (:require [clojure.test :as t :refer [deftest is]]))
(deftest example-test
  (t/testing (get-in {} [:context])
    (t/is (nil? (get-in {} [:predicate])) (get-in {} [:message]))
    (t/is (custom-assertion (get-in {} [:macro-data])))
    (t/is (thrown? Exception (get-in {} [:thrown-body])))
    (t/is '(nil? (get-in {} [:quoted])))
    (t/is (other/nil? (get-in {} [:custom-predicate])))
    (t/is (nil? (other/macro (get-in {} [:nested-macro-data]))))))
"#;
    assert_eq!(paths(source), ["[:predicate]"]);
}

#[test]
fn keeps_qualified_test_forms_but_not_shadowed_bare_macros_or_predicates() {
    let source = r#"(ns example (:require [clojure.test :as t :refer [deftest is]]))
(deftest example-test
  (let [t identity is identity nil? identity]
    (is (clojure.core/nil? (get-in {} [:shadowed-is])))
    (t/is (nil? (get-in {} [:shadowed-nil])))
    (t/is (clojure.core/nil? (get-in {} [:trusted])))))
"#;
    assert_eq!(paths(source), ["[:trusted]"]);

    let source = r#"(ns example (:require [clojure.test :as t :refer [deftest is]]
                                     [fixture :refer [is]]))
(deftest example-test
  (is (nil? (get-in {} [:conflicting-refer])))
  (t/is (nil? (get-in {} [:trusted-alias]))))
"#;
    assert_eq!(paths(source), ["[:trusted-alias]"]);
}

#[test]
fn ignores_alias_only_foreign_ambiguous_and_customized_test_calls() {
    for declaration in [
        "(:require [clojure.test :as-alias t])",
        "(:require [fixture :as t])",
        "(:require [clojure.test :as t] [fixture :as t])",
        "(:require [clojure.test :as t :refer [deftest] :rename {deftest fixture}])",
    ] {
        let source = format!(
            r#"(ns example {declaration})
(t/deftest example-test
  (t/is (nil? (get-in {{}} [:untrusted]))))
"#,
        );
        assert!(paths(&source).is_empty(), "{declaration}");
    }

    let source = r#"(ns example (:require clojure.test [fixture :as clojure.test]))
(clojure.test/deftest example-test
  (clojure.test/is (nil? (get-in {} [:aliased-full-name]))))
"#;
    assert!(paths(source).is_empty());

    let source = r#"(ns example (:require [clojure.test :as t]))
(defmethod t/assert-expr 'nil? [_ _] true)
(t/deftest example-test
  (t/is (nil? (get-in {} [:customized-assertion]))))
"#;
    assert!(paths(source).is_empty());
}

#[test]
fn checks_stock_case_results_but_not_labels_or_opaque_forms() {
    let source = r#"(ns example)
(defn lookup [kind m]
  (case kind
    (get-in m [:dispatch-data]) :literal
    :quoted '(get-in m [:quoted])
    :opaque (other/macro (get-in m [:macro-data]))
    :known (get-in m [:known])
    (clojure.core/assoc-in m [:default] 42)))
"#;
    assert_eq!(paths(source), ["[:known]", "[:default]"]);
}

#[test]
fn finds_written_paths_in_stock_thread_first_and_with_meta() {
    let source = r#"(ns example)
(defn shift [m path]
  (with-meta [(peek path) (-> path
                             (update-in [:prior] pop)
                             (assoc :changed? true)
                             (clojure.core/assoc :seen? true))]
    (meta m)))
(defn update [m]
  (let [changed (-> m (update-in [:final] inc))]
    [(-> changed (get-in [:read]))
     (-> changed (get-in [:read-with-default] 0))
     (clojure.core/-> changed (clojure.core/assoc-in [:write] 1))]))
"#;
    assert_eq!(
        paths(source),
        [
            "[:prior]",
            "[:final]",
            "[:read]",
            "[:read-with-default]",
            "[:write]"
        ],
    );
}

#[test]
fn leaves_unknown_thread_steps_and_non_expression_contexts_opaque() {
    let source = r#"(ns example (:require [fixture.dsl :as dsl]))
(defn sites [m f]
  (-> m (update-in [:unknown-following-step] f) (dsl/wrap))
  (-> m (update-in [:modeled-following-step] f) (dsl/function))
  (-> m (update-in [:unknown-before-assoc] f) (dsl/wrap) (assoc :x true))
  (-> m (update-in [:malformed-assoc] f) (assoc :missing-value))
  (-> m (update-in [:malformed-update]))
  (-> m (assoc-in [:malformed-write]))
  (-> m (get-in [:malformed-read] nil :extra))
  (-> m (update-in [] f))
  (-> m (update-in [:multiple :keys] f))
  (-> m (update-in '[:quoted-path] f))
  (->> f (update-in m [:thread-last]))
  (dsl/wrap (-> m (update-in [:unknown-outer-macro] f)))
  (with-meta (-> m (update-in [:malformed-meta] f)) nil :extra)
  '(-> m (update-in [:quoted-thread] f))
  #_(-> m (update-in [:discarded-thread] f)))
"#;
    let config = Config::from_edn(
        "{:rules {:single-key-in :warning} :function-calls #{fixture.dsl/function}}",
    )
    .unwrap();
    let findings = lint_with_config(source, Language::Clojure, &config);
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn threaded_calls_require_stock_operators_and_a_stock_with_meta() {
    for (name, bare_form) in [
        ("->", "(-> {} (clojure.core/update-in [:opaque] inc))"),
        (
            "assoc",
            "(clojure.core/-> {} (clojure.core/update-in [:opaque] inc) (assoc :x 1))",
        ),
        (
            "update-in",
            "(clojure.core/-> {} (update-in [:opaque] inc))",
        ),
        (
            "with-meta",
            "(with-meta (clojure.core/-> {} (clojure.core/update-in [:opaque] inc)) nil)",
        ),
    ] {
        let fully_qualified = "(clojure.core/with-meta (clojure.core/-> {} (clojure.core/update-in [:trusted] inc) (clojure.core/assoc :x 1)) nil)";
        for source in [
            format!("(ns example) (let [{name} identity] {bare_form} {fully_qualified})"),
            format!(
                "(ns example (:require [fixture.dsl :refer [{name}]])) {bare_form} {fully_qualified}"
            ),
        ] {
            assert_eq!(paths(&source), ["[:trusted]"], "{source}");
        }
        let source = format!(
            "(ns example) (with-redefs [clojure.core/{name} identity] {bare_form}) {fully_qualified}"
        );
        assert!(paths(&source).is_empty(), "{source}");
    }
}

#[test]
fn threaded_paths_still_inspect_only_the_jvm_branch() {
    let source = r#"(ns example)
#?(:clj (with-meta (-> {} (update-in [:jvm] inc) (assoc :x 1)) nil)
   :cljs (with-meta (-> {} (update-in [:js] inc) (assoc :x 1)) nil))
"#;
    for branch in [":clj", ":both", ":cljs"] {
        let config = Config::from_edn(&format!(
            "{{:rules {{:single-key-in :warning}} :cljc-branches {branch}}}"
        ))
        .unwrap();
        let findings = lint_with_config(source, Language::Cljc, &config);
        let sites = findings
            .iter()
            .map(|finding| {
                let span = finding.span;
                &source[span.start.offset..span.end.offset]
            })
            .collect::<Vec<_>>();
        let expected = if branch == ":cljs" {
            &[][..]
        } else {
            &["[:jvm]"]
        };
        assert_eq!(sites, expected, "{branch}");
    }
}

#[test]
fn stock_core_exclusion_filters_only_the_written_names() {
    for exclusions in [
        "[replace get-in clojure.core]",
        "(replace get-in clojure.core)",
    ] {
        let source = format!(
            r#"(ns ^:no-doc example (:refer-clojure :exclude {exclusions}))
(defn edit [m]
  (let [n (-> m (update-in [:lines] reverse))]
    [(get-in n [:excluded]) (clojure.core/get-in n [:qualified])]))
"#
        );
        assert_eq!(paths(&source), ["[:lines]", "[:qualified]"], "{exclusions}");
    }
    for exclusions in ["[]", "()", "(map)", "(refer replace)"] {
        let source =
            format!("(ns example (:refer-clojure :exclude {exclusions})) (get-in {{}} [:known])");
        assert_eq!(paths(&source), ["[:known]"], "{exclusions}");
    }
}

#[test]
fn other_core_referral_shapes_and_unknown_imports_stay_conservative() {
    for clauses in [
        "(:refer-clojure)",
        "(:refer-clojure :only [get-in])",
        "(:refer-clojure :rename {update-in edit})",
        "(:refer-clojure :exclude [replace] :only [get-in])",
        "(:refer-clojure :exclude [replace] :rename {update-in edit})",
        "(:refer-clojure :exclude [replace replace])",
        "(:refer-clojure :exclude [replace]) (:refer-clojure :exclude [get-in])",
        "(:refer-clojure :exclude [replace]) (:require [fixture.dsl :refer :all])",
        "(:refer-clojure :exclude [replace]) (:require [fixture.dsl :refer (get-in)])",
        "(:refer-clojure :exclude [replace]) (:refer fixture.dsl :only [get-in])",
        "(:refer-clojure :exclude [replace]) (:use [fixture.dsl :only [get-in]])",
    ] {
        let source = format!(
            "(ns example {clauses}) (get-in {{}} [:opaque]) (clojure.core/get-in {{}} [:qualified])"
        );
        assert_eq!(paths(&source), ["[:qualified]"], "{clauses}");
    }

    for malformed in [
        "(:refer-clojure :exclude reduce)",
        "(:refer-clojure :exclude [replace] :exclude [update-in])",
        "(:refer-clojure :exclude [fixture/get-in])",
        "(:refer-clojure :exclude [replace] :unsupported [])",
    ] {
        let source = format!(
            "(ns example {malformed}) (get-in {{}} [:opaque]) (clojure.core/get-in {{}} [:qualified])"
        );
        assert!(paths(&source).is_empty(), "{malformed}");
    }
}

#[test]
fn precise_core_exclusions_keep_other_name_resolution_guards() {
    let source = r#"(ns example (:refer-clojure :exclude [replace])
  (:require [fixture.dsl :refer [retrieve save] :rename {retrieve get-in save with-meta}]))
(get-in {} [:renamed])
(with-meta (assoc-in {} [:inside-renamed-macro] true) nil)
(let [update-in identity]
  (update-in {} [:local] inc)
  (clojure.core/update-in {} [:qualified] inc))
(assoc-in {} [:not-excluded] true)
"#;
    assert_eq!(paths(source), ["[:qualified]", "[:not-excluded]"]);

    for excluded in ["replace", "get-in"] {
        let source = format!(
            r#"(ns example (:refer-clojure :exclude [{excluded}]) (:require [fixture.dsl :refer [get-in]]))
(get-in {{}} [:referred])
(update-in {{}} [:unrelated] inc)
(clojure.core/get-in {{}} [:core-qualified])
"#
        );
        assert_eq!(
            paths(&source),
            ["[:unrelated]", "[:core-qualified]"],
            "{excluded}"
        );
    }

    let source = r#"(ns example (:refer-clojure :exclude [clojure.core]) (:require [fixture.dsl :as clojure.core]))
(clojure.core/get-in {} [:redirected])
"#;
    assert!(paths(source).is_empty());

    let source = r#"(ns example (:refer-clojure :exclude [replace]))
(with-redefs [clojure.core/update-in substitute]
  (clojure.core/update-in {} [:rebound] inc))
(update-in {} [:root-guard] inc)
(get-in {} [:still-core])
"#;
    assert_eq!(paths(source), ["[:still-core]"]);

    let source = r#"(ns example (:refer-clojure :exclude [replace]))
(refer 'fixture.dsl :rename '{retrieve get-in})
(get-in {} [:runtime-refer])
(clojure.core/get-in {} [:runtime-opaque])
"#;
    assert!(paths(source).is_empty());
}

#[test]
fn executable_namespace_metadata_does_not_prove_core_referrals() {
    for prelude in [
        "^{:custom (change-namespace-state)} example",
        "example {:custom (change-namespace-state)}",
    ] {
        let source = format!(
            "(ns {prelude} (:refer-clojure :exclude [replace]))\n\
             (get-in {{}} [:opaque]) (clojure.core/get-in {{}} [:qualified])"
        );
        assert_eq!(paths(&source), ["[:qualified]"], "{prelude}");
    }
}

#[test]
fn executable_body_metadata_and_indirect_mutators_do_not_prove_core_referrals() {
    for form in [
        r#"(def ^{:probe (do (ns-unmap *ns* 'get-in) (intern *ns* 'get-in (fn [& _] :replacement)))} marker 1)"#,
        r#"(def ^{:probe (load-string "(side-effect)")} marker 1)"#,
        r#"(apply ns-unmap [*ns* (symbol "get-in")]) (apply intern [*ns* (symbol "get-in") (constantly :replacement)])"#,
        r#"(apply clojure.core/ns-unmap [ns-object (symbol "get-in")])"#,
        "(.set #'*ns* (find-ns 'exclusion-redirect))",
        "(core/eval '(side-effect))",
    ] {
        let declaration = if form.starts_with("(core/") {
            "(:require [clojure.core :as core])"
        } else {
            ""
        };
        let source = format!(
            "(ns example (:refer-clojure :exclude [replace]) {declaration})\n\
             {form}\n(get-in {{}} [:opaque])"
        );
        assert!(paths(&source).is_empty(), "{form}");
    }

    let inert = r#"(ns example (:refer-clojure :exclude [replace]))
(defn ^:private find-key [^String s m]
  (get-in m [:safe-hints]))
(def ^{:probe '(ns-unmap *ns* 'get-in)} marker 1)
(get-in {} [:after-quoted-data])
"#;
    assert_eq!(paths(inert), ["[:safe-hints]", "[:after-quoted-data]"]);
}
