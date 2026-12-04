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
                    span.start.line(),
                    span.start.column(),
                    span.end.column(),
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

#[test]
fn visits_stock_cond_test_and_result_positions_in_order() {
    let source = r#"(ns checks (:require [other :as o]))
(defn revise [xs]
  (cond (reduce test xs) (reduce result xs)
        xs (cond :else (reduce nested-result xs))
        :else (clojure.core/reduce fallback xs))
  (cond xs (reduce with-init nil xs))
  (cond xs (reduce wrong-arity xs) (reduce unmatched xs))
  (cond xs (opaque-macro (reduce opaque-body xs)))
  (opaque-macro (cond xs (reduce unknown-context xs)))
  '(cond xs (reduce quoted xs))
  (quote (cond xs (reduce also-quoted xs)))
  #_(cond xs (reduce discarded xs))
  (cond xs (get-in {} [:different-rule]))
  (o/eval xs)
  {:result (o/calculate xs)})
(defn multi-arity-with-literal-attrs ([x] x) ([] nil) {:added "1.0"})
"#;
    let config =
        Config::from_edn("{:rules {:reduce-without-init :warning :single-key-in :warning}}")
            .unwrap();
    let hits = lint_with_config(source, Language::Clojure, &config);
    assert_eq!(
        hits.iter()
            .map(|hit| {
                (
                    hit.code,
                    &source[hit.span.start.offset..hit.span.end.offset],
                )
            })
            .collect::<Vec<_>>(),
        [
            (RULE, "(reduce test xs)"),
            (RULE, "(reduce result xs)"),
            (RULE, "(reduce nested-result xs)"),
            (RULE, "(clojure.core/reduce fallback xs)"),
        ]
    );
}

#[test]
fn respects_referred_shadowed_or_rebound_cond_and_recursive_qualifier() {
    for ns in [
        "(ns checks (:require [other :refer [cond]]))",
        "(ns checks (:require [other :refer [select] :rename {select cond}]))",
        "(ns checks (:refer-clojure :exclude [cond]))",
        "(ns checks) (defmacro cond [& _] nil)",
    ] {
        let source = format!(
            "{ns} (cond xs (reduce wrong xs)) (clojure.core/cond xs (reduce qualified xs))"
        );
        assert_eq!(sites(&source), ["(reduce qualified xs)"], "{source}");
    }

    let source = r#"(ns checks)
(defn revise [xs]
  (let [cond user-cond reduce user-reduce]
    (cond xs (clojure.core/reduce wrong xs))
    (clojure.core/cond xs (reduce also-wrong xs)
                       :else (clojure.core/reduce qualified xs))))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce qualified xs)"]);

    for prefix in [
        "(ns checks (:require [other :as clojure.core]))",
        "(ns checks) (apply ns-unmap [*ns* 'cond])",
        "(ns checks) (with-redefs [clojure.core/cond opaque-chooser] nil)",
        "(ns checks) (.setMacro (clojure.lang.Var/find 'clojure.core/cond))",
        "(ns checks) (def ^{:probe (setup)} probe nil)",
        "(ns checks) (defn probe {:probe (setup)} [] nil)",
        "(ns checks) (defn probe ([] nil) {:probe (setup)})",
        "(ns checks) (defn probe \"Doc.\" {:added \"1.0\"} ([] nil) {:probe (setup)})",
        r#"(ns checks) (defmacro opaque [& _] nil)
           (.refer (clojure.lang.Namespace/find 'checks) (symbol "cond")
             (.findInternedVar (clojure.lang.Namespace/find 'checks) 'opaque))"#,
        r#"(ns checks (:require [other]))
           (.addAlias (clojure.lang.Namespace/find 'checks)
             (symbol "clojure.core") (clojure.lang.Namespace/find 'other))"#,
        r#"(ns checks) (. (external-namespace) addAlias (symbol "clojure.core") other)"#,
        "(ns checks) (Namespace/find 'checks)",
    ] {
        let source = format!("{prefix} (cond false nil :else (reduce unsafe xs))");
        assert!(sites(&source).is_empty(), "{source}");
    }
    assert!(sites("(ns checks) (cond xs (reduce incomplete xs)) (").is_empty());
}

#[test]
fn cond_preserves_selected_jvm_branches_and_does_not_enter_external_models() {
    let source = r#"(ns checks (:require [foreign :as f]))
(defn revise [xs]
  #?(:clj (cond xs (reduce stock xs))
     :cljs (cond xs (reduce js xs)))
  (f/wrapped (cond xs (reduce model-opaque xs))))
"#;
    for (branch, expected) in [
        (":clj", &["(reduce stock xs)"][..]),
        (":both", &["(reduce stock xs)"][..]),
        (":cljs", &[][..]),
    ] {
        let config = Config::from_edn(&format!(
            "{{:rules {{:reduce-without-init :warning}} :cljc-branches {branch}
               :macro-body-after {{foreign/wrapped 0}}}}"
        ))
        .unwrap();
        let hits = lint_with_config(source, Language::Cljc, &config);
        assert_eq!(
            hits.iter()
                .map(|hit| &source[hit.span.start.offset..hit.span.end.offset])
                .collect::<Vec<_>>(),
            expected,
            "{branch}"
        );
    }
}

#[test]
fn visits_only_direct_reduce_calls_in_proved_local_reify_methods() {
    let source = r#"(ns checks (:refer-clojure :exclude [make]))
(clojure.core/defprotocol Reader "Local interface."
  (read-next [this] [this amount] "Two arities.")
  (-end? [this]))
(defn make [xs]
  (let [closed-over xs]
    (reify Reader
      (-end? [_] (clojure.core/reduce end closed-over))
      (read-next [this]
        (reduce first closed-over)
        (reduce explicit [] closed-over)
        '(reduce quoted closed-over)
        #_(reduce omitted closed-over)
        (opaque-macro (reduce data closed-over))
        (do (reduce not-a-direct-body-form closed-over))
        (get-in {} [:different-rule]))
      (read-next [this amount]
        (reduce second closed-over)))))
"#;
    let config =
        Config::from_edn("{:rules {:reduce-without-init :warning :single-key-in :warning}}")
            .unwrap();
    let hits = lint_with_config(source, Language::Clojure, &config);
    assert_eq!(
        hits.iter()
            .map(|hit| {
                (
                    hit.code,
                    &source[hit.span.start.offset..hit.span.end.offset],
                )
            })
            .collect::<Vec<_>>(),
        [
            (RULE, "(clojure.core/reduce end closed-over)"),
            (RULE, "(reduce first closed-over)"),
            (RULE, "(reduce second closed-over)"),
        ]
    );
}

#[test]
fn reify_requires_a_complete_earlier_local_protocol_and_matching_signatures() {
    for form in [
        "(reify Object (toString [_] (reduce f xs)))",
        "(reify foreign/Reducer (fold [_] (reduce f xs)))",
        "(reify :no-print true Reducer (fold [_] (reduce f xs)))",
        "(reify Reducer java.io.Closeable (fold [_] (reduce f xs)))",
        "(reify Reducer (unknown [_] (reduce f xs)))",
        "(reify Reducer (fold [] (reduce f xs)))",
        "(reify Reducer (fold (_ arg) (reduce f xs)))",
        "(reify Reducer (fold [_ extra] (reduce f xs)))",
        "(reify Reducer (fold [_] (reduce f xs)) (fold [this] nil))",
        "(reify Reducer (fold [^Object _] (reduce f xs)))",
        "(reify Reducer (fold [[this]] (reduce f xs)))",
        "(reify Reducer (fold [other/this] (reduce f xs)))",
        "(reify Reducer (fold [&] (reduce f xs)))",
        "(reify Reducer (fold [42] (reduce f xs)))",
        "(reify Reducer (fold [_] (reduce f xs)) (oops [x] nil))",
        "(reify* [Reducer] (fold [_] (reduce f xs)))",
        "(reify Reducer (fold [_] (reduce f xs)) [not-a-method])",
        "(unknown-wrapper (reify Reducer (fold [_] (reduce f xs))))",
        "'(reify Reducer (fold [_] (reduce f xs)))",
        "#_(reify Reducer (fold [_] (reduce f xs))) nil",
    ] {
        let source =
            format!("(ns checks) (defprotocol Reducer (fold [this])) (defn make [xs] {form})");
        assert!(sites(&source).is_empty(), "{source}");
    }

    for declarations in [
        "",
        "(defprotocol Reducer (fold [this]) (fold [this x]))",
        "(defprotocol Reducer (fold [this] [self]))",
        "(defprotocol Reducer (fold [this x x]))",
        "(defprotocol Reducer (fold [this this]))",
        "(defprotocol Reducer (fold [this]) (fold_name [this]))",
        "(defprotocol Reducer (fold [this]) (getClass [this]))",
        "(defprotocol Reducer (fold [this]) (meta [this]))",
        "(defprotocol Reducer (fold [this x] invalid))",
        "(defprotocol Reducer (fold [this])) (def Reducer Other)",
        "(defprotocol Reducer (fold [this])) (defn malformed [1] nil)",
        "(defprotocol Reducer (fold [this])) (unknown-declaration)",
        "(defprotocol ^:private Reducer (fold [this]))",
        "(defprotocol Reducer :extend-via-metadata true (fold [this]))",
    ] {
        let source = format!(
            "(ns checks) {declarations} (defn make [xs] (reify Reducer (fold [_] (reduce f xs))))"
        );
        assert!(sites(&source).is_empty(), "{source}");
    }
    assert!(
        sites(
            "(ns checks) (defn make [xs] (reify Reducer (fold [_] (reduce f xs))))
         (defprotocol Reducer (fold [this]))"
        )
        .is_empty()
    );
    assert!(
        sites(
            "(ns checks) (defprotocol Reducer (fold [this]))
         (defn make [xs] (reify Reducer (fold [_] (reduce f xs)))) ("
        )
        .is_empty()
    );
}

#[test]
fn reify_respects_lexical_shadowing_protocol_vars_and_explicit_namespace_effects() {
    let source = r#"(ns checks)
(defprotocol Reducer (fold [this]))
(defn make [xs]
  (let [reify opaque]
    (reify Reducer (fold [_] (clojure.core/reduce wrong xs)))
    (clojure.core/reify Reducer
      (fold [reduce]
        (reduce opaque xs)
        (clojure.core/reduce qualified xs)))))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce qualified xs)"]);

    for declarations in [
        "(defprotocol Other (reduce [this x]))",
        "(defprotocol Other (reify [this x]))",
        "(defprotocol Other (defprotocol [this x]))",
        "(defprotocol Other (let [this x]))",
        "(defn install [] (defprotocol Hidden (reduce [this x])))",
        "(defn install [] (alter-var-root #'clojure.core/reduce (constantly replacement)))",
        "(defn install [] (.addAlias (clojure.lang.Namespace/find 'checks)
                                     (symbol \"clojure.core\") replacement))",
    ] {
        let source = format!(
            "(ns checks) {declarations} (defprotocol Reducer (fold [this]))
             (defn make [xs] (let [items xs] (reify Reducer (fold [_] (reduce f items)))))"
        );
        assert!(sites(&source).is_empty(), "{source}");
    }

    for declaration in [
        "(:require [other :refer [reify]])",
        "(:require [other :refer [reduce]])",
        "(:require [other :refer [rename-me] :rename {rename-me reduce}])",
        "(:require [other :refer [defprotocol]])",
        "(:require [other :refer [Reducer]])",
        "(:require [other :as clojure.core])",
        "(:import (external Reducer))",
    ] {
        let source = format!(
            "(ns checks {declaration}) (defprotocol Reducer (fold [this]))
             (defn make [xs] (reify Reducer (fold [_] (reduce f xs))))"
        );
        assert!(sites(&source).is_empty(), "{source}");
    }
    let source = r#"(ns checks)
(defprotocol Reducer (reduce [this x]))
(defn make [xs]
  (reify Reducer (reduce [_ extra]
    (reduce wrong xs)
    (clojure.core/reduce qualified xs))))
"#;
    assert_eq!(sites(source), ["(clojure.core/reduce qualified xs)"]);
}

#[test]
fn reify_proof_is_jvm_only() {
    let source = r#"(ns checks)
(defprotocol Reducer (fold [this]))
(defn make [xs]
  #?(:clj (clojure.core/reify Reducer (fold [_] (reduce jvm xs)))
     :cljs (reify Reducer (fold [_] (reduce js xs)))))
"#;
    for (branch, expected) in [
        (":clj", &["(reduce jvm xs)"][..]),
        (":both", &["(reduce jvm xs)"][..]),
        (":cljs", &[][..]),
    ] {
        let cfg = Config::from_edn(&format!(
            "{{:rules {{:reduce-without-init :warning}} :cljc-branches {branch}}}"
        ))
        .unwrap();
        let hits = lint_with_config(source, Language::Cljc, &cfg);
        assert_eq!(
            hits.iter()
                .map(|hit| &source[hit.span.start.offset..hit.span.end.offset])
                .collect::<Vec<_>>(),
            expected,
            "{branch}"
        );
    }
}

#[test]
fn rejects_local_protocols_with_colliding_jvm_signatures_or_interface_names() {
    for (a, b) in [
        ("pull?", "pull-QMARK-"),
        ("fetch!", "fetch-BANG-"),
        ("a?BANG-", "a-QMARK!"),
    ] {
        let source = format!(
            "(ns checks) (defprotocol Reader ({a} [this]) ({b} [this]))
             (defn make [xs] (reify Reader ({a} [_] (reduce f xs)) ({b} [_] nil)))"
        );
        assert!(sites(&source).is_empty(), "{source}");
    }

    let source = r#"(ns checks)
(defprotocol Entry-Reader (pull [this]))
(defprotocol Entry_Reader (fetch [this]))
(defn make [xs] (reify Entry-Reader (pull [_] (reduce f xs))))"#;
    assert!(sites(source).is_empty(), "{source}");
}
