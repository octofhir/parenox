use parenox::{Session, Source};

const PROVIDER: Source<'_> = Source {
    path: "config.clj",
    source: r#"
(ns demo.root-config)
(def ^:private defaults {:mode :safe
                         :options [nil false]
                         :targets #{:local :remote}
                         :label "mesh"})
(def setup {:layers [defaults {:copy defaults}]
            :quoted '(configure defaults)})
"#,
};

const CONSUMER: Source<'_> = Source {
    path: "consumer.clj",
    source: r#"
(ns demo.root-consumer (:require [demo.root-config :as config]))
(defn mode {:t/sig '[:-> #{:safe}]} [] (get-in config/setup [:layers 1 :copy :mode]))
(defn disabled {:t/sig '[:-> #{false}]} [] (get-in config/setup [:layers 0 :options 1]))
(defn absent {:t/sig '[:-> nil?]} [] (get-in config/setup [:layers 1 :copy :options 0]))
(defn quoted-name {:t/sig '[:-> symbol?]} [] (nth (:quoted config/setup) 1))
(defn independent {:t/sig '[:-> number?]} [] 1)
"#,
};

#[test]
fn captures_exact_nil_and_false_from_adjacent_roots() {
    let source = r#"
(ns demo.roots)
(def ^:private nothing nil)
;; Reader discards with inert payloads are allowed between the declarations.
#_(unresolved)
(comment (alter-var-root #'nothing (constantly :unused)))
(def missing nothing)
(def that-text "literal #_ and #=")
(def preserved-text that-text)
(def disabled false)
(def ^:private settings {:nested [disabled {:again disabled}]})
(defn absent {:t/sig '[:-> nil?]} [] missing)
(defn preserved {:t/sig '[:-> #{"literal #_ and #="}]} [] preserved-text)
(defn disabled-copy {:t/sig '[:-> #{false}]} [] (get-in settings [:nested 1 :again]))
"#;
    let report = Session::default().check("roots.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn captures_several_roots_through_consecutive_inert_definitions() {
    let provider = Source {
        path: "settings.clj",
        source: r#"(ns reports.settings)
            (def ^:private limit 80)
            (def ^:private layout :text)
            (def ^:private unrelated 'example)
            (comment (alter-var-root #'limit (constantly "unexecuted")))
            (def options {:layout layout :page [limit {:size limit}] :source 'limit})"#,
    };
    let consumer = Source {
        path: "client.clj",
        source: r#"(ns reports.client (:require [reports.settings :as settings]))
            (defn limit {:t/sig '[:-> number?]} [] (get-in settings/options [:page 1 :size]))
            (defn layout {:t/sig '[:-> #{:text}]} [] (:layout settings/options))
            (defn stable {:t/sig '[:-> boolean?]} [] true)"#,
    };
    let mut session = Session::default();
    let original = session.check_project(&[consumer, provider], None);
    assert!(original.ok && original.complete, "{original:#?}");

    let changed = provider.source.replace("limit 80", "limit \"many\"");
    let edited = [
        consumer,
        Source {
            source: &changed,
            ..provider
        },
    ];
    let warm = session.check_project(&edited, None);
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert!(warm.complete);
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("String"));
    assert_eq!(
        &consumer.source[finding.span.start.offset..finding.span.end.offset],
        "(get-in settings/options [:page 1 :size])"
    );
    let cold = Session::default().check_project(&edited, None);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let restored = session.check_project(&[consumer, provider], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");

    let export = session.export_externs(&[provider], &[]);
    let edn = export.edn.unwrap_or_else(|| panic!("{:#?}", export.report));
    let externs = Source {
        path: "settings.edn",
        source: &edn,
    };
    let isolated = Session::default().check_project_with_externs(&[consumer], &[externs]);
    assert!(isolated.ok && isolated.complete, "{isolated:#?}");
}

#[test]
fn a_root_capture_stops_at_evaluated_forms_and_discarded_reader_effects() {
    let source = r#"(ns reports.settings)
        (def ^:private limit 80)
        BARRIER
        (def ^:private layout :text)
        (def options {:layout layout :limit limit})"#;
    for barrier in [
        r#"(def changed (alter-var-root #'limit (constantly "updated")))"#,
        "#_ #custom/reader :can-change-root",
    ] {
        let input = source.replace("BARRIER", barrier);
        let report = Session::default().check("settings.clj", &input);
        assert!(!report.complete, "{report:#?}");
        assert!(
            report.diagnostics.iter().any(|finding| {
                finding.code == "PNX9001"
                    && &input[finding.span.start.offset..finding.span.end.offset]
                        == "{:layout layout :limit limit}"
            }),
            "{report:#?}"
        );
    }
}

#[test]
fn exports_a_public_value_captured_from_a_private_root() {
    let exported = Session::default().export_externs(&[PROVIDER], &[]);
    let snapshot = exported
        .edn
        .unwrap_or_else(|| panic!("{:#?}", exported.report));
    assert!(snapshot.contains("demo.root-config/setup"), "{snapshot}");
    assert!(
        !snapshot.contains("demo.root-config/defaults"),
        "{snapshot}"
    );
    assert!(snapshot.contains("(configure defaults)"), "{snapshot}");
    assert!(snapshot.contains("#{"), "{snapshot}");

    let externs = Source {
        path: "config.edn",
        source: &snapshot,
    };
    let validation = Session::default().validate_externs(&[PROVIDER], &[externs]);
    assert!(validation.ok && validation.complete, "{validation:#?}");

    let mut client = Session::default();
    let valid = client.check_project_with_externs(&[CONSUMER], &[externs]);
    assert!(valid.ok && valid.complete, "{valid:#?}");
    let incompatible = CONSUMER.source.replace("#{:safe}", "#{:other}");
    let rejected = client.check_project_with_externs(
        &[Source {
            source: &incompatible,
            ..CONSUMER
        }],
        &[externs],
    );
    assert!(!rejected.ok && rejected.complete, "{rejected:#?}");
    let [finding] = rejected.files[0].diagnostics.as_slice() else {
        panic!("{rejected:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some(":safe"));
}

#[test]
fn editing_the_captured_root_rechecks_only_consumers_of_its_value() {
    let mut session = Session::default();
    let before = session.check_project(&[CONSUMER, PROVIDER], None);
    assert!(before.ok && before.complete, "{before:#?}");
    let cached = session.check_project(&[CONSUMER, PROVIDER], None);
    assert_eq!(cached.files[0].stats.reused_functions, 5, "{cached:#?}");

    let changed = PROVIDER.source.replace(":safe", ":fast");
    let after = session.check_project(
        &[
            CONSUMER,
            Source {
                source: &changed,
                ..PROVIDER
            },
        ],
        None,
    );
    assert!(!after.ok && after.complete, "{after:#?}");
    let report = &after.files[0];
    assert_eq!(report.stats.checked_functions, 4, "{after:#?}");
    assert_eq!(report.stats.reused_functions, 1, "{after:#?}");
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{after:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some(":fast"));

    let restored = session.check_project(&[CONSUMER, PROVIDER], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn a_later_data_reader_invalidates_an_earlier_root_for_consumers_and_externs() {
    let provider = Source {
        path: "provider.cljc",
        source: r#"(ns demo.reader-roots)
            (def root "before")
            #?(:clj (def stable [#_:change 7]) :cljs nil)
            #?(:cljs #probe/change :inactive)"#,
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns demo.consumer (:require [demo.reader-roots :as p]))
            (defn value {:t/sig '[:-> number?]} [] p/root)
            (defn current {:t/sig '[:-> number?]} [] (first p/stable))"#,
    };
    let mut session = Session::default();
    let before = session.check_project(&[consumer, provider], None);
    let [expectation] = before.files[0].diagnostics.as_slice() else {
        panic!("{before:#?}");
    };
    assert!(before.complete);
    assert_eq!(expectation.code, "PNX2322");
    assert_eq!(
        &consumer.source[expectation.span.start.offset..expectation.span.end.offset],
        "p/root"
    );

    let changed = provider
        .source
        .replace("#_:change", "#_#probe/change :change");
    let edited = Source {
        source: &changed,
        ..provider
    };
    let inputs = [consumer, edited];
    let warm = session.check_project(&inputs, None);
    let cold = Session::default().check_project(&inputs, None);
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert!(!warm.complete);
    assert_eq!(finding.code, "PNX9004", "{warm:#?}");
    assert_eq!(finding.span, expectation.span);
    assert_eq!(warm.files[0].stats.checked_functions, 1, "{warm:#?}");
    assert_eq!(warm.files[0].stats.reused_functions, 1, "{warm:#?}");
    let diagnostics = |report: &parenox::ProjectReport| {
        report
            .files
            .iter()
            .map(|file| serde_json::to_value(&file.diagnostics).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(diagnostics(&warm), diagnostics(&cold));
    let restored = session.check_project(&[consumer, provider], None);
    assert_eq!(diagnostics(&restored), diagnostics(&before));

    let externs = Source {
        path: "literal-roots.edn",
        source: r#"{demo.reader-roots/root {:value "before"}
                    demo.reader-roots/stable {:value [7]}}"#,
    };
    let good = session.validate_externs(&[provider], &[externs]);
    assert!(good.ok && good.complete, "{good:#?}");
    let unverified = session.validate_externs(&[edited], &[externs]);
    let extern_report = unverified
        .files
        .iter()
        .find(|file| file.path == externs.path)
        .unwrap();
    let [finding] = extern_report.diagnostics.as_slice() else {
        panic!("{unverified:#?}");
    };
    assert_eq!(finding.code, "PNX9011");
    assert!(
        finding.message.contains("later data reader"),
        "{finding:#?}"
    );
}

#[test]
fn captures_literal_name_vectors_and_refreshes_their_consumers() {
    let provider = Source {
        path: "tokens.clj",
        source: r#"(ns demo.tokens (:require [wire.tags :as-alias wire]))
            (def ^:private tokens [::wire/first "keep/slash" :wire//])
            (def names (->> tokens (map name) vec))
            (def modifiers [:definition :implementation])
            (def modifier-names (clojure.core/->> modifiers (clojure.core/map clojure.core/name) clojure.core/vec))"#,
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns demo.token-consumer (:require [demo.tokens :as t]))
            (defn check-name {:t/sig '[:-> #{"first"}]} [] (nth t/names 0))
            (defn check-slash {:t/sig '[:-> #{"keep/slash"}]} [] (nth t/names 1))
            (defn check-keyword {:t/sig '[:-> #{"/"}]} [] (nth t/names 2))
            (defn check-modifier {:t/sig '[:-> #{"implementation"}]} [] (nth t/modifier-names 1))"#,
    };
    let mut session = Session::default();
    let baseline = session.check_project(&[consumer, provider], None);
    assert!(baseline.ok && baseline.complete, "{baseline:#?}");

    let changed = provider.source.replace("::wire/first", "::wire/second");
    let inputs = [
        consumer,
        Source {
            source: &changed,
            ..provider
        },
    ];
    let warm = session.check_project(&inputs, None);
    let cold = Session::default().check_project(&inputs, None);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap(),
    );
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("\"second\""));
    let restored = session.check_project(&[consumer, provider], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");

    let exported = session.export_externs(&[provider], &[]);
    let edn = exported
        .edn
        .unwrap_or_else(|| panic!("{:#?}", exported.report));
    assert!(edn.contains(r#""first" "keep/slash" "/""#), "{edn}");
}

#[test]
fn name_vector_capture_requires_proven_core_operators_and_input() {
    for source in [
        "(ns demo.tokens) (defn name [_] \"replaced\") (def names (->> [:original] (map name) vec))",
        "(ns demo.tokens) (defn vec [_] []) (def names (->> [:original] (map name) vec))",
        "(ns demo.tokens) (defmacro ->> [& _] []) (def names (->> [:original] (map name) vec))",
        "(ns demo.tokens) (defn map [& _] []) (def names (->> [:original] (map name) vec))",
        "(ns demo.tokens) (def input [:original]) (def other 0) (def names (->> input (map name) vec))",
        "(ns demo.tokens) (def input [:original]) #_#custom/tag nil (def names (->> input (map name) vec))",
        "(ns demo.tokens) (def names (->> [nil] (map name) vec))",
    ] {
        assert_gap_at_initializer(source, source.rfind("(->>").unwrap());
    }
}

#[test]
fn unsupported_initializer_paths_keep_a_gap_at_the_captured_definition() {
    for (prefix, initializer) in [
        ("(ns root-cases) (def root :ready)", "root-cases/root"),
        (
            "(ns root-cases) (def root :ready) (alter-var-root #'root (constantly :changed))",
            "root",
        ),
        ("(ns root-cases) (def root :ready)", "{root :value}"),
        ("(ns root-cases) (def root :ready)", "#{root}"),
        ("(ns root-cases) (def root :ready)", "(identity root)"),
        ("(ns root-cases) (def root (identity :ready))", "root"),
        ("(ns root-cases) (def ^:dynamic root :ready)", "root"),
        (
            "(ns root-cases) (def ^{:doc (str \"metadata\")} root :ready)",
            "root",
        ),
        (
            "(ns root-cases) (def root :ready) #_#test/rebind :payload",
            "root",
        ),
        ("(def root :ready)", "root"),
    ] {
        let source = format!("{prefix}\n(def snapshot {initializer})");
        let start = source.len() - initializer.len() - 1;
        assert_gap_at_initializer(&source, start);
    }
}

#[test]
fn forward_references_do_not_capture_later_roots() {
    let source = "(ns root-cases)\n(def snapshot root)\n(def root :ready)";
    let start = source.find("(def snapshot root)").unwrap() + "(def snapshot ".len();
    assert_gap_at_initializer(source, start);
}

#[test]
fn a_capture_with_evaluated_metadata_remains_unchecked() {
    let source = r#"
(ns root-cases)
(def root :ready)
(def ^{:doc (str "metadata")} snapshot root)
"#;
    assert_gap_at_initializer(source, source.rfind("root").unwrap());
}

fn assert_gap_at_initializer(source: &str, start: usize) {
    let report = Session::default().check("root-cases.clj", source);
    assert!(!report.complete, "{source}\n{report:#?}");
    assert!(
        report.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "PNX9001" && diagnostic.span.start.offset == start
        }),
        "{source}\n{report:#?}"
    );
}

#[test]
fn ordinary_source_maps_keep_numeric_lookup_proofs_through_edits() {
    let provider = Source {
        path: "status.clj",
        source: r#"
(ns demo.literal-status)
(def status {1 :hit})
(def nested {:status {1 :hit}})
"#,
    };
    let consumer = Source {
        path: "client.clj",
        source: r#"
(ns demo.literal-client (:require [demo.literal-status :as p]))
(defn direct {:t/sig '[:-> #{:hit}]} [] (get p/status 1N :missing))
(defn nested {:t/sig '[:-> #{:hit}]} [] (get-in p/nested [:status 1N] :missing))
(defn independent {:t/sig '[:-> number?]} [] 7)
"#,
    };
    let mut session = Session::default();
    let before = session.check_project(&[consumer, provider], None);
    assert!(before.ok && before.complete, "{before:#?}");

    let changed = provider.source.replace(":hit", ":changed");
    let inputs = [
        consumer,
        Source {
            source: &changed,
            ..provider
        },
    ];
    let warm = session.check_project(&inputs, None);
    let cold = Session::default().check_project(&inputs, None);
    assert!(!warm.ok && warm.complete, "{warm:#?}");
    assert_eq!(warm.files[0].stats.checked_functions, 2);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let findings = &warm.files[0].diagnostics;
    assert_eq!(findings.len(), 2, "{warm:#?}");
    assert!(findings.iter().all(|finding| {
        finding.code == "PNX2322" && finding.actual.as_deref() == Some(":changed")
    }));
    assert_eq!(
        findings
            .iter()
            .map(|finding| &consumer.source[finding.span.start.offset..finding.span.end.offset])
            .collect::<Vec<_>>(),
        [
            "(get p/status 1N :missing)",
            "(get-in p/nested [:status 1N] :missing)",
        ]
    );

    let restored = session.check_project(&[consumer, provider], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn sequence_destructuring_keeps_literal_proofs_in_source_and_exported_edn() {
    let provider = Source {
        path: "provider.clj",
        source: r#"
(ns probe.provider)
(def single '({:nested {1 :hit}}))
(def trailing '(:previous false {:nested {1 :hit}}))
"#,
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"
(ns probe.consumer (:require [probe.provider :as provider]))
(defn single {:t/sig '[:-> #{:hit}]} []
  (let [{:keys [nested]} provider/single] (get nested 1N)))
(defn trailing {:t/sig '[:-> #{:hit}]} []
  (let [{:all opts} provider/trailing] (get (:nested opts) 1N)))
(defn independent {:t/sig '[:-> number?]} [] 7)
"#,
    };
    let mut session = Session::default();
    let initial = session.check_project(&[consumer, provider], None);
    assert!(initial.ok && initial.complete, "{initial:#?}");

    let edited = provider.source.replace(":hit", ":changed");
    let changed = Source {
        source: &edited,
        ..provider
    };
    let warm = session.check_project(&[consumer, changed], None);
    let cold = Session::default().check_project(&[consumer, changed], None);
    assert!(!warm.ok && warm.complete, "{warm:#?}");
    assert_eq!(warm.files[0].stats.checked_functions, 2);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    let diagnostics = &warm.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 2, "{warm:#?}");
    assert!(diagnostics.iter().all(|finding| {
        finding.code == "PNX2322" && finding.actual.as_deref() == Some(":changed")
    }));
    assert_eq!(
        serde_json::to_value(diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    assert!(session.check_project(&[consumer, provider], None).ok);

    let exported = Session::default().export_externs(&[provider], &[]);
    let externs = Source {
        path: "provider.edn",
        source: exported.edn.as_deref().unwrap(),
    };
    let without_source = Session::default().check_project_with_externs(&[consumer], &[externs]);
    assert!(
        without_source.ok && without_source.complete,
        "{without_source:#?}"
    );
}

#[test]
fn explicit_quote_can_initialize_an_adjacent_literal_root() {
    let source = Source {
        path: "explicit-root-quote.clj",
        source: r#"
(ns reader.explicit-root-quote)
(def options (quote [{:nested {1 :hit}}]))
(def copy options)
(defn sample {:t/sig '[:-> #{:hit}]} []
  (get-in copy [0 :nested 1N]))
"#,
    };
    let mut session = Session::default();
    let report = session.check(source.path, source.source);
    assert!(report.ok && report.complete, "{report:#?}");

    let exported = session.export_externs(&[source], &[]);
    let externs = exported
        .edn
        .as_deref()
        .expect("the literal snapshot must export");
    assert!(
        externs.contains("reader.explicit-root-quote/copy {:value [{:nested {1 :hit}}]}"),
        "{externs}"
    );
}

#[test]
fn explicit_root_writes_invalidate_literal_types_across_namespaces() {
    let provider = Source {
        path: "provider.clj",
        source: "(ns provider) (def slot nil) (def untouched nil)",
    };
    let consumer = Source {
        path: "consumer.clj",
        source: "(ns consumer (:require [provider :as p]))
                 (defn run {:t/sig '[:-> t/any]} [] (p/slot 1))
                 (defn other {:t/sig '[:-> t/any]} [] (p/untouched 1))",
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer (:require [provider :as p]))
                 (do (alter-var-root #'p/slot (constantly identity)))
                 '(alter-var-root #'p/untouched (constantly identity))",
    };
    let call_errors = |report: parenox::ProjectReport| {
        report.files[0]
            .diagnostics
            .iter()
            .filter(|finding| finding.code == "PNX2322")
            .map(|finding| finding.span.start.line())
            .collect::<Vec<_>>()
    };
    let mut session = Session::default();
    assert_eq!(
        call_errors(session.check_project(&[consumer, provider], None)),
        [2, 3]
    );
    let with_writer = session.check_project(&[consumer, provider, writer], None);
    assert!(with_writer.files[1].diagnostics.iter().any(|finding| {
        finding.code == "PNX9001" && finding.message.contains("alter-var-root")
    }));
    assert_eq!(call_errors(with_writer), [3]);
    assert_eq!(
        call_errors(session.check_project(&[consumer, provider], None)),
        [2, 3]
    );
}

#[test]
fn arithmetic_initializers_publish_exact_roots_and_invalidate_dependents() {
    let provider = Source {
        path: "limits.clj",
        source: "(ns limits) (def ^:const bytes (* 1024 (inc 99))) (def saved bytes)",
    };
    let consumer = Source {
        path: "reader.clj",
        source: "(ns reader (:require [limits :as limits]))
                 (defn size {:t/sig '[:-> #{true}]} [] (= limits/saved 102400))",
    };
    let mut session = Session::default();
    let report = session.check_project(&[consumer, provider], None);
    assert!(report.ok && report.complete, "{report:#?}");
    let exported = session.export_externs(&[provider], &[]);
    let edn = exported
        .edn
        .as_deref()
        .unwrap_or_else(|| panic!("{exported:#?}"));
    assert!(edn.contains("limits/saved {:value 102400}"), "{edn}");

    let changed = provider.source.replace("(inc 99)", "(- 101 2)");
    let report = session.check_project(
        &[
            consumer,
            Source {
                source: &changed,
                ..provider
            },
        ],
        None,
    );
    let [finding] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("false"), "{finding:#?}");
}

#[test]
fn arithmetic_initializers_leave_overflow_and_shadowed_core_calls_unchecked() {
    for (prefix, initializer) in [
        ("", "(inc 9223372036854775807)"),
        ("(defn * [& xs] :shadowed)", "(* 1024 100)"),
        ("(defn + [& xs] :shadowed)", "(* (+ 1 2) 3)"),
        ("", "(inc 3 4)"),
    ] {
        let source = format!("(ns limits) {prefix} (def bytes {initializer})");
        let report = Session::default().check("limits.clj", &source);
        assert!(
            report.diagnostics.iter().any(|finding| {
                finding.code == "PNX9001"
                    && &source[finding.span.start.offset..finding.span.end.offset] == initializer
            }),
            "{report:#?}"
        );
    }
}

#[test]
fn platform_long_initializers_track_competing_namespaces_and_export_as_values() {
    let reader = Source {
        path: "platform-root.clj",
        source: r#"
(ns demo.platform-root)
(def ^:const max-size Long/MAX_VALUE)
(def ^:const min-size java.lang.Long/MIN_VALUE)
(defn bounds {:t/sig '[:-> #{true}]} []
  (and (= max-size 9223372036854775807)
       (= min-size -9223372036854775808)))
"#,
    };
    let mut session = Session::default();
    let initial = session.check_project(&[reader], None);
    assert!(initial.ok && initial.complete, "{initial:#?}");

    let competing = Source {
        path: "long.clj",
        source: "(ns Long) (def MAX_VALUE :shadowing-var)",
    };
    let edited_inputs = [reader, competing];
    let warm = session.check_project(&edited_inputs, None);
    let cold = Session::default().check_project(&edited_inputs, None);
    assert!(!warm.ok && !warm.complete, "{warm:#?}");
    let diagnostics = &warm.files[0].diagnostics;
    let gap = diagnostics
        .iter()
        .find(|finding| finding.code == "PNX9001")
        .unwrap();
    assert_eq!(
        &reader.source[gap.span.start.offset..gap.span.end.offset],
        "Long/MAX_VALUE"
    );
    assert_eq!(
        serde_json::to_value(diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let restored = session.check_project(&[reader], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");

    let exported = session.export_externs(&[reader], &[]);
    let externs = exported.edn.as_deref().expect("constant roots must export");
    assert!(externs.contains("demo.platform-root/max-size {:value 9223372036854775807}"));
    assert!(externs.contains("demo.platform-root/min-size {:value -9223372036854775808}"));
}

#[test]
fn adjacent_aliases_keep_folded_platform_roots_and_export_their_values() {
    let source = Source {
        path: "adjacent-folded-root.clj",
        source: r#"
(ns reader.adjacent-folded-root)
(def ^:const earliest Long/MIN_VALUE)
(def saved earliest)
(def forwarded saved)
(defn matches-jvm {:t/sig '[:-> #{true}]} []
  (= forwarded -9223372036854775808))
"#,
    };
    let mut session = Session::default();
    let checked = session.check(source.path, source.source);
    assert!(checked.ok && checked.complete, "{checked:#?}");
    let exported = session.export_externs(&[source], &[]);
    let edn = exported
        .edn
        .as_deref()
        .unwrap_or_else(|| panic!("{exported:#?}"));
    for name in ["earliest", "saved", "forwarded"] {
        assert!(
            edn.contains(&format!(
                "reader.adjacent-folded-root/{name} {{:value -9223372036854775808}}"
            )),
            "{edn}"
        );
    }
}

#[test]
fn structural_initializers_reuse_proven_roots_across_inert_declarations() {
    let provider = Source {
        path: "shapes.clj",
        source: r#"(ns demo.shapes)
(def ^:private id-field [:id :keyword])
(defn pass-through [value] value)
(def ^:private title-field [:title :string])
(def schema [:map id-field title-field])
(def envelope {:schema schema})"#,
    };
    let consumer = Source {
        path: "client.clj",
        source: r#"(ns demo.client (:require [demo.shapes :as shapes]))
(defn field-name {:t/sig '[:-> #{:id}]} []
  (first (nth (:schema shapes/envelope) 1)))
(defn fixed {:t/sig '[:-> string?]} [] "fixed")"#,
    };
    let mut session = Session::default().with_unannotated_bodies(true);
    let ready = session.check_project(&[provider, consumer], None);
    assert!(ready.files[1].diagnostics.is_empty(), "{ready:#?}");
    let changed = provider
        .source
        .replace("[:id :keyword]", "[:code :keyword]");
    let edited = Source {
        source: &changed,
        ..provider
    };
    let warm = session.check_project(&[edited, consumer], None);
    let cold = Session::default()
        .with_unannotated_bodies(true)
        .check_project(&[edited, consumer], None);
    assert_eq!(
        serde_json::to_value(&warm.files[1].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[1].diagnostics).unwrap()
    );
    let [error] = warm.files[1].diagnostics.as_slice() else {
        panic!("{warm:#?}")
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some(":code"));
    assert_eq!(warm.files[1].stats.reused_functions, 1);

    let opaque = provider.source.replace(
        "(defn pass-through",
        "(def opaque-effect (read-line))\n(defn pass-through",
    );
    let report = session.check(provider.path, &opaque);
    assert!(
        report.diagnostics.iter().any(|finding| {
            let span = finding.span;
            finding.code == "PNX9001"
                && &opaque[span.start.offset..span.end.offset] == "[:map id-field title-field]"
        }),
        "{report:#?}"
    );
}

#[test]
fn concatenated_roots_preserve_exact_strings_and_recheck_consumers() {
    let provider = Source {
        path: "labels.clj",
        source: r#"(ns demo.labels)
(def ^:private prefix "/v1")
(def separator nil)
(def ^:private segment (str prefix separator "/jobs"))
(def endpoint (str segment "/" ::ready))"#,
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"(ns demo.consumer (:require [demo.labels :as labels]))
(defn current {:t/sig '[:-> #{"/v1/jobs/:demo.labels/ready"}]} [] labels/endpoint)
(defn unchanged {:t/sig '[:-> string?]} [] "fixed")"#,
    };
    let mut session = Session::default();
    let original = session.check_project(&[consumer, provider], None);
    assert!(original.ok && original.complete, "{original:#?}");
    let exported = session.export_externs(&[provider], &[]).edn.unwrap();
    assert!(exported.contains(r#"demo.labels/endpoint {:value "/v1/jobs/:demo.labels/ready"}"#));

    let changed = provider.source.replace("/v1", "/v2");
    let edited = Source {
        source: &changed,
        ..provider
    };
    let warm = session.check_project(&[consumer, edited], None);
    let cold = Session::default().check_project(&[consumer, edited], None);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap(),
    );
    let [error] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    let span = error.span;
    assert_eq!(error.code, "PNX2322");
    assert_eq!(
        &consumer.source[span.start.offset..span.end.offset],
        "labels/endpoint"
    );
    assert_eq!(warm.stats.reused_functions, 1);

    for source in [
        provider
            .source
            .replace("^:private prefix", "^:dynamic prefix"),
        provider.source.replace(
            "(def separator",
            "(defn str [& _] \"replaced\")\n(def separator",
        ),
        provider
            .source
            .replace("(def separator", "(declare prefix)\n(def separator"),
        provider.source.replace(
            "(def endpoint",
            "(alter-var-root #'segment (constantly \"changed\"))\n(def endpoint",
        ),
    ] {
        let report = session.check(provider.path, &source);
        assert!(
            report.diagnostics.iter().any(|finding| {
                let span = finding.span;
                finding.code == "PNX9001"
                    && &source[span.start.offset..span.end.offset] == "(str segment \"/\" ::ready)"
            }),
            "{report:#?}"
        );
    }
    let restored = session.check_project(&[consumer, provider], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn concatenated_initializers_fold_fixed_arithmetic_and_jvm_string_lengths() {
    let source = r#"(ns demo.offsets)
(def ^:private separator "😀!")
(def label (str "offset=" (inc (count separator)) "/" (- (count "👍") 1) "/" 7))
(defn read-label {:t/sig '[:-> #{"offset=4/1/7"}]} [] label)"#;
    let mut session = Session::default();
    let good = session.check("offsets.clj", source);
    assert!(good.ok && good.complete, "{good:#?}");

    let edited = source.replace("😀!", "!");
    let broken = session.check("offsets.clj", &edited);
    let [finding] = broken.diagnostics.as_slice() else {
        panic!("{broken:#?}")
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("\"offset=2/1/7\""));
    assert_eq!(
        &edited[finding.span.start.offset..finding.span.end.offset],
        "label",
    );
    for opaque in [
        source.replace("\"😀!\"", "(read-line)"),
        source.replace("(def label", "(defn count [_] 0)\n(def label"),
        source.replace("(inc (count separator))", "(inc 9223372036854775807)"),
    ] {
        let report = session.check("offsets.clj", &opaque);
        assert!(
            report.diagnostics.iter().any(|finding| {
                finding.code == "PNX9001"
                    && opaque[finding.span.start.offset..finding.span.end.offset]
                        .starts_with("(str ")
            }),
            "{report:#?}"
        );
    }
}

#[test]
fn a_proven_platform_alias_keeps_later_initializer_folds_available() {
    let source = Source {
        path: "folded-prefix.clj",
        source: r#"
(ns reader.folded-prefix)
(def ^:const min-value Long/MIN_VALUE)
(def saved-min min-value)
(def ^:const max-value Long/MAX_VALUE)
(def label (str "min" "max"))
(defn matches-jvm {:t/sig '[:-> #{true}]} []
  (= max-value 9223372036854775807))
(defn folded-label {:t/sig '[:-> #{"minmax"}]} [] label)"#,
    };
    let mut session = Session::default();
    let original = session.check(source.path, source.source);
    assert!(original.ok && original.complete, "{original:#?}");

    let opaque = source.source.replace(
        "(def saved-min min-value)",
        "(def saved-min (identity min-value))",
    );
    let warm = session.check(source.path, &opaque);
    let cold = Session::default().check(source.path, &opaque);
    assert_eq!(
        serde_json::to_value(&warm.diagnostics).unwrap(),
        serde_json::to_value(&cold.diagnostics).unwrap()
    );
    assert!(!warm.complete, "{warm:#?}");
    assert!(
        warm.diagnostics.iter().any(|finding| {
            finding.code == "PNX9001"
                && &opaque[finding.span.start.offset..finding.span.end.offset] == "Long/MAX_VALUE"
        }),
        "{warm:#?}"
    );

    let reverted = session.check(source.path, source.source);
    assert!(reverted.ok && reverted.complete, "{reverted:#?}");
    let exported = session.export_externs(&[source], &[]);
    let edn = exported
        .edn
        .unwrap_or_else(|| panic!("{:#?}", exported.report));
    assert!(edn.contains("reader.folded-prefix/max-value {:value 9223372036854775807}"));
    assert!(edn.contains("reader.folded-prefix/label {:value \"minmax\"}"));
}

#[test]
fn bare_alias_chains_preserve_a_shared_literal_value_and_its_edn() {
    let provider = Source {
        path: "threading.clj",
        source: r#"(ns demo.threading)
(def ^:private first-ops #{'-> 'some->})
(def saved first-ops)
(def exported saved)"#,
    };
    let consumer = Source {
        path: "use_threading.clj",
        source: r#"(ns demo.use-threading (:require [demo.threading :as t]))
(defn accepts-first {:t/sig '[:-> #{true}]} [] (contains? t/exported '->))
(defn unchanged {:t/sig '[:-> string?]} [] "fixed")"#,
    };
    let mut session = Session::default();
    let first = session.check_project(&[consumer, provider], None);
    assert!(first.ok && first.complete, "{first:#?}");

    let changed = provider.source.replace("'-> ", "'->> ");
    let edited = Source {
        source: &changed,
        ..provider
    };
    let warm = session.check_project(&[consumer, edited], None);
    let cold = Session::default().check_project(&[consumer, edited], None);
    assert!(!warm.ok && warm.complete, "{warm:#?}");
    assert_eq!(warm.stats.checked_functions, 1);
    assert_eq!(warm.stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert_eq!(finding.actual.as_deref(), Some("false"));
    let reverted = session.check_project(&[consumer, provider], None);
    assert!(reverted.ok && reverted.complete, "{reverted:#?}");

    let exported = session.export_externs(&[provider], &[]);
    let edn = exported
        .edn
        .unwrap_or_else(|| panic!("{:#?}", exported.report));
    assert!(edn.contains("demo.threading/exported {:value #{-> some->}}"));
    let consumed = Session::default().check_project_with_externs(
        &[consumer],
        &[Source {
            path: "threading.edn",
            source: &edn,
        }],
    );
    assert!(consumed.ok && consumed.complete, "{consumed:#?}");
}

#[test]
fn literal_set_unions_use_the_standard_namespace_and_export_as_data() {
    let source = Source {
        path: "ops.clj",
        source: r#"(ns demo.ops (:require [clojure.set :as set]))
(def common '#{defn def deftest})
(def forbidden (set/union common '#{if deftest :import}))
(def first-ops #{'-> 'some->})
(def last-ops #{'->> 'some->>})
(def operators (set/union first-ops last-ops))
(defn has-import? {:t/sig '[:-> #{true}]} [] (contains? forbidden :import))
(defn has-last? {:t/sig '[:-> #{true}]} [] (contains? operators 'some->>))"#,
    };
    let mut session = Session::default();
    let ready = session.check_project(&[source], None);
    assert!(ready.ok && ready.complete, "{ready:#?}");
    let edn = session.export_externs(&[source], &[]).edn.unwrap();
    assert!(edn.contains("demo.ops/forbidden {:value #{:import def defn deftest if}}"));
    assert!(edn.contains("demo.ops/operators {:value #{-> ->> some-> some->>}}"));

    let competing = Source {
        path: "set.clj",
        source: "(ns clojure.set) (defn union {:t/sig '[any? any? :-> any?]} [x y] #{})",
    };
    let warm = session.check_project(&[source, competing], None);
    let cold = Session::default().check_project(&[source, competing], None);
    assert!(!warm.complete, "{warm:#?}");
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    assert!(
        warm.files[0].diagnostics.iter().any(|finding| {
            finding.code == "PNX9001"
                && finding.span.start.line() == 3
                && &source.source[finding.span.start.offset..finding.span.end.offset] == "set/union"
                && finding
                    .contract
                    .as_ref()
                    .is_some_and(|origin| origin.name == "clojure.set/union")
        }),
        "{warm:#?}"
    );
    let restored = session.check_project(&[source], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");

    let changed = source.source.replace(
        "(def operators",
        "(alter-var-root #'last-ops (constantly #{}))\n(def operators",
    );
    let report = session.check(source.path, &changed);
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.code == "PNX9001"
                && &changed[finding.span.start.offset..finding.span.end.offset]
                    == "(set/union first-ops last-ops)"
        }),
        "{report:#?}"
    );

    let numeric =
        "(ns demo.ops (:require [clojure.set :as set])) (def values (set/union #{1/2} #{1}))";
    let report = session.check("numeric.clj", numeric);
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.code == "PNX9001"
                && &numeric[finding.span.start.offset..finding.span.end.offset]
                    == "(set/union #{1/2} #{1})"
        }),
        "{report:#?}"
    );
}

#[test]
fn variadic_set_unions_recheck_members_and_keep_mixed_numeric_classes_unchecked() {
    let provider = Source {
        path: "sets.clj",
        source: r#"(ns demo.literal-sets (:require [clojure.set :as set]))
(def config #{1N :root})
(def empty-set (set/union))
(def alias-set (set/union #{:one}))
(def combined (set/union config #{1N :middle false} #{1N :last nil}))"#,
    };
    let consumer = Source {
        path: "use_sets.clj",
        source: r#"(ns demo.use-sets (:require [demo.literal-sets :as options]))
(defn empty-union {:t/sig '[:-> #{true}]} [] (empty? options/empty-set))
(defn one-union {:t/sig '[:-> #{true}]} [] (contains? options/alias-set :one))
(defn has-last {:t/sig '[:-> #{true}]} [] (contains? options/combined :last))
(defn keeps-class {:t/sig '[:-> #{false}]} [] (int? (get options/combined 1)))"#,
    };
    let mut session = Session::default();
    let ready = session.check_project(&[provider, consumer], None);
    assert!(ready.ok && ready.complete, "{ready:#?}");
    let exported = session.export_externs(&[provider], &[]).edn.unwrap();
    assert!(
        exported
            .contains("demo.literal-sets/combined {:value #{1N :last :middle :root false nil}}")
    );

    let changed = provider.source.replace(":last nil", ":edited nil");
    let edited = Source {
        source: &changed,
        ..provider
    };
    let report = session.check_project(&[edited, consumer], None);
    let [error] = report.files[1].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("false"));
    assert_eq!(report.stats.checked_functions, 2);
    assert_eq!(report.stats.reused_functions, 2);

    let mixed = provider.source.replace("#{1N :last nil}", "#{1 :last nil}");
    let mixed_source = Source {
        source: &mixed,
        ..provider
    };
    let general_consumer = consumer.source.replace("#{false}", "boolean?");
    let unchecked = session.check_project(
        &[
            mixed_source,
            Source {
                source: &general_consumer,
                ..consumer
            },
        ],
        None,
    );
    assert!(
        unchecked.files[0].diagnostics.iter().any(|finding| {
            let span = finding.span;
            finding.code == "PNX9001"
                && &mixed[span.start.offset..span.end.offset]
                    == "(set/union config #{1N :middle false} #{1 :last nil})"
        }),
        "{unchecked:#?}"
    );
    let [gap] = unchecked.files[1].diagnostics.as_slice() else {
        panic!("{unchecked:#?}");
    };
    assert_eq!(gap.code, "PNX9004");

    let writer = Source {
        path: "mutator.clj",
        source: "(ns demo.mutator (:require [demo.literal-sets :as options]))
                 (alter-var-root #'options/config (constantly #{}))",
    };
    let edited = session.check_project(&[provider, consumer, writer], None);
    assert!(
        edited.files[0].diagnostics.iter().any(|finding| {
            let span = finding.span;
            finding.code == "PNX9001"
                && &provider.source[span.start.offset..span.end.offset]
                    == "(set/union config #{1N :middle false} #{1N :last nil})"
        }),
        "{edited:#?}"
    );
    let restored = session.check_project(&[provider, consumer], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn numeric_set_unions_keep_the_stored_object_from_the_selected_input() {
    let provider = Source {
        path: "numeric.clj",
        source: r#"(ns demo.numeric (:require [clojure.set :as set]))
(def larger-right (set/union #{1N} #{1 :extra}))
(def larger-left (set/union #{1N :extra} #{1}))
(def left-tie (set/union #{1N} #{1}))"#,
    };
    let consumer = Source {
        path: "uses.clj",
        source: r#"(ns demo.uses (:require [demo.numeric :as n] [clojure.spec.alpha :as s]))
(defn chosen {:t/sig '[:-> #{true}]} [] (int? (get n/larger-right 1N)))
(defn unchanged {:t/sig '[:-> (s/tuple #{false} #{false})]} []
  [(int? (get n/larger-left 1)) (int? (get n/left-tie 1))])"#,
    };
    let mut session = Session::default();
    let original = session.check_project(&[consumer, provider], None);
    assert!(original.ok && original.complete, "{original:#?}");

    let changed = provider
        .source
        .replace("#{1N} #{1 :extra}", "#{1N :extra} #{1}");
    let edited = Source {
        source: &changed,
        ..provider
    };
    let warm = session.check_project(&[consumer, edited], None);
    let cold = Session::default().check_project(&[consumer, edited], None);
    assert!(!warm.ok && warm.complete, "{warm:#?}");
    assert_eq!(warm.stats.checked_functions, 1);
    assert_eq!(warm.stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("false"));
    assert_eq!(
        &consumer.source[finding.span.start.offset..finding.span.end.offset],
        "(int? (get n/larger-right 1N))"
    );

    let restored = session.check_project(&[consumer, provider], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
    let edn = session.export_externs(&[provider], &[]).edn.unwrap();
    assert!(edn.contains("demo.numeric/larger-right {:value #{1 :extra}}"));
    assert!(edn.contains("demo.numeric/larger-left {:value #{1N :extra}}"));
    assert!(edn.contains("demo.numeric/left-tie {:value #{1N}}"));
    let report = Session::default().check_project_with_externs(
        &[consumer],
        &[Source {
            path: "numeric.edn",
            source: &edn,
        }],
    );
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
fn an_inert_bare_alias_keeps_later_source_folds_available() {
    let source = r#"(ns demo.folded-alias (:require [clojure.set :as set]))
(def base #{:base})
(def copied base)
(def combined (set/union base #{:more}))
(def label (str "base" "more"))
(defn required-entry {:t/sig '[:-> #{true}]} [] (contains? combined :more))
(defn folded-name {:t/sig '[:-> #{"basemore"}]} [] label)"#;
    let mut session = Session::default();
    let report = session.check("folded-alias.clj", source);
    assert!(report.ok && report.complete, "{report:#?}");

    let changed = source.replace("(def copied base)", "(def copied (identity base))");
    let report = session.check("folded-alias.clj", &changed);
    assert!(
        report.diagnostics.iter().any(|finding| {
            finding.code == "PNX9001"
                && &changed[finding.span.start.offset..finding.span.end.offset]
                    == "(set/union base #{:more})"
        }),
        "{report:#?}"
    );
}

#[test]
fn literal_set_evidence_is_cached_and_transferred_through_edn() {
    let provider = Source {
        path: "provider.clj",
        source: r#"
(ns proof.provider)
(def members #{1 2})
"#,
    };
    let consumer = Source {
        path: "consumer.clj",
        source: r#"
(ns proof.consumer (:require [proof.provider :as provider]))
(defn seen? {:t/sig '[:-> #{true}]} [] (contains? provider/members 1N))
(defn unrelated {:t/sig '[:-> number?]} [] 7)
"#,
    };
    let mut session = Session::default();
    let initial = session.check_project(&[consumer, provider], None);
    assert!(initial.ok && initial.complete, "{initial:#?}");

    let reordered = provider.source.replace("#{1 2}", "#{2 1}");
    let equivalent = Source {
        source: &reordered,
        ..provider
    };
    let same = session.check_project(&[consumer, equivalent], None);
    assert!(same.ok && same.complete, "{same:#?}");
    assert_eq!(same.files[0].stats.reused_functions, 2);

    let shifted = provider.source.replace("#{1 2}", "#{2 3}");
    let changed = Source {
        source: &shifted,
        ..provider
    };
    let edited = [consumer, changed];
    let warm = session.check_project(&edited, None);
    let cold = Session::default().check_project(&edited, None);
    assert!(!warm.ok && warm.complete, "{warm:#?}");
    assert_eq!(warm.files[0].stats.checked_functions, 1);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    let [finding] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("false"));
    assert_eq!(
        &consumer.source[finding.span.start.offset..finding.span.end.offset],
        "(contains? provider/members 1N)"
    );
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    assert!(session.check_project(&[consumer, provider], None).ok);

    let exported = session.export_externs(&[provider], &[]);
    let externs = Source {
        path: "provider.edn",
        source: exported.edn.as_deref().unwrap(),
    };
    let mut imported = Session::default();
    let initial = imported.check_project_with_externs(&[consumer], &[externs]);
    assert!(initial.ok && initial.complete, "{initial:#?}");
    let shifted = externs.source.replace("#{1 2}", "#{2 3}");
    let changed = Source {
        source: &shifted,
        ..externs
    };
    let warm = imported.check_project_with_externs(&[consumer], &[changed]);
    let cold = Session::default().check_project_with_externs(&[consumer], &[changed]);
    assert!(!warm.ok && warm.complete, "{warm:#?}");
    assert_eq!(warm.files[0].stats.checked_functions, 1);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    assert!(
        imported
            .check_project_with_externs(&[consumer], &[externs])
            .ok
    );
}
#[test]
fn contracted_factory_initializers_check_calls_and_track_warm_edits() {
    let source = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [demo.factory :as f]))
(def seed 42)
(def render (f/builder seed))
(def rejected (f/builder "wrong"))
(def unchecked (f/builder (read-line)))
(defn use-render {:t/sig '[:-> number?]} [] (render "ready"))
(defn independent {:t/sig '[:-> string?]} [] "ok")"#,
    };
    let externs = Source {
        path: "factory.edn",
        source: "{demo.factory/builder [number? :-> (clojure.spec.alpha/fspec :args (clojure.spec.alpha/cat :name string?) :ret number?)]}",
    };
    let mut session = Session::default();
    let first = session.check_project(&[source], Some(externs));
    let findings = &first.files[0].diagnostics;
    assert_eq!(
        findings
            .iter()
            .filter(|finding| finding.severity == "error")
            .count(),
        1,
        "{first:#?}"
    );
    let mismatch = findings
        .iter()
        .find(|finding| finding.code == "PNX2322")
        .unwrap();
    assert_eq!(
        &source.source[mismatch.span.start.offset..mismatch.span.end.offset],
        "\"wrong\""
    );
    assert!(findings.iter().any(|finding| {
        finding.span.start.line() == 5 && finding.message.contains("literal initializer")
    }));

    let updated = externs.source.replace(":name string?", ":name number?");
    let updated = Source {
        source: &updated,
        ..externs
    };
    let warm = session.check_project(&[source], Some(updated));
    let cold = Session::default().check_project(&[source], Some(updated));
    assert_eq!(warm.files[0].stats.checked_functions, 1);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let mismatch = warm.files[0]
        .diagnostics
        .iter()
        .find(|finding| finding.code == "PNX2322" && finding.span.start.line() == 6)
        .unwrap();
    assert_eq!(
        mismatch.contract.as_ref().unwrap().name,
        "demo.factory/builder"
    );
    assert_eq!(
        &source.source[mismatch.span.start.offset..mismatch.span.end.offset],
        "\"ready\""
    );
}

#[test]
fn factory_initializers_preserve_unknown_inputs_and_external_root_replacements() {
    let source = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [demo.factory :as f]))
(def raw (read-line))
(def unknown (f/build raw))
(def known (f/build 42))
(defn call-known {:t/sig '[:-> nil?]} [] (known))"#,
    };
    let externs = Source {
        path: "factory.edn",
        source: "{demo.factory/build [number? :-> (clojure.spec.alpha/fspec :args (clojure.spec.alpha/cat :input string?) :ret nil?)]}",
    };
    let mut session = Session::default();
    let initial = session.check_project(&[source], Some(externs));
    let errors = &initial.files[0].diagnostics;
    assert!(
        errors
            .iter()
            .any(|finding| { finding.span.start.line() == 3 && finding.code == "PNX9004" }),
        "{initial:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|finding| { finding.span.start.line() == 5 && finding.code == "PNX2554" }),
        "{initial:#?}"
    );

    let mutation = Source {
        path: "mutation.clj",
        source: r#"(ns mutation (:require [demo.factory :as f]))
(alter-var-root #'f/build (constantly (constantly (constantly nil))))"#,
    };
    let files = [source, mutation];
    let warm = session.check_project(&files, Some(externs));
    let cold = Session::default().check_project(&files, Some(externs));
    assert!(!warm.files[0].complete);
    assert!(
        warm.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2554")
    );
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
}

#[test]
fn contracted_initializers_check_later_edits_to_qualified_arguments() {
    let source = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [catalog :as c] [vendor.settings :as settings]))
(def options (settings/paginate c/page-size))
(defn first-page {:t/sig '[:-> #{:first}]} [] (:position options))
(defn independent {:t/sig '[:-> #{:stable}]} [] :stable)"#,
    };
    let catalog = Source {
        path: "catalog.clj",
        source: "(ns catalog) (def page-size 25)",
    };
    let bad = Source {
        source: "(ns catalog) (def page-size false)",
        ..catalog
    };
    let opaque = Source {
        source: "(ns catalog) (def page-size (read-line))",
        ..catalog
    };
    let declaration = Source {
        path: "settings.edn",
        source: "{vendor.settings/paginate [number? :-> {:position #{:first}}]}",
    };
    let mut session = Session::default();
    let original = session.check_project(&[source, catalog], Some(declaration));
    let [effects] = original.files[0].diagnostics.as_slice() else {
        panic!("{original:#?}");
    };
    assert!(!original.complete, "{original:#?}");
    assert_eq!(effects.severity, "warning");
    assert_eq!(effects.code, "PNX9001");
    assert!(effects.message.contains("Load-time effects"));

    let edited = session.check_project(&[source, bad], Some(declaration));
    let [error] = edited.files[0].diagnostics.as_slice() else {
        panic!("{edited:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("false"));
    assert_eq!(
        error.contract.as_ref().unwrap().name,
        "vendor.settings/paginate"
    );
    assert_eq!(edited.files[0].stats.checked_functions, 1);
    assert_eq!(edited.files[0].stats.reused_functions, 1);
    let argument = &source.source[error.span.start.offset..error.span.end.offset];
    assert_eq!(argument, "c/page-size");

    let unknown = session.check_project(&[source, opaque], Some(declaration));
    let [gap] = unknown.files[0].diagnostics.as_slice() else {
        panic!("{unknown:#?}");
    };
    assert!(!unknown.complete, "{unknown:#?}");
    assert_eq!(gap.severity, "warning");
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &source.source[gap.span.start.offset..gap.span.end.offset],
        argument
    );
    let restored = session.check_project(&[source, catalog], Some(declaration));
    assert!(!restored.complete, "{restored:#?}");
    assert_eq!(restored.files[0].diagnostics[0].message, effects.message);
}

#[test]
fn contracted_data_initializers_preserve_map_fields_across_namespaces() {
    let options = Source {
        path: "options.clj",
        source: r#"(ns options (:require [demo.settings :as settings]))
(def page-size 42)
(def ui (settings/fetch page-size))
(def rejected (settings/fetch false))
(def dynamic-input (settings/fetch (read-line)))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [options :as options]))
(defn status {:t/sig '[:-> #{:ready}]} [] (:status options/ui))
(defn independent {:t/sig '[:-> #{:other}]} [] :other)"#,
    };
    let declared = "{demo.settings/fetch [number? :-> {:status #{:ready} :enabled #{false}}]}";
    let updated = declared.replace(":ready", ":pending");
    let mut session = Session::default();
    for (signature, stale) in [(declared, false), (&updated, true), (declared, false)] {
        let externs = Source {
            path: "settings.edn",
            source: signature,
        };
        let report = session.check_project(&[app, options], Some(externs));
        let errors = report.files[0]
            .diagnostics
            .iter()
            .filter(|d| d.severity == "error")
            .collect::<Vec<_>>();
        if stale {
            let [finding] = errors.as_slice() else {
                panic!("{report:#?}");
            };
            assert_eq!(finding.code, "PNX2322");
            assert_eq!(finding.actual.as_deref(), Some(":pending"));
            assert!(
                finding
                    .notes
                    .iter()
                    .any(|note| note.contains("settings.edn"))
            );
            assert_eq!(report.files[0].stats.checked_functions, 1);
            assert_eq!(report.files[0].stats.reused_functions, 1);
        } else {
            assert!(errors.is_empty(), "{report:#?}");
        }
        let errors = &report.files[1].diagnostics;
        assert!(
            errors.iter().any(|d| {
                d.code == "PNX2322"
                    && &options.source[d.span.start.offset..d.span.end.offset] == "false"
                    && d.contract
                        .as_ref()
                        .is_some_and(|origin| origin.name == "demo.settings/fetch")
            }),
            "{report:#?}"
        );
        assert!(
            errors.iter().any(|d| {
                d.code == "PNX9001"
                    && d.span.start.line() == 5
                    && d.message.contains("literal initializer")
            }),
            "{report:#?}"
        );
        assert!(
            errors.iter().any(|d| {
                d.code == "PNX9001"
                    && d.span.start.line() == 3
                    && d.message.contains("Load-time effects")
            }),
            "{report:#?}"
        );
    }
}

#[test]
fn atom_roots_carry_reference_type_across_namespaces_and_root_writes() {
    let producer = Source {
        path: "storage.clj",
        source: r#"(ns storage)
(def state (atom {:enabled false}))
(def exposed state)
(def opaque (atom (read-line)))
(def options (atom {} :validator map?))"#,
    };
    let app = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [storage :as store]))
(defn register {:t/sig '[:-> t/any]} [] (add-watch store/exposed :listener (fn [a b c] nil)))
(defn independent {:t/sig '[:-> #{:other}]} [] :other)"#,
    };
    let mutation = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/atom (constantly (constantly nil)))",
    };
    let mut session = Session::default();
    let run = |session: &mut Session, files: &[Source<'_>], proven: bool| {
        let report = session.check_project(files, None);
        let [finding] = report.files[0].diagnostics.as_slice() else {
            panic!("{report:#?}");
        };
        if proven {
            assert_eq!(finding.code, "PNX2554");
            assert!(finding.message.contains("4 arguments"));
            assert_eq!(
                &app.source[finding.span.start.offset..finding.span.end.offset],
                "(fn [a b c] nil)"
            );
        } else {
            assert_eq!(finding.code, "PNX9001");
            assert!(finding.message.contains("Cannot prove"));
            assert_eq!(report.files[0].stats.checked_functions, 1);
            assert_eq!(report.files[0].stats.reused_functions, 1);
        }
        report
    };
    let initial = run(&mut session, &[app, producer], true);
    assert_eq!(
        initial.files[1]
            .diagnostics
            .iter()
            .map(|d| (d.code.as_str(), d.span.start.line()))
            .collect::<Vec<_>>(),
        [("PNX9001", 4), ("PNX9001", 5)],
        "{initial:#?}"
    );
    run(&mut session, &[app, producer, mutation], false);
    run(&mut session, &[app, producer], true);
}

#[test]
fn constant_function_roots_preserve_returned_shapes_and_variadic_calls() {
    let provider = Source {
        path: "library.clj",
        source: r#"(ns library)
(def default-options (constantly {:status :ready :enabled false}))
(def options default-options)
(def opaque (constantly (read-line)))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [library :as lib]))
(defn status {:t/sig '[:-> #{:ready}]} [] (:status (apply lib/options [42 false])))
(defn rejected {:t/sig '[:-> #{true}]} [] (:enabled (lib/options)))"#,
    };
    let change = Source {
        path: "startup.clj",
        source: r#"(ns startup)
(alter-var-root #'clojure.core/constantly (fn [_] identity))"#,
    };
    let mut session = Session::default();
    let initial = session.check_project(&[app, provider], None);
    let [finding] = initial.files[0].diagnostics.as_slice() else {
        panic!("{initial:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("false"));
    assert_eq!(finding.span.start.line(), 3);
    let [gap] = initial.files[1].diagnostics.as_slice() else {
        panic!("{initial:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.span.start.line(), 4);
    let after = session.check_project(&[app, provider, change], None);
    assert!(
        after.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322"),
        "{after:#?}"
    );
    let restored = session.check_project(&[app, provider], None);
    assert_eq!(
        restored.files[0].diagnostics[0].actual.as_deref(),
        Some("false")
    );
}

#[test]
fn qualified_var_initializers_copy_loaded_types_and_follow_provider_changes() {
    let catalog = Source {
        path: "catalog.clj",
        source: r#"(ns catalog)
(def config {:enabled false :values [0 false]})
(defn label {:t/sig '[string? :-> string?]} [text] text)
(def runtime (read-line))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [catalog :as catalog]))
(def options catalog/config)
(def name-of catalog/label)
(def unset catalog/runtime)
(defn flag {:t/sig '[:-> #{false}]} [] (:enabled options))
(defn position {:t/sig '[:-> #{false}]} [] (peek (:values options)))
(defn invalid {:t/sig '[:-> string?]} [] (name-of false))
(defn unrelated {:t/sig '[:-> #{:stable}]} [] :stable)"#,
    };
    let mut session = Session::default();
    let initial = session.check_project(&[app, catalog], None);
    let [gap, error] = initial.files[0].diagnostics.as_slice() else {
        panic!("{initial:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &app.source[gap.span.start.offset..gap.span.end.offset],
        "catalog/runtime"
    );
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.contract.as_ref().unwrap().name, "catalog/label");

    let changed = catalog.source.replace(":enabled false", ":enabled true");
    let edited = Source {
        source: &changed,
        ..catalog
    };
    let warm = session.check_project(&[app, edited], None);
    assert_eq!(warm.files[0].stats.checked_functions, 2);
    assert_eq!(warm.files[0].stats.reused_functions, 2);
    assert!(
        warm.files[0]
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX2322" && d.actual.as_deref() == Some("true"))
    );
    let restored = session.check_project(&[app, catalog], None);
    assert_eq!(restored.files[0].diagnostics.len(), 2, "{restored:#?}");
}

#[test]
fn qualified_function_aliases_preserve_arity_and_recheck_provider_edits() {
    let provider = Source {
        path: "registry.clj",
        source: "(ns registry) (defn install [a] (identity a))",
    };
    let facade = Source {
        path: "facade.clj",
        source: "(ns facade (:require [registry :as r])) (def install r/install)",
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [facade :as f :refer [install]]))
(defn matches {:t/sig '[:-> any?]} []
  (let [install (fn [_a _b] false)] (install :one :two) (f/install :ready)))
(defn wrong {:t/sig '[:-> #{:arity}]} []
  (try (apply f/install [:one :two])
       (catch clojure.lang.ArityException _ :arity)))
(defn independent {:t/sig '[:-> #{false}]} [] false)"#,
    };
    let changed = Source {
        source: "(ns registry) (defn install [a b] (identity [a b]))",
        ..provider
    };
    let writer = Source {
        path: "startup.clj",
        source: "(ns startup (:require [registry :as r])) (alter-var-root #'r/install (constantly identity))",
    };
    let mut session = Session::default();
    let original = session.check_project(&[app, facade, provider], None);
    let diagnostics = &original.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 2, "{original:#?}");
    assert!(
        diagnostics
            .iter()
            .all(|d| matches!(d.code.as_str(), "PNX2554" | "PNX9002")),
        "{original:#?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "PNX9002" && d.span.start.line() == 3),
        "{original:#?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "PNX2554" && d.span.start.line() == 5),
        "{original:#?}"
    );

    let warm = session.check_project(&[app, facade, changed], None);
    assert_eq!(warm.files[0].stats.checked_functions, 2);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    let arity_error = warm.files[0]
        .diagnostics
        .iter()
        .find(|d| d.code == "PNX2554")
        .unwrap();
    assert_eq!(arity_error.span.start.line(), 3);
    assert_eq!(
        &app.source[arity_error.span.start.offset..arity_error.span.end.offset],
        "f/install"
    );
    let origin = arity_error.contract.as_ref().unwrap();
    assert_eq!(origin.kind, parenox::ContractKind::SourceArity);
    assert_eq!(origin.name, "registry/install");
    assert_eq!(origin.path.as_deref(), Some("registry.clj"));

    let unknown = session.check_project(&[app, facade, provider, writer], None);
    assert!(
        unknown.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2554"),
        "{unknown:#?}"
    );
    let gap = unknown.files[1]
        .diagnostics
        .iter()
        .find(|d| d.code == "PNX9001")
        .unwrap();
    assert_eq!(
        &facade.source[gap.span.start.offset..gap.span.end.offset],
        "r/install"
    );
    let restored = session.check_project(&[app, facade, provider], None);
    assert!(
        restored.files[0]
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX2554" && d.span.start.line() == 5)
    );
}

#[test]
fn inline_function_alias_cannot_use_the_captured_root_arity() {
    let provider = Source {
        path: "registry.clj",
        source: "(ns registry) (defn install [a] (identity a))",
    };
    for inline in ["(fn [& _] :expanded)", "false"] {
        let source = format!(
            r#"(ns facade (:require [registry :as r]))
(def ^{{:inline {inline}}} install r/install)
(defn use-install {{:t/sig '[:-> any?]}} [] (install :one :two))"#,
        );
        let facade = Source {
            path: "facade.clj",
            source: &source,
        };
        let report = Session::default().check_project(&[facade, provider], None);
        let findings = &report.files[0].diagnostics;
        assert!(findings.iter().all(|d| d.code != "PNX2554"), "{report:#?}");
        let gap = findings.iter().find(|d| d.code == "PNX9001").unwrap();
        assert_eq!(
            &facade.source[gap.span.start.offset..gap.span.end.offset],
            "install"
        );
    }
}

#[test]
fn qualified_var_initializers_track_externs_and_explicit_root_writes() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [catalog :as c]))
(def flag c/enabled)
(defn value {:t/sig '[:-> #{false}]} [] flag)
(defn independent {:t/sig '[:-> #{:ok}]} [] :ok)"#,
    };
    let externs = Source {
        path: "catalog.edn",
        source: "{catalog/enabled {:value false}}",
    };
    let replacement = Source {
        source: "{catalog/enabled {:value true}}",
        ..externs
    };
    let writer = Source {
        path: "startup.clj",
        source: r#"(ns startup (:require [catalog :as c]) (:require [app]))
(alter-var-root #'c/enabled (constantly true))"#,
    };
    let alias_only = app.source.replace(":as c", ":as-alias c");
    let unloaded = Source {
        source: &alias_only,
        ..app
    };
    let mut session = Session::default();
    let original = session.check_project(&[app], Some(externs));
    assert!(original.ok && original.complete, "{original:#?}");

    let edited = session.check_project(&[app], Some(replacement));
    let [error] = edited.files[0].diagnostics.as_slice() else {
        panic!("{edited:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(error.actual.as_deref(), Some("true"));
    assert!(error.notes.iter().any(|note| note.contains("catalog.edn")));
    assert_eq!(edited.files[0].stats.checked_functions, 1);
    assert_eq!(edited.files[0].stats.reused_functions, 1);

    for report in [
        session.check_project(&[app, writer], Some(replacement)),
        session.check_project(&[unloaded], Some(replacement)),
    ] {
        let file = &report.files[0];
        assert!(!file.complete);
        assert!(file.diagnostics.iter().all(|d| d.code != "PNX2322"));
        let gap = file
            .diagnostics
            .iter()
            .find(|d| d.code == "PNX9001")
            .unwrap();
        assert_eq!(gap.span.start.line(), 2);
    }
    let restored = session.check_project(&[app], Some(externs));
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn a_proven_qualified_var_read_keeps_public_function_inference_available() {
    let catalog = Source {
        path: "catalog.clj",
        source: "(ns catalog) (def label :ready)",
    };
    let facade = Source {
        path: "facade.clj",
        source: r#"(ns facade (:require [catalog :as c]))
(def label c/label)
(defn row [enabled] {:enabled enabled})"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [facade :as f]))
(defn accepts-false {:t/sig '[:-> #{false}]} [] (:enabled (f/row false)))
(defn must-be-true {:t/sig '[:-> #{true}]} [] (:enabled (f/row false)))"#,
    };
    let opaque = Source {
        source: "(ns catalog) (def label (read-line))",
        ..catalog
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, facade, catalog], None);
    assert!(report.complete, "{report:#?}");
    let [finding] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.span.start.line(), 3);
    assert_eq!(finding.actual.as_deref(), Some("false"));
    assert!(finding.notes.iter().any(|note| note.contains("facade/row")));

    let changed = session.check_project(&[app, facade, opaque], None);
    assert!(!changed.complete);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
    assert_eq!(changed.files[1].diagnostics[0].code, "PNX9001");
    let restored = session.check_project(&[app, facade, catalog], None);
    assert!(restored.complete, "{restored:#?}");
    assert_eq!(restored.files[0].diagnostics[0].code, "PNX2322");
}

#[test]
fn set_initializers_preserve_membership_from_loaded_vectors() {
    let catalog = Source {
        path: "catalog.clj",
        source: "(ns catalog) (def columns [:id :title :id])",
    };
    let shapes = Source {
        path: "shapes.clj",
        source: "(ns shapes (:require [catalog :as c])) (def fields (set c/columns))",
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [shapes :as shapes]))
(defn title-present {:t/sig '[:-> #{true}]} [] (contains? shapes/fields :title))
(defn independent {:t/sig '[:-> #{:stable}]} [] :stable)"#,
    };
    let changed = Source {
        source: "(ns catalog) (def columns [:id :label :id])",
        ..catalog
    };
    let unproved = Source {
        source: "(ns catalog) (def columns (read-line))",
        ..catalog
    };
    let mut session = Session::default();
    let original = session.check_project(&[app, shapes, catalog], None);
    assert!(original.ok && original.complete, "{original:#?}");
    let edited = session.check_project(&[app, shapes, changed], None);
    let [finding] = edited.files[0].diagnostics.as_slice() else {
        panic!("{edited:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("false"));
    assert_eq!(edited.files[0].stats.checked_functions, 1);
    assert_eq!(edited.files[0].stats.reused_functions, 1);

    let writer = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/conj! (fn [_] (constantly nil)))",
    };
    for unknown in [
        session.check_project(&[app, shapes, unproved], None),
        session.check_project(&[app, shapes, catalog, writer], None),
    ] {
        assert!(!unknown.complete);
        let [obligation] = unknown.files[0].diagnostics.as_slice() else {
            panic!("{unknown:#?}");
        };
        assert_eq!(obligation.code, "PNX9004");
        let [gap] = unknown.files[1].diagnostics.as_slice() else {
            panic!("{unknown:#?}");
        };
        assert_eq!(gap.code, "PNX9001");
    }
    let restored = session.check_project(&[app, shapes, catalog], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
}

#[test]
fn into_set_initializers_extend_proven_local_membership() {
    let schema = Source {
        path: "schema.clj",
        source: r#"(ns schema)
(def fields #{:id false})
(def all-fields (into fields [:title nil false]))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [schema :as s]))
(defn title {:t/sig '[:-> #{true}]} [] (contains? s/all-fields :title))
(defn absent {:t/sig '[:-> #{false}]} [] (contains? s/all-fields :unknown))
(defn literal-false {:t/sig '[:-> #{true}]} [] (contains? s/all-fields false))"#,
    };
    let changed = schema.source.replace(":title nil", ":name nil");
    let changed = Source {
        source: &changed,
        ..schema
    };
    let mut session = Session::default();
    let original = session.check_project(&[app, schema], None);
    assert!(original.ok && original.complete, "{original:#?}");
    let edited = session.check_project(&[app, changed], None);
    let [finding] = edited.files[0].diagnostics.as_slice() else {
        panic!("{edited:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.actual.as_deref(), Some("false"));

    let writer = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/conj! (fn [_] (constantly nil)))",
    };
    let opaque = session.check_project(&[app, schema, writer], None);
    assert!(!opaque.complete, "{opaque:#?}");
    assert!(
        opaque.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
    assert_eq!(opaque.files[1].diagnostics[0].code, "PNX9001");
    assert!(session.check_project(&[app, schema], None).complete);
}

#[test]
fn key_collections_from_literal_maps_preserve_membership_and_proven_order() {
    let provider = Source {
        path: "catalog.clj",
        source: r#"(ns catalog)
(def captions {:title "Ready" :enabled false})
(def keyset (into #{} (keys captions)))
(def ordered-keys (into [] (keys captions)))
(def missing (into #{} (keys nil)))"#,
    };
    let consumer = Source {
        path: "app.clj",
        source: r#"(ns app (:require [catalog :as c]))
(defn present {:t/sig '[:-> #{true}]} [] (contains? c/keyset :enabled))
(defn first-key {:t/sig '[:-> #{:title}]} [] (nth c/ordered-keys 0))
(defn blank {:t/sig '[:-> #{false}]} [] (contains? c/missing :enabled))
(defn independent {:t/sig '[:-> #{:ok}]} [] :ok)"#,
    };
    let mut session = Session::default();
    let original = session.check_project(&[consumer, provider], None);
    assert!(original.ok && original.complete, "{original:#?}");

    let edited = provider.source.replace(":enabled false", ":active false");
    let edited = Source {
        source: &edited,
        ..provider
    };
    let warm = session.check_project(&[consumer, edited], None);
    let cold = Session::default().check_project(&[consumer, edited], None);
    assert_eq!(warm.files[0].stats.checked_functions, 2);
    assert_eq!(warm.files[0].stats.reused_functions, 2);
    assert_eq!(
        warm.files[0].diagnostics[0].actual.as_deref(),
        Some("false")
    );
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
    let mutation = Source {
        path: "mutation.clj",
        source: "(ns mutation) (alter-var-root #'clojure.core/keys (constantly (constantly nil)))",
    };
    let original = session.check_project(&[consumer, provider], None);
    assert!(original.complete);
    let edited = [consumer, provider, mutation];
    let warm = session.check_project(&edited, None);
    let cold = Session::default().check_project(&edited, None);
    assert!(
        warm.files[1]
            .diagnostics
            .iter()
            .any(|finding| { finding.span.start.line() == 3 && finding.code == "PNX9001" })
    );
    assert_eq!(warm.files[0].stats.checked_functions, 3);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
}

#[test]
fn collecting_map_keys_leaves_unproved_hash_map_order_unchecked() {
    let source = r#"(ns demo)
(def wide {"a" 1 "b" 2 "c" 3 "d" 4 "e" 5 "f" 6 "g" 7 "h" 8 "i" 9})
(def membership (into #{} (keys wide)))
(def inline (into [] (keys {:ready false})))
(def position (into [] (keys wide)))
(defn member {:t/sig '[:-> #{true}]} [] (contains? membership "i"))
(defn small {:t/sig '[:-> #{:ready}]} [] (nth inline 0))"#;
    let report = Session::default().check("demo.clj", source);
    let [gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &source[gap.span.start.offset..gap.span.end.offset],
        "(into [] (keys wide))"
    );
}
#[test]
fn maps_from_fixed_value_templates_keep_exact_fields_and_report_opaque_callbacks() {
    let source = r#"(ns example)
(def empty-state (into {} (map #(vector % nil)) [:label :enabled :label]))
(def last-label (into {} (map (fn [label] [:label label])) ["first" "last"]))
(def opaque (into {} (map #(vector % (read-line))) [:hidden]))
(defn empty-label {:t/sig '[:-> #{true}]} [] (contains? empty-state :label))
(defn state {:t/sig '[:-> nil?]} [] (:enabled empty-state))
(defn label {:t/sig '[:-> #{"last"}]} [] (:label last-label))"#;
    let report = Session::default().check("example.clj", source);
    let [gap] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        &source[gap.span.start.offset..gap.span.end.offset],
        "(into {} (map #(vector % (read-line))) [:hidden])"
    );
}
