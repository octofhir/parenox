use parenox_linter::{Code, Config, Finding, Language, lint, lint_with_config};

const RULE: Code = Code::ReduceWithoutInit;

fn findings(source: &str, language: Language) -> Vec<Finding> {
    let config =
        Config::from_edn("{:rules {:reduce-without-init :warning} :cljc-branches :both}").unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .filter(|finding| finding.code == RULE)
        .collect()
}

fn sites(source: &str) -> Vec<&str> {
    findings(source, Language::Clojure)
        .into_iter()
        .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
        .collect()
}

#[test]
fn points_at_the_written_call_in_direct_threaded_and_anonymous_forms() {
    let source = r#"(ns checks)
(defn direct [xs] (reduce f xs))
(defn threaded [xs] (->> xs (reduce f)))
(defn thread-first [xs] (-> f (reduce xs)))
(def fold #(reduce f %))
(def thunk #(if % (reduce g %) nil))
"#;
    assert!(lint(source, Language::Clojure).is_empty());
    let findings = findings(source, Language::Clojure);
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
                )
            })
            .collect::<Vec<_>>(),
        [
            (2, 19, 32, "(reduce f xs)"),
            (3, 29, 39, "(reduce f)"),
            (4, 31, 42, "(reduce xs)"),
            (5, 12, 24, "(reduce f %)"),
            (6, 19, 31, "(reduce g %)"),
        ],
    );
}

#[test]
fn ignores_explicit_initial_values_invalid_arities_and_opaque_steps() {
    let source = r#"(ns checks)
(defn quiet [xs]
  (reduce f nil xs)
  (reduce f)
  (reduce f nil xs :extra)
  (->> xs (reduce f nil))
  (-> nil (reduce f xs))
  (->> xs reduce)
  (-> (reduce f xs))
  (->> xs (reduce f) (opaque-data))
  (some->> xs (reduce f))
  (opaque-macro (reduce f xs))
  '(reduce f xs)
  (quote (reduce f xs))
  `(reduce f xs)
  #_(reduce f xs))
"#;
    assert!(sites(source).is_empty());
}

#[test]
fn respects_referred_and_locally_shadowed_reduce_and_threading_operators() {
    let source = r#"(ns checks (:require [other :refer [reduce]]))
(defn fold [xs]
  (reduce f xs)
  (->> xs (reduce f))
  (->> xs (clojure.core/reduce f)))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce f)"]);

    let source = r#"(ns checks)
(defn fold [xs]
  (let [->> user-thread reduce user-fold]
    (->> xs (clojure.core/reduce f))
    (clojure.core/->> xs (reduce f))
    (clojure.core/->> xs (clojure.core/reduce f))))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce f)"]);

    let source = r#"(ns checks (:require [other :as clojure.core]))
(defn fold [xs]
  (clojure.core/reduce f xs)
  (clojure.core/->> xs (clojure.core/reduce f)))
"#;
    assert!(sites(source).is_empty());
}

#[test]
fn does_not_enter_scoped_redefinitions_or_the_cljs_branch() {
    let source = r#"(ns checks)
(defn fold [xs]
  (with-redefs [fixture/external identity]
    (reduce f xs))
  #?(:clj (reduce jvm xs) :cljs (reduce js xs)))
"#;
    let findings = findings(source, Language::Cljc);
    let [finding] = &findings[..] else {
        panic!("expected only the selected branch's ordinary call: {findings:?}");
    };
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "(reduce jvm xs)",
    );
}

#[test]
fn does_not_guess_about_redefined_root_bindings() {
    let source = r#"(ns checks)
(defn fold [xs]
  (with-redefs [clojure.core/reduce fixture]
    (clojure.core/reduce f xs))
  (reduce g xs))
"#;
    assert!(sites(source).is_empty());
}

#[test]
fn visits_stock_case_expressions_but_not_dispatch_constants() {
    let source = r#"(ns checks)
(defn fold [kind xs]
  (case kind
    (reduce fake xs) :label-data
    :quoted '(reduce f xs)
    :opaque (other/macro (reduce f xs))
    :explicit (reduce f nil xs)
    :work (reduce f xs)
    (->> xs (reduce g))))
(defn scrutinee [xs]
  (clojure.core/case (reduce h xs)
    :work (reduce i xs)))
"#;
    assert_eq!(
        sites(source),
        [
            "(reduce f xs)",
            "(reduce g)",
            "(reduce h xs)",
            "(reduce i xs)"
        ],
    );
}

#[test]
fn ignores_referred_case_and_shadowed_reducers() {
    let source = r#"(ns checks (:require [other :refer [case]]))
(defn fold [kind xs]
  (case kind :hit (reduce f xs))
  (clojure.core/case kind :hit (reduce g xs)))
"#;
    assert_eq!(sites(source), ["(reduce g xs)"]);

    let source = r#"(ns checks)
(defn fold [kind xs]
  (let [case user-case reduce user-fold]
    (case kind :hit (clojure.core/reduce f xs))
    (clojure.core/case kind :hit (reduce g xs))
    (clojure.core/case kind :hit (clojure.core/reduce h xs))))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce h xs)"]);
}

#[test]
fn dispatch_and_conditional_bindings_remain_jvm_only_in_portable_sources() {
    let source = r#"(ns checks)
(defn fold [kind xs]
  #?(:clj (do (case kind :hit (reduce jvm-case xs))
              (when-let [items xs] (reduce jvm-when-let items)))
     :cljs (do (case kind :hit (reduce js-case xs))
               (when-let [items xs] (reduce js-when-let items)))))
"#;
    for branch in [":clj", ":both", ":cljs"] {
        let config = Config::from_edn(&format!(
            "{{:rules {{:reduce-without-init :warning}} :cljc-branches {branch}}}"
        ))
        .unwrap();
        let findings = lint_with_config(source, Language::Cljc, &config);
        let sites = findings
            .iter()
            .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
            .collect::<Vec<_>>();
        let expected = if branch == ":cljs" {
            &[][..]
        } else {
            &["(reduce jvm-case xs)", "(reduce jvm-when-let items)"]
        };
        assert_eq!(sites, expected, "{branch}");
    }
}

#[test]
fn visits_stock_when_let_tests_and_bodies_but_not_binding_patterns() {
    let source = r#"(ns checks)
(defn fold [xs settings]
  (when-let [items (reduce initial xs)]
    (clojure.core/when-let [{:keys [rule] :or {rule (reduce binding-default xs)}} settings]
      (when-let [[first-item] items]
        (reduce implicit items))
      (reduce explicit nil items)
      '(reduce quoted items)
      #_(reduce discarded items)
      (opaque-macro (reduce data items))))
  (when-let (value (reduce not-vector xs)) (reduce bad-list xs))
  (when-let [missing] (reduce too-few xs))
  (when-let [value (reduce bad-arity xs) :extra] (reduce too-many xs))
  (when-let [42 (reduce not-binding xs)] (reduce invalid-body xs))
  (opaque-macro (when-let [value xs] (reduce opaque-body value))))
"#;
    assert_eq!(
        sites(source),
        ["(reduce initial xs)", "(reduce implicit items)"]
    );
}

#[test]
fn does_not_enter_referred_shadowed_or_redefined_when_let() {
    for (declaration, setup) in [
        ("(:require [other :refer [when-let]])", ""),
        (
            "(:require [other :refer [binding] :rename {binding when-let}])",
            "",
        ),
        ("", "(defmacro when-let [& _] nil)"),
    ] {
        let source = format!(
            "(ns checks {declaration})\n{setup}\n\
             (when-let [x (reduce opaque xs)] (reduce untouched x))\n\
             (clojure.core/when-let [x xs] (reduce qualified x))"
        );
        assert_eq!(sites(&source), ["(reduce qualified x)"], "{source}");
    }

    let source = r#"(ns checks)
(defn fold [xs]
  (let [when-let identity]
    (when-let [x xs] (reduce opaque x))
    (clojure.core/when-let [reduce xs]
      (reduce shadowed xs)
      (clojure.core/reduce qualified xs))))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce qualified xs)"]);

    let source = r#"(ns checks)
(with-redefs [clojure.core/when-let user-macro]
  (clojure.core/when-let [x xs] (reduce scoped x)))
(clojure.core/when-let [x xs] (reduce ambiguous x))
"#;
    assert!(sites(source).is_empty());
}

#[test]
fn core_exclusions_are_selected_per_jvm_branch() {
    let source = r#"(ns example
  #?(:clj (:refer-clojure :exclude [replace])
     :cljs (:refer-clojure :exclude [reduce])))
(defn join [& xs]
  #?(:clj (reduce merge (map identity xs))
     :cljs (reduce merge xs)))
"#;
    for branch in [":clj", ":both", ":cljs"] {
        let config = Config::from_edn(&format!(
            "{{:rules {{:reduce-without-init :warning}} :cljc-branches {branch}}}"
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
            &["(reduce merge (map identity xs))"]
        };
        assert_eq!(sites, expected, "{branch}");
    }
    let excluded = source.replace(":exclude [replace]", ":exclude (reduce)");
    assert!(findings(&excluded, Language::Cljc).is_empty());
}
