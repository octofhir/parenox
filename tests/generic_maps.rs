use parenox::{DocumentHover, Report, Session, Source};

const MODEL: &str = include_str!("../examples/map_boundary/src/map_boundary/model.clj");
const RESPONSE: &str = include_str!("../examples/map_boundary/src/map_boundary/response.clj");
const HTTP: &str = include_str!("../examples/map_boundary/src/map_boundary/http.clj");
const EXTERNS: Source = Source {
    path: "externs.edn",
    source: include_str!("../examples/map_boundary/externs.edn"),
};
const MEDLEY: Source = Source {
    path: "medley.edn",
    source: include_str!("fixtures/medley-context/externs.edn"),
};

fn sources<'a>(response: &'a str, http: &'a str) -> [Source<'a>; 3] {
    [
        Source {
            path: "model.clj",
            source: MODEL,
        },
        Source {
            path: "response.clj",
            source: response,
        },
        Source {
            path: "http.clj",
            source: http,
        },
    ]
}

fn check(extra: &str) -> Report {
    Session::default().check("examples.clj", &format!("{RESPONSE}\n{extra}"))
}

#[test]
fn nested_callback_context_tracks_contract_edits_and_eager_map_fields() {
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns nested.consumer (:require [nested.options :as o]))
            (defn use-options {:t/sig '[:-> string?]} []
              (o/render {:stage {:run (fn [label] (do (inc label) "ok")) :guard "ready"}}
                        (o/input)))"#,
    };
    let provider = Source {
        path: "options.clj",
        source: r#"(ns nested.options (:require [clojure.spec.alpha :as s]))
            (s/def ::input string?)
            (defn render
              {:t/sig '[{:stage {:run (s/fspec :args (s/cat :value ::input) :ret string?)
                                 :guard string?}} ::input :-> string?]}
              [options value] ((get-in options [:stage :run]) value))
            (defn input {:t/sig '[:-> ::input]} [] "text")"#,
    };
    let mut session = Session::default();
    let original = session.check_project(&[consumer, provider], None);
    let [finding] = original.files[0].diagnostics.as_slice() else {
        panic!("{original:#?}");
    };
    assert!(original.complete, "{original:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &consumer.source[finding.span.start.offset..finding.span.end.offset],
        "label"
    );

    let source = provider
        .source
        .replace("::input string?", "::input number?")
        .replace("\"text\"", "7");
    let edited = Source {
        source: &source,
        ..provider
    };
    let warm = session.check_project(&[consumer, edited], None);
    let cold = Session::default().check_project(&[consumer, edited], None);
    assert!(
        warm.ok && warm.complete && cold.ok && cold.complete,
        "{warm:#?}\n{cold:#?}"
    );
    let reverted = session.check_project(&[consumer, provider], None);
    assert_eq!(
        serde_json::to_value(&reverted.files[0].diagnostics).unwrap(),
        serde_json::to_value(&original.files[0].diagnostics).unwrap()
    );

    let eager = consumer.source.replace("\"ready\"", "(subs nil 0)");
    let report = session.check_project(
        &[
            Source {
                source: &eager,
                ..consumer
            },
            provider,
        ],
        None,
    );
    let [finding] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &eager[finding.span.start.offset..finding.span.end.offset],
        "nil"
    );
}

#[test]
fn a_nested_fixed_callback_has_a_distinct_path_from_a_generic_result_callback() {
    let source = r#"(ns demo.callback-paths (:require [clojure.spec.alpha :as s]))
        (defn run
          {:t/sig '(t/all [a b]
            [{:run (s/fspec :args (s/cat :value a) :ret b)
              :stage {:run (s/fspec :args (s/cat :value number?) :ret string?)}}
             a :-> b])}
          [options value]
          (do ((get-in options [:stage :run]) 1) ((:run options) value)))
        (defn render {:t/sig '[:-> number?]} []
          (run {:run #(count %) :stage {:run (fn [n] (str (inc n)))}} "text"))"#;
    let report = Session::default().check("callback-paths.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn conditional_map_callback_can_use_inferred_parameters_with_a_declared_result() {
    let source = r#"(ns demo.report (:require [clojure.spec.alpha :as s]))
        (defn format-with
          {:t/sig '(t/all [a]
            [{:report {:message-fn (s/fspec :args (s/cat :text a) :ret string?)}}
             a :-> string?])}
          [options input] ((get-in options [:report :message-fn]) input))
        (defn text {:t/sig '[boolean? :-> string?]} [short?]
          (format-with {:report {:message-fn (if short? #(subs % 1) (fn [label] label))}}
                       "label"))"#;
    let path = "report.clj";
    let mut session = Session::default();
    let original = session.check(path, source);
    assert!(original.ok && original.complete, "{original:#?}");
    let edited = source.replace("(fn [label] label)", "(fn [label] (do (inc label) label))");
    let report = session.check(path, &edited);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &edited[finding.span.start.offset..finding.span.end.offset],
        "label"
    );
    assert_eq!(
        finding.callback_contract.as_ref().unwrap().name,
        "demo.report/format-with"
    );
}

#[test]
fn checked_callback_alternatives_contribute_their_result_fields() {
    let source = r#"(ns demo.report (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '(t/all [input result]
            [input {:report {:message-fn (s/fspec :args (s/cat :text input)
                                                   :ret {:message result})}}
             :-> result])}
          [input options] (:message ((get-in options [:report :message-fn]) input)))
        (defn count-text {:t/sig '[string? :-> {:message int?}]} [text]
          {:message (count text)})
        (defn shorten {:t/sig '[string? :-> {:message string?}]} [text]
          {:message (subs text 1)})
        (defn selected {:t/sig '[boolean? :-> (s/or :n int? :s string?)]} [short?]
          (render "label" {:report {:message-fn (if short? count-text shorten)}}))"#;
    let path = "report.clj";
    let mut session = Session::default();
    let passing = session.check(path, source);
    assert!(passing.ok && passing.complete, "{passing:#?}");
    let edited = source.replace("(s/or :n int? :s string?)", "string?");
    let warm = session.check(path, &edited);
    let [finding] = warm.diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert!(warm.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.expected.as_deref(), Some("String"));
    assert_eq!(
        finding.actual.as_deref(),
        Some("JVM fixed-precision integer | String")
    );
    assert_eq!(
        &edited[finding.span.start.offset..finding.span.end.offset],
        r#"(render "label" {:report {:message-fn (if short? count-text shorten)}})"#
    );
    let cold = Session::default().check(path, &edited);
    assert_eq!(
        serde_json::to_value(&warm.diagnostics).unwrap(),
        serde_json::to_value(&cold.diagnostics).unwrap()
    );
    let restored = session.check(path, source);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn contextual_choice_infers_generic_result_fields_and_checks_each_body() {
    let source = r#"(ns demo.report (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '(t/all [input result]
            [input {:report {:message-fn (s/fspec :args (s/cat :text input)
                                                   :ret {:message result})}}
             :-> result])}
          [input options] (:message ((get-in options [:report :message-fn]) input)))
        (defn selected {:t/sig '[(s/nilable string?) :-> (s/or :n int? :s string?)]} [prefix]
          (render "label" {:report {:message-fn
                                    (if (some? prefix)
                                      (fn [text] {:message (count (str (subs prefix 1) text))})
                                      (fn [text] {:message (subs text 1)}))}}))"#;
    let path = "report.clj";
    let mut session = Session::default();
    let passing = session.check(path, source);
    assert!(passing.ok && passing.complete, "{passing:#?}");

    let body = "(count (str (subs prefix 1) text))";
    let edited = source.replace(body, &format!("(do (inc text) {body})"));
    let report = session.check(path, &edited);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &edited[finding.span.start.offset..finding.span.end.offset],
        "text"
    );
    assert_eq!(
        finding.callback_contract.as_ref().unwrap().name,
        "demo.report/render"
    );
    let cold = Session::default().check(path, &edited);
    assert_eq!(
        serde_json::to_value(&report.diagnostics).unwrap(),
        serde_json::to_value(&cold.diagnostics).unwrap()
    );
    let restored = session.check(path, source);
    assert!(restored.ok && restored.complete, "{restored:#?}");

    let missing = edited.replace("{:message (subs text 1)}", "{:other (subs text 1)}");
    let report = session.check(path, &missing);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX9010"),
        "{report:#?}"
    );
}

#[test]
fn a_computed_parent_key_supplies_context_only_when_it_reaches_the_declared_field() {
    let source = r#"(ns demo.computed-stage (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '[{:stage {:run (s/fspec :args (s/cat :value string?) :ret number?)}}
                   :-> number?]}
          [options] ((get-in options [:stage :run]) "text"))
        (defn invoke {:t/sig '[:-> number?]} []
          (render {(if true :stage :other) {:run (fn [label] (inc label))}}))"#;
    let check = |source| Session::default().check("computed-stage.clj", source);
    let report = check(source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete, "{report:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "label"
    );

    let missing = source.replace("(if true", "(if false");
    let report = check(&missing);
    assert!(report.diagnostics.iter().any(|d| d.code == "PNX2322"
        && d.message.contains("Argument 1")
        && d.actual.as_deref().is_some_and(|ty| ty.contains(":other"))));
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| { &missing[d.span.start.offset..d.span.end.offset] == "label" })
    );

    let failed_key = source.replace("(if true :stage :other)", "(subs nil 0)");
    let report = check(&failed_key);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete, "{report:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(
        &failed_key[finding.span.start.offset..finding.span.end.offset],
        "nil"
    );
}

#[test]
fn map_callbacks_use_generic_input_types_from_other_arguments() {
    let source = r#"(ns demo.generic-options (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '(t/all [a] [{:run (s/fspec :args (s/cat :value a) :ret string?)} a :-> string?])}
          [options value] ((:run options) value))
        (defn length-text {:t/sig '[string? :-> string?]} [text]
          (render {:run #(str (count %))} text))
        (defn invalid {:t/sig '[string? :-> string?]} [text]
          (let [key :run]
            (render {key (fn [label] (do (inc label) "ok"))} text)))"#;
    let mut session = Session::default();
    let report = session.check("options.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete, "{report:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "label"
    );
    let Some(DocumentHover::Local(hover)) =
        session.document_hover_at("options.clj", finding.span.start.offset)
    else {
        panic!("Expected the callback parameter type at the operand");
    };
    assert_eq!(hover.inferred_type, "String");
}

#[test]
fn an_eager_field_can_supply_the_type_for_a_callback_in_the_same_map() {
    let source = r#"(ns demo.same-options (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '(t/all [a] [{:run (s/fspec :args (s/cat :value a) :ret string?) :value a} :-> string?])}
          [options] ((:run options) (:value options)))
        (defn length-text {:t/sig '[string? :-> string?]} [text]
          (render {:run #(str (count %)) :value text}))
        (defn invalid {:t/sig '[string? :-> string?]} [text]
          (render {:run (fn [label] (do (inc label) "ok")) :value text}))"#;
    let report = Session::default().check("same-options.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "label"
    );
}

#[test]
fn a_callback_result_can_supply_the_only_type_parameter() {
    let provider = Source {
        path: "rendered.clj",
        source: r#"(ns rendered (:require [clojure.spec.alpha :as s]))
(defn invoke {:t/sig '(t/all [result] [(s/fspec :args (s/cat) :ret result) :-> result])}
  [callback] (callback))
(defn message
  {:t/sig '(t/all [result]
             [{:result-code number?
               :message-fn (s/fspec :args (s/cat) :ret result)} :-> result])}
  [{:keys [message-fn]}]
  (message-fn))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [rendered :as r]))
(defn direct {:t/sig '[:-> string?]} []
  (r/invoke (fn [] "direct")))
(defn rendered {:t/sig '[:-> string?]} []
  (r/message {:result-code 0 :message-fn (fn [] "formatted")}))
(defn invalid {:t/sig '[:-> t/any]} []
  (r/message {:result-code 1 :message-fn (fn [] (subs 42 0))}))"#,
    };
    let mut session = Session::default();
    let with_source = session.check_project(&[app, provider], None);
    let export = session.export_externs(&[provider], &[]);
    let edn = export.edn.unwrap_or_else(|| panic!("{:?}", export.report));
    let externs = Source {
        path: "rendered.edn",
        source: &edn,
    };
    let with_externs = Session::default().check_project(&[app], Some(externs));
    for report in [with_source, with_externs] {
        let [finding] = report.files[0].diagnostics.as_slice() else {
            panic!("{report:#?}");
        };
        assert!(report.complete, "{report:#?}");
        assert_eq!(finding.code, "PNX2322");
        assert_eq!(
            &app.source[finding.span.start.offset..finding.span.end.offset],
            "42"
        );
        assert_eq!(
            finding.callback_contract.as_ref().unwrap().name,
            "rendered/message"
        );
    }
}

#[test]
fn a_result_bound_points_to_the_selected_nested_callback() {
    let source = r#"(ns rendered (:require [clojure.spec.alpha :as s]))
(defn message
  {:t/sig '(t/all [(out :< number?)]
             [{:result-code number?
               :result {:message-fn (s/fspec :args (s/cat) :ret out)}} :-> out])}
  [reply] ((get-in reply [:result :message-fn])))
(defn good {:t/sig '[:-> number?]} []
  (message {:result-code 0 :result {:message-fn (fn [] 42)}}))
(defn bad {:t/sig '[:-> t/any]} []
  (message {:result-code 0
            :result {(if true :message-fn :unused) (fn [] "wrong")}}))"#;
    let report = Session::default().check("rendered.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete, "{report:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert!(finding.message.contains("Bound for type parameter out"));
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "(fn [] \"wrong\")"
    );
}

#[test]
fn optional_sibling_fields_keep_the_required_callback_result() {
    let provider = Source {
        path: "reports.clj",
        source: r#"(ns reports (:require [clojure.spec.alpha :as s]))
            (defn message
              {:t/sig '(t/all [(result :< string?)]
                         [(t/map {:req {:result-code number?
                                        :message-fn (s/fspec :args (s/cat) :ret result)}
                                  :opt {:edits (s/coll-of map? :kind vector?)}})
                          :-> result])}
              [report] ((:message-fn report)))"#,
    };
    let export = Session::default().export_externs(&[provider], &[]);
    let edn = export.edn.unwrap_or_else(|| panic!("{:?}", export.report));
    let externs = Source {
        path: "reports.edn",
        source: &edn,
    };
    let source = r#"(ns app (:require [reports :as r]))
        (defn no-edits {:t/sig '[:-> string?]} []
          (r/message {:result-code 0 :message-fn (fn [] "clean")}))
        (defn with-edits {:t/sig '[:-> string?]} []
          (r/message {:result-code 1 :message-fn (fn [] "diff") :edits [{:uri "memory:source"}]}))"#;
    let broken_callback = source.replace("\"diff\"", "42");
    let broken_edits = source.replace("[{:uri \"memory:source\"}]", "nil");
    for (dependencies, externs) in [(&[provider][..], None), (&[][..], Some(externs))] {
        let mut session = Session::default();
        let check = |session: &mut Session, source| {
            let files = [Source {
                path: "app.clj",
                source,
            }]
            .into_iter()
            .chain(dependencies.iter().copied())
            .collect::<Vec<_>>();
            session.check_project(&files, externs)
        };
        let good = check(&mut session, source);
        assert!(good.ok && good.complete, "{good:#?}");

        let bad = check(&mut session, &broken_callback);
        let [finding] = bad.files[0].diagnostics.as_slice() else {
            panic!("{bad:#?}");
        };
        assert!(bad.complete, "{bad:#?}");
        assert_eq!(finding.code, "PNX2322");
        assert!(finding.message.contains("Bound for type parameter result"));
        assert_eq!(
            &broken_callback[finding.span.start.offset..finding.span.end.offset],
            "(fn [] 42)"
        );
        let cold = check(&mut Session::default(), &broken_callback);
        assert_eq!(
            serde_json::to_value(&bad.files[0].diagnostics).unwrap(),
            serde_json::to_value(&cold.files[0].diagnostics).unwrap()
        );

        let bad = check(&mut session, &broken_edits);
        let [finding] = bad.files[0].diagnostics.as_slice() else {
            panic!("{bad:#?}");
        };
        assert!(bad.complete, "{bad:#?}");
        assert_eq!(finding.code, "PNX2322");
        assert!(finding.message.contains(":edits"));
        let restored = check(&mut session, source);
        assert!(restored.ok && restored.complete, "{restored:#?}");
    }
}

#[test]
fn optional_callbacks_receive_context_from_required_fields() {
    let source = r#"(ns reports (:require [clojure.spec.alpha :as s]))
        (defn message
          {:t/sig '(t/all [result]
                     [(t/map {:req {:fallback result}
                              :opt {:message-fn (s/fspec :args (s/cat :value result) :ret result)}})
                      :-> result])}
          [report]
          (let [fallback (:fallback report)]
            (if-let [message-fn (:message-fn report)]
              (message-fn fallback)
              fallback)))
        (defn no-callback {:t/sig '[string? :-> string?]} [text]
          (message {:fallback text}))
        (defn with-callback {:t/sig '[string? :-> string?]} [text]
          (message {:fallback text :message-fn (fn [value] (subs value 1))}))"#;
    let broken = source.replace("(subs value 1)", r#"(do (inc value) "bad")"#);
    let path = "reports.clj";
    let mut session = Session::default();
    let good = session.check(path, source);
    assert!(good.ok && good.complete, "{good:#?}");
    let bad = session.check(path, &broken);
    let [finding] = bad.diagnostics.as_slice() else {
        panic!("{bad:#?}");
    };
    assert!(bad.complete, "{bad:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &broken[finding.span.start.offset..finding.span.end.offset],
        "value"
    );
    assert_eq!(
        finding.callback_contract.as_ref().unwrap().name,
        "reports/message"
    );
    let Some(DocumentHover::Local(hover)) =
        session.document_hover_at(path, finding.span.start.offset)
    else {
        panic!("Expected a local type at the callback operand");
    };
    assert_eq!(hover.inferred_type, "String");
    let cold = Session::default().check(path, &broken);
    assert_eq!(
        serde_json::to_value(&bad.diagnostics).unwrap(),
        serde_json::to_value(&cold.diagnostics).unwrap()
    );
    let restored = session.check(path, source);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn inferred_types_reach_nilable_callbacks_and_maps_in_exported_contracts() {
    let provider = Source {
        path: "reports.clj",
        source: r#"(ns reports (:require [clojure.spec.alpha :as s]))
          (defn message
            {:t/sig '(t/all [value]
              [value (s/nilable (s/fspec :args (s/cat :text value) :ret value)) :-> value])}
            [fallback render]
            (if-let [callback render] (callback fallback) fallback))
          (defn from-map
            {:t/sig '(t/all [value]
              [(t/map {:req {:fallback value}
                       :opt {:message-fn (s/nilable (s/fspec :args (s/cat :text value) :ret value))}})
               :-> value])}
            [report]
            (message (:fallback report) (:message-fn report)))
          (defn with-report
            {:t/sig '(t/all [value]
              [value
               (s/nilable {:message-fn (s/fspec :args (s/cat :text value) :ret value)})
               :-> value])}
            [fallback report]
            (if-let [reply report] ((:message-fn reply) fallback) fallback))
          (defn with-nested-report
            {:t/sig '(t/all [value]
              [{:fallback value
                :reply (s/nilable {:message-fn (s/fspec :args (s/cat :text value) :ret value)})}
               :-> value])}
            [options] (with-report (:fallback options) (:reply options)))"#,
    };
    let export = Session::default().export_externs(&[provider], &[]);
    let edn = export.edn.unwrap_or_else(|| panic!("{:?}", export.report));
    let declarations = Source {
        path: "reports.edn",
        source: &edn,
    };
    let path = "app.clj";
    let source = r#"(ns app (:require [reports :as r]))
        (defn absent {:t/sig '[string? :-> string?]} [text]
          (str (r/message text nil)
               (r/from-map {:fallback text})
               (r/from-map {:fallback text :message-fn nil})
               (r/with-report text nil)
               (r/with-nested-report {:fallback text :reply nil})))
        (defn direct {:t/sig '[string? :-> string?]} [text]
          (r/message text (fn [value] (subs value 1))))
        (defn mapped {:t/sig '[string? :-> string?]} [text]
          (r/from-map {:fallback text :message-fn (fn [value] (subs value 1))}))
        (defn nilable-report {:t/sig '[string? :-> string?]} [text]
          (r/with-report text {:message-fn (fn [value] (subs value 1))}))
        (defn nested-report {:t/sig '[string? :-> string?]} [text]
          (r/with-nested-report {:fallback text :reply {:message-fn (fn [value] (subs value 1))}}))"#;
    let mut session = Session::default();
    let check = |session: &mut Session, source| {
        session.check_project(&[Source { path, source }], Some(declarations))
    };
    let good = check(&mut session, source);
    assert!(good.ok && good.complete, "{good:#?}");
    let broken = source.replace("(subs value 1)", r#"(do (inc value) "bad")"#);
    let report = check(&mut session, &broken);
    assert!(report.complete, "{report:#?}");
    let names = [
        "reports/message",
        "reports/from-map",
        "reports/with-report",
        "reports/with-nested-report",
    ];
    let findings = &report.files[0].diagnostics;
    assert_eq!(findings.len(), names.len(), "{report:#?}");
    for (finding, name) in findings.iter().zip(names) {
        assert_eq!(finding.code, "PNX2322");
        assert_eq!(finding.actual.as_deref(), Some("String"));
        assert_eq!(
            &broken[finding.span.start.offset..finding.span.end.offset],
            "value"
        );
        let contract = finding.callback_contract.as_ref().unwrap();
        assert_eq!(contract.name, name);
        assert_eq!(contract.path.as_deref(), Some(declarations.path));
    }
    let restored = check(&mut session, source);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn later_required_fields_can_supply_the_callback_input_type() {
    let source = r#"(ns reports (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '(t/all [uri]
                     [{:new-uri uri :old-uri uri
                       :message-fn (s/fspec :args (s/cat :value uri) :ret string?)}
                      :-> string?])}
          [edit] ((:message-fn edit) (:old-uri edit)))
        (defn open-map {:t/sig '[map? string? :-> string?]} [edit old-uri]
          (render {:new-uri (:untyped edit) :old-uri old-uri
                   :message-fn (fn [uri] (do (inc uri) "bad"))}))
        (defn conflicting {:t/sig '[string? :-> string?]} [old-uri]
          (render {:new-uri 42 :old-uri old-uri
                   :message-fn (fn [_] "message")}))"#;
    let path = "reports.clj";
    let mut session = Session::default();
    let report = session.check(path, source);
    assert!(!report.complete, "{report:#?}");
    assert!(report.diagnostics.iter().any(|d| d.code == "PNX9003"));
    assert!(report.diagnostics.iter().all(|d| d.code != "PNX9010"));
    let mismatches: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == "PNX2322")
        .collect();
    let [callback, conflict] = mismatches.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(callback.actual.as_deref(), Some("String"));
    assert_eq!(
        &source[callback.span.start.offset..callback.span.end.offset],
        "uri"
    );
    let Some(DocumentHover::Local(hover)) =
        session.document_hover_at(path, callback.span.start.offset)
    else {
        panic!("Expected a type at the callback operand");
    };
    assert_eq!(hover.inferred_type, "String");
    assert!(conflict.message.contains(":old-uri"));
}

#[test]
fn known_callback_result_fields_avoid_redundant_inference_gaps() {
    let source = r#"(ns edits (:require [clojure.spec.alpha :as s]))
        (defn select-uri
          {:t/sig '(t/all [uri]
                     [(s/fspec :args (s/cat) :ret {:new-uri uri :old-uri uri}) :-> uri])}
          [make-edit] (:old-uri (make-edit)))
        (defn partial-edit
          {:t/sig '[:-> (t/map {:req {:old-uri string?} :opt {:new-uri string?}})]}
          [] {:new-uri "memory:target" :old-uri "memory:source"})
        (defn missing-guarantee {:t/sig '[:-> string?]} [] (select-uri partial-edit))
        (defn conflicting {:t/sig '[string? :-> t/any]} [old-uri]
          (select-uri (fn [] {:new-uri 42 :old-uri old-uri})))"#;
    let path = "edits.clj";
    let mut session = Session::default();
    let report = session.check(path, source);
    assert!(report.complete, "{report:#?}");
    let [partial, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(partial.code, "PNX2322");
    assert_eq!(
        &source[partial.span.start.offset..partial.span.end.offset],
        "partial-edit"
    );
    assert!(
        partial
            .expected
            .as_deref()
            .unwrap()
            .contains(":new-uri: String")
    );
    assert_eq!(conflict.code, "PNX2322");
    assert!(conflict.message.contains(":old-uri"));

    let edited = source.replace(
        "(t/map {:req {:old-uri string?} :opt {:new-uri string?}})",
        "{:old-uri string? :new-uri string?}",
    );
    let warm = session.check(path, &edited);
    let [remaining] = warm.diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert_eq!(remaining.code, "PNX2322");
    assert!(remaining.message.contains(":old-uri"));
    let cold = Session::default().check(path, &edited);
    assert_eq!(
        serde_json::to_value(&warm.diagnostics).unwrap(),
        serde_json::to_value(&cold.diagnostics).unwrap()
    );
    let restored = session.check(path, source);
    assert_eq!(
        serde_json::to_value(&restored.diagnostics).unwrap(),
        serde_json::to_value(&report.diagnostics).unwrap()
    );
}

#[test]
fn a_required_map_callback_can_supply_the_calls_result_type() {
    let source = r#"(ns demo.result-options (:require [clojure.spec.alpha :as s]))
        (defn render
          {:t/sig '(t/all [a b] [{:run (s/fspec :args (s/cat :value a) :ret b) :value a} :-> b])}
          [options] ((:run options) (:value options)))
        (defn count-text {:t/sig '[string? :-> number?]} [text] (count text))
        (defn via-inline {:t/sig '[string? :-> number?]} [text]
          (render {:run #(count %) :value text}))
        (defn via-named {:t/sig '[string? :-> number?]} [text]
          (render {:run count-text :value text}))
        (defn use-renderer
          {:t/sig '[(s/fspec :args (s/cat :options {:run (s/fspec :args (s/cat :x string?) :ret number?)
                                                 :value string?})
                             :ret number?)
                    string? :-> number?]}
          [renderer text]
          (renderer {:run count-text :value text}))
        (defn via-specialization {:t/sig '[string? :-> number?]} [text]
          (use-renderer render text))
        (defn wrong-result {:t/sig '[string? :-> string?]} [text]
          (render {:run #(count %) :value text}))"#;
    let report = Session::default().check("result-options.clj", source);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete);
    assert_eq!(finding.code, "PNX2322");
    assert!(
        finding
            .message
            .contains("Return value of demo.result-options/wrong-result")
    );
    assert_eq!(
        finding.actual.as_deref(),
        Some("JVM fixed-precision integer in the JVM int range")
    );
    assert_eq!(
        &source[finding.span.start.offset..finding.span.end.offset],
        "(render {:run #(count %) :value text})"
    );
}

#[test]
fn exported_nested_callback_uses_a_sibling_input_and_its_own_result() {
    let provider = Source {
        path: "catalog.clj",
        source: r#"(ns catalog (:require [clojure.spec.alpha :as s]))
            (defn render
              {:t/sig '(t/all [a b]
                [{:stage {:run (s/fspec :args (s/cat :value a) :ret b)}
                  :value a} :-> b])}
              [options] ((get-in options [:stage :run]) (:value options)))"#,
    };
    let export = Session::default().export_externs(&[provider], &[]);
    let edn = export.edn.unwrap_or_else(|| panic!("{:?}", export.report));
    let good = r#"(ns app (:require [catalog :as c]))
        (defn label-count {:t/sig '[string? :-> number?]} [label] (count label))
        (defn via-inline {:t/sig '[:-> number?]} []
          (c/render {:stage {:run (fn [label] (count label))} :value "text"}))
        (defn via-named {:t/sig '[:-> number?]} []
          (c/render {:stage {:run label-count} :value "text"}))"#;
    let check = |source| {
        Session::default().check_project(
            &[Source {
                path: "app.clj",
                source,
            }],
            Some(Source {
                path: "catalog.edn",
                source: &edn,
            }),
        )
    };
    let report = check(good);
    assert!(report.ok && report.complete, "{report:#?}");

    let bad = good.replace("(fn [label] (count label))", "(fn [label] (inc label))");
    let report = check(&bad);
    let [finding] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(report.complete, "{report:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &bad[finding.span.start.offset..finding.span.end.offset],
        "label"
    );
    assert_eq!(
        finding
            .callback_contract
            .as_ref()
            .and_then(|c| c.path.as_deref()),
        Some("catalog.edn")
    );
}

#[test]
fn two_nested_callbacks_cannot_supply_the_same_result_parameter() {
    let report = check(
        "(defn ambiguous
          {:t/sig '(t/all [a b]
            [{:stage {:first (s/fspec :args (s/cat :x a) :ret b)
                      :second (s/fspec :args (s/cat :x a) :ret b)}} a :-> b])}
          [options value] ((get-in options [:stage :first]) value))",
    );
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX9001");
}

#[test]
fn map_callback_context_refreshes_after_an_input_contract_edit() {
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns demo.consumer (:require [demo.options :as o]))
            (defn render {:t/sig '[:-> string?]} []
              (o/render {:run (fn [label] (do (inc label) "ok"))} (o/input)))"#,
    };
    let provider = Source {
        path: "options.clj",
        source: r#"(ns demo.options (:require [clojure.spec.alpha :as s]))
            (defn render
              {:t/sig '(t/all [a] [{:run (s/fspec :args (s/cat :value a) :ret string?)} a :-> string?])}
              [options value] ((:run options) value))
            (defn input {:t/sig '[:-> string?]} [] "text")"#,
    };
    let changed = provider
        .source
        .replace(r#"[:-> string?]} [] "text""#, "[:-> number?]} [] 7");
    let mut session = Session::default();
    let original = [consumer, provider];
    let warm = session.check_project(&original, None);
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert!(warm.complete, "{warm:#?}");
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));

    let edited = [
        consumer,
        Source {
            source: &changed,
            ..provider
        },
    ];
    let accepted = session.check_project(&edited, None);
    let cold = Session::default().check_project(&edited, None);
    assert!(accepted.ok && accepted.complete, "{accepted:#?}");
    assert!(cold.ok && cold.complete, "{cold:#?}");
    let restored = session.check_project(&original, None);
    assert_eq!(
        serde_json::to_value(&restored.files[0].diagnostics).unwrap(),
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
    );

    let exported = Session::default().export_externs(&[provider], &[]);
    let snapshot = exported
        .edn
        .unwrap_or_else(|| panic!("{:#?}", exported.report));
    let imported = Session::default().check_project(
        &[consumer],
        Some(Source {
            path: "options.edn",
            source: &snapshot,
        }),
    );
    let [imported_finding] = imported.files[0].diagnostics.as_slice() else {
        panic!("{imported:#?}");
    };
    assert!(imported.complete, "{imported:#?}");
    assert_eq!(imported_finding.code, finding.code);
    assert_eq!(imported_finding.span, finding.span);
    assert_eq!(imported_finding.actual, finding.actual);
}

#[test]
fn checks_a_storage_extern_through_to_the_response_contract() {
    let report = Session::default().check_project(&sources(RESPONSE, HTTP), Some(EXTERNS));
    assert!(report.ok && report.complete, "{report:#?}");

    let wrong_body = HTTP.replace("response/ok render-name", "response/ok (fn [_] {:body 42})");
    let report = Session::default().check_project(&sources(RESPONSE, &wrong_body), Some(EXTERNS));
    let [diag] = report.files[2].diagnostics.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(diag.code, "PNX2322");
    assert!(diag.actual.as_deref().unwrap().contains(":body: Number"));
}

#[test]
fn an_extern_that_loses_the_required_row_does_not_satisfy_the_response_builder() {
    let mut session = Session::default();
    let files = sources(RESPONSE, HTTP);
    assert!(session.check_project(&files, Some(EXTERNS)).ok);
    let renamed_field = EXTERNS.source.replace("{:row ", "{:rows ");
    let externs = Source {
        source: &renamed_field,
        ..EXTERNS
    };
    let report = session.check_project(&files, Some(externs));
    assert_eq!(report.files[2].stats.checked_functions, 1);
    assert_eq!(report.files[2].stats.reused_functions, 1);
    assert_eq!(report.files[1].stats.checked_functions, 0);
    let diagnostics = &report.files[2].diagnostics;
    assert!(
        diagnostics.iter().any(|d| d.code == "PNX2322"),
        "{report:#?}"
    );
    let missing = diagnostics
        .iter()
        .find(|d| d.code == "PNX9010")
        .expect("missing row evidence");
    assert!(missing.message.contains("required field :row"));
}

#[test]
fn renaming_generic_fields_contract_parameters_keeps_passing_callers_cached() {
    let mut session = Session::default();
    assert!(
        session
            .check_project(&sources(RESPONSE, HTTP), Some(EXTERNS))
            .ok
    );
    let renamed = RESPONSE
        .replace("[a b]", "[input output]")
        .replace(":row a", ":row input")
        .replace(":name a", ":name input")
        .replace("keyword? a", "keyword? input")
        .replace(":ret b", ":ret output")
        .replace(":-> b", ":-> output")
        .replace(":body b", ":body output");
    let report = session.check_project(&sources(&renamed, HTTP), Some(EXTERNS));
    assert!(report.ok && report.complete, "{report:#?}");
    assert_eq!(report.files[1].stats.checked_functions, 2);
    assert_eq!(report.files[2].stats.checked_functions, 0);
    assert_eq!(report.files[2].stats.reused_functions, 2);
}

#[test]
fn required_field_evidence_preserves_nil_but_does_not_invent_an_absent_field() {
    let passing = check(
        "(defn explicit-nil {:t/sig '[:-> {:status number? :body nil?}]} []
           (ok (fn [x] {:body x}) {:row nil}))
         (defn string-key {:t/sig '[{\"row\" string?} :-> string?]} [entry] (get entry \"row\"))",
    );
    assert!(passing.ok && passing.complete, "{passing:#?}");

    let missing = check(
        "(defn absent {:t/sig '[:-> {:status number? :body nil?}]} []
           (ok (fn [x] {:body x}) {}))",
    );
    assert!(!missing.complete, "{missing:#?}");
    assert!(
        missing
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX9010" && d.message.contains("required field :row"))
    );
}

#[test]
fn dictionary_evidence_includes_literal_fields_and_typed_additional_values() {
    let report = check(
        "(defn mixed {:t/sig '[(s/map-of keyword? string?) :-> number?]} [labels]
           (select-name #(inc %) (assoc labels :display-name 7)))",
    );
    assert!(
        report.diagnostics.iter().any(|d| {
            d.code == "PNX2322"
                && d.message.contains("inc")
                && d.actual.as_deref() == Some("Number | String")
        }),
        "{report:#?}"
    );
}

#[test]
fn return_types_can_contain_a_generic_dictionary_value() {
    let report = check(
        "(defn singleton
           {:t/sig '(t/all [a b] [(s/fspec :args (s/cat :x a) :ret b)
                                 (s/map-of keyword? a) :-> (s/map-of #{:label} b)])}
           [f row] {:label (f (req! row :input))})
         (defn render {:t/sig '[:-> (s/map-of keyword? string?)]} []
           (singleton #(str (inc %)) {:input 7}))",
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn an_empty_dictionary_does_not_supply_a_value_type() {
    let report =
        check("(defn missing {:t/sig '[:-> string?]} [] (select-name (fn [x] (str x)) {}))");
    assert!(!report.complete);
    let [diag] = report.diagnostics.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(diag.code, "PNX9010");
    assert!(diag.message.contains("this map's values"));
}

#[test]
fn a_named_builder_specializes_from_structured_callback_inputs_and_outputs() {
    let report = check(
        "(defn invoke-builder
           {:t/sig '[(s/fspec :args (s/cat :render (s/fspec :args (s/cat :x number?) :ret {:body string?})
                                           :result {:row number?})
                              :ret {:status number? :body string?})
                     :-> {:status number? :body string?}]}
           [builder] (builder (fn [n] {:body (str (inc n))}) {:row 5}))
         (defn built {:t/sig '[:-> {:status number? :body string?}]} [] (invoke-builder ok))",
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn structured_callbacks_can_pass_a_map_field_and_return_a_vector_element() {
    let report = check(
        "(defn convert-row
           {:t/sig '(t/all [a b] [(s/fspec :args (s/cat :item {:value a}) :ret (s/coll-of b :kind vector?))
                                 a :-> (s/coll-of b :kind vector?)])}
           [f x] (f {:value x}))
         (defn render {:t/sig '[:-> (s/coll-of string? :kind vector?)]} []
           (convert-row (fn [row] [(str (inc (:value row)))]) 7))",
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn a_callback_returning_the_wrong_shape_cannot_supply_a_record_field() {
    let report = check(
        "(defn missing-body {:t/sig '[:-> {:status number? :body string?}]} []
           (ok (fn [_] {}) {:row \"Ada\"}))",
    );
    assert!(!report.complete, "{report:#?}");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX9010" && d.message.contains("parameter b"))
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX2322" && d.message.contains("Argument 1"))
    );
}

#[test]
fn nested_parameters_and_extra_record_fields_are_rejected() {
    for signature in [
        "(t/all [a] [a :-> (s/map-of (s/coll-of a :kind vector?) string?)])",
        "(t/all [a] [a :-> (s/map-of a (s/coll-of a :kind vector?))])",
        "(t/all [a] [a :-> {:nested (t/map {:opt {:row a}})}])",
        "(t/all [a] [(t/map {:opt {:value a}}) :-> a])",
        "(t/all [a] [(t/map {:opt {:run (s/fspec :args (s/cat) :ret a)}}) :-> a])",
        "(t/all [a] [(s/nilable (s/fspec :args (s/cat) :ret a)) :-> a])",
        "(t/all [a] [(s/nilable {:value a}) :-> a])",
        "(t/all [a] [(s/nilable {:run (s/fspec :args (s/cat) :ret a)}) :-> a])",
        "(t/all [a b] [{:first (s/fspec :args (s/cat :x a) :ret b)
                        :second (s/fspec :args (s/cat :x a) :ret b) :value a} :-> b])",
    ] {
        let report = check(&format!("(defn unsupported {{:t/sig '{signature}}} [x] x)"));
        let [diag] = report.diagnostics.as_slice() else {
            panic!("{report:#?}")
        };
        assert_eq!(diag.code, "PNX9001");
    }
    let extra = check(
        "(defn extra {:t/sig '[:-> {:status number? :body string?}]} [] (ok (fn [x] {:body x}) {:row \"x\" :extra 1}))",
    );
    let [diag] = extra.diagnostics.as_slice() else {
        panic!("{extra:#?}")
    };
    assert_eq!(diag.code, "PNX2322");
}

#[test]
fn dictionary_key_evidence_uses_possible_entries_and_ignores_absence_masks() {
    let source = r#"(ns app (:require [clojure.spec.alpha :as s] [medley.core :as m]))
(defn forward
  {:t/sig '(t/all [k v] [(s/map-of k v) :-> (s/map-of k v)])}
  [entries]
  (m/map-kv-vals (fn [_ value] value) (dissoc entries :omitted)))
(defn choose
  {:t/sig '[boolean? :-> (s/map-of #{:required :optional} string?)]}
  [flag]
  (m/map-kv-vals (fn [_ value] value)
    (if flag {:required "a" :optional "b"} {:required "a"})))
"#;
    let report = Session::default().check_project(
        &[Source {
            path: "app.clj",
            source,
        }],
        Some(MEDLEY),
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn empty_and_open_dictionaries_do_not_establish_callback_types() {
    let source = r#"(ns app (:require [medley.core :as m]))
(defn empty-input {:t/sig '[:-> map?]} []
  (m/map-kv-vals (fn [key value] value) {}))
(defn open-input {:t/sig '[map? :-> map?]} [entries]
  (m/map-kv-vals (fn [key value] value) entries))
"#;
    let report = Session::default().check_project(
        &[Source {
            path: "app.clj",
            source,
        }],
        Some(MEDLEY),
    );
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 4, "{report:#?}");
    for (input, findings) in ["{}", "entries"]
        .into_iter()
        .zip(diagnostics.as_chunks::<2>().0)
    {
        for (part, diagnostic) in ["keys", "values"].into_iter().zip(findings) {
            assert_eq!(diagnostic.code, "PNX9010");
            assert!(diagnostic.message.ends_with(&format!("this map's {part}")));
            assert_eq!(
                &source[diagnostic.span.start.offset..diagnostic.span.end.offset],
                input
            );
        }
    }
}

#[test]
fn exported_dictionary_contracts_specialize_without_the_provider() {
    let provider = Source {
        path: "catalog.clj",
        source: r#"(ns catalog (:require [clojure.spec.alpha :as s]))
(defn label-keys
  {:t/sig '(t/all [(k :< string?) v] [(s/map-of k v) :-> (s/map-of k v)])}
  [entries] entries)
(defn same-type
  {:t/sig '(t/all [t] [(s/map-of t t) :-> (s/map-of t t)])}
  [entries] entries)
"#,
    };
    let mut session = Session::default();
    let export = session.export_externs(&[provider], &[]);
    let edn = export.edn.unwrap_or_else(|| panic!("{:?}", export.report));
    let externs = Source {
        path: "catalog.edn",
        source: &edn,
    };
    let good = r#"(ns app (:require [catalog :as c] [clojure.spec.alpha :as s]))
(defn retain {:t/sig '[:-> (s/map-of #{"row"} nil?)]} [] (c/label-keys {"row" nil}))
(defn same {:t/sig '[:-> (s/map-of string? string?)]} [] (c/same-type {"row" "label"}))
"#;
    let check = |source| {
        Session::default().check_project(
            &[Source {
                path: "app.clj",
                source,
            }],
            Some(externs),
        )
    };
    let report = check(good);
    assert!(report.ok && report.complete, "{report:#?}");
    let bad = good
        .replace("#{\"row\"}", "keyword?")
        .replace("{\"row\" nil}", "{:row nil}")
        .replace("(s/map-of string? string?)", "(s/map-of number? number?)")
        .replace("{\"row\" \"label\"}", "{\"row\" 1}");
    let report = check(&bad);
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 2, "{report:#?}");
    assert!(diagnostics.iter().all(|d| d.code == "PNX2322"
        && d.contract.as_ref().and_then(|c| c.path.as_deref()) == Some("catalog.edn")));
    assert!(
        diagnostics[0]
            .message
            .contains("Bound for type parameter k")
    );
    assert!(diagnostics[1].message.contains("Argument 1"));
}
