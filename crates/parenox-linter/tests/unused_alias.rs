use parenox_linter::{Code, Config, Finding, Language, Level, lint, lint_with_config};

const SIMPLE: &str = include_str!("fixtures/unused_alias.clj");
const PORTABLE: &str = include_str!("fixtures/unused_alias.cljc");

fn checks(source: &str, language: Language) -> Vec<Finding> {
    let config = Config::from_edn("{:rules {:unused-alias :warning}}").unwrap();
    lint_with_config(source, language, &config)
}

#[test]
fn distinguishes_qualified_uses_from_locals_explicit_keywords_and_discarded_forms() {
    assert!(lint(SIMPLE, Language::Clojure).is_empty());
    let findings = checks(SIMPLE, Language::Clojure);
    let spans: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, Code::UnusedAlias);
            assert_eq!(finding.level, Level::Warning);
            let start = finding.span.start;
            let name = &SIMPLE[start.offset..finding.span.end.offset];
            (start.line, name)
        })
        .collect();
    assert_eq!(spans, [(3, "idle"), (6, "discarded"), (7, "explicit")]);
}

#[test]
fn keeps_shared_aliases_if_either_dialect_uses_them_but_checks_separate_declarations() {
    let findings = checks(PORTABLE, Language::Cljc);
    let spans: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, Code::UnusedAlias);
            (
                finding.span.start.line,
                &PORTABLE[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(spans, [(3, "idle"), (4, "platform")]);
}

#[test]
fn refuses_to_infer_absence_from_an_incomplete_or_unknown_reader_branch() {
    for source in [
        "(ns demo (:require [lib :as a])) #?(:clj :fine :cljs (a/f)",
        "(ns demo (:require [lib :as a])) #?(:bb (a/f) :clj :fine)",
        "(ns demo (:require [lib :as a])) #?(:clj :fine :cljs {:odd})",
    ] {
        let findings = checks(source, Language::Cljc);
        assert!(
            findings
                .iter()
                .all(|finding| finding.code != Code::UnusedAlias),
            "{source}: {findings:?}"
        );
    }
    let findings = checks("(ns demo (:require [lib :as a])) (a/f", Language::Clojure);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].code, Code::ReaderError);
}

#[test]
fn skips_files_with_a_namespace_switch_or_unmodeled_libspec() {
    for source in [
        "(ns old (:require [demo.lib :as a])) (ns new) (def x 1)",
        "(ns demo (:require [demo.lib :as a])) #(ns-aliases *ns*)",
        "(ns demo (:require [demo.lib :as a])) (clojure.core/eval '(a/f))",
        "(ns demo (:require [prefix [lib :as a]] [other :as b]))",
        "(ns demo (:require [demo.lib :as a] [other :as a]))",
    ] {
        assert!(checks(source, Language::Clojure).is_empty(), "{source}");
    }
}

#[test]
fn recognizes_clojurescript_module_and_macro_aliases() {
    let source = r#"(ns demo
      (:require ["react" :as react])
      (:require-macros [tool.macros :as tool]))
      (tool/run)"#;
    let findings = checks(source, Language::ClojureScript);
    let [unused] = &findings[..] else {
        panic!("{findings:?}");
    };
    assert_eq!(unused.code, Code::UnusedAlias);
    assert_eq!(
        &source[unused.span.start.offset..unused.span.end.offset],
        "react"
    );
}

#[test]
fn an_all_used_branch_still_checks_for_namespace_changes_in_portable_files() {
    let source = r#"(ns demo
  (:require [common :as shared]
            #?(:cljs [other :as browser])))
#?(:clj (do (shared/use) (ns-aliases *ns*))
   :cljs (shared/use))
"#;
    assert!(checks(source, Language::Cljc).is_empty());

    let source = source.replace("(ns-aliases *ns*)", "nil");
    let findings = checks(&source, Language::Cljc);
    let [unused] = &findings[..] else {
        panic!("{findings:?}");
    };
    assert_eq!(unused.code, Code::UnusedAlias);
    assert_eq!(
        &source[unused.span.start.offset..unused.span.end.offset],
        "browser"
    );
}
