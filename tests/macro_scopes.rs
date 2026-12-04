use parenox::{ContractKind, Session, Source};

const EXTERNS: Source<'_> = Source {
    path: "types/macros.edn",
    source: include_str!("../examples/macro_scopes/externs.edn"),
};
const USE: Source<'_> = Source {
    path: "use.clj",
    source: include_str!("../examples/macro_scopes/use.clj"),
};

#[test]
fn an_unavailable_external_operator_keeps_the_operand_scope_opaque() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [fixtures.macros :as m :refer [with-value]]))
(defn qualified {:t/sig '[:-> string?]} []
  (m/with-value [local "abc"] (subs local 1) (subs false 0)))
(defn referred {:t/sig '[:-> string?]} []
  (with-value [local "abc"] (subs local 1) (subs false 0)))"#,
    };
    let provider = Source {
        path: "fixtures/macros.clj",
        source: r#"(ns fixtures.macros)
(defn with-value {:t/sig '[t/any t/any t/any :-> string?]} [binding body extra] "ok")"#,
    };
    let mut session = Session::default();
    let diagnostics = |report: &parenox::ProjectReport| {
        report.files[0]
            .diagnostics
            .iter()
            .map(|finding| {
                (
                    finding.code.clone(),
                    &app.source[finding.span.start.offset..finding.span.end.offset],
                )
            })
            .collect::<Vec<_>>()
    };

    let missing = session.check_project(&[app], None);
    assert!(!missing.complete);
    assert_eq!(
        diagnostics(&missing),
        [
            ("PNX9003".into(), "m/with-value"),
            ("PNX9003".into(), "with-value"),
        ],
        "{missing:#?}"
    );

    let provided = session.check_project(&[app, provider], None);
    let cold = Session::default().check_project(&[app, provider], None);
    assert_eq!(
        serde_json::to_value(&provided.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let eager_findings = [
        ("PNX2304".into(), "local"),
        ("PNX2304".into(), "local"),
        ("PNX2322".into(), "false"),
    ];
    assert_eq!(
        diagnostics(&provided),
        [eager_findings.clone(), eager_findings].concat(),
        "{provided:#?}"
    );
    assert_eq!(
        serde_json::to_value(&session.check_project(&[app], None).files[0].diagnostics).unwrap(),
        serde_json::to_value(&missing.files[0].diagnostics).unwrap()
    );
}

#[test]
fn extern_scope_resolves_sequential_bindings_without_claiming_let_semantics() {
    let report = Session::default().check_project(&[USE], Some(EXTERNS));
    assert!(!report.ok && !report.complete, "{report:#?}");
    assert!(report.files[1].ok, "{report:#?}");
    let [diagnostic] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(diagnostic.code, "PNX9009");
    assert!(
        diagnostic
            .message
            .contains("result and effects are unknown")
    );
    let origin = diagnostic.contract.as_ref().unwrap();
    assert_eq!(origin.name, "vendor.bindings/with-bindings");
    assert_eq!(origin.kind, ContractKind::MacroScope);
    assert_eq!(origin.path.as_deref(), Some(EXTERNS.path));
    assert_eq!(
        &USE.source[diagnostic.span.start.offset..diagnostic.span.end.offset],
        "(vendor/with-bindings [label (str label \"!\") result label]\n    result)"
    );
}

#[test]
fn a_binding_is_not_visible_in_its_own_initializer_or_after_the_macro() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [vendor.bindings :refer [with-bindings] :rename {with-bindings bind}]))
          (defn f {:t/sig '[:-> string?]} []
            (bind [inside inside next inside] next)
            inside)",
    };
    let report = Session::default().check_project(&[app], Some(EXTERNS));
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 3, "{report:#?}");
    assert_eq!(diagnostics[0].code, "PNX9009");
    for finding in &diagnostics[1..] {
        assert_eq!(finding.code, "PNX2304");
        assert_eq!(
            &app.source[finding.span.start.offset..finding.span.end.offset],
            "inside"
        );
    }
    assert_eq!(diagnostics[1].span.start.line(), 3);
    assert_eq!(diagnostics[2].span.start.line(), 4);
}

#[test]
fn let_like_scope_binds_destructured_names_and_resolves_eager_defaults() {
    let source = Source {
        path: "scoped.clj",
        source: r#"(ns scoped (:require [vendor.bindings :as v]))
(defn render {:t/sig '[:-> nil?]} []
  (v/with-bindings [[first-label & more] ["one" "two"]
                    {:keys [label] :or {label first-label}} {:label (first more)}]
    (str first-label label))
  (v/with-bindings [{:keys [name] :or {name missing-default}} {:name "ready"}]
    (str name))
  nil)"#,
    };
    let report = Session::default().check_project(&[source], Some(EXTERNS));
    let findings = &report.files[0].diagnostics;
    assert_eq!(
        findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect::<Vec<_>>(),
        ["PNX9009", "PNX9009", "PNX2304"],
        "{report:#?}"
    );
    assert!(findings[0].message.contains("Only lexical scope"));
    let span = findings[2].span;
    assert_eq!(
        &source.source[span.start.offset..span.end.offset],
        "missing-default"
    );
}

#[test]
fn lexical_scope_does_not_assume_body_types_or_copy_recur_edges() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [vendor.bindings :as v]))
          (defn f {:t/sig '[:-> number?]} []
            (loop [i 1]
              (v/with-bindings [x (inc \"unevaluated\")]
                (let [name x] (str name))
                (recur \"possibly not the enclosing loop\"))
              i))",
    };
    let report = Session::default().check_project(&[app], Some(EXTERNS));
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 1, "{report:#?}");
    assert_eq!(diagnostics[0].code, "PNX9009");
}

#[test]
fn local_and_source_functions_win_over_macro_scope_descriptions() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [vendor.bindings :refer [with-bindings]]))
          (defn render {:t/sig '[string? :-> string?]} [x] x)
          (defn scoped {:t/sig '[:-> string?]} []
            (let [with-bindings render] (with-bindings \"local\")))",
    };
    assert!(Session::default().check_project(&[app], Some(EXTERNS)).ok);
    let caller = Source {
        source: "(ns app (:require [vendor.bindings :as v]))
          (defn scoped {:t/sig '[:-> string?]} [] (v/with-bindings \"source\"))",
        ..app
    };
    let provider = Source {
        path: "vendor/bindings.clj",
        source: "(ns vendor.bindings)
          (defn with-bindings {:t/sig '[string? :-> string?]} [x] x)",
    };
    let report = Session::default().check_project(&[caller, provider], Some(EXTERNS));
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn source_macros_keep_their_payload_opaque_through_referrals_and_externs() {
    let provider = Source {
        path: "vendor/bindings.clj",
        source: r#"(ns vendor.bindings)
          (defmacro notice [_] nil)
          (defmacro ^:private hidden [_] nil)"#,
    };
    let externs = Source {
        path: "types/vendor.edn",
        source: "{vendor.bindings/notice [number? :-> nil?] vendor.bindings/hidden [number? :-> nil?]}",
    };
    let cases = [
        ("[vendor.bindings :as v]", "v/notice", "PNX9001"),
        (
            "[vendor.bindings :refer [notice] :rename {notice warn}]",
            "warn",
            "PNX9001",
        ),
        ("[vendor.bindings :refer :all]", "notice", "PNX9001"),
        ("[vendor.bindings :as v]", "v/hidden", "PNX2304"),
    ];
    for (require, call, code) in cases {
        let source = format!(
            "(ns app (:require {require}))\n(defn label {{:t/sig '[string? :-> string?]}} [text] ({call} (inc text)) text)"
        );
        let consumer = Source {
            path: "app.clj",
            source: &source,
        };
        let report = Session::default().check_project(&[consumer, provider], Some(externs));
        let [diagnostic] = report.files[0].diagnostics.as_slice() else {
            panic!("{report:#?}")
        };
        assert_eq!(diagnostic.code, code, "{report:#?}");
    }
}

#[test]
fn replacing_a_macro_groups_calls_by_compilation_order() {
    let provider = Source {
        path: "vendor/bindings.clj",
        source: r#"(ns vendor.bindings)
          (defmacro notice [_] nil)
          (defn before {:t/sig '[string? :-> nil?]} [text] (notice (inc text)))
          (defn notice {:t/sig '[number? :-> number?]} [n] (notice (inc "syntax")) n)
          (defn after {:t/sig '[string? :-> number?]} [text] (notice text))"#,
    };
    let consumer = Source {
        path: "app.clj",
        source: r#"(ns app (:require [vendor.bindings :refer :all]))
          (defn call {:t/sig '[string? :-> number?]} [label] (notice label))"#,
    };
    let report = Session::default().check_project(&[consumer, provider], None);
    let findings = |file: usize, source: &str| {
        report.files[file]
            .diagnostics
            .iter()
            .map(|d| {
                let range = d.span.start.offset..d.span.end.offset;
                (d.code.clone(), source[range].to_owned())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        findings(0, consumer.source),
        [("PNX2322".into(), "label".into())]
    );
    assert_eq!(
        findings(1, provider.source),
        [
            ("PNX9001".into(), "defmacro".into()),
            ("PNX9001".into(), "notice".into()),
            ("PNX9001".into(), "notice".into()),
            ("PNX2322".into(), "text".into()),
        ],
    );
}

#[test]
fn a_public_source_macro_can_use_its_declared_lexical_scope() {
    let provider = Source {
        path: "vendor/bindings.clj",
        source: "(ns vendor.bindings) (defmacro with-bindings [bindings & body] (list* 'let bindings body))",
    };
    let report = Session::default().check_project(&[USE, provider], Some(EXTERNS));
    let [diagnostic] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(diagnostic.code, "PNX9009");
    assert_eq!(
        diagnostic.contract.as_ref().unwrap().kind,
        ContractKind::MacroScope
    );
}

#[test]
fn malli_fn_like_accepts_inline_schemas_and_checks_known_returns() {
    let external = Source {
        path: "macros.edn",
        source: "{malli.experimental/defn {:macro :malli-fn-like}}",
    };
    let app = Source {
        path: "malli_app.clj",
        source: r#"(ns demo.app (:require [malli.experimental :as mx]))
(mx/defn label :- :string [text :- :string] text)
(mx/defn wrong-type :- :string [value :- :int] value)
(mx/defn wrong-integer-class :- :int [] 1N)
(mx/defn optional-text :- [:maybe :string]
  [text :- [:maybe :string]] (when text text))
(mx/defn copied-registry-value :- :domain/custom [value :- :domain/custom] value)"#,
    };
    let mut session = Session::default();
    let report = session.check_project(&[app], Some(external));
    let diagnostics = &report.files[0].diagnostics;
    let mismatches: Vec<_> = diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX2322")
        .map(|finding| &app.source[finding.span.start.offset..finding.span.end.offset])
        .collect();
    assert_eq!(mismatches, ["value", "1N"], "{report:#?}");
    assert_eq!(
        diagnostics
            .iter()
            .filter(|finding| finding.code == "PNX9009"
                && finding.message == "This inline Malli schema is unchecked")
            .count(),
        2,
        "{report:#?}"
    );
    assert!(
        diagnostics.iter().all(|finding| {
            finding
                .contract
                .as_ref()
                .is_some_and(|origin| origin.name == "malli.experimental/defn")
        }),
        "{report:#?}"
    );
    let missing = session.check_project(&[app], None);
    assert!(
        missing.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code == "PNX9001"),
        "{missing:#?}"
    );
}

#[test]
fn unchecked_malli_returns_keep_body_errors_and_postconditions() {
    let external = Source {
        path: "macros.edn",
        source: "{malli.experimental/defn {:macro :malli-fn-like}}",
    };
    let steps = (0..8)
        .map(|i| format!("(:flag{i} filters) (conj :key{i})\n"))
        .collect::<String>();
    let source = format!(
        "(ns app (:require [malli.experimental :as mx]))
         (mx/defn filters-to-conditions :- :domain/unmodeled [filters]
           (cond-> []
             {steps}
             true (conj (subs 42 0))))
         (mx/defn postcondition [filters]
           {{:post [(subs (nth % 0) 0)]}}
           (cond-> [42] {steps}))"
    );
    let app = Source {
        path: "app.clj",
        source: &source,
    };
    let report = Session::default().check_project(&[app], Some(external));
    let diagnostics = &report.files[0].diagnostics;
    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX2322")
        .map(|finding| &source[finding.span.start.offset..finding.span.end.offset])
        .collect();
    assert_eq!(errors, ["42", "(nth % 0)"], "{report:#?}");
    assert!(diagnostics.iter().any(|finding| finding.code == "PNX9009"
        && finding.message == "This inline Malli schema is unchecked"));
}

#[test]
fn inline_schema_scope_can_describe_a_generated_macro_in_an_incomplete_provider() {
    let external = Source {
        path: "macros.edn",
        source: "{demo.generated/defn {:macro :malli-fn-like :generated true}}",
    };
    let provider = Source {
        path: "demo/generated.clj",
        source: "(ns demo.generated (:require [vendor.reexports :as exports]))
                 (exports/import-vars [vendor.malli defn])",
    };
    let consumer = Source {
        path: "app.clj",
        source: "(ns app (:require [demo.generated :as m]))
                 (m/defn broken :- :int [text :- :string] text)
                 (m/defn caller [text :- :string] (str (broken text) (app/broken text)))",
    };
    let mut session = Session::default();
    let report = session.check_project(&[consumer, provider], Some(external));
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX2322"),
        "{report:#?}"
    );
    let unchecked: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX9003")
        .map(|finding| &consumer.source[finding.span.start.offset..finding.span.end.offset])
        .collect();
    assert_eq!(unchecked, ["broken", "app/broken"], "{report:#?}");
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2304"),
        "{report:#?}"
    );
    let plain_scope = Source {
        source: "{demo.generated/defn {:macro :malli-fn-like}}",
        ..external
    };
    let opaque = session.check_project(&[consumer, provider], Some(plain_scope));
    assert!(
        opaque.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2322"),
        "{opaque:#?}"
    );
    let restored = session.check_project(&[consumer, provider], Some(external));
    assert_eq!(
        serde_json::to_value(&restored.files[0].diagnostics).unwrap(),
        serde_json::to_value(&report.files[0].diagnostics).unwrap(),
    );

    let ordinary = Source {
        source: "(ns demo.generated (:refer-clojure :exclude [defn])
                                  (:require [vendor.reexports :as exports]))
                 (exports/import-vars [vendor.malli something])
                 (clojure.core/defn defn [& args] args)",
        ..provider
    };
    let report = session.check_project(&[consumer, ordinary], Some(external));
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2322"),
        "{report:#?}"
    );
    let call = Source {
        source: "(ns app (:require [demo.generated :as m]))
                 (defn call {:t/sig '[:-> t/any]} [] (m/defn))",
        ..consumer
    };
    let report = session.check_project(&[call, ordinary], Some(external));
    assert!(
        report.files[0].diagnostics.iter().any(|finding| {
            finding.code == "PNX9002"
                && finding.message == "No checked signature for source function m/defn"
        }),
        "{report:#?}"
    );
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX9009"),
        "{report:#?}"
    );
    let restored = session.check_project(&[consumer, provider], None);
    assert!(
        restored.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2322"),
        "{restored:#?}"
    );
}

#[test]
fn fn_like_macro_checks_top_level_destructured_bodies_with_a_scope_contract() {
    let provider = Source {
        path: "service.clj",
        source: "(ns demo.service) (defmacro operation [tag & declarations] nil)",
    };
    let external = Source {
        path: "macros.edn",
        source: "{demo.service/operation {:macro :fn-like}}",
    };
    let consumer = Source {
        path: "app.clj",
        source: r#"(ns demo.app (:require [demo.service :as svc]))
(svc/operation :status
  "Renders the status."
  {:group :public}
  [{:keys [status]}]
  (str status))
(svc/operation :error [value] (str vaule))
(svc/operation :opaque [ignored] (inc "possibly unevaluated"))"#,
    };
    let mut session = Session::default();
    let report = session.check_project(&[consumer, provider], Some(external));
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(
        diagnostics
            .iter()
            .map(|item| item.code.as_str())
            .collect::<Vec<_>>(),
        ["PNX9009", "PNX9009", "PNX2304", "PNX9009"],
        "{report:#?}"
    );
    let typo = &diagnostics[2];
    assert_eq!(
        &consumer.source[typo.span.start.offset..typo.span.end.offset],
        "vaule",
    );
    assert_eq!(
        typo.contract.as_ref().unwrap().name,
        "demo.service/operation"
    );

    let missing = session.check_project(&[consumer, provider], None);
    assert!(
        missing.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code == "PNX9001"),
        "{missing:#?}"
    );
    let restored = session.check_project(&[consumer, provider], Some(external));
    assert_eq!(
        serde_json::to_value(&restored.files[0].diagnostics).unwrap(),
        serde_json::to_value(diagnostics).unwrap(),
    );

    let ordinary = Source {
        source: "(ns demo.service) (defn operation [tag & values] nil)",
        ..provider
    };
    let report = session.check_project(&[consumer, ordinary], Some(external));
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code == "PNX9001"),
        "{report:#?}"
    );

    let unavailable = consumer.source.replace(":as svc", ":as-alias svc");
    let unavailable = Source {
        source: &unavailable,
        ..consumer
    };
    let report = session.check_project(&[unavailable, provider], Some(external));
    assert_eq!(report.files[0].diagnostics.len(), 3, "{report:#?}");
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code == "PNX9003"),
        "{report:#?}"
    );
}

#[test]
fn typed_fn_like_macro_checks_the_body_and_keeps_expansion_unchecked() {
    let provider = Source {
        path: "typed_service.clj",
        source: "(ns demo.service)
                 (defmacro operation [tag params & body] (list* 'fn params body))
                 (defn run [value] value)",
    };
    let external = Source {
        path: "macro_types.edn",
        source: "{demo.service/operation {:macro :fn-like :sig [string? :-> string?]}}",
    };
    let consumer = Source {
        path: "typed_use.clj",
        source: r#"(ns demo.app (:require [demo.service :as svc]))
(svc/operation :good [label] (subs label 1))
(svc/operation :bad-use [label] (inc label))
(svc/operation :bad-return [label] false)
(svc/operation :bad-arity [label extra] label)
(svc/operation :opaque [label] (svc/run label))"#,
    };
    let report = Session::default().check_project(&[consumer, provider], Some(external));
    let findings = &report.files[0].diagnostics;
    assert!(!report.files[0].complete);
    let errors = findings
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            let span = finding.span;
            (
                finding.code.as_str(),
                span.start.line(),
                &consumer.source[span.start.offset..span.end.offset],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        errors,
        [
            ("PNX2322", 3, "label"),
            ("PNX2322", 4, "false"),
            ("PNX2554", 5, "[label extra]"),
        ],
        "{report:#?}"
    );
    assert!(findings.iter().any(|finding| finding.code == "PNX9002"
        && finding.span.start.line() == 6
        && finding.severity == "warning"));
    assert_eq!(
        findings
            .iter()
            .filter(|finding| finding.code == "PNX9009")
            .count(),
        5,
        "{report:#?}"
    );
    let reordered = Source {
        source: "{demo.service/operation {:sig [string? :-> string?] :macro :fn-like}}",
        ..external
    };
    let report = Session::default().check_project(&[consumer, provider], Some(reordered));
    assert_eq!(
        serde_json::to_value(&report.files[0].diagnostics).unwrap(),
        serde_json::to_value(findings).unwrap(),
    );
}

#[test]
fn invalid_descriptions_and_invocations_report_their_own_spans() {
    for (source, code) in [
        ("{vendor/m {:macro :for-like}}", "PNX9001"),
        ("{vendor/m {:macro :let-like :ret string?}}", "PNX9001"),
        ("{clojure.core/let {:macro :let-like}}", "PNX2790"),
        (
            "{vendor/m {:macro :let-like} vendor/m [:-> number?]}",
            "PNX9000",
        ),
    ] {
        let report = Session::default().check_project(&[], Some(Source { source, ..EXTERNS }));
        assert_eq!(report.files[0].diagnostics.len(), 1, "{report:#?}");
        assert_eq!(report.files[0].diagnostics[0].code, code);
    }

    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [vendor.bindings :as v]))
          (defn f {:t/sig '[:-> string?]} [] (v/with-bindings [false []] false))
          (defn g {:t/sig '[:-> string?]} [] (v/with-bindings [x] x))
          (defn h {:t/sig '[:-> string?]} [] v/with-bindings)",
    };
    let report = Session::default().check_project(&[app], Some(EXTERNS));
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 3, "{report:#?}");
    for (finding, text) in diagnostics.iter().zip(["false", "[x]", "v/with-bindings"]) {
        assert_eq!(finding.code, "PNX9009");
        assert_eq!(
            &app.source[finding.span.start.offset..finding.span.end.offset],
            text
        );
    }
}

#[test]
fn removing_a_scope_rechecks_consumers_but_reuses_unrelated_functions() {
    let mut session = Session::default();
    let initial = session.check_project(&[USE], Some(EXTERNS));
    assert_eq!(initial.files[0].stats.checked_functions, 2);
    let warm = session.check_project(&[USE], Some(EXTERNS));
    assert_eq!(warm.files[0].stats.reused_functions, 2);
    let without = Source {
        source: "{}",
        ..EXTERNS
    };
    let updated = session.check_project(&[USE], Some(without));
    let cold = Session::default().check_project(&[USE], Some(without));
    assert_eq!(updated.files[0].stats.checked_functions, 1);
    assert_eq!(updated.files[0].stats.reused_functions, 1);
    assert!(
        updated.files[0]
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX9003")
    );
    assert_eq!(
        serde_json::to_value(&updated.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
}
