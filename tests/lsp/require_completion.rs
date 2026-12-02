use std::fs;
use std::path::PathBuf;

use parenox_lsp::text::{Lines, Range};
use serde_json::{Value, json};

use super::{Fixture, transcript, uri};

// The pipe marks the cursor, not a byte in the source.
fn complete_at(project: &str, file: &str, sources: &[&str]) -> Vec<Value> {
    let mut messages =
        vec![json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"rootUri":project}})];
    for (index, marked) in sources.iter().enumerate() {
        let version = index + 1;
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        let position = Lines::new(&source).position(cursor).unwrap();
        let message = if index == 0 {
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":file,"version":version,"languageId":"clojure","text":source}
            }})
        } else {
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":file,"version":version},"contentChanges":[{"text":source}]
            }})
        };
        messages.extend([
            message,
            json!({"jsonrpc":"2.0","id":version,"method":"textDocument/completion","params":{
                "textDocument":{"uri":file},"position":position
            }}),
        ]);
    }
    messages.extend([
        json!({"jsonrpc":"2.0","id":sources.len()+1,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let replies = transcript(&messages);
    (1..=sources.len())
        .map(|id| replies.iter().find(|msg| msg["id"] == id).unwrap()["result"].clone())
        .collect()
}

fn namespace_edit<'a>(completion: &'a Value, namespace: &str) -> Option<&'a Value> {
    completion["items"]
        .as_array()?
        .iter()
        .find(|item| item["label"] == namespace && item["kind"] == 9)
        .map(|item| &item["textEdit"])
}

fn apply_edit(marked: &str, edit: &Value) -> String {
    let mut source = marked.replacen('|', "", 1);
    let lines = Lines::new(&source);
    let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
    let bytes = lines.offset(range.start).unwrap()..lines.offset(range.end).unwrap();
    assert_eq!(bytes, marked.find('|').unwrap()..marked.find('|').unwrap());
    source.replace_range(bytes, edit["newText"].as_str().unwrap());
    source
}

#[test]
fn completes_an_empty_require_with_exact_crlf_utf16_insertion() {
    let fixture = Fixture::new("empty require completion");
    let path = fixture.0.join("src/caller.clj");
    let provider = "demo.provider";
    fs::write(fixture.0.join("src/provider.clj"), "(ns demo.provider)").unwrap();
    let sources = [
        ";; keep\r\n(ns caller \"🦊\" (:require [|",
        ";; keep\r\n(ns caller \"🦊\" (:require |",
        ";; keep\r\n(ns caller \"🦊\" (:require [|]))\r\n(def untouched 42)\r\n",
        "(ns caller (:require [demo.provider :as |]))",
        "(ns caller ( | :require))",
        "'(ns caller (:require [|]))",
        "#_(ns caller (:require |))",
        "(comment (ns caller (:require [|])))",
    ];
    let replies = complete_at(&uri(&fixture.0), &uri(&path), &sources);
    for (source, reply) in sources[..3].iter().zip(&replies) {
        let edit = namespace_edit(reply, provider).unwrap_or_else(|| panic!("{source}: {reply}"));
        assert_eq!(apply_edit(source, edit), source.replacen('|', provider, 1));
    }
    let point = json!({"line":1, "character":27});
    assert_eq!(
        namespace_edit(&replies[0], provider).unwrap(),
        &json!({"range":{"start":point,"end":point},"newText":provider})
    );
    for (source, reply) in sources[3..].iter().zip(&replies[3..]) {
        assert!(
            namespace_edit(reply, provider).is_none(),
            "{source}: {reply}"
        );
    }
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout"]
fn completes_a_namespace_in_the_pinned_clojure_lsp_require() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from);
    let project = project.canonicalize().unwrap();
    let path = project.join("lib/src/clojure_lsp/feature/signature_help.clj");
    let original = fs::read_to_string(&path).unwrap();
    let namespace = "clojure-lsp.feature.file-management";
    let prefix = original.split_once(namespace).unwrap().0;
    let open = format!("{prefix}|");
    let closed = original.replacen(namespace, "|", 1);
    let replies = complete_at(&uri(&project), &uri(&path), &[&open, &closed]);
    let edit = namespace_edit(&replies[0], namespace).unwrap_or_else(|| panic!("{}", replies[0]));
    assert_eq!(apply_edit(&open, edit), format!("{prefix}{namespace}"));
    let edit = namespace_edit(&replies[1], namespace).unwrap();
    assert_eq!(apply_edit(&closed, edit), original);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}
