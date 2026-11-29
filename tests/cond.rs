use parenox::{Report, Session};

fn check(source: &str) -> Report {
    Session::default().check("cond.clj", source)
}

#[test]
fn cond_narrows_selected_and_remaining_paths_and_preserves_recur() {
    let report = check(include_str!("../examples/cond.clj"));
    assert!(report.ok && report.complete, "{report:#?}");
    let bad = include_str!("../examples/cond_bad.clj");
    let report = check(bad);
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 2);
    let missing = &report.diagnostics[0];
    assert_eq!(missing.code, "PNX2322");
    assert_eq!(missing.actual.as_deref(), Some("Nil | String"));
    assert!(
        missing
            .notes
            .iter()
            .any(|note| note.contains("no test is truthy"))
    );
    let branch = &report.diagnostics[1];
    assert_eq!(branch.code, "PNX2322");
    assert_eq!(branch.actual.as_deref(), Some("String"));
    assert_eq!(
        &bad[branch.span.start.offset..branch.span.end.offset],
        "input"
    );
}

#[test]
fn invoking_a_cond_result_explains_the_nil_fallthrough_at_the_call_site() {
    let source = r#"(ns picker)
(defn left {:t/sig '[number? :-> number?]} [n] n)
(defn right {:t/sig '[number? :-> number?]} [n] n)
(defn select {:t/sig '[#{:left :right :unknown} :-> number?]} [side]
  (let [callback (cond (= :left side) left (= :right side) right)]
    (callback 42)))
(defn opaque [candidate] (let [callback (cond true candidate)] (callback 42)))"#;
    let mut session = Session::default().with_unannotated_bodies(true);
    let report = session.check("cond.clj", source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect();
    let [error] = errors.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.expected.as_deref(), Some("Callable"));
    assert_eq!(error.actual.as_deref(), Some("Nil"));
    let span = error.span;
    assert_eq!(&source[span.start.offset..span.end.offset], "callback");
    assert_eq!(
        error.notes,
        ["The cond returns Nil when no test is truthy."]
    );

    let fixed = source.replace("(= :right side) right)", ":else right)");
    let report = session.check("cond.clj", &fixed);
    assert!(
        report
            .diagnostics
            .iter()
            .all(|finding| finding.severity != "error"),
        "{report:#?}"
    );
    assert!(!report.complete, "{report:#?}");
}

#[test]
fn cond_respects_compiler_checks_and_clojure_truthiness() {
    for body in [
        "(defn f {:t/sig '[:-> nil?]} [] (cond))",
        "(defn f {:t/sig '[:-> number?]} [] (cond 0 5 :else (inc \"bad\")))",
        "(defn f {:t/sig '[:-> number?]} [] (cond false 0 :anything 7))",
        "(defn f {:t/sig '[:-> number?]} [] (loop [x 0] (cond true x :else (recur \"dead\"))))",
        "(defn cond {:t/sig '[number? :-> number?]} [x] x)
         (defn f {:t/sig '[:-> number?]} [] (cond 9))",
    ] {
        let report = check(body);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }

    for (expression, code) in [
        ("(cond true)", "PNX2554"),
        ("(cond :else 1 true missing)", "PNX2304"),
        ("(loop [x 0] (cond (recur x) 1 :else x))", "PNX1001"),
        ("(loop [x 0] (cond true x :else (recur)))", "PNX2554"),
        ("(+ 1 (cond :else (recur)))", "PNX1001"),
    ] {
        let report = check(&format!(
            "(defn f {{:t/sig '[:-> number?]}} [] {expression})"
        ));
        assert_eq!(report.diagnostics.len(), 1, "{expression}: {report:#?}");
        assert_eq!(
            report.diagnostics[0].code, code,
            "{expression}: {report:#?}"
        );
        assert!(report.complete);
    }
}
