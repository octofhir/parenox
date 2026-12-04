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

const COMMENT_ENGINE: Source<'_> = Source {
    path: "graph/engine.clj",
    source: "(ns graph.engine (:require [graph.endpoints :as-alias endpoints]))
(defn classify [input]
  (do (clojure.core/comment (endpoints/result))
      :match))",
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

#[test]
fn nested_qualified_comment_does_not_close_a_project_cycle() {
    for source in [
        COMMENT_ENGINE.source.to_owned(),
        COMMENT_ENGINE.source.replace(
            "(do (clojure.core/comment (endpoints/result))\n      :match)",
            "(clojure.core/comment (endpoints/result))",
        ),
    ] {
        let report = Session::default()
            .with_unannotated_bodies(true)
            .check_project(
                &[
                    Source {
                        source: &source,
                        ..COMMENT_ENGINE
                    },
                    ENDPOINTS,
                ],
                None,
            );
        assert_eq!(report.stats.checked_functions, 2, "{report:#?}");
        for file in &report.files {
            assert_eq!(file.stats.checked_functions, 1, "{file:#?}");
            assert!(!file.complete, "{file:#?}");
            assert!(
                file.diagnostics
                    .iter()
                    .all(|finding| finding.code != "PNX9005"),
                "{file:#?}"
            );
        }
    }

    let typed = "(ns typed)
(defn f {:t/sig '[:-> string?]} []
  (do (clojure.core/comment :ignored) \"ready\"))";
    let report = Session::default().check("typed.clj", typed);
    assert!(report.diagnostics.iter().any(|finding| {
        finding.code == "PNX9001"
            && finding.message == "Macro clojure.core/comment has no checked scope"
    }));
}

#[test]
fn comment_scope_keeps_runtime_edges_and_unproved_macro_operands() {
    let source = COMMENT_ENGINE.source;
    let runtime_require = source.replace(":as-alias", ":as");
    let live_expression = source.replace(":match", "(endpoints/result)");
    let earlier_macro = source.replace("(do (clojure.core", "(do (opaque) (clojure.core");
    let opaque = source.replace("(do (clojure.core", "(opaque (clojure.core");
    let alias = source.replace(
        ":as-alias endpoints]",
        ":as-alias endpoints] [other.core :as-alias clojure.core]",
    );
    let reader = source.replace("(endpoints/result)", "(endpoints/result) #custom/read nil");
    let local = source
        .replace("[input]", "[comment input]")
        .replace("clojure.core/comment", "comment");
    for source in [
        runtime_require,
        live_expression,
        earlier_macro,
        opaque,
        alias,
        reader,
        local,
    ] {
        let report = Session::default().check_project(
            &[
                Source {
                    source: &source,
                    ..COMMENT_ENGINE
                },
                ENDPOINTS,
            ],
            None,
        );
        assert_cycle(&report);
    }

    let writer = Source {
        path: "graph/writer.clj",
        source: "(ns graph.writer) (alter-var-root #'clojure.core/comment identity)",
    };
    let report = Session::default().check_project(&[COMMENT_ENGINE, ENDPOINTS, writer], None);
    assert_cycle(&report);
}

#[test]
fn top_level_comment_references_do_not_block_other_namespaces() {
    let commented = Source {
        path: "graph/engine.clj",
        source: "(ns graph.engine (:require [external.macros :as macros]))
(macros/declaration Example)
(defn classify [input] input)
(comment
  (require '[graph.endpoints])
  (graph.endpoints/result))",
    };
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check_project(&[commented, ENDPOINTS], None);
    assert_eq!(report.stats.checked_functions, 2, "{report:#?}");
    assert!(
        report.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX9001"),
        "{report:#?}"
    );
    assert!(
        report
            .files
            .iter()
            .flat_map(|file| &file.diagnostics)
            .all(|finding| finding.code != "PNX9005"),
        "{report:#?}"
    );

    let runtime_require = commented.source.replace(
        "[external.macros :as macros]",
        "[external.macros :as macros] [graph.endpoints]",
    );
    let shadowed = commented
        .source
        .replace("(comment", "(def comment identity)\n(comment");
    let live = commented
        .source
        .replace("[input] input)", "[input] (graph.endpoints/result))");
    for source in [runtime_require, shadowed, live] {
        assert_cycle(&Session::default().check_project(
            &[
                Source {
                    source: &source,
                    ..commented
                },
                ENDPOINTS,
            ],
            None,
        ));
    }

    let writer = Source {
        path: "graph/writer.clj",
        source: "(ns graph.writer) (alter-var-root #'clojure.core/comment identity)",
    };
    assert_cycle(&Session::default().check_project(&[commented, ENDPOINTS, writer], None));
}

#[test]
fn metadata_wrapped_root_writes_preserve_case_and_comment_edges() {
    for (engine, name) in [(ENGINE, "case"), (COMMENT_ENGINE, "comment")] {
        let writer = format!(
            "(ns graph.writer)
^{{:tag Object}} (do ^{{:tag Object}} (alter-var-root #'clojure.core/{name} identity))"
        );
        let source = Source {
            path: "graph/writer.clj",
            source: &writer,
        };
        let report = Session::default().check_project(&[engine, ENDPOINTS, source], None);
        assert_cycle(&report);

        // Quoted writes remain data even when the quote has metadata.
        let quoted = format!(
            "(ns graph.writer)
^{{:tag Object}} '(alter-var-root #'clojure.core/{name} identity)"
        );
        let report = Session::default().check_project(
            &[
                engine,
                ENDPOINTS,
                Source {
                    source: &quoted,
                    ..source
                },
            ],
            None,
        );
        assert!(
            report.files[..2].iter().all(|file| {
                file.diagnostics
                    .iter()
                    .all(|finding| finding.code != "PNX9005")
            }),
            "{report:#?}"
        );
    }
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
