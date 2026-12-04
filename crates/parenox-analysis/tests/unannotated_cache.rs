use std::collections::BTreeSet;
use std::fmt::Write as _;

use parenox_analysis::{ProjectReport, Session, Source};

const PROVIDER: Source<'static> = Source {
    path: "provider.clj",
    source: "(ns provider) (def setting 7)",
};
const CONSUMER: Source<'static> = Source {
    path: "consumer.clj",
    source: "(ns consumer (:require [provider :as p]))\n(defn read-setting [] (inc p/setting))",
};
const SIDE: Source<'static> = Source {
    path: "side.clj",
    source: "(ns side) (defn pinned [] (inc nil))",
};

fn session() -> Session {
    Session::default().with_unannotated_bodies(true)
}

fn findings(report: &ProjectReport) -> serde_json::Value {
    serde_json::to_value(
        report
            .files
            .iter()
            .map(|file| &file.diagnostics)
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn has_error(report: &ProjectReport, path: &str) -> bool {
    report
        .files
        .iter()
        .find(|file| file.path == path)
        .is_some_and(|file| {
            file.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == "error")
        })
}

#[test]
fn parallel_body_checks_track_var_reads_for_each_function() {
    const CONSUMERS: usize = 32;
    const STABLE_BODIES: usize = 48;
    let names: Vec<_> = (0..CONSUMERS)
        .map(|index| format!("consumer_{index}.clj"))
        .collect();
    let consumers: Vec<_> = (0..CONSUMERS)
        .map(|index| {
            let mut source = format!(
                "(ns consumer-{index} (:require [provider :as p]))\n\
                 (defn read-setting [] (inc p/setting))\n"
            );
            for function in 0..STABLE_BODIES {
                writeln!(source, "(defn stable-{function} [] (inc p/stable))").unwrap();
            }
            source
        })
        .collect();
    let mut sources = vec![Source {
        source: "(ns provider) (def setting 7) (def stable 11)",
        ..PROVIDER
    }];
    sources.extend(
        names
            .iter()
            .zip(&consumers)
            .map(|(path, source)| Source { path, source }),
    );

    let mut incremental = session();
    let first = incremental.check_project(&sources, None);
    assert_eq!(
        first.stats.checked_functions,
        (STABLE_BODIES + 1) * CONSUMERS
    );
    let reused = incremental.check_project(&sources, None);
    assert_eq!(reused.stats.checked_functions, 0);
    assert_eq!(findings(&first), findings(&reused));

    sources[0].source = r#"(ns provider) (def setting "wrong") (def stable 11)"#;
    let changed = incremental.check_project(&sources, None);
    assert_eq!(changed.stats.checked_functions, CONSUMERS);
    assert_eq!(changed.stats.reused_functions, STABLE_BODIES * CONSUMERS);
    let errors: Vec<_> = changed
        .files
        .iter()
        .flat_map(|file| &file.diagnostics)
        .filter(|finding| finding.severity == "error")
        .collect();
    assert_eq!(errors.len(), CONSUMERS);
    assert!(errors.iter().all(|finding| finding.code == "PNX2322"));
    assert_eq!(
        findings(&changed),
        findings(&session().check_project(&sources, None))
    );
}

#[test]
fn unchanged_bodies_reuse_findings_and_edited_file_is_rechecked() {
    let input = [PROVIDER, CONSUMER, SIDE];
    let mut incremental = session();
    let cold = incremental.check_project(&input, None);
    assert_eq!(cold.stats.checked_functions, 2);
    assert!(!has_error(&cold, CONSUMER.path));
    assert!(has_error(&cold, SIDE.path));

    let warm = incremental.check_project(&input, None);
    assert_eq!(warm.stats.checked_functions, 0);
    assert_eq!(warm.stats.reused_functions, 2);
    assert_eq!(findings(&cold), findings(&warm));

    let moved = Source {
        source: "(ns side)\n\n(defn pinned [] (inc nil))",
        ..SIDE
    };
    let changed = [PROVIDER, CONSUMER, moved];
    let edit = incremental.check_project(&changed, None);
    assert_eq!(edit.stats.checked_functions, 1);
    assert_eq!(edit.stats.reused_functions, 1);
    assert_ne!(findings(&edit), findings(&cold));
    assert_eq!(
        findings(&edit),
        findings(&session().check_project(&changed, None))
    );
}

#[test]
fn a_body_edit_reuses_shifted_clean_results_and_refreshes_moved_findings() {
    let source = r#"(ns consumer)
        (defn edited [] (Math/abs (aget (int-array [-5]) 0)))
        (defn retained [] (Math/abs (aget (int-array [7]) 0)))
        (defn marked [] (inc "bad"))"#;
    let input = Source {
        path: "consumer.clj",
        source,
    };
    let mut incremental = session();
    let before = incremental.check_project(&[input], None);
    assert_eq!(before.stats.checked_functions, 3);
    let changed = source.replace("[-5]", "[-12345]");
    let input = Source {
        source: &changed,
        ..input
    };
    let edited = incremental.check_project(&[input], None);
    assert_eq!(edited.stats.checked_functions, 2);
    assert_eq!(edited.stats.reused_functions, 1);
    assert!(has_error(&edited, input.path));
    assert_ne!(findings(&before), findings(&edited));
    assert_eq!(
        findings(&edited),
        findings(&session().check_project(&[input], None))
    );
}

#[test]
fn editing_a_local_helper_rechecks_its_transitive_unannotated_callers() {
    let source = r#"(ns consumer)
        (defn- helper [x] (identity x))
        (defn- indirect [x] (helper x))
        (defn caller [] (indirect "bad"))
        (defn unaffected [] (Math/abs (aget (int-array [7]) 0)))"#;
    let input = Source {
        path: "consumer.clj",
        source,
    };
    let mut incremental = session();
    let before = incremental.check_project(&[input], None);
    assert!(!has_error(&before, input.path), "{before:#?}");
    let changed = source.replace("(identity x)", "(inc x)");
    let input = Source {
        source: &changed,
        ..input
    };
    let edited = incremental.check_project(&[input], None);
    assert_eq!(edited.stats.checked_functions, 3);
    assert_eq!(edited.stats.reused_functions, 1);
    assert!(has_error(&edited, input.path), "{edited:#?}");
    assert_eq!(
        findings(&edited),
        findings(&session().check_project(&[input], None))
    );
}

#[test]
fn changing_an_alias_rechecks_bodies_with_identical_source_text() {
    let left = Source {
        path: "left.clj",
        source: "(ns left) (def setting 7)",
    };
    let right = Source {
        path: "right.clj",
        source: r#"(ns right) (def setting "bad")"#,
    };
    let consumer = Source {
        path: CONSUMER.path,
        source: "(ns consumer (:require [left :as p])) (defn read-setting [] (inc p/setting))",
    };
    let mut incremental = session();
    let before = incremental.check_project(&[left, right, consumer], None);
    assert!(!has_error(&before, consumer.path), "{before:#?}");
    let changed = Source {
        source: "(ns consumer (:require [right :as p])) (defn read-setting [] (inc p/setting))",
        ..consumer
    };
    let inputs = [left, right, changed];
    let after = incremental.check_project(&inputs, None);
    assert_eq!(after.stats.checked_functions, 1);
    assert!(has_error(&after, changed.path), "{after:#?}");
    assert_eq!(
        findings(&after),
        findings(&session().check_project(&inputs, None))
    );
}

#[test]
fn a_changed_provider_invalidates_even_a_consumer_not_checked_in_that_snapshot() {
    let mut incremental = session();
    let cold = incremental.check_project(&[PROVIDER, CONSUMER, SIDE], None);
    assert!(!has_error(&cold, CONSUMER.path));

    let changed = [
        Source {
            source: r#"(ns provider) (def setting "wrong")"#,
            ..PROVIDER
        },
        CONSUMER,
        SIDE,
    ];
    incremental.check_project_documents(&changed, &[], &BTreeSet::from([PROVIDER.path]));
    let after = incremental.check_project(&changed, None);
    assert_eq!(after.stats.checked_functions, 1);
    assert_eq!(after.stats.reused_functions, 1);
    assert!(has_error(&after, CONSUMER.path));
    assert_eq!(
        findings(&after),
        findings(&session().check_project(&changed, None))
    );
}

#[test]
fn changing_one_export_reuses_bodies_that_read_another_export() {
    let provider = Source {
        source: "(ns provider) (def stable 11) (def setting 7)",
        ..PROVIDER
    };
    let other = Source {
        path: "other.clj",
        source: "(ns other (:require [provider :as p]))
                 (defn read-stable [] (inc p/stable))",
    };
    let mut incremental = session();
    let initial = incremental.check_project(&[provider, CONSUMER, other], None);
    assert!(!has_error(&initial, CONSUMER.path));
    assert!(!has_error(&initial, other.path));

    let edited = Source {
        source: r#"(ns provider) (def stable 11) (def setting "wrong")"#,
        ..provider
    };
    let changed = [edited, CONSUMER, other];
    let report = incremental.check_project(&changed, None);
    assert!(has_error(&report, CONSUMER.path));
    assert!(!has_error(&report, other.path));
    assert_eq!(report.stats.checked_functions, 1);
    assert_eq!(report.stats.reused_functions, 1);
    assert_eq!(
        findings(&report),
        findings(&session().check_project(&changed, None))
    );
}

#[test]
fn an_export_edit_rechecks_only_its_consumers_within_an_unchanged_file() {
    let provider = Source {
        source: "(ns provider) (def stable 11) (def setting 7)",
        ..PROVIDER
    };
    let consumer = Source {
        source: r#"(ns consumer (:require [provider :as p]))
                   (defn read-setting [] (inc p/setting))
                   (defn existing-error [] (inc :invalid))
                   (defmulti read-stable identity)
                   (defmethod read-stable :number [_] (inc p/stable))"#,
        ..CONSUMER
    };
    let mut incremental = session();
    let initial = incremental.check_project(&[provider, consumer], None);
    assert_eq!(initial.stats.checked_functions, 3);
    assert!(has_error(&initial, consumer.path));
    let edited = Source {
        source: r#"(ns provider) (def stable 11) (def setting "wrong")"#,
        ..provider
    };
    let changed = [edited, consumer];
    incremental.check_project_documents(&changed, &[], &BTreeSet::from([provider.path]));
    let report = incremental.check_project(&changed, None);
    assert_eq!(report.stats.checked_functions, 1);
    assert_eq!(report.stats.reused_functions, 2);
    assert_ne!(findings(&report), findings(&initial));
    assert_eq!(
        findings(&report),
        findings(&session().check_project(&changed, None))
    );

    let restored = incremental.check_project(&[provider, consumer], None);
    assert_eq!(restored.stats.checked_functions, 1);
    assert_eq!(restored.stats.reused_functions, 2);
    assert_eq!(findings(&restored), findings(&initial));
}

#[test]
fn wildcard_refers_recheck_when_a_previously_unbound_name_becomes_visible() {
    let provider = Source {
        source: "(ns provider) (def stable 11)",
        ..PROVIDER
    };
    let consumer = Source {
        source: "(ns consumer (:require [provider :refer :all]))
                 (defn read-setting [] (inc setting))",
        ..CONSUMER
    };
    let mut incremental = session();
    let initial = incremental.check_project(&[provider, consumer], None);
    assert!(!has_error(&initial, consumer.path));

    let edited = Source {
        source: r#"(ns provider) (def stable 11) (def setting "wrong")"#,
        ..provider
    };
    let changed = [edited, consumer];
    let report = incremental.check_project(&changed, None);
    assert!(has_error(&report, consumer.path));
    assert_eq!(
        findings(&report),
        findings(&session().check_project(&changed, None))
    );
}

#[test]
fn an_edited_source_contract_rechecks_consumers_of_a_republished_alias() {
    let provider = Source {
        source: "(ns provider) (defn setting {:t/sig '[:-> int?]} [] 7)",
        ..PROVIDER
    };
    let bridge = Source {
        path: "bridge.clj",
        source: "(ns bridge (:require [provider :as p])) (def read-setting p/setting)",
    };
    let consumer = Source {
        source: "(ns consumer (:require [bridge :as b])) (defn run [] (inc (b/read-setting)))",
        ..CONSUMER
    };
    let mut incremental = session();
    let cold = incremental.check_project(&[provider, bridge, consumer, SIDE], None);
    assert!(!has_error(&cold, consumer.path), "{cold:?}");
    let provider = Source {
        source: r#"(ns provider) (defn setting {:t/sig '[:-> string?]} [] "wrong")"#,
        ..provider
    };
    let changed = [provider, bridge, consumer, SIDE];
    let after = incremental.check_project(&changed, None);
    assert!(has_error(&after, consumer.path), "{after:?}");
    assert_eq!(after.stats.checked_functions, 2);
    assert_eq!(after.stats.reused_functions, 1);
    assert_eq!(
        findings(&after),
        findings(&session().check_project(&changed, None))
    );
}

#[test]
fn a_missing_var_is_rechecked_when_its_namespace_publishes_it() {
    let missing = Source {
        source: "(ns provider) (def other 7)",
        ..PROVIDER
    };
    let mut incremental = session();
    let cold = incremental.check_project(&[missing, CONSUMER, SIDE], None);
    assert!(!has_error(&cold, CONSUMER.path), "{cold:?}");
    let created = Source {
        source: r#"(ns provider) (def other 7) (def setting "wrong")"#,
        ..PROVIDER
    };
    let changed = [created, CONSUMER, SIDE];
    let after = incremental.check_project(&changed, None);
    assert!(has_error(&after, CONSUMER.path), "{after:?}");
    assert_eq!(after.stats.checked_functions, 1);
    assert_eq!(after.stats.reused_functions, 1);
    assert_eq!(
        findings(&after),
        findings(&session().check_project(&changed, None))
    );
}

#[test]
fn replacing_an_extern_changes_findings_for_unchanged_bodies() {
    let client = Source {
        path: "client.clj",
        source: "(ns client (:require [library.api :as api])) (defn use-api [] (api/id 7))",
    };
    let externs = Source {
        path: "library.edn",
        source: "{library.api/id [int? :-> int?]}",
    };
    let mut incremental = session();
    let cold = incremental.check_project(&[client], Some(externs));
    assert!(!has_error(&cold, client.path));
    let externs = Source {
        source: "{library.api/id [string? :-> string?]}",
        ..externs
    };
    let changed = incremental.check_project(&[client], Some(externs));
    assert!(has_error(&changed, client.path));
    assert_eq!(changed.stats.checked_functions, 1);
    assert_eq!(
        findings(&changed),
        findings(&session().check_project(&[client], Some(externs)))
    );
}

#[test]
fn enabling_full_checks_again_uses_the_current_environment() {
    let mut incremental = session();
    assert!(!has_error(
        &incremental.check_project(&[PROVIDER, CONSUMER], None),
        CONSUMER.path
    ));
    let mut incremental = incremental.with_unannotated_bodies(false);
    let changed = [
        Source {
            source: r#"(ns provider) (def setting "wrong")"#,
            ..PROVIDER
        },
        CONSUMER,
    ];
    incremental.check_project(&changed, None);
    let resumed = incremental
        .with_unannotated_bodies(true)
        .check_project(&changed, None);
    assert!(has_error(&resumed, CONSUMER.path));
    assert_eq!(
        findings(&resumed),
        findings(&session().check_project(&changed, None))
    );
}
