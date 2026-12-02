use parenox_linter::{Code, Config, Language, lint_with_config};

fn paths<'s>(source: &'s str, language: Language, functions: &str, branches: &str) -> Vec<&'s str> {
    let config = Config::from_edn(&format!(
        "{{:rules {{:single-key-in :warning}}
           :macro-body-after {{fixture.functions/wrap 1}}
           :function-calls {functions} :cljc-branches {branches}}}"
    ))
    .unwrap();
    lint_with_config(source, language, &config)
        .into_iter()
        .filter(|finding| finding.code == Code::SingleKeyIn)
        .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
        .collect()
}

const FUNCTIONS: &str = "#{fixture.functions/extract}";

#[test]
fn follows_only_configured_ordinary_function_calls_in_known_expression_positions() {
    let source = r#"(ns consumer
  (:require [fixture.functions :as f :refer [extract]] [fixture.other :as redirect]))
(defn collect [m]
  (f/extract (get-in m [:first]) (assoc-in m [:second] 1))
  (fixture.functions/extract (get-in m [:canonical]))
  (redirect/extract (get-in m [:different-namespace]))
  (f/opaque (get-in m [:unlisted]))
  (extract (get-in m [:bare-referred]))
  (let [extract identity] (extract (get-in m [:bare-local])))
  (unknown/macro (f/extract (get-in m [:opaque-context])))
  '(f/extract (get-in m [:quoted]))
  #_(f/extract (get-in m [:discarded]))
  (f/wrap (get-in m [:skipped-macro-prefix])
    (get-in m [:kept-macro-body])))
"#;
    assert_eq!(
        paths(source, Language::Clojure, FUNCTIONS, ":clj"),
        [
            "[:first]",
            "[:second]",
            "[:canonical]",
            "[:kept-macro-body]"
        ]
    );
    assert_eq!(
        paths(source, Language::Clojure, "#{}", ":clj"),
        ["[:kept-macro-body]"]
    );
}

#[test]
fn visits_binary_equality_and_safe_redefs_bodies_only_with_a_relevant_function_model() {
    let source = r#"(ns consumer
  (:require [fixture.functions :as f] [fixture.mocks :as mocks]
            [clojure.test :as t :refer [deftest testing is]]))
(deftest settings-test
  (testing "scoped mocks"
    (with-redefs [mocks/current (f/extract (get-in {} [:ignored-init]))]
      (is (= (get-in {} [:expected])
             (f/extract {:settings (assoc-in {} [:setting] true)}))
          (get-in {} [:ignored-message]))
      (t/is (clojure.core/= (get-in {} [:also-expected]) nil))
      (is (= 0 1 (get-in {} [:not-binary])))
      (is (custom-predicate (f/extract (get-in {} [:opaque-predicate]))))
      (is '(= nil (f/extract (get-in {} [:quoted-assertion]))))
      #_(is (= nil (f/extract (get-in {} [:discarded-assertion])))))))
"#;
    assert_eq!(
        paths(source, Language::Clojure, FUNCTIONS, ":clj"),
        ["[:expected]", "[:setting]", "[:also-expected]"]
    );
    for unrelated in ["#{}", "#{fixture.unloaded/extract}"] {
        assert!(
            paths(source, Language::Clojure, unrelated, ":clj").is_empty(),
            "{unrelated}"
        );
    }
    let alias_only = source.replace(
        "[fixture.functions :as f]",
        "[fixture.functions :as-alias f]",
    );
    assert!(paths(&alias_only, Language::Clojure, FUNCTIONS, ":clj").is_empty());
}

#[test]
fn refuses_to_enter_malformed_or_unproven_scoped_redefinitions() {
    for bindings in [
        "[core/assoc-in nil]",
        "[tests/is nil]",
        "[assoc-in nil]",
        "[unknown/target nil]",
        "[alias-only/value nil]",
        "[f/extract nil]",
        "[fixture.functions/extract nil]",
        "[f/wrap nil]",
        "[mocks/value nil dangling]",
        "[mocks/value nil fixture.mocks/value nil]",
        "(mocks/value nil)",
    ] {
        let source = format!(
            r#"(ns consumer
  (:require [fixture.functions :as f] [fixture.mocks :as mocks]
            [fixture.alias :as-alias alias-only] [clojure.core :as core]
            [clojure.test :as tests]))
(with-redefs {bindings} (tests/is (= nil (f/extract (get-in {{}} [:untrusted])))))"#
        );
        assert!(
            paths(&source, Language::Clojure, FUNCTIONS, ":clj").is_empty(),
            "{bindings}"
        );
    }
}

#[test]
fn preserves_shadow_and_custom_assertion_guards() {
    let source = r#"(ns consumer
  (:require [fixture.functions :as f] [fixture.mocks :as mocks]
            [clojure.test :as tests :refer [is]]))
(let [with-redefs identity = identity is identity]
  (with-redefs [mocks/value nil]
    (tests/is (clojure.core/= nil (f/extract (get-in {} [:shadowed-redefs])))))
  (clojure.core/with-redefs [mocks/value nil]
    (tests/is (= nil (f/extract (get-in {} [:shadowed-equality]))))
    (is (clojure.core/= nil (f/extract (get-in {} [:shadowed-is]))))
    (tests/is (clojure.core/= nil (f/extract (get-in {} [:genuine]))))))
"#;
    assert_eq!(
        paths(source, Language::Clojure, FUNCTIONS, ":clj"),
        ["[:genuine]"]
    );
    for extension in [
        "(defmethod tests/assert-expr '= [_ _] nil)",
        "(defmethod tests/assert-expr 'clojure.core/= [_ _] nil)",
    ] {
        let extended = source.replace("(let [", &format!("{extension}\n(let ["));
        assert!(paths(&extended, Language::Clojure, FUNCTIONS, ":clj").is_empty());
    }
}

#[test]
fn keeps_function_models_and_their_expression_positions_jvm_only() {
    let source = r#"(ns consumer
  (:require #?(:clj [fixture.functions :as f] :cljs [fixture.other :as f])
            [fixture.mocks :as mocks] [clojure.test :as tests]))
#?(:clj (with-redefs [mocks/value nil]
          (tests/is (= nil (f/extract (get-in {} [:jvm])))))
   :cljs (with-redefs [mocks/value nil]
           (tests/is (= nil (f/extract (get-in {} [:js]))))))
"#;
    for branch in [":clj", ":both", ":cljs"] {
        let expected = if branch == ":cljs" {
            &[][..]
        } else {
            &["[:jvm]"]
        };
        assert_eq!(
            paths(source, Language::Cljc, FUNCTIONS, branch),
            expected,
            "{branch}"
        );
    }
}
