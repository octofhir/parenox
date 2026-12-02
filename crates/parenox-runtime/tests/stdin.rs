use std::io::{self, Read};
use std::path::Path;

use parenox_runtime::Engine;

#[test]
fn read_failure_after_a_valid_prefix_does_not_execute_the_prefix() {
    struct BrokenInput;

    impl Read for BrokenInput {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("broken input"))
        }
    }

    let mut input = b"(prn :unexpected)".as_slice().chain(BrokenInput);
    let mut output = Vec::new();
    let error = Engine::default()
        .run_stdin_with_source_paths(Path::new("."), &[], &mut input, &[], &mut output, None)
        .unwrap_err();
    let message = error.to_string();
    assert_eq!(error.exit_code(), Some(1));
    assert!(
        message.contains("<stdin>") && message.contains("broken input"),
        "{message}"
    );
    assert!(output.is_empty());
}

#[test]
fn an_overlong_stream_leaves_the_unread_tail_and_executes_nothing() {
    let limit = 4 * 1024 * 1024;
    let mut input = b"(prn :unexpected)"
        .as_slice()
        .chain(io::repeat(b' '))
        .take(limit + 500);
    let mut output = Vec::new();
    let error = Engine::default()
        .run_stdin_with_source_paths(Path::new("."), &[], &mut input, &[], &mut output, None)
        .unwrap_err();
    assert_eq!(error.exit_code(), Some(1));
    assert!(error.to_string().contains("4 MiB"));
    assert_eq!(input.limit(), 499);
    assert!(output.is_empty());
}
