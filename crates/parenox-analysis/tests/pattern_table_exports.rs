use parenox_analysis::{ProjectReport, Session, Source};

const CLIENT: Source<'static> = Source {
    path: "client.clj",
    source: r#"(ns client (:require [sample.provider :as pattern]))
(defn call [text]
  (if text (pattern/percent-decoe text) ""))"#,
};

const PROVIDER: Source<'static> = Source {
    path: "provider.clj",
    source: r#"(ns sample.provider)
(def character-classes
  (let [alpha "a-z"
        letters (str alpha "A-Z")]
    {:alpha (re-pattern (str "[^" letters "]"))}))
(defn percent-decode [text] (when text (clojure.string/replace text "%" "")))"#,
};

fn missing_calls(report: &ProjectReport) -> Vec<&str> {
    report.files[0]
        .diagnostics
        .iter()
        .filter(|finding| finding.code == "PNX2304")
        .map(|finding| &CLIENT.source[finding.span.start.offset..finding.span.end.offset])
        .collect()
}

#[test]
fn a_literal_pattern_table_leaves_the_provider_export_inventory_known() {
    for full in [false, true] {
        let report = Session::default()
            .with_unannotated_bodies(full)
            .check_project(&[CLIENT, PROVIDER], None);
        assert_eq!(
            missing_calls(&report),
            ["pattern/percent-decoe"],
            "{report:#?}"
        );
        assert!(
            report.files[1].diagnostics.iter().any(|finding| {
                finding.code == "PNX9001"
                    && finding
                        .message
                        .contains("def analysis currently requires a literal initializer")
            }),
            "{report:#?}"
        );
    }
}

#[test]
fn unproved_values_shadowed_primitives_and_wildcard_imports_keep_exports_uncertain() {
    for source in [
        PROVIDER
            .source
            .replace("(str alpha", "(external/make-string alpha"),
        PROVIDER.source.replace("[alpha", "[str \"shadowed\" alpha"),
        PROVIDER
            .source
            .replace("(def character", "(defn re-pattern [s] s)\n(def character"),
        PROVIDER.source.replace(
            "(ns sample.provider)",
            "(ns sample.provider (:require [unknown.lib :refer :all]))",
        ),
    ] {
        let report = Session::default()
            .with_unannotated_bodies(true)
            .check_project(
                &[
                    CLIENT,
                    Source {
                        source: &source,
                        ..PROVIDER
                    },
                ],
                None,
            );
        assert!(missing_calls(&report).is_empty(), "{source}\n{report:#?}");
    }
}

#[test]
fn a_cached_provider_withholds_the_proof_when_a_core_helper_is_rebound() {
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/destructure (constantly identity))",
    };
    let mut session = Session::default().with_unannotated_bodies(true);
    for sources in [
        &[CLIENT, PROVIDER][..],
        &[CLIENT, PROVIDER, writer],
        &[CLIENT, PROVIDER],
    ] {
        let report = session.check_project(sources, None);
        let expected = if sources.len() == 2 {
            &["pattern/percent-decoe"][..]
        } else {
            &[]
        };
        assert_eq!(missing_calls(&report), expected, "{report:#?}");
    }
}
