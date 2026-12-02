use parenox_linter::{Code, Config, Language, Level, lint_with_config};

fn levels(source: &str, language: Language, config: &Config) -> Vec<(Code, Level)> {
    lint_with_config(source, language, config)
        .into_iter()
        .map(|finding| (finding.code, finding.level))
        .collect()
}

#[test]
fn overrides_only_named_rules_in_the_exact_namespace() {
    let config = Config::from_edn(
        "{:rules {:empty-do :error :identical-if-literals :error}
          :namespace-rules {example.core {:empty-do :off
                                          :constant-if-test :warning
                                          :unused-binding :error}
                            example.* {:empty-do :off}}}",
    )
    .unwrap();
    let matching = "(ns ^:private example.core)
                    (do) (if true 1 1) (let* [unused 1] nil)";
    assert_eq!(
        levels(matching, Language::Clojure, &config),
        [
            (Code::IdenticalIfLiterals, Level::Error),
            (Code::ConstantIfTest, Level::Warning),
            (Code::UnusedBinding, Level::Error),
        ]
    );
    for source in ["(ns example.core.child) (do)", "(ns example.other) (do)"] {
        assert_eq!(
            levels(source, Language::Clojure, &config),
            [(Code::EmptyDo, Level::Error)]
        );
    }
}

#[test]
fn keeps_base_levels_without_one_statically_recognized_namespace() {
    let config = Config::from_edn("{:namespace-rules {example.core {:empty-do :off}}}").unwrap();
    for source in [
        "(do)",
        "'(ns example.core) (do)",
        "(def first true) (ns example.core) (do)",
        "(ns example.core :unknown-clause) (do)",
        "(ns example.core) (ns example.core) (do)",
        "(ns example.core) (ns example.other) (do)",
        "(ns example.core) (do (clojure.core/in-ns 'other) (do))",
        "(ns example.core) (eval '(ns other)) (do)",
        "(ns example.core) (set! *ns* *ns*) (do)",
    ] {
        assert_eq!(
            levels(source, Language::Clojure, &config),
            [(Code::EmptyDo, Level::Warning)],
            "{source}"
        );
    }
    let quoted = "(ns example.core) '(ns other) (quote (in-ns other)) #_(ns other) (do)";
    assert!(levels(quoted, Language::Clojure, &config).is_empty());
}

#[test]
fn applies_cljc_overrides_only_if_the_selected_branches_agree_and_read_completely() {
    let config = |branches| {
        Config::from_edn(&format!(
            "{{:cljc-branches {branches} :namespace-rules {{example.core {{:empty-do :off}}}}}}"
        ))
        .unwrap()
    };
    let different = "#?(:clj (ns example.core) :cljs (ns example.other))\n(do)";
    let same = "#?(:clj (ns example.core) :cljs (ns example.core))\n(do)";
    assert!(levels(different, Language::Cljc, &config(":clj")).is_empty());
    assert!(levels(same, Language::Cljc, &config(":both")).is_empty());
    for branches in [":cljs", ":both"] {
        assert_eq!(
            levels(different, Language::Cljc, &config(branches)),
            [(Code::EmptyDo, Level::Warning)]
        );
    }
    let malformed = "(ns example.core)\n(do)\n[#?@(:clj [] :cljs 1)]";
    assert!(levels(malformed, Language::Cljc, &config(":clj")).is_empty());
    assert_eq!(
        levels(malformed, Language::Cljc, &config(":both")),
        [
            (Code::EmptyDo, Level::Warning),
            (Code::ReaderError, Level::Error)
        ]
    );
    let missing = "#?(:clj (ns example.core))\n(do)";
    assert_eq!(
        levels(missing, Language::Cljc, &config(":both")),
        [(Code::EmptyDo, Level::Warning)]
    );
}

#[test]
fn malformed_namespace_clauses_cannot_suppress_global_findings() {
    let config = Config::from_edn(
        "{:cljc-branches :both :rules {:empty-do :error}
          :namespace-rules {example.core {:empty-do :off}}}",
    )
    .unwrap();
    for clause in [
        "(:typo whatever)",
        "(:require)",
        "(:require [])",
        "(:require {:lib 'x})",
        "(:require [lib :as])",
        "(:require [lib :as :wrong])",
        "(:require [lib :refer [qualified/name]])",
        "(:require [lib :refer :typo])",
        "(:require [lib :as first :as second])",
        "(:import [42 BadType])",
        "(:refer-clojure :exlcude [inc])",
    ] {
        let declaration = format!("(ns example.core {clause})");
        for (source, language) in [
            (format!("{declaration}\n(do)"), Language::Clojure),
            (
                format!("#?(:clj (ns example.core) :cljs {declaration})\n(do)"),
                Language::Cljc,
            ),
        ] {
            assert_eq!(
                levels(&source, language, &config),
                [(Code::EmptyDo, Level::Error)],
                "{source}"
            );
        }
    }
}

#[test]
fn recognizes_static_require_import_and_refer_clauses_for_namespace_levels() {
    let config =
        Config::from_edn("{:cljc-branches :both :namespace-rules {example.core {:empty-do :off}}}")
            .unwrap();
    let source = r#"(ns example.core
                  "A portable file with plain namespace clauses."
                  (:refer-clojure :exclude [get /] :rename {inc advance})
                  (:require helper [other :as o :refer [some-fn]]
                            #?(:clj [jvm.helpers :as jvm] :cljs ["react" :as react]))
                  #?(:clj (:import [java.lang StringBuilder])
                     :cljs (:require-macros [some.macros :refer [template]])))
                  (do)"#;
    assert!(levels(source, Language::Cljc, &config).is_empty());
}

#[test]
fn malformed_declarations_do_not_change_how_ordinary_rules_read_source() {
    let config = Config::from_edn(
        "{:rules {:duplicate-refer :error}
          :namespace-rules {example.core {:duplicate-refer :off}}}",
    )
    .unwrap();
    let source = "(ns example.core (:require [lib :refer [same same]]) (:unknown shapes))";
    assert_eq!(
        levels(source, Language::Clojure, &config),
        [(Code::DuplicateRefer, Level::Error)]
    );
}

#[test]
fn the_cross_branch_alias_rule_does_not_apply_an_override_to_a_different_namespace() {
    let config = Config::from_edn(
        "{:rules {:unused-alias :warning}
          :namespace-rules {example.core {:unused-alias :off}}}",
    )
    .unwrap();
    let source = "#?(:clj  (ns example.core  (:require [a :as one]))
                    :cljs (ns example.other (:require [b :as two])))";
    assert_eq!(
        levels(source, Language::Cljc, &config),
        [
            (Code::UnusedAlias, Level::Warning),
            (Code::UnusedAlias, Level::Warning)
        ]
    );
    let same = source.replace("example.other", "example.core");
    assert!(levels(&same, Language::Cljc, &config).is_empty());
}

#[test]
fn namespace_overrides_cannot_hide_reader_failures() {
    let config = Config::from_edn("{:namespace-rules {example.core {:empty-do :off}}}").unwrap();
    for (ending, code) in [
        ("(unfinished", Code::ReaderError),
        ("#=(+ 1 2)", Code::ReaderUnsupported),
    ] {
        let source = format!("(ns example.core)\n(do)\n{ending}");
        assert_eq!(
            levels(&source, Language::Clojure, &config),
            [(Code::EmptyDo, Level::Warning), (code, Level::Error)]
        );
    }
}
