use super::*;

const SOURCE: &str = concat!(
    "(ns demo)\n",
    "(f :x 1 2)\n",
    "{:x 1, :y 2}\n",
    "[:x 1, :y 2]\n",
    "#{:x 1 :y 2}\n",
    "[\"🧪\" [:x ; retained\n",
    "       #_:discard 1, :y 2]]\n",
);

fn command(id: usize, file: &str, (line, column): (usize, usize), target: Option<&str>) -> Value {
    let (name, arguments) = match target {
        None => ("cycle-coll", json!([file, line, column])),
        Some(target) => ("change-coll", json!([file, line, column, target])),
    };
    json!({"jsonrpc":"2.0","id":id,"method":"workspace/executeCommand","params":{
        "command":name,"arguments":arguments
    }})
}

fn actions(id: usize, file: &str, (line, column): (usize, usize), only: Option<&str>) -> Value {
    let position = json!({"line":line,"character":column});
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/codeAction","params":{
        "textDocument":{"uri":file},"range":{"start":position,"end":position},
        "context":{"diagnostics":[],"only":only.map(|kind| [kind])}
    }})
}

fn collection_actions(response: &Value) -> Vec<Value> {
    response["result"]
        .as_array()
        .unwrap_or_else(|| panic!("missing code actions: {response}"))
        .iter()
        .filter(|action| action["command"]["command"] == "change-coll")
        .cloned()
        .collect()
}

fn expected_actions(file: &str, (line, column): (usize, usize), targets: &[&str]) -> Vec<Value> {
    targets.iter().map(|target| json!({
        "title":format!("Change coll to {target}"),"kind":"refactor","command":{
            "title":"Change coll","command":"change-coll","arguments":[file,line,column,target]
        }
    })).collect()
}

fn document_edit(
    file: &str,
    version: usize,
    (start_line, start_col): (usize, usize),
    (end_line, end_col): (usize, usize),
    replacement: &str,
) -> Value {
    json!({"documentChanges":[{
        "textDocument":{"uri":file,"version":version},"edits":[{
            "range":{"start":{"line":start_line,"character":start_col},"end":{"line":end_line,"character":end_col}},
            "newText":replacement
        }]
    }]})
}

#[test]
fn collection_refactorings_preserve_ranges_trivia_and_live_version() {
    let fixture = Fixture::new("collection refactoring");
    verified_transcript(lsp_server(), &fixture.0, false);
}

#[test]
#[ignore = "requires a Clojure LSP executable"]
fn collection_refactorings_match_pinned_reference() {
    let fixture = Fixture::new("collection refactoring parity");
    let reference =
        std::env::var_os("PARENOX_REFERENCE_LSP").unwrap_or_else(|| "clojure-lsp".into());
    let reference = Command::new(reference)
        .arg("listen")
        .current_dir(&fixture.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let candidate = std::env::var_os("PARENOX_LSP_CANDIDATE")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_parenox").into());
    let candidate = lsp_server_with(Path::new(&candidate));
    assert_eq!(
        verified_transcript(reference, &fixture.0, true),
        verified_transcript(candidate, &fixture.0, false)
    );
}

#[test]
fn collection_refactorings_refuse_invalid_targets_and_filter_code_actions() {
    let fixture = Fixture::new("collection refactoring guards");
    let path = fixture.0.join("src/demo.cljc");
    let file = uri(&path);
    fs::write(
        &path,
        concat!(
            "(ns demo)\n",
            "(f 1 2)\n",
            "(:x 1 :x 2)\n",
            "[:x :x]\n",
            "([:x] 1 [:x] 2)\n",
            "[[:x] [:x]]\n",
            "#:prefix{:x 1}\n",
            "(f #?@(:clj [1] :cljs [2 3]))\n",
            "[1 #?(:clj 2 :cljs 1)]\n",
            "[:a 1 :b 2]\n",
            "([:a 1][:b 2])\n",
        ),
    )
    .unwrap();
    let cases = [
        ((1, 0), "map"),
        ((2, 0), "map"),
        ((3, 0), "set"),
        ((4, 0), "map"),
        ((5, 0), "set"),
        ((6, 0), "vector"),
        ((6, 8), "vector"),
        ((7, 0), "map"),
        ((8, 0), "set"),
    ];
    let mut requests = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
    ];
    for (index, (position, target)) in cases.into_iter().enumerate() {
        let id = 2 + index * 3;
        requests.extend([
            actions(id, &file, position, Some("refactor")),
            command(id + 1, &file, position, Some(target)),
            command(id + 2, &file, position, None),
        ]);
    }
    let next = 2 + cases.len() * 3;
    requests.extend([
        actions(next, &file, (9, 0), Some("refactor")),
        actions(next + 1, &file, (9, 0), Some("refactor.rewrite")),
        actions(next + 2, &file, (9, 0), Some("quickfix")),
        actions(next + 3, &file, (9, 0), None),
        command(next + 4, &file, (9, 0), Some("tuple")),
        command(next + 5, &file, (9, 1), None),
        command(next + 6, &file, (9, 10), None),
        command(next + 7, &file, (10, 7), None),
        json!({"jsonrpc":"2.0","id":next + 8,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let replies = transcript(&requests);
    let response = |id| replies.iter().find(|message| message["id"] == id).unwrap();
    for (index, ((line, _), target)) in cases.into_iter().enumerate() {
        let id = index * 3 + 2;
        let menu = collection_actions(response(id));
        assert!(
            menu.iter()
                .all(|action| action["command"]["arguments"][3] != target),
            "{target}: {}",
            response(id)
        );
        if line == 6 {
            assert!(menu.is_empty());
        }
        for request_id in [id + 1, id + 2] {
            assert_eq!(
                response(request_id)["error"]["code"],
                -32600,
                "{}",
                response(request_id)
            );
        }
    }
    let all = expected_actions(&file, (9, 0), &["set", "list", "map"]);
    assert_eq!(collection_actions(response(next)), all);
    assert!(collection_actions(response(next + 1)).is_empty());
    assert!(collection_actions(response(next + 2)).is_empty());
    assert_eq!(collection_actions(response(next + 3)), all);
    assert_eq!(response(next + 4)["error"]["code"], -32602);
    assert_eq!(response(next + 5)["error"]["code"], -32600);
    assert_eq!(response(next + 6)["error"]["code"], -32600);
    let adjacent = &response(next + 7)["result"]["changes"][&file];
    assert_eq!(
        adjacent,
        &json!([{
            "range":{"start":{"line":10,"character":7},"end":{"line":10,"character":13}},
            "newText":"#{:b 2}"
        }])
    );
}

#[test]
fn changing_collection_to_set_keeps_neighboring_reader_tokens() {
    let source = concat!(
        "(ns demo)\r\n",
        "[\"🦊\" :x[1 2]]\r\n",
        "[symbol[1 2]]\r\n",
        "[\\a[1 2]]\r\n",
        "[true[1 2]]\r\n",
        "[nil[1 2]]\r\n",
        "[##Inf[1 2]]\r\n",
        "[1[1 2]]\r\n",
        "[\"🦊\"[1 2]]\r\n",
        "[:x [1 2]]\r\n",
        "['[1 2]]\r\n",
    );
    let cases = [
        ("\"🦊\" :x", "[1 2]", " #{1 2}"),
        ("symbol", "[1 2]", " #{1 2}"),
        ("\\a", "[1 2]", " #{1 2}"),
        ("true", "[1 2]", " #{1 2}"),
        ("nil", "[1 2]", " #{1 2}"),
        ("##Inf", "[1 2]", " #{1 2}"),
        ("[1", "[1 2]", "#{1 2}"),
        ("\"🦊\"", "[1 2]", "#{1 2}"),
        (":x ", "[1 2]", "#{1 2}"),
        ("'", "[1 2]", "#{1 2}"),
    ];
    verify_set_rewrites("src/demo.cljc", source, &cases);
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn changing_collection_to_set_handles_copied_clojure_lsp_source() {
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from);
    let path = project.join("lib/test/clojure_lsp/feature/diagnostics_test.clj");
    let original = fs::read_to_string(&path).unwrap();
    // Compact the first :tags entry as can happen in an unsaved edit.
    let source = original
        .replace('\n', "\r\n")
        .replacen(":tags [1]", ":tags[1]", 1);
    verify_set_rewrites(
        "src/diagnostics_test.clj",
        &source,
        &[(":tags", "[1]", " #{1}")],
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

fn verify_set_rewrites(path: &str, source: &str, cases: &[(&str, &str, &str)]) {
    let cases: Vec<RewriteCase<'_>> = cases
        .iter()
        .map(|&(prefix, original, text)| (prefix, original, None, "set", Some(text)))
        .collect();
    verify_collection_rewrites(path, source, &cases);
}

#[test]
fn change_collection_respects_reader_conditional_context() {
    let source = concat!(
        "(ns demo)\r\n",
        "[\"🧪\" #?@(:clj [1 2] :cljs ^:keep [3 4])]\r\n",
        "[#?(:clj [5 6])]\r\n",
        "[#?@(:clj #?(:clj [11 12]))]\r\n",
        "[#?@(:clj `~[13 14])]\r\n",
        "[\"🧪\" #?@(:clj `(clojure.core/unquote #_:ignored [17 18]))]\r\n",
        "[#?@(:clj (clojure.core/unquote [19 20]))]\r\n",
        "[#?@(:clj ~[15 16])]\r\n",
        "[#?@(:clj [[7 8]]) #example/tag[9 0] #_[]]\r\n",
    );
    verify_collection_rewrites(
        "src/conditional.cljc",
        source,
        &[
            (
                "#?@",
                "(:clj [1 2] :cljs ^:keep [3 4])",
                Some(&[]),
                "vector",
                None,
            ),
            ("#?", "(:clj [5 6])", Some(&[]), "vector", None),
            ("#?@(:clj ", "[1 2]", Some(&["list"]), "set", None),
            ("#?@(:clj ", "[1 2]", Some(&["list"]), "map", None),
            ("^:keep ", "[3 4]", Some(&["list"]), "set", None),
            ("#?(:clj ", "[11 12]", Some(&["list"]), "set", None),
            ("`~", "[13 14]", Some(&["list"]), "set", None),
            ("#_:ignored ", "[17 18]", Some(&["list"]), "map", None),
            ("#_:ignored ", "[17 18]", Some(&["list"]), "set", None),
            (
                "#_:ignored ",
                "[17 18]",
                Some(&["list"]),
                "list",
                Some("(17 18)"),
            ),
            (
                "(clojure.core/unquote ",
                "[19 20]",
                Some(&["set", "list", "map"]),
                "set",
                Some("#{19 20}"),
            ),
            (
                "~",
                "[15 16]",
                Some(&["set", "list", "map"]),
                "set",
                Some("#{15 16}"),
            ),
            ("#?@(:clj ", "[1 2]", Some(&["list"]), "list", Some("(1 2)")),
            (
                "#?(:clj ",
                "[5 6]",
                Some(&["set", "list", "map"]),
                "set",
                Some("#{5 6}"),
            ),
            (
                "#?@(:clj [",
                "[7 8]",
                Some(&["set", "list", "map"]),
                "set",
                Some("#{7 8}"),
            ),
            (
                "#example/tag",
                "[9 0]",
                Some(&["set", "list", "map"]),
                "set",
                Some(" #{9 0}"),
            ),
            (
                "#_",
                "[]",
                Some(&["set", "list", "map"]),
                "set",
                Some("#{}"),
            ),
        ],
    );
}

#[test]
#[ignore = "set PARENOX_REWRITE_CLJ_SOURCE to extracted rewrite_clj/reader.cljc"]
fn change_collection_preserves_splicing_require_in_rewrite_clj() {
    let path = PathBuf::from(std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").unwrap());
    let original = fs::read_to_string(&path).unwrap();
    let source = original.replace('\n', "\r\n");
    verify_collection_rewrites(
        "src/rewrite_clj_reader.cljc",
        &source,
        &[
            (
                "#?@(:clj ",
                "[[clojure.java.io :as io]]",
                Some(&["list"]),
                "set",
                None,
            ),
            (
                "#?@",
                "(:clj [[clojure.java.io :as io]])",
                Some(&[]),
                "vector",
                None,
            ),
            (
                "#?@(:clj ",
                "[[clojure.java.io :as io]]",
                Some(&["list"]),
                "list",
                Some("([clojure.java.io :as io])"),
            ),
        ],
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
fn change_collection_keeps_values_queued_by_nested_splicing_readers() {
    let source = concat!(
        "(ns demo)\r\n",
        "[\"🧪\" #?@(:clj #?@(:clj [[1 2]])) :next]\r\n",
        "[#?@(:cljs #?@(:cljs [[3 4]]))]\r\n",
        "[#?@(:clj [#?@(:clj [[5 6]])])]\r\n",
    );
    verify_collection_rewrites(
        "src/nested_splicing.cljc",
        source,
        &[
            ("#?@(:clj [", "[1 2]", Some(&["list"]), "set", None),
            ("#?@(:clj [", "[1 2]", Some(&["list"]), "map", None),
            (
                "#?@(:clj [",
                "[1 2]",
                Some(&["list"]),
                "list",
                Some("(1 2)"),
            ),
            ("#?@(:cljs [", "[3 4]", Some(&["list"]), "set", None),
            (
                "#?@(:clj [",
                "[5 6]",
                Some(&["set", "list", "map"]),
                "set",
                Some("#{5 6}"),
            ),
        ],
    );
}

#[test]
#[ignore = "set PARENOX_REWRITE_CLJ_SOURCE to extracted rewrite_clj/reader.cljc"]
fn change_collection_preserves_nested_splicing_require_in_rewrite_clj() {
    let path = PathBuf::from(std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").unwrap());
    let original = fs::read_to_string(&path).unwrap();
    // Insert another splice whose one queued value is exactly the old value.
    let source = original.replace('\n', "\r\n").replacen(
        "#?@(:clj [[clojure.java.io :as io]])",
        "#?@(:clj #?@(:clj [[[clojure.java.io :as io]]]))",
        1,
    );
    verify_collection_rewrites(
        "src/nested_rewrite_clj_reader.cljc",
        &source,
        &[
            (
                "#?@(:clj [",
                "[[clojure.java.io :as io]]",
                Some(&["list"]),
                "set",
                None,
            ),
            (
                "#?@(:clj [",
                "[[clojure.java.io :as io]]",
                Some(&["list"]),
                "list",
                Some("([clojure.java.io :as io])"),
            ),
        ],
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[test]
#[ignore = "set PARENOX_REWRITE_CLJ_SOURCE to extracted rewrite_clj/reader.cljc"]
fn change_collection_preserves_explicit_unquote_splice_in_rewrite_clj() {
    let path = PathBuf::from(std::env::var_os("PARENOX_REWRITE_CLJ_SOURCE").unwrap());
    let original = fs::read_to_string(&path).unwrap();
    // The explicit syntax-quote/unquote leaves the selected reader value unchanged.
    let source = original.replace('\n', "\r\n").replacen(
        "#?@(:clj [[clojure.java.io :as io]])",
        "#?@(:clj `(clojure.core/unquote [[clojure.java.io :as io]]))",
        1,
    );
    verify_collection_rewrites(
        "src/unquote_splicing_reader.cljc",
        &source,
        &[
            (
                "`(clojure.core/unquote ",
                "[[clojure.java.io :as io]]",
                Some(&["list"]),
                "set",
                None,
            ),
            (
                "`(clojure.core/unquote ",
                "[[clojure.java.io :as io]]",
                Some(&["list"]),
                "list",
                Some("([clojure.java.io :as io])"),
            ),
        ],
    );
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

// (preceding text, selected collection, menu targets, requested target, edit)
type RewriteCase<'a> = (
    &'a str,
    &'a str,
    Option<&'a [&'a str]>,
    &'a str,
    Option<&'a str>,
);

fn verify_collection_rewrites(path: &str, source: &str, cases: &[RewriteCase<'_>]) {
    use parenox_lsp::text::{Lines, Range};

    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    let fixture = Fixture::new(name);
    let path = fixture.0.join(path);
    let file = uri(&path);
    let mut requests = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":source}
        }}),
    ];
    let mut expected = Vec::new();
    for (index, (prefix, original, targets, command_name, replacement)) in cases.iter().enumerate()
    {
        let snippet = format!("{prefix}{original}");
        let offset = source.find(&snippet).unwrap() + prefix.len();
        let before = &source[..offset];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let start = before.rsplit('\n').next().unwrap().encode_utf16().count();
        let end = start + original.encode_utf16().count();
        let id = index * 2 + 2;
        if targets.is_some() {
            requests.push(actions(id, &file, (line, start), Some("refactor")));
        }
        requests.push(command(id + 1, &file, (line, start), Some(command_name)));
        expected.push((
            id,
            targets.map(|targets| expected_actions(&file, (line, start), targets)),
            replacement.map(|text| {
                (
                    json!([{"range":{"start":{"line":line,"character":start},"end":{"line":line,"character":end}},"newText":text}]),
                    source.replacen(&snippet, &format!("{prefix}{text}"), 1),
                )
            }),
        ));
    }
    requests.extend([
        json!({"jsonrpc":"2.0","id":cases.len() * 2 + 2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    let messages = transcript(&requests);
    let response = |id| messages.iter().find(|msg| msg["id"] == id).unwrap();
    for (id, menu, edit) in expected {
        if let Some(menu) = menu {
            assert_eq!(collection_actions(response(id)), menu, "{}", response(id));
        }
        let reply = response(id + 1);
        if let Some((expected_edit, expected_source)) = edit {
            let edits = &reply["result"]["changes"][&file];
            assert_eq!(edits, &expected_edit, "{reply}");
            let mut changed = source.to_owned();
            let range: Range = serde_json::from_value(edits[0]["range"].clone()).unwrap();
            changed.replace_range(
                Lines::new(source).byte_range(range).unwrap(),
                edits[0]["newText"].as_str().unwrap(),
            );
            assert_eq!(changed, expected_source);
        } else {
            assert_eq!(reply["error"]["code"], -32600, "{reply}");
        }
    }
    assert!(!path.exists());
}

fn verified_transcript(mut child: Child, root: &Path, reference: bool) -> Vec<Value> {
    let root = root.canonicalize().unwrap();
    let path = root.join("src/demo.cljc");
    let file = uri(&path);
    fs::write(&path, SOURCE).unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut exchange = |message: Value, applied: Option<bool>| {
        send_message(&mut input, &message);
        if message["id"].is_null() {
            return (Value::Null, Value::Null);
        }
        let mut edit = Value::Null;
        loop {
            let reply = read_message(&mut output).expect("LSP message");
            if reply["method"].is_null() && reply["id"] == message["id"] {
                return (reply, edit);
            }
            if !reply["method"].is_null() && !reply["id"].is_null() {
                let result = if reply["method"] == "workspace/applyEdit" {
                    assert!(edit.is_null(), "duplicate workspace/applyEdit: {reply}");
                    edit = reply["params"]["edit"].clone();
                    match applied.expect("unexpected workspace/applyEdit") {
                        true => json!({"applied":true}),
                        false => json!({"applied":false,"failureReason":"version conflict"}),
                    }
                } else {
                    Value::Null
                };
                send_message(
                    &mut input,
                    &json!({"jsonrpc":"2.0","id":reply["id"],"result":result}),
                );
            }
        }
    };
    let (initialize, _) = exchange(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "rootUri":uri(&root),"capabilities":{"workspace":{"applyEdit":true,"workspaceEdit":{"documentChanges":true}}}
        }}),
        None,
    );
    let advertised = initialize["result"]["capabilities"]["executeCommandProvider"]["commands"]
        .as_array()
        .unwrap();
    assert!(advertised.contains(&json!("cycle-coll")));
    assert!(advertised.contains(&json!("change-coll")));
    exchange(
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        None,
    );
    exchange(
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":file,"version":1,"languageId":"clojure","text":SOURCE}
        }}),
        None,
    );

    let opened_version = usize::from(!reference);
    let mut captured = Vec::new();
    for (index, (cursor, start, end, replacement, targets)) in [
        (
            (1, 0),
            (1, 0),
            (1, 10),
            "{f :x 1 2}",
            ["vector", "set", "map"],
        ),
        (
            (2, 0),
            (2, 0),
            (2, 12),
            "[:x 1, :y 2]",
            ["vector", "set", "list"],
        ),
        (
            (3, 0),
            (3, 0),
            (3, 12),
            "#{:x 1, :y 2}",
            ["set", "list", "map"],
        ),
        (
            (4, 1),
            (4, 0),
            (4, 12),
            "(:x 1 :y 2)",
            ["vector", "list", "map"],
        ),
        (
            (5, 6),
            (5, 6),
            (6, 26),
            "#{:x ; retained\n       #_:discard 1, :y 2}",
            ["set", "list", "map"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 2 + index * 2;
        let menu =
            collection_actions(&exchange(actions(id, &file, cursor, Some("refactor")), None).0);
        assert_eq!(menu, expected_actions(&file, cursor, &targets));
        captured.push(json!(menu));
        let (reply, mut edit) = exchange(command(id + 1, &file, cursor, None), Some(true));
        assert_eq!(
            edit,
            document_edit(&file, opened_version, start, end, replacement),
            "{reply}"
        );
        assert_eq!(reply["result"], edit);
        // Clojure LSP starts an opened document at 0 and uses the client version after didChange.
        edit["documentChanges"][0]["textDocument"]["version"] = json!(1);
        captured.push(edit);
    }

    let overlay = SOURCE.replace("#_:discard 1, :y 2", "#_:discard 1, :z 3");
    exchange(
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":file,"version":7},"contentChanges":[{"text":overlay}]
        }}),
        None,
    );
    let menu = collection_actions(&exchange(actions(12, &file, (5, 6), Some("refactor")), None).0);
    assert_eq!(
        menu,
        expected_actions(&file, (5, 6), &["set", "list", "map"])
    );
    let clicked = &menu[2]["command"];
    let expected = document_edit(
        &file,
        7,
        (5, 6),
        (6, 26),
        "{:x ; retained\n       #_:discard 1, :z 3}",
    );
    for (id, accepted) in [(13, false), (14, true)] {
        let (reply, edit) = exchange(
            json!({"jsonrpc":"2.0","id":id,"method":"workspace/executeCommand","params":{
                "command":clicked["command"],"arguments":clicked["arguments"]
            }}),
            Some(accepted),
        );
        assert_eq!(edit, expected, "{reply}");
        if accepted || reference {
            assert_eq!(reply["result"], edit);
        } else {
            assert_eq!(
                reply["error"],
                json!({"code":-32803,"message":"version conflict"})
            );
        }
        captured.push(edit);
    }
    captured.push(json!(menu));
    exchange(json!({"jsonrpc":"2.0","id":15,"method":"shutdown"}), None);
    exchange(json!({"jsonrpc":"2.0","method":"exit"}), None);
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(fs::read_to_string(path).unwrap(), SOURCE);
    captured
}
