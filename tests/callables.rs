use parenox::{DocumentHover, Session, Source};

#[test]
fn identity_checks_literals_and_refines_nil_and_keyword_branches() {
    let source = include_str!("fixtures/object-identity.clj");
    let report = Session::default().check("identity_probe.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn separately_boxed_or_constructed_values_keep_a_boolean_identity_result() {
    let source = r#"(ns demo)
        (defn number-object {:t/sig '[:-> boolean?]} []
          (let [value (long 2000) result (identical? value value)] result))
        (defn string-object {:t/sig '[:-> boolean?]} []
          (let [result (identical? "text" (str "te" "xt"))] result))"#;
    let mut session = Session::default();
    let report = session.check("identity_probe.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
    for (offset, _) in source.match_indices("result))") {
        let Some(DocumentHover::Local(hover)) =
            session.document_hover_at("identity_probe.clj", offset)
        else {
            panic!("missing identity result hover at {offset}");
        };
        assert_eq!(hover.inferred_type, "Boolean");
    }
}

#[test]
fn identity_root_writes_preserve_the_inline_call_and_invalidate_var_calls() {
    let user = Source {
        path: "user.clj",
        source: r#"(ns user)
            (defn direct {:t/sig '[:-> #{true}]} [] (identical? nil nil))
            (defn applied {:t/sig '[:-> #{true}]} [] (apply identical? [nil nil]))
            (defn indirect {:t/sig '[:-> #{true}]} [] (let [f identical?] (f nil nil)))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/identical? (constantly (constantly :changed)))",
    };
    let mut session = Session::default();
    let stock = session.check_project(&[user], None);
    assert!(stock.ok && stock.complete, "{stock:#?}");
    let changed = session.check_project(&[user, writer], None);
    let report = &changed.files[0];
    let lines: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(finding.code, "PNX9001", "{report:#?}");
            assert!(
                finding.message.contains("explicit root write"),
                "{report:#?}"
            );
            finding.span.start.line()
        })
        .collect();
    assert_eq!(lines, [3, 4]);
}

#[test]
fn callable_predicates_distinguish_jvm_fn_from_other_invokable_values() {
    let source = r#"
(ns callable (:require [clojure.spec.alpha :as s]))
(def optional-hook nil)
(defn fallback {:t/sig '[:-> #{:fallback}]} []
  (if (fn? optional-hook) (optional-hook) :fallback))
(defn keyword-lookup {:t/sig '[:-> #{:found}]} []
  (if (and (ifn? :key) (not (fn? :key))) (:key {:key :found}) :wrong))
(defn map-lookup {:t/sig '[:-> #{:found}]} []
  (let [m {:key :found}]
    (if (and (ifn? m) (not (fn? m))) (m :key) :wrong)))
(defn guarded-hook {:t/sig '[(s/nilable (s/fspec :args (s/cat) :ret string?)) :-> string?]}
  [hook]
  (if (ifn? hook) (hook) "fallback"))
(defn unknown-function-class
  {:t/sig '[(s/fspec :args (s/cat) :ret string?) :-> boolean?]} [hook]
  (fn? hook))
(defn shadowed {:t/sig '[:-> #{:shadowed}]} []
  (let [fn? (fn [_] true)]
    (if (fn? optional-hook) :shadowed :wrong)))
"#;
    let report = Session::default().check("callable.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let unguarded = source.replace(
        "(if (fn? optional-hook) (optional-hook) :fallback)",
        "(optional-hook)",
    );
    let report = Session::default().check("callable.clj", &unguarded);
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.code == "PNX2322"
                && finding.message == "Call target: expected Callable, got Nil"
        }),
        "{report:#?}"
    );
}

#[test]
fn constantly_captures_a_value_and_accepts_any_invocation_arity() {
    let source = r#"
        (ns demo (:require [clojure.spec.alpha :as s]))
        (defn run {:t/sig '[(s/coll-of any? :kind vector?)
                             :-> (s/tuple #{false} nil? #{:captured} #{:local})]}
          [args]
          (let [flag (constantly false)
                absent (apply constantly [nil])
                capture (constantly :captured)]
            [(flag) (absent 1 :ignored) (apply capture args)
             (let [constantly (fn [_] :local)] (constantly :ignored))]))
        (defn eager {:t/sig '[:-> #{:argument}]} []
          (try ((constantly :ignored) (throw (ex-info "argument" {:phase :argument})))
               (catch clojure.lang.ExceptionInfo e (:phase (ex-data e)))))
    "#;
    let report = Session::default().check("callables.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn constantly_requires_exactly_one_constructor_argument() {
    let source = r#"
        (defn missing {:t/sig '[:-> any?]} [] (constantly))
        (defn extra {:t/sig '[:-> any?]} [] (constantly :first :second))
    "#;
    let report = Session::default().check("callables.clj", source);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|item| item.code.as_str())
        .collect();
    assert_eq!(findings, ["PNX2554", "PNX2554"], "{report:#?}");
}

#[test]
fn maps_and_keywords_are_functions_in_direct_calls_and_callbacks() {
    let report =
        Session::default().check("callables.clj", include_str!("../examples/callables.clj"));
    assert!(report.ok && report.complete, "{report:#?}");

    for (body, ret) in [
        ("(:label #{:other})", "nil?"),
        ("(:label :not-a-map \"safe\")", "string?"),
        ("({:label false} :label true)", "#{false}"),
        ("(apply :label [{:label \"ready\"}])", "string?"),
        ("(apply {:label \"ready\"} [:label])", "string?"),
        (
            "(let [f (if flag {:label \"ready\"} {})] (f :label \"fallback\"))",
            "string?",
        ),
    ] {
        let source = format!("(ns demo) (defn f {{:t/sig '[boolean? :-> {ret}]}} [flag] {body})");
        let report = Session::default().check("callables.clj", &source);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
}

#[test]
fn symbols_invoke_lookup_with_their_own_key_and_default() {
    for (body, expected) in [
        (
            r#"(let [lookup 'account/id]
                 (lookup {'account/id "label"} "missing"))"#,
            r#"#{"label"}"#,
        ),
        ("('local {'local nil} :missing)", "nil?"),
        ("('account/id {} :missing)", "#{:missing}"),
        ("(apply 'account/id [{'account/id :ready}])", "#{:ready}"),
        (
            "(first (mapv 'account/id [{'account/id :ready}]))",
            "#{:ready}",
        ),
        ("(first (mapv 'field [{}] [:missing]))", "#{:missing}"),
        ("(key {})", "nil?"),
    ] {
        let source = format!("(defn lookup {{:t/sig '[symbol? :-> {expected}]}} [key] {body})");
        let report = Session::default().check("callables.clj", &source);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }
}

#[test]
fn aliased_core_identity_keeps_the_runtime_argument_and_only_accepts_one() {
    let source = r#"(ns take-value (:require [clojure.spec.alpha :as s]))
(defn preserve {:t/sig '[:-> #{"ready"}]} []
  (let [copy identity] (copy "ready")))
(defn nested {:t/sig '[:-> (s/tuple #{"x"} #{false})]} []
  (let [copy identity]
    (mapv copy ["x" false])))
(defn call-apply {:t/sig '[:-> #{:ready}]} []
  (let [copy clojure.core/identity] (apply copy [:ready])))
(defn shadowed {:t/sig '[:-> #{:local}]} []
  (let [identity (fn [_] :local) pick identity] (pick :original)))
(defn bad {:t/sig '[:-> any?]} []
  (let [copy identity] (copy 1 2)))
(defn opaque [copy] (copy :unknown))"#;
    let mut session = Session::default().with_unannotated_bodies(true);
    let report = session.check("take_value.clj", source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect();
    let [finding] = errors.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(finding.code, "PNX2554");
    assert_eq!(
        finding.contract.as_ref().unwrap().name,
        "clojure.core/identity"
    );
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "(copy 1 2)"
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX9002")
    );
    let argument = source.find("(copy \"ready\")").unwrap() + "(copy ".len();
    let help = session.call_signatures("take_value.clj", argument).unwrap();
    assert_eq!(help.active_parameter, Some(0));
    assert_eq!(help.signatures[0].result.as_deref(), Some(r#""ready""#));
    assert_eq!(help.contract.unwrap().name, "clojure.core/identity");
}

#[test]
fn a_symbol_call_rejects_wrong_arity_at_the_invocation() {
    for invocation in ["('field)", "('field {} :missing :extra)"] {
        let source = format!(
            r#"(defn lookup {{:t/sig '[:-> #{{:arity}}]}} []
                 (try {invocation}
                   (catch ClassCastException _ (inc "unreachable"))
                   (catch clojure.lang.ArityException _ :arity)))"#
        );
        let report = Session::default().check("callables.clj", &source);
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{invocation}: {report:#?}");
        };
        assert!(report.complete, "{report:#?}");
        assert_eq!(finding.code, "PNX2554");
        assert_eq!(
            &source[finding.span.start.offset..finding.span.end.offset],
            invocation
        );
    }
}

#[test]
fn set_lookup_returns_the_stored_value_and_respects_custom_comparators() {
    for (body, contract) in [
        ("(#{:present} :missing)", "nil?"),
        ("(let [items #{:present}] (items :missing))", "nil?"),
        ("(apply #{:present} [:missing])", "nil?"),
        ("(get #{:present} :missing :fallback)", "#{:fallback}"),
        ("(int? (#{1N} 1))", "#{false}"),
        ("(int? (get #{1N} 1))", "#{false}"),
        ("(contains? #{:present} :missing)", "#{false}"),
        ("(get #{nil} nil :fallback)", "nil?"),
        ("(get #{false} false :fallback)", "#{false}"),
        ("(get #{:a :b} :b :fallback)", "#{:b}"),
        ("(contains? #{nil false} nil)", "#{true}"),
        ("(int? (#{1} 1N))", "#{true}"),
        ("(int? (get (conj #{1} 1N) 1N))", "#{true}"),
        ("(int? (get (conj #{1N} 1) 1))", "#{false}"),
        ("(int? (get (conj #{} 1N 1) 1))", "#{false}"),
        ("(get (conj #{:other} nil) nil :miss)", "nil?"),
        ("(get (conj #{:other} false) false :miss)", "#{false}"),
        ("(contains? (conj #{:initial} :added) :added)", "#{true}"),
        ("(contains? (conj #{:initial} :added) :missing)", "#{false}"),
        (
            "(try (req! #{nil false} nil) (catch IllegalArgumentException _ :wrong))",
            "nil?",
        ),
    ] {
        let source = format!("(defn lookup {{:t/sig '[:-> {contract}]}} [] {body})");
        let report = Session::default().check("callables.clj", &source);
        assert!(report.ok && report.complete, "{body}: {report:#?}");
    }

    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
      (defn lookup {:t/sig '[(s/coll-of #{"UPPER"} :kind set?) :-> (s/nilable #{"UPPER"})]}
        [items] (items "upper"))"#;
    let report = Session::default().check("callables.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let comparison = r#"(ns demo (:require [clojure.spec.alpha :as s]))
      (defn lookup {:t/sig '[(s/coll-of #{"UPPER"} :kind set?) :-> #{false}]}
        [items] (contains? items "upper"))"#;
    let report = Session::default().check("callables.clj", comparison);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("Boolean"));
}

#[test]
fn conjoining_an_unknown_member_does_not_preserve_proof_of_absence() {
    let source = r#"
(defn lookup {:t/sig '[string? :-> #{false}]} [item]
  (contains? (conj #{"old"} item) "new"))
"#;
    let report = Session::default().check("callables.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && report.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("Boolean"));
}

#[test]
fn exact_set_observations_respect_emptiness_count_and_unordered_members() {
    let source = r#"
(ns reader.exact-set-observations)
(defn first-member {:t/sig '[:-> #{:head}]} [] (first (set [:head :head])))
(defn exact-count {:t/sig '[:-> #{true}]} [] (= 1 (count (set [:head :head]))))
(defn nonempty {:t/sig '[:-> #{false}]} [] (empty? (conj #{} :head)))
(defn retains-set {:t/sig '[:-> #{true}]} [] (contains? (not-empty (set [:head])) :head))
(defn now-empty {:t/sig '[:-> nil?]} [] (not-empty (disj #{1} 1N)))
(defn nonempty-seq {:t/sig '[:-> #{:present}]} []
  (if (seq (set [:head])) :present :empty))
(defn last-next {:t/sig '[:-> nil?]} []
  (next (set [:head :head])))
(defn empty-rest {:t/sig '[:-> #{false}]} []
  (contains? (set (rest (set [:head]))) :head))
"#;
    let report = Session::default().check("set-observations.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let uncertain = r#"
(defn maybe {:t/sig '[keyword? :-> #{:head}]} [key]
  (first (disj #{:head} key)))
"#;
    let report = Session::default().check("set-observations.clj", uncertain);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && report.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("Nil | :head"));
}

#[test]
fn set_builds_membership_proofs_from_ordinarily_constructed_values() {
    let source = r#"
(ns reader.set-construction (:require [clojure.spec.alpha :as s]))
(defn distinct-values {:t/sig '[:-> (s/tuple #{true} #{false} nil? #{false})]} []
  (let [items (set [nil :item false :item])]
    [(contains? items :item) (contains? items :missing)
     (get items nil :missing) (get items false :missing)]))
(defn list-and-empty {:t/sig '[:-> (s/tuple #{true} #{false})]} []
  [(contains? (set '(:x :x :y)) :y) (contains? (set nil) :x)])
(defn existing {:t/sig '[:-> #{false}]} []
  (int? (get (set #{1N}) 1)))
(def members #{:known})
(defn source-set {:t/sig '[:-> #{false}]} []
  (contains? (set members) :missing))
(defn derived-list {:t/sig '[:-> #{true}]} []
  (contains? (set (rest '(:removed :tail))) :tail))
"#;
    let report = Session::default().check("set-construction.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn set_does_not_confuse_equivalent_members_with_different_stored_objects() {
    let source = r#"
(ns demo.set-storage (:require [clojure.spec.alpha :as s]))
(defn mixed {:t/sig '[:-> any?]} [] (set [1 1N]))
(defn opaque {:t/sig '[(s/coll-of keyword? :kind set?) :-> any?]} [items]
  (set items))
"#;
    let report = Session::default().check("set-storage.clj", source);
    assert!(!report.ok && !report.complete);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            (
                finding.code.as_str(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(findings, [("PNX9001", "[1 1N]"), ("PNX9001", "items")]);
}

#[test]
fn set_checks_string_characters_and_rejects_known_non_seqable_values() {
    let source = r#"
(ns demo.set-input (:require [clojure.spec.alpha :as s]))
(defn characters {:t/sig '[:-> (s/tuple #{true} #{false} #{true})]} []
  (let [letters (set "aéa")]
    [(contains? letters \é) (contains? letters \z) (= 2 (count letters))]))
(defn string-input {:t/sig '[string? :-> (s/coll-of char? :kind set?)]} [text]
  (set text))
(defn supplementary {:t/sig '[:-> (s/coll-of char? :kind set?)]} []
  (set "😀😀"))
(defn invalid {:t/sig '[:-> #{:caught}]} []
  (try (do (set false) (inc "unreachable"))
       (catch IllegalArgumentException _ :caught)))
(defn opaque {:t/sig '[any? :-> any?]} [input]
  (set input))
(defn shadowed {:t/sig '[:-> #{:handled}]} []
  (let [set (constantly :handled)] (set false)))
"#;
    let report = Session::default().check("set-input.clj", source);
    let [error, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("false"));
    assert_eq!(error.contract.as_ref().unwrap().name, "clojure.core/set");
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "false"
    );
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "input");
}

#[test]
fn set_checks_follow_a_warm_core_var_replacement() {
    let source = Source {
        path: "collection.clj",
        source: r#"(ns demo.collection)
(defn members {:t/sig '[:-> #{:other}]} [] (first (set [:initial])))"#,
    };
    let writer = Source {
        path: "startup.clj",
        source: "(ns demo.startup) (alter-var-root #'clojure.core/set (fn [_] (constantly #{})))",
    };
    let helper_writer = Source {
        source: "(ns demo.startup) (alter-var-root #'clojure.core/conj! (fn [_] (constantly nil)))",
        ..writer
    };
    let mut session = Session::default();
    let standard = session.check_project(&[source], None);
    assert_eq!(standard.files[0].diagnostics[0].code, "PNX2322");
    for (replacement, explanation) in [
        (writer, "Var clojure.core/set has an explicit root write"),
        (helper_writer, "root write to clojure.core/conj!"),
    ] {
        let changed = session.check_project(&[source, replacement], None);
        assert!(
            changed.files[0]
                .diagnostics
                .iter()
                .all(|d| d.code != "PNX2322"),
            "{changed:#?}"
        );
        let gap = changed.files[0]
            .diagnostics
            .iter()
            .find(|d| d.code == "PNX9001")
            .unwrap();
        assert_eq!(gap.code, "PNX9001");
        assert!(gap.message.contains(explanation));
        assert_eq!(
            &source.source[gap.span.start.offset..gap.span.end.offset],
            "set"
        );
    }
    let restored = session.check_project(&[source], None);
    assert_eq!(restored.files[0].diagnostics[0].code, "PNX2322");
}

#[test]
fn set_keeps_membership_under_local_aliases_apply_and_callbacks() {
    let source = r#"
(ns demo.set-call)
(defn alias {:t/sig '[:-> #{true}]} []
  (let [collect set] (contains? (apply collect [[false :ready]]) false)))
(defn callback {:t/sig '[:-> #{false}]} []
  (let [collect set] (contains? (nth (mapv collect [[nil :one] [:two]]) 1) nil)))
(defn rejected {:t/sig '[:-> #{:caught}]} []
  (let [collect set] (try (collect false) (catch IllegalArgumentException _ :caught))))
(defn opaque {:t/sig '[any? :-> any?]} [input]
  (let [collect set] (collect input)))
"#;
    let report = Session::default().check("set-call.clj", source);
    let [error, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("false"));
    assert_eq!(error.contract.as_ref().unwrap().name, "clojure.core/set");
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "input");
}

#[test]
fn first_class_arithmetic_keeps_results_and_eager_operands() {
    let source = r#"
(ns demo.numeric-functions)
(defn exact {:t/sig '[:-> #{true}]} []
  (let [add + subtract -] (= 3 (apply add [1 2]) (subtract 5 2))))
(defn unary {:t/sig '[:-> nil?]} []
  (let [multiply *] (first (mapv multiply [nil 0]))))
(defn eager {:t/sig '[:-> #{:operand}]} []
  (let [add +]
    (try (add "bad" 1 (throw (ex-info "operand" {})))
         (catch clojure.lang.ExceptionInfo _ :operand)
         (catch ClassCastException _ :call))))
(defn invalid {:t/sig '[:-> any?]} []
  (let [subtract -] (subtract false 2)))
(defn open {:t/sig '[any? :-> any?]} [value]
  (let [add +] (add value)))
"#;
    let report = Session::default().check("arithmetic.clj", source);
    let [error, gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.contract.as_ref().unwrap().name, "clojure.core/-");
    assert_eq!(
        &source[error.span.start.offset..error.span.end.offset],
        "false"
    );
    assert_eq!(gap.code, "PNX9004");
    assert_eq!(&source[gap.span.start.offset..gap.span.end.offset], "value");
}

#[test]
fn an_arithmetic_root_write_distinguishes_inline_calls_and_var_invocation() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app)
(def folded (+ 1 2))
(def unary (+ 1))
(defn root {:t/sig '[:-> number?]} [] unary)
(defn binary {:t/sig '[:-> #{true}]} [] (= 3 (+ 1 2) folded))
(defn value {:t/sig '[:-> number?]} [] (let [add +] (add 1 2)))"#,
    };
    let writer = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/+ (constantly (constantly 100)))",
    };
    let mut session = Session::default();
    let original = session.check_project(&[app], None);
    assert!(original.ok && original.complete, "{original:#?}");
    let changed = session.check_project(&[app, writer], None);
    let findings = &changed.files[0].diagnostics;
    assert!(
        findings
            .iter()
            .all(|d| d.code != "PNX2322" && d.span.start.line() != 5),
        "{changed:#?}"
    );
    assert!(
        findings
            .iter()
            .any(|d| d.code == "PNX9001" && d.span.start.line() == 3)
    );
    assert!(
        findings
            .iter()
            .any(|d| d.code == "PNX9001" && d.span.start.line() == 6)
    );
    assert!(session.check_project(&[app], None).complete);
}

#[test]
fn disj_removes_equivalent_members_and_keeps_falsey_and_identity_rules() {
    let source = r#"
(ns reader.set-removal (:require [clojure.spec.alpha :as s]))
(defn removes-alias {:t/sig '[:-> (s/tuple #{false} #{:keep} #{false} nil?)]} []
  (let [items (disj #{1 :keep false nil} 1N nil)]
    [(contains? items 1) (items :keep) (get items false :wrong) (get items nil)]))
(defn identity-and-nil {:t/sig '[:-> (s/tuple #{:same} nil? nil? #{:keep})]} []
  [(disj :same) (disj nil :a) (disj false :a) (get (apply disj [#{1 :keep} 1N]) :keep)])
(defn uncertain {:t/sig '[string? :-> boolean?]} [input]
  (contains? (disj #{"old" "new"} input) "new"))
"#;
    let report = Session::default().check("set-removal.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let uncertain = source.replace("'[string? :-> boolean?]", "'[string? :-> #{true}]");
    let report = Session::default().check("set-removal.clj", &uncertain);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete && !report.ok);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("Boolean"));
}

#[test]
fn an_open_apply_spread_does_not_prove_set_removal() {
    let source = r#"
(ns demo.set-apply (:require [clojure.spec.alpha :as s]))
(defn open {:t/sig '[(s/coll-of #{:item} :kind vector?) :-> boolean?]} [keys]
  (contains? (apply disj #{:item} keys) :item))
"#;
    let report = Session::default().check("set-spread.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!report.ok && !report.complete);
    assert_eq!(finding.code, "PNX9001");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "keys"
    );
}

#[test]
fn disj_reports_a_proven_non_set_at_the_target_operand() {
    let source = r#"
(defn caught {:t/sig '[:-> #{:class-cast}]} []
  (try (disj :wrong :remove)
       (catch ClassCastException _ :class-cast)))
"#;
    let report = Session::default().check("invalid-set.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete && !report.ok);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        ":wrong"
    );
}

#[test]
fn finite_set_queries_check_all_key_alternatives() {
    let source = r#"
(defn present {:t/sig '[#{:a :b} :-> #{true}]} [key]
  (contains? #{:a :b} key))
(defn absent {:t/sig '[#{:c :d} :-> #{false}]} [key]
  (contains? #{:a :b} key))
(defn invoke {:t/sig '[#{:a :b} :-> #{:a :b}]} [key]
  (#{:a :b} key))
(defn required {:t/sig '[#{:a :b} :-> #{:a :b}]} [key]
  (try (req! #{:a :b} key)
       (catch IllegalArgumentException _ :wrong)))
(defn mixed {:t/sig '[#{:a :c} :-> #{:a :missing}]} [key]
  (try (req! #{:a :b} key)
       (catch IllegalArgumentException _ :missing)))
"#;
    let report = Session::default().check("callables.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let source = "(defn f {:t/sig '[#{:a :c} :-> #{false}]} [key] (contains? #{:a :b} key))";
    let report = Session::default().check("callables.clj", source);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("Boolean"));
}

#[test]
fn callable_collections_report_arity_and_keep_undeclared_field_diagnostics() {
    let report = Session::default().check(
        "callables_bad.clj",
        include_str!("../examples/callables_bad.clj"),
    );
    let [map, keyword, bounds] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(map.code, "PNX2554");
    assert!(map.message.contains("Map invocation"));
    assert_eq!(keyword.code, "PNX2554");
    assert!(keyword.message.contains("Keyword invocation"));
    assert_eq!(bounds.code, "PNX2801");

    let source = "(ns demo (:require [clojure.spec.alpha :as s]))
       (defn labels {:t/sig '[(s/keys) :-> string?]} [shape]
         ((identity :label) shape))";
    let report = Session::default().check("callables.clj", source);
    assert!(!report.complete, "{report:#?}");
    assert_eq!(report.diagnostics[0].code, "PNX9003");
}

#[test]
fn vector_invocation_uses_jvm_integer_keys_and_strict_bounds() {
    for (expression, contract) in [
        (r#"([1 "chosen"] 1)"#, "string?"),
        (r#"(let [index 1] ([1 "chosen"] index))"#, "string?"),
        (r#"(apply [1 "chosen"] [1])"#, "string?"),
        (r#"([1 "chosen"] 4294967297)"#, "string?"),
        (r#"([1 "chosen"] 01)"#, "string?"),
        (
            r#"(mapv (fn [entry] (entry 1)) {:a "value"})"#,
            "(clojure.spec.alpha/coll-of string? :kind vector?)",
        ),
    ] {
        let source = format!("(ns demo) (defn run {{:t/sig '[:-> {contract}]}} [] {expression})");
        let report = Session::default().check("index.clj", &source);
        assert!(report.ok && report.complete, "{expression}: {report:#?}");
    }
    for (expression, code) in [
        ("([1] 0 2)", "PNX2554"),
        ("([1] 1)", "PNX2801"),
        ("([1] -1)", "PNX2801"),
        ("([1] 0.0)", "PNX2322"),
        ("([1] :missing)", "PNX2322"),
    ] {
        let source = format!("(ns demo) (defn run {{:t/sig '[:-> number?]}} [] {expression})");
        let report = Session::default().check("index.clj", &source);
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("{expression}: {report:#?}");
        };
        assert_eq!(diagnostic.code, code);
        if code == "PNX2801" {
            assert!(
                !diagnostic
                    .help
                    .as_deref()
                    .unwrap()
                    .contains("third argument")
            );
        }
    }
    let report = Session::default().check(
        "index.clj",
        "(ns demo) (defn run {:t/sig '[number? :-> number?]} [i] ([1] i))",
    );
    assert!(!report.complete, "{report:#?}");
    assert_eq!(report.diagnostics[0].code, "PNX9001");
}
#[test]
fn watch_registration_checks_callback_arity_without_running_the_callback() {
    let source = r#"(ns demo)
(defn installed {:t/sig '[:-> clojure.lang.Atom]} []
  (add-watch (atom nil) nil (fn [key ref old new] (throw (ex-info "deferred" {})))))
(defn disabled {:t/sig '[:-> clojure.lang.Atom]} []
  (add-watch (atom nil) :key nil))
(defn watcher {:t/sig '[t/any clojure.lang.Atom t/any t/any :-> nil?]} [key ref old new] nil)
(add-watch (atom 0) :watch watcher)
(defn bad-target {:t/sig '[:-> t/any]} [] (add-watch false :key watcher))
(defn bad-handler {:t/sig '[:-> t/any]} [] (add-watch (atom 0) :key true))
(defn bad-arity {:t/sig '[:-> t/any]} [] (add-watch (atom 0) :key identity))
(defn opaque {:t/sig '[t/any t/any :-> t/any]} [ref handler] (add-watch ref :key handler))
(defn local {:t/sig '[:-> #{:local}]} []
  (let [add-watch (fn [_] :local)] (add-watch false)))
(defn remains-installed {:t/sig '[:-> clojure.lang.Atom]} []
  (try
    (add-watch (atom nil) :key (fn [_ _ _ _] (throw (ex-info "later" {}))))
    (catch clojure.lang.ExceptionInfo _ "unreachable at registration")))
(defn maybe-atom {:t/sig '[boolean? :-> t/any]} [flag]
  (add-watch (if flag (atom 0) nil) :key nil))"#;
    let report = parenox::Session::default().check("watch.clj", source);
    let errors = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            let span = finding.span;
            (
                finding.code.as_str(),
                &source[span.start.offset..span.end.offset],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        errors,
        [
            ("PNX2322", "false"),
            ("PNX2322", "true"),
            ("PNX2554", "identity"),
        ],
        "{report:#?}"
    );
    assert!(report.diagnostics.iter().any(|finding| {
        finding.span.start.line() == 11
            && finding.severity == "warning"
            && finding.message.contains("Cannot prove")
    }));
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.span.start.line() == 7
                && finding.severity == "warning"
                && finding.message.contains("Watch updates")
        }),
        "{report:#?}"
    );
}
#[test]
fn reset_returns_the_written_value_and_tracks_reference_effects() {
    let source = r#"(ns demo)
(defn temporary {:t/sig '[:-> #{false}]} [] (reset! (atom 0) false))
(defn shared {:t/sig '[:-> #{:ready}]} []
  (let [state (atom nil)] (:status (reset! state {:status :ready}))))
(defn spread {:t/sig '[:-> nil?]} [] (apply reset! [(atom false) nil]))
(defn bad-receiver {:t/sig '[:-> #{:cast}]} []
  (try (reset! false :value) (catch ClassCastException _ :cast)))
(defn nil-target {:t/sig '[:-> #{:null}]} []
  (try (reset! nil :value) (catch NullPointerException _ :null)))
(defn operand-first {:t/sig '[:-> #{:operand}]} []
  (try (reset! nil (throw (ex-info "operand" {})))
       (catch clojure.lang.ExceptionInfo _ :operand)))
(defn opaque {:t/sig '[t/any :-> t/any]} [reference] (reset! reference false))
(defn shadowed {:t/sig '[:-> #{:local}]} []
  (let [reset! (fn [x _] x)] (reset! :local 4)))"#;
    let report = Session::default().check("reset.clj", source);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.code.as_str(),
                d.span.start.line(),
                d.contract.as_ref().map(|origin| origin.name.as_str()),
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX9001", 4, Some("clojure.core/reset!")),
            ("PNX9001", 5, Some("clojure.core/reset!")),
            ("PNX2322", 7, Some("clojure.core/reset!")),
            ("PNX2322", 9, Some("clojure.core/reset!")),
            ("PNX9001", 13, Some("clojure.core/reset!")),
        ],
        "{report:#?}"
    );
    let receiver = &report.diagnostics[2];
    assert_eq!(
        &source[receiver.span.start.offset..receiver.span.end.offset],
        "false"
    );
    assert_eq!(receiver.expected.as_deref(), Some("clojure.lang.IAtom"));
    let open = &report.diagnostics[4];
    assert_eq!(
        &source[open.span.start.offset..open.span.end.offset],
        "reference"
    );
    assert!(open.message.contains("Cannot prove"));
}

#[test]
fn explicit_core_root_writes_invalidate_only_dependent_type_checks() {
    let source = parenox::Source {
        path: "app.clj",
        source: r#"(ns app)
(defn direct {:t/sig '[:-> #{"ready"}]} [] (identity "ready"))
(defn local {:t/sig '[:-> #{"ready"}]} [] (let [echo identity] (echo "ready")))
(defn through-apply {:t/sig '[:-> #{"ready"}]} [] (apply identity ["ready"]))
(defn unrelated {:t/sig '[:-> #{"ready"}]} [] "ready")"#,
    };
    let mutation = parenox::Source {
        path: "override.clj",
        source: "(ns override) (alter-var-root #'clojure.core/identity (constantly (constantly false)))",
    };
    let mut session = parenox::Session::default();
    let initial = session.check_project(&[source], None);
    assert!(initial.ok && initial.complete, "{initial:#?}");
    let files = [source, mutation];
    let warm = session.check_project(&files, None);
    let cold = parenox::Session::default().check_project(&files, None);
    assert_eq!(warm.files[0].stats.checked_functions, 3);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let findings = &warm.files[0].diagnostics;
    assert_eq!(findings.len(), 3, "{warm:#?}");
    for finding in findings {
        assert_eq!(finding.severity, "warning");
        assert!(finding.message.contains("root write"));
        assert_eq!(
            &source.source[finding.span.start.offset..finding.span.end.offset],
            "identity"
        );
    }
    assert!(session.check_project(&[source], None).complete);
}
#[test]
fn native_vector_values_keep_exact_positions_across_local_calls_and_apply() {
    let source = r#"(ns demo)
(defn via-alias {:t/sig '[:-> #{false}]} []
  (let [build vector] (nth (build :ready false) 1)))
(defn via-apply {:t/sig '[:-> #{:ready}]} []
  (let [build vector] (nth (apply build [:ready false]) 0)))
(defn bad {:t/sig '[:-> t/any]} []
  (let [build vector] (nth (build :ready) 1)))
(defn shadowed {:t/sig '[:-> #{:local}]} []
  (let [vector (fn [_] :local) build vector] (build 42)))"#;
    let report = parenox::Session::default().check("demo.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2801");
    assert_eq!(finding.span.start.line(), 7);
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "1"
    );
}
