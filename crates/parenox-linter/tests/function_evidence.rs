use parenox_linter::{
    Code, Config, JvmFunctionEvidence, Language, lint_with_config, lint_with_function_evidence,
};

const ADAPT: &str = r#"(ns fixture.adapt "Provider." ^{:added "1.0"}
  (:refer-clojure :exclude [get])
  (:require [fixture.raw :as raw]))
(set! *warn-on-reflection* true)
(defn forward "A relay is still an eager function." [x] (raw/forward x))
(defn ^{:added "1.1"} other ([x] x) ([x y] y))
(defmacro opaque [& body] `(raw/opaque ~@body))"#;
const EDIT: &str = r#"(ns fixture.edit)
(defn replace [x y] y)
(defn insert-right [x y] y)"#;
const DIRECT: &str = "(ns caller (:require [fixture.adapt :as a])) (a/forward (get-in {} [:path]))";

fn config(branches: &str) -> Config {
    Config::from_edn(&format!(
        "{{:rules {{:single-key-in :warning :reduce-without-init :warning}}
           :function-calls #{{fixture.adapt/forward fixture.edit/replace fixture.edit/insert-right}}
           :macro-body-after {{fixture.adapt/opaque 0}}
           :cljc-branches {branches}}}"
    ))
    .unwrap()
}

fn evidence(config: &Config) -> JvmFunctionEvidence {
    JvmFunctionEvidence::from_sources(
        &[(ADAPT, Language::Clojure), (EDIT, Language::Clojure)],
        config,
    )
}

fn paths<'a>(
    source: &'a str,
    language: Language,
    config: &Config,
    evidence: &JvmFunctionEvidence,
) -> Vec<&'a str> {
    lint_with_function_evidence(source, language, config, evidence)
        .into_iter()
        .filter(|finding| finding.code == Code::SingleKeyIn)
        .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
        .collect()
}

#[test]
fn follows_only_the_eager_suffix_and_its_arguments() {
    let source = r#"(ns caller (:require [fixture.adapt :as a] [fixture.edit :as e]))
(defn revise [x]
  (-> x (e/replace (-> x (update-in [:bare-suffix] inc) a/forward))
        (e/insert-right (a/forward (get-in x [:direct]))))
  (-> x (update-in [:list-suffix] inc) (a/forward))
  (-> x (update-in [:unknown-outer] inc) (a/forward) (mystery))
  (-> x (update-in [:unknown-middle] inc) (mystery)
        (e/replace (get-in x [:last-argument])))
  (-> x (update-in [:wrong-arity] inc) (a/forward x))
  (-> x (update-in [:wrong-bare-arity] inc) e/replace)
  (-> x (update-in [:unknown-multiple-steps] inc) (e/replace))
  (->> x (update-in [:thread-last] inc) a/forward)
  (-> x (e/replace (fixture.adapt/forward (get-in x [:canonical]))))
  (e/replace (reduce + []) (a/forward (get-in x [:last])))
  (a/forward 1 (get-in x [:wrong-direct-arity]))
  (unknown (a/forward (get-in x [:opaque-context])))
  (a/opaque (e/replace x (get-in x [:modeled-macro-context])))
  '(a/forward (get-in x [:quoted]))
  #_(a/forward (get-in x [:discarded])))"#;
    let config = config(":clj");
    let evidence = evidence(&config);
    assert_eq!(evidence.arity("fixture.adapt/forward"), Some(1));
    assert_eq!(evidence.arity("fixture.edit/replace"), Some(2));
    assert_eq!(evidence.arity("fixture.edit/insert-right"), Some(2));
    assert_eq!(evidence.arity("fixture.adapt/other"), None);
    assert_eq!(
        paths(source, Language::Clojure, &config, &evidence),
        [
            "[:bare-suffix]",
            "[:direct]",
            "[:list-suffix]",
            "[:last-argument]",
            "[:canonical]",
            "[:last]"
        ]
    );
    assert!(
        lint_with_function_evidence(source, Language::Clojure, &config, &evidence)
            .iter()
            .all(|finding| finding.code != Code::ReduceWithoutInit)
    );
}

#[test]
fn explicit_evidence_never_falls_back_to_the_legacy_contract() {
    let config = config(":clj");
    assert!(
        lint_with_config(DIRECT, Language::Clojure, &config)
            .iter()
            .any(|finding| finding.code == Code::SingleKeyIn)
    );
    for provider in [
        "(ns fixture.adapt) (defmacro forward [x] nil)",
        "(ns fixture.adapt) (def forward raw/forward)",
        "(ns fixture.adapt) (defn- forward [x] x)",
        "(ns fixture.adapt) (defn ^{:inline (fn [_] nil)} forward [x] x)",
        "(ns fixture.adapt) (defn forward {:inline-arities #{1}} [x] x)",
        "(ns fixture.adapt) (defn ^:macro forward [x] x)",
        "(ns fixture.adapt) (defn forward [^String x] x)",
        "(ns fixture.adapt) (defn forward [x x] x)",
        "(ns fixture.adapt) (defn forward [& x] x)",
        "(ns fixture.adapt) (defn forward ([x] x) ([x y] y))",
        "(ns fixture.adapt) (defn forward [x])",
        "(ns fixture.adapt) (defn forward [x] x) (defn broken [1] nil)",
        "(ns fixture.adapt) (defn forward [x] x) (defn broken [x & y z] nil)",
        "(ns fixture.adapt) (defn forward [x] x) (defn broken ([x] x) ([y] y))",
        "(ns fixture.adapt) (defn forward [x] x) (",
        "(ns fixture.adapt) (defn forward [x] x) (later-macro)",
        "(ns fixture.adapt) (defn forward [x] x) (declare forward)",
        "(ns fixture.adapt) (defn forward [x] x) (defn other [] (defmacro forward [_] nil))",
        "(ns fixture.adapt) (defn forward [x] x) (defn other [] (apply intern [*ns* 'forward]))",
        "(ns fixture.adapt) (defn forward [x] x) (defn ^{:probe (do (println 1) nil)} other [] nil)",
        "(ns fixture.adapt) (defn forward [x] x) (defmacro forward [_] nil)",
        "(ns fixture.adapt (:require [other.ns :refer [defn]])) (defn forward [x] x)",
        "(ns fixture.adapt (:require [other.ns :as clojure.core])) (defn forward [x] x)",
        "(ns fixture.adapt (:refer-clojure :exclude [defn])) (defn forward [x] x)",
        "(ns fixture.adapt (:refer-clojure :rename {defmacro defn})) (defn forward [x] x)",
        "(ns fixture.adapt) #_(defn forward [x] x)",
    ] {
        let evidence = JvmFunctionEvidence::from_sources(&[(provider, Language::Clojure)], &config);
        assert_eq!(evidence.arity("fixture.adapt/forward"), None, "{provider}");
        assert!(
            paths(DIRECT, Language::Clojure, &config, &evidence).is_empty(),
            "{provider}"
        );
    }
    assert!(
        paths(
            DIRECT,
            Language::Clojure,
            &config,
            &JvmFunctionEvidence::default()
        )
        .is_empty()
    );
}

#[test]
fn refuses_duplicate_known_or_ambiguous_malformed_provider_inputs() {
    let config = config(":clj");
    for sources in [
        vec![(ADAPT, Language::Clojure), (ADAPT, Language::Cljc)],
        vec![
            ("(ns fixture.adapt) (", Language::Clojure),
            (ADAPT, Language::Cljc),
        ],
        vec![(ADAPT, Language::Clojure), ("(", Language::Cljc)],
    ] {
        let evidence = JvmFunctionEvidence::from_sources(&sources, &config);
        assert_eq!(evidence.arity("fixture.adapt/forward"), None);
        assert!(paths(DIRECT, Language::Clojure, &config, &evidence).is_empty());
    }
}

#[test]
fn requires_unambiguous_jvm_imports_and_a_stock_threading_head() {
    let config = config(":clj");
    let evidence = evidence(&config);
    for source in [
        "(ns caller) (fixture.adapt/forward (get-in {} [:unloaded]))",
        "(ns caller (:require [fixture.adapt :as-alias a])) (a/forward (get-in {} [:not-loaded]))",
        "(ns caller (:require fixture.adapt [some.other :as fixture.adapt])) (fixture.adapt/forward (get-in {} [:redirected]))",
        "(ns caller (:require [fixture.adapt :as a] [some.other :as a])) (a/forward (get-in {} [:duplicate]))",
        "(ns caller (:require [fixture.adapt :as a :refer [forward]])) (forward (get-in {} [:bare]))",
        "(ns caller (:require [fixture.adapt :as a])) (let [-> identity] (-> {} (update-in [:local-thread] inc) a/forward))",
        "(ns caller (:require [fixture.adapt :as a])) (let [get-in identity] (a/forward (get-in {} [:local-core])))",
        "(ns caller (:require [fixture.adapt :as a])) (with-redefs [a/forward identity] (a/forward (get-in {} [:alias-write])))",
        "(ns caller (:require [fixture.adapt :as a])) (with-redefs [fixture.adapt/forward identity] (a/forward (get-in {} [:canonical-write])))",
        "(ns caller (:require [fixture.adapt :as a])) (.setMacro #'a/forward) (a/forward (get-in {} [:macro-write]))",
        r#"(ns caller (:require [fixture.adapt :as a])) (let [v (clojure.lang.Var/find (symbol "fixture.adapt/forward"))] (.bindRoot v (fn [form env x] nil)) (.setMacro v)) (a/forward (get-in {} [:interop-write]))"#,
        "(ns caller (:require [fixture.adapt :as a])) (let [v (external-var)] (. v setMacro)) (-> {} (update-in [:dot-interop-write] inc) a/forward)",
        "(ns caller (:require [fixture.adapt :as a])) (def ^{:probe (.setMacro #'a/forward)} x nil) (a/forward (get-in {} [:metadata]))",
        "(ns caller (:require [fixture.adapt :as a])) (-> {} (update-in [:qualified-redirect] inc) ^:tag a/forward)",
        "(ns caller (:require [fixture.adapt :as a])) (a/forward (get-in {} [:partial-file])) (",
        "(ns fixture.adapt (:require [fixture.adapt :as a])) (a/forward (get-in {} [:same-namespace]))",
    ] {
        assert!(
            paths(source, Language::Clojure, &config, &evidence).is_empty(),
            "{source}"
        );
    }
}

#[test]
fn checks_only_the_selected_jvm_consumer_and_provider_branches() {
    let provider = r#"(ns fixture.adapt)
#?(:clj (defn forward [x] x)
   :cljs (defmacro forward [_] nil))"#;
    let source = r#"(ns caller (:require [fixture.adapt :as a]))
#?(:clj (a/forward (get-in {} [:jvm]))
   :cljs (a/forward (get-in {} [:js])))"#;
    for (branches, expected) in [
        (":clj", &["[:jvm]"][..]),
        (":both", &["[:jvm]"][..]),
        (":cljs", &[][..]),
    ] {
        let config = config(branches);
        let evidence = JvmFunctionEvidence::from_sources(&[(provider, Language::Cljc)], &config);
        assert_eq!(paths(source, Language::Cljc, &config, &evidence), expected);
        let reversed = provider.replace(":clj ", ":js ").replace(":cljs ", ":clj ");
        let evidence = JvmFunctionEvidence::from_sources(&[(&reversed, Language::Cljc)], &config);
        assert!(paths(source, Language::Cljc, &config, &evidence).is_empty());
    }
    let config = config(":both");
    let cljs_provider =
        JvmFunctionEvidence::from_sources(&[(ADAPT, Language::ClojureScript)], &config);
    assert!(paths(DIRECT, Language::Clojure, &config, &cljs_provider).is_empty());
    let evidence = evidence(&config);
    assert!(paths(DIRECT, Language::ClojureScript, &config, &evidence).is_empty());
}
