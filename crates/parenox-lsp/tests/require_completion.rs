use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use parenox_analysis::{Session, Source, reader};
use parenox_lsp::completion::{CompletionPosition, DependencyCompletions, complete};
use parenox_lsp::text::Lines;
use serde_json::{Value, json};

fn complete_from(cursor: &str) -> Option<Value> {
    let offset = cursor.find('|').unwrap();
    let source = cursor.replacen('|', "", 1);
    let sources = [
        Source {
            path: "app.clj",
            source: &source,
        },
        Source {
            path: "my/app.clj",
            source: "(ns my.app) (defn hello [] nil) (defn world [] nil) (defn- hello-private [] nil)",
        },
        Source {
            path: "my/application.cljc",
            source: "(ns my.application)",
        },
    ];
    complete_in(sources[0], offset, &sources)
}

fn complete_in(document: Source<'_>, offset: usize, sources: &[Source<'_>]) -> Option<Value> {
    let mut session = Session::default();
    session.check_project_documents(sources, &[], &BTreeSet::from([document.path]));
    complete(
        &session,
        document.path,
        &format!("file:///{}", document.path),
        CompletionPosition {
            lines: &Lines::new(document.source),
            syntax: &reader::parse(document.source).syntax(),
            offset,
        },
        true,
        &DependencyCompletions::default(),
    )
}

#[test]
fn completes_closed_namespaces_and_replaces_the_whole_symbol_in_utf16() {
    let result = complete_from("(ns app \"😀\" (:require [my.ap|old :as lib]))").unwrap();
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["label"], "my.app");
    assert_eq!(items[1]["label"], "my.application");
    assert_eq!(
        items[0]["textEdit"],
        json!({"newText":"my.app","range":{"start":{"line":0,"character":24},"end":{"line":0,"character":32}}})
    );
    let result = complete_from("(ns app (:require my.app|))").unwrap();
    assert_eq!(result["items"].as_array().unwrap().len(), 2);
}

#[test]
fn completes_public_vars_in_an_unclosed_refer_vector() {
    let result = complete_from("(clojure.core/ns app (:require [my.app :as m :refer [he|").unwrap();
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["label"], "hello");
    assert_eq!(items[0]["textEdit"]["newText"], "hello");
}

#[test]
fn inserts_public_vars_into_empty_and_unclosed_refer_slots() {
    let empty = complete_from("(ns app (:require [my.app :refer [|]]))").unwrap();
    let items = empty["items"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["hello", "world"]
    );
    let unclosed = complete_from("(ns app (:require [my.app :refer [hello |").unwrap();
    let items = unclosed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["textEdit"]["newText"], "world");
}

#[test]
fn inserts_at_exactly_one_utf16_position_in_a_crlf_buffer() {
    let cursor = "(ns app\r\n  \"🦊\" (:require [my.app :refer [hello, |]]))\r\n";
    let result = complete_from(cursor).unwrap();
    let items = result["items"].as_array().unwrap();
    let edit = &items[0]["textEdit"];
    assert_eq!(items.len(), 1);
    assert_eq!(
        edit,
        &json!({"range":{"start":{"line":1,"character":40},"end":{"line":1,"character":40}},"newText":"world"})
    );
    let source = cursor.replace('|', "");
    let range = serde_json::from_value(edit["range"].clone()).unwrap();
    let bytes = Lines::new(&source).byte_range(range).unwrap();
    let mut edited = source;
    edited.replace_range(bytes, edit["newText"].as_str().unwrap());
    assert_eq!(edited, cursor.replace('|', "world"));
    assert!(reader::parse(&edited).errors.is_empty());
}

#[test]
fn skips_refer_gaps_where_insertion_would_be_ambiguous() {
    for cursor in [
        "(ns app (:require [my.app :refer [|hello]]))",
        "(ns app (:require [my.app :refer [hello ; comment|\r\n]]))",
        "(ns app (:require [my.app :refer [#_[ |]]]))",
        "(ns app (:require [my.app :refer [{:not-a-symbol 1} |]]))",
        "(ns app (:require [my.app :refer [hello |)]]))",
        "(comment (ns app (:require [my.app :refer [ |]])))",
    ] {
        assert!(
            complete_from(cursor).is_none_or(|value| value["items"].as_array().unwrap().is_empty()),
            "{cursor:?}"
        );
    }
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn inserts_a_second_refer_from_the_real_clojure_lsp_project() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../playground/clojure-lsp")
        });
    let consumer = "lib/src/clojure_lsp/refactor/transform.clj";
    let provider = "lib/src/clojure_lsp/shared.clj";
    let on_disk = fs::read_to_string(project.join(consumer)).unwrap();
    let shared = fs::read_to_string(project.join(provider)).unwrap();
    let offset = on_disk.find(":refer [fast=]").unwrap() + ":refer [fast=".len();
    let mut open = on_disk.clone();
    open.insert(offset, ' ');
    let position = Lines::new(&open).position(offset + 1).unwrap();
    let sources = [
        Source {
            path: consumer,
            source: &open,
        },
        Source {
            path: provider,
            source: &shared,
        },
    ];
    let result = complete_in(sources[0], offset + 1, &sources).unwrap();
    let items = result["items"].as_array().unwrap();
    assert!(!items.iter().any(|item| item["label"] == "fast="));
    let item = items
        .iter()
        .find(|item| item["label"] == "assoc-some")
        .unwrap();
    assert_eq!(
        item["textEdit"],
        json!({"range":{"start":position,"end":position},"newText":"assoc-some"})
    );
    assert_eq!(item["detail"], "clojure-lsp.shared");
    let range = serde_json::from_value(item["textEdit"]["range"].clone()).unwrap();
    let bytes = Lines::new(&open).byte_range(range).unwrap();
    open.replace_range(bytes, "assoc-some");
    assert_eq!(
        open,
        on_disk.replacen(":refer [fast=]", ":refer [fast= assoc-some]", 1)
    );
    assert!(reader::parse(&open).errors.is_empty());
    assert_eq!(fs::read_to_string(project.join(consumer)).unwrap(), on_disk);
}

#[test]
fn skips_inert_and_other_namespace_clause_slots() {
    assert!(complete_from("(ns app (:require #_[my.ap|]))").is_none());
    assert!(complete_from("(ns app (:require ; my.ap|\n))").is_none());
    assert!(complete_from("(ns app (:require [\"my.ap|\"]))").is_none());
    for cursor in [
        "(ns app (:require [my.app :as my.ap|]))",
        "(ns app (:require [my.app :exclude [he|]]))",
        "(comment (ns app (:require [my.ap|])))",
    ] {
        assert!(
            complete_from(cursor).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
