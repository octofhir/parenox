use parenox_linter::{Code, Config, Finding, Language, Level, lint, lint_with_config};

fn duplicate_spans<'a>(source: &'a str, findings: &[Finding]) -> Vec<(usize, &'a str)> {
    findings
        .iter()
        .filter(|finding| finding.code == Code::DuplicateRefer)
        .map(|finding| {
            let start = finding.span.start;
            (start.line(), &source[start.offset..finding.span.end.offset])
        })
        .collect()
}

#[test]
fn finds_later_identical_symbols_and_uses_the_configured_level() {
    let source = r#"(clojure.core/ns demo
  "Example namespace"
  {:doc "é"}
  (:require
   [demo.lib :as lib :refer [fast= Fast= #_fast= fast= ^:tag fast= déjà déjà]]))"#;
    assert!(lint(source, Language::Clojure).is_empty());
    for (level, expected) in [(":warning", Level::Warning), (":error", Level::Error)] {
        let config = Config::from_edn(&format!("{{:rules {{:duplicate-refer {level}}}}}")).unwrap();
        let findings = lint_with_config(source, Language::Clojure, &config);
        assert_eq!(
            duplicate_spans(source, &findings),
            [(5, "fast="), (5, "fast="), (5, "déjà")]
        );
        assert_eq!(findings.len(), 3);
        assert!(findings.iter().all(|finding| finding.level == expected));
        let offsets: Vec<_> = findings
            .iter()
            .map(|finding| finding.span.start.offset)
            .collect();
        assert_eq!(
            offsets,
            [
                source.find("fast= ^:tag").unwrap(),
                source.find("^:tag fast=").unwrap() + "^:tag ".len(),
                source.rfind("déjà").unwrap()
            ]
        );
    }
}

#[test]
fn ignores_quoted_and_discarded_forms_and_does_not_merge_libspecs() {
    let config = Config::from_edn("{:rules {:duplicate-refer :warning}}").unwrap();
    let source = r#"(ns demo
  (:require
   [a :refer [once 'once (quote once) #_once]]
   [b :refer [once]]
   #_[lost :refer [never never]]
   '[quoted :refer [never never]]
   (prefix [child :refer [never never]])
   [malformed :refer [never never] :refer [again again]]
   [unknown :refer [never never] :unknown true]
   [all :refer :all]
   [macros :refer-macros [never never]])
  (:require [a :refer [once]])
  (:refer-clojure :exclude [never never])
  (:require-macros [macros :refer [never never]]))
'(ns data-only (:require [data :refer [never never]]))
(def data '(:require [data :refer [never never]]))"#;
    assert!(lint_with_config(source, Language::Clojure, &config).is_empty());
    assert!(
        lint_with_config(
            "'(ns data-only (:require [data :refer [never never]]))",
            Language::Clojure,
            &config
        )
        .is_empty()
    );
}

#[test]
fn checks_selected_cljc_branches_without_merging_refer_vectors() {
    let source = include_str!("fixtures/duplicate_refer.cljc");
    for (branches, expected) in [
        (":clj", &[(3, "common"), (4, "jvm-only"), (6, "again")][..]),
        (":cljs", &[(3, "common"), (5, "js-only")]),
        (
            ":both",
            &[(3, "common"), (4, "jvm-only"), (5, "js-only"), (6, "again")],
        ),
    ] {
        let config = Config::from_edn(&format!(
            "{{:rules {{:duplicate-refer :warning}} :cljc-branches {branches}}}"
        ))
        .unwrap();
        let findings = lint_with_config(source, Language::Cljc, &config);
        assert_eq!(duplicate_spans(source, &findings), expected);
        assert_eq!(findings.len(), expected.len());
    }
}

#[test]
fn keeps_a_duplicate_in_a_complete_ns_before_a_reader_error() {
    let config = Config::from_edn("{:rules {:duplicate-refer :warning}}").unwrap();
    let findings = lint_with_config(
        "(ns demo (:require [demo.lib :refer [same same]]))\n(unclosed",
        Language::Clojure,
        &config,
    );
    assert_eq!(
        findings
            .iter()
            .map(|finding| finding.code)
            .collect::<Vec<_>>(),
        [Code::DuplicateRefer, Code::ReaderError]
    );
}
