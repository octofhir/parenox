use parenox::{Report, Session};

fn check(body: &str) -> Report {
    let source = format!(
        r#"(ns demo (:require [clojure.spec.alpha :as s] [clojure.string :as str]))
{body}"#
    );
    Session::default().check("conditional.clj", &source)
}

#[test]
fn conditional_steps_continue_after_nil_and_false_and_respect_argument_position() {
    let report = Session::default().check(
        "conditional.clj",
        include_str!("../examples/conditional.clj"),
    );
    assert!(report.ok && report.complete, "{report:#?}");
    for body in [
        r#"(defn f {:t/sig '[:-> string?]} [] (cond-> "A" false inc true (str "B")))"#,
        r#"(defn f {:t/sig '[:-> string?]} [] (cond-> nil 0 (str "A") [] (str "B")))"#,
        r#"(defn ordered {:t/sig '[number? string? :-> string?]} [n text] text) (defn f {:t/sig '[:-> string?]} [] (cond->> "Ada" true (ordered 7)))"#,
        r#"(defn f {:t/sig '[:-> string?]} [] (cond-> "Ada"))"#,
    ] {
        let report = check(body);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
    let report =
        check(r#"(defn f {:t/sig '[:-> string?]} [] (cond-> "A" false str (inc "bad") str))"#);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert_eq!(report.diagnostics[0].code, "PNX2322");
    let report = check("(defn f {:t/sig '[:-> number?]} [] (cond-> 1 false missing-function))");
    assert!(
        report.diagnostics.iter().any(|d| d.code == "PNX2304"),
        "{report:#?}"
    );
}

#[test]
fn unknown_conditions_join_paths_and_guards_narrow_seed_and_step_arguments() {
    for body in [
        r#"(defn f {:t/sig '[boolean? :-> (s/or :n number? :s string?)]} [flag] (cond-> 1 flag str))"#,
        r#"(defn f {:t/sig '[(s/nilable string?) :-> (s/nilable string?)]} [name] (cond-> name (some? name) str/upper-case))"#,
        r#"(defn f {:t/sig '[string? :-> string?]} [text] (cond-> 0 (string? text) (str text)))"#,
        r#"(defn append {:t/sig '[string? number? :-> string?]} [text n] (str text n)) (defn f {:t/sig '[(s/nilable number?) :-> string?]} [n] (cond-> "count" (some? n) (append n)))"#,
        r#"(defn- string? [x] false) (defn f {:t/sig '[clojure.core/string? :-> number?]} [text] (cond-> 0 (string? text) (str text)))"#,
    ] {
        let report = check(body);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
    let report = check(
        r#"(defn append {:t/sig '[string? number? :-> string?]} [text n] (str text n)) (defn f {:t/sig '[(s/nilable number?) :-> string?]} [n] (cond-> "count" (some? n) (append n) true (append n)))"#,
    );
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 1);
}

#[test]
fn conditional_steps_share_the_truth_of_a_reused_local() {
    let report = check(
        r#"
(defn same {:t/sig '[boolean? :-> (s/or :off #{:cat} :on (s/tuple #{:cat} #{:tail}))]} [ready]
  (cond-> :cat ready vector ready (conj :tail)))
(defn implied {:t/sig '[boolean? t/any :-> t/any]} [initial ready]
  (cond-> :cat (or initial ready) vector false (conj :unused) ready (conj :tail)))
(defn from-end {:t/sig '[boolean? :-> (s/or :off #{:cat} :on (s/coll-of keyword? :kind seq?))]} [ready]
  (cond->> :cat ready vector ready (cons :tail)))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
    let report = check(
        r#"(defn uncertain {:t/sig '[t/any t/any :-> t/any]} [items ready]
             (cond-> :cat (or (seq items) ready) vector ready (conj :tail)))"#,
    );
    assert!(report.ok, "{report:#?}");
}

#[test]
fn conditional_steps_keep_errors_from_independent_and_re_evaluated_tests() {
    for body in [
        r#"(defn separate {:t/sig '[boolean? boolean? :-> t/any]} [build? append?]
             (cond-> :cat build? vector append? (conj :tail)))"#,
        r#"(defn repeat {:t/sig '[t/any :-> t/any]} [items]
             (cond-> :cat (seq items) vector (seq items) (conj :tail)))"#,
    ] {
        let report = check(body);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|finding| finding.code == "PNX2322" && finding.message.contains("got :cat")),
            "{report:#?}"
        );
    }
}

#[test]
fn named_threading_rebinds_each_expression_and_keeps_outer_scope() {
    for body in [
        r#"(defn f {:t/sig '[:-> string?]} [] (as-> false value (str value) nil (str value)))"#,
        r#"(defn f {:t/sig '[:-> keyword?]} [] (as-> {} value :name))"#,
        r#"(defn f {:t/sig '[:-> number?]} [] (as-> 1 value))"#,
        r#"(defn f {:t/sig '[:-> number?]} [] (let [value 42 answer (as-> "seed" value (str/upper-case value))] (+ value (count answer))))"#,
        r#"(defn f {:t/sig '[:-> string?]} [] (-> "Ada" (as-> value (str "Hi " value))))"#,
        r#"(defn f {:t/sig '[:-> string?]} [] (as-> {:name "Ada"} {:keys [name]} name))"#,
        r#"(defn cond-> {:t/sig '[number? number? :-> number?]} [a b] (+ a b)) (defn f {:t/sig '[:-> number?]} [] (cond-> 1 2))"#,
        r#"(defn as-> {:t/sig '[number? number? :-> number?]} [a b] (+ a b)) (defn f {:t/sig '[:-> number?]} [] (as-> 1 2))"#,
    ] {
        let report = check(body);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
    let report =
        check(r#"(defn f {:t/sig '[:-> number?]} [] (as-> (inc "bad") value (+ value value)))"#);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
}

#[test]
fn errors_preserve_original_positions_and_named_binding_fixes_recheck() {
    let source = include_str!("../examples/conditional_bad.clj");
    let report = Session::default().check("bad.clj", source);
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 3);
    assert_eq!(
        report.diagnostics[0].actual.as_deref(),
        Some("Number | String")
    );
    assert!(
        report.diagnostics[0]
            .notes
            .iter()
            .any(|n| n.contains("both paths"))
    );
    let second = &report.diagnostics[1];
    assert_eq!(
        &source[second.span.start.offset..second.span.end.offset],
        "value"
    );
    assert!(second.notes.iter().any(|n| n.contains("as->")));
    let suggestion = &second.suggestions[0];
    let mut fixed = source.to_owned();
    fixed.replace_range(
        suggestion.span.start.offset..suggestion.span.end.offset,
        &suggestion.replacement,
    );
    assert_eq!(
        Session::default()
            .check("bad.clj", &fixed)
            .diagnostics
            .len(),
        2
    );
    for body in [
        "(defn f {:t/sig '[:-> number?]} [] (cond-> 1 true))",
        "(defn f {:t/sig '[:-> number?]} [] (as-> 1))",
        "(defn f {:t/sig '[:-> number?]} [] (as-> 1 user/value value))",
        "(defn f {:t/sig '[:-> number?]} [] (as-> 1 & &))",
    ] {
        assert!(!check(body).ok, "{body}");
    }
}

#[test]
fn named_threading_destructures_each_intermediate_value() {
    for (input, expected) in [("{:flag false}", "#{false}"), ("{:flag nil}", "nil?")] {
        let report = check(&format!(
            "(defn f {{:t/sig '[:-> {expected}]}} []
               (as-> {input} {{:keys [flag] :or {{flag :missing}}}} {{:flag flag}} flag))"
        ));
        assert!(report.ok && report.complete, "{report:#?}");
    }
    for (expression, expected) in [
        (
            "(as-> [false :ok] [flag word] [word flag] word)",
            "#{false}",
        ),
        ("(as-> [:ok :other] [word & rest] word)", "#{:ok}"),
        ("(first (as-> [:ok :other 3] [word other]))", "#{:ok}"),
        ("(as-> {} {:keys [flag] :or {flag :ok}} flag)", "#{:ok}"),
    ] {
        let report = check(&format!(
            "(defn f {{:t/sig '[:-> {expected}]}} [] {expression})"
        ));
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn named_threading_evaluates_a_map_default_before_its_input() {
    let report = check(
        r#"(defn f {:t/sig '[:-> #{:default}]} []
  (try
    (as-> (throw (ex-info "input" {:tag :input}))
          {:keys [flag] :or {flag (throw (ex-info "default" {:tag :default}))}}
      flag)
    (catch clojure.lang.ExceptionInfo ex (:tag (ex-data ex)))))"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn named_threading_reports_the_failing_step_or_unproved_pattern() {
    let source = r#"(ns demo)
(defn f {:t/sig '[:-> string?]} [] (as-> ["ok" false] [text flag] [7 flag] (subs text 0)))"#;
    let mut session = Session::default();
    let report = session.check("demo.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.expected.as_deref(), Some("String"));
    let span = finding.span.start.offset..finding.span.end.offset;
    assert_eq!(&source[span.clone()], "text");
    assert!(finding.notes.iter().any(|n| n.contains("as->")));
    let binding = session.definition("demo.clj", span.start).unwrap();
    assert_eq!(binding.span.start.offset, source.find("[text").unwrap() + 1);

    let unknown = r#"(ns demo)
(defn f {:t/sig '[any? :-> string?]} [input] (as-> input [text] (str text)))"#;
    let report = session.check("demo.clj", unknown);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.complete);
    assert_eq!(finding.code, "PNX9001");
    assert_eq!(
        &unknown[finding.span.start.offset..finding.span.end.offset],
        "[text]"
    );
}

#[test]
fn conditional_chains_remain_iterative_and_do_not_duplicate_join_notes() {
    let report = check(&format!(
        "(defn f {{:t/sig '[boolean? :-> number?]}} [flag] (cond-> 1 {}))",
        "flag inc ".repeat(2000)
    ));
    assert!(report.ok && report.complete, "{report:#?}");
    let updates = (0..12)
        .map(|i| format!("flag (assoc :key{i} {i}) "))
        .collect::<String>();
    let report = check(&format!(
        "(defn f {{:t/sig '[boolean? :-> string?]}} [flag] (cond-> {{}} {updates}))"
    ));
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    let actual = report.diagnostics[0].actual.as_ref().unwrap();
    assert!(actual.contains(":key0?: Number"), "{actual}");
    assert!(
        !actual.contains(" | "),
        "Conditional map shapes multiplied: {actual}"
    );
    let report = check(
        "(defn f {:t/sig '[(s/keys) boolean? :-> string?]} [p flag] (:name (cond-> p flag (assoc :name \"Ada\"))))",
    );
    assert!(
        !report.ok && !report.complete,
        "Unknown open-map values were invented: {report:#?}"
    );
    assert!(report.diagnostics.iter().any(|d| d.code == "PNX9003"));
    let with_notes = format!(
        "(s/def ::name string?) (s/def ::patient (s/keys :opt-un [::name])) (defn f {{:t/sig '[::patient boolean? :-> string?]}} [p flag] (cond-> (:name p) {}))",
        "flag identity ".repeat(12)
    );
    let report = check(&with_notes);
    assert_eq!(report.diagnostics.len(), 1, "{report:#?}");
    assert!(
        report.diagnostics[0].notes.len() <= 3,
        "Join duplicated causal notes: {report:#?}"
    );
    let source = format!(
        "(defn f {{:t/sig '[:-> number?]}} [] {}1{})",
        "(cond-> ".repeat(40),
        ")".repeat(40)
    );
    let report = check(&source);
    assert!(!report.ok && !report.complete, "{report:#?}");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("nesting limit"))
    );
}

#[test]
fn private_helpers_in_named_threading_infer_and_invalidate_callers() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn f {:t/sig '[(s/nilable string?) :-> string?]} [name] (as-> name value (normalize value)))
(defn- normalize [name] (or name "X"))"#;
    let mut session = Session::default();
    assert!(session.check("cache.clj", source).ok);
    assert_eq!(session.check("cache.clj", source).stats.reused_functions, 1);
    let report = session.check("cache.clj", &source.replace("\"X\"", "nil"));
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.stats.checked_functions, 1);
    assert_eq!(
        report.diagnostics[0].actual.as_deref(),
        Some("Nil | String")
    );
}

#[test]
fn long_unannotated_conditional_append_chain_checks_late_arguments() {
    let steps = (0..28)
        .map(|id| format!("flag (conj {{:command {{:id {id}}}}})\n"))
        .collect::<String>();
    let source = format!(
        "(ns demo)
(defn f [flag input]
  (let [source input]
    (cond-> []
      flag (into source)
      {steps}
      flag (into [])
      flag (conj (subs 42 0)))))"
    );
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("conditional.clj", &source);
    assert_eq!(report.stats.checked_functions, 1, "{report:#?}");
    assert!(!report.complete, "{report:#?}");
    let [coverage, error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(coverage.code, "PNX9002");
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.expected.as_deref(), Some("String"));
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "42"
    );
    assert!(error.notes.iter().any(|note| note.contains("cond->")));
}

#[test]
fn conditional_append_keeps_positions_for_postconditions_and_shadowed_steps() {
    let steps = (0..8)
        .map(|id| format!("flag (clojure.core/conj :k{id}) "))
        .collect::<String>();
    for (body, position_read) in [
        (
            format!("(defn f [flag] {{:post [(subs (nth % 0) 0)]}} (cond-> [42] {steps}))"),
            "(nth % 0)",
        ),
        (
            format!(
                "(defn- conj [target ignored] (subs (nth target 0) 0))
(defn f [flag] (let [] (cond-> [42] {steps} true (conj :k))))"
            ),
            "(nth target 0)",
        ),
    ] {
        let source = format!("(ns demo)\n{body}");
        let report = Session::default()
            .with_unannotated_bodies(true)
            .check("conditional.clj", &source);
        let [coverage, error] = report.diagnostics.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!(coverage.code, "PNX9002");
        assert_eq!(error.code, "PNX2322");
        assert_eq!(error.expected.as_deref(), Some("String"));
        assert_eq!(
            &source[error.span.start.offset..error.span.end.offset],
            position_read
        );
    }
}
