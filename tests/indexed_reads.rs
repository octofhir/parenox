use parenox::{Report, Session, Source};

fn check(expression: &str, result: &str) -> Report {
    Session::default().check(
        "indexed.clj",
        &format!("(defn f {{:t/sig '[:-> {result}]}} [] {expression})"),
    )
}

#[test]
fn checks_saved_indices_and_diagnoses_out_of_bounds_at_the_index() {
    let mut session = Session::default();
    let report = session.check("indices.clj", include_str!("../examples/indices.clj"));
    assert!(report.ok && report.complete, "{report:#?}");

    let source = include_str!("../examples/indices_bad.clj");
    let report = session.check("indices_bad.clj", source);
    assert!(!report.ok && report.complete, "{report:#?}");
    let [bounds, nil] = &report.diagnostics[..] else {
        panic!("{report:#?}");
    };
    assert_eq!(bounds.code, "PNX2801");
    assert_eq!(
        &source[bounds.span.start.offset..bounds.span.end.offset],
        "2"
    );
    assert!(bounds.message.contains("length 2"), "{bounds:#?}");
    assert_eq!(nil.actual.as_deref(), Some("Nil"));
}

#[test]
fn checks_bounds_from_resolved_operations_in_unannotated_bodies() {
    let source = r#"(ns demo (:refer-clojure :rename {nth at subvec slice}))
(defn index [] (at [1] 2))
(defn index-with-text [] (let [_ "length"] (at [1] 2)))
(defn range [] (slice [1] 2))
(defn range-with-text [] (let [_ "subs"] (slice [1] 2)))
(defn shadowed [] (let [at (fn [values index] index)] (at [1] 2)))"#;
    let findings = |report: &Report, source: &str| {
        report
            .diagnostics
            .iter()
            .filter(|d| d.severity == "error")
            .map(|d| {
                assert_eq!(d.code, "PNX2801", "{report:#?}");
                assert_eq!(&source[d.span.start.offset..d.span.end.offset], "2");
                d.span.start.line()
            })
            .collect::<Vec<_>>()
    };
    let mut session = Session::default();
    let original = session.check("indexed.clj", source);
    assert!(!original.complete);
    assert_eq!(findings(&original, source), [2, 3, 4, 5], "{original:#?}");

    let edited = source.replacen("(at [1] 2)", "(at [1] 0)", 1);
    let warm = session.check("indexed.clj", &edited);
    let cold = Session::default().check("indexed.clj", &edited);
    let normalize = |report: &Report| serde_json::to_value(&report.diagnostics).unwrap();
    assert_eq!(findings(&warm, &edited), [3, 4, 5], "{warm:#?}");
    assert_eq!(normalize(&warm), normalize(&cold));
    assert_eq!(
        normalize(&session.check("indexed.clj", source)),
        normalize(&original),
    );
}

#[test]
fn read_fallbacks_distinguish_missing_from_present_nil() {
    for (expression, result) in [
        ("(nth nil 8)", "nil?"),
        ("(nth [:zero :one] 1N)", "#{:one}"),
        ("(nth [:zero :one] 0x1)", "#{:one}"),
        ("(nth [:zero :one] 2N :missing)", "#{:missing}"),
        (r#"(nth [:sku] -1 "missing")"#, "string?"),
        (r#"(get [:sku nil] 1 "missing")"#, "nil?"),
        (r#"(get [:sku] 1 "missing")"#, "string?"),
        ("(get [:sku] 010 :missing)", "#{:missing}"),
        (r#"(get-in [{:sku "A"}] [0 :sku])"#, "string?"),
        (r#"(get-in [{:sku "A"}] [9 :sku] :missing)"#, "keyword?"),
        ("(get-in [:sku] [2147483648] :missing)", "#{:missing}"),
        (r#"(nth "😀" 1 :missing)"#, "char?"),
        (r#"(get "😀A" 2 :missing)"#, r"#{\A}"),
        (r#"(nth "éΩ" 1)"#, r"#{\Ω}"),
        (r#"(.charAt "😀A" 2)"#, r"#{\A}"),
        (r#"(nth "😀" 2 :missing)"#, "#{:missing}"),
        (r#"(let [[_ character] "ab"] character)"#, "char?"),
        ("(contains? [:sku nil] 1)", "#{true}"),
        ("(contains? [:sku] -1)", "#{false}"),
        ("(req! [:sku nil] 1)", "nil?"),
        ("(key (nth (mapv identity {:sku 1}) 0))", "keyword?"),
    ] {
        let report = check(expression, result);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn nth_preserves_proved_vector_elements_and_fallbacks() {
    for expression in [
        r#"(mapv first (nth [[["x"] ["y"]]] 0x0))"#,
        r#"(mapv first (nth [] 1N [["x"] ["y"]]))"#,
        r#"(mapv first (nth nil 1 [["x"] ["y"]]))"#,
    ] {
        let report = check(expression, r#"(clojure.spec.alpha/tuple #{"x"} #{"y"})"#);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn integer_range_contracts_select_only_possible_vector_positions() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(s/def ::index (s/int-in 0 2))
(defn select {:t/sig '[::index :-> #{:first :second}]} [i]
  (nth [:first :second "outside the domain"] i))
(defn with-fallback {:t/sig '[(s/int-in 1 1000000000) :-> #{:second :missing}]} [i]
  (nth [:first :second] i :missing))
(defn wrapped {:t/sig '[(s/int-in 2147483646 2147483648) :-> #{:missing}]} [i]
  (nth [:first] i :missing))
(defn overlap {:t/sig '[(s/and (s/int-in 0 5) (s/int-in 1 3)) :-> #{:second :third}]} [i]
  (nth [:first :second :third] i))
(defn generic {:t/sig '(t/all [(i :< (s/int-in 0 2))] [i :-> #{:first :second}])} [i]
  (nth [:first :second] i))
(defn bounded-vector
  {:t/sig '[(s/coll-of string? :kind vector? :min-count 2) (s/int-in 0 0x2) :-> string?]}
  [items i] (nth items i :unused))"#;
    let mut session = Session::default();
    let report = session.check("indices.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let edited = source.replace("(s/int-in 0 2)", "(s/int-in 0 0x3)");
    let report = session.check("indices.clj", &edited);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert!(
        finding
            .actual
            .as_deref()
            .is_some_and(|actual| actual.contains("String"))
    );
    assert!(session.check("indices.clj", source).ok);
}

#[test]
fn integer_range_errors_keep_the_index_span_and_the_exclusive_endpoint() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn outside {:t/sig '[(s/int-in 2 5) :-> #{:bounds}]} [i]
  (try (nth [:first :second] i)
       (catch IndexOutOfBoundsException _ :bounds)
       (catch ArithmeticException _ :wrong)))
(defn select {:t/sig '[(s/int-in 0 2) :-> #{:first :second}]} [i]
  (nth [:first :second] i))
(defn wrong-call {:t/sig '[:-> any?]} [] (select 2))"#;
    let report = Session::default().check("indices.clj", source);
    let [bounds, call] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(bounds.code, "PNX2801");
    assert!(bounds.message.contains("2..=4"));
    assert!(bounds.message.contains("length 2"));
    assert_eq!(
        &source[bounds.span.start.offset..bounds.span.end.offset],
        "i"
    );
    assert_eq!(call.code, "PNX2322");
    assert_eq!(&source[call.span.start.offset..call.span.end.offset], "2");
}

#[test]
fn computed_spec_bounds_leave_a_gap_at_the_unresolved_bound() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(def limit 2)
(s/def ::index (s/int-in 0 limit))"#;
    let report = Session::default().check("indices.clj", source);
    let [gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.complete);
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "limit");
}

#[test]
fn associative_vector_reads_preserve_runtime_index_class_and_bounds() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn optional {:t/sig '[(s/int-in 0 2) :-> #{:first :second :missing}]} [i]
  (get [:first :second "unused"] i :missing))
(defn absent {:t/sig '[(s/int-in 2 5) :-> #{false}]} [i]
  (contains? [:first :second] i))
(defn found {:t/sig '[(s/int-in 0 2) :-> #{:first :second :missing}]} [i]
  (let [items [:first :second]]
    (if (contains? items i) (val (find items i)) :missing)))
(defn path {:t/sig '[(s/int-in 0 2) :-> #{:first :second :missing}]} [i]
  (get-in [{:tag :first} {:tag :second}] [i :tag] :missing))"#;
    let report = Session::default().check("indices.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn assumes-present {:t/sig '[(s/int-in 0 2) :-> string?]} [i]
  (get ["first" "second"] i))
(defn assumes-entry {:t/sig '[(s/int-in 0 2) :-> string?]} [i]
  (val (find ["first" "second"] i)))"#;
    let report = Session::default().check("indices.clj", source);
    let [get, find] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(get.code, "PNX2322");
    assert_eq!(get.actual.as_deref(), Some("Nil | String"));
    assert_eq!(find.code, "PNX2322");
    assert_eq!(find.expected.as_deref(), Some("MapEntry"));
    let span = find.span;
    assert_eq!(
        &source[span.start.offset..span.end.offset],
        r#"(find ["first" "second"] i)"#
    );
}

#[test]
fn named_integer_ranges_refine_runtime_checks_and_recheck_imported_specs() {
    let provider = Source {
        path: "limits.clj",
        source: "(ns limits (:require [clojure.spec.alpha :as s])) (s/def ::index (s/int-in 0 2))",
    };
    let caller = Source {
        path: "client.clj",
        source: r#"(ns client (:require [limits :as bounds] [clojure.spec.alpha :as s]))
(defn read-at {:t/sig '[any? :-> #{:first :second :missing}]} [i]
  (if (s/valid? ::bounds/index i) (nth [:first :second] i) :missing))"#,
    };
    let mut session = Session::default();
    let original = session.check_project(&[caller, provider], None);
    assert!(original.ok && original.complete, "{original:#?}");
    let changed = Source {
        source: "(ns limits (:require [clojure.spec.alpha :as s])) (s/def ::index (s/int-in 2 4))",
        ..provider
    };
    let warm = session.check_project(&[caller, changed], None);
    assert_eq!(warm.stats.parsed_files, 1);
    let [diagnostic] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert_eq!(diagnostic.code, "PNX2801");
    assert_eq!(
        &caller.source[diagnostic.span.start.offset..diagnostic.span.end.offset],
        "i"
    );
    assert!(session.check_project(&[caller, provider], None).ok);

    let report = session.check(
        "conform.clj",
        r#"(ns conform-check (:require [clojure.spec.alpha :as s]))
(s/def ::index (s/int-in 0 2))
(defn accepted {:t/sig '[:-> (s/int-in 0 2)]} [] (s/conform ::index 1))
(defn exclusive {:t/sig '[:-> #{false}]} [] (s/valid? ::index 2))
(defn bigint {:t/sig '[:-> #{:clojure.spec.alpha/invalid}]} [] (s/conform ::index 1N))"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn bounded_vector_calls_separate_index_class_and_bounds_failures() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn select {:t/sig '[(s/int-in 0 2) :-> #{:first :second :wrong-class}]} [i]
  (try ([:first :second] i)
       (catch IllegalArgumentException _ :wrong-class)
       (catch IndexOutOfBoundsException _ :unexpected)))
(defn outside {:t/sig '[(s/int-in 2 4) :-> #{:bounds :wrong-class}]} [i]
  (try ([:first :second] i)
       (catch IndexOutOfBoundsException _ :bounds)
       (catch IllegalArgumentException _ :wrong-class)
       (catch ArithmeticException _ :unexpected)))"#;
    let report = Session::default().check("indices.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(finding.code, "PNX2801");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "i"
    );
    assert_eq!(
        finding.help.as_deref(),
        Some("Use an in-range integer index.")
    );
}

#[test]
fn direct_integer_range_guards_use_literal_and_local_bounds() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn read-at {:t/sig '[any? :-> #{:first :second :missing}]} [i]
  (let [items [:first :second] end (count items)]
    (if (s/int-in-range? 0 end i) (nth items i) :missing)))
(defn direct-count {:t/sig '[any? :-> #{:first :second :missing}]} [i]
  (let [items [:first :second]]
    (if (s/int-in-range? 0 (count items) i) (nth items i) :missing)))
(defn present {:t/sig '[:-> #{true}]} [] (s/int-in-range? 0 2 1))
(defn endpoint {:t/sig '[:-> #{false}]} [] (s/int-in-range? 0 2 2))
(defn non-int {:t/sig '[:-> #{false}]} [] (s/int-in-range? :lower :upper 1N))"#;
    let report = Session::default().check("indices.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defn impossible-access {:t/sig '[any? :-> #{:missing}]} [i]
  (if (s/int-in-range? 2 4 i) (nth [:first :second] i) :missing))
(defn computed-bound {:t/sig '[int? int? :-> boolean?]} [end i]
  (s/int-in-range? 0 end i))"#;
    let report = Session::default().check("indices.clj", source);
    let [bounds, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(bounds.code, "PNX2801");
    assert_eq!(
        &source[bounds.span.start.offset..bounds.span.end.offset],
        "i"
    );
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "end");
}

#[test]
fn integer_literal_sets_use_jvm_set_equivalence_in_contracts_and_named_specs() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(s/def ::positions #{0 0x2N})
(defn accepts {:t/sig '[#{0 2 :automatic} :-> #{:chosen}]} [_] :chosen)
(defn exact {:t/sig '[:-> #{:chosen}]} [] (accepts 2N))
(defn fixed {:t/sig '[(s/and int? #{2}) :-> #{:chosen}]} [x] (accepts x))
(defn tagged {:t/sig '[:-> #{:chosen}]} [] (accepts :automatic))
(defn missing {:t/sig '[:-> keyword?]} [] (accepts 1))
(defn not-equivalent {:t/sig '[:-> keyword?]} [] (accepts 2.0))
(defn valid {:t/sig '[(s/and int? #{2}) :-> #{true}]} [x] (s/valid? ::positions x))
(defn invalid {:t/sig '[:-> #{false}]} [] (s/valid? ::positions 2M))
(defn exact-conform {:t/sig '[:-> #{2}]} [] (s/conform ::positions 2N))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    let [missing, non_integer] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    for (error, value) in [(missing, "1"), (non_integer, "2.0")] {
        assert_eq!(error.code, "PNX2322");
        assert_eq!(
            &source[error.span.start.offset..error.span.end.offset],
            value
        );
    }
}

#[test]
fn unsupported_numeric_set_members_remain_local_coverage_gaps() {
    let source = r#"(ns indexed)
(defn accept {:t/sig '[#{0 9223372036854775808N} :-> any?]} [_] :ok)"#;
    let report = Session::default().check("indexed.clj", source);
    let [gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.complete);
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &source[gap.span.start.offset..gap.span.end.offset],
        "9223372036854775808N"
    );
}

#[test]
fn vector_invocation_uses_checked_indices_and_preserves_stored_vectors() {
    for (expression, expected) in [
        ("(let [i 4294967296N] ([:hit] i))", "#{:hit}"),
        ("([:first :second] 0x1)", "#{:second}"),
        (
            r#"(let [indexed [[["x"] ["y"]]]] (mapv first (indexed 0)))"#,
            r#"(clojure.spec.alpha/tuple #{"x"} #{"y"})"#,
        ),
    ] {
        let report = check(expression, expected);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn subvec_keeps_nested_positions_and_distinguishes_an_empty_slice() {
    for (expression, expected) in [
        (
            r#"(mapv first (subvec [["drop"] ["x"] ["y"]] 1 3))"#,
            r#"(clojure.spec.alpha/tuple #{"x"} #{"y"})"#,
        ),
        ("(peek (subvec [:first :last] 1))", "#{:last}"),
        ("(empty? (subvec [:first] 1 1))", "#{true}"),
    ] {
        let report = check(expression, expected);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
}

#[test]
fn subvec_marks_the_rejected_bound_and_only_its_exception() {
    for (expression, bound) in [
        ("(subvec [:one] -1 0)", "-1"),
        ("(subvec [:one] 0 (inc 1))", "(inc 1)"),
        ("(subvec [:one] 1 0)", "0"),
    ] {
        let source = format!(
            "(defn f {{:t/sig '[:-> #{{:bounds}}]}} []
          (try {expression}
            (catch IllegalArgumentException _ :wrong)
            (catch IndexOutOfBoundsException _ :bounds)))"
        );
        let report = Session::default().check("slice.clj", &source);
        assert!(report.complete, "{report:#?}");
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!(finding.code, "PNX2801");
        assert_eq!(
            finding.contract.as_ref().unwrap().name,
            "clojure.core/subvec"
        );
        assert_eq!(
            &source[finding.span.start.offset..finding.span.end.offset],
            bound
        );
    }
}

#[test]
fn keeps_unmodeled_numeric_indices_and_writes_explicit() {
    for (expression, code) in [
        ("(nth [:sku] 0.5)", "PNX9001"),
        ("(get [:sku] 9223372036854775808N)", "PNX9001"),
        (r#"(get "abc" 0.5)"#, "PNX9001"),
        ("(nth [:sku] :not-an-index)", "PNX2322"),
        ("(nth #{} 0)", "PNX2322"),
        ("(req! [:sku] 1)", "PNX2741"),
        ("(assoc-in [:sku] [0] :new)", "PNX9001"),
    ] {
        let report = check(expression, "keyword?");
        assert_eq!(report.diagnostics.len(), 1, "{expression}: {report:#?}");
        assert_eq!(
            report.diagnostics[0].code, code,
            "{expression}: {report:#?}"
        );
    }
}

#[test]
fn vector_and_string_reads_distinguish_the_accepted_jvm_index_classes() {
    let (source, _) = include_str!("fixtures/index-key-classes.clj")
        .split_once(";; JVM-only assertions.")
        .unwrap();
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let overclaim = source.replace("#{:found :missing}", "#{:found}");
    let report = Session::default().check("indexed.clj", &overclaim);
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 6, "{report:#?}");
    assert!(report.diagnostics.iter().all(|finding| {
        finding.code == "PNX2322" && finding.actual.as_deref().unwrap().contains(":missing")
    }));
}
#[test]
fn count_guards_tighten_existing_collection_bounds_on_both_paths() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(s/def ::items (s/coll-of string? :kind vector? :max-count 3))
(defn second-or-empty {:t/sig '[::items :-> string?]} [items]
  (if (>= (count items) 2) (get items 1) ""))
(defn missing {:t/sig '[::items :-> string?]} [items]
  (if (not= 1 (count items)) "" (nth items 1)))
(defn empty-text {:t/sig '[string? :-> #{""}]} [text]
  (if (= (count text) 0) text ""))"#;
    let report = Session::default().check("indexed.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2801");
    assert_eq!(finding.span.start.line(), 6);
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "1"
    );
}

#[test]
fn a_runtime_count_guard_correlates_nth_with_the_same_vector_and_index() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn select {:t/sig '[boolean? any? :-> #{:first :second :missing}]} [long? i]
  (let [xs (if long? [:first :second] [])
        v xs
        j i]
    (if (s/int-in-range? 0 (count xs) i)
      (nth v j :invalid)
      :missing)))
(defn exception {:t/sig '[boolean? any? :-> #{:first :second :missing}]} [long? i]
  (let [xs (if long? [:first :second] [])]
    (if (s/int-in-range? 0 (count xs) i)
      (try (nth xs i) (catch IndexOutOfBoundsException e :invalid))
      :missing)))
(defn first-valid {:t/sig '[boolean? :-> #{true}]} [long?]
  (let [xs (if long? [:first :second] [:first])]
    (s/int-in-range? 0 (count xs) 0)))
(defn third-invalid {:t/sig '[boolean? :-> #{false}]} [long?]
  (let [xs (if long? [:first :second] [:first])]
    (s/int-in-range? 0 (count xs) 2)))
(defn edges {:t/sig '[boolean? boolean? :-> #{:first :third :missing}]} [long? first?]
  (let [xs (if long? [:first :second :third] [:first])
        i (if first? 0 2)]
    (if (s/int-in-range? 0 (count xs) i) (nth xs i :invalid) :missing)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_runtime_count_guard_preserves_errors_and_respects_shadowing() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn wrong-element {:t/sig '[boolean? any? :-> any?]} [long? i]
  (let [xs (if long? [:first :second] [])]
    (when (s/int-in-range? 0 (count xs) i) (inc (nth xs i)))))
(defn shadowed-vector {:t/sig '[boolean? any? :-> any?]} [long? i]
  (let [xs (if long? [:first :second] [])]
    (when (s/int-in-range? 0 (count xs) i)
      (let [xs []] (nth xs i)))))
(defn shadowed-index {:t/sig '[boolean? any? :-> any?]} [long? i]
  (let [xs (if long? [:first :second] [:first])]
    (when (s/int-in-range? 0 (count xs) i)
      (let [i 9] (nth xs i)))))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(!report.ok && report.complete, "{report:#?}");
    for (line, code, form) in [
        (4, "PNX2322", "(nth xs i)"),
        (8, "PNX2801", "i"),
        (12, "PNX2801", "i"),
    ] {
        assert!(
            report.diagnostics.iter().any(|error| {
                error.span.start.line() == line
                    && error.code == code
                    && &source[error.span.start.offset..error.span.end.offset] == form
            }),
            "{report:#?}"
        );
    }
    assert!(
        report
            .diagnostics
            .iter()
            .all(|error| error.severity == "error")
    );
}

#[test]
fn a_runtime_count_guard_requires_standard_count_and_ordinary_vector_identity() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn custom-vector {:t/sig '[(s/coll-of keyword? :kind vector?) any? :-> any?]} [xs i]
  (when (s/int-in-range? 0 (count xs) i) :somewhere))
(defn shadowed-count {:t/sig '[boolean? (s/int-in 9 10) :-> any?]} [long? i]
  (let [xs (if long? [:first :second] [])
        count (constantly 42)]
    (when (s/int-in-range? 0 (count xs) i)
      (nth xs i))))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(!report.ok && !report.complete, "{report:#?}");
    assert!(
        report.diagnostics.iter().any(|gap| {
            gap.code == "PNX9001"
                && gap.span.start.line() == 3
                && &source[gap.span.start.offset..gap.span.end.offset] == "(count xs)"
        }),
        "{report:#?}"
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|error| { error.code == "PNX2801" && error.span.start.line() == 8 }),
        "{report:#?}"
    );
}

#[test]
fn a_saved_range_guard_requires_a_true_boolean_result() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn select {:t/sig '[boolean? any? :-> #{:first :second :missing}]} [long? i]
  (let [xs (if long? [:first :second] [])
        in-range? (s/int-in-range? 0 (count xs) i)
        valid? in-range?]
    (if (true? valid?) (nth xs i :invalid) :missing)))
(defn inverted {:t/sig '[boolean? any? :-> #{:first :second :missing}]} [long? i]
  (let [xs (if long? [:first :second] [])
        valid? (s/int-in-range? 0 (count xs) i)]
    (if (false? valid?) :missing (nth xs i :invalid))))
(defn non-nil {:t/sig '[boolean? (s/int-in 0 2) :-> #{:first :second}]} [long? i]
  (let [xs (if long? [:first :second] [])
        valid? (s/int-in-range? 0 (count xs) i)]
    (when (some? valid?) (nth xs i :missing))))"#;
    let report = Session::default().check("indexed.clj", source);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete && !report.ok);
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.span.start.line(), 12);
    assert!(error.actual.as_deref().unwrap().contains(":missing"));
}

#[test]
fn count_guards_prove_associative_vector_lookup_and_preserve_present_nil() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn results {:t/sig '[boolean? boolean? :-> (s/tuple (s/nilable #{:second})
                                                  #{true} (s/nilable #{:second}))]} [wide? first?]
  (let [xs (if wide? [nil :second] [])
        i (if first? 0 1)
        ready? (s/int-in-range? 0 (count xs) i)]
    (if ready?
      [(get xs i :unreachable) (contains? xs i) (val (find xs i))]
      [nil true nil])))
(defn key-at {:t/sig '[boolean? :-> #{0 :outside}]} [wide?]
  (let [xs (if wide? [nil] []) i 0]
    (if (s/int-in-range? 0 (count xs) i) (key (find xs i)) :outside)))
(defn required {:t/sig '[boolean? boolean? :-> (s/nilable #{:second})]} [wide? first?]
  (let [xs (if wide? [nil :second] []) i (if first? 0 1)]
    (when (s/int-in-range? 0 (count xs) i)
      (try (req! xs i) (catch IllegalArgumentException _ :unreachable)))))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_count_guard_does_not_make_byte_and_short_valid_associative_indices() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn lookup {:t/sig '[boolean? (s/int-in 0 1) :-> #{:entry :outside}]} [wide? i]
  (let [xs (if wide? [:entry] [])]
    (if (s/int-in-range? 0 (count xs) i) (get xs i :missing) :outside)))
(defn membership {:t/sig '[boolean? (s/int-in 0 1) :-> #{true}]} [wide? i]
  (let [xs (if wide? [:entry] [])]
    (if (s/int-in-range? 0 (count xs) i) (contains? xs i) true)))
(defn entry {:t/sig '[boolean? (s/int-in 0 1) :-> #{:entry :outside}]} [wide? i]
  (let [xs (if wide? [:entry] [])]
    (if (s/int-in-range? 0 (count xs) i)
      (if (contains? xs i) (val (find xs i)) :outside)
      :outside)))
(defn required {:t/sig '[boolean? (s/int-in 0 1) :-> #{:entry :outside :missing}]} [wide? i]
  (let [xs (if wide? [:entry] [])]
    (if (s/int-in-range? 0 (count xs) i)
      (try (req! xs i) (catch IllegalArgumentException _ :missing))
      :outside)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    let [lookup, membership] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(lookup.code, "PNX2322");
    assert!(lookup.actual.as_deref().unwrap().contains(":missing"));
    assert_eq!(membership.code, "PNX2322");
    assert_eq!(membership.actual.as_deref(), Some("Boolean"));
}

#[test]
fn a_count_guard_carries_a_vector_read_into_both_get_in_arities() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn label {:t/sig '[boolean? boolean? :-> (s/tuple #{:first :second :outside}
                                                 #{:first :second :outside})]} [wide? first?]
  (let [xs (if wide? [{:label :first} {:label :second}] [])
        i (if first? 0 1)]
    (if (s/int-in-range? 0 (count xs) i)
      [(get-in xs [i :label]) (get-in xs [i :label] :unreachable)]
      [:outside :outside])))
(defn nil-element {:t/sig '[boolean? boolean? :-> (s/nilable #{:outside})]} [wide? first?]
  (let [xs (if wide? [nil nil] []) i (if first? 0 1)]
    (if (s/int-in-range? 0 (count xs) i) (get-in xs [i] :unreachable) :outside)))
(defn nil-intermediate {:t/sig '[boolean? boolean? :-> #{:missing :outside}]} [wide? first?]
  (let [xs (if wide? [nil nil] []) i (if first? 0 1)]
    (if (s/int-in-range? 0 (count xs) i) (get-in xs [i :label] :missing) :outside)))
(defn with-byte-or-short {:t/sig '[boolean? (s/int-in 0 1) :-> (s/nilable #{:missing :outside})]} [wide? i]
  (let [xs (if wide? [nil] [])]
    (if (s/int-in-range? 0 (count xs) i) (get-in xs [i] :missing) :outside)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn guarded_vector_paths_report_wrong_elements_and_keep_unrelated_paths_optional() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn wrong {:t/sig '[boolean? boolean? :-> any?]} [wide? first?]
  (let [xs (if wide? [{:label :first} {:label :second}] []) i (if first? 0 1)]
    (when (s/int-in-range? 0 (count xs) i)
      (inc (get-in xs [i :label] :unreachable)))))
(defn unrelated {:t/sig '[boolean? boolean? :-> #{:missing :outside}]} [wide? first?]
  (let [xs (if wide? [{:label :first} {:label :second}] []) i (if first? 0 1)]
    (if (s/int-in-range? 0 (count xs) i)
      (let [xs []] (get-in xs [i :label] :missing))
      :outside)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some(":first | :second"));
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "(get-in xs [i :label] :unreachable)"
    );
}

#[test]
fn a_count_guard_proves_vector_invocation_bounds_and_keeps_class_exceptions() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn invoke {:t/sig '[boolean? boolean? :-> #{:first :second :outside}]} [wide? first?]
  (let [xs (if wide? [:first :second] []) i (if first? 0 1)
        at xs index i]
    (if (s/int-in-range? 0 (count xs) i)
      (try (at index)
        (catch IndexOutOfBoundsException _ :unreachable)
        (catch IllegalArgumentException _ :unreachable))
      :outside)))
(defn fixed {:t/sig '[boolean? (s/int-in 0 1) :-> #{:first :outside :wrong-class}]} [wide? i]
  (let [xs (if wide? [:first] [])]
    (if (s/int-in-range? 0 (count xs) i)
      (try (xs i)
        (catch IndexOutOfBoundsException _ :unreachable)
        (catch IllegalArgumentException _ :wrong-class))
      :outside)))
(defn unrelated {:t/sig '[boolean? :-> any?]} [wide?]
  (let [xs (if wide? [:first] []) i 0]
    (when (s/int-in-range? 0 (count xs) i)
      (let [xs []] (xs i)))))
(defn present {:t/sig '[boolean? (s/int-in 0 1) :-> #{:first :outside}]} [wide? i]
  (let [xs (if wide? [:first] [])]
    (if (and (s/int-in-range? 0 (count xs) i) (contains? xs i))
      (try (xs i) (catch IllegalArgumentException _ :unreachable))
      :outside)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2801");
    assert_eq!(&source[error.span.start.offset..error.span.end.offset], "i");
}

#[test]
fn vector_membership_proves_nth_when_the_original_index_fits_i32() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn direct {:t/sig '[boolean? (s/int-in -2 3) :-> #{:first :second :outside}]} [wide? i]
  (let [xs (if wide? [:first :second] [:first])]
    (if (contains? xs i)
      (try (nth xs i) (catch IndexOutOfBoundsException _ :unreachable))
      :outside)))
(defn saved {:t/sig '[boolean? (s/int-in -2 3) :-> #{:first :second :outside}]} [wide? i]
  (let [xs (if wide? [:first :second] []) present? (contains? xs i)
        v xs j i]
    (if (true? present?) (nth v j :unreachable) :outside)))
(defn found {:t/sig '[boolean? (s/int-in -2 3) :-> #{:first :second :outside}]} [wide? i]
  (let [xs (if wide? [:first :second] []) entry (find xs i)]
    (if (some? entry) (nth xs i :unreachable) :outside)))
(defn absent {:t/sig '[boolean? (s/int-in -2 3) :-> #{:miss :outside}]} [wide? i]
  (let [xs (if wide? [:first :second] []) entry (find xs i)
        v xs j i]
    (if (nil? entry) (get-in v [j] :miss) :outside)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn vector_membership_requires_the_same_bindings_and_a_positive_guard() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn non-nil-flag {:t/sig '[boolean? (s/int-in -2 3) :-> #{:first :second}]} [wide? i]
  (let [xs (if wide? [:first :second] []) present? (contains? xs i)]
    (when (some? present?) (nth xs i :miss))))
(defn unrelated {:t/sig '[boolean? (s/int-in -2 3) :-> #{:first :second :outside}]} [wide? i]
  (let [xs (if wide? [:first :second] [:first])]
    (if (contains? xs i)
      (let [xs []] (nth xs i :miss))
      :outside)))
(defn shadowed {:t/sig '[boolean? (s/int-in -2 3) :-> #{:first :second :outside}]} [wide? i]
  (let [xs (if wide? [:first :second] []) contains? (constantly true)]
    (if (contains? xs i) (nth xs i :miss) :outside)))
(defn arbitrary-integer {:t/sig '[boolean? (s/and integer? #{0}) :-> #{:first :outside}]} [wide? i]
  (let [xs (if wide? [:first] [])]
    (if (contains? xs i) (get xs i :miss) :outside)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 4, "{report:#?}");
    for error in &report.diagnostics {
        assert_eq!(error.code, "PNX2322");
        assert!(error.actual.as_deref().unwrap().contains(":miss"));
    }
}

#[test]
fn guarded_associative_operations_keep_wrapped_positions_and_known_absence() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn lookup {:t/sig '[boolean? (s/and int? #{4294967296}) :-> #{:first :absent}]} [wide? i]
  (let [xs (if wide? [:first] []) member? (contains? xs i)]
    (if member?
      (try (xs i)
        (catch IndexOutOfBoundsException _ :unreachable)
        (catch IllegalArgumentException _ :unreachable))
      (or (find xs i) :absent))))
(defn repeat-entry {:t/sig '[boolean? (s/and int? #{4294967296}) :-> #{:first :absent}]} [wide? i]
  (let [xs (if wide? [:first] []) entry (find xs i)]
    (if entry (val (find xs i)) (or (find xs i) :absent))))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn nth_reports_proven_conversion_overflow_even_with_a_fallback() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn wrapped {:t/sig '[:-> #{:overflow :outside}]} []
  (let [xs [:first] i 4294967296]
    (if (contains? xs i)
      (try (nth xs i :unreachable)
        (catch ArithmeticException _ :overflow)
        (catch IllegalArgumentException _ :unreachable))
      :outside)))
(defn huge {:t/sig '[:-> #{:too-large}]} []
  (try (nth nil 9223372036854775808N :unreachable)
    (catch ArithmeticException _ :unreachable)
    (catch IllegalArgumentException _ :too-large)))
(defn mixed {:t/sig '[boolean? :-> #{:first :overflow}]} [wide?]
  (let [i (if wide? 4294967296 0)]
    (try (nth [:first] i :unreachable)
      (catch ArithmeticException _ :overflow))))
(defn both-widths {:t/sig '[boolean? :-> #{:overflow :too-large}]} [wide?]
  (let [i (if wide? 4294967296 9223372036854775808N)]
    (try (nth [:first] i :unreachable)
      (catch ArithmeticException _ :overflow)
      (catch IllegalArgumentException _ :too-large))))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 3, "{report:#?}");
    for (error, index) in report
        .diagnostics
        .iter()
        .zip(["i", "9223372036854775808N", "i"])
    {
        assert_eq!(error.code, "PNX2801");
        assert!(error.message.contains("outside the JVM int range"));
        assert_eq!(error.contract.as_ref().unwrap().name, "clojure.core/nth");
        assert_eq!(
            &source[error.span.start.offset..error.span.end.offset],
            index
        );
    }
}

#[test]
fn nth_preserves_uncertainty_when_conversion_might_overflow() {
    let source = r#"(ns indexed)
(defn uncertain {:t/sig '[int? :-> any?]} [i] (nth [:first] i :missing))"#;
    let report = Session::default().check("indexed.clj", source);
    let [gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.complete);
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "i");
}

#[test]
fn wide_boxed_integer_keys_preserve_ordinary_vector_elements_and_misses() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn lookup {:t/sig '[int? :-> #{nil false :missing}]} [i]
  (get [nil false] i :missing))
(defn nested {:t/sig '[int? :-> #{:first :second :missing}]} [i]
  (get-in [{:label :first} {:label :second}] [i :label] :missing))
(defn inline-path {:t/sig '[int? :-> (s/nilable #{:first :second})]} [i]
  (get-in [{:label :first} {:label :second}] [i :label]))
(defn empty-test {:t/sig '[int? :-> #{false}]} [i] (contains? [] i))
(defn empty-path {:t/sig '[int? :-> #{:missing}]} [i] (get-in [] [i []] :missing))
(defn found {:t/sig '[int? :-> #{nil false :missing}]} [i]
  (let [xs [nil false] present? (contains? xs i)]
    (if present? (val (find xs i)) :missing)))
(defn read-entry {:t/sig '[int? :-> #{:first :second :missing}]} [i]
  (let [xs [:first :second]]
    (if (find xs i) (get xs i :unreachable) :missing)))
(defn invoked {:t/sig '[int? :-> #{:first :second :missing}]} [i]
  (let [xs [:first :second]]
    (if (contains? xs i)
      (try (xs i) (catch Throwable _ :unreachable))
      :missing)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn wide_vector_lookup_distinguishes_proven_errors_from_unknown_index_conversion() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn wrong-result {:t/sig '[int? :-> keyword?]} [i] (get [:first] i 42))
(defn absent {:t/sig '[int? :-> any?]} [i] (req! [] i))
(defn raw-index {:t/sig '[int? :-> any?]} [i]
  (let [xs [:first]] (if (contains? xs i) (nth xs i) :missing)))
(defn unknown-number {:t/sig '[number? :-> any?]} [i] (get [:first] i))
(defn unknown-receiver {:t/sig '[(s/coll-of keyword? :kind vector?) int? :-> any?]} [xs i]
  (get xs i))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(!report.ok && !report.complete, "{report:#?}");
    let [wrong, absent, raw, number, receiver] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert!(wrong.actual.as_deref().unwrap().contains("Number"));
    assert_eq!(absent.code, "PNX2741");
    for gap in [raw, number, receiver] {
        assert_eq!(gap.code, "PNX9001");
        assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "i");
    }
}

#[test]
fn wide_vector_invocation_tracks_bounds_and_key_class_as_distinct_failures() {
    let source = r#"(ns indexed)
(defn invoke {:t/sig '[int? :-> #{:first :second :bounds :wrong-class}]} [i]
  (try ([:first :second] i)
    (catch IndexOutOfBoundsException _ :bounds)
    (catch IllegalArgumentException _ :wrong-class)
    (catch Throwable _ :unreachable)))
(defn empty-vector {:t/sig '[int? :-> #{:bounds :wrong-class}]} [i]
  (try ([] i)
    (catch IndexOutOfBoundsException _ :bounds)
    (catch IllegalArgumentException _ :wrong-class)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.complete && !report.ok, "{report:#?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2801");
    assert!(error.message.contains("empty vector"));
    assert_eq!(&source[error.span.start.offset..error.span.end.offset], "i");
}

#[test]
fn nullable_integer_indices_distinguish_an_absent_key_from_a_present_nil() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn lookup {:t/sig '[(s/nilable int?) :-> #{nil :missing}]} [i]
  (get [nil] i :missing))
(defn found {:t/sig '[(s/nilable int?) :-> #{nil :missing}]} [i]
  (let [xs [nil] present? (contains? xs i)]
    (if present? (val (find xs i)) :missing)))
(defn entry-key {:t/sig '[(s/nilable int?) :-> int?]} [i]
  (let [xs [:first] entry (find xs i)]
    (if entry (key entry) 0)))
(defn bounded {:t/sig '[(s/nilable (s/int-in -1 2)) :-> #{:first :missing}]} [i]
  (let [xs [:first]]
    (if (contains? xs i) (nth xs i :unreachable) :missing)))
(defn invoke {:t/sig '[(s/nilable (s/int-in 0 1)) :-> #{:first :wrong-class}]} [i]
  (try ([:first] i)
    (catch IllegalArgumentException _ :wrong-class)
    (catch Throwable _ :unreachable)))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn nullable_membership_keeps_nth_overflow_and_unknown_number_keys_distinct() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn wrapped {:t/sig '[(s/nilable (s/and int? #{4294967296})) :-> #{:overflow :missing}]} [i]
  (let [xs [:first]]
    (if (contains? xs i)
      (try (nth xs i (throw (ex-info "fallback" {})))
        (catch ArithmeticException _ :overflow)
        (catch ExceptionInfo _ :unreachable))
      :missing)))
(defn unknown {:t/sig '[(s/nilable number?) :-> any?]} [i] (get [:first] i))"#;
    let report = Session::default().check("indexed.clj", source);
    assert!(!report.ok && !report.complete, "{report:#?}");
    let [overflow, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(overflow.code, "PNX2801");
    assert_eq!(gap.code, "PNX9001");
    for finding in [overflow, gap] {
        assert_eq!(
            &source[finding.span.start.offset..finding.span.end.offset],
            "i"
        );
    }
}

#[test]
fn count_guards_use_a_minimum_without_an_explicit_maximum_for_counted_kinds() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn nonempty {:t/sig '[(s/coll-of number? :kind vector? :min-count 1) :-> #{:ready}]} [items]
  (if (= 0 (count items)) (inc "unreachable") :ready))
(defn enough {:t/sig '[(s/coll-of number? :kind set? :min-count 2) :-> #{true}]} [items]
  (if (< (count items) 2) (inc "unreachable") true))
(defn invalid {:t/sig '[(s/coll-of number? :kind vector? :min-count 1) :-> any?]} [items]
  (when (>= (count items) 1) (inc "reachable")))"#;
    let report = Session::default().check("min-count.clj", source);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "\"reachable\""
    );
    assert!(report.complete);
}

#[test]
fn count_guards_recheck_a_branch_when_an_imported_minimum_changes() {
    let thresholds = Source {
        path: "thresholds.clj",
        source: r#"(ns thresholds (:require [clojure.spec.alpha :as s]))
(s/def ::items (s/coll-of number? :kind vector? :min-count 1))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [thresholds :as t]))
(defn classify {:t/sig '[::t/items :-> any?]} [items]
  (if (= (count items) 0) (inc "reached when empty") :present))
(defn independent {:t/sig '[:-> #{false}]} [] false)"#,
    };
    let source = thresholds.source.replace(":min-count 1", ":min-count 0");
    let relaxed = Source {
        source: &source,
        ..thresholds
    };
    let mut session = Session::default();
    let original = session.check_project(&[app, thresholds], None);
    assert!(original.ok && original.complete, "{original:#?}");
    let changed = session.check_project(&[app, relaxed], None);
    let [error] = changed.files[0].diagnostics.as_slice() else {
        panic!("{changed:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(
        &app.source[error.span.start.offset..error.span.end.offset],
        "\"reached when empty\""
    );
    let restored = session.check_project(&[app, thresholds], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn direct_count_comparisons_return_exact_booleans_from_local_length_bounds() {
    let source = r#"(ns indexed (:require [clojure.spec.alpha :as s]))
(defn enough {:t/sig '[(s/coll-of int? :kind vector? :min-count 3) :-> #{true}]} [items]
  (<= 3 (count items)))
(defn excluded {:t/sig '[(s/coll-of int? :kind vector? :max-count 2) :-> #{true}]} [items]
  (not= (count items) 3))
(defn wrong {:t/sig '[(s/coll-of int? :kind vector? :min-count 1) :-> #{true}]} [items]
  (= (count items) 0))
(defn open {:t/sig '[(s/coll-of int? :kind vector?) :-> boolean?]} [items]
  (= 0 (count items)))
(defn shadowed {:t/sig '[(s/coll-of int? :kind vector? :min-count 1) :-> #{true}]} [items]
  (let [count (constantly 0)] (= (count items) 0)))"#;
    let report = Session::default().check("count-comparison.clj", source);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("false"));
    assert_eq!(error.span.start.line(), 7);
    assert!(report.complete);
}
