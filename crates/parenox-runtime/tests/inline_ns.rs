use std::path::Path;

use parenox_runtime::Engine;

#[test]
fn script_namespaces_are_available_to_later_namespaces_without_source_roots() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut file_output = Vec::new();
    Engine::default()
        .run_script(
            project,
            Path::new("tests/fixtures/inline_ns.clj"),
            &[],
            &mut file_output,
            None,
        )
        .unwrap_or_else(|error| panic!("{error}"));

    let mut stdin_output = Vec::new();
    Engine::default()
        .run_stdin_with_source_paths(
            project,
            &[],
            &mut include_bytes!("fixtures/inline_ns.clj").as_slice(),
            &[],
            &mut stdin_output,
            None,
        )
        .unwrap_or_else(|error| panic!("{error}"));

    assert_eq!(file_output, b"42\n2\n1\n");
    assert_eq!(stdin_output, file_output);
}
