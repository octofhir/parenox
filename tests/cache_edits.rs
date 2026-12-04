use std::collections::BTreeSet;
use std::fmt::Write as _;

use parenox::{Session, Source};

#[test]
fn an_edit_reuses_shifted_clean_functions_and_refreshes_moved_diagnostics() {
    let source = r#"(ns demo)
(defn- plus-one [x] (inc x))
(defn good {:t/sig '[:-> number?]} [] (plus-one 1))
(defn bad {:t/sig '[:-> number?]} [] (plus-one "invalid"))
(defn untouched {:t/sig '[:-> number?]} [] 7)
"#;
    let mut session = Session::default();
    let first = session.check("moved.clj", source);
    assert_eq!(first.stats.checked_functions, 3);
    assert_eq!(first.diagnostics.len(), 1);
    assert_eq!(first.diagnostics[0].span.start.line(), 2);
    assert_eq!(
        first.diagnostics[0].notes[0],
        "While checking call to demo/plus-one at 4:38"
    );

    let moved = format!(";; Added in an editor\n{source}");
    let shifted = session.check("moved.clj", &moved);
    assert_eq!(shifted.stats.checked_functions, 1);
    assert_eq!(shifted.stats.reused_functions, 2);
    assert_ne!(first.source_hash, shifted.source_hash);
    assert_eq!(shifted.diagnostics.len(), 1);
    let diagnostic = &shifted.diagnostics[0];
    assert_eq!(diagnostic.span.start.line(), 3);
    assert_eq!(
        diagnostic.notes[0],
        "While checking call to demo/plus-one at 5:38"
    );
    assert_eq!(
        &moved[diagnostic.span.start.offset..diagnostic.span.end.offset],
        "x"
    );

    let warm = session.check("moved.clj", &moved);
    assert_eq!(warm.stats.reused_functions, 3);
    assert_eq!(warm.source_hash, shifted.source_hash);

    let helper_edit = moved.replace("(inc x)", "(identity x)");
    let changed = session.check("moved.clj", &helper_edit);
    assert_eq!(changed.stats.checked_functions, 2);
    assert_eq!(changed.stats.reused_functions, 1);
    assert_eq!(changed.diagnostics.len(), 1);
    assert_eq!(changed.diagnostics[0].span.start.line(), 5);
    assert!(
        changed.diagnostics[0]
            .message
            .contains("Return value of demo/bad")
    );
}

#[test]
fn a_changed_export_rechecks_only_roots_that_use_it_including_private_helpers() {
    let source = r#"(ns app (:require [lib :as lib :refer [lookup] :rename {lookup find-label}]))
(defn- get-label [id] (find-label id))
(defn hot {:t/sig '[number? :-> string?]} [id] (#(get-label %) id))
(defn cold {:t/sig '[number? :-> number?]} [id] (lib/other id))
(defn independent {:t/sig '[:-> string?]} [] "constant")"#;
    let provider = r#"(ns lib)
(defn lookup {:t/sig '[number? :-> string?]} [n] (str n))
(defn other {:t/sig '[number? :-> number?]} [n] n)
(def unused :initial)"#;
    let mut session = Session::default();
    let check = |session: &mut Session, provider| {
        session.check_project(
            &[
                parenox::Source {
                    path: "app.clj",
                    source,
                },
                parenox::Source {
                    path: "lib.clj",
                    source: provider,
                },
            ],
            None,
        )
    };
    assert!(check(&mut session, provider).ok);
    let unused_edit = provider.replace(":initial", ":edited");
    let unused = check(&mut session, &unused_edit);
    assert!(unused.ok && unused.complete, "{unused:#?}");
    assert_eq!(unused.files[0].stats.checked_functions, 0);
    assert_eq!(unused.files[0].stats.reused_functions, 3);

    let changed_contract = unused_edit
        .replace("[number? :-> string?]", "[number? :-> number?]")
        .replace("(str n)", "n");
    let changed = check(&mut session, &changed_contract);
    assert!(changed.complete && !changed.ok, "{changed:#?}");
    assert_eq!(changed.files[0].stats.checked_functions, 1);
    assert_eq!(changed.files[0].stats.reused_functions, 2);
    let [mismatch] = changed.files[0].diagnostics.as_slice() else {
        panic!("{changed:#?}")
    };
    assert_eq!(mismatch.code, "PNX2322");
    assert_eq!(mismatch.actual.as_deref(), Some("Number"));

    let restored = check(&mut session, &unused_edit);
    assert!(restored.ok, "{restored:#?}");
    assert_eq!(restored.files[0].stats.checked_functions, 1);
}

#[test]
fn a_newly_available_var_replaces_a_cached_unknown_result() {
    let source = r#"(ns app (:require [lib :as lib]))
(defn using {:t/sig '[:-> number?]} [] (lib/missing))
(defn independent {:t/sig '[:-> string?]} [] "constant")"#;
    let mut session = Session::default();
    let app = parenox::Source {
        path: "app.clj",
        source,
    };
    let missing = session.check_project(&[app], None);
    assert_eq!(
        missing.files[0].diagnostics[0].code, "PNX9003",
        "{missing:#?}"
    );
    let known = session.check_project(
        &[
            app,
            parenox::Source {
                path: "lib.clj",
                source: "(ns lib) (defn missing {:t/sig '[:-> number?]} [] 1)",
            },
        ],
        None,
    );
    assert!(known.ok, "{known:#?}");
    assert_eq!(known.files[0].stats.checked_functions, 1);
    assert_eq!(known.files[0].stats.reused_functions, 1);
}

#[test]
fn local_var_changes_preserve_independent_function_checks() {
    let source = r#"(ns demo)
(def unused :cold)
(defn label {:t/sig '[number? :-> string?]} [n] (str n))
(defn uses-label {:t/sig '[:-> string?]} [] (label 1))
(defn independent {:t/sig '[:-> number?]} [] (inc 7))"#;
    let mut session = Session::default();
    assert!(session.check("edit.clj", source).ok);
    let edited = source.replace(":cold", ":hot");
    let unused = session.check("edit.clj", &edited);
    assert_eq!(unused.stats.checked_functions, 0, "{unused:#?}");
    assert_eq!(unused.stats.reused_functions, 3);

    let contract = edited
        .replace("number? :-> string?", "number? :-> number?")
        .replace("(str n)", "n");
    let changed = session.check("edit.clj", &contract);
    assert_eq!(changed.stats.checked_functions, 2, "{changed:#?}");
    assert_eq!(changed.stats.reused_functions, 1);
    assert_eq!(changed.diagnostics[0].actual.as_deref(), Some("Number"));

    assert!(session.check("edit.clj", &edited).ok);
    let shadowed = format!("{edited}\n(defn inc {{:t/sig '[number? :-> string?]}} [n] (str n))");
    let shadowed = session.check("edit.clj", &shadowed);
    assert_eq!(shadowed.stats.reused_functions, 2, "{shadowed:#?}");
    assert_eq!(shadowed.diagnostics[0].actual.as_deref(), Some("String"));
}

#[test]
fn a_changed_spec_contract_rechecks_its_root_with_unchanged_source() {
    let app = parenox::Source {
        path: "app.clj",
        source: r#"(ns app (:require [lib :as lib]))
(defn normalize {:t/sig '[::lib/value :-> number?]} [n] (inc n))
(defn independent {:t/sig '[:-> string?]} [] "constant")"#,
    };
    let provider = r#"(ns lib (:require [clojure.spec.alpha :as s]))
(s/def ::value number?)"#;
    let check = |session: &mut Session, source| {
        session.check_project(
            &[
                app,
                parenox::Source {
                    path: "lib.clj",
                    source,
                },
            ],
            None,
        )
    };
    let mut session = Session::default();
    assert!(check(&mut session, provider).ok);
    let changed = check(&mut session, &provider.replace("number?", "string?"));
    assert_eq!(changed.stats.parsed_files, 1, "{changed:#?}");
    assert_eq!(changed.files[0].stats.checked_functions, 1);
    assert_eq!(changed.files[0].stats.reused_functions, 1);
    assert_eq!(changed.files[0].diagnostics[0].code, "PNX2322");
    assert_eq!(
        changed.files[0].diagnostics[0].actual.as_deref(),
        Some("String")
    );
}

#[test]
fn a_large_body_batch_preserves_diagnostics_and_single_edit_reuse() {
    const FUNCTIONS: usize = 700;
    let mut source = String::from("(ns large-batch)\n");
    for index in 0..FUNCTIONS {
        let value = if index % 41 == 0 { r#""bad""# } else { "12345" };
        writeln!(
            source,
            "(defn check-{index:04} {{:t/sig '[:-> number?]}} [] \
             (let [offset 12345678 value {value}] (+ 5 (inc value) offset)))"
        )
        .unwrap();
    }
    let mut session = Session::default();
    let first = session.check("large_batch.clj", &source);
    assert_eq!(first.stats.checked_functions, FUNCTIONS);
    assert!(first.complete, "{first:#?}");
    assert_eq!(first.diagnostics.len(), FUNCTIONS.div_ceil(41));

    let changed = source.replacen(r#""bad""#, "12345", 1);
    let edited = session.check("large_batch.clj", &changed);
    assert_eq!(edited.stats.checked_functions, 1);
    assert_eq!(edited.stats.reused_functions, FUNCTIONS - 1);
    assert_eq!(
        serde_json::to_value(&edited.diagnostics).unwrap(),
        serde_json::to_value(&first.diagnostics[1..]).unwrap()
    );

    let cold = Session::default().check("large_batch.clj", &changed);
    assert_eq!(
        serde_json::to_value(cold.diagnostics).unwrap(),
        serde_json::to_value(edited.diagnostics).unwrap()
    );
}

#[test]
fn a_large_reference_batch_matches_a_selected_document_and_follows_provider_edits() {
    const CONSUMERS: usize = 48;
    let paths: Vec<_> = (0..CONSUMERS)
        .map(|index| format!("consumer_{index:02}.clj"))
        .collect();
    let valid_calls = "  (p/accepts-one 1)\n".repeat(420);
    let consumers: Vec<_> = (0..CONSUMERS)
        .map(|index| {
            format!(
                "(ns consumer-{index} (:require [provider :as p]))\n\
                 (defn run []\n{valid_calls}  (p/accepts-one))"
            )
        })
        .collect();
    let mut sources = vec![Source {
        path: "provider.clj",
        source: "(ns provider) (defn accepts-one [x] x)",
    }];
    sources.extend(
        paths
            .iter()
            .zip(&consumers)
            .map(|(path, source)| Source { path, source }),
    );

    let mut session = Session::default();
    let cold = session.check_project(&sources, None);
    let batch = session.check_project(&sources, None);
    for (before, after) in cold.files.iter().zip(&batch.files) {
        assert_eq!(
            serde_json::to_value(&before.diagnostics).unwrap(),
            serde_json::to_value(&after.diagnostics).unwrap()
        );
    }
    let errors: Vec<_> = batch
        .files
        .iter()
        .flat_map(|file| &file.diagnostics)
        .filter(|finding| finding.severity == "error")
        .collect();
    assert_eq!(errors.len(), CONSUMERS);
    assert!(errors.iter().all(|finding| finding.code == "PNX2554"));
    let path = paths[17].as_str();
    let expected = batch.files.iter().find(|file| file.path == path).unwrap();
    let selected = session.check_project_documents(&sources, &[], &BTreeSet::from([path]));
    let [actual] = selected.files.as_slice() else {
        panic!("{selected:#?}");
    };
    assert_eq!(
        serde_json::to_value(&actual.diagnostics).unwrap(),
        serde_json::to_value(&expected.diagnostics).unwrap()
    );

    let fixed_consumer = consumers[17].replace("(p/accepts-one))", "(p/accepts-one 1))");
    sources[18].source = &fixed_consumer;
    let edited = session.check_project(&sources, None);
    for (before, after) in batch.files.iter().zip(&edited.files) {
        if after.path == path {
            assert_eq!(
                after
                    .diagnostics
                    .iter()
                    .map(|finding| finding.code.as_str())
                    .collect::<Vec<_>>(),
                ["PNX9002"],
                "{after:#?}"
            );
        } else {
            assert_eq!(
                serde_json::to_value(&before.diagnostics).unwrap(),
                serde_json::to_value(&after.diagnostics).unwrap()
            );
        }
    }

    sources[0].source = "(ns provider) (defn accepts-one ([] nil) ([x] x))";
    let fixed = session.check_project(&sources, None);
    assert!(
        fixed
            .files
            .iter()
            .flat_map(|file| &file.diagnostics)
            .all(|finding| { finding.severity != "error" }),
        "{fixed:#?}"
    );
}

#[test]
fn an_unreported_reference_observes_the_latest_provider_arity() {
    let consumer = Source {
        path: "consumer.clj",
        source: "(ns consumer (:require [provider :as p])) (defn run [] (p/value :ready :fallback))",
    };
    let provider = Source {
        path: "provider.clj",
        source: "(ns provider) (defn value [input] input)",
    };
    let changed = Source {
        source: "(ns provider) (defn value ([input] input) ([input fallback] fallback))",
        ..provider
    };
    let mut session = Session::default();
    session.check_project(&[consumer, provider], None);
    let initial = session.check_project(&[consumer, provider], None);
    assert!(
        initial.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX2554")
    );

    let sources = [consumer, changed];
    let provider_only = BTreeSet::from([provider.path]);
    let changed_provider = session.check_project_documents(&sources, &[], &provider_only);
    assert_eq!(changed_provider.files.len(), 1);

    let consumer_only = BTreeSet::from([consumer.path]);
    let updated = session.check_project_documents(&sources, &[], &consumer_only);
    let cold = Session::default().check_project_documents(&sources, &[], &consumer_only);
    assert!(
        updated.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.code != "PNX2554"),
        "{updated:#?}"
    );
    assert_eq!(
        serde_json::to_value(&updated.files[0].diagnostics).unwrap(),
        serde_json::to_value(&cold.files[0].diagnostics).unwrap()
    );
}

#[test]
fn a_large_assertion_batch_keeps_source_reads_across_editor_selections() {
    const FILES: usize = 32;
    let tests: Vec<_> = (0..FILES)
        .map(|index| {
            let path = format!("suite_{index:02}_test.clj");
            let mut source = format!(
                "(ns suite-{index} (:require [clojure.test :as t] \
                 [clojure.string :as s] [provider :as p]))\n"
            );
            for case in 0..20 {
                let name = if index % 2 == 0 && case == 0 {
                    "changing"
                } else {
                    "stable"
                };
                writeln!(
                    source,
                    "(t/deftest case-{case} \
                     (t/testing \"trim the provider label\" \
                     (t/is (= \"label\" (s/trim (p/{name}))))))"
                )
                .unwrap();
            }
            (path, source)
        })
        .collect();
    let provider = r#"(ns provider)
        (defn stable {:t/sig '[:-> string?]} [] "label")
        (defn changing {:t/sig '[:-> string?]} [] "label")"#;
    let mut sources: Vec<_> = std::iter::once(Source {
        path: "provider.clj",
        source: provider,
    })
    .chain(tests.iter().map(|(path, source)| Source { path, source }))
    .collect();
    let mut session = Session::default();
    let initial = session.check_project(&sources, None);
    assert!(initial.ok && initial.complete, "{initial:#?}");

    let changed = provider.replace(
        r#"changing {:t/sig '[:-> string?]} [] "label""#,
        "changing {:t/sig '[:-> integer?]} [] 42",
    );
    sources[0].source = &changed;
    let provider_only = BTreeSet::from([sources[0].path]);
    let selected = session.check_project_documents(&sources, &[], &provider_only);
    assert!(selected.ok && selected.complete, "{selected:#?}");

    let updated = session.check_project(&sources, None);
    assert!(updated.complete, "{updated:#?}");
    let cold = Session::default().check_project(&sources, None);
    for (index, (edited, fresh)) in updated.files[1..].iter().zip(&cold.files[1..]).enumerate() {
        assert_eq!(edited.diagnostics.len(), usize::from(index % 2 == 0));
        assert_eq!(
            serde_json::to_value(&edited.diagnostics).unwrap(),
            serde_json::to_value(&fresh.diagnostics).unwrap()
        );
    }
    assert_eq!(updated.files[1].diagnostics[0].code, "PNX2322");
    let first_test = BTreeSet::from([tests[0].0.as_str()]);
    let serial = Session::default().check_project_documents(&sources, &[], &first_test);
    assert_eq!(
        serde_json::to_value(&updated.files[1].diagnostics).unwrap(),
        serde_json::to_value(&serial.files[0].diagnostics).unwrap()
    );
}
