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
            (start.line(), name)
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
                finding.span.start.line(),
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
fn cljs_string_modules_can_be_values_or_constructors_without_a_qualifier() {
    let source = r#"(ns demo
  (:require ["react-native-button" :as NativeButton]
            ["constructor-export" :as ConstructorExport]
            ["quoted-module" :as Quoted]
            ["unused-module" :as Unused]
            ["keyword-module" :as Keyword]
            ["alias-only-module" :as-alias AliasOnly]
            [example.ordinary :as Ordinary])
  (:require-macros [example.macros :as Macros]))
(def button (adapt-react-class NativeButton))
(def obj (ConstructorExport.))
(def quoted 'Quoted)
(def negative [UnusedExtra (Unused.Other.) :Keyword "Keyword" AliasOnly Ordinary Macros])
"#;
    let findings = checks(source, Language::ClojureScript);
    assert_eq!(
        findings
            .iter()
            .map(|finding| {
                assert_eq!(finding.code, Code::UnusedAlias);
                let span = finding.span;
                (
                    span.start.line(),
                    &source[span.start.offset..span.end.offset],
                )
            })
            .collect::<Vec<_>>(),
        [
            (5, "Unused"),
            (6, "Keyword"),
            (7, "AliasOnly"),
            (8, "Ordinary"),
            (9, "Macros")
        ],
    );

    let source = r#"(ns demo (:require ["browser-module" :as Module]))
(def candidate [Module (Module.)])
"#;
    let findings = checks(source, Language::Clojure);
    let [unused] = &findings[..] else {
        panic!("{findings:?}")
    };
    assert_eq!(unused.code, Code::UnusedAlias);
    let span = unused.span;
    assert_eq!(&source[span.start.offset..span.end.offset], "Module");
}

#[test]
fn a_trailing_period_can_be_part_of_the_module_alias_or_constructor_syntax() {
    for (imports, use_form, unused) in [
        (r#"["package" :as D.]"#, "D.", &[][..]),
        (r#"["one" :as D] ["two" :as D.]"#, "D.", &[][..]),
        (r#"["one" :as D] ["two" :as D.]"#, "(D.)", &[][..]),
        (r#"["package" :as D] [example.lib :as D.]"#, "(D.)", &["D."]),
        (r#"["package" :as D]"#, "(D..)", &["D"]),
    ] {
        let source = format!("(ns demo (:require {imports}))\n(def value {use_form})");
        let findings = checks(&source, Language::ClojureScript);
        assert_eq!(
            findings
                .iter()
                .map(|finding| {
                    assert_eq!(finding.code, Code::UnusedAlias);
                    let span = finding.span;
                    &source[span.start.offset..span.end.offset]
                })
                .collect::<Vec<_>>(),
            unused,
            "{source}",
        );
    }
}

#[test]
fn module_uses_are_merged_across_dialects_without_hiding_other_aliases() {
    let source = r#"(ns demo
  (:require #?(:clj [example.jvm :as platform]
               :cljs ["example-js" :as platform])
            #?(:cljs ["unused-js" :as browser])))
#?(:clj platform :cljs (platform.))
"#;
    for branch in [":clj", ":cljs", ":both"] {
        let config = Config::from_edn(&format!(
            "{{:rules {{:unused-alias :warning}} :cljc-branches {branch}}}"
        ))
        .unwrap();
        let findings = lint_with_config(source, Language::Cljc, &config);
        assert_eq!(
            findings
                .iter()
                .map(|finding| {
                    assert_eq!(finding.code, Code::UnusedAlias);
                    let span = finding.span;
                    (
                        span.start.line(),
                        &source[span.start.offset..span.end.offset],
                    )
                })
                .collect::<Vec<_>>(),
            [(2, "platform"), (4, "browser")],
            "{branch}",
        );
    }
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
