use parenox_linter::{Code, Config, Language, Level, lint, lint_with_config};

#[test]
fn applies_levels_and_preserves_reader_failures() {
    let config = Config::from_edn(
        "{:rules {:empty-do :off :identical-if-literals :error :constant-if-test :warning}}",
    )
    .unwrap();
    let findings = lint_with_config(
        "(do (do) (if true 1 1))\n(unclosed",
        Language::Clojure,
        &config,
    );
    let levels: Vec<_> = findings
        .iter()
        .map(|finding| (finding.code, finding.level))
        .collect();
    assert_eq!(
        levels,
        [
            (Code::IdenticalIfLiterals, Level::Error),
            (Code::ConstantIfTest, Level::Warning),
            (Code::ReaderError, Level::Error),
        ],
    );
    let findings = lint_with_config("(do)\n#=(+ 1 2)", Language::Clojure, &config);
    let [finding] = &findings[..] else {
        panic!("expected one unsupported reader finding, got {findings:?}");
    };
    assert_eq!(finding.code, Code::ReaderUnsupported);
    assert_eq!(finding.level, Level::Error);
}

#[test]
fn rejects_unsupported_values_and_ambiguous_configs() {
    for (source, message) in [
        ("", "Expected one lint configuration map"),
        ("{} {}", "Expected one lint configuration map"),
        ("[]", "Expected a lint configuration map"),
        ("{:hooks {}}", "Unknown lint configuration key"),
        ("{:rules []}", "Expected a map of rule levels"),
        ("{:rules {\"empty-do\" :off}}", "Expected a rule keyword"),
        (
            "{:rules {:reader-error :off}}",
            "Unknown lint rule :reader-error",
        ),
        ("{:rules {:empty-do :warn}}", "Expected a rule level"),
        (
            "{:rules {:empty-do #user/enable :off}}",
            "Expected a rule level",
        ),
        ("{:rules {:empty-do :off :empty-do :error}}", "Duplicate"),
    ] {
        let error = Config::from_edn(source).expect_err(source);
        assert!(error.message.contains(message), "{source}: {error:?}");
        assert!(error.span.start.line > 0);
    }
}

#[test]
fn constant_if_rule_only_lints_boolean_or_nil_tests_when_enabled() {
    let source =
        "'(if true 0 1)\n(if nil 1)\n(if false 0 1)\n(if true 0 1)\n(if local 0 1)\n(if 0 0 1)";
    assert!(lint(source, Language::Clojure).is_empty());

    let config = Config::from_edn("{:rules {:constant-if-test :warning}}").unwrap();
    let findings = lint_with_config(source, Language::Clojure, &config);
    let tests: Vec<_> = findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, Code::ConstantIfTest);
            let start = finding.span.start;
            (start.line, &source[start.offset..finding.span.end.offset])
        })
        .collect();
    assert_eq!(tests, [(2, "nil"), (3, "false"), (4, "true")]);
}
