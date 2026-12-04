use parenox_analysis::{Report, Session, Source};

fn check(body: &str) -> Report {
    let source =
        format!("(ns demo.fixed-arithmetic (:require [clojure.spec.alpha :as s]))\n{body}");
    Session::default().check("fixed_arithmetic.clj", &source)
}

#[test]
fn fixed_literals_fold_to_exact_values_including_zero_and_unary_identities() {
    let body = r#"
(defn zero {:t/sig '[:-> (s/and int? #{0})]} [] (+))
(defn one {:t/sig '[:-> (s/and int? #{1})]} [] (*))
(defn unary-add {:t/sig '[:-> (s/and int? #{42})]} [] (+ 42))
(defn unary-multiply {:t/sig '[:-> (s/and int? #{42})]} [] (* 42))
(defn negate {:t/sig '[:-> (s/and int? #{-42})]} [] (- 42))
(defn sum {:t/sig '[:-> (s/and int? #{42})]} [] (+ 16r20 8 2))
(defn subtract {:t/sig '[:-> (s/and int? #{42})]} [] (clojure.core/- 50 3 5))
(defn multiply {:t/sig '[:-> (s/and int? #{42})]} [] (* 2 3 7))
(defn increment {:t/sig '[:-> (s/and int? #{42})]} [] (inc 41))
(defn decrement {:t/sig '[:-> (s/and int? #{42})]} [] (dec 43))
(defn composed {:t/sig '[:-> (s/and int? #{42})]} [] (* 2 (+ 19 (dec 3))))
"#;
    let report = check(body);
    assert!(report.ok && report.complete, "{report:#?}");

    let report = check(&format!(
        r#"{body}
(defn wrong {{:t/sig '[:-> (s/and int? #{{41}})]}} [] (+ 20 22))
"#
    ));
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322", "{finding:#?}");
    assert_eq!(finding.actual.as_deref(), Some("42"), "{finding:#?}");
}

#[test]
fn exact_arithmetic_is_shared_by_apply_and_known_callbacks() {
    let report = check(
        r#"
(defn applied {:t/sig '[:-> (s/and int? #{42})]} []
  (apply + 20 (list 11 11)))
(defn applied-negation {:t/sig '[:-> (s/and int? #{-42})]} []
  (apply clojure.core/- (seq [42])))
(defn applied-identity {:t/sig '[:-> (s/and int? #{1})]} [] (apply * nil))
(defn mapped {:t/sig '[:-> (s/coll-of (s/and int? #{42}) :kind vector?)]} []
  (mapv inc [41]))
(defn reduced {:t/sig '[:-> (s/and int? #{42})]} []
  (reduce - 63 [10 11]))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn extrema_keep_fixed_values_for_version_bounds_and_editor_positions() {
    let report = check(
        r#"
(defn revision-prefix {:t/sig '[:-> #{"abc"}]} []
  (let [revision "abc"] (subs revision 0 (min 7 (count revision)))))
(defn row-col->position
  {:t/sig '[nil? nil? :-> {:line (s/and int? #{0}) :character (s/and int? #{0})}]}
  [row col]
  {:line (max 0 (dec (or row 1)))
   :character (max 0 (dec (or col 1)))})
(defn bounded-end
  {:t/sig '[string? :-> (s/and int? (s/and integer? (s/conformer int)))]}
  [revision]
  (min 7 (count revision)))
(defn fixed-no-throw {:t/sig '[int? int? :-> int?]} [left right]
  (try (max left right) (catch Throwable _ :impossible)))
(defn applied {:t/sig '[:-> (s/and int? #{42})]} []
  (apply max [-1 0 42 7]))
(defn unary {:t/sig '[:-> #{:data}]} [] (max :data))
(defn mixed {:t/sig '[:-> number?]} [] (max 1 ##NaN "unused"))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_failed_direct_comparison_stops_before_later_forms() {
    let body = r#"
(defn direct {:t/sig '[:-> any?]} []
  (min 1 "not numeric" (subs "x" 9)))
(defn applied {:t/sig '[:-> any?]} []
  (apply min [1 "not numeric" (subs "x" 9)]))
"#;
    let report = check(body);
    let [direct, applied] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(direct.code, "PNX2322");
    assert_eq!(direct.actual.as_deref(), Some("String"));
    assert_eq!(direct.contract.as_ref().unwrap().name, "clojure.core/min");
    assert_eq!(applied.code, "PNX2801");
    assert_eq!(applied.contract.as_ref().unwrap().name, "clojure.core/subs");
}

#[test]
fn integer_intervals_prove_ordering_for_direct_and_prepared_calls() {
    let report = check(
        r#"
(defn below {:t/sig '[(s/int-in 0 2) :-> #{true}]} [index]
  (< index 2 3))
(defn above {:t/sig '[(s/int-in 0 2) :-> #{false}]} [index]
  (> index 1))
(defn ordered {:t/sig '[(s/int-in 2 4) (s/int-in 4 7) :-> #{true}]} [a b]
  (<= a b))
(defn applied {:t/sig '[(s/int-in 0 2) :-> #{true}]} [index]
  (apply >= [1 index]))
(defn wide {:t/sig '[(s/int-in 0 2) :-> #{true}]} [index]
  (< -9223372036854775808 index 9223372036854775807))
(defn impossible-comparison {:t/sig '[(s/int-in 0 2) :-> #{false}]} [index]
  (apply < [index 0 "unreached comparison"]))
(defn eager-operands {:t/sig '[(s/int-in 0 2) :-> #{:operand}]} [index]
  (try (< index 0 (throw (ex-info "operand" {})))
       (catch ExceptionInfo _ :operand)))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn overlapping_integer_intervals_still_allow_both_results() {
    let report = check(
        r#"
(defn overlap {:t/sig '[(s/int-in 0 2) (s/int-in 1 3) :-> #{true}]} [left right]
  (< left right))
"#,
    );
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("Boolean"));
}

#[test]
fn ordering_branches_narrow_fixed_integers_and_their_map_fields() {
    let body = r#"
(defn nonnegative {:t/sig '[(s/int-in 0 3) :-> #{:nonnegative}]} [_] :nonnegative)
(defn negative {:t/sig '[(s/int-in -2 0) :-> #{:negative}]} [_] :negative)
(defn branch {:t/sig '[(s/int-in -2 3) :-> keyword?]} [index]
  (if (<= 0 index) (nonnegative index) (negative index)))
(defn map-field {:t/sig '[{:index (s/int-in -2 3)} :-> keyword?]} [entry]
  (if (< (:index entry) 0) (negative (:index entry)) (nonnegative (:index entry))))
(defn compound {:t/sig '[(s/int-in -2 3) :-> #{true}]} [index]
  (if (<= -1 index 1) (and (>= index -1) (< index 2)) true))
"#;
    let report = check(body);
    assert!(report.ok && report.complete, "{report:#?}");

    let shadowed = check(&format!(
        r#"{body}
(defn shadowed {{:t/sig '[(s/int-in 0 3) :-> keyword?]}} [index]
  (let [< (constantly true)] (if (< index 0) (negative index) :skipped)))
"#
    ));
    let [finding] = shadowed.diagnostics.as_slice() else {
        panic!("{shadowed:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        finding.contract.as_ref().unwrap().name,
        "demo.fixed-arithmetic/negative"
    );
}

#[test]
fn a_comparison_root_write_leaves_only_binary_inline_calls_proven() {
    let caller = Source {
        path: "caller.clj",
        source: r#"(ns caller)
(defn direct {:t/sig '[:-> #{false}]} [] (< 2 1))
(defn longer {:t/sig '[:-> #{false}]} [] (< 2 1 3))
(defn applied {:t/sig '[:-> #{false}]} [] (apply < [2 1]))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/< (constantly (constantly true)))",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[caller], None).complete);
    let changed = session.check_project(&[caller, writer], None);
    let report = &changed.files[0];
    let spans: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX9001" && finding.message.contains("clojure.core/<"))
        .map(|finding| finding.span.start.line())
        .collect();
    assert_eq!(spans, [3, 4], "{report:#?}");
    assert!(
        !report.complete
            && report
                .diagnostics
                .iter()
                .all(|finding| finding.severity != "error"),
        "{report:#?}"
    );
    assert_eq!(report.stats.reused_functions, 0);
}

#[test]
fn unary_numeric_failures_preserve_only_the_actual_exception_path() {
    let report = check(
        r#"
(defn symbol-input {:t/sig '[:-> #{:cast}]} []
  (try (inc 'read-config)
       (catch NullPointerException _ :wrong)
       (catch ClassCastException _ :cast)))
(defn nil-input {:t/sig '[:-> #{:nil}]} []
  (try (apply dec [nil])
       (catch ClassCastException _ :wrong)
       (catch NullPointerException _ :nil)))
(defn maybe-number {:t/sig '[(s/or :count int? :name symbol?) :-> number?]} [input]
  (let [incremented (inc input)] (inc incremented)))
"#,
    );
    assert!(report.complete, "{report:#?}");
    let [symbol, nil, mixed] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    for (finding, (name, actual)) in [symbol, nil, mixed].into_iter().zip([
        ("clojure.core/inc", "SimpleSymbol"),
        ("clojure.core/dec", "Nil"),
        ("clojure.core/inc", "JVM fixed-precision integer | Symbol"),
    ]) {
        assert_eq!(finding.code, "PNX2322");
        assert_eq!(finding.contract.as_ref().unwrap().name, name);
        assert_eq!(finding.actual.as_deref(), Some(actual));
    }
}

#[test]
fn a_bad_filter_callback_reports_its_operand_without_a_return_mismatch() {
    let report = check(
        r#"
(defn namespace-usages {:t/sig '[:-> (s/tuple {:to symbol?})]} []
  (into [] (filter #(inc (:to %))) [{:to 'sample.source} {:to 'sample.dest}]))
"#,
    );
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.contract.as_ref().unwrap().name, "clojure.core/inc");
    assert_eq!(finding.actual.as_deref(), Some("SimpleSymbol"));
}

#[test]
fn open_spreads_keep_the_unary_path_and_lazy_failures() {
    let report = check(
        r#"
(defn empty-tail {:t/sig '[(s/coll-of int? :kind vector?) :-> #{:first}]} [tail]
  (apply min :first tail))
(defn empty-after-two {:t/sig '[(s/coll-of string? :kind vector?) :-> (s/and int? #{2})]} [tail]
  (apply max 1 2 tail))
(defn maybe-nan {:t/sig '[(s/coll-of number? :kind vector?) :-> (s/or :one #{:first} :more number?)]} [tail]
  (apply max :first tail))
(defn lazy-tail {:t/sig '[(s/coll-of int? :kind seq?) :-> (s/or :ok int? :error #{:thrown})]} [tail]
  (let [result (try (apply min 3 tail) (catch clojure.lang.ExceptionInfo _ :thrown))]
    (if (number? result) result (name result))))
"#,
    );
    // The last body deliberately violates its return contract only on the
    // lazy exception path. Omitting spread realization would miss it.
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert!(finding.message.contains("demo.fixed-arithmetic/lazy-tail"));
    assert!(finding.actual.as_deref().unwrap().contains("\"thrown\""));
}

#[test]
fn loop_counters_keep_short_exact_runs_and_widen_unbounded_growth() {
    let report = check(
        r#"
(defn six-steps {:t/sig '[:-> (s/and int? #{6})]} []
  (loop [i 0] (if (= i 6) i (recur (inc i)))))
(defn count-to {:t/sig '[number? :-> int?]} [limit]
  (loop [i 0] (if (= i limit) i (recur (inc i)))))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn proven_fixed_operations_only_raise_possible_arithmetic_overflow() {
    let body = r#"
(defn exact {:t/sig '[:-> (s/and int? #{42})]} []
  (try (+ 40 2)
       (catch Throwable _ :unreachable)))
(defn wide-but-valid {:t/sig '[:-> int?]} []
  (try (inc 2147483647)
       (catch ArithmeticException _ :unreachable)))
(defn unary-identity {:t/sig '[int? :-> int?]} [n]
  (try (+ (* n)) (catch ArithmeticException _ :unreachable)))
(defn broad {:t/sig '[int? int? :-> (s/or :fixed int? :overflow #{:overflow})]} [left right]
  (try (+ left right)
       (catch ClassCastException _ :unreachable)
       (catch ArithmeticException _ :overflow)))
(defn broad-apply {:t/sig '[int? :-> (s/or :fixed int? :overflow #{:overflow})]} [n]
  (try (apply dec [n])
       (catch ClassCastException _ :unreachable)
       (catch ArithmeticException _ :overflow)))
(defn intermediate-overflow {:t/sig '[:-> (s/or :fixed int? :overflow #{:overflow})]} []
  (try (* 2147483647 2147483647 4 0)
       (catch ArithmeticException _ :overflow)))
"#;
    let report = check(body);
    assert!(report.ok && report.complete, "{report:#?}");

    let report = check(&format!(
        r#"{body}
(defn denies-possible-overflow {{:t/sig '[int? :-> int?]}} [n]
  (try (inc n) (catch ArithmeticException _ :overflow)))
(defn denies-intermediate-overflow {{:t/sig '[:-> int?]}} []
  (try (* 2147483647 2147483647 4 0) (catch ArithmeticException _ :overflow)))
"#
    ));
    let [broad, exact] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    for (finding, name) in [
        (broad, "denies-possible-overflow"),
        (exact, "denies-intermediate-overflow"),
    ] {
        assert_eq!(finding.code, "PNX2322", "{finding:#?}");
        assert_eq!(
            finding.contract.as_ref().unwrap().name,
            format!("demo.fixed-arithmetic/{name}")
        );
    }
}

#[test]
fn a_known_long_outside_the_int_range_definitely_throws_on_checked_conformance() {
    let report = check(
        r#"
(s/def ::checked-int (s/and integer? (s/conformer int)))
(defn in-range {:t/sig '[:-> (s/and int? #{42})]} []
  (try (s/conform ::checked-int (+ 40 2))
       (catch ArithmeticException _ :unreachable)))
(defn positive-wide {:t/sig '[:-> #{:outside-int-range}]} []
  (try (s/conform ::checked-int (+ 2147483647 1))
       (catch IllegalArgumentException _ :unreachable)
       (catch ArithmeticException _ :outside-int-range)))
(defn negative-wide {:t/sig '[:-> #{:outside-int-range}]} []
  (try (s/conform ::checked-int (apply dec [-2147483648]))
       (catch ArithmeticException _ :outside-int-range)))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn mixed_numbers_keep_numeric_results_and_local_functions_shadow_the_builtins() {
    let source = r#"
(ns demo.shadowed-arithmetic
  (:refer-clojure :exclude [+])
  (:require [clojure.spec.alpha :as s]))
(defn + {:t/sig '[int? int? :-> #{:shadowed}]} [_ _] :shadowed)
(defn shadowed {:t/sig '[:-> #{:shadowed}]} [] (+ 20 22))
(defn prepared-shadowed {:t/sig '[:-> #{:shadowed}]} [] (apply + [20 22]))
(defn qualified {:t/sig '[:-> (s/and int? #{42})]} [] (clojure.core/+ 20 22))
(defn bigint {:t/sig '[:-> number?]} [] (clojure.core/+ 1N 2))
(defn fraction {:t/sig '[:-> number?]} [] (- 3 1/2))
(defn float-apply {:t/sig '[:-> number?]} [] (apply * [1.5 2]))
"#;
    let report = Session::default().check("shadowed_arithmetic.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let wrong = format!(
        r#"{source}
(defn bigint-as-fixed {{:t/sig '[:-> (s/and int? #{{3}})]}} [] (clojure.core/+ 1N 2))
(defn ratio-as-fixed {{:t/sig '[:-> (s/and int? #{{2}})]}} [] (- 3 1/2))
"#
    );
    let report = Session::default().check("shadowed_arithmetic.clj", &wrong);
    assert!(!report.ok || !report.complete, "{report:#?}");
    assert_eq!(report.diagnostics.len(), 2, "{report:#?}");
    for finding in &report.diagnostics {
        assert_eq!(finding.code, "PNX9004", "{finding:#?}");
        assert!(
            finding.message.contains("cannot verify Number"),
            "{finding:#?}"
        );
    }
}

#[test]
fn failing_inputs_and_malformed_calls_do_not_use_a_folded_result() {
    let report = check(
        r#"
(defn eager-direct {:t/sig '[:-> #{:operand}]} []
  (try (+ 40 (throw (ex-info "operand" {:stage :operand})))
       (catch ArithmeticException _ :unreachable)
       (catch ExceptionInfo error (:stage (ex-data error)))))
(defn eager-apply {:t/sig '[:-> #{:operand}]} []
  (try (apply + [40 (throw (ex-info "operand" {:stage :operand}))])
       (catch ArithmeticException _ :unreachable)
       (catch ExceptionInfo error (:stage (ex-data error)))))
"#,
    );
    assert!(report.ok && report.complete, "{report:#?}");

    for expression in [
        "(-)",
        "(inc 1 2)",
        "(dec)",
        "(apply inc [])",
        "(max)",
        "(apply min [])",
    ] {
        let report = check(&format!(
            r#"(defn bad {{:t/sig '[:-> any?]}} [] {expression})"#
        ));
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{expression}: {report:#?}");
        };
        assert_eq!(finding.code, "PNX2554", "{expression}: {finding:#?}");
    }
}
