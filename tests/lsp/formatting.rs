use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{ChildStdin, Command};
use std::time::Instant;

use parenox_lsp::text::{Lines, Range};
use serde_json::{Value, json};

use super::{Fixture, latencies, lsp_server_with, read_message, send_message, transcript, uri};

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

#[test]
fn enter_indents_only_the_current_line_in_an_incomplete_crlf_buffer() {
    let fixture = Fixture::new("on type");
    let path = fixture.0.join("src/on_type.clj");
    let file = uri(&path);
    let before = concat!(
        "(ns on-type)\r\n",
        "(defn f []\r\n",
        "    (str \"🦊\" (my/wrap :opts",
    );
    let after = "  \t:body   (str  \"🐙\")\r\n (finish  :now)\r\n";
    let on_disk = format!("{before}{after})))\r\n");
    fs::write(&path, &on_disk).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        "{:format {:indent-width 4 :indent-rules {my/wrap {:body-after 1}}}}",
    )
    .unwrap();

    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":format!("{before}{after}")}
        }}),
        // The astral character before the split occupies two UTF-16 code units.
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":2},
            "contentChanges":[{"range":{
                "start":{"line":2,"character":28},"end":{"line":2,"character":28}
            },"text":"\r\n"}]
        }}),
        on_type(2, &file, 3, 3, "\n"),
        on_type(3, &file, 3, 19, "\n"), // Within the emoji's surrogate pair.
        on_type(4, &file, 3, 99, "\n"),
        on_type(5, &file, 3, 3, ")"),
        json!({"jsonrpc":"2.0","id":6,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    assert_eq!(
        response(&messages, 1)["capabilities"]["documentOnTypeFormattingProvider"],
        json!({"firstTriggerCharacter":"\n"})
    );
    let indent = " ".repeat(17);
    let edits = response(&messages, 2).as_array().unwrap();
    assert_eq!(
        edits,
        &[
            json!({"range":{"start":{"line":3,"character":0},"end":{"line":3,"character":3}},"newText":indent})
        ]
    );
    for id in 3..=5 {
        assert_eq!(response(&messages, id), &json!([]));
    }

    let source = format!("{before}\r\n{after}");
    let range = serde_json::from_value(edits[0]["range"].clone()).unwrap();
    let mut formatted = source.clone();
    formatted.replace_range(
        Lines::new(&source).byte_range(range).unwrap(),
        edits[0]["newText"].as_str().unwrap(),
    );
    assert_eq!(formatted, format!("{before}\r\n{indent}{}", &after[3..]));
    assert_eq!(fs::read_to_string(&path).unwrap(), on_disk);

    // Completing the delimiters lets the CLI prove the same indentation on
    // this line; it may additionally normalize the spacing between forms.
    fs::write(&path, format!("{source})))\r\n")).unwrap();
    let cli = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&fixture.0)
        .arg("fmt")
        .arg(&path)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    let cli_text = String::from_utf8(cli.stdout).unwrap();
    assert_eq!(
        cli_text.lines().nth(3).unwrap(),
        format!("{indent}:body (str \"🐙\")")
    );
}

#[test]
fn enter_declines_ambiguous_contexts_and_leaves_existing_indent() {
    let fixture = Fixture::new("on type ambiguous");
    let file = uri(&fixture.0.join("src/ambiguous.clj"));
    fs::write(
        fixture.0.join("parenox.edn"),
        "{:format {:preserve-comment-forms? true}}",
    )
    .unwrap();
    let sources = [
        "(str \"unfinished\n    ",
        "(str \"multiline\n    text\")",
        "(str #\"multi\n    line\")",
        "(let [x 1)\n    x",
        "(list #_(f\n    :untouched) x)",
        "(comment\n    :untouched",
        "(list '\n    x)",
        "(defn f []\n  ",
        "(list {:x}\n    :body",
        "(ns untouched)\r \n",
    ];
    let mut requests = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":""}
        }}),
    ];
    for (i, source) in sources.iter().enumerate() {
        requests.push(
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":file,"version":i + 2},"contentChanges":[{"text":source}]
            }}),
        );
        requests.push(on_type(i + 2, &file, 1, 0, "\n"));
    }
    requests.push(json!({"jsonrpc":"2.0","id":100,"method":"shutdown"}));
    requests.push(json!({"jsonrpc":"2.0","method":"exit"}));
    let messages = transcript(&requests);
    for (i, source) in sources.iter().enumerate() {
        assert_eq!(response(&messages, i + 2), &json!([]), "{source:?}");
    }
}

#[test]
fn shared_editor_syntax_changes_only_after_an_accepted_edit() {
    let fixture = Fixture::new("editor snapshot");
    let file = uri(&fixture.0.join("src/syntax_snapshot.clj"));
    let source = "(ns syntax-snapshot)\r\n(str \"🦊\"\r\n\t";
    let replace_head = |name, end| json!({"range":{"start":{"line":1,"character":1},"end":{"line":1,"character":end}},"text":name});
    let change = |version, changes: Vec<Value>| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":version},"contentChanges":changes
        }})
    };
    let select = |id| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/selectionRange","params":{
            "textDocument":{"uri":file},"positions":[{"line":1,"character":2}]
        }})
    };
    let format = |id| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/formatting","params":{
            "textDocument":{"uri":file},"options":{"tabSize":2,"insertSpaces":true}
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        select(2),
        on_type(3, &file, 2, 1, "\n"),
        format(4),
        change(
            2,
            vec![
                replace_head("when", 4),
                json!({"range":{"start":{"line":9,"character":0},"end":{"line":9,"character":0}},"text":"]"}),
            ],
        ),
        on_type(5, &file, 2, 1, "\n"),
        change(2, vec![replace_head("when", 4)]),
        on_type(6, &file, 2, 1, "\n"),
        select(7),
        change(1, vec![replace_head("str", 5)]),
        on_type(8, &file, 2, 1, "\n"),
        change(
            3,
            vec![json!({"text":"(ns syntax-snapshot)\r\n(when  true\r\n\t(str  :ok))\r\n"})],
        ),
        format(9),
        json!({"jsonrpc":"2.0","id":10,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    assert_eq!(response(&messages, 2)[0]["range"]["end"]["character"], 4);
    assert_eq!(response(&messages, 3)[0]["newText"], "     ");
    assert_eq!(response(&messages, 4), &json!([]));
    assert_eq!(response(&messages, 5), response(&messages, 3));
    assert_eq!(response(&messages, 6)[0]["newText"], "  ");
    assert_eq!(response(&messages, 7)[0]["range"]["end"]["character"], 5);
    assert_eq!(response(&messages, 8), response(&messages, 6));
    assert_eq!(
        response(&messages, 9),
        &json!([
            {"range":{"start":{"line":1,"character":6},"end":{"line":1,"character":7}},"newText":""},
            {"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":1}},"newText":"  "},
            {"range":{"start":{"line":2,"character":6},"end":{"line":2,"character":7}},"newText":""}
        ])
    );
}

#[test]
fn formatting_preserves_reader_conditionals_even_if_analysis_rejects_them() {
    let fixture = Fixture::new("editor conditional syntax");
    let file = uri(&fixture.0.join("src/conditional.clj"));
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":"(ns conditional)\r\n(def x #?(:clj  true :cljs false))\r\n"}
        }}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/formatting","params":{
            "textDocument":{"uri":file},"options":{"tabSize":2,"insertSpaces":true}
        }}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    assert!(messages.iter().any(|message| {
        message["method"] == "textDocument/publishDiagnostics"
            && message["params"]["diagnostics"]
                .as_array()
                .is_some_and(|diagnostics| {
                    diagnostics.iter().any(|d| {
                        d["message"]
                            .as_str()
                            .is_some_and(|text| text.contains("Reader conditionals require .cljc"))
                    })
                })
    }));
    assert_eq!(
        response(&messages, 2),
        &json!([{"range":{"start":{"line":1,"character":15},"end":{"line":1,"character":16}},"newText":""}])
    );
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn enter_indents_an_unclosed_form_in_the_clojure_lsp_pilot() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from);
    let project = project.canonicalize().unwrap();
    let path = project.join("lib/src/clojure_lsp/source_paths.clj");
    let source = fs::read_to_string(&path).unwrap();
    let file = uri(&path);
    let target = source.find("    (->> (vec deps)").unwrap();
    let position = Lines::new(&source).position(target - 1).unwrap();
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&project)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":&source[..target - 1]}
        }}),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":2},
            "contentChanges":[{"range":{"start":position,"end":position},"text":"\n"}]
        }}),
        on_type(2, &file, position.line + 1, 0, "\n"),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let edit = &response(&messages, 2)[0];
    let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
    assert_eq!(Lines::new(&source).byte_range(range), Some(target..target));
    assert_eq!(edit["newText"], &source[target..target + 4]);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn enter_indents_an_unclosed_syntax_quote_in_the_clojure_lsp_pilot() {
    check_enter_inside_unclosed_prefix_in_pilot("parser.clj", "  `(do", 11, "    ");
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn enter_indents_an_unclosed_namespaced_map_in_the_clojure_lsp_pilot() {
    check_enter_inside_unclosed_prefix_in_pilot(
        "feature/completion_lib.clj",
        "        #:dep{:type :version",
        33,
        "              ",
    );
}

#[test]
#[ignore = "set PARENOX_REWRITE_CLJ_SOURCE to extracted rewrite_clj/reader.cljc"]
fn enter_indents_after_a_reader_conditional_branch_in_the_rewrite_clj_pilot() {
    let path = PathBuf::from(std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").unwrap())
        .with_file_name("interop.cljc");
    check_enter_inside_unclosed_prefix(&path, "  #?(:clj (Long/parseLong s)", 33, "     ");
}

#[test]
#[ignore = "set PARENOX_REWRITE_CLJ_SOURCE to extracted rewrite_clj/reader.cljc"]
fn enter_indents_after_a_splicing_reader_conditional_branch_in_the_rewrite_clj_pilot() {
    let path = PathBuf::from(std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").unwrap())
        .with_file_name("node")
        .join("coercer.cljc");
    check_enter_inside_unclosed_prefix(
        &path,
        "        [rewrite-clj.parser.impl :as pimpl]]",
        49,
        "       ",
    );
}

fn check_enter_inside_unclosed_prefix_in_pilot(
    relative: &str,
    opening_line: &str,
    split_column: usize,
    indent: &str,
) {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from);
    let path = project.join("lib/src/clojure_lsp").join(relative);
    check_enter_inside_unclosed_prefix(&path, opening_line, split_column, indent);
}

fn check_enter_inside_unclosed_prefix(
    path: &std::path::Path,
    opening_line: &str,
    split_column: usize,
    indent: &str,
) {
    let original = fs::read_to_string(path).unwrap();
    let filename = path.file_name().unwrap();
    let fixture = Fixture::new(filename.to_str().unwrap());
    let buffer = fixture.0.join("src").join(filename);
    fs::write(&buffer, &original).unwrap();
    let file = uri(&buffer);

    // Simulate typing up to the start of the form. The comment puts an
    // astral character immediately before the Enter position.
    let start = original.find(&format!("\n{opening_line}\n")).unwrap() + 1;
    let prefix = format!(
        "{} ; 🧪",
        original[..start + opening_line.len()].replace('\n', "\r\n")
    );
    let before = format!("{prefix}\t");
    let line = before.lines().count() - 1;
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":before}
        }}),
        on_type(2, &file, line, split_column - 1, "\n"), // Between the emoji's UTF-16 surrogates.
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":2},
            "contentChanges":[{"range":{
                "start":{"line":line,"character":split_column},"end":{"line":line,"character":split_column}
            },"text":"\r\n"}]
        }}),
        on_type(3, &file, line + 1, 1, "\n"),
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    assert_eq!(response(&messages, 2), &json!([]));
    let edits = response(&messages, 3);
    assert_eq!(
        edits,
        &json!([{"range":{
        "start":{"line":line + 1,"character":0},"end":{"line":line + 1,"character":1}
        },"newText":indent}])
    );
    let mut after = format!("{prefix}\r\n\t");
    let range = serde_json::from_value(edits[0]["range"].clone()).unwrap();
    after.replace_range(
        Lines::new(&after).byte_range(range).unwrap(),
        edits[0]["newText"].as_str().unwrap(),
    );
    assert_eq!(after, format!("{prefix}\r\n{indent}"));
    assert_eq!(fs::read_to_string(&buffer).unwrap(), original);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn enter_indents_past_an_isolated_reader_error_in_the_clojure_lsp_pilot() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from);
    let path = project.join("lib/src/clojure_lsp/source_paths.clj");
    let original = fs::read_to_string(&path).unwrap();
    let fixture = Fixture::new("recover Enter in real source");
    fs::write(
        fixture.0.join("parenox.edn"),
        "{:format {:indent-rules {->> :align}}}",
    )
    .unwrap();
    let buffer = fixture.0.join("src/source_paths.clj");
    fs::write(&buffer, &original).unwrap();
    let file = uri(&buffer);

    let before = original
        .replace('\n', "\r\n")
        .replacen(
            "(defn ^:private extract-local-roots",
            "(def broken {:key})\r\n\r\n(defn ^:private extract-local-roots",
            1,
        )
        .replacen("(vec deps)\r\n         (map", "(vec deps) ;; 🦊\t(map", 1);
    let split = before.find("\t(map").unwrap();
    let line = before[..split].bytes().filter(|&b| b == b'\n').count();
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":before}
        }}),
        // The emoji at the end of the comment occupies two UTF-16 units.
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":2},
            "contentChanges":[{"range":{
                "start":{"line":line,"character":25},"end":{"line":line,"character":25}
            },"text":"\r\n"}]
        }}),
        on_type(2, &file, line + 1, 1, "\n"),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    let edits = response(&messages, 2);
    assert_eq!(
        edits,
        &json!([{"range":{"start":{"line":line + 1,"character":0},"end":{"line":line + 1,"character":1}},"newText":"         "}])
    );
    let mut after = format!("{}\r\n{}", &before[..split], &before[split..]);
    let range = serde_json::from_value(edits[0]["range"].clone()).unwrap();
    after.replace_range(
        Lines::new(&after).byte_range(range).unwrap(),
        edits[0]["newText"].as_str().unwrap(),
    );
    let intact = original
        .replace('\n', "\r\n")
        .replacen("(vec deps)\r\n", "(vec deps) ;; 🦊\r\n", 1)
        .replacen(
            "(defn ^:private extract-local-roots",
            "(def broken {:key})\r\n\r\n(defn ^:private extract-local-roots",
            1,
        );
    assert_eq!(after, intact);
    assert_eq!(fs::read_to_string(&buffer).unwrap(), original);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn range_formatting_aligns_an_unquoted_call_in_the_clojure_lsp_pilot() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from);
    let path = project.join("lib/test/clojure_lsp/feature/restructure_keys_test.clj");
    let original = fs::read_to_string(&path).unwrap();
    let fixture = Fixture::new("unquote range formatting");
    let buffer = fixture.0.join("src/restructure_keys_test.clj");
    fs::write(&buffer, &original).unwrap();
    let file = uri(&buffer);
    let source = original.replace('\n', "\r\n").replacen(
        "              original-codes)))\r\n",
        "                original-codes))) ; 🧪\r\n",
        1,
    );
    let range = |id, character| {
        let position = json!({"line":34,"character":character});
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/rangeFormatting","params":{
            "textDocument":{"uri":file},
            "range":{"start":position,"end":position},
            "options":{"tabSize":2,"insertSpaces":true}
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
        range(2, 37), // Inside the emoji's UTF-16 surrogate pair.
        range(3, 38), // At the end of the comment.
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    assert_eq!(response(&messages, 2), &json!([]));
    let edits = response(&messages, 3);
    assert_eq!(
        edits,
        &json!([{"range":{"start":{"line":34,"character":14},"end":{"line":34,"character":16}},"newText":""}])
    );
    let mut formatted = source.clone();
    let range = serde_json::from_value(edits[0]["range"].clone()).unwrap();
    formatted.replace_range(
        Lines::new(&source).byte_range(range).unwrap(),
        edits[0]["newText"].as_str().unwrap(),
    );
    assert_eq!(
        formatted,
        original.replace('\n', "\r\n").replacen(
            "              original-codes)))\r\n",
            "              original-codes))) ; 🧪\r\n",
            1,
        )
    );
    assert_eq!(fs::read_to_string(&buffer).unwrap(), original);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
#[ignore = "measures Enter and selection on the pinned Clojure LSP checkout"]
fn clojure_lsp_pilot_syntax_latency() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from)
        .canonicalize()
        .unwrap();
    let binary = std::env::var_os("PARENOX_LSP_BINARY").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_parenox")),
        PathBuf::from,
    );
    let path = project.join("lib/src/clojure_lsp/refactor/transform.clj");
    let source = fs::read_to_string(&path).unwrap();
    let file = uri(&path);
    let end = source.rfind("    (concat [(if maybe-refer").unwrap();
    let prefix = &source[..end];
    let lines = Lines::new(prefix);
    let last = lines.position(end).unwrap();
    let caret = lines
        .position(prefix.rfind("(edit/to-top-or-subzip-top loc)").unwrap() + 2)
        .unwrap();

    let mut child = lsp_server_with(&binary);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut diagnostics = DefaultHasher::new();
    let mut exchange = |input: &mut ChildStdin, message: Value| {
        let started = Instant::now();
        send_message(input, &message);
        loop {
            let response = read_message(&mut output).unwrap();
            if response["id"] == message["id"] {
                return (response["result"].clone(), started.elapsed().as_micros());
            }
            if response["method"] == "textDocument/publishDiagnostics" {
                response["params"].to_string().hash(&mut diagnostics);
            }
        }
    };
    exchange(
        &mut input,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&project)}}),
    );
    let mut edit_round_trip = Vec::new();
    let mut fresh_enter = Vec::new();
    let mut fresh_select = Vec::new();
    let mut warm_select = Vec::new();
    let mut warm_enter = Vec::new();
    let mut results = DefaultHasher::new();
    for version in 1..=80 {
        let tabs = version % 2;
        let selection_first = (version / 2) % 2 == 1;
        let text = "\t".repeat(tabs);
        let id = version * 4;
        let change = if version == 1 {
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":file,"version":version,"languageId":"clojure","text":format!("{prefix}{text}")}
            }})
        } else {
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":file,"version":version},"contentChanges":[{
                    "range":{"start":last,"end":{"line":last.line,"character":1 - tabs}},"text":text
                }]
            }})
        };
        let started = Instant::now();
        send_message(&mut input, &change);
        // Wait for didChange without sending any editor syntax request.
        exchange(
            &mut input,
            json!({"jsonrpc":"2.0","id":id,"method":"clojure/serverInfo/raw","params":{}}),
        );
        if version > 1 {
            edit_round_trip.push(started.elapsed().as_micros());
        }
        let select = || {
            json!({"jsonrpc":"2.0","id":id + 2,"method":"textDocument/selectionRange","params":{
                "textDocument":{"uri":file},"positions":[caret]
            }})
        };
        let mut record_selection = |selection: Value| {
            assert_eq!(selection[0]["range"]["start"]["line"], caret.line);
            assert!(selection[0]["parent"].is_object());
            selection.to_string().hash(&mut results);
        };
        if selection_first {
            let (selection, elapsed) = exchange(&mut input, select());
            record_selection(selection);
            fresh_select.push(elapsed);
        }
        let (edit, elapsed) = exchange(&mut input, on_type(id + 1, &file, last.line, tabs, "\n"));
        assert_eq!(
            edit,
            json!([{"range":{"start":last,"end":{"line":last.line,"character":tabs}},"newText":"    "}])
        );
        if !selection_first {
            fresh_enter.push(elapsed);
        }
        for sample in 0..4 {
            let (selection, elapsed) = exchange(&mut input, select());
            record_selection(selection);
            warm_select.push(elapsed);
            let (repeated, elapsed) =
                exchange(&mut input, on_type(id + 3, &file, last.line, tabs, "\n"));
            assert_eq!(repeated, edit, "version {version}, sample {sample}");
            warm_enter.push(elapsed);
        }
        edit.to_string().hash(&mut results);
    }
    exchange(
        &mut input,
        json!({"jsonrpc":"2.0","id":1000,"method":"shutdown"}),
    );
    send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(fs::read_to_string(path).unwrap(), source);
    println!(
        "{}",
        json!({
            "binary":binary, "source_bytes":prefix.len(),
            "edit_round_trip_us":latencies(edit_round_trip),
            "fresh_enter_us":latencies(fresh_enter), "fresh_selection_us":latencies(fresh_select),
            "warm_selection_us":latencies(warm_select), "warm_enter_us":latencies(warm_enter),
            "result_hash":results.finish(), "diagnostics_hash":diagnostics.finish()
        })
    );
}

fn on_type(id: usize, file: &str, line: usize, character: usize, ch: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/onTypeFormatting","params":{
        "textDocument":{"uri":file},"position":{"line":line,"character":character},"ch":ch,
        "options":{"tabSize":2,"insertSpaces":true}
    }})
}

fn response(messages: &[Value], id: usize) -> &Value {
    &messages.iter().find(|msg| msg["id"] == id).unwrap()["result"]
}
