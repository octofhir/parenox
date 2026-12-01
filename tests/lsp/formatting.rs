use std::fs;
use std::process::Command;

use parenox_lsp::text::{Lines, Range};
use serde_json::json;

use super::{Fixture, transcript, uri};

#[test]
fn whole_document_formatting_adds_final_crlf_without_replacing_code() {
    let fixture = Fixture::new("precise eof formatting");
    let path = fixture.0.join("src/precise_eof.clj");
    let source = "(ns precise-eof)\r\n(str  \"🦊\"   :done)  ";
    fs::write(&path, source).unwrap();
    let file = uri(&path);
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/formatting","params":{
            "textDocument":{"uri":file},"options":{"tabSize":2,"insertSpaces":true}
        }}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let edits = messages.iter().find(|msg| msg["id"] == 2).unwrap()["result"]
        .as_array()
        .unwrap();
    let edit = |start, end, text| json!({"range":{"start":{"line":1,"character":start},"end":{"line":1,"character":end}},"newText":text});
    assert_eq!(
        edits,
        &[
            edit(5, 6, ""),
            edit(11, 13, ""),
            edit(19, 21, ""),
            edit(21, 21, "\r\n")
        ]
    );

    let lines = Lines::new(source);
    let mut formatted = source.to_owned();
    for edit in edits.iter().rev() {
        let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
        formatted.replace_range(
            lines.offset(range.start).unwrap()..lines.offset(range.end).unwrap(),
            edit["newText"].as_str().unwrap(),
        );
    }
    assert_eq!(formatted, "(ns precise-eof)\r\n(str \"🦊\" :done)\r\n");
    let cli = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&fixture.0)
        .arg("fmt")
        .arg(&path)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    assert_eq!(cli.stdout, formatted.as_bytes());
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}

#[test]
fn range_formatting_only_edits_changed_spaces_on_a_line() {
    let fixture = Fixture::new("precise formatting edits");
    let path = fixture.0.join("src/precise.clj");
    let source = "(str  \"🦊\"   {:a[1  2]}  :done)\r\n(def  unselected 1)\r\n";
    let file = uri(&path);
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/rangeFormatting","params":{
            "textDocument":{"uri":file},
            "range":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}},
            "options":{"tabSize":2,"insertSpaces":true}
        }}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let edits = messages.iter().find(|msg| msg["id"] == 2).unwrap()["result"]
        .as_array()
        .unwrap();
    let edit = |start, end, text| json!({"range":{"start":{"line":0,"character":start},"end":{"line":0,"character":end}},"newText":text});
    assert_eq!(
        edits,
        &[
            edit(5, 6, ""),
            edit(11, 13, ""),
            edit(16, 16, " "),
            edit(19, 20, ""),
            edit(24, 25, ""),
        ]
    );

    let lines = Lines::new(source);
    let mut formatted = source.to_owned();
    for edit in edits.iter().rev() {
        let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
        formatted.replace_range(
            lines.offset(range.start).unwrap()..lines.offset(range.end).unwrap(),
            edit["newText"].as_str().unwrap(),
        );
    }
    assert_eq!(
        formatted,
        "(str \"🦊\" {:a [1 2]} :done)\r\n(def  unselected 1)\r\n"
    );
}

#[test]
fn cli_and_lsp_apply_the_same_macro_body_indent_rule() {
    let fixture = Fixture::new("macro body formatting");
    let path = fixture.0.join("src/macro_body.cljc");
    let source = "(my/wrap \"🦊\"\r\n     :options\r\n           (str :body))\r\n";
    let expected = "(my/wrap \"🦊\"\r\n         :options\r\n    (str :body))\r\n";
    fs::write(&path, source).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        "{:format {:indent-width 4 :indent-rules {my/wrap {:body-after 2}}}}",
    )
    .unwrap();

    let cli = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&fixture.0)
        .arg("fmt")
        .arg(&path)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    assert_eq!(cli.stdout, expected.as_bytes());

    let file = uri(&path);
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/rangeFormatting","params":{
            "textDocument":{"uri":file},
            "range":{"start":{"line":1,"character":0},"end":{"line":3,"character":0}},
            "options":{"tabSize":2,"insertSpaces":true}
        }}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let response = &messages.iter().find(|msg| msg["id"] == 2).unwrap()["result"];
    assert_eq!(
        response,
        &json!([
            {"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":5}},"newText":"    "},
            {"range":{"start":{"line":2,"character":4},"end":{"line":2,"character":11}},"newText":""}
        ])
    );
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}

#[test]
fn rejects_invalid_macro_body_indent_rules() {
    let fixture = Fixture::new("invalid macro indent rules");
    let path = fixture.0.join("src/untouched.clj");
    fs::write(&path, "(my/wrap x y)\n").unwrap();
    for (rule, error) in [
        ("{:body-after -1}", ":body-after must be a non-negative"),
        ("{:body-after 1.5}", ":body-after must be a non-negative"),
        ("{:body-after 1 :unknown true}", "indent rules must be"),
    ] {
        fs::write(
            fixture.0.join("parenox.edn"),
            format!("{{:format {{:indent-rules {{my/wrap {rule}}}}}}}"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&fixture.0)
            .arg("fmt")
            .arg(&path)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(error),
            "{output:?}"
        );
    }
}

#[test]
fn cli_and_lsp_preserve_scratch_forms_when_enabled_in_the_project() {
    let fixture = Fixture::new("scratch form formatting");
    let path = fixture.0.join("src/scratch.clj");
    let ns = "(ns scratch)\r\n";
    let scratch = "(comment  \r\n\t(str   \"🦊\"  :ok))\r\n";
    let source = format!("{ns}{scratch}(def  a  1)\r\n");
    fs::write(&path, &source).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        "{:format {:preserve-comment-forms? true}}",
    )
    .unwrap();

    let cli = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&fixture.0)
        .arg("fmt")
        .arg(&path)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    assert_eq!(cli.stdout, format!("{ns}{scratch}(def a 1)\r\n").as_bytes());

    let file = uri(&path);
    let range = |id, start, end| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/rangeFormatting","params":{
            "textDocument":{"uri":file},
            "range":{"start":{"line":start,"character":0},"end":{"line":end,"character":0}},
            "options":{"tabSize":2,"insertSpaces":true}
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        range(2, 1, 3),
        range(3, 0, 4),
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let response = |id: i32| &messages.iter().find(|msg| msg["id"] == id).unwrap()["result"];
    assert_eq!(response(2), &json!([]));
    assert_eq!(
        response(3),
        &json!([
            {"range":{"start":{"line":3,"character":5},"end":{"line":3,"character":6}},"newText":""},
            {"range":{"start":{"line":3,"character":8},"end":{"line":3,"character":9}},"newText":""}
        ])
    );
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}

#[test]
fn cli_and_range_formatting_agree_on_a_configured_clojure_test_macro() {
    let fixture = Fixture::new("portable macro formatting");
    let path = fixture.0.join("src/macro_example.cljc");
    let source = include_str!("../fixtures/formatting_macro.cljc");
    fs::write(&path, source).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        "{:format {:indent-width 4 :indent-rules {clojure.test/testing :block}}}",
    )
    .unwrap();
    let cli = |options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&fixture.0)
            .arg("fmt")
            .args(options)
            .arg(&path)
            .output()
            .unwrap()
    };
    let output = cli(&[]);
    assert!(output.status.success(), "{output:?}");
    let formatted = String::from_utf8(output.stdout).unwrap();
    assert!(formatted.contains("\n    #?(:clj (clojure.test/is (= [1 2] [1 2]))"));
    assert!(formatted.contains(":cljs (clojure.test/is (= [3 4] [3 4]))"));
    for text in [
        ";; Keep the dropped form next to the checks.",
        "#_(clojure.test/is    false)",
    ] {
        assert!(formatted.contains(text), "{formatted}");
    }
    fs::write(&path, &formatted).unwrap();
    let checked = cli(&["--check"]);
    assert!(checked.status.success(), "{checked:?}");

    let file = uri(&path);
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/rangeFormatting","params":{
            "textDocument":{"uri":file},
            "range":{"start":{"line":2,"character":0},"end":{"line":7,"character":0}},
            "options":{"tabSize":2,"insertSpaces":true}
        }}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let edits = messages.iter().find(|message| message["id"] == 2).unwrap()["result"]
        .as_array()
        .unwrap();
    assert!(!edits.is_empty());
    let lines = Lines::new(source);
    let mut result = source.to_owned();
    for edit in edits.iter().rev() {
        let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
        let start = lines.offset(range.start).unwrap();
        let end = lines.offset(range.end).unwrap();
        result.replace_range(start..end, edit["newText"].as_str().unwrap());
    }
    assert_eq!(
        result,
        formatted.replace("(def unchanged 1)", "(def   unchanged  1)")
    );
    assert_eq!(fs::read_to_string(path).unwrap(), formatted);
}

#[test]
fn range_formatting_recovers_a_healthy_block_without_editing_broken_source() {
    let fixture = Fixture::new("recover range formatting");
    let path = fixture.0.join("src/recover_formatting.clj");
    let on_disk = "(ns recover-formatting)\n";
    fs::write(&path, on_disk).unwrap();
    let source = concat!(
        "(ns recover-formatting)\r\n",
        "(def  broken  {:key}) ; keep this line\r\n",
        "(defn  after [s]\r\n",
        "     (str  \"🦊\"  s))\r\n",
    );
    let file = uri(&path);
    let range = |id, start, end| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/rangeFormatting","params":{
            "textDocument":{"uri":file},
            "range":{"start":{"line":start,"character":0},"end":{"line":end,"character":0}},
            "options":{"tabSize":2,"insertSpaces":true}
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        range(2, 2, 4),
        range(3, 1, 4),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/formatting","params":{
            "textDocument":{"uri":file},"options":{"tabSize":2,"insertSpaces":true}
        }}),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let response =
        |id: i32| &messages.iter().find(|message| message["id"] == id).unwrap()["result"];
    let edits = response(2).as_array().unwrap();
    assert!(!edits.is_empty());
    assert_eq!(response(3), &json!([]));
    assert_eq!(response(4), &json!([]));

    let lines = Lines::new(source);
    let mut formatted = source.to_owned();
    for edit in edits.iter().rev() {
        let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
        assert!(range.start.line >= 2 && range.end.line < 4, "{edit}");
        formatted.replace_range(
            lines.offset(range.start).unwrap()..lines.offset(range.end).unwrap(),
            edit["newText"].as_str().unwrap(),
        );
    }
    assert_eq!(
        formatted,
        concat!(
            "(ns recover-formatting)\r\n",
            "(def  broken  {:key}) ; keep this line\r\n",
            "(defn after [s]\r\n",
            "  (str \"🦊\" s))\r\n",
        )
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), on_disk);

    fs::write(&path, source).unwrap();
    let cli = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&fixture.0)
        .args(["fmt", "--write"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(cli.status.code(), Some(1), "{cli:?}");
    assert!(String::from_utf8_lossy(&cli.stderr).contains("even number of forms"));
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}
