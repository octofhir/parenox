use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::{Fixture, lsp_server_args, transcript_with, uri};

const TYPED_AND_LINTED: &str = concat!(
    "(ns lint-demo)\r\n",
    "(defn answer {:t/sig '[:-> number?]} [] \"bad\")\r\n",
    "[\"🦊\" (do)]\r\n",
);

fn messages(fixture: &Fixture, flags: &[&str], requests: Vec<Value>) -> Vec<Value> {
    let mut protocol = vec![json!({
        "jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}
    })];
    protocol.extend(requests);
    protocol.extend([
        json!({"jsonrpc":"2.0","id":9,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let binary = Path::new(env!("CARGO_BIN_EXE_parenox"));
    let child = match flags {
        [] => lsp_server_args(binary, ["lsp"]),
        [flag] => lsp_server_args(binary, ["lsp", flag]),
        [flag, path] => lsp_server_args(binary, ["lsp", flag, path]),
        _ => unreachable!("only the lint flags are needed"),
    };
    transcript_with(child, &protocol)
}

fn open(file: &str, version: u8, source: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":file,"version":version,"languageId":"clojure","text":source}
    }})
}

fn change(file: &str, version: u8, edit: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":file,"version":version},"contentChanges":[edit]
    }})
}

fn notifications<'a>(messages: &'a [Value], file: &str) -> Vec<&'a Value> {
    messages
        .iter()
        .filter(|message| {
            message["method"] == "textDocument/publishDiagnostics"
                && message["params"]["uri"] == file
        })
        .map(|message| &message["params"])
        .collect()
}

#[test]
fn lint_is_disabled_by_default() {
    let fixture = Fixture::new("lint disabled");
    let file = uri(&fixture.0.join("src/lint_demo.clj"));
    let messages = messages(&fixture, &[], vec![open(&file, 1, TYPED_AND_LINTED)]);
    let published = notifications(&messages, &file);
    assert_eq!(published.len(), 1);
    let diagnostics = published[0]["diagnostics"].as_array().unwrap();
    assert!(diagnostics.iter().any(|d| d["code"] == "PNX2322"));
    assert!(diagnostics.iter().all(|d| d["source"] == "parenox"));
}

#[test]
fn merges_lint_with_type_diagnostics_and_clears_only_the_fixed_lint() {
    let fixture = Fixture::new("lint typed workflow");
    let path = fixture.0.join("src/lint_demo.clj");
    fs::write(&path, "(ns lint-demo)\r\n").unwrap();
    let file = uri(&path);
    let neighbor = uri(&fixture.0.join("src/neighbor.clj"));
    let unopened = fixture.0.join("src/unopened.clj");
    fs::write(&unopened, "(ns unopened) (do)").unwrap();
    let fix = json!({"range":{"start":{"line":2,"character":6},"end":{"line":2,"character":10}},"text":"nil"});
    let messages = messages(
        &fixture,
        &["--lint"],
        vec![
            open(&file, 1, TYPED_AND_LINTED),
            open(&neighbor, 1, "(ns neighbor) (do)"),
            change(&neighbor, 2, json!({"text":"(ns neighbor) nil"})),
            change(&file, 2, fix),
            change(&file, 1, json!({"text":TYPED_AND_LINTED})),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{
                "textDocument":{"uri":file}
            }}),
        ],
    );
    assert!(notifications(&messages, &uri(&unopened)).is_empty());
    let published = notifications(&messages, &file);
    assert_eq!(published.len(), 3, "{published:?}");
    assert_eq!(published[0]["version"], 1);
    let before = published[0]["diagnostics"].as_array().unwrap();
    let typed = before.iter().find(|d| d["code"] == "PNX2322").unwrap();
    assert_eq!(typed["source"], "parenox");
    assert!(
        before.contains(&json!({
            "source":"parenox-lint",
            "code":"empty-do",
            "severity":2,
            "range":{"start":{"line":2,"character":7},"end":{"line":2,"character":9}},
            "message":"Empty do always returns nil",
        })),
        "{before:?}"
    );
    assert_eq!(published[1]["version"], 2);
    let after = published[1]["diagnostics"].as_array().unwrap();
    assert!(after.contains(typed), "{after:?}");
    assert!(after.iter().all(|d| d["source"] != "parenox-lint"));
    assert_eq!(published[2]["diagnostics"], json!([]));
    assert_eq!(fs::read_to_string(path).unwrap(), "(ns lint-demo)\r\n");
}

#[test]
fn uses_explicit_rule_levels_for_cljs_without_a_type_session() {
    let fixture = Fixture::new("lint levels");
    let path = fixture.0.join("rules.edn");
    fs::write(
        &path,
        "{:rules {:empty-do :error :identical-if-literals :off}}",
    )
    .unwrap();
    let file = uri(&fixture.0.join("src/cljs_only.cljs"));
    let messages = messages(
        &fixture,
        &["--lint-config", path.to_str().unwrap()],
        vec![open(&file, 1, "(ns cljs-only)\n(do)\n(if x 1 1)")],
    );
    let published = notifications(&messages, &file);
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0]["diagnostics"],
        json!([{
            "source":"parenox-lint",
            "code":"empty-do",
            "severity":1,
            "range":{"start":{"line":1,"character":1},"end":{"line":1,"character":3}},
            "message":"Empty do always returns nil",
        }])
    );
}

#[test]
fn lint_models_apply_to_unsaved_buffers_only_with_an_explicit_contract() {
    let fixture = Fixture::new("lint macro bodies");
    let path = fixture.0.join("src/lint_demo.clj");
    let file = uri(&path);
    let original = "(ns lint-demo)\r\n";
    fs::write(&path, original).unwrap();
    let row = "(w/run \"🦊\" (reduce + xs))";
    let source = format!("(ns lint-demo (:require [example.wrapper :as w]))\r\n{row}\r\n");
    let start = row[..row.find("(reduce").unwrap()].encode_utf16().count();
    let end = start + "(reduce + xs)".len();
    let config = fixture.0.join("rules.edn");
    for (model, expected) in [
        ("", json!([])),
        (
            ":macro-body-after {example.wrapper/run 1}",
            json!([{
                "source":"parenox-lint",
                "code":"reduce-without-init",
                "severity":2,
                "range":{"start":{"line":1,"character":start},"end":{"line":1,"character":end}},
                "message":"Reduce called without an explicit initial value",
            }]),
        ),
    ] {
        fs::write(
            &config,
            format!("{{:rules {{:reduce-without-init :warning}} {model}}}"),
        )
        .unwrap();
        let messages = messages(
            &fixture,
            &["--lint-config", config.to_str().unwrap()],
            vec![open(&file, 1, &source)],
        );
        let published = notifications(&messages, &file);
        let lint: Vec<_> = published.last().unwrap()["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|finding| finding["source"] == "parenox-lint")
            .collect();
        assert_eq!(json!(lint), expected, "{model}");
    }
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn reader_findings_are_not_duplicated_when_the_checker_publishes_them() {
    let fixture = Fixture::new("lint reader");
    let invalid = uri(&fixture.0.join("src/invalid.cljc"));
    let unsupported = uri(&fixture.0.join("src/unsupported.clj"));
    let cljs = uri(&fixture.0.join("src/invalid.cljs"));
    let messages = messages(
        &fixture,
        &["--lint"],
        vec![
            open(&invalid, 1, "(ns invalid)\r\n(do)\r\n("),
            open(&unsupported, 1, "(ns unsupported)\n(do)\n#=42"),
            open(&cljs, 1, "(ns invalid)\n(do)\n("),
        ],
    );
    for (file, checker, lint) in [
        (invalid, "PNX9000", "reader-error"),
        (unsupported, "PNX9001", "reader-unsupported"),
    ] {
        let published = notifications(&messages, &file);
        assert_eq!(published.len(), 1, "{published:?}");
        let diagnostics = published[0]["diagnostics"].as_array().unwrap();
        assert!(diagnostics.iter().any(|d| d["code"] == checker));
        assert!(diagnostics.iter().any(|d| d["code"] == "empty-do"));
        assert!(diagnostics.iter().all(|d| d["code"] != lint));
    }
    let published = notifications(&messages, &cljs);
    let diagnostics = published[0]["diagnostics"].as_array().unwrap();
    assert!(diagnostics.iter().any(|d| d["source"] == "parenox-lint"
        && d["code"] == "reader-error"
        && d["severity"] == 1));
}

#[test]
fn invalid_explicit_lint_config_fails_before_starting_the_protocol() {
    let fixture = Fixture::new("lint invalid config");
    let config = fixture.0.join("bad-rules.edn");
    fs::write(&config, "{:rules {:empty-do :unknown}}").unwrap();
    let output = lsp_server_args(
        Path::new(env!("CARGO_BIN_EXE_parenox")),
        ["lsp", "--lint-config", config.to_str().unwrap()],
    )
    .wait_with_output()
    .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("bad-rules.edn:1:") && error.contains("rule level"),
        "{error}"
    );
}
