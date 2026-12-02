use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::hint::black_box;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::ChildStdin;
use std::time::Instant;

use parenox::reader;
use parenox_lsp::text::{Lines, Position};
use serde_json::{Value, json};

use super::{Fixture, latencies, lsp_server_with, read_message, send_message, transcript, uri};

#[test]
fn completion_uses_the_cst_of_the_current_unsaved_snapshot() {
    let fixture = Fixture::new("cached completion");
    let targets = fixture.0.join("src/lib");
    fs::create_dir(&targets).unwrap();
    fs::write(
        targets.join("targets.clj"),
        "(ns lib.targets) (defn parse [x] x)",
    )
    .unwrap();
    let file = uri(&fixture.0.join("src/editor_completion.clj"));
    let original = "(ns editor-completion (:require [lib.targets :as t]))\r\n(str \"🦊\" (t/par))";
    let change = |version, start, end, text| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":version},"contentChanges":[{
                "range":{"start":{"line":1,"character":start},"end":{"line":1,"character":end}},
                "text":text
            }]
        }})
    };
    let request = |id, character| complete(id, &file, Position { line: 1, character });
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":original}
        }}),
        request(2, 16),
        change(2, 10, 10, "#_"),
        request(3, 18),
        change(3, 10, 12, ""),
        request(4, 16),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id| &messages.iter().find(|msg| msg["id"] == id).unwrap()["result"];
    assert_eq!(
        result(2)["items"][0]["textEdit"],
        json!({"range":{"start":{"line":1,"character":11},"end":{"line":1,"character":16}},"newText":"t/parse"})
    );
    assert_eq!(result(3), &Value::Null);
    assert_eq!(result(4), result(2));
}

#[test]
#[ignore = "measures completion on the pinned Clojure LSP checkout"]
fn clojure_lsp_pilot_completion_latency() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from)
        .canonicalize()
        .unwrap();
    let binary = std::env::var_os("PARENOX_LSP_BINARY").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_parenox")),
        PathBuf::from,
    );
    let path = project.join("lib/src/clojure_lsp/refactor/transform.clj");
    let original = fs::read_to_string(&path).unwrap();
    let symbol = "edit/to-top-or-subzip-top";
    let start = original.rfind(&format!("{symbol} loc)]")).unwrap();
    let prefix = &original[..start + symbol.len() - 2];
    let lines = Lines::new(prefix);
    let range_start = lines.position(start).unwrap();
    let shorter = lines.position(prefix.len()).unwrap();
    let longer = Position {
        character: shorter.character + 1,
        ..shorter
    };
    let file = uri(&path);
    let mut child = lsp_server_with(&binary);
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut diagnostics = DefaultHasher::new();
    let mut exchange = |input: &mut ChildStdin, message: Value| {
        let started = Instant::now();
        send_message(input, &message);
        loop {
            let reply = read_message(&mut output).unwrap();
            if reply["id"] == message["id"] {
                return (reply["result"].clone(), started.elapsed().as_micros());
            }
            if reply["method"] == "textDocument/publishDiagnostics" {
                reply["params"].to_string().hash(&mut diagnostics);
            }
        }
    };
    exchange(
        &mut input,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&project)}}),
    );
    let mut fresh = Vec::new();
    let mut warm = Vec::new();
    let mut results = DefaultHasher::new();
    for version in 1..=80 {
        let id = version * 4;
        let (position, previous, text) = if version % 2 == 0 {
            (longer, shorter, "o")
        } else {
            (shorter, longer, "")
        };
        let notification = if version == 1 {
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":file,"version":version,"languageId":"clojure","text":prefix}
            }})
        } else {
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":file,"version":version},"contentChanges":[{
                    "range":{"start":shorter,"end":previous},"text":text
                }]
            }})
        };
        send_message(&mut input, &notification);
        // Wait for checking, but do not warm any editor syntax request.
        exchange(
            &mut input,
            json!({"jsonrpc":"2.0","id":id,"method":"clojure/serverInfo/raw","params":{}}),
        );
        let (result, elapsed) = exchange(&mut input, complete(id + 1, &file, position));
        fresh.push(elapsed);
        let items = result["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["label"], symbol);
        assert_eq!(
            items[0]["textEdit"],
            json!({"range":{"start":range_start,"end":position},"newText":symbol})
        );
        result.to_string().hash(&mut results);
        let (repeated, elapsed) = exchange(&mut input, complete(id + 2, &file, position));
        assert_eq!(result, repeated);
        warm.push(elapsed);
    }
    exchange(
        &mut input,
        json!({"jsonrpc":"2.0","id":400,"method":"shutdown"}),
    );
    send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(fs::read_to_string(path).unwrap(), original);

    let parse: Vec<_> = (0..80)
        .map(|_| {
            let started = Instant::now();
            drop(black_box(reader::parse(black_box(prefix))));
            started.elapsed().as_micros()
        })
        .collect();
    println!(
        "{}",
        json!({
            "binary":binary, "source_bytes":prefix.len(), "line":shorter.line + 1,
            "fresh_completion_us":latencies(fresh), "warm_completion_us":latencies(warm),
            "separate_parse_us":latencies(parse),
            "result_hash":results.finish(), "diagnostics_hash":diagnostics.finish()
        })
    );
}

fn complete(id: usize, file: &str, position: Position) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/completion","params":{
        "textDocument":{"uri":file},"position":position
    }})
}
