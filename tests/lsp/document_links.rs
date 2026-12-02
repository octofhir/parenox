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
        link(source, 2, "lib.tools", &tools),
    ]);
    assert_eq!(result(2), &links);
    assert!(result(3)["uri"].as_str().unwrap().starts_with("jar:file:"));
    assert_eq!(
        result(4),
        &json!([
            link(source, 0, "lib.tools", &tools),
            link(source, 2, "lib.tools", &tools),
        ])
    );
    assert_eq!(result(5), &links);
    assert_eq!(
        result(6),
        &json!([
            link(&updated, 0, "lib.tools", &tools),
            link(&updated, 2, "lib.tools", &tools),
        ])
    );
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

#[test]
fn document_links_keep_completed_namespaces_without_recovering_later_ones() {
    let fixture = Fixture::new("document link recovery scope");
    let provider = fixture.0.join("src/provider.clj");
    let jvm = fixture.0.join("src/jvm.clj");
    let portable = fixture.0.join("src/portable.cljc");
    fs::write(&provider, "(ns lib.provider)\n").unwrap();
    let source = concat!(
        "(comment (ns comment-data (:require ignored.before)))\n",
        "'(ns quoted (:require ignored.before))\n",
        "#_(ns discarded (:require ignored.before))\n",
        "(ns caller (:require ^:private [^:private lib.provider :as p]))\n",
        "(unfinished",
    );
    let before_error = format!(")\n{source}");
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&jvm, source),
        query(2, &jvm),
        open(&portable, source),
        query(3, &portable),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri(&portable),"version":2},"contentChanges":[{"text":before_error}]
        }}),
        query(4, &portable),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id| &responses.iter().find(|msg| msg["id"] == id).unwrap()["result"];
    let expected = json!([link(source, 3, "lib.provider", &provider)]);
    assert_eq!(result(2), &expected);
    assert_eq!(result(3), &expected);
    assert_eq!(result(4), &json!([]));
}

#[test]
fn document_links_follow_only_selected_direct_require_clauses() {
    let fixture = Fixture::new("conditional require clauses");
    let caller = fixture.0.join("src/caller.cljc");
    let common = fixture.0.join("src/common.cljc");
    let selected = fixture.0.join("src/selected.cljc");
    let spliced = fixture.0.join("src/spliced.clj");
    let ignored = fixture.0.join("src/ignored.clj");
    for (path, name) in [
        (&common, "lib.common"),
        (&selected, "lib.selected"),
        (&spliced, "lib.spliced"),
        (&ignored, "lib.ignored"),
    ] {
        fs::write(path, format!("(ns {name})\n")).unwrap();
    }
    let source = concat!(
        "(ns caller\r\n",
        "  (:require [lib.common])\r\n",
        "  #?(:cljs (:require [lib.selected :as from-js])\r\n",
        "     :default (:require [lib.selected :as from-jvm]))\r\n",
        "  #?@(:clj [(:require [lib.spliced]) (:use lib.ignored)]\r\n",
        "      :cljs [(:require [lib.ignored])]))\r\n",
        "'#?(:clj (:require [lib.ignored]))\r\n",
    );
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&caller, source),
        query(2, &caller),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = &responses.iter().find(|msg| msg["id"] == 2).unwrap()["result"];
    assert_eq!(
        result,
        &json!([
            link(source, 1, "lib.common", &common),
            link(source, 3, "lib.selected", &selected),
            link(source, 4, "lib.spliced", &spliced),
        ])
    );
}

#[test]
#[ignore = "requires the pinned Malli checkout in PARENOX_MALLI_PILOT"]
fn document_links_follow_a_whole_conditional_require_in_the_malli_pilot() {
    let pilot = PathBuf::from(std::env::var_os("PARENOX_MALLI_PILOT").unwrap());
    let fixture = Fixture::new("Malli conditional require clause");
    let src = fixture.0.join("src/malli");
    fs::create_dir_all(src.join("experimental")).unwrap();
    for name in ["dev.clj", "experimental.cljc"] {
        fs::copy(pilot.join("src/malli").join(name), src.join(name)).unwrap();
    }
    let path = pilot.join("test/malli/experimental/always_test.cljc");
    let caller = src.join("experimental/always_test.cljc");
    fs::copy(&path, &caller).unwrap();
    let original = fs::read_to_string(&path).unwrap();
    let source = original.replace('\n', "\r\n").replacen(
        "(:require [malli.dev])",
        "(:require #_\"🧪\" [malli.dev])",
        1,
    );
    let file = uri(&caller);
    let definition = |id, character| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/definition","params":{
            "textDocument":{"uri":file},"position":{"line":4,"character":character}
        }})
    };
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&caller, &source),
        query(2, &caller),
        definition(3, 24), // Inside the UTF-16 surrogate pair.
        definition(4, 28),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":2},"contentChanges":[{"range":{
                "start":{"line":4,"character":5},"end":{"line":4,"character":9}
            },"text":":cljs"}]
        }}),
        query(5, &caller),
        definition(6, 29), // Same physical require, but inactive in the JVM branch.
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id| &responses.iter().find(|msg| msg["id"] == id).unwrap()["result"];
    let neighbor = link(
        &source,
        3,
        "malli.experimental",
        &src.join("experimental.cljc"),
    );
    let provider = uri(&src.join("dev.clj"));
    assert_eq!(
        result(2),
        &json!([neighbor,{
            "target":provider,"range":{
                "start":{"line":4,"character":28},"end":{"line":4,"character":37}
            }
        }])
    );
    assert!(result(3).is_null());
    assert_eq!(result(4)["uri"], provider);
    assert_eq!(result(5), &json!([neighbor]));
    assert!(result(6).is_null());
    assert_eq!(fs::read_to_string(&caller).unwrap(), original);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
#[ignore = "set PARENOX_REWRITE_CLJ_SOURCE to extracted rewrite_clj/reader.cljc"]
fn document_links_follow_jvm_spliced_requires_in_the_rewrite_clj_pilot() {
    let pilot = PathBuf::from(std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").unwrap());
    let pilot = pilot.parent().unwrap();
    let fixture = Fixture::new("rewrite-clj conditional namespace links");
    let src = fixture.0.join("src/rewrite_clj");
    fs::create_dir_all(src.join("node")).unwrap();
    for name in ["node/coercer.cljc", "node/comment.cljc", "reader.cljc"] {
        fs::copy(pilot.join(name), src.join(name)).unwrap();
    }
    let caller = src.join("node/coercer.cljc");
    let provider = src.join("node/comment.cljc");
    let reader = src.join("reader.cljc");
    let original = fs::read_to_string(pilot.join("node/coercer.cljc")).unwrap();
    let source = original.replace('\n', "\r\n").replacen(
        "[[rewrite-clj.node.comment]",
        "[#_\"🧪\" [rewrite-clj.node.comment]",
        1,
    );
    let file = uri(&caller);
    let definition = |id, line, character| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/definition","params":{
            "textDocument":{"uri":file},"position":{"line":line,"character":character}
        }})
    };
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&caller, &source),
        query(2, &caller),
        definition(3, 11, 12), // Inside the UTF-16 surrogate pair.
        definition(4, 11, 16),
        definition(5, 30, 10), // Same namespace written in the inactive CLJS branch.
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":2},"contentChanges":[{"range":{
                "start":{"line":11,"character":16},"end":{"line":11,"character":40}
            },"text":"rewrite-clj.node.not-indexed"}]
        }}),
        query(6, &caller),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id| &responses.iter().find(|msg| msg["id"] == id).unwrap()["result"];
    let neighbor = link(&source, 47, "rewrite-clj.reader", &reader);
    assert_eq!(
        result(2),
        &json!([{
        "target":uri(&provider),"range":{
            "start":{"line":11,"character":16},"end":{"line":11,"character":40}
        }
    },neighbor])
    );
    assert!(result(3).is_null());
    assert_eq!(result(4)["uri"], uri(&provider));
    assert!(result(5).is_null());
    assert_eq!(result(6), &json!([neighbor]));
    assert_eq!(fs::read_to_string(&caller).unwrap(), original);
    assert_eq!(
        fs::read_to_string(pilot.join("node/coercer.cljc")).unwrap(),
        original
    );
}
