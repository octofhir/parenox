use super::*;
use zip::{ZipWriter, write::SimpleFileOptions};

fn open(path: &Path, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
        "uri":uri(path),"version":1,"languageId":"clojure","text":text
    }}})
}

fn query(id: i32, path: &Path) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/documentLink","params":{
        "textDocument":{"uri":uri(path)}
    }})
}

fn position(source: &str, line: usize, name: &str) -> usize {
    let text = source.lines().nth(line).unwrap();
    text[..text.find(name).unwrap()].encode_utf16().count()
}

fn link(source: &str, line: usize, name: &str, target: &Path) -> Value {
    let start = position(source, line, name);
    let end = start + name.encode_utf16().count();
    json!({"target":uri(target),"range":{
        "start":{"line":line,"character":start},"end":{"line":line,"character":end}
    }})
}

#[test]
fn document_links_follow_unique_local_sources_and_unsaved_edits() {
    let fixture = Fixture::new("document links");
    let caller = fixture.0.join("src/caller.cljc");
    let catalog = fixture.0.join("src/catalog file.cljc");
    let tools = fixture.0.join("src/tools.clj");
    let other = fixture.0.join("src/other.clj");
    let source = concat!(
        "(ns caller \"🦊\" (:require lib.catalog [lib.tools :as tools]\r\n",
        "  #_[lib.catalog :as discarded]\r\n",
        "  #?(:clj [lib.tools :as active] :cljs [lib.catalog :as inactive])\r\n",
        "  (lib catalog) [lib tools] [lib.unknown] [lib.archive :as remote])\r\n",
        "  (:use lib.tools))\r\n",
        "'(ns quoted (:require lib.tools))\r\n",
        "#_(ns discarded (:require lib.catalog))\r\n",
        "(def data '(:require lib.tools))\r\n",
    );
    for (path, text) in [
        (&caller, source),
        (&catalog, "(ns lib.catalog)\n"),
        (&tools, "(ns lib.tools)\n"),
        (&other, "(ns lib.other)\n"),
    ] {
        fs::write(path, text).unwrap();
    }
    let mut archive = ZipWriter::new(fs::File::create(fixture.0.join("deps.jar")).unwrap());
    archive
        .start_file("lib/archive.clj", SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"(ns lib.archive)\n").unwrap();
    archive.finish().unwrap();
    fs::write(
        fixture.0.join("deps.edn"),
        r#"{:paths ["src"] :deps {test/external {:local/root "deps.jar"}}
            :aliases {:test {:extra-paths ["test"]}}}"#,
    )
    .unwrap();

    let updated = source.replacen("lib.catalog", "lib.missing-on-edit", 1);
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&caller, source),
        query(2, &caller),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/definition","params":{
            "textDocument":{"uri":uri(&caller)},
            "position":{"line":3,"character":position(source, 3, "lib.archive")}
        }}),
        open(&other, "(ns lib.catalog)\n"),
        query(4, &caller),
        json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{
            "textDocument":{"uri":uri(&other)}
        }}),
        query(5, &caller),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri(&caller),"version":2},"contentChanges":[{"text":updated}]
        }}),
        query(6, &caller),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id: i32| {
        let response = responses.iter().find(|msg| msg["id"] == id).unwrap();
        assert!(response["error"].is_null(), "{response}");
        &response["result"]
    };
    assert_eq!(
        result(1)["capabilities"]["documentLinkProvider"],
        json!({"resolveProvider":false})
    );
    let links = json!([
        link(source, 0, "lib.catalog", &catalog),
        link(source, 0, "lib.tools", &tools),
    ]);
    assert_eq!(result(2), &links);
    assert!(result(3)["uri"].as_str().unwrap().starts_with("jar:file:"));
    assert_eq!(result(4), &json!([link(source, 0, "lib.tools", &tools)]));
    assert_eq!(result(5), &links);
    assert_eq!(result(6), &json!([link(&updated, 0, "lib.tools", &tools)]));
    assert_eq!(fs::read_to_string(caller).unwrap(), source);
}

#[test]
fn document_links_ignore_non_jvm_buffers_and_quoted_or_discarded_namespaces() {
    let fixture = Fixture::new("document link scope");
    let provider = fixture.0.join("src/provider.clj");
    let jvm = fixture.0.join("src/caller.clj");
    let js = fixture.0.join("src/caller.cljs");
    let data = fixture.0.join("src/data.edn");
    fs::write(&provider, "(ns lib.provider)\n").unwrap();
    let source = concat!(
        "'(ns quoted (:require lib.provider))\n",
        "#_(ns discarded (:require lib.provider))\n",
        "(clojure.core/ns caller (:require [lib.provider :as p]))\n",
    );
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&jvm, source),
        open(&js, "(ns caller (:require [lib.provider :as p]))\n"),
        open(&data, "(ns caller (:require lib.provider))\n"),
        query(2, &jvm),
        query(3, &js),
        query(4, &data),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id: i32| &responses.iter().find(|msg| msg["id"] == id).unwrap()["result"];
    assert_eq!(
        result(2),
        &json!([link(source, 2, "lib.provider", &provider)])
    );
    assert_eq!(result(3), &json!([]));
    assert_eq!(result(4), &json!([]));
}
