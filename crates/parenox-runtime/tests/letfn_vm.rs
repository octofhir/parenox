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
fn escaped_inner_members_can_hold_peers_from_an_older_group() {
    let (result, _) = evaluate(
        r#"(defn make [seed]
              (letfn [(entry [] (letfn [(through [] helper)
                                        (reader [] ((through) 2))]
                                 reader))
                      (helper [x] (+ seed x))]
                (entry)))
           (def answer (make 40))
           [(answer) (= (make 40) (make 40))]"#,
    );
    assert_eq!(result.unwrap(), "[42 false]");
}

#[test]
fn compiled_outer_recur_removes_group_locals_but_preserves_staged_operands() {
    let (result, output) = evaluate(
        r#"((fn [seed]
              [(prn :staged)
               (loop [n 0 total seed]
                 (letfn [(step [x] (+ total x))]
                   (if (< n 3) (recur (inc n) (step n)) total)))
               seed])
            10)"#,
    );
    assert_eq!(result.unwrap(), "[nil 13 10]");
    assert_eq!(output, b":staged\n");
}

#[test]
fn groups_observe_closure_nesting_and_vm_call_depth_limits() {
    let (result, _) = evaluate(
        r#"(loop [n 0 f (fn [] nil)]
             (if (< n 150)
               (recur (inc n) (letfn [(entry [] (sibling)) (sibling [] f)] entry))
               :unreachable))"#,
    );
    assert!(
        result
            .unwrap_err()
            .contains("Parenox value nesting limit exceeded")
    );

    let (result, _) = evaluate("(letfn [(a [] (b)) (b [] (a))] (a))");
    assert!(result.unwrap_err().contains("Parenox call depth limit"));
}

#[test]
fn a_recurring_local_function_observes_the_run_deadline() {
    let (finished, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["(letfn [(spin [] (recur))] (spin))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        finished.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("VM must return from a recur loop in a letfn member"),
        Some(124)
    );
}
