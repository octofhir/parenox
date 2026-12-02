use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use parenox_runtime::Engine;

fn evaluate(engine: &mut Engine, source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = engine
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn aliases_and_first_class_operations_share_one_volatile() {
    let (result, _) = evaluate(
        &mut Engine::default(),
        r#"(defn inspect [read reset cell]
              [(read cell) (reset cell :updated) @cell])
           (let [cell (volatile! nil) alias (identity cell)]
             [(= alias cell) (= cell (volatile! nil)) @alias
              (vreset! alias false) (inspect deref vreset! cell) @alias])"#,
    );
    assert_eq!(
        result.unwrap(),
        "[true false nil false [false :updated :updated] :updated]"
    );
}

#[test]
fn compiled_swap_reads_the_second_target_before_extra_arguments_and_resets_the_first() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(defn perform [a b visits]
              (vswap! (let [n (vreset! visits (inc @visits))]
                        (prn :target n)
                        (if (= n 1) a b))
                      (do (prn :function @a @b)
                          (vreset! b 30)
                          (fn [old delta] (prn :callback old delta @a @b) (+ old delta)))
                      (do (prn :arg @b) (vreset! b 40) 2)))
           (let [a (volatile! 10) b (volatile! 20) visits (volatile! 0)]
             [(perform a b visits) @a @b @visits])"#,
    );
    assert_eq!(result.unwrap(), "[32 32 40 2]");
    assert_eq!(
        output,
        b":target 1\n:function 10 20\n:target 2\n:arg 30\n:callback 30 2 10 40\n"
    );
}

#[test]
fn failure_prevents_the_outer_write_but_retains_successful_inner_writes() {
    let mut engine = Engine::default();
    assert_eq!(
        evaluate(&mut engine, "(def cell (volatile! :original)) nil")
            .0
            .unwrap(),
        "nil"
    );
    for (mutation, expected) in [("nil", ":original"), ("(vreset! cell :inner)", ":inner")] {
        let source =
            format!("((fn [] (vswap! cell (fn [old] (prn old) {mutation} (identity 1 2)))))");
        let (result, output) = evaluate(&mut engine, &source);
        assert!(result.unwrap_err().contains("Wrong number of args (2)"));
        assert_eq!(output, b":original\n");
        assert_eq!(evaluate(&mut engine, "@cell").0.unwrap(), expected);
    }
}

#[test]
fn malformed_swap_does_not_evaluate_the_receiver_and_local_names_still_shadow_it() {
    let (result, output) = evaluate(
        &mut Engine::default(),
        "(vswap! (do (prn :never) (volatile! 0)))",
    );
    assert!(result.unwrap_err().contains("vswap! requires"));
    assert!(output.is_empty());

    let (result, output) = evaluate(
        &mut Engine::default(),
        r#"(let [deref (fn [x] :local) vswap! (fn [x y] :shadow) v (volatile! 0)]
             [(vswap! v inc) (deref v) (clojure.core/vswap! v inc) @v])"#,
    );
    assert_eq!(result.unwrap(), "[:shadow :local 1 1]");
    assert!(output.is_empty());
}

#[test]
fn non_owning_handles_allow_cycles_and_bound_retention_to_the_engine() {
    let (result, _) = evaluate(
        &mut Engine::default(),
        "(let [a (volatile! nil) b (volatile! nil)]
           (vreset! a b) (vreset! b a) [(= a @@a) (= b @a)])",
    );
    assert_eq!(result.unwrap(), "[true true]");

    let mut engine = Engine::default();
    let source = "(loop [n 0] (if (< n 1024) (do (volatile! n) (recur (inc n))) n))";
    assert_eq!(evaluate(&mut engine, source).0.unwrap(), "1024");
    let error = evaluate(&mut engine, "(deref (volatile! 0))")
        .0
        .unwrap_err();
    assert!(error.contains("Parenox volatile limit (1024) exceeded"));
    let error = evaluate(&mut Engine::default(), "[(volatile! 0)]")
        .0
        .unwrap_err();
    assert!(error.contains("does not support printing volatile values"));
}

#[test]
fn deadline_in_the_callback_does_not_commit_a_reset() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let mut engine = Engine::default();
        evaluate(&mut engine, "(def cell (volatile! :original)) nil")
            .0
            .unwrap();
        let error = engine
            .eval(
                &["((fn [] (vswap! cell (fn [old] (loop [] (recur))))))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished
            .send((error.exit_code(), evaluate(&mut engine, "@cell").0.unwrap()))
            .unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must stop a tight loop in a vswap! callback"),
        (Some(124), ":original".into())
    );
}

#[test]
fn malformed_swap_is_rejected_before_loop_initializers() {
    for (form, message) in [
        ("(vswap! cell)", "vswap! requires a volatile expression"),
        (
            "(clojure.core/vswap! 42 inc)",
            "vswap! requires a target form",
        ),
    ] {
        let source = format!(
            "(prn :before) (loop [cell (do (prn :unreached) (volatile! 0))] (let [] {form}))"
        );
        let (result, output) = evaluate(&mut Engine::default(), &source);
        assert!(result.unwrap_err().contains(message));
        assert_eq!(output, b":before\n");
    }
}
