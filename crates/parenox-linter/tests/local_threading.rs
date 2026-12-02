use parenox_linter::{Code, Config, Language, lint_with_config};

const HEADER: &str = "(ns demo (:refer-clojure :exclude [replace]))";
const FUNCTION: &str = "(defn- consume [root transform] (transform root))";
const CALL: &str = "(->> (fn [items] (update-in items [:from-seed] inc)) (consume root))";

fn sites(source: &str, language: Language, options: &str) -> Vec<(Code, String)> {
    let config = Config::from_edn(&format!(
        "{{:rules {{:single-key-in :warning :reduce-without-init :warning}} {options}}}"
    ))
    .unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .map(|finding| {
            (
                finding.code,
                source[finding.span.start.offset..finding.span.end.offset].into(),
            )
        })
        .collect()
}

#[test]
fn checks_both_eager_arguments_of_a_proven_local_thread_last_step() {
    let source = r#"(ns demo (:refer-clojure :exclude [replace]))
(set! *warn-on-reflection* true)
(defn- consume "Apply transform to root." [root transform] (transform root))
(defn caller [m xs]
  (->> (fn [items]
         (reduce + xs)
         (update-in items [:from-seed] inc))
       (consume (get-in m [:from-argument]))))
"#;
    assert_eq!(
        sites(source, Language::Clojure, ""),
        [
            (Code::SingleKeyIn, "[:from-seed]".into()),
            (Code::SingleKeyIn, "[:from-argument]".into()),
        ]
    );
}

#[test]
fn rejects_unknown_steps_wrong_arities_and_ordinary_calls_without_the_thread_proof() {
    let source = r#"(ns demo)
(defn- consume [root transform] (transform root))
(defn caller [m]
  (->> (get-in m [:too-few]) (consume))
  (->> (get-in m [:too-many]) (consume m m))
  (->> (get-in m [:unknown-prefix]) (unmodeled) (consume m))
  (->> (get-in m [:unknown-suffix]) (consume m) (unmodeled))
  (->> (get-in m [:opaque-suffix]) (unmodeled m))
  (->> (get-in m [:bare-step]) consume)
  (->> (get-in m [:qualified-step]) (demo/consume m))
  (unknown-macro (->> (get-in m [:macro-data]) (consume m)))
  '(->> (get-in m [:quoted]) (consume m))
  #_(->> (get-in m [:discarded]) (consume m))
  (consume m (get-in m [:direct-call])))
"#;
    // The bare step mentions consume as a Var value, so remove that case as
    // well to make sure it does not hide a different unsupported traversal.
    assert!(sites(source, Language::Clojure, "").is_empty());
    let source = source.replace("  (->> (get-in m [:bare-step]) consume)\n", "");
    assert!(sites(&source, Language::Clojure, "").is_empty());
}

#[test]
fn does_not_guess_eagerness_for_forward_inline_macro_or_redefined_vars() {
    for (before, after) in [
        ("", FUNCTION),
        ("(defmacro consume [_ _] nil)", ""),
        ("(defn- ^:macro consume [root transform] nil)", ""),
        (
            "(defn- ^{:inline (fn [_ _] nil)} consume [root transform] nil)",
            "",
        ),
        (
            "(defn- consume {:inline-arities #{2}} [root transform] nil)",
            "",
        ),
        ("(defn- consume [^String root transform] nil)", ""),
        ("(defn- consume [root & rest] nil)", ""),
        ("(defn- consume ([root transform] nil) ([root] nil))", ""),
        (FUNCTION, FUNCTION),
        (FUNCTION, "(defmacro consume [_ _] nil)"),
        (FUNCTION, "(def consume identity)"),
        (FUNCTION, "(unknown-top-level-macro)"),
    ] {
        let source = format!("{HEADER}\n{before}\n(defn caller [root] {CALL})\n{after}");
        assert!(sites(&source, Language::Clojure, "").is_empty(), "{source}");
    }
}

#[test]
fn a_private_var_does_not_override_jvm_special_forms_at_the_call_head() {
    for (name, args, step) in [
        ("quote", "[value]", "(quote)"),
        ("var", "[value]", "(var)"),
        ("if", "[pred yes no]", "(if false nil)"),
        ("new", "[class value]", "(new Object)"),
    ] {
        let source = format!(
            "{HEADER}\n(defn- {name} {args} nil)\n\
             (defn caller [m] (->> (get-in m [:not-an-ordinary-argument]) {step}))"
        );
        assert!(sites(&source, Language::Clojure, "").is_empty(), "{source}");
    }
}

#[test]
fn does_not_treat_a_function_beyond_jvm_positional_arity_as_proven() {
    for arity in [20, 21] {
        let params = (0..arity)
            .map(|index| format!("arg{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let args = vec!["nil"; arity - 1].join(" ");
        let source = format!(
            "{HEADER}\n(defn- consume [{params}] nil)\n\
             (defn caller [m] (->> (get-in m [:within-jvm-limit]) (consume {args})))"
        );
        let found = sites(&source, Language::Clojure, "");
        if arity == 20 {
            assert_eq!(found, [(Code::SingleKeyIn, "[:within-jvm-limit]".into())]);
        } else {
            assert!(found.is_empty());
        }
    }
}

#[test]
fn dynamic_effects_and_ambiguous_names_keep_the_local_step_opaque() {
    for additional in [
        "(let [consume identity] nil)",
        "(letfn [(consume [root f] root)] (consume nil nil))",
        "(with-redefs [consume identity] nil)",
        "(with-redefs [demo/consume identity] nil)",
        r#"(def ^{:probe (load-string "(side-effect)")} marker 1)"#,
        "(apply ns-unmap [*ns* (symbol \"consume\")])",
        "(let [->> identity] nil)",
    ] {
        let source = format!("{HEADER}\n{FUNCTION}\n(defn caller [root] {additional} {CALL})");
        assert!(sites(&source, Language::Clojure, "").is_empty(), "{source}");
    }
    for declaration in [
        "(:require [other :refer [consume]])",
        "(:require [other :refer [f] :rename {f consume}])",
        "(:require [other :refer :all])",
        "(:require [other :refer [defn-]])",
        "(:require [other :as consume])",
        "(:require [other :as clojure.core])",
    ] {
        let source = format!("(ns demo {declaration})\n{FUNCTION}\n(defn caller [root] {CALL})");
        assert!(sites(&source, Language::Clojure, "").is_empty(), "{source}");
    }

    let source = format!(
        "(ns demo (:require [other :as o]))\n{FUNCTION}\n(defn caller [root] (o/wrap {CALL}))"
    );
    assert!(
        sites(
            &source,
            Language::Clojure,
            ":macro-body-after {other/wrap 0}"
        )
        .is_empty()
    );
}

#[test]
fn local_thread_step_proof_is_limited_to_jvm_reader_branch() {
    let source = format!(
        "{HEADER}\n#?(:clj {FUNCTION} :cljs (defmacro consume [_ _] nil))\n\
         (defn caller [root] {CALL})"
    );
    for feature in [":clj", ":both", ":cljs"] {
        let found = sites(
            &source,
            Language::Cljc,
            &format!(":cljc-branches {feature}"),
        );
        if feature == ":cljs" {
            assert!(found.is_empty());
        } else {
            assert_eq!(found, [(Code::SingleKeyIn, "[:from-seed]".into())]);
        }
    }
}
