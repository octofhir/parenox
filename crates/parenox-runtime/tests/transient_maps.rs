use parenox_frontend::reader::MAX_NESTING_DEPTH;
use parenox_runtime::Engine;

fn evaluate(engine: &mut Engine, source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = engine
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn aliases_see_updates_without_changing_the_original_persistent_map() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(let [original {:old 1}
                 t (transient original)
                 alias t
                 result (assoc! t :old 2 nil :nil-key :empty)]
             [(= alias result) (get alias :old) (get alias :empty :missing)
              (get alias :absent :missing) (count alias) (persistent! alias) original])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true 2 nil :missing 3 {:old 2, nil :nil-key, :empty nil} {:old 1}]"
    );
    assert!(output.is_empty());
}

#[test]
fn compiled_calls_and_callbacks_share_the_same_transient_state() {
    let (result, _) = evaluate(
        &mut Engine::default(),
        r#"(defn build [start put read finish]
              (let [t (start {:sum 0})
                    peek (fn [] (read t :sum))
                    result (reduce (fn [acc n] (put acc :sum (+ n (peek)))) t [10 12 20])]
                [(= result t) (count t) (peek) (finish result)]))
            (build transient assoc! get persistent!)"#,
    );
    assert_eq!(result.unwrap(), "[true 1 42 {:sum 42}]");
}

#[test]
fn freezing_invalidates_every_alias_even_after_reusing_the_slot() {
    let mut engine = Engine::default();
    let (result, _) = evaluate(
        &mut engine,
        r#"(def old (transient {}))
           (assoc! old :self old)
           (def frozen (persistent! old))
           (def replacement (transient {:a 42}))
           [(= (get frozen :self) old) (= replacement old) (get replacement :a)]"#,
    );
    assert_eq!(result.unwrap(), "[true false 42]");

    for form in [
        "(count (get frozen :self))",
        "(get old :missing :default)",
        "((fn [] (assoc! old :a 99)))",
        "((fn [finish] (finish old)) persistent!)",
    ] {
        let (result, _) = evaluate(&mut engine, form);
        let error = result.unwrap_err();
        assert!(
            error.contains("Transient used after persistent! call"),
            "{form}: {error}"
        );
    }
    let (result, _) = evaluate(&mut engine, "(persistent! replacement)");
    assert_eq!(result.unwrap(), "{:a 42}");
}

#[test]
fn arena_reuses_frozen_slots_and_explicitly_bounds_unfrozen_maps() {
    let mut engine = Engine::default();
    let (result, _) = evaluate(
        &mut engine,
        "((fn [] (loop [n 0] (if (< n 1500)
              (do (persistent! (transient {:iteration n})) (recur (inc n)))
              n))))",
    );
    assert_eq!(result.unwrap(), "1500");
    let (result, _) = evaluate(
        &mut engine,
        "(loop [n 0] (if (< n 1500) (do (transient {}) (recur (inc n))) n))",
    );
    let error = result.unwrap_err();
    assert!(error.contains("Parenox transient map limit"), "{error}");
}

#[test]
fn map_limits_are_checked_before_writing_an_invalid_entry() {
    let mut engine = Engine::default();
    let (result, _) = evaluate(
        &mut engine,
        "(def t (transient {:a 1 :b 2 :c 3 :d 4 :e 5 :f 6 :g 7 :h 8}))",
    );
    assert!(result.is_ok());
    let (result, _) = evaluate(&mut engine, "(assoc! t :i 9)");
    assert!(result.unwrap_err().contains("up to 8 entries"));
    let (result, _) = evaluate(
        &mut engine,
        &format!(
            "(assoc! t :a (loop [n 0 value nil]
               (if (< n {MAX_NESTING_DEPTH}) (recur (inc n) [value]) value)))"
        ),
    );
    assert!(result.unwrap_err().contains("value nesting limit exceeded"));
    let (result, _) = evaluate(&mut engine, "[(count t) (get (persistent! t) :a)]");
    assert_eq!(result.unwrap(), "[8 1]");
}

#[test]
fn other_collection_operations_remain_explicitly_unsupported() {
    let mut engine = Engine::default();
    for (form, message) in [
        ("(transient [])", "transient supports maps only"),
        ("(assoc! {} :k 1)", "assoc! requires a transient map"),
        ("(persistent! {})", "persistent! requires a transient map"),
        (
            "(get-in {:t (transient {})} [:t :k])",
            "transient lookup requires a direct get",
        ),
    ] {
        let (result, _) = evaluate(&mut engine, form);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}
