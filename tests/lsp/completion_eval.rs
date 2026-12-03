use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command};
use std::time::{Duration, Instant};

use parenox::reader::{self, Form, Kind};
use parenox_lsp::text::{Lines, Range};
use serde::Serialize;
use serde_json::{Value, json};

use super::{latencies, lsp_server_with, lsp_with_deadline, read_message, send_message, uri};

const CASES: &str = include_str!("../../benchmarks/completion.edn");
const CONTRACTS: &str = "tests/fixtures/completion-eval";

struct Case<'a> {
    project: &'a str,
    name: &'a str,
    path: &'a str,
    fragment: &'a str,
    expected: &'a str,
    prefix: &'a str,
}

fn cases(forms: &[Form]) -> Vec<Case<'_>> {
    fn string(form: &Form) -> &str {
        match &form.kind {
            Kind::String(value) => value,
            _ => panic!("expected a string in completion.edn: {form:?}"),
        }
    }
    let [suite] = forms else {
        panic!("expected one suite vector")
    };
    suite
        .vector()
        .unwrap()
        .iter()
        .map(|row| {
            let [project, name, path, fragment, expected, prefix] = row.vector().unwrap() else {
                panic!("expected six fields in completion case: {row:?}");
            };
            Case {
                project: project.keyword().unwrap(),
                name: string(name),
                path: string(path),
                fragment: string(fragment),
                expected: string(expected),
                prefix: string(prefix),
            }
        })
        .collect()
}

fn unique_offset(source: &str, token: &str, case: &str) -> usize {
    let mut matches = source.match_indices(token);
    let (offset, _) = matches
        .next()
        .unwrap_or_else(|| panic!("{case}: missing {token:?}"));
    assert!(matches.next().is_none(), "{case}: ambiguous {token:?}");
    offset
}

fn restores_source(item: &Value, expected: &str, original: &str, lines: &Lines<'_>) -> bool {
    if item["label"] != expected
        || item["insertTextFormat"] == 2
        || item["additionalTextEdits"]
            .as_array()
            .is_some_and(|edits| !edits.is_empty())
    {
        return false;
    }
    let Some(text) = item.pointer("/textEdit/newText").and_then(Value::as_str) else {
        return false;
    };
    let Ok(range) = serde_json::from_value::<Range>(item["textEdit"]["range"].clone()) else {
        return false;
    };
    let Some(range) = lines.byte_range(range) else {
        return false;
    };
    let mut applied = lines.source().to_owned();
    applied.replace_range(range, text);
    applied == original
}

fn sort_key(item: &Value) -> &str {
    item["sortText"]
        .as_str()
        .unwrap_or_else(|| item["label"].as_str().unwrap())
}

#[derive(Serialize)]
struct ResultRow<'a> {
    project: &'a str,
    name: &'a str,
    path: &'a str,
    expected: &'a str,
    rank: Option<usize>,
    response_order_rank: Option<usize>,
    candidates: usize,
    top_items: Vec<String>,
    first_request_us: u128,
    warm_request_us: Value,
}

fn probe<'a>(
    binary: &Path,
    root: &Path,
    tasks: &[&Case<'a>],
    repeats: usize,
) -> Vec<ResultRow<'a>> {
    let root = root.canonicalize().unwrap();
    lsp_with_deadline(
        lsp_server_with(binary),
        Duration::from_secs(60),
        |mut input, mut output| {
            let mut id = 0;
            let mut request = |input: &mut ChildStdin, method, params| {
                id += 1;
                let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
                let start = Instant::now();
                send_message(input, &message);
                loop {
                    let mut reply = read_message(&mut output).unwrap();
                    if reply["id"] == id {
                        assert!(reply.get("result").is_some(), "{reply}");
                        return (reply["result"].take(), start.elapsed().as_micros());
                    }
                    assert_eq!(
                        reply["method"], "textDocument/publishDiagnostics",
                        "{reply}"
                    );
                }
            };
            let (init, _) = request(
                &mut input,
                "initialize",
                json!({"rootUri":uri(&root),"capabilities":{}}),
            );
            assert_eq!(init["serverInfo"]["name"], "parenox");
            let mut rows = Vec::with_capacity(tasks.len());
            for task in tasks {
                let path = root.join(task.path);
                let original = std::fs::read_to_string(&path).unwrap();
                let start = unique_offset(&original, task.fragment, task.name)
                    + unique_offset(task.fragment, task.expected, task.name);
                let suffix = task.expected.strip_prefix(task.prefix).unwrap();
                assert!(
                    !task.prefix.is_empty() && !suffix.is_empty(),
                    "{} requires a partial token",
                    task.name
                );
                let offset = start + task.prefix.len();
                let mut text = original.clone();
                text.replace_range(offset..offset + suffix.len(), "");
                let lines = Lines::new(&text);
                let position = lines.position(offset).unwrap();
                let document = uri(&path);
                send_message(
                    &mut input,
                    &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                        "textDocument":{"uri":document,"languageId":"clojure","version":1,"text":text}
                    }}),
                );
                request(&mut input, "clojure/serverInfo/raw", json!({}));
                let params = json!({"textDocument":{"uri":document},"position":position});
                let (result, first) =
                    request(&mut input, "textDocument/completion", params.clone());
                let samples = (0..repeats)
                    .map(|_| {
                        let (reply, elapsed) =
                            request(&mut input, "textDocument/completion", params.clone());
                        assert_eq!(reply, result, "{} changed on a repeated request", task.name);
                        elapsed
                    })
                    .collect();
                let items = if result.is_null() {
                    &[][..]
                } else {
                    result["items"].as_array().unwrap()
                };
                let expected_item =
                    |item: &Value| restores_source(item, task.expected, &original, &lines);
                let response_order_rank =
                    items.iter().position(&expected_item).map(|index| index + 1);
                let mut ordered: Vec<_> = items.iter().collect();
                ordered.sort_by(|a, b| sort_key(a).cmp(sort_key(b)));
                rows.push(ResultRow {
                    project: task.project,
                    name: task.name,
                    path: task.path,
                    expected: task.expected,
                    rank: ordered
                        .iter()
                        .position(|item| expected_item(item))
                        .map(|index| index + 1),
                    response_order_rank,
                    candidates: items.len(),
                    top_items: ordered
                        .iter()
                        .take(5)
                        .map(|item| item["label"].as_str().unwrap().to_owned())
                        .collect(),
                    first_request_us: first,
                    warm_request_us: latencies(samples),
                });
                send_message(
                    &mut input,
                    &json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{
                        "textDocument":{"uri":document}
                    }}),
                );
                assert_eq!(std::fs::read_to_string(path).unwrap(), original);
            }
            request(&mut input, "shutdown", Value::Null);
            send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
            rows
        },
    )
}

fn pinned(root: &Path, revision: &str) {
    let head = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(
        head.status.success(),
        "{}: {}",
        root.display(),
        String::from_utf8_lossy(&head.stderr)
    );
    assert_eq!(
        String::from_utf8(head.stdout).unwrap().trim(),
        revision,
        "{}",
        root.display()
    );
}

#[test]
fn required_map_keys_rank_ahead_of_alphabetically_earlier_optional_keys() {
    let forms = reader::read(CASES).unwrap();
    let tasks = cases(&forms);
    let task = tasks
        .iter()
        .find(|task| task.name == "required map key")
        .unwrap();
    let rows = probe(
        Path::new(env!("CARGO_BIN_EXE_parenox")),
        Path::new(CONTRACTS),
        &[task],
        1,
    );
    assert_eq!(rows[0].rank, Some(1), "{:?}", rows[0].top_items);
    assert_eq!(
        rows[0].top_items,
        [":score", ":sample", ":schema", ":scope"]
    );
}

#[test]
#[ignore = "evaluates completion ranking on pinned Clojure LSP and Malli checkouts"]
fn completion_ranking_on_pilots() {
    let binary = std::env::var_os("PARENOX_LSP_BINARY").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_parenox")),
        PathBuf::from,
    );
    let clojure_lsp = Path::new("playground/clojure-lsp");
    let malli =
        PathBuf::from(std::env::var_os("PARENOX_MALLI_PILOT").expect("set PARENOX_MALLI_PILOT"));
    pinned(clojure_lsp, "1e93ac58bede574786c5cc75b0fd3a51bc224f7a");
    pinned(&malli, "91d3c1bb81288d5b2e3d260fd9847da3b74c631c");
    let forms = reader::read(CASES).unwrap();
    let tasks = cases(&forms);
    let mut rows = Vec::new();
    for (project, root) in [
        (":clojure-lsp", clojure_lsp),
        (":malli", &malli),
        (":contracts", Path::new(CONTRACTS)),
    ] {
        let selected: Vec<_> = tasks
            .iter()
            .filter(|case| case.project == project)
            .collect();
        assert!(!selected.is_empty(), "{project}");
        rows.extend(probe(&binary, root, &selected, 20));
    }
    assert_eq!(rows.len(), tasks.len());
    let top_1 = rows.iter().filter(|row| row.rank == Some(1)).count();
    let top_3 = rows
        .iter()
        .filter(|row| row.rank.is_some_and(|rank| rank <= 3))
        .count();
    let reciprocal_ranks: f64 = rows
        .iter()
        .filter_map(|row| row.rank)
        .map(|rank| 1.0 / rank as f64)
        .sum();
    println!(
        "{}",
        json!({"binary":binary,"cases":rows.len(),"top_1":top_1,"top_3":top_3,
        "mean_reciprocal_rank":reciprocal_ranks / rows.len() as f64,"results":rows})
    );
}
