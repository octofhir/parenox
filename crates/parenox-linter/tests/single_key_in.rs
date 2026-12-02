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
                    span.start.line,
                    span.start.column,
                    span.end.column,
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
