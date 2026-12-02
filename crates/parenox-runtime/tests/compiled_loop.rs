use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use parenox_runtime::Engine;

fn evaluate(source: &str) -> (Result<String, String>, Vec<u8>) {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[source.to_owned()], &mut output, None)
        .map_err(|error| error.to_string());
    (result, output)
}

#[test]
fn nested_compiled_loops_keep_staged_operands_and_enclosing_locals() {
    let source = r#"
(defn read-pair [stable]
  (let [prior (+ stable 1)]
    [(prn :vector-prefix)
     (loop [i (loop* [inner 0] (if (< inner 2) (recur (inc inner)) inner))
            value prior]
       (let [copy value]
         (if (< i 5) (recur (inc i) (+ copy i)) [value prior])))
     (+ 10 (loop [i 0] (if (< i 3) (recur (inc i)) i)))]))
(read-pair 10)"#;
    let (result, output) = evaluate(source);
    assert_eq!(result.unwrap(), "[nil [20 11] 13]");
    assert_eq!(output, b":vector-prefix\n");
}

#[test]
fn compiled_loop_inits_run_once_and_recur_replacements_are_simultaneous() {
    let source = r#"
((fn [seed]
   (loop [n (do (prn :first) 3)
          a seed
          b (do (prn :second a) (inc a))]
     (if (< 0 n) (recur (- n 1) b a) [a b (loop* [] :zero)])))
 10)"#;
    let (result, output) = evaluate(source);
    assert_eq!(result.unwrap(), "[11 10 :zero]");
    assert_eq!(output, b":first\n:second 10\n");
}

#[test]
fn next_iteration_does_not_overwrite_captures_or_the_outer_recur_target() {
    let source = r#"
(defn scan [pass]
  (let [snapshots (loop [n 0 previous nil]
                    (let [snap (fn [] n)]
                      (if (< n 2)
                        (recur (inc n) snap)
                        [(previous) (snap)])))]
    (if (< pass 1500) (recur (inc pass)) [pass snapshots])))
(scan 0)"#;
    let (result, _) = evaluate(source);
    assert_eq!(result.unwrap(), "[1500 [1 2]]");
}

#[test]
fn invalid_compiled_loop_recur_fails_before_initializers_run() {
    for (body, message) in [
        ("(+ 1 (recur x))", "Can only recur from tail position"),
        (
            "(if false (recur x x) x)",
            "Mismatched argument count to recur",
        ),
    ] {
        let (result, output) = evaluate(&format!("((fn [] (loop [x (do (prn :init) 0)] {body})))"));
        let error = result.unwrap_err();
        assert!(error.contains(message), "{error}");
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn zero_binding_loop_inside_a_function_observes_its_deadline() {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["((fn [] (loop* [] (recur))))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        done.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("the VM must return from a tight loop"),
        Some(124)
    );
}
