use parenox_runtime::{Engine, RunError};

fn eval(engine: &mut Engine, output: &mut Vec<u8>, source: &str) -> Result<String, RunError> {
    engine.eval(&[source.to_owned()], output, None)
}

#[test]
fn a_failed_vector_chunk_does_not_publish_partial_results() {
    let mut engine = Engine::default();
    let mut output = Vec::new();
    eval(
        &mut engine,
        &mut output,
        "(defn combine [x] (inc x))
         (def xs (map (fn [x] (prn x) (combine x)) [0 1 :bad]))",
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert!(output.is_empty());

    let error = eval(&mut engine, &mut output, "(first xs)").unwrap_err();
    assert!(error.to_string().contains("Expected Long"), "{error}");
    assert_eq!(output, b"0\n1\n:bad\n");

    output.clear();
    assert_eq!(
        eval(
            &mut engine,
            &mut output,
            "(defn combine [x] x) [(first xs) (first xs) (count xs)]",
        )
        .unwrap_or_else(|error| panic!("{error}")),
        "[0 0 3]"
    );
    assert_eq!(output, b"0\n1\n:bad\n");
}

#[test]
fn recursive_demand_errors_without_locking_the_sequence() {
    let mut engine = Engine::default();
    let mut output = Vec::new();
    let error = eval(
        &mut engine,
        &mut output,
        "(def xs nil)
         (defn mapper [x] (first xs))
         (def xs (map (fn [x] (mapper x)) '(42)))
         (first xs)",
    )
    .unwrap_err();
    assert!(error.to_string().contains("recursive lazy map"), "{error}");
    assert_eq!(
        eval(&mut engine, &mut output, "(defn mapper [x] x) (first xs)",)
            .unwrap_or_else(|error| panic!("{error}")),
        "42"
    );
}

#[test]
fn reports_unimplemented_consumers_instead_of_printing_or_comparing_handles() {
    for (source, detail) in [
        ("(map inc '(1 2))", "printing lazy map"),
        ("(prn {:inside (map inc [1])})", "printing lazy map"),
        ("(= [(map inc [1])] ['(2)])", "comparing lazy map"),
        (
            "(map inc (map inc [1]))",
            "map supports nil, lists, vectors and map entries",
        ),
    ] {
        let mut output = Vec::new();
        let error = eval(&mut Engine::default(), &mut output, source).unwrap_err();
        assert!(error.to_string().contains(detail), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}
