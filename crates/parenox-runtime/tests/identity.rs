use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn returns_existing_values_without_changing_truthiness_or_metadata() {
    let (result, output) = evaluate(
        r#"(defn round-trip [x] (clojure.core/identity x))
           (let [f (fn [] :same)
                 tagged (with-meta {:item nil} {:tag :original})
                 r (round-trip (reduced :done))]
             [(identity nil) (round-trip false) (round-trip 0) (identity [])
              (= f (round-trip f)) (meta (round-trip tagged))
              (reduced? r) (unreduced r)])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[nil false 0 [] true {:tag :original} true :done]"
    );
    assert!(output.is_empty());
}

#[test]
fn passed_and_captured_identity_preserve_lazy_handles_and_their_memo() {
    let (result, output) = evaluate(
        r#"(defn unpack [f x] (f x))
           (defn capture [f] (fn [x] (f x)))
           (defn echo [x] (prn :mapped x) x)
           (let [mapped (map echo '(37 38))
                 delayed (lazy-seq (prn :delayed) [41 42])
                 original (unpack identity mapped)
                 forward (capture identity)
                 deferred (forward delayed)]
             (prn :constructed)
             (prn [:first (first original) (first deferred)])
             (prn [:second (second original) (second deferred)])
             [(first mapped) (first delayed) (second mapped) (second delayed)])"#,
    );
    assert_eq!(result.unwrap(), "[37 41 38 42]");
    assert_eq!(
        output,
        b":constructed\n:mapped 37\n:delayed\n[:first 37 41]\n:mapped 38\n[:second 38 42]\n"
    );
}

#[test]
fn wrong_direct_or_indirect_arity_still_evaluates_arguments_in_order() {
    let (result, output) = evaluate("(identity)");
    assert!(
        result
            .unwrap_err()
            .contains("Wrong number of args (0) passed to: identity")
    );
    assert!(output.is_empty());

    for source in [
        "(identity (prn :left) (prn :right))",
        "((fn [] (clojure.core/identity (prn :left) (prn :right))))",
        "((fn [f] (f (prn :left) (prn :right))) identity)",
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(
            error.contains("Wrong number of args (2) passed to: identity"),
            "{source}: {error}"
        );
        assert_eq!(output, b":left\n:right\n", "{source}");
    }
}
