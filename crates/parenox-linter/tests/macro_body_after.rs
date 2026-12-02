use parenox_linter::{Code, Config, Language, lint_with_config};

const CONFIG: &str = "{:rules {:reduce-without-init :warning :single-key-in :warning}
  :macro-body-after {fixture.wrappers/around 1 fixture.wrappers/do-all 0}}";

fn sites<'s>(source: &'s str, language: Language, config: &str) -> Vec<(Code, &'s str)> {
    let config = Config::from_edn(config).unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .map(|finding| {
            let span = finding.span;
            (finding.code, &source[span.start.offset..span.end.offset])
        })
        .collect()
}

#[test]
fn opts_in_to_only_the_configured_body_positions() {
    let source = r#"(ns consumer
  (:require [fixture.wrappers :as w :refer [around]] [fixture.other :as other]))
(defn collect-text [xs m]
  (w/around (reduce ignored-prefix xs)
    (->> xs (reduce str))
    (get-in m [:inside])
    '(get-in m [:quoted])
    #_(get-in m [:discarded])
    (other/macro (get-in m [:unknown])))
  (fixture.wrappers/around :event (get-in m [:fully-qualified]))
  (w/do-all (get-in m [:zero-offset]))
  (w/around)
  (w/around (reduce tag-without-body xs))
  (other/around :event (get-in m [:different-namespace]))
  (around :event (get-in m [:unqualified-refer]))
  (opaque (w/around :event (get-in m [:opaque])))
  '(w/around :event (get-in m [:quoted-macro]))
  #_(w/around :event (get-in m [:discarded-macro]))
  (let [around identity w identity]
    (around :event (get-in m [:local]))
    (w/around :event (get-in m [:qualified-not-shadowed]))))
"#;
    assert_eq!(
        sites(source, Language::Clojure, CONFIG),
        [
            (Code::ReduceWithoutInit, "(reduce str)"),
            (Code::SingleKeyIn, "[:inside]"),
            (Code::SingleKeyIn, "[:fully-qualified]"),
            (Code::SingleKeyIn, "[:zero-offset]"),
            (Code::SingleKeyIn, "[:qualified-not-shadowed]"),
        ],
    );
    assert!(
        sites(
            source,
            Language::Clojure,
            "{:rules {:reduce-without-init :warning :single-key-in :warning}}"
        )
        .is_empty()
    );
    assert!(
        sites(
            source,
            Language::Clojure,
            "{:macro-body-after {fixture.wrappers/around 1}}"
        )
        .is_empty()
    );
    assert!(sites(source, Language::ClojureScript, CONFIG).is_empty());
}

#[test]
fn requires_an_unambiguous_jvm_import_and_respects_alias_redirection() {
    for (imports, setup) in [
        ("", ""),
        ("(:require [fixture.wrappers :as-alias w])", ""),
        (
            "(:require [fixture.wrappers :as w] [fixture.other :as w])",
            "",
        ),
        (
            "(:require [fixture.wrappers :as w] [fixture.wrappers :as w])",
            "",
        ),
        ("(:require (fixture [wrappers :as w]))", ""),
        ("(:require [fixture.wrappers :as w :as-alias x])", ""),
        ("(:require [fixture.wrappers :as w :refer :typo])", ""),
        (
            "(:require [fixture.wrappers :as w :rename [:not-a-map]])",
            "",
        ),
        ("(:require [fixture.wrappers :as \"w\"])", ""),
        ("(:require [fixture.wrappers :as w]) (:load \"other\")", ""),
        (
            "(:require [fixture.wrappers :as w]) (:unknown change-alias)",
            "",
        ),
        (
            "(:require [fixture.wrappers :as w])",
            "(alias 'w 'fixture.other)",
        ),
        (
            "(:require [fixture.wrappers :as w])",
            "(remove-ns 'fixture.wrappers)",
        ),
    ] {
        let source = format!("(ns consumer {imports})\n{setup}\n(w/around :event (reduce str xs))");
        assert!(
            sites(&source, Language::Clojure, CONFIG).is_empty(),
            "{source}"
        );
    }

    let source = r#"(ns consumer
  (:require [fixture.wrappers :as w] [fixture.other :as fixture.wrappers])
  (:import [java.io File])
  (:refer-clojure :exclude [reduce])
  (:gen-class))
(fixture.wrappers/around :event (clojure.core/reduce redirected xs))
(w/around :event (clojure.core/reduce genuine xs))
"#;
    assert_eq!(
        sites(source, Language::Clojure, CONFIG),
        [(Code::ReduceWithoutInit, "(clojure.core/reduce genuine xs)")]
    );

    let source = r#"(ns consumer "Namespace docstring" (:require fixture.wrappers))
(fixture.wrappers/around :event (reduce fully-qualified xs))
"#;
    assert_eq!(
        sites(source, Language::Clojure, CONFIG),
        [(Code::ReduceWithoutInit, "(reduce fully-qualified xs)")]
    );
}

#[test]
fn does_not_infer_macro_bindings_when_the_ns_prelude_can_run_code() {
    for prelude in [
        "^{:custom (remove-ns 'fixture.wrappers)} consumer",
        "consumer {:custom (remove-ns 'fixture.wrappers)}",
    ] {
        let source = format!(
            "(ns {prelude} (:require [fixture.wrappers :as w]))\n\
             (w/around :event (reduce opaque xs))\n\
             (reduce ordinary xs)"
        );
        assert_eq!(
            sites(&source, Language::Clojure, CONFIG),
            [(Code::ReduceWithoutInit, "(reduce ordinary xs)")],
            "{source}"
        );
    }
}

#[test]
fn redefinition_under_either_spelling_hides_all_model_aliases() {
    for (option, target) in [
        (":as", "fixture.wrappers/around"),
        (":as", "w/around"),
        (":as", "other/around"),
        (":as-alias", "other/around"),
    ] {
        let source = format!(
            "(ns consumer (:require [fixture.wrappers :as w] [fixture.wrappers {option} other]))\n\
             (with-redefs [{target} replacement] (w/around :event (reduce scoped xs)))\n\
             (w/around :event (reduce aliased xs))\n\
             (fixture.wrappers/around :event (reduce canonical xs))"
        );
        assert!(
            sites(&source, Language::Clojure, CONFIG).is_empty(),
            "{source}"
        );
    }
}

#[test]
fn reader_conditionals_resolve_macro_aliases_only_in_the_jvm_branch() {
    let source = r#"(ns consumer
  (:require #?(:clj [fixture.wrappers :as w] :cljs [fixture.other :as w])))
#?(:clj (w/around :event (reduce jvm xs))
   :cljs (w/around :event (reduce js xs)))
"#;
    for branches in [":clj", ":both", ":cljs"] {
        let config = format!(
            "{} :cljc-branches {branches}}}",
            CONFIG.strip_suffix('}').unwrap()
        );
        let found = sites(source, Language::Cljc, &config);
        if branches == ":cljs" {
            assert!(found.is_empty());
        } else {
            assert_eq!(found, [(Code::ReduceWithoutInit, "(reduce jvm xs)")]);
        }
    }
}
