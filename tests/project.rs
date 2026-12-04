use parenox::{ProjectReport, Session, SharedSource, Source};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const EXTERNS: &str = include_str!("../examples/clinic/externs.edn");

#[test]
fn untyped_calls_track_private_and_ambiguous_definitions_after_edits() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [library :as lib]))\n(defn run [] (lib/run))",
    };
    let mut session = Session::default();
    for (definition, expected) in [
        ("(do (defn run [x] (identity x)))", Some("PNX2554")),
        ("(def run 0) (defn run [x] (identity x))", None),
        ("(defn- run [x] (identity x))", Some("PNX2304")),
        ("(defn run [] (identity nil))", None),
        ("(do (defn run [x] (identity x)))", Some("PNX2554")),
    ] {
        let provider = format!("(ns library)\n{definition}");
        let sources = [
            app,
            Source {
                path: "library.clj",
                source: &provider,
            },
        ];
        let warm = session.check_project(&sources, None);
        let cold = Session::default().check_project(&sources, None);
        let errors = |report: &ProjectReport| {
            report.files[0]
                .diagnostics
                .iter()
                .filter(|finding| finding.severity == "error")
                .map(|finding| {
                    let span = finding.span;
                    (
                        finding.code.clone(),
                        &app.source[span.start.offset..span.end.offset],
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(errors(&warm), errors(&cold), "{warm:#?}");
        assert_eq!(
            errors(&warm),
            expected.map(|code| (code.to_owned(), "lib/run")).as_slice(),
            "{warm:#?}"
        );
    }
}

#[test]
fn large_snapshots_keep_reader_modes_report_order_and_reuse() {
    let client = Source {
        path: "client.clj",
        source: "(ns client (:require [platform :as p]))
                 (defn run {:t/sig '[:-> string?]} [] (p/result))",
    };
    let platform = Source {
        path: "platform.cljc",
        source: r#"(ns platform)
                     #?(:clj (defn result {:t/sig '[:-> string?]} [] (foreign/result))
                        :cljs (defn result {:t/sig '[:-> int?]} [] 0))"#,
    };
    let externs = Source {
        path: "contracts.edn",
        source: "{foreign/result [[:-> string?]]}",
    };
    let broken = Source {
        path: "broken.clj",
        source: "(ns broken) (",
    };
    let padding = "x".repeat(17 * 1024);
    let fillers: Vec<_> = (0..8)
        .map(|index| {
            (
                format!("filler{index}.clj"),
                format!("(ns filler{index})\n;{padding}"),
            )
        })
        .collect();
    let mut sources = vec![client, broken, platform];
    sources.extend(fillers.iter().map(|(path, source)| Source { path, source }));

    let mut session = Session::default();
    let report = session.check_project(&sources, Some(externs));
    assert_eq!(
        report
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        sources
            .iter()
            .chain([&externs])
            .map(|source| source.path)
            .collect::<Vec<_>>()
    );
    let [error] = report.files[1].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(error.message.contains("Unclosed"), "{error:?}");
    assert!(
        report
            .files
            .iter()
            .enumerate()
            .all(|(index, file)| index == 1 || file.ok),
        "{report:#?}"
    );
    assert_eq!(report.stats.parsed_files, sources.len() + 1);
    assert_eq!(report.stats.checked_functions, 2);

    let edited = Source {
        source: "(ns broken)",
        ..broken
    };
    sources[1] = edited;
    let report = session.check_project(&sources, Some(externs));
    assert!(report.ok && report.complete, "{report:#?}");
    assert_eq!(report.stats.parsed_files, 1);
    assert_eq!(report.stats.reused_parses, sources.len());
    assert_eq!(report.stats.reused_functions, 2);
}

#[test]
fn transitive_requires_recheck_unchanged_alias_only_spec_declarations() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [loader] [clojure.spec.alpha :as-alias s]))
          (s/def ::message string?)
          (s/fdef echo :args (s/cat) :ret ::message)
          (defn echo [] 42)",
    };
    let loader = Source {
        path: "loader.clj",
        source: "(ns loader (:require [registry]))",
    };
    let loaded = "(ns registry (:require [clojure.spec.alpha :as spec]))";
    let comment = format!("{loaded}\n;; Registry documentation");
    let alias_only = "(ns registry (:require [clojure.spec.alpha :as-alias spec]))
                       (defn register [] (spec/def ::marker string?))";
    let unfinished = "(ns registry (:require [clojure.spec.alpha :as spec]))\n(";
    let open = BTreeSet::from([app.path, loader.path]);
    let mut session = Session::default();
    for (registry, available, changed) in [
        (loaded, true, false),
        (&comment, true, false),
        (alias_only, false, true),
        (unfinished, false, false),
        (loaded, true, true),
    ] {
        let (report, availability_changed) = session.check_project_documents_with_contract_changes(
            &[
                app,
                loader,
                Source {
                    path: "registry.clj",
                    source: registry,
                },
            ],
            &[],
            &open,
        );
        let findings: Vec<_> = report.files[0]
            .diagnostics
            .iter()
            .filter(|finding| matches!(finding.code.as_str(), "PNX2322" | "PNX9003"))
            .map(|finding| {
                (
                    finding.code.as_str(),
                    &app.source[finding.span.start.offset..finding.span.end.offset],
                )
            })
            .collect();
        if available {
            assert_eq!(findings, [("PNX2322", "42")], "{report:#?}");
        } else {
            assert_eq!(
                findings,
                [("PNX9003", "s/def"), ("PNX9003", "s/fdef")],
                "{report:#?}"
            );
        }
        assert_eq!(availability_changed, changed, "{registry}");
    }
}

#[test]
fn transitive_requires_withhold_unavailable_provider_contracts() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [loader] [target :as-alias t]))
                 (defn run {:t/sig '[:-> t/any]} [] (t/render 42))",
    };
    let loader = Source {
        path: "loader.clj",
        source: "(ns loader (:require [target]))",
    };
    let target = Source {
        path: "target.clj",
        source: "(ns target) (defn render {:t/sig '[number? :-> number?]} [n] n)",
    };
    let duplicate = Source {
        path: "target.cljc",
        source: "(ns target) (defn render {:t/sig '[string? :-> string?]} [s] s)",
    };
    let unfinished = Source {
        source: "(ns target) (",
        ..target
    };
    let unreadable = Source {
        source: "(",
        ..target
    };
    let wrong_namespace = Source {
        source: "(ns another)",
        ..target
    };
    let externs = Source {
        path: "api.edn",
        source: "{target/render [[string? :-> string?]]}",
    };
    let mut session = Session::default();
    for (providers, known) in [
        (vec![target], true),
        (vec![target, duplicate], false),
        (vec![unfinished], false),
        (vec![unreadable], false),
        (vec![wrong_namespace], false),
        (vec![target], true),
    ] {
        let sources = [app, loader]
            .into_iter()
            .chain(providers)
            .collect::<Vec<_>>();
        let report = session.check_project(&sources, Some(externs));
        let findings: Vec<_> = report.files[0]
            .diagnostics
            .iter()
            .map(|item| item.code.as_str())
            .collect();
        if known {
            assert!(findings.is_empty(), "{report:#?}");
        } else {
            assert_eq!(findings, ["PNX9003"], "{report:#?}");
        }
    }
}

#[test]
fn unreadable_resources_only_block_aliases_with_the_matching_namespace_suffix() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [loader] [demo.math-core :as-alias math]))
                 (defn run {:t/sig '[:-> int?]} [] (math/render 42))",
    };
    let loader = Source {
        path: "loader.clj",
        source: "(ns loader (:require [demo.math-core]))",
    };
    let target = Source {
        path: "src/demo/math_core.cljc",
        source: "(ns demo.math-core) (defn render {:t/sig '[int? :-> int?]} [n] n)",
    };
    let mut session = Session::default();
    for (path, unavailable) in [
        ("shadow/other/math_core.clj", false),
        ("shadow/demo/math_core.clj", true),
        ("shadow/demo/math_core.cljc", true),
        ("shadow/prefix-demo/math_core.clj", false),
    ] {
        let unreadable = Source { path, source: "(" };
        let report = session.check_project(&[app, loader, target, unreadable], None);
        let app = &report.files[0];
        if unavailable {
            assert!(
                app.diagnostics
                    .iter()
                    .any(|finding| finding.code == "PNX9003"),
                "{app:#?}"
            );
        } else {
            assert!(app.ok && app.complete, "{app:#?}");
        }
    }
}

#[test]
fn deftype_factories_navigate_and_check_only_positional_arity() {
    let provider = Source {
        path: "cell.clj",
        source: "(ns cell)\n(deftype ^:private Cell [name ^:unsynchronized-mutable value])",
    };
    let app = Source {
        path: "app.cljc",
        source: "(ns app (:require [cell :as c]))
          (defn cells [] [(c/->Cell \"start\" 0) (c/->Cell \"short\") (c/map->Cell {})])
          (defn keep-name {:t/sig '[string? :-> string?]} [name]
            (let [_ (c/->Cell name 0)] name))",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, provider], None);
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(findings, ["PNX2554", "PNX2304"], "{report:#?}");
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .any(|d| { d.message == "No checked signature for source function c/->Cell" })
    );
    let factory = session
        .definition(app.path, app.source.find("c/->Cell").unwrap())
        .unwrap();
    assert_eq!(factory.path, provider.path);
    assert_eq!(factory.span.start.line(), 2);
    assert!(
        session
            .definition(app.path, app.source.find("c/map->Cell").unwrap())
            .is_none()
    );
}

#[test]
fn protocol_methods_navigate_to_their_declaration_with_unchecked_dispatch() {
    let provider = Source {
        path: "notice.cljc",
        source: r#"(ns notice)
          (defprotocol ^:private Notice "Text notices" :extend-via-metadata true
            (^:private mention [this])
            (speak [this] [this tone] "Speak with an optional tone"))"#,
    };
    let app = Source {
        path: "app.cljc",
        source: "(ns app (:require [notice :as n]))
            (defn greet {:t/sig '[string? :-> string?]} [x] (n/speak x :soft))
            (defn visible [] [n/Notice n/mention])",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, provider], None);
    let target = session
        .definition(app.path, app.source.find("n/speak").unwrap())
        .unwrap();
    assert_eq!(target.path, provider.path);
    assert_eq!(target.span.start.line(), 4);
    for hidden in ["n/Notice", "n/mention"] {
        assert!(
            session
                .definition(app.path, app.source.find(hidden).unwrap())
                .is_none()
        );
    }
    assert!(
        report
            .files
            .iter()
            .flat_map(|file| &file.diagnostics)
            .all(|d| d.severity == "warning"),
        "{report:#?}"
    );
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .any(|d| { d.message == "No checked signature for source function n/speak" })
    );
}

#[test]
fn unqualified_uses_navigate_to_private_and_forward_namespace_vars() {
    let source = "(ns demo)\n\
        (defn- helper {:t/sig '[:-> string?]} [] \"ok\")\n\
        (declare promised)\n\
        (defn run [] [(helper) (promised) (not-yet-defined)])\n\
        (defn promised [] :yes)\n\
        (defn not-yet-defined [] :yes)";
    let mut session = Session::default();
    session.check("app.cljc", source);
    for (symbol, line) in [("helper", 2), ("promised", 5)] {
        let use_site = source.find(&format!("({symbol})")).unwrap() + 1;
        let target = session.definition("app.cljc", use_site).unwrap();
        assert_eq!(target.path, "app.cljc");
        assert_eq!(target.span.start.line(), line);
        assert_eq!(
            session.var_at("app.cljc", use_site).unwrap().name,
            format!("demo/{symbol}")
        );
    }
    let absent = source.find("(not-yet-defined)").unwrap() + 1;
    assert!(session.definition("app.cljc", absent).is_none());
}

#[test]
fn top_level_let_exposes_direct_functions_without_trusting_the_closure() {
    let provider = Source {
        path: "captured.cljc",
        source: r#"(ns captured)
          (let [prefix "Hello "]
            (defn message [name] (str prefix name))
            (defn- helper [] prefix))
          (let [defn (fn [& _] nil) discarded :data]
            (defn discarded [] :data))"#,
    };
    let app = Source {
        path: "app.cljc",
        source: "(ns app (:require [captured :as c]))
            (defn greet {:t/sig '[string? :-> string?]} [name] (c/message name))
            (defn probes [] [c/helper c/discarded])",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, provider], None);
    assert!(
        report
            .files
            .iter()
            .all(|file| file.diagnostics.iter().all(|d| d.severity == "warning"))
    );
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .any(|d| { d.message == "No checked signature for source function c/message" })
    );
    let target = session
        .definition(app.path, app.source.find("c/message").unwrap())
        .unwrap();
    assert_eq!(target.path, provider.path);
    assert_eq!(target.span.start.line(), 3);
    for hidden in ["c/helper", "c/discarded"] {
        assert!(
            session
                .definition(app.path, app.source.find(hidden).unwrap())
                .is_none()
        );
    }
}

#[test]
fn editor_projection_keeps_resolution_and_checks_newly_opened_bodies() {
    let caller = Source {
        path: "app.cljc",
        source: "(ns app (:require [labels :as l]))
                 (defn read-label {:t/sig '[:-> string?]} [] (l/label))",
    };
    let provider = Source {
        path: "labels.clj",
        source: "(ns labels) (defn label {:t/sig '[:-> string?]} [] \"ok\")",
    };
    let mut session = Session::default();
    let both = BTreeSet::from([caller.path, provider.path]);
    assert!(
        session
            .check_project_documents(&[caller, provider], &[], &both)
            .ok
    );

    let changed_text = provider.source.replace("\"ok\"", "42");
    let changed = Source {
        source: &changed_text,
        ..provider
    };
    let sources = [caller, changed];
    let open = session.check_project_documents(&sources, &[], &BTreeSet::from([caller.path]));
    assert!(open.ok && open.complete, "{open:#?}");
    assert_eq!(open.files.len(), 1);
    let target = session
        .definition(caller.path, caller.source.find("l/label").unwrap())
        .unwrap();
    assert_eq!(target.path, provider.path);

    let opened = session.check_project_documents(&sources, &[], &BTreeSet::from([provider.path]));
    assert_eq!(opened.files.len(), 1);
    assert_eq!(opened.files[0].diagnostics[0].code, "PNX2322");
    let fresh = Session::default().check_project(&sources, None);
    assert_eq!(
        serde_json::to_value(&opened.files[0].diagnostics).unwrap(),
        serde_json::to_value(&fresh.files[1].diagnostics).unwrap()
    );
}

#[test]
fn typed_callers_report_the_gap_at_unchecked_source_calls() {
    let app = Source {
        path: "app.cljc",
        source: "(ns app (:require [labels :as l]))
                 (defn display {:t/sig '[string? :-> string?]} [id] (l/title id))",
    };
    let labels = Source {
        path: "labels.clj",
        source: "(ns labels) (defn title [id] (str id))",
    };
    let mut session = Session::default();
    let initial = session.check_project(&[app, labels], None);
    let [gap] = initial.files[0].diagnostics.as_slice() else {
        panic!("{initial:#?}")
    };
    assert_eq!(gap.code, "PNX9002");
    assert_eq!(gap.severity, "warning");
    assert_eq!(
        &app.source[gap.span.start.offset..gap.span.end.offset],
        "l/title"
    );

    let externs = Source {
        path: "api.edn",
        source: "{labels/title [string? :-> string?]}",
    };
    let trusted = session.check_project_with_externs(&[app, labels], &[externs]);
    assert!(trusted.files[0].diagnostics.is_empty(), "{trusted:#?}");

    for (provider, code) in [
        (
            "(ns labels) (defn title [id mode] (str id mode))",
            "PNX2554",
        ),
        (
            "(ns labels) (defn title {:t/sig '[number? :-> string?]} [id] (str id))",
            "PNX2322",
        ),
        ("(ns labels)", "PNX2304"),
    ] {
        let report = session.check_project(
            &[
                app,
                Source {
                    source: provider,
                    ..labels
                },
            ],
            None,
        );
        let [finding] = report.files[0].diagnostics.as_slice() else {
            panic!("{report:#?}")
        };
        assert_eq!(finding.code, code);
        assert_eq!(finding.severity, "error");
    }
}

#[test]
fn known_source_macro_expansions_report_coverage_and_follow_provider_edits() {
    let app = Source {
        path: "app.cljc",
        source: "(ns app (:require [schema :as s :refer [install] :rename {install register}]))
                 (s/install first-name)
                 (register second-name)
                 (s/internal third-name)
                 (missing)
                 (defmacro local [] nil)
                 (local)",
    };
    let schema = Source {
        path: "schema.clj",
        source: "(ns schema)\n(defmacro install [symbol] `(def ~symbol 1))\n(defmacro ^:private internal [symbol] nil)",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, schema], None);
    assert!(!report.complete);
    let diagnostics = &report.files[0].diagnostics;
    let severity = |diagnostics: &[parenox::Diagnostic], line| {
        diagnostics
            .iter()
            .find(|diagnostic| diagnostic.span.start.line() == line)
            .map(|diagnostic| diagnostic.severity)
    };
    for line in [2, 3, 7] {
        assert_eq!(severity(diagnostics, line), Some("warning"), "{report:#?}");
    }
    for line in [4, 5] {
        assert_eq!(severity(diagnostics, line), Some("error"), "{report:#?}");
    }
    let target = session
        .definition(app.path, app.source.find("s/install").unwrap())
        .unwrap();
    assert_eq!(target.path, schema.path);
    assert_eq!(target.span.start.line(), 2);

    let removed = Source {
        source: "(ns schema)",
        ..schema
    };
    let report = session.check_project(&[app, removed], None);
    assert_eq!(
        severity(&report.files[0].diagnostics, 2),
        Some("error"),
        "{report:#?}"
    );
    let restored = session.check_project(&[app, schema], None);
    assert_eq!(severity(&restored.files[0].diagnostics, 2), Some("warning"));
}

#[test]
fn checks_top_level_calls_to_source_functions_without_running_them() {
    let app = Source {
        path: "app_test.clj",
        source:
            "(ns app-test (:require [fixtures :as f :refer [register] :rename {register setup}]))
(f/register)
(setup)
(f/register 42)
(f/regster)
(f/private-helper)",
    };
    let fixtures = Source {
        path: "fixtures.clj",
        source: "(ns fixtures)\n(defn register [] (identity nil))\n(defn- private-helper [] nil)",
    };
    let mut session = Session::default();
    let diagnostics = |report: ProjectReport| {
        assert!(!report.complete);
        report.files[0]
            .diagnostics
            .iter()
            .map(|d| (d.span.start.line(), d.code.clone(), d.severity))
            .collect::<Vec<_>>()
    };
    let report = session.check_project(&[app, fixtures], None);
    assert_eq!(
        diagnostics(report),
        [
            (2, "PNX9001".into(), "warning"),
            (3, "PNX9001".into(), "warning"),
            (4, "PNX2554".into(), "error"),
            (5, "PNX9001".into(), "error"),
            (6, "PNX9001".into(), "error"),
        ]
    );

    // A namespace mutation leaves the exact arity unproven.
    let opaque = Source {
        source: "(ns fixtures)\n(defn register [] nil)\n(alter-var-root #'register identity)",
        ..fixtures
    };
    let report = session.check_project(&[app, opaque], None);
    let findings = diagnostics(report);
    assert!(findings.contains(&(2, "PNX9001".into(), "warning")));
    assert!(findings.contains(&(4, "PNX9001".into(), "error")));

    let edited = Source {
        source: "(ns fixtures)\n(defn register [x] (identity x))",
        ..fixtures
    };
    let report = session.check_project(&[app, edited], None);
    let findings = diagnostics(report);
    assert!(findings.contains(&(2, "PNX2554".into(), "error")));
    assert!(findings.contains(&(4, "PNX9001".into(), "warning")));
}

#[test]
fn public_literal_return_functions_infer_shapes_without_annotations() {
    let catalog = Source {
        path: "catalog.clj",
        source: "(ns catalog) (defn settings [] {:enabled false :label \"Ready\"}) (defn read-setting [] (read-line))",
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [catalog :as c]))
(defn setting {:t/sig '[:-> #{false}]} [] (:enabled (apply c/settings [])))
(defn unknown {:t/sig '[:-> t/any]} [] (c/read-setting))
(defn independent {:t/sig '[:-> #{:stable}]} [] :stable)"#,
    };
    let changed = catalog.source.replace("false", "true");
    let editor = Source {
        source: &changed,
        ..catalog
    };
    let mut session = Session::default();
    let first = session.check_project(&[app, catalog], None);
    for file in &first.files {
        let [gap] = file.diagnostics.as_slice() else {
            panic!("{first:#?}");
        };
        assert_eq!(gap.code, "PNX9002");
        assert!(gap.message.contains("read-setting"));
    }
    let mismatch = |report: &ProjectReport| {
        let finding = report.files[0]
            .diagnostics
            .iter()
            .find(|d| d.code == "PNX2322")
            .unwrap();
        assert_eq!(finding.expected.as_deref(), Some("false"));
        assert_eq!(finding.actual.as_deref(), Some("true"));
        assert_eq!(report.files[0].stats.checked_functions, 1);
        assert_eq!(report.files[0].stats.reused_functions, 2);
    };
    let edited = session.check_project(&[app, editor], None);
    mismatch(&edited);
    assert!(edited.files[0].diagnostics.iter().any(|d| {
        d.code == "PNX2322"
            && d.notes
                .iter()
                .any(|note| note.contains("catalog/settings") && note.contains("catalog.clj"))
    }));
    assert!(
        session.check_project(&[app, catalog], None).files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
    let explicit = Source {
        path: "catalog.edn",
        source: "{catalog/settings [:-> {:enabled #{true} :label string?}]}",
    };
    mismatch(&session.check_project(&[app, catalog], Some(explicit)));
    let mutation = Source {
        path: "writer.clj",
        source: r#"(ns writer (:require [catalog :as c]))
(alter-var-root #'c/settings (constantly (constantly {:enabled true})))"#,
    };
    let opaque = session.check_project(&[app, catalog, mutation], None);
    assert!(
        opaque.files[0]
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX9002" && d.message.contains("c/settings"))
    );
    assert!(
        opaque.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
    assert!(
        session.check_project(&[app, catalog], None).files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
}

#[test]
fn public_data_builders_infer_generic_fields_from_actual_arguments() {
    let library = Source {
        path: "payload.clj",
        source: r#"(ns payload)
(defn row [label enabled id] {:label label :enabled enabled :meta {:kind :row :id id}})
(defn echo [value] value)
(defn vector-body [value] [value false])
(defn nested-vector [value] [{:payload [value false]}])
(defn unknown [{:keys [value]}] value)"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [payload :as p]))
(defn label {:t/sig '[:-> #{"Ready"}]} [] (:label (apply p/row ["Ready" false nil])))
(defn mismatch {:t/sig '[:-> #{true}]} [] (:enabled (p/row "Ready" false nil)))
(defn echo {:t/sig '[:-> #{:exact}]} [] (let [identity p/echo] (identity :exact)))
(defn field {:t/sig '[t/any :-> #{:row}]} [value] (get-in (p/row value value value) [:meta :kind]))
(defn opaque {:t/sig '[:-> t/any]} [] (p/unknown {}))
(defn via-callback {:t/sig '[:-> #{false}]} [] (nth (mapv p/echo [:ready false nil]) 1))
(defn positional {:t/sig '[:-> #{:exact}]} [] (nth (apply p/vector-body [:exact]) 0))
(defn tail {:t/sig '[:-> #{false}]} [] (peek (p/vector-body :first)))
(defn nested {:t/sig '[:-> #{:copied}]} []
  (peek (first (:payload (first (p/nested-vector [:first :copied]))))))
(defn nested-mismatch {:t/sig '[:-> #{true}]} []
  (first (:payload (first (p/nested-vector false)))))
(defn nested-unknown {:t/sig '[t/any :-> #{false}]} [value]
  (peek (:payload (first (p/nested-vector value)))))
(defn third-argument {:t/sig '[:-> #{:id}]} [] (get-in (p/row "Ready" false :id) [:meta :id]))
(defn wrong-third {:t/sig '[:-> #{true}]} [] (get-in (p/row "Ready" true false) [:meta :id]))"#,
    };
    let report = Session::default().check_project(&[app, library], None);
    let expected = [
        ("PNX2322", 3),
        ("PNX9002", 6),
        ("PNX2322", 13),
        ("PNX2322", 17),
    ];
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.span.start.line()))
        .collect();
    assert_eq!(findings, expected, "{report:#?}");
    assert_eq!(
        report.files[0].diagnostics[0].actual.as_deref(),
        Some("false")
    );
    assert!(
        report.files[0].diagnostics[0]
            .notes
            .iter()
            .any(|note| note.contains("payload/row"))
    );
    assert_eq!(report.files[1].diagnostics.len(), 1, "{report:#?}");

    let exportable = Source {
        source: library.source.split("\n(defn unknown").next().unwrap(),
        ..library
    };
    let exported = Session::default().export_externs(&[exportable], &[]);
    let signatures = exported
        .edn
        .unwrap_or_else(|| panic!("{:?}", exported.report));
    let contract = Source {
        path: "payload.edn",
        source: &signatures,
    };
    let use_extern = Source {
        source: r#"(ns app (:require [payload :as p]))
(defn label {:t/sig '[:-> string?]} [] (:label (p/row "Ready" false nil)))
(defn first-slot {:t/sig '[:-> string?]} [] (nth (p/vector-body "Ready") 0))
(defn nested {:t/sig '[:-> string?]} []
  (nth (:payload (nth (p/nested-vector "Ready") 0)) 0))
(defn third {:t/sig '[:-> #{false}]} [] (get-in (p/row "Ready" true false) [:meta :id]))"#,
        ..app
    };
    let imported = Session::default().check_project(&[use_extern], Some(contract));
    assert!(imported.ok && imported.complete, "{imported:#?}");
}

#[test]
fn public_data_conditionals_preserve_false_and_fallthrough_nil_in_result_unions() {
    let choices = Source {
        path: "choices.clj",
        source: r#"(ns choices)
(defn area [selected] (if selected {:kind :selected :visible true} {:kind :other :visible false}))
(defn label [selected] (if selected "selected"))
(defn always [] (if false :unreachable :fallback))
(defn opaque [selected] (if selected (read-line) :unused))"#,
    };
    let source = Source {
        path: "app.clj",
        source: r#"(ns app (:require [choices :as c] [clojure.spec.alpha :as s]))
(defn kind {:t/sig '[t/any :-> #{:selected :other}]} [selected] (:kind (c/area selected)))
(defn known {:t/sig '[:-> #{:fallback}]} [] (c/always))
(defn maybe {:t/sig '[t/any :-> (s/nilable #{"selected"})]} [selected] (c/label selected))
(defn strict {:t/sig '[t/any :-> #{true}]} [selected] (:visible (c/area selected)))
(defn incomplete {:t/sig '[:-> t/any]} [] (c/opaque false))"#,
    };
    let report = Session::default().check_project(&[source, choices], None);
    let [mismatch, gap] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(mismatch.code, "PNX2322");
    assert_eq!(mismatch.span.start.line(), 5);
    assert!(
        mismatch
            .actual
            .as_deref()
            .is_some_and(|ty| ty.contains("Boolean") || ty.contains("false"))
    );
    assert_eq!(gap.code, "PNX9002");
    assert!(gap.message.contains("c/opaque"));
    assert_eq!(report.files[1].diagnostics.len(), 1, "{report:#?}");
}

#[test]
fn inferred_constant_branches_specialize_and_refresh_when_the_union_is_unchanged() {
    let lib = Source {
        path: "chooser.clj",
        source: "(ns chooser) (defn choose [value] (if value :present :missing))",
    };
    let swapped = Source {
        source: "(ns chooser) (defn choose [value] (if value :missing :present))",
        ..lib
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [chooser :as c]))
(defn false-input {:t/sig '[:-> #{:missing}]} [] (c/choose false))
(defn nil-input {:t/sig '[:-> #{:missing}]} [] (apply c/choose [nil]))
(defn zero {:t/sig '[:-> #{:present}]} [] (let [choose c/choose] (choose 0)))
(defn unknown {:t/sig '[t/any :-> #{:present :missing}]} [value] (c/choose value))
(defn stable {:t/sig '[:-> #{:other}]} [] :other)"#,
    };
    let mut session = Session::default();
    let checked = session.check_project(&[app, lib], None);
    assert!(checked.ok && checked.complete, "{checked:#?}");
    let edited = session.check_project(&[app, swapped], None);
    assert_eq!(edited.files[0].stats.reused_functions, 1);
    let mismatches: Vec<_> = edited.files[0]
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.span.start.line(), d.actual.as_deref()))
        .collect();
    assert_eq!(
        mismatches,
        [
            ("PNX2322", 2, Some(":present")),
            ("PNX2322", 3, Some(":present")),
            ("PNX2322", 4, Some(":missing")),
        ],
        "{edited:#?}"
    );
    assert!(session.check_project(&[app, lib], None).ok);
}

#[test]
fn inferred_when_bodies_keep_nil_and_respect_macro_resolution() {
    let library = Source {
        path: "choices.clj",
        source: r#"(ns choices)
(defn ready [flag] (clojure.core/when flag :ready))
(defn missing [value] (when-not (some? value) :missing))
(defn shadowed [when] (when true :wrong))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [choices :as c] [clojure.spec.alpha :as s]))
(defn exact {:t/sig '[:-> #{:ready}]} [] (c/ready 0))
(defn wrong {:t/sig '[:-> #{:ready}]} [] (c/ready false))
(defn nil-input {:t/sig '[:-> #{:missing}]} [] (c/missing nil))
(defn false-is-some {:t/sig '[:-> nil?]} [] (c/missing false))
(defn open {:t/sig '[any? :-> (s/nilable #{:ready})]} [flag] (c/ready flag))
(defn shadowed {:t/sig '[:-> any?]} [] (c/shadowed (constantly nil)))"#,
    };
    let writer = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/when (fn [_] (constantly :changed)))",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, library], None);
    let [wrong, gap] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(wrong.span.start.line(), 3);
    assert_eq!(wrong.actual.as_deref(), Some("Nil"));
    assert_eq!(gap.code, "PNX9002");
    assert!(gap.message.contains("c/shadowed"));

    let changed = session.check_project(&[app, library, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .any(|d| { d.code == "PNX9002" && d.message.contains("c/ready") })
    );
    let restored = session.check_project(&[app, library], None);
    assert_eq!(
        restored.files[0].diagnostics[0].actual.as_deref(),
        Some("Nil")
    );
}

#[test]
fn public_data_functions_infer_through_simple_lexical_bindings() {
    let provider = Source {
        path: "payload.clj",
        source: r#"(ns payload)
(defn pack [value]
  (let [copied value value false record {:copied copied :enabled value}]
    {:row [record nil]}))
(defn opaque [value]
  (let [text (read-line)] {:value value :text text}))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [payload :as p]))
(defn exact {:t/sig '[:-> #{:ready}]} [] (:copied (first (:row (p/pack :ready)))))
(defn invalid {:t/sig '[:-> #{true}]} [] (:enabled (first (:row (p/pack :ready)))))
(defn opaque {:t/sig '[:-> any?]} [] (p/opaque false))"#,
    };
    let helper_writer = Source {
        path: "startup.clj",
        source: "(ns startup) (alter-var-root #'clojure.core/destructure (fn [_] (constantly [])))",
    };
    let writer = Source {
        source: "(ns startup) (alter-var-root #'clojure.core/let (fn [_] (constantly nil)))",
        ..helper_writer
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, provider], None);
    let [wrong, gap] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(wrong.actual.as_deref(), Some("false"));
    assert!(wrong.notes.iter().any(|note| note.contains("payload/pack")));
    assert_eq!(gap.code, "PNX9002");
    assert!(gap.message.contains("p/opaque"));

    let unchanged = session.check_project(&[app, provider, helper_writer], None);
    assert_eq!(unchanged.files[0].stats.reused_functions, 3);
    assert_eq!(
        unchanged.files[0].diagnostics[0].actual.as_deref(),
        Some("false")
    );
    let changed = session.check_project(&[app, provider, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2322")
    );
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .any(|d| { d.code == "PNX9002" && d.message.contains("p/pack") })
    );
    let restored = session.check_project(&[app, provider], None);
    assert_eq!(
        restored.files[0].diagnostics[0].actual.as_deref(),
        Some("false")
    );
}

#[test]
fn inferred_return_proofs_keep_ordinary_maps_and_vectors_available_to_callers() {
    let shapes = Source {
        path: "shapes.clj",
        source: r#"(ns shapes)
(defn options [] {:enabled false})
(defn row [value] {:value value :enabled false})
(defn pair [value] [value nil])
(defn copy [value] value)
(defn selected [flag] (if flag {:enabled false} nil))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [shapes :as s]))
(defn options {:t/sig '[:-> #{false}]} [] (:enabled (conj (s/options) [:new true])))
(defn row {:t/sig '[:-> #{false}]} [] (:enabled (conj (s/row :choice) [:new true])))
(defn copied {:t/sig '[:-> #{false}]} [] (peek (apply s/copy [[0 false]])))
(defn copied-field {:t/sig '[:-> #{false}]} [] (peek (:value (s/row [0 false]))))
(defn copied-slot {:t/sig '[:-> #{false}]} [] (peek (nth (s/pair [0 false]) 0)))
(defn chosen {:t/sig '[:-> #{false}]} [] (:enabled (conj (s/selected true) [:new true])))
(defn invalid {:t/sig '[:-> t/any]} [] (conj (s/options) [:wrong]))
(defn custom {:t/sig '[map? :-> t/any]} [shape] (conj (s/copy shape) [:new true]))"#,
    };
    let report = Session::default().check_project(&[app, shapes], None);
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.code.as_str(),
                &app.source[d.span.start.offset..d.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [("PNX2322", "[:wrong]"), ("PNX9001", "(s/copy shape)")],
        "{report:#?}"
    );
    assert!(report.files[1].diagnostics.is_empty(), "{report:#?}");
}

#[test]
fn inferred_nil_guards_distinguish_false_from_nil_and_respect_root_writes() {
    let library = Source {
        path: "selection.clj",
        source: r#"(ns selection)
(defn classify [value] (if (nil? value) :absent :present))
(defn keep [value] (if (clojure.core/some? value) :kept :missing))
(defn shadow [nil? value] (if (nil? value) :first :last))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [selection :as c]))
(defn empty {:t/sig '[:-> #{:absent}]} [] (apply c/classify [nil]))
(defn false-is-present {:t/sig '[:-> #{:present}]} [] (c/classify false))
(defn keep-false {:t/sig '[:-> #{:kept}]} [] (c/keep false))
(defn unknown {:t/sig '[t/any :-> #{:absent :present}]} [raw] (c/classify raw))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/some? (constantly (constantly false)))",
    };
    let mut session = Session::default();
    let checked = session.check_project(&[app, library], None);
    assert!(checked.files[0].diagnostics.is_empty(), "{checked:#?}");
    let [opaque] = checked.files[1].diagnostics.as_slice() else {
        panic!("{checked:#?}");
    };
    assert_eq!(opaque.code, "PNX9002");
    assert!(opaque.message.contains("selection/shadow"));
    let changed = session.check_project(&[app, library, writer], None);
    assert_eq!(changed.files[0].stats.checked_functions, 1);
    assert_eq!(changed.files[0].stats.reused_functions, 3);
    assert_eq!(changed.files[0].diagnostics.len(), 1, "{changed:#?}");
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code == "PNX9002" && d.message.contains("c/keep")),
        "{changed:#?}"
    );
    assert!(session.check_project(&[app, library], None).files[0].ok);
}

#[test]
fn nil_predicate_keeps_compiler_inlining_separate_from_var_invocation() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app)
(defn classify [value] (if (nil? value) :nil :other))
(defn compiled {:t/sig '[:-> #{:nil}]} [] (classify nil))
(defn via-var {:t/sig '[:-> #{true}]} [] (apply nil? [nil]))
(defn text {:t/sig '[(clojure.spec.alpha/nilable string?) :-> string?]} [value]
  (if (nil? value) "missing" (subs value 0)))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/nil? (constantly (constantly false)))",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[app], None).ok);
    let replaced = session.check_project(&[app, writer], None);
    let [gap] = replaced.files[0].diagnostics.as_slice() else {
        panic!("{replaced:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.span.start.line(), 4);
    assert_eq!(
        &app.source[gap.span.start.offset..gap.span.end.offset],
        "nil?"
    );
    assert!(session.check_project(&[app], None).ok);
}

#[test]
fn a_replaced_some_predicate_cannot_narrow_branches() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [clojure.spec.alpha :as s]))
(defn label {:t/sig '[(s/nilable string?) :-> string?]} [text]
  (if (some? text) (subs text 0) "missing"))"#,
    };
    let mutation = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/some? (constantly (constantly true)))",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[app], None).ok);
    let edited = session.check_project(&[app, mutation], None);
    let [gap, mismatch] = edited.files[0].diagnostics.as_slice() else {
        panic!("{edited:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(mismatch.code, "PNX2322");
    assert_eq!(mismatch.actual.as_deref(), Some("Nil | String"));
    assert!(session.check_project(&[app], None).ok);
}

#[test]
fn known_source_arity_failures_stop_at_the_call_until_the_var_root_changes() {
    let library = Source {
        path: "library.clj",
        source: "(ns library) (defn install [value] (identity value))",
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [library :as l]))
(defn launch {:t/sig '[:-> #{:arity}]} []
  (try (do (l/install 1 2) :later)
       (catch clojure.lang.ArityException _ :arity)
       (catch clojure.lang.ExceptionInfo _ :wrong)))
(defn unattached {:t/sig '[:-> #{:operand}]} []
  (try (l/install (throw (ex-info "operand" {})) 2)
       (catch clojure.lang.ExceptionInfo _ :operand)))
(defn cache {:t/sig '[:-> #{:cache}]} [] :cache)
(l/install 1 2)"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: r#"(ns writer (:require [library :as l]))
(alter-var-root #'l/install (constantly (fn [x y] x)))"#,
    };
    let mut session = Session::default();
    let initial = session.check_project(&[app, library], None);
    let [error, top_level] = initial.files[0].diagnostics.as_slice() else {
        panic!("{initial:#?}");
    };
    assert_eq!(error.code, "PNX2554");
    assert_eq!(top_level.code, "PNX2554");
    assert_eq!(top_level.span.start.line(), 10);
    assert_eq!(
        &app.source[error.span.start.offset..error.span.end.offset],
        "l/install"
    );
    let changed = session.check_project(&[app, library, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2554"),
        "{changed:#?}"
    );
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .any(|d| d.code == "PNX9002" && d.span.start.line() == 3)
    );
    assert_eq!(changed.files[0].stats.reused_functions, 1);
    let restored = session.check_project(&[app, library], None);
    assert_eq!(restored.files[0].diagnostics[0].code, "PNX2554");
}

#[test]
fn reader_tables_validate_mappings_without_creating_a_namespace() {
    let table = Source {
        path: "resources/data_readers.clj",
        source: "{demo/item library.reader/read-item}",
    };
    let second = Source {
        path: "more/data_readers.cljc",
        source: "#?(:clj {demo/item library.reader/read-item} :cljs {demo/item other/read-item})",
    };
    let regular = Source {
        path: "demo/data_readers.clj",
        source: "(ns demo.data-readers) (defn label {:t/sig '[:-> string?]} [] \"ok\")",
    };
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [demo.data-readers :as r])) \"Standalone documentation\" :marker
                 (defn label {:t/sig '[:-> string?]} [] (r/label))",
    };
    let mut session = Session::default();
    let sources = [app, regular, table, second];
    let report = session.check_project(&sources, None);
    assert!(report.ok && report.complete, "{report:#?}");
    let exported = session.export_externs(&sources, &[]);
    assert!(
        exported.report.complete && exported.edn.is_some(),
        "{exported:#?}"
    );

    let conflict = Source {
        source: "{demo/item alternate/read-item}",
        ..second
    };
    let report = session.check_project(&[app, regular, table, conflict], None);
    let [finding] = report.files[3].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX2790");
    assert!(finding.notes[0].contains("resources/data_readers.clj"));

    let malformed = Source {
        source: "{demo/item read-item}",
        ..table
    };
    let report = session.check_project(&[malformed], None);
    let [finding] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(finding.code, "PNX9000");
    assert!(finding.message.contains("qualified Var symbol"));
}

#[test]
fn top_level_do_exposes_jvm_declarations_and_checks_nested_calls() {
    let provider = Source {
        path: "wrapped.cljc",
        source: r#"(ns wrapped (:require [clojure.spec.alpha :as s]))
#?(:clj
   (do (def label "ready")
       (do (defn render [value] value)
           (s/fdef render :args (s/cat :value string?) :ret string?)))
   :cljs
   (def label :cljs))"#,
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [wrapped :as w]))
(defn label {:t/sig '[:-> #{"ready"}]} [] w/label)
(do (do (w/render 42)))"#,
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, provider], None);
    assert!(
        report.files[1].ok && report.files[1].complete,
        "{report:#?}"
    );
    let [error] = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect::<Vec<_>>()[..]
    else {
        panic!("{report:#?}");
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(
        &app.source[error.span.start.offset..error.span.end.offset],
        "42"
    );
    let target = session
        .definition(app.path, app.source.find("w/render").unwrap() + 2)
        .unwrap();
    assert_eq!(target.path, provider.path);
    assert_eq!(target.span.start.line(), 4);

    let source = app.source.replace(
        "(do (do (w/render 42)))",
        ";; parenox-ignore PNX2322: exercise the original do span\n(do (do (w/render 42)))",
    );
    let report = session.check_project(
        &[
            Source {
                source: &source,
                ..app
            },
            provider,
        ],
        None,
    );
    let [suppressed] = report.files[0].suppressed.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(suppressed.diagnostic.code, "PNX2322");
}

#[test]
fn checks_typed_top_level_calls_and_reports_opaque_load_time_effects() {
    let provider = Source {
        path: "setup.clj",
        source: "(ns setup)
                 (defn start {:t/sig '[string? :-> string?]} [text] text)",
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [setup :as setup]))
(defn- start {:t/sig '[string? :-> string?]} [text] text)
(defn untyped [x] x)
(start "ok")
(start 42)
(setup/start "ok")
(setup/start)
(untyped :ok)"#,
    };
    let report = Session::default().check_project(&[app, provider], None);
    assert!(!report.complete);
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| (finding.span.start.line(), finding.code.as_str()))
        .collect();
    assert_eq!(errors, [(5, "PNX2322"), (7, "PNX2554")], "{report:#?}");
    let warnings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX9001" && finding.severity == "warning")
        .map(|finding| finding.span.start.line())
        .collect();
    assert_eq!(warnings, [4, 5, 6, 7, 8], "{report:#?}");
}

#[test]
fn checks_arguments_of_loaded_source_calls_without_parameter_contracts() {
    let provider = Source {
        path: "registry.clj",
        source: "(ns registry) (defn install [value] (identity value))",
    };
    let edited = Source {
        source: "(ns registry) (defn install [value & options] value)",
        ..provider
    };
    let opaque = Source {
        source: "(ns registry) (defn install [value] value)
                  (alter-var-root #'install (fn [_] (constantly nil)))",
        ..provider
    };
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [registry :as r]))
(r/install (inc 1))
(r/install (inc "bad"))
(r/install 1 2)
(r/install (throw (ex-info "stop" {})) 2)"#,
    };
    let mut session = Session::default();
    for (dependency, errors, gaps) in [
        (
            provider,
            vec![("PNX2322", "\"bad\""), ("PNX2554", "r/install")],
            vec![2],
        ),
        (edited, vec![("PNX2322", "\"bad\"")], vec![2, 4]),
        (
            provider,
            vec![("PNX2322", "\"bad\""), ("PNX2554", "r/install")],
            vec![2],
        ),
        (opaque, vec![], vec![]),
    ] {
        let report = session.check_project(&[app, dependency], None);
        let diagnostics = &report.files[0].diagnostics;
        let found: Vec<_> = diagnostics
            .iter()
            .filter(|d| matches!(d.code.as_str(), "PNX2322" | "PNX2554"))
            .map(|d| {
                (
                    d.code.as_str(),
                    &app.source[d.span.start.offset..d.span.end.offset],
                )
            })
            .collect();
        assert_eq!(found, errors, "{report:#?}");
        let unchecked: Vec<_> = diagnostics
            .iter()
            .filter(|d| d.message == "Parameter types and load-time effects of top-level call to r/install are unchecked")
            .map(|d| d.span.start.line())
            .collect();
        assert_eq!(unchecked, gaps, "{report:#?}");
        assert!(!report.complete);
    }
}

#[test]
fn named_defmethod_self_calls_use_the_local_method_contract() {
    let source = Source {
        path: "render.clj",
        source: r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defmulti render identity)
(s/fdef render :args (s/cat :value string?) :ret string?)
(defmethod render :default local [value]
  (if (empty? value) value (local (subs value 1))))
(defmethod render :bad local [value] (local 12))"#,
    };
    let mut session = Session::default();
    let report = session.check_project(&[source], None);
    assert_eq!(report.stats.checked_functions, 2, "{report:#?}");
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect();
    let [error] = errors.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(error.code, "PNX2322", "{error:#?}");
    assert_eq!(
        &source.source[error.span.start.offset..error.span.end.offset],
        "12"
    );
    let usage = source.source.find("(local (subs").unwrap() + 1;
    let target = session.definition(source.path, usage).unwrap();
    assert_eq!(target.span.start.line(), 4);
    assert_eq!(
        &source.source[target.span.start.offset..target.span.end.offset],
        "local"
    );
}

#[test]
fn variadic_defmethod_checks_rest_bindings_and_self_calls() {
    let source = Source {
        path: "render.clj",
        source: r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defmulti render (fn [value & _] value))
(s/fdef render :args (s/cat :value string? :more (s/* string?)) :ret string?)
(defmethod render :default local [value & [option]]
  (if option (local (subs option 1)) value))
(defmethod render "bad-rest" [value & [option]]
  (if option (subs (inc option) 1) value))
(defmethod render "bad-call" local
  ([value] value)
  ([value & [option]] (if option (local value 42) value)))"#,
    };
    let report = Session::default().check_project(&[source], None);
    assert_eq!(report.stats.checked_functions, 3, "{report:#?}");
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            (
                finding.code.as_str(),
                &source.source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [("PNX2322", "option"), ("PNX2322", "42")],
        "{report:#?}"
    );
}

#[test]
fn unannotated_mode_checks_functions_and_methods_without_assuming_argument_types() {
    let source = Source {
        path: "smoke.clj",
        source: r#"(ns smoke)
(defn accepts-unknown [x] (inc x))
(defn bad [] (inc "oops"))
(defmulti render identity)
(defmethod render :bad local [x] (inc :bad))"#,
    };
    let default = Session::default().check_project(&[source], None);
    assert_eq!(default.stats.checked_functions, 0);

    let report = Session::default()
        .with_unannotated_bodies(true)
        .check_project(&[source], None);
    assert_eq!(report.stats.checked_functions, 3);
    assert!(!report.complete);
    let findings = &report.files[0].diagnostics;
    let errors: Vec<_> = findings
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| (finding.code.as_str(), finding.span.start.line()))
        .collect();
    assert_eq!(errors, [("PNX2322", 3), ("PNX2322", 5)], "{report:#?}");
    assert_eq!(
        findings
            .iter()
            .filter(|finding| finding.code == "PNX9002")
            .count(),
        1
    );
}

#[test]
fn unannotated_named_methods_check_recursive_arities() {
    let source = r#"(ns demo)
(defmulti render identity)
(defmethod render :fixed local [value] (local))
(defmethod render :variadic local [value & [option]] (apply local []))
(defmethod render :mixed local
  ([value] (local nil 4))
  ([value extra & [option]] (if option (apply local [value]) (local))))
(defmethod render :shadowed local [value]
  (let [local (fn [] :ok)] (local)))"#;
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("recursive_methods.clj", source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| (finding.code.as_str(), finding.span.start.line()))
        .collect();
    assert_eq!(
        errors,
        [("PNX2554", 3), ("PNX2554", 4), ("PNX2554", 7)],
        "{report:#?}"
    );
    assert!(!report.complete, "{report:#?}");
    let method_gaps: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| {
            finding.code == "PNX9001"
                && &source[finding.span.start.offset..finding.span.end.offset] == "defmethod"
        })
        .collect();
    let [gap] = method_gaps.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(gap.message.contains("4 unannotated methods"), "{gap:#?}");
}

#[test]
fn checks_core_string_and_bounds_errors_in_unannotated_method_bodies() {
    let source = r#"(ns demo)
(defmulti render (fn [value] value))
(defmethod render :parse [_] (parse-long :oops))
(defmethod render :substring [_] (subs nil 0))
(defmethod render :bounds [_] (nth [:one] 2))
(defmethod render :slice [_] (subvec [:one] 0 2))
(defmethod render :optional [value] (parse-long value))
(defmethod render :fallback [_] (nth [:one] 2 :default))
(defmethod render :opaque [configure] (configure) (parse-long :maybe))
(defmethod render :unloaded [_] (clojure.string/join "," 42) (parse-long :maybe))"#;
    let check = |source| Session::default().check("methods.clj", source);
    let report = check(source);
    assert!(!report.complete, "{report:#?}");
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| (finding.code.as_str(), finding.span.start.line()))
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX2322", 3),
            ("PNX2322", 4),
            ("PNX2801", 5),
            ("PNX2801", 6),
        ],
        "{report:#?}"
    );

    let shadowed = source.replace(
        "(defmethod render :parse",
        "(defn parse-long [value] value)\n(defmethod render :parse",
    );
    let report = check(&shadowed);
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|finding| { finding.code == "PNX2322" && finding.span.start.line() == 4 }),
        "{report:#?}"
    );
}

#[test]
fn checks_local_defmethod_bodies_against_multimethod_fdefs() {
    let source = Source {
        path: "render.clj",
        source: r#"(ns demo (:require [clojure.spec.alpha :as s] [clojure.string :as str]))
(defmulti render identity)
(s/fdef render :args (s/cat :value string?) :ret string?)
(defmethod render :default [value] (str/trim value))
(defmethod render :bad [value] 42)
(defmethod render :other [value fallback] fallback)"#,
    };
    let mut session = Session::default();
    let report = session.check_project(&[source], None);
    assert_eq!(report.stats.checked_functions, 2, "{report:#?}");
    let findings = &report.files[0].diagnostics;
    let errors: Vec<_> = findings
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect();
    let [error] = errors.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(error.code, "PNX2322");
    assert_eq!(
        &source.source[error.span.start.offset..error.span.end.offset],
        "42"
    );
    assert_eq!(error.contract.as_ref().unwrap().name, "demo/render");
    assert!(
        findings.iter().any(|finding| finding.span.start.line() == 4
            && finding.message.contains("Dispatch analysis"))
    );
    assert!(findings.iter().any(|finding| finding.span.start.line() == 6
        && finding.message.contains("Dispatch and type checking")));

    let edited = source.source.replace(":ret string?", ":ret int?");
    let report = session.check_project(
        &[Source {
            source: &edited,
            ..source
        }],
        None,
    );
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .collect();
    let [error] = errors.as_slice() else {
        panic!("{report:#?}")
    };
    assert_eq!(error.span.start.line(), 4);
    assert_eq!(error.code, "PNX2322");
}

#[test]
fn checks_multimethod_bodies_and_keeps_conditional_bindings_in_scope() {
    let methods = Source {
        path: "methods.clj",
        source: "(ns handlers (:require [helpers :as h :refer [emit]]))
(defmulti publish identity)
(defmethod publish (h/tag)
  ([payload]
   (when-some [message (emit payload)]
     (h/sendd message)))
  ([payload fallback]
   (if-let [emit (emit payload)]
     (emit fallback)
     (emit))))",
    };
    let helpers = Source {
        path: "helpers.clj",
        source: "(ns helpers (:gen-class))
(defn emit [payload] payload)
(defn tag [hint] hint)",
    };
    let mut session = Session::default();
    let report = session.check_project(&[methods, helpers], None);
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| (d.code.as_str(), d.span.start.line()))
        .collect();
    assert_eq!(
        findings,
        [("PNX2554", 3), ("PNX2304", 6), ("PNX2554", 10)],
        "{report:#?}"
    );
    assert!(
        report.files[0].diagnostics.iter().any(|d| {
            d.severity == "warning" && d.message.contains("Dispatch and type checking")
        })
    );
    assert!(
        report.files[1]
            .diagnostics
            .iter()
            .any(|d| { d.severity == "warning" && d.message.contains("JVM class generation") })
    );

    let matched = methods.source.find("(emit fallback)").unwrap() + 1;
    let target = session.definition(methods.path, matched).unwrap();
    assert_eq!(target.path, methods.path);
    assert_eq!(
        target.span.start.offset,
        methods.source.find("[emit (emit").unwrap() + 1
    );
    let fallback = methods.source.rfind("(emit)").unwrap() + 1;
    let target = session.definition(methods.path, fallback).unwrap();
    assert_eq!(target.path, helpers.path);
    assert_eq!(target.span.start.line(), 2);
}

#[test]
fn checks_calls_in_untyped_try_and_case_without_visiting_case_constants() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [api :as a]))
(defn handle [problem]
  (try (throw (a/missing problem))
    (catch Exception problem
      (case (a/dispatch problem)
        (a/constant "literal") (a/emit problem)
        () (a/dead)
        (a/emit)))
    (finally (a/cleanup problem))))"#,
    };
    let api = Source {
        path: "api.clj",
        source: "(ns api)
(defn dispatch [x] x)
(defn emit [x] x)
(defn cleanup [x] x)",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, api], None);
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| {
            (
                d.code.as_str(),
                &app.source[d.span.start.offset..d.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [("PNX2304", "a/missing"), ("PNX2554", "a/emit")],
        "{report:#?}"
    );

    let catch_use = app.source.find("a/emit problem").unwrap() + "a/emit ".len();
    let cleanup_use = app.source.find("a/cleanup problem").unwrap() + "a/cleanup ".len();
    let catch = session.definition(app.path, catch_use).unwrap();
    let cleanup = session.definition(app.path, cleanup_use).unwrap();
    assert_eq!(
        catch.span.start.offset,
        app.source.find("Exception problem").unwrap() + "Exception ".len()
    );
    assert_eq!(
        cleanup.span.start.offset,
        app.source.find("[problem]").unwrap() + 1
    );
}

#[test]
fn qualified_var_references_distinguish_proven_absence_from_private_vars() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [dep :as d]))
(defn missing {:t/sig '[:-> t/any]} [] #'d/absent)
(defn private-source {:t/sig '[:-> t/any]} [] (var d/secret ignored-symbol))
(defn unsupported-signature {:t/sig '[:-> t/any]} [] #'d/present)
(defn builtin-private {:t/sig '[:-> t/any]} [] #'clojure.core/*loaded-libs*)
(defn untyped-dead-branch [] (if false #'d/absent 1))
(defn untyped-private [] (var d/secret (d/absent)))
(defn quoted-var-data [] (quote (var d/absent)))
(defn opaque-macro-argument [] (unknown-macro #'d/absent))
(defn untyped-explicit-var [] (var d/absent (d/ignored)))"#,
    };
    let provider = Source {
        path: "dep.clj",
        source: r#"(ns dep)
(def ^:private secret 1)
(defn present {:t/sig 'unknown-signature} [] :value)"#,
    };
    let updated = format!("{}\n(def ^:private absent 2)", provider.source);
    let updated = Source {
        source: &updated,
        ..provider
    };
    let findings = |report: &parenox::ProjectReport| {
        report.files[0]
            .diagnostics
            .iter()
            .map(|d| {
                (
                    d.code.clone(),
                    &app.source[d.span.start.offset..d.span.end.offset],
                )
            })
            .collect::<Vec<_>>()
    };
    let normalize = |report: &parenox::ProjectReport| {
        serde_json::to_value(&report.files[0].diagnostics).unwrap()
    };
    let mut session = Session::default();
    let initial = session.check_project(&[app, provider], None);
    assert_eq!(
        findings(&initial),
        [
            ("PNX2304".into(), "d/absent"),
            ("PNX9001".into(), "(var d/secret ignored-symbol)"),
            ("PNX9001".into(), "#'d/present"),
            ("PNX9001".into(), "#'clojure.core/*loaded-libs*"),
            (
                "PNX9002".into(),
                "(defn untyped-dead-branch [] (if false #'d/absent 1))",
            ),
            ("PNX2304".into(), "d/absent"),
            (
                "PNX9002".into(),
                "(defn untyped-private [] (var d/secret (d/absent)))",
            ),
            (
                "PNX9002".into(),
                "(defn quoted-var-data [] (quote (var d/absent)))",
            ),
            (
                "PNX9002".into(),
                "(defn opaque-macro-argument [] (unknown-macro #'d/absent))",
            ),
            (
                "PNX9002".into(),
                "(defn untyped-explicit-var [] (var d/absent (d/ignored)))",
            ),
            ("PNX2304".into(), "d/absent"),
        ],
        "{initial:#?}"
    );

    let warm = session.check_project(&[app, updated], None);
    let cold = Session::default().check_project(&[app, updated], None);
    assert_eq!(findings(&warm)[0], ("PNX9001".into(), "#'d/absent"));
    assert!(
        warm.files[0]
            .diagnostics
            .iter()
            .all(|d| d.code != "PNX2304")
    );
    assert_eq!(warm.files[0].stats.checked_functions, 1);
    assert_eq!(warm.files[0].stats.reused_functions, 3);
    assert_eq!(normalize(&warm), normalize(&cold));
    assert_eq!(
        normalize(&session.check_project(&[app, provider], None)),
        normalize(&initial)
    );
}

#[test]
fn local_var_operands_resolve_namespace_mappings_inside_let() {
    let source = r#"(ns app (:refer-clojure :exclude [map ns]))
;; reserved declaration.
(defn local-ref {:t/sig '[:-> t/any]} [] (let [local 1] #'local))
(defn self-ref {:t/sig '[:-> t/any]} [] #'app/local)
(defn excluded {:t/sig '[:-> t/any]} [] #'map)
(defn core-vars {:t/sig '[:-> t/any]} [] [#'ns #'assoc])
(defn class-ref {:t/sig '[:-> t/any]} [] #'String)"#;
    let updated = source.replace(";; reserved declaration.", "(def ^:private local 42)");
    let app = Source {
        path: "app.clj",
        source,
    };
    let edited = Source {
        source: &updated,
        ..app
    };
    let missing = |report: &parenox::ProjectReport, source: &str| {
        report.files[0]
            .diagnostics
            .iter()
            .filter(|d| d.code == "PNX2304")
            .map(|d| source[d.span.start.offset..d.span.end.offset].to_owned())
            .collect::<Vec<_>>()
    };
    let normalize = |report: &parenox::ProjectReport| {
        serde_json::to_value(&report.files[0].diagnostics).unwrap()
    };
    let mut session = Session::default();
    let before = session.check_project(&[app], None);
    assert_eq!(
        missing(&before, source),
        ["local", "app/local", "map", "String"],
        "{before:#?}"
    );
    assert_eq!(
        before.files[0]
            .diagnostics
            .iter()
            .filter(|d| d.code == "PNX9001")
            .count(),
        2
    );
    let after = session.check_project(&[edited], None);
    assert_eq!(missing(&after, &updated), ["map", "String"], "{after:#?}");
    assert_eq!(after.files[0].stats.checked_functions, 2);
    assert_eq!(after.files[0].stats.reused_functions, 3);
    assert_eq!(
        normalize(&after),
        normalize(&Session::default().check_project(&[edited], None))
    );
    assert_eq!(
        normalize(&before),
        normalize(&session.check_project(&[app], None))
    );
}

#[test]
fn load_time_code_can_make_a_provider_var_inventory_incomplete() {
    let consumer = Source {
        path: "app.clj",
        source: r#"(ns app (:require [dep :as d]))
(defn quoted {:t/sig '[:-> t/any]} [] #'d/injected)
(defn value {:t/sig '[:-> t/any]} [] d/injected)
(defn stable {:t/sig '[:-> number?]} [] 1)"#,
    };
    let provider = Source {
        path: "dep.clj",
        source: r#"(ns dep (:require [setup :as s]))
(def marker :ready)
(defn annotated {:doc "ready" :example '(s/setup! 'dep)} [] 1)"#,
    };
    let setup = Source {
        path: "setup.clj",
        source: r#"(ns setup)
(defn setup! [ns-name] (intern ns-name 'injected 42))"#,
    };
    let findings = |report: &parenox::ProjectReport| {
        report.files[0]
            .diagnostics
            .iter()
            .map(|d| {
                (
                    d.code.clone(),
                    &consumer.source[d.span.start.offset..d.span.end.offset],
                )
            })
            .collect::<Vec<_>>()
    };
    let normalize = |report: &parenox::ProjectReport| {
        serde_json::to_value(&report.files[0].diagnostics).unwrap()
    };
    let mut session = Session::default();
    let before = session.check_project(&[consumer, provider, setup], None);
    assert_eq!(
        findings(&before),
        [
            ("PNX2304".into(), "d/injected"),
            ("PNX2304".into(), "d/injected"),
        ],
        "{before:#?}"
    );
    for dynamic in [
        provider.source.replace(":ready", "(s/setup! 'dep)"),
        provider
            .source
            .replace("def marker", "def ^{:doc (s/setup! 'dep)} marker"),
        provider.source.replace("\"ready\"", "(s/setup! 'dep)"),
    ] {
        let dynamic = Source {
            source: &dynamic,
            ..provider
        };
        let after = session.check_project(&[consumer, dynamic, setup], None);
        assert_eq!(
            findings(&after),
            [
                ("PNX9001".into(), "#'d/injected"),
                ("PNX9003".into(), "d/injected"),
            ],
            "{after:#?}"
        );
        assert_eq!(after.files[0].stats.checked_functions, 2);
        assert_eq!(after.files[0].stats.reused_functions, 1);
        assert_eq!(
            normalize(&after),
            normalize(&Session::default().check_project(&[consumer, dynamic, setup], None))
        );
        assert_eq!(
            normalize(&before),
            normalize(&session.check_project(&[consumer, provider, setup], None))
        );
    }
}

#[test]
fn checks_project_calls_in_explicit_jvm_operands_of_untyped_bodies() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [api :as a]))
(defn from-receiver [] (. (a/receiver "abc") (length)))
(defn from-member [] (. "abc" (charAt (a/nested-index)) (a/ignored-tail)))
(defn from-flat-member [] (. "abc" charAt (a/flat-index)))
(defn from-constructor [] (new java.io.File (a/path)))"#,
    };
    let provider = Source {
        path: "api.clj",
        source: "(ns api)",
    };
    let updated = Source {
        source: r#"(ns api)
(defn receiver [x] x)
(defn nested-index [] 1)
(defn flat-index [] 1)
(defn path [] "file.txt")"#,
        ..provider
    };
    let findings = |report: &parenox::ProjectReport| {
        serde_json::to_value(
            &report
                .files
                .iter()
                .find(|file| file.path == app.path)
                .unwrap()
                .diagnostics,
        )
        .unwrap()
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, provider], None);
    let errors: Vec<_> = report
        .files
        .iter()
        .find(|file| file.path == app.path)
        .unwrap()
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| {
            (
                d.code.as_str(),
                &app.source[d.span.start.offset..d.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("PNX2304", "a/receiver"),
            ("PNX2304", "a/nested-index"),
            ("PNX2304", "a/flat-index"),
            ("PNX2304", "a/path"),
        ],
        "{report:#?}"
    );

    let warm = session.check_project(&[app, updated], None);
    let cold = Session::default().check_project(&[app, updated], None);
    assert_eq!(findings(&warm), findings(&cold));
    assert!(
        warm.files
            .iter()
            .all(|file| file.diagnostics.iter().all(|d| d.severity != "error")),
        "{warm:#?}"
    );
    let reverted = session.check_project(&[app, provider], None);
    assert_eq!(findings(&reverted), findings(&report));
}

#[test]
fn checks_untyped_thread_steps_with_the_implicit_argument_and_named_scope() {
    let app = Source {
        path: "app.clj",
        source: r#"(ns app (:require [api :as a :refer [trim]] [macros :as m]))
(defn pipeline [input]
  (-> input trim (a/append "tail"))
  (->> input (a/trim :extra))
  (some-> input a/missing)
  (cond-> input (a/test) (a/append :tail))
  (as-> input value (a/trim value))
  (-> (a/not-expanded) m/ignore))"#,
    };
    let api = Source {
        path: "api.clj",
        source: "(ns api)
(defn trim [x] x)
(defn append [x y] [x y])
(defn test [x] x)",
    };
    let macros = Source {
        path: "macros.clj",
        source: "(ns macros) (defmacro ignore [_] nil)",
    };
    let mut session = Session::default();
    let report = session.check_project(&[app, api, macros], None);
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| {
            (
                d.code.as_str(),
                &app.source[d.span.start.offset..d.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("PNX2554", "a/trim"),
            ("PNX2304", "a/missing"),
            ("PNX2554", "a/test")
        ],
        "{report:#?}"
    );
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .any(|d| d.message.contains("a/trim expects 1 arguments, got 2"))
    );

    let trim = app.source.find("input trim").unwrap() + "input ".len();
    let target = session.definition(app.path, trim).unwrap();
    assert_eq!(target.path, api.path);
    assert_eq!(target.span.start.line(), 2);
    let bound = app.source.find("input value").unwrap() + "input ".len();
    let usage = app.source.find("a/trim value").unwrap() + "a/trim ".len();
    let target = session.definition(app.path, usage).unwrap();
    assert_eq!(target.path, app.path);
    assert_eq!(target.span.start.offset, bound);
}

#[test]
fn navigates_unchecked_named_jvm_vars_and_respects_metadata() {
    let provider = Source {
        path: "provider.clj",
        source: "(ns provider)\n(declare render)\n(defmulti render \"Text\" type)\n(defonce state (atom {}))\n(defmulti hidden {:private true} type)",
    };
    let caller = Source {
        path: "caller.cljc",
        source: "(ns caller (:require [provider :as p]))\n(defn f [] [p/render p/state p/hidden])",
    };
    let mut session = Session::default();
    let report = session.check_project(&[caller, provider], None);
    assert!(!report.complete, "{report:#?}");
    assert!(
        report.files.iter().all(|file| file
            .diagnostics
            .iter()
            .all(|diagnostic| { diagnostic.severity == "warning" })),
        "{report:#?}"
    );
    for (name, line) in [("p/render", 3), ("p/state", 4)] {
        let target = session
            .definition(caller.path, caller.source.find(name).unwrap())
            .unwrap();
        assert_eq!(target.path, provider.path);
        assert_eq!(target.span.start.line(), line);
    }
    assert!(
        session
            .definition(caller.path, caller.source.find("p/hidden").unwrap())
            .is_none()
    );
}

#[test]
fn explicit_referrals_check_public_names_and_navigate_through_renames() {
    let consumer = Source {
        path: "caller.cljc",
        source: "(ns caller (:require [provider :refer [label hidden typo] :rename {label title}]
                                     [external :refer [provided]]))",
    };
    let provider = Source {
        path: "provider.clj",
        source: "(ns provider)\n(defn label {:t/sig '[:-> string?]} [] \"ready\")
                                (defn- hidden [] \"hidden\")",
    };
    let mut session = Session::default();
    let report = session.check_project(&[consumer, provider], None);
    let diagnostics = &report.files[0].diagnostics;
    assert_eq!(diagnostics.len(), 2, "{report:#?}");
    for (diagnostic, name) in diagnostics.iter().zip(["hidden", "typo"]) {
        assert_eq!(diagnostic.code, "PNX2304");
        assert_eq!(
            &consumer.source[diagnostic.span.start.offset..diagnostic.span.end.offset],
            name
        );
    }
    for offset in [
        consumer.source.find("label").unwrap(),
        consumer.source.rfind("label").unwrap(),
        consumer.source.find("title").unwrap(),
    ] {
        let target = session.definition(consumer.path, offset).unwrap();
        assert_eq!(target.path, provider.path);
        assert_eq!(target.span.start.line(), 2);
        assert_eq!(
            session.var_at(consumer.path, offset).unwrap().name,
            "provider/label"
        );
    }
    assert!(
        session
            .definition(consumer.path, consumer.source.find("hidden").unwrap())
            .is_none()
    );

    let dynamic = Source {
        source: "(ns provider) (intern *ns* 'typo 42)",
        ..provider
    };
    let partial = session.check_project(&[consumer, dynamic], None);
    assert!(partial.files[0].diagnostics.is_empty(), "{partial:#?}");
}

#[test]
fn checks_aliased_calls_in_unannotated_bodies_when_source_exports_are_known() {
    let app = r#"(ns app (:require [dep :as d]))
      (defn f [x] (let [a x]
        [(if a (d/titl a) (d/title a))
         '(d/quoted) (opaque (d/macro-data))]))"#;
    let base = "(ns dep) (defn title [x] x)";
    let mut session = Session::default();
    let mut check = |provider| {
        session.check_project(
            &[
                Source {
                    path: "app.clj",
                    source: app,
                },
                Source {
                    path: "dep.clj",
                    source: provider,
                },
            ],
            None,
        )
    };
    let broken = check(base);
    assert!(!broken.complete);
    let unresolved: Vec<_> = broken.files[0]
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "PNX2304")
        .collect();
    assert_eq!(unresolved.len(), 1, "{:?}", broken.files[0].diagnostics);
    let span = unresolved[0].span;
    assert_eq!(&app[span.start.offset..span.end.offset], "d/titl");

    for provider in [
        "(ns dep) (defn title [x] x) (defn titl [x] x)",
        "(ns dep) (defn title [x] x) (def generated (intern *ns* 'titl identity))",
        "(ns dep) (defn title [x] x) (make-defs)",
        "(ns dep) (defn title [x] x",
    ] {
        let report = check(provider);
        assert!(
            !report.files[0]
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "PNX2304")
        );
    }
}

#[test]
fn named_record_factories_preserve_missing_and_extension_fields() {
    let source = r#"(ns demo (:require [clojure.spec.alpha :as s]))
(defrecord Label [text enabled])
(defn fields {:t/sig '[:-> (s/tuple nil? #{false} #{"ready"} #{true})]} []
  (let [label (map->Label {:enabled false :extra "ready"})]
    [(:text label) (:enabled label) (:extra label) (contains? label :text)]))
(defn empty-label {:t/sig '[:-> nil?]} [] (:text (map->Label nil)))
(defn wrong {:t/sig '[:-> t/any]} [] (map->Label false))
(defn from-entries {:t/sig '[:-> #{false}]} [] (:enabled (map->Label [[:enabled false]])))
(defn opaque {:t/sig '[t/any :-> t/any]} [entries] (map->Label entries))"#;
    let report = Session::default().check("demo.clj", source);
    let [declaration, wrong, opaque] = report.diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(declaration.code, "PNX9001");
    assert_eq!(wrong.code, "PNX2322");
    assert_eq!(
        &source[wrong.span.start.offset..wrong.span.end.offset],
        "false"
    );
    assert_eq!(opaque.code, "PNX9001");
    assert_eq!(opaque.severity, "warning");
    assert_eq!(
        &source[opaque.span.start.offset..opaque.span.end.offset],
        "entries"
    );
}

#[test]
fn record_entry_conversion_tracks_changes_to_the_generated_into_call() {
    let source = Source {
        path: "consumer.clj",
        source: r#"(ns consumer (:require [labels :as l]))
(defn enabled {:t/sig '[:-> #{false}]} [] (:enabled (l/map->Label [[:enabled false]])))
(defn independent {:t/sig '[:-> #{:same}]} [] :same)"#,
    };
    let provider = Source {
        path: "labels.clj",
        source: "(ns labels) (defrecord Label [enabled])",
    };
    let replacement = Source {
        path: "overrides.clj",
        source: "(ns overrides) (alter-var-root #'clojure.core/into (constantly (constantly {})))",
    };
    let mut session = Session::default();
    let original = session.check_project(&[source, provider], None);
    assert!(original.files[0].complete, "{original:#?}");
    let files = [source, provider, replacement];
    let warm = session.check_project(&files, None);
    let cold = Session::default().check_project(&files, None);
    assert_eq!(warm.files[0].stats.checked_functions, 1);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    let [gap] = warm.files[0].diagnostics.as_slice() else {
        panic!("{warm:#?}");
    };
    assert!(gap.message.contains("clojure.core/into"));
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
}

#[test]
fn positional_record_factories_keep_field_types_after_provider_edits() {
    let caller = Source {
        path: "app.clj",
        source: r#"(ns app (:require [labels :as l]))
(defn text {:t/sig '[:-> #{"ready"}]} [] (:text (l/->Label "ready" false)))
(defn enabled {:t/sig '[:-> #{false}]} [] (get (apply l/->Label ["ready" false]) :enabled))
(defn invalid {:t/sig '[:-> string?]} [] (:text (l/->Label 42 false)))
(defn independent {:t/sig '[:-> #{:stable}]} [] :stable)"#,
    };
    let provider = Source {
        path: "labels.clj",
        source: "(ns labels) (defrecord Label [text enabled])",
    };
    let mut session = Session::default();
    let original = session.check_project(&[caller, provider], None);
    let [finding] = original.files[0].diagnostics.as_slice() else {
        panic!("{original:#?}");
    };
    assert_eq!(finding.code, "PNX2322");
    assert_eq!(finding.span.start.line(), 4);
    assert_eq!(finding.actual.as_deref(), Some("Number"));
    let changed = Source {
        source: "(ns labels) (defrecord Label [caption enabled])",
        ..provider
    };
    let files = [caller, changed];
    let warm = session.check_project(&files, None);
    let cold = Session::default().check_project(&files, None);
    assert_eq!(warm.files[0].stats.checked_functions, 3);
    assert_eq!(warm.files[0].stats.reused_functions, 1);
    assert_eq!(warm.files[0].diagnostics[0].actual.as_deref(), Some("Nil"));
    assert_eq!(
        serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );

    let opaque = Source {
        source: "(ns labels) (defrecord Label [^long text enabled])",
        ..provider
    };
    let report = session.check_project(&[caller, opaque], None);
    assert!(!report.files[0].complete);
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.severity == "warning")
    );
}

#[test]
fn checks_source_arities_and_record_factories_without_contracts() {
    let app = r#"(ns shop (:require [catalog :as c]))
      (defn products []
        [(c/->Item "first" 1)
         (c/map->Item {:name "second" :count 2})
         (c/->Item "too few")
         (c/map->Item {} :unexpected)
         (c/label (c/laebl "typo"))
         (c/label)
         (c/label "one" "two" "three")
         (c/dynamic)
         (c/redefined)])"#;
    let provider = r#"(ns catalog)
        (defrecord ^:private Item [name count])
        (defmethod print-method Item [item writer] (.write writer (:name item)))
        (defn label ([x] x) ([x y & more] (list x y more)))
        (defn ^:dynamic dynamic [x] x)
        (defn redefined [x] x)
        (defn redefined [] :last)"#;
    let mut session = Session::default();
    let sources = |provider| {
        [
            Source {
                path: "shop.clj",
                source: app,
            },
            Source {
                path: "catalog.clj",
                source: provider,
            },
        ]
    };
    let report = session.check_project(&sources(provider), None);
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == "error")
        .map(|diagnostic| {
            let span = diagnostic.span;
            (
                diagnostic.code.as_str(),
                &app[span.start.offset..span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX2554", "c/->Item"),
            ("PNX2554", "c/map->Item"),
            ("PNX2304", "c/laebl"),
            ("PNX2554", "c/label"),
        ],
        "{report:#?}"
    );
    assert!(!report.complete);

    for name in ["c/->Item", "c/map->Item"] {
        let definition = session
            .definition("shop.clj", app.find(name).unwrap())
            .unwrap();
        assert_eq!(definition.path, "catalog.clj");
        assert_eq!(
            &provider[definition.span.start.offset..definition.span.end.offset],
            "Item"
        );
    }

    let edited_provider = provider.replace("([x] x)", "([] :none) ([x] x)");
    let warm = session.check_project(&sources(&edited_provider), None);
    let cold = Session::default().check_project(&sources(&edited_provider), None);
    let messages = |report: &ProjectReport| {
        report.files[0]
            .diagnostics
            .iter()
            .map(|d| (&d.code, &d.message))
            .map(|(code, message)| (code.clone(), message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(messages(&warm), messages(&cold));
    assert!(
        !messages(&warm)
            .iter()
            .any(|(_, message)| message.contains("c/label expects"))
    );
}

#[test]
fn checks_referred_source_arities_through_scoped_core_forms() {
    let app = Source {
        path: "app.cljc",
        source: r#"(ns app (:require [catalog :refer [size] :rename {size size-of}]))
          (defn scan [input]
            (loop [i 0]
              (if (>= i (size-of input :extra)) i (recur (inc i)))))
          (defn sequential [] (let [size-of (size-of "" :extra)] (size-of)))
          (defn qualified [] (catalog/size))
          (defn shadowed [{:keys [some.namespace/size-of]}] (size-of :local :local))
          (defn named [] (fn size-of [& xs] (size-of :local :local)))
          (defn unsupported [] (unknown-macro (size-of :macro-data :macro-data)))
          (defn quoted [] '(size-of :data :data))"#,
    };
    let library = Source {
        path: "catalog.clj",
        source: "(ns catalog) (defn size [value] (count value))",
    };
    let report = Session::default().check_project(&[app, library], None);
    let errors: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == "error")
        .collect();
    assert_eq!(errors.len(), 3, "{report:#?}");
    for (diagnostic, line) in errors.into_iter().zip([4, 5, 6]) {
        assert_eq!(diagnostic.code, "PNX2554");
        assert_eq!(diagnostic.span.start.line(), line);
    }
}

#[test]
fn navigates_referred_uses_and_lexically_shadowing_locals() {
    let app = Source {
        path: "app.cljc",
        source: r#"(ns app (:require [catalog :refer [size] :rename {size size-of}]))
          (defn measure [input]
            (let [length (size-of (:name input))
                  {:keys [custom/size-of]} input]
              [(size-of length) '(size-of length)]))"#,
    };
    let library = Source {
        path: "catalog.clj",
        source: "(ns catalog)\n(defn size {:t/sig '[string? :-> number?]} [text] (count text))",
    };
    let mut session = Session::default();
    session.check_project(&[app, library], None);
    let imported = app.source.find("(size-of (:name input)").unwrap() + 1;
    let provider = session.definition(app.path, imported).unwrap();
    assert_eq!(provider.path, library.path);
    assert_eq!(provider.span.start.line(), 2);
    let var = session.var_at(app.path, imported).unwrap();
    assert_eq!(var.name, "catalog/size");
    assert_eq!(var.signatures.len(), 1);

    for (use_prefix, declaration) in [("(:name ", "input"), ("[(", "custom/size-of")] {
        let offset = app.source.find(use_prefix).unwrap() + use_prefix.len();
        let target = session.definition(app.path, offset).unwrap();
        assert_eq!(target.path, app.path);
        assert_eq!(
            &app.source[target.span.start.offset..target.span.end.offset],
            declaration
        );
        assert!(session.var_at(app.path, offset).is_none());
    }
    let quoted = app.source.rfind("'(size-of").unwrap() + 2;
    assert!(session.definition(app.path, quoted).is_none());
}

#[test]
fn checks_project_calls_in_standard_test_assertions() {
    let source = r#"
        (ns shop-test (:require [clojure.test :refer :all] [catalog :as catalog]))
        (deftest validates-item
          (testing "look up an item"
            (is (= "Ada" (catalog/label "Ada")))
            (is (nil? (catalog/lable "Ada")))
            (is (= nil (catalog/label)))
            (is (custom-assertion (catalog/quoted-data)))
            '(is (= nil (catalog/quoted-data)))))
    "#;
    let report = Session::default().check_project(
        &[
            Source {
                path: "shop_test.clj",
                source,
            },
            Source {
                path: "catalog.clj",
                source: "(ns catalog) (defn label [name] name)",
            },
        ],
        None,
    );
    assert!(!report.complete);
    let found: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == "error")
        .map(|diagnostic| {
            let span = diagnostic.span;
            (
                diagnostic.code.as_str(),
                &source[span.start.offset..span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        found,
        [("PNX2304", "catalog/lable"), ("PNX2554", "catalog/label")],
        "{report:#?}"
    );
}

#[test]
fn checks_exception_assertions_inside_mutually_scoped_local_functions() {
    let source = r#"(ns cases (:require [clojure.test :refer :all] [catalog :as c :refer [label]]))
        (deftest examples
          (letfn [(outer [x] (label x x))
                  (label [x y & {:keys [style]}] (c/label x :extra))]
            (is (thrown? IllegalArgumentException (c/lable "typo")))
            (is (thrown-with-msg? Exception (c/regex) (outer "ok")))
            (is (custom-assertion (c/quoted-data)))))"#;
    let mut session = Session::default();
    let report = session.check_project(
        &[
            Source {
                path: "cases.cljc",
                source,
            },
            Source {
                path: "catalog.cljc",
                source: "(ns catalog)\n(defn label [x] x)",
            },
        ],
        None,
    );
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| {
            (
                d.code.as_str(),
                &source[d.span.start.offset..d.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX2554", "c/label"),
            ("PNX2304", "c/lable"),
            ("PNX2304", "c/regex")
        ],
        "{report:#?}"
    );
    let reference = source.find("(label x x)").unwrap() + 1;
    let binding = session.definition("cases.cljc", reference).unwrap();
    assert_eq!(binding.path, "cases.cljc");
    assert_eq!(
        binding.span.start.offset,
        source.find("(label [x y ").unwrap() + 1
    );
}

#[test]
fn checks_fixed_calls_in_are_templates_and_preserves_placeholder_scope() {
    let source = r#"(ns cases (:require [clojure.test :as t] [catalog :as c :refer [label]]))
        (t/deftest examples
          (t/are [seen] (= "ok" (c/label seen)) "ok")
          (t/are [arg answer] (= (c/lable arg) answer) "a" "A" "b" "B")
          (t/are [arg] (= (c/label arg :extra) arg) 0 1)
          (t/are [label] (= "ok" (label)) (constantly "ok"))
          (t/are [if] (= '(c/quoted-data) (if (c/quoted-data))) quote)
          (t/are [slot] (= 0 (let [slot (fn [] 0)] (label))) label)
          (t/are [item] (= 0 (c/quoted-data)) (c/quoted-data) 0))"#;
    let mut session = Session::default();
    let report = session.check_project(
        &[
            Source {
                path: "cases.cljc",
                source,
            },
            Source {
                path: "catalog.clj",
                source: "(ns catalog) (defn label [x] x)",
            },
        ],
        None,
    );
    let findings: Vec<_> = report.files[0]
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .map(|d| {
            (
                d.code.as_str(),
                &source[d.span.start.offset..d.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX2304", "c/lable"),
            ("PNX2554", "c/label"),
            ("PNX2304", "c/quoted-data")
        ],
        "{report:#?}"
    );
    let reference = source.find("c/label seen").unwrap() + "c/label ".len();
    let binding = session.definition("cases.cljc", reference).unwrap();
    assert_eq!(
        binding.span.start.offset,
        source.find("[seen]").unwrap() + 1
    );
}

fn clinic() -> BTreeMap<&'static str, String> {
    [
        (
            "clinic/model.clj",
            include_str!("../examples/clinic/model.clj"),
        ),
        (
            "clinic/store.clj",
            include_str!("../examples/clinic/store.clj"),
        ),
        (
            "clinic/service.clj",
            include_str!("../examples/clinic/service.clj"),
        ),
        (
            "clinic/http.clj",
            include_str!("../examples/clinic/http.clj"),
        ),
    ]
    .into_iter()
    .map(|(path, source)| (path, source.into()))
    .collect()
}

fn run(
    session: &mut Session,
    files: &BTreeMap<&str, String>,
    externs: Option<&str>,
) -> ProjectReport {
    let sources: Vec<_> = files
        .iter()
        .map(|(path, source)| Source { path, source })
        .collect();
    session.check_project(
        &sources,
        externs.map(|source| Source {
            path: "externs.edn",
            source,
        }),
    )
}

fn fix(files: &mut BTreeMap<&str, String>) {
    let service = files.get_mut("clinic/service.clj").unwrap();
    *service = service.replace(
        "(str/upper-case (:name patient))",
        "(str/upper-case (or (:name patient) \"Unknown\"))",
    );
    let http = files.get_mut("clinic/http.clj").unwrap();
    *http = http
        .replace("(store/find-patient 42)", "(store/find-patient id)")
        .replace("(str/starts-with? 42", "(str/starts-with? id");
}

#[test]
fn clinic_errors_fixes_and_warm_checks_preserve_cross_file_types() {
    let mut files = clinic();
    let mut session = Session::default();
    let initial = run(&mut session, &files, Some(EXTERNS));
    assert!(!initial.ok && initial.complete, "{initial:#?}");
    assert_eq!(
        initial
            .files
            .iter()
            .map(|f| f.diagnostics.len())
            .sum::<usize>(),
        3
    );
    assert_eq!(
        initial
            .files
            .iter()
            .find(|f| f.path.ends_with("http.clj"))
            .unwrap()
            .diagnostics
            .len(),
        2
    );
    assert_eq!(initial.stats.parsed_files, 5);
    fix(&mut files);
    let fixed = run(&mut session, &files, Some(EXTERNS));
    assert!(fixed.ok && fixed.complete, "{fixed:#?}");
    assert_eq!(fixed.stats.parsed_files, 2);
    assert_eq!(fixed.stats.checked_functions, 2);
    assert_eq!(fixed.stats.reused_functions, 1);
    let warm = run(&mut session, &files, Some(EXTERNS));
    assert!(warm.ok);
    assert_eq!(warm.stats.parsed_files, 0);
    assert_eq!(warm.stats.checked_functions, 0);
    assert_eq!(warm.stats.reused_functions, 3);
}

#[test]
fn body_edits_reuse_consumers_but_signature_and_extern_changes_recheck_them() {
    let mut files = clinic();
    fix(&mut files);
    let mut session = Session::default();
    assert!(run(&mut session, &files, Some(EXTERNS)).ok);
    let service = files.get_mut("clinic/service.clj").unwrap();
    *service = service.replace("Unknown", "Anonymous");
    let body = run(&mut session, &files, Some(EXTERNS));
    assert!(body.ok);
    assert_eq!(body.stats.checked_functions, 1);
    assert_eq!(body.stats.reused_functions, 2);
    let service = files.get_mut("clinic/service.clj").unwrap();
    *service = service.replace(
        "'[::model/patient :-> string?]",
        "'[::model/patient :-> number?]",
    );
    let changed = run(&mut session, &files, Some(EXTERNS));
    assert!(!changed.ok && changed.complete);
    assert_eq!(changed.stats.checked_functions, 2);
    assert_eq!(changed.stats.reused_functions, 1);
    assert!(
        !changed
            .files
            .iter()
            .find(|f| f.path.ends_with("http.clj"))
            .unwrap()
            .ok
    );
    let mut files = clinic();
    fix(&mut files);
    let external = EXTERNS.replace("[string? string?", "[number? string?");
    let changed = run(&mut session, &files, Some(&external));
    assert!(!changed.ok && changed.complete);
    assert!(
        !changed
            .files
            .iter()
            .find(|f| f.path.ends_with("http.clj"))
            .unwrap()
            .ok
    );
}

#[test]
fn removed_sources_or_contracts_do_not_leave_stale_declarations() {
    let mut files = clinic();
    fix(&mut files);
    let mut session = Session::default();
    assert!(run(&mut session, &files, Some(EXTERNS)).ok);
    let external = EXTERNS.replace("[string? string?", "[number? string?");
    let changed = run(&mut session, &files, Some(&external));
    assert!(!changed.ok && changed.complete, "{changed:#?}");
    let missing_contract = run(&mut session, &files, None);
    assert!(
        missing_contract.ok && missing_contract.complete,
        "{missing_contract:#?}"
    );
    files.remove("clinic/store.clj");
    let removed = run(&mut session, &files, Some(EXTERNS));
    assert!(!removed.ok && !removed.complete);
    assert!(
        removed
            .files
            .iter()
            .flat_map(|f| &f.diagnostics)
            .any(|d| d.message.contains("find-patient"))
    );
}

#[test]
fn restoring_a_deleted_file_parses_it_again_and_reuses_active_files() {
    let stable = Source {
        path: "stable.clj",
        source: "(ns stable) (defn value {:t/sig '[:-> int?]} [] 7)",
    };
    let temporary = Source {
        path: "temporary.clj",
        source: "(ns temporary (:require [stable :as s]))
                 (defn value {:t/sig '[:-> int?]} [] (inc (s/value)))",
    };
    let mut session = Session::default();
    let initial = session.check_project(&[stable, temporary], None);
    assert!(initial.ok && initial.complete, "{initial:#?}");

    let removed = session.check_project(&[stable], None);
    assert!(removed.ok && removed.complete, "{removed:#?}");
    assert_eq!(removed.stats.reused_functions, 1);

    let restored = session.check_project(&[stable, temporary], None);
    assert!(restored.ok && restored.complete, "{restored:#?}");
    assert_eq!(restored.stats.parsed_files, 1);
    assert_eq!(restored.stats.reused_parses, 1);
    assert_eq!(restored.stats.checked_functions, 1);
    assert_eq!(restored.stats.reused_functions, 1);
}

#[test]
fn an_extern_file_preserves_the_interface_of_a_source_named_externs() {
    let mut files = BTreeMap::from([
        (
            "caller.clj",
            "(ns caller (:require [externs :as provider]))
             (defn call {:t/sig '[:-> string?]} [] (provider/value))"
                .into(),
        ),
        (
            "externs.clj",
            "(ns externs)
             (defn value {:t/sig '[:-> string?]} [] \"hello\")"
                .into(),
        ),
    ]);
    // The EDN file contributes a distinct contract in the same namespace.
    let externs = Some("{externs/clock [:-> number?]}");
    let mut session = Session::default();
    assert!(run(&mut session, &files, externs).ok);
    assert_eq!(run(&mut session, &files, externs).stats.reused_functions, 2);

    *files.get_mut("externs.clj").unwrap() = "(ns externs)
         (defn value {:t/sig '[:-> number?]} [] 42)"
        .into();
    let changed = run(&mut session, &files, externs);
    assert!(!changed.ok && changed.complete, "{changed:#?}");
    assert_eq!(changed.stats.checked_functions, 2);
    let [caller, provider, external] = changed.files.as_slice() else {
        panic!("{changed:#?}");
    };
    assert!(provider.ok && external.ok);
    assert_eq!(caller.diagnostics[0].expected.as_deref(), Some("String"));
    assert_eq!(caller.diagnostics[0].actual.as_deref(), Some("Number"));
}

#[test]
fn unchanged_externs_follow_edited_removed_and_restored_spec_declarations() {
    let model = "(ns model (:require [clojure.spec.alpha :as s]))
                 (s/def ::value string?)";
    let mut files = BTreeMap::from([
        (
            "caller.clj",
            "(ns caller (:require [vendor :as v]))
             (defn call {:t/sig '[:-> string?]} [] (v/value))"
                .into(),
        ),
        ("model.clj", model.into()),
    ]);
    let externs = Some("{vendor/value [:-> :model/value]}");
    let mut session = Session::default();
    assert!(run(&mut session, &files, externs).ok);
    let warm = run(&mut session, &files, externs);
    assert_eq!(warm.stats.parsed_files, 0);
    assert_eq!(warm.stats.reused_functions, 1);

    files.insert("model.clj", model.replace("string?", "number?"));
    let changed = run(&mut session, &files, externs);
    assert!(!changed.ok && changed.complete, "{changed:#?}");
    assert_eq!(changed.stats.parsed_files, 1);
    assert_eq!(changed.stats.checked_functions, 1);
    assert_eq!(
        changed.files[0].diagnostics[0].actual.as_deref(),
        Some("Number")
    );

    files.remove("model.clj");
    let removed = run(&mut session, &files, externs);
    assert!(!removed.ok && !removed.complete, "{removed:#?}");
    let external = removed.files.last().unwrap();
    assert!(
        external.diagnostics[0]
            .message
            .contains("No declaration for spec :model/value")
    );

    files.insert("model.clj", model.into());
    let restored = run(&mut session, &files, externs);
    assert!(restored.ok && restored.complete, "{restored:#?}");
    assert_eq!(restored.stats.checked_functions, 1);
}

#[test]
fn a_path_changing_from_externs_to_source_is_checked_in_its_new_role() {
    let mut session = Session::default();
    let externs = Source {
        path: "same.clj",
        source: "{}",
    };
    assert!(session.check_project(&[], Some(externs)).ok);
    let source = session.check(externs.path, externs.source);
    assert!(!source.ok && !source.complete, "{source:#?}");
    assert!(
        source.diagnostics[0]
            .message
            .contains("Unsupported top-level form")
    );
    assert!(session.check_project(&[], Some(externs)).ok);
}

#[test]
fn an_extern_edit_only_invalidates_callers_of_its_namespace() {
    let files = BTreeMap::from([
        (
            "caller.clj",
            "(ns caller (:require [vendor.text :as text]))
             (defn format-value {:t/sig '[:-> string?]} [] (text/label 42))"
                .into(),
        ),
        (
            "clock.clj",
            "(ns clock (:require [vendor.clock :refer [now]]))
             (defn read-clock {:t/sig '[:-> number?]} [] (now))"
                .into(),
        ),
    ]);
    let externs = "{vendor.text/label [number? :-> string?]
                    vendor.clock/now [:-> number?]}";
    let mut session = Session::default();
    assert!(run(&mut session, &files, Some(externs)).ok);
    let changed = externs.replace("clock/now [:-> number?]", "clock/now [:-> string?]");
    let report = run(&mut session, &files, Some(&changed));
    assert!(!report.ok && report.complete, "{report:#?}");
    assert_eq!(report.stats.checked_functions, 1);
    assert_eq!(report.stats.reused_functions, 1);
    assert!(report.files[0].ok);
    assert_eq!(
        report.files[1].diagnostics[0].actual.as_deref(),
        Some("String")
    );

    let restored = run(&mut session, &files, Some(externs));
    assert!(restored.ok && restored.complete, "{restored:#?}");
    assert_eq!(restored.stats.checked_functions, 1);
}

#[test]
fn cycle_diagnostics_distinguish_members_from_blocked_namespaces() {
    let sources = [
        Source {
            path: "downstream.clj",
            source: "(ns downstream\n  (:require [other-a :as-alias alias]\n            [bridge]\n            [other-a]))",
        },
        Source {
            path: "bridge.clj",
            source: "(ns bridge (:require [a]))",
        },
        Source {
            path: "a.clj",
            source: "(ns a (:require [b]))",
        },
        Source {
            path: "b.clj",
            source: "(ns b (:require [a] [independent]))",
        },
        Source {
            path: "other-a.clj",
            source: "(ns other-a (:require [other-b]))",
        },
        Source {
            path: "other-b.clj",
            source: "(ns other-b (:require [other-a]))",
        },
        Source {
            path: "independent.clj",
            source: "(ns independent) (defn f {:t/sig '[:-> int?]} [] 1)",
        },
        Source {
            path: "inferred.clj",
            source: "(ns inferred) (defn f [] (other-a/f))",
        },
    ];
    let assert_cycles = |report: &parenox::ProjectReport, members: &[&str], blocked: &[&str]| {
        for file in &report.files {
            let diagnostic = file
                .diagnostics
                .iter()
                .find(|diagnostic| diagnostic.code == "PNX9005");
            if members.contains(&file.path.as_str()) {
                assert!(
                    diagnostic.is_some_and(|diagnostic| diagnostic
                        .message
                        .starts_with("Namespace dependency cycle")),
                    "{file:#?}"
                );
            } else if blocked.contains(&file.path.as_str()) {
                assert!(
                    diagnostic.is_some_and(|diagnostic| diagnostic
                        .message
                        .starts_with("This namespace depends on")),
                    "{file:#?}"
                );
            } else {
                assert!(file.ok && file.complete, "{file:#?}");
            }
        }
    };
    let mut session = Session::default();
    let report = session.check_project(&sources, None);
    assert_eq!(report.stats.checked_functions, 1);
    assert_cycles(
        &report,
        &["a.clj", "b.clj", "other-a.clj", "other-b.clj"],
        &["bridge.clj", "downstream.clj", "inferred.clj"],
    );
    let downstream = report
        .files
        .iter()
        .find(|file| file.path == "downstream.clj")
        .unwrap();
    let finding = downstream
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "PNX9005")
        .unwrap();
    assert_eq!(finding.span.start.line(), 3);
    assert_eq!(finding.notes, ["Dependency bridge could not be checked."]);
    let member = report
        .files
        .iter()
        .find(|file| file.path == "a.clj")
        .unwrap();
    let finding = member
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "PNX9005")
        .unwrap();
    assert_eq!(
        &sources[2].source[finding.span.start.offset..finding.span.end.offset],
        "b"
    );
    assert_eq!(finding.notes, ["Dependency b is in the same cycle."]);
    let inferred = report
        .files
        .iter()
        .find(|file| file.path == "inferred.clj")
        .unwrap();
    let finding = inferred
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "PNX9005")
        .unwrap();
    assert_eq!(finding.span.start.line(), 1);
    assert_eq!(
        finding.notes,
        [
            "Dependency other-a could not be checked.",
            "No explicit load site was recorded for this dependency.",
        ]
    );

    let mut edited = sources;
    edited[3].source = "(ns b (:require [independent]))";
    let report = session.check_project(&edited, None);
    assert_cycles(
        &report,
        &["other-a.clj", "other-b.clj"],
        &["downstream.clj", "inferred.clj"],
    );
    let downstream = report
        .files
        .iter()
        .find(|file| file.path == "downstream.clj")
        .unwrap();
    let finding = downstream
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "PNX9005")
        .unwrap();
    assert_eq!(finding.span.start.line(), 4);
    assert_eq!(finding.notes, ["Dependency other-a could not be checked."]);
    let inferred = report
        .files
        .iter()
        .find(|file| file.path == "inferred.clj")
        .unwrap();
    let finding = inferred
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "PNX9005")
        .unwrap();
    assert_eq!(
        &sources[7].source[finding.span.start.offset..finding.span.end.offset],
        "inferred"
    );
    assert_eq!(
        finding.notes,
        [
            "Dependency other-a could not be checked.",
            "No explicit load site was recorded for this dependency.",
        ]
    );
}

#[test]
fn namespace_graph_rejects_cycles_duplicates_and_private_imports() {
    let cycle = [
        Source {
            path: "a.clj",
            source: "(ns a (:require [b :as b]))",
        },
        Source {
            path: "b.clj",
            source: "(ns b (:require [a :as a]))",
        },
    ];
    let result = Session::default().check_project(&cycle, None);
    assert!(!result.complete);
    assert!(
        result
            .files
            .iter()
            .all(|f| f.diagnostics.iter().any(|d| d.code == "PNX9005"))
    );
    let duplicate = [
        Source {
            path: "a.clj",
            source: "(ns same)",
        },
        Source {
            path: "b.clj",
            source: "(ns same)",
        },
    ];
    assert!(!Session::default().check_project(&duplicate, None).ok);
    let private = [
        Source {
            path: "a.clj",
            source: "(ns a) (defn- hidden {:t/sig '[:-> number?]} [] 1)",
        },
        Source {
            path: "b.clj",
            source: "(ns b (:require [a :as a])) (defn f {:t/sig '[:-> number?]} [] (a/hidden))",
        },
    ];
    assert!(!Session::default().check_project(&private, None).ok);
    let referred = [
        Source {
            path: "a.clj",
            source: "(ns a) (defn f {:t/sig '[:-> number?]} [] 1)",
        },
        Source {
            path: "b.clj",
            source: "(ns b (:require [a :refer [f]])) (defn g {:t/sig '[:-> number?]} [] (f))",
        },
    ];
    assert!(Session::default().check_project(&referred, None).ok);
}

#[test]
fn bare_requires_and_referred_renames_follow_the_provider_signature() {
    let provider = include_str!("../examples/libspecs/provider.clj");
    let mut files = BTreeMap::from([
        (
            "app.clj",
            include_str!("../examples/libspecs/app.clj").into(),
        ),
        ("provider.clj", provider.into()),
    ]);
    let mut session = Session::default();
    let initial = run(&mut session, &files, None);
    assert!(initial.ok && initial.complete, "{initial:#?}");
    assert_eq!(run(&mut session, &files, None).stats.reused_functions, 4);

    files.insert(
        "provider.clj",
        provider.replace(
            "[number? :-> number?]} [count]\n  (+ count 2)",
            "[number? :-> string?]} [count]\n  (str count)",
        ),
    );
    let changed = run(&mut session, &files, None);
    assert!(!changed.ok && changed.complete, "{changed:#?}");
    let diagnostic = &changed.files[0].diagnostics[0];
    assert_eq!(diagnostic.actual.as_deref(), Some("String"));
    assert_eq!(diagnostic.expected.as_deref(), Some("Number"));
    assert!(changed.files[1].ok);
}

#[test]
fn referring_renames_only_selected_names_and_preserves_their_binding() {
    let namespaces = "(ns caller (:require [vendor :refer [label skip] :exclude (skip)
                     :rename {label render skip render-skip nonexport unused}]))";
    let externs = Some("{vendor/label [string? :-> string?] vendor/skip [:-> string?]}");
    for body in ["(render \"Ada\")", "(let [render \"local\"] render)"] {
        let files = BTreeMap::from([(
            "caller.clj",
            format!("{namespaces} (defn f {{:t/sig '[:-> string?]}} [] {body})"),
        )]);
        let report = run(&mut Session::default(), &files, externs);
        assert!(report.ok && report.complete, "{report:#?}");
    }
    for name in ["label", "skip", "render-skip", "unused"] {
        let files = BTreeMap::from([(
            "caller.clj",
            format!("{namespaces} (defn f {{:t/sig '[:-> string?]}} [] ({name}))"),
        )]);
        let report = run(&mut Session::default(), &files, externs);
        assert_eq!(
            report.files[0].diagnostics[0].code, "PNX2304",
            "{report:#?}"
        );
    }
    let files = BTreeMap::from([(
        "caller.clj",
        format!("{namespaces} (defn render {{:t/sig '[:-> string?]}} [] \"conflict\")"),
    )]);
    let report = run(&mut Session::default(), &files, externs);
    assert_eq!(
        report.files[0].diagnostics[0].code, "PNX2790",
        "{report:#?}"
    );
    assert!(
        report.files[0].diagnostics[0]
            .message
            .contains("render already refers to vendor/label")
    );
}

#[test]
fn qualified_slash_names_follow_source_and_extern_interface_edits() {
    let app = Source {
        path: "app.clj",
        source: "(ns app) (defn run {:t/sig '[:-> number?]} [] (rates// 4))",
    };
    let provider = Source {
        path: "rates.clj",
        source: "(ns rates (:refer-clojure :exclude [/]))
                 (defn / {:t/sig '[number? :-> number?]} [n] (inc n))",
    };
    let mut session = Session::default();
    assert!(session.check_project(&[app, provider], None).ok);
    let edited = provider
        .source
        .replace(":-> number?", ":-> string?")
        .replace("(inc n)", "(str n)");
    let changed = session.check_project(
        &[
            app,
            Source {
                source: &edited,
                ..provider
            },
        ],
        None,
    );
    assert!(!changed.ok && changed.complete, "{changed:#?}");
    assert_eq!(changed.stats.checked_functions, 2);
    assert_eq!(
        changed.files[0].diagnostics[0].actual.as_deref(),
        Some("String")
    );

    let externs = Source {
        path: "externs.edn",
        source: "{rates// [number? :-> number?]}",
    };
    assert!(session.check_project(&[app], Some(externs)).ok);
    let changed = session.check_project(
        &[app],
        Some(Source {
            source: "{rates// [number? :-> string?]}",
            ..externs
        }),
    );
    assert!(!changed.ok && changed.complete, "{changed:#?}");
    assert_eq!(changed.stats.checked_functions, 1);
    assert_eq!(
        changed.files[0].diagnostics[0].actual.as_deref(),
        Some("String")
    );
}

#[test]
fn equivalent_rebuilt_interfaces_reuse_the_callers_check() {
    let app = Source {
        path: "app.clj",
        source: "(ns app (:require [rates :as rates] [fees :as fees]))
                 (defn total {:t/sig '[:-> number?]} [] (+ (rates/base) (fees/current)))",
    };
    let provider = Source {
        path: "rates.clj",
        source: "(ns rates) (defn base {:t/sig '[:-> number?]} [] 5)",
    };
    let externs = Source {
        path: "externs.edn",
        source: "{fees/current [:-> number?] fees/other [:-> string?]}",
    };
    let mut session = Session::default();
    let first = session.check_project(&[app, provider], Some(externs));
    assert!(first.ok && first.complete, "{first:#?}");
    let reordered = Source {
        source: "{fees/other [:-> string?]\n fees/current [:-> number?]}",
        ..externs
    };
    let edited = Source {
        source: "(ns rates) (defn base {:t/sig '[:-> number?]} [] 6)",
        ..provider
    };
    let same_interface = session.check_project(&[app, edited], Some(reordered));
    assert!(
        same_interface.ok && same_interface.complete,
        "{same_interface:#?}"
    );
    assert_eq!(same_interface.stats.parsed_files, 2);
    assert_eq!(same_interface.stats.checked_functions, 1);
    assert_eq!(same_interface.stats.reused_functions, 1);
    let changed = Source {
        source: "{fees/current [:-> string?]}",
        ..externs
    };
    let new_interface = session.check_project(&[app, edited], Some(changed));
    assert!(
        !new_interface.ok && new_interface.complete,
        "{new_interface:#?}"
    );
    assert_eq!(new_interface.stats.checked_functions, 1);
    assert_eq!(
        new_interface.files[0].diagnostics[0].actual.as_deref(),
        Some("String")
    );
}

#[test]
fn source_contracts_win_and_private_vars_do_not_resolve_through_externs() {
    let caller = r#"(ns caller (:require [library :as lib]))
        (defn convert {:t/sig '[:-> string?]} [] (lib/label))
        (defn hidden {:t/sig '[:-> string?]} [] (lib/hidden))
        (defn secret {:t/sig '[:-> string?]} [] (lib/secret))
        (defn external {:t/sig '[:-> string?]} [] (lib/external))"#;
    let library = r#"(ns library)
        (defn label {:t/sig '[:-> number?]} [] 120)
        (defn- hidden {:t/sig '[:-> string?]} [] "internal")
        (def ^:private secret "42")"#;
    let externs = Some(
        "{library/label [:-> string?] library/hidden [:-> string?]
          library/secret [:-> string?] library/external [:-> string?]}",
    );
    let mut files = BTreeMap::from([
        ("caller.clj", caller.to_owned()),
        ("library.clj", library.to_owned()),
    ]);
    let mut session = Session::default();
    let source_wins = run(&mut session, &files, externs);
    assert!(source_wins.complete, "{source_wins:#?}");
    let [result, function, literal] = source_wins.files[0].diagnostics.as_slice() else {
        panic!("{source_wins:#?}")
    };
    assert_eq!(result.code, "PNX2322");
    assert_eq!(result.actual.as_deref(), Some("Number"));
    assert_eq!(function.code, "PNX2304");
    assert_eq!(literal.code, "PNX2304");
    assert!(function.message.contains("lib/hidden"));
    assert!(literal.message.contains("lib/secret"));

    let warm = run(&mut session, &files, externs);
    assert_eq!(warm.files[0].stats.reused_functions, 4);
    assert!(files.remove("library.clj").is_some());
    let fallback = run(&mut session, &files, externs);
    assert!(fallback.ok && fallback.complete, "{fallback:#?}");

    files.insert("library.clj", library.to_owned());
    let restored = run(&mut session, &files, externs);
    assert_eq!(restored.files[0].stats.checked_functions, 4);
    assert_eq!(restored.files[0].diagnostics.len(), 3);
}
#[test]
fn ns_unmap_checks_namespace_and_symbol_operands_and_preserves_nil_result() {
    let source = r#"(ns mapping)
(ns-unmap 'mapping 'unused)
(ns-unmap 'mapping 'other/unused)
(ns-unmap false 'unused)
(ns-unmap 'mapping nil)
(ns-unmap 'mapping)
(defn opaque {:t/sig '[t/any :-> nil?]} [name] (ns-unmap 'mapping name))
(defn shadowed {:t/sig '[:-> #{:local}]} []
  (let [ns-unmap (fn [_] :local)] (ns-unmap false)))"#;
    let report = Session::default().check("mapping.clj", source);
    let sites = report
        .diagnostics
        .iter()
        .map(|finding| {
            let span = finding.span;
            (
                finding.code.as_str(),
                &source[span.start.offset..span.end.offset],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        sites,
        [
            ("PNX9001", "ns-unmap"),
            ("PNX2322", "'other/unused"),
            ("PNX2322", "false"),
            ("PNX2322", "nil"),
            ("PNX2554", "(ns-unmap 'mapping)"),
            ("PNX9001", "name"),
        ],
        "{report:#?}"
    );
    assert!(report.diagnostics[0].message.contains("Namespace mapping"));
    assert!(report.diagnostics[5].message.contains("Cannot verify"));
}

#[test]
fn prefer_method_checks_multimethod_targets_and_leaves_dispatch_preferences_opaque() {
    let source = r#"(ns picker (:require [clojure.pprint :as pprint]))
(defmulti render identity)
(prefer-method render :specific :general)
(prefer-method print-method clojure.lang.IRecord clojure.lang.IDeref)
(prefer-method pprint/simple-dispatch clojure.lang.IPersistentMap clojure.lang.IDeref)
(prefer-method false :specific :general)
(prefer-method render :only-one)
(defn unknown-target {:t/sig '[any? :-> t/any]} [handler]
  (prefer-method handler :specific :general))
(defn shadowed {:t/sig '[:-> #{:local}]} []
  (let [prefer-method (fn [_] :local)] (prefer-method false)))"#;
    let report = Session::default().check("picker.clj", source);
    let errors = report
        .diagnostics
        .iter()
        .filter(|finding| finding.severity == "error")
        .map(|finding| {
            let span = finding.span;
            (
                finding.code.as_str(),
                span.start.line(),
                &source[span.start.offset..span.end.offset],
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        errors,
        [
            ("PNX2322", 6, "false"),
            ("PNX2554", 7, "(prefer-method render :only-one)"),
        ],
        "{report:#?}"
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|finding| finding.code == "PNX9001"
                && finding
                    .contract
                    .as_ref()
                    .is_some_and(|origin| origin.name == "clojure.core/prefer-method"))
            .count(),
        4,
        "{report:#?}"
    );
}

#[test]
fn qualified_source_spec_predicates_track_loaded_public_unary_definitions() {
    let consumer = Source {
        path: "item.clj",
        source: "(ns demo.item (:require [clojure.spec.alpha :as s] [demo.predicates :as p]))
                 (s/def ::item p/accepted?)",
    };
    let provider = Source {
        path: "predicates.clj",
        source: "(ns demo.predicates) (defn accepted? [value] (some? value))",
    };
    let mut session = Session::default();
    let report = session.check_project(&[consumer, provider], None);
    let [gap] = report.files[0].diagnostics.as_slice() else {
        panic!("{report:#?}");
    };
    assert_eq!(gap.code, "PNX9001");
    assert_eq!(gap.severity, "warning");
    assert!(
        gap.message
            .contains("Source predicate p/accepted? is unchecked")
    );
    assert_eq!(
        &consumer.source[gap.span.start.offset..gap.span.end.offset],
        "p/accepted?"
    );
    assert!(!report.files[0].complete);

    let wrong_arity = Source {
        source: "(ns demo.predicates) (defn accepted? [left right] (= left right))",
        ..provider
    };
    for (invalid, expected_code) in [
        (wrong_arity.source, "PNX2554"),
        ("(ns demo.predicates) (defn accepted? [a b c] a)", "PNX2554"),
        (
            "(ns demo.predicates) (defn- accepted? [value] (some? value))",
            "PNX9001",
        ),
        (
            "(ns demo.predicates) (defmacro accepted? [value] value)",
            "PNX9001",
        ),
        (
            "(ns demo.predicates) (defn accepted? [a b] a) (def value (read-line))",
            "PNX9001",
        ),
    ] {
        let edited = Source {
            source: invalid,
            ..provider
        };
        let warm = session.check_project(&[consumer, edited], None);
        let cold = Session::default().check_project(&[consumer, edited], None);
        assert_eq!(
            serde_json::to_value(&warm.files[0].diagnostics).unwrap(),
            serde_json::to_value(&cold.files[0].diagnostics).unwrap()
        );
        assert_eq!(warm.files[0].diagnostics[0].severity, "error");
        assert_eq!(warm.files[0].diagnostics[0].code, expected_code);
        assert_eq!(warm.files[0].diagnostics[0].span, gap.span);
    }

    let writer = Source {
        path: "writer.clj",
        source: "(ns demo.writer (:require [demo.predicates :as p]))
                 (alter-var-root #'p/accepted? (constantly some?))",
    };
    let report = session.check_project(&[consumer, wrong_arity, writer], None);
    assert_eq!(report.files[0].diagnostics[0].code, "PNX9001");

    let unloaded = consumer.source.replace(":as p", ":as-alias p");
    let unloaded = Source {
        source: &unloaded,
        ..consumer
    };
    let report = session.check_project(&[unloaded, provider], None);
    assert_eq!(report.files[0].diagnostics[0].severity, "error");
    let report = session.check_project(&[consumer, provider], None);
    assert_eq!(report.files[0].diagnostics[0].severity, "warning");
}

#[test]
fn shared_project_text_outlives_the_callers_source_handles() {
    let app = Arc::<str>::from(
        "(ns app (:require [library :as lib]))
         (defn run {:t/sig '[:-> string?]} [] (lib/text 42))",
    );
    let library = Arc::<str>::from(
        "(ns library)
         (defn text {:t/sig '[string? :-> string?]} [value] value)",
    );
    let mut session = Session::default();
    let report = session.check_shared_project_with_externs(
        &[
            SharedSource {
                path: "app.clj",
                source: &app,
            },
            SharedSource {
                path: "library.clj",
                source: &library,
            },
        ],
        &[],
    );
    let origin = report.files[0]
        .diagnostics
        .iter()
        .find(|finding| finding.code == "PNX2322")
        .and_then(|finding| finding.contract.as_ref())
        .expect("the argument mismatch refers to its source contract");
    let (cached, _) = session.source_contract_declaration(origin).unwrap();
    assert!(std::ptr::eq(cached.source, library.as_ref()));
    drop(app);
    drop(library);
    let (cached, span) = session.source_contract_declaration(origin).unwrap();
    assert_eq!(cached.path, "library.clj");
    assert!(cached.source[span.start.offset..span.end.offset].contains("string?"));
}
