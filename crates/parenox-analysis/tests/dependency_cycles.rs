use parenox_analysis::{Session, Source};

const ENGINE: Source<'_> = Source {
    path: "graph/engine.clj",
    source: "(ns graph.engine (:require [graph.endpoints :as-alias endpoints]))
(defn classify [input]
  (clojure.core/case input (endpoints/result endpoints/other) :match :other))",
};

const ENDPOINTS: Source<'_> = Source {
    path: "graph/endpoints.clj",
    source: "(ns graph.endpoints (:require [graph.engine :as engine]))
(defn result [] (engine/classify 'endpoints/result))",
};

#[test]
fn qualified_case_dispatch_data_does_not_close_a_project_cycle() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check_project(&[ENGINE, ENDPOINTS], None);
    assert_eq!(report.stats.checked_functions, 2, "{report:#?}");
    for file in &report.files {
        assert_eq!(file.stats.checked_functions, 1, "{file:#?}");
        assert!(
            file.diagnostics
                .iter()
                .all(|finding| finding.code == "PNX9002"),
            "{file:#?}"
        );
    }
}

#[test]
fn case_scope_keeps_runtime_and_live_expression_edges() {
    let runtime_require = ENGINE.source.replace(":as-alias", ":as");
    let input = ENGINE.source.replace("case input", "case endpoints/input");
    let result = ENGINE
        .source
        .replace(":match :other", "(endpoints/result) :other");
    let fallback = ENGINE
        .source
        .replace(":match :other", ":match endpoints/result");
    let opaque = ENGINE
        .source
        .replace("  (clojure.core/case", "  (opaque (clojure.core/case")
        + ")";
    let local = ENGINE
        .source
        .replace("[input]", "[case input]")
        .replace("clojure.core/case", "case");
    for source in [runtime_require, input, result, fallback, opaque, local] {
        let report = Session::default().check_project(
            &[
                Source {
                    source: &source,
                    ..ENGINE
                },
                ENDPOINTS,
            ],
            None,
        );
        assert_cycle(&report);
    }
}

#[test]
fn case_dependencies_are_not_filtered_after_a_modeled_root_write() {
    let writer = Source {
        path: "graph/writer.clj",
        source: "(ns graph.writer) (alter-var-root #'clojure.core/case identity)",
    };
    let report = Session::default().check_project(&[ENGINE, ENDPOINTS, writer], None);
    assert_cycle(&report);

    let core = Source {
        path: "clojure/core.clj",
        source: "(ns clojure.core)",
    };
    let report = Session::default().check_project(&[ENGINE, ENDPOINTS, core], None);
    assert_cycle(&report);
}

fn assert_cycle(report: &parenox_analysis::ProjectReport) {
    for file in &report.files[..2] {
        assert_eq!(file.stats.checked_functions, 0, "{file:#?}");
        assert!(
            file.diagnostics.iter().any(|finding| {
                finding.code == "PNX9005"
                    && finding.message.starts_with("Namespace dependency cycle")
            }),
            "{report:#?}"
        );
    }
}
