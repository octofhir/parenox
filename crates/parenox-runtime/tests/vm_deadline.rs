use std::io::{self, Write};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use parenox_runtime::Engine;

#[test]
fn times_out_a_tight_compiled_recur_without_an_io_poll() {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let error = Engine::default()
            .eval(
                &["((fn [] (recur)))".to_owned()],
                &mut io::sink(),
                Some(Duration::from_millis(20)),
            )
            .unwrap_err();
        done.send(error.exit_code()).unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_secs(3))
            .expect("the VM must return from its tight loop"),
        Some(124)
    );
}

const BUDGET: Duration = Duration::from_millis(200);

#[derive(Default)]
struct SlowFirstLine {
    bytes: Vec<u8>,
    paused: bool,
}

impl Write for SlowFirstLine {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        if !self.paused && buf.contains(&b'\n') {
            self.paused = true;
            thread::sleep(BUDGET);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn only_first_print_is_observable(source: &str) {
    let mut output = SlowFirstLine::default();
    let error = Engine::default()
        .eval(&[source.to_owned()], &mut output, Some(BUDGET))
        .unwrap_err();
    assert_eq!(error.exit_code(), Some(124), "{error}");
    assert_eq!(output.bytes, b":before\n", "{source}");
}

#[test]
fn rechecks_before_inline_and_indirect_vm_output_even_in_a_short_function() {
    only_first_print_is_observable("((fn [] (prn :before) (prn :after)))");
    only_first_print_is_observable("((fn [write] (prn :before) (write :after)) prn)");
}

#[test]
fn a_compiled_result_cannot_escape_after_its_deadline() {
    only_first_print_is_observable("(prn ((fn [] (prn :before) :after)))");
}

#[test]
fn does_not_print_the_next_builtin_reduction_step_after_its_deadline() {
    let mut output = SlowFirstLine::default();
    let error = Engine::default()
        .eval(
            &["(reduce prn :seed [:before :after])".to_owned()],
            &mut output,
            Some(BUDGET),
        )
        .unwrap_err();
    assert_eq!(error.exit_code(), Some(124), "{error}");
    assert_eq!(output.bytes, b":seed :before\n");
}

#[test]
fn timed_out_argument_effects_prevent_transient_writes() {
    for source in [
        "(assoc! t :k (prn :before))",
        "((fn [] (assoc! t :k (prn :before))))",
        "((fn [write] (write t :k (prn :before))) assoc!)",
    ] {
        let mut engine = Engine::default();
        engine
            .eval(
                &["(def t (transient {}))".to_owned()],
                &mut io::sink(),
                None,
            )
            .unwrap_or_else(|error| panic!("{error}"));
        let mut output = SlowFirstLine::default();
        let error = engine
            .eval(&[source.to_owned()], &mut output, Some(BUDGET))
            .unwrap_err();
        assert_eq!(error.exit_code(), Some(124), "{source}: {error}");
        assert_eq!(output.bytes, b":before\n");
        let value = engine
            .eval(&["(get t :k :missing)".to_owned()], &mut io::sink(), None)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(value, ":missing", "{source}");
    }
}
