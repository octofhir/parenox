use parenox_runtime::Engine;

fn evaluate(source: &str) -> Result<String, String> {
    Engine::default()
        .eval(&[source.to_owned()], &mut Vec::new(), None)
        .map_err(|error| error.to_string())
}

#[test]
fn replaces_and_clears_metadata_without_changing_map_contents_or_equality() {
    let result = evaluate(
        r#"(let [original {:a 1}
                 marked (with-meta original (with-meta {:tag true} {:inside 9}))
                 replaced (with-meta marked {:other 2})]
             [(meta original) (meta marked) (meta (meta marked))
              (meta replaced) (meta (with-meta marked {})) (meta (with-meta marked nil))
              (= marked original) (str marked) (meta nil) (meta :not-a-map)])"#,
    )
    .unwrap();
    assert_eq!(
        result,
        "[nil {:tag true} {:inside 9} {:other 2} {} nil true \"{:a 1}\" nil nil]"
    );
}

#[test]
fn persistent_updates_and_a_transient_round_trip_keep_map_metadata() {
    let result = evaluate(
        r#"(let [source (with-meta {:a 1} {:tag :kept})
                 changed (assoc source :b 2)
                 emptied (dissoc source :a)
                 editing (transient changed)
                 snapshot (persistent! (assoc! editing :b 3))]
             [(meta changed) (meta emptied) emptied (meta editing) (meta snapshot) snapshot
              (meta (persistent! (transient {})))])"#,
    )
    .unwrap();
    assert_eq!(
        result,
        "[{:tag :kept} {:tag :kept} {} nil {:tag :kept} {:a 1, :b 3} nil]"
    );
}

#[test]
fn wrong_metadata_types_and_targets_report_source_locations() {
    for (source, expected) in [
        (
            "(with-meta [] {})",
            "Parenox with-meta supports maps and queues only",
        ),
        (
            "(with-meta {} :bad)",
            "Parenox with-meta requires a map or nil as metadata",
        ),
        ("(meta)", "Wrong number of args (0) passed to: meta"),
    ] {
        let error = evaluate(source).unwrap_err();
        assert!(
            error.contains(&format!("<expr:1>:1:1: {expected}")),
            "{error}"
        );
    }
}

#[test]
fn metadata_ownership_cannot_exceed_the_value_nesting_limit() {
    let error =
        evaluate("((fn grow [m n] (if (< n 1000) (recur (with-meta m m) (inc n)) m)) {} 0)")
            .unwrap_err();
    assert!(
        error.contains("Parenox value nesting limit exceeded"),
        "{error}"
    );
}
