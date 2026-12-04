use parenox_linter::{Code, Config, Finding, Language, Level, lint, lint_with_config};

const PORTABLE: &str = include_str!("fixtures/cljc_branches.cljc");

fn checks(source: &str, branches: &str) -> Vec<Finding> {
    let config = Config::from_edn(&format!(
        "{{:cljc-branches {branches} :rules {{:unused-binding :warning}}}}"
    ))
    .unwrap();
    lint_with_config(source, Language::Cljc, &config)
}

#[test]
fn combines_branches_in_source_order_without_common_or_discarded_duplicates() {
    let findings = checks(PORTABLE, ":both");
    let spans: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.level, Level::Warning);
            (
                finding.code,
                finding.span.start.line(),
                &PORTABLE[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        spans,
        [
            (Code::EmptyDo, 3, "do"),
            (Code::IdenticalIfLiterals, 4, "if"),
            (Code::EmptyDo, 6, "do"),
            (Code::UnusedBinding, 9, "jvm-local"),
        ]
    );

    let cljs = checks(PORTABLE, ":cljs");
    assert_eq!(
        cljs.iter()
            .map(|finding| (finding.code, finding.span.start.line()))
            .collect::<Vec<_>>(),
        [(Code::EmptyDo, 3), (Code::EmptyDo, 6)]
    );
    let clj = checks(PORTABLE, ":clj");
    assert_eq!(
        clj.iter()
            .map(|finding| (finding.code, finding.span.start.line()))
            .collect::<Vec<_>>(),
        [
            (Code::IdenticalIfLiterals, 4),
            (Code::EmptyDo, 6),
            (Code::UnusedBinding, 9)
        ]
    );
}

#[test]
fn keeps_findings_from_the_valid_branch_when_the_other_branch_fails_to_read() {
    // The branch that selects a scalar cannot splice it.
    for source in [
        "[#?@(:clj [(do)] :cljs 1)]\n(do)",
        "[#?@(:cljs [(do)] :clj 1)]\n(do)",
    ] {
        let findings = checks(source, ":both");
        assert_eq!(
            findings
                .iter()
                .map(|finding| (finding.code, finding.span.start.line()))
                .collect::<Vec<_>>(),
            [
                (Code::EmptyDo, 1),
                (Code::ReaderError, 1),
                (Code::EmptyDo, 2)
            ],
            "{source}: {findings:?}"
        );
        assert_eq!(findings[1].level, Level::Error);
        assert!(findings[1].message.contains("requires a list or vector"));
    }
}

#[test]
fn deduplicates_a_shared_reader_error_but_not_errors_at_different_spans() {
    let findings = checks("#?(:clj (do) :cljs (do))\n(unclosed", ":both");
    assert_eq!(
        findings
            .iter()
            .map(|finding| finding.code)
            .collect::<Vec<_>>(),
        [Code::EmptyDo, Code::EmptyDo, Code::ReaderError]
    );

    let source = "[#?@(:clj 1 :cljs 2)]";
    let findings = checks(source, ":both");
    assert_eq!(
        findings
            .iter()
            .map(|finding| {
                assert_eq!(finding.code, Code::ReaderError);
                &source[finding.span.start.offset..finding.span.end.offset]
            })
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
}

#[test]
fn leaves_plain_files_and_default_cljc_behavior_unchanged() {
    let both = Config::from_edn("{:cljc-branches :both}").unwrap();
    for language in [Language::Clojure, Language::ClojureScript] {
        assert_eq!(
            lint_with_config(PORTABLE, language, &both),
            lint(PORTABLE, language)
        );
        assert_eq!(
            lint_with_config("(do) (do)", language, &both),
            lint("(do) (do)", language)
        );
    }

    let jvm = Config::from_edn("{:cljc-branches :clj}").unwrap();
    assert_eq!(
        lint(PORTABLE, Language::Cljc),
        lint_with_config(PORTABLE, Language::Cljc, &jvm)
    );
    assert_ne!(
        lint(PORTABLE, Language::Cljc),
        lint_with_config(PORTABLE, Language::Cljc, &both)
    );
}

#[test]
fn runs_the_cross_branch_alias_rule_once_in_every_mode() {
    let source = include_str!("fixtures/unused_alias.cljc");
    let findings = [":clj", ":cljs", ":both"].map(|branches| {
        let config = Config::from_edn(&format!(
            "{{:cljc-branches {branches} :rules {{:unused-alias :warning}}}}"
        ))
        .unwrap();
        lint_with_config(source, Language::Cljc, &config)
    });
    assert_eq!(findings[0].len(), 2);
    assert!(
        findings[0]
            .iter()
            .all(|finding| finding.code == Code::UnusedAlias)
    );
    assert_eq!(findings[0], findings[1]);
    assert_eq!(findings[0], findings[2]);
}
