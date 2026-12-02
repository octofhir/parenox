use std::ffi::OsString;
use std::path::Path;

use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, String) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, String::from_utf8(output).unwrap())
}

#[test]
fn multi_arity_closures_dispatch_in_eval_and_compiled_calls() {
    let (result, output) = evaluate(
        r#"
(defn choose "A selector."
  ([x & more] [:more x more])
  ([] :empty)
  ([x] [:fixed x]))
(defn make-chooser [left right]
  (fn choose-local
    ([] (choose-local :next))
    ([right] [left right (choose-local :marker 0)])
    ([marker n]
     (let [next (inc n)]
       (if (< n 1500) (recur marker next) [right marker n])))))
(let [f (make-chooser :left :captured)]
  [(choose) (choose 1) (choose 2 3 4) (f)
   ((fn* ([] :empty) ([x] [:fn* x])) :explicit)])
"#,
    );
    assert_eq!(
        result.unwrap(),
        "[:empty [:fixed 1] [:more 2 (3 4)] [:left :next [:captured :marker 1500]] [:fn* :explicit]]"
    );
    assert!(output.is_empty());
}

#[test]
fn multi_arity_entry_point_preserves_positional_arguments() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (args, expected) in [
        (&[][..], "[:empty nil]\n"),
        (
            &["two words"][..],
            "[:fixed \"two words\" (\"two words\")]\n",
        ),
        (
            &["two words", "λ🙂", "", "--dash"][..],
            "[:more \"two words\" (\"λ🙂\" \"\" \"--dash\") (\"two words\" \"λ🙂\" \"\" \"--dash\")]\n",
        ),
    ] {
        let args = args.iter().map(OsString::from).collect::<Vec<_>>();
        let mut output = Vec::new();
        Engine::default()
            .run_main_with_source_paths(
                project,
                &["tests/fixtures/arity".into()],
                "sample.entry",
                &args,
                &mut output,
                None,
            )
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(output, expected.as_bytes());
    }
}

#[test]
fn wrong_arity_is_reported_at_the_call_after_evaluating_arguments() {
    let (result, output) = evaluate(
        "(defn choose ([] :empty) ([x y] [x y]))\n\
         (defn call-with-one [] (choose (do (prn :supplied) :argument)))\n\
         (call-with-one)",
    );
    let error = result.unwrap_err();
    assert!(
        error.contains("<expr:1>:2:24")
            && error.contains("Wrong number of args (1) passed to: choose"),
        "{error}"
    );
    assert_eq!(output, ":supplied\n");
}

#[test]
fn rejects_ambiguous_or_malformed_overloads_before_running_any_body() {
    for (source, message) in [
        (
            "(fn ([x] (prn :first)) ([y] y))",
            "Can't have 2 overloads with same arity",
        ),
        (
            "(fn ([x & more] more) ([x y & more] more))",
            "Can't have more than 1 variadic overload",
        ),
        (
            "(fn ([x & more] more) ([x y] y))",
            "Can't have fixed arity function with more params than variadic function",
        ),
        (
            "(fn ([x y] y) ([x & more] more))",
            "Can't have fixed arity function with more params than variadic function",
        ),
        ("(fn ([] :empty) ())", "fn requires a parameter vector"),
        (
            "(fn ([] :empty) ([x] (recur)))",
            "Mismatched argument count",
        ),
    ] {
        let (result, output) = evaluate(source);
        let error = result.unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
        assert!(output.is_empty());
    }
}
