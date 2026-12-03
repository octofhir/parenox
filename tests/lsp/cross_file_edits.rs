use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use parenox::{ProjectReport, Session, Source};
use parenox_lsp::text::{Lines, Range};
use serde_json::{Value, json};

use super::{
    Fixture, latencies, lsp_server_with, lsp_with_deadline, read_message, send_message, uri,
};

const PROVIDER: &str = include_str!("../fixtures/cross-file-edits/provider.clj");
const CALLER: &str = include_str!("../fixtures/cross-file-edits/caller.clj");

struct Document {
    path: String,
    uri: String,
    text: String,
}

impl Document {
    fn write(path: PathBuf, text: String) -> Self {
        std::fs::write(&path, &text).unwrap();
        Self {
            uri: uri(&path),
            path: path.into_os_string().into_string().unwrap(),
            text,
        }
    }
}

fn project(
    fixture: &Fixture,
    callers: usize,
    controls: usize,
    other_functions: usize,
) -> Vec<Document> {
    let source_dir = fixture.0.join("src");
    let mut provider = PROVIDER.to_owned();
    for index in 0..other_functions {
        writeln!(
            provider,
            "(defn control-{index} {{:t/sig '[:-> number?]}} [] 0)"
        )
        .unwrap();
    }
    let mut documents = vec![Document::write(source_dir.join("provider.clj"), provider)];
    for index in 0..callers + controls {
        let mut source = CALLER.replacen("(ns caller", &format!("(ns caller-{index}"), 1);
        if index >= callers {
            source = source.replace("p/read-value", "p/stable-value");
        }
        documents.push(Document::write(
            source_dir.join(format!("caller_{index}.clj")),
            source,
        ));
    }
    documents
}

fn check(session: &mut Session, documents: &[Document], provider_text: &str) -> ProjectReport {
    let sources: Vec<_> = documents
        .iter()
        .enumerate()
        .map(|(index, doc)| Source {
            path: &doc.path,
            source: if index == 0 { provider_text } else { &doc.text },
        })
        .collect();
    let paths = sources
        .iter()
        .map(|source| source.path)
        .collect::<BTreeSet<_>>();
    session.check_project_documents(&sources, &[], &paths)
}

type Diagnostics<'a> = BTreeMap<&'a str, Vec<Value>>;

fn diagnostics<'a>(
    report: &ProjectReport,
    documents: &'a [Document],
    provider_text: &str,
) -> Diagnostics<'a> {
    assert_eq!(report.files.len(), documents.len());
    let mut result = Diagnostics::new();
    for (index, doc) in documents.iter().enumerate() {
        let file = report
            .files
            .iter()
            .find(|file| file.path == doc.path)
            .unwrap();
        assert!(file.suppressed.is_empty());
        let lines = Lines::new(if index == 0 { provider_text } else { &doc.text });
        let findings = file
            .diagnostics
            .iter()
            .map(|finding| {
                parenox_lsp::diagnostics::render(
                    lines.range(finding.span).unwrap(),
                    finding,
                    &finding.message,
                    Vec::new(),
                )
            })
            .collect();
        result.insert(&doc.uri, findings);
    }
    result
}

#[derive(Default)]
struct Samples {
    publish_us: Vec<u128>,
    session_us: Vec<u128>,
    checked_functions: BTreeSet<usize>,
    reused_functions: BTreeSet<usize>,
}

impl Samples {
    fn record(&mut self, publish_us: u128, report: &ProjectReport) {
        self.publish_us.push(publish_us);
        self.session_us.push(report.stats.elapsed_us.into());
        self.checked_functions
            .insert(report.stats.checked_functions);
        self.reused_functions.insert(report.stats.reused_functions);
    }

    fn summary(self) -> Value {
        json!({
            "samples": self.publish_us.len(),
            "publish_us": latencies(self.publish_us),
            "session_us": latencies(self.session_us),
            "checked_functions": self.checked_functions,
            "reused_functions": self.reused_functions,
        })
    }
}

fn probe(
    binary: &Path,
    callers: usize,
    controls: usize,
    other_functions: usize,
    rounds: usize,
) -> Value {
    let fixture = Fixture::new(&format!("cross file edits {callers}"));
    let documents = project(&fixture, callers, controls, other_functions);
    let provider = &documents[0];
    let mut session = Session::default();
    let base_report = check(&mut session, &documents, &provider.text);
    let base = diagnostics(&base_report, &documents, &provider.text);
    assert!(base_report.ok && base_report.complete);
    let functions = 2 + other_functions + callers + controls;
    assert_eq!(base_report.stats.checked_functions, functions);

    lsp_with_deadline(
        lsp_server_with(binary),
        Duration::from_secs(60),
        |mut input, mut output| {
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "rootUri":uri(&fixture.0),"capabilities":{}
                }}),
            );
            assert_eq!(
                read_message(&mut output).unwrap()["result"]["serverInfo"]["name"],
                "parenox"
            );
            for doc in &documents {
                send_message(
                    &mut input,
                    &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                        "textDocument":{"uri":doc.uri,"languageId":"clojure","version":1,"text":doc.text}
                    }}),
                );
                let opened = read_message(&mut output).unwrap();
                assert_eq!(opened["method"], "textDocument/publishDiagnostics");
                assert_eq!(
                    opened["params"],
                    json!({"uri":doc.uri,"version":1,"diagnostics":[]})
                );
            }

            let mut scenarios = BTreeMap::new();
            let mut version = 1;
            for (name, old, new, affected) in [
                ("body", "10", "11", 0),
                ("contract", "number?", "string?", callers),
            ] {
                let offset = provider.text.find(old).unwrap();
                let edited = provider.text.replacen(old, new, 1);
                let fresh_report = check(&mut Session::default(), &documents, &edited);
                let fresh = diagnostics(&fresh_report, &documents, &edited);
                assert!(fresh_report.complete);
                assert_eq!(fresh_report.ok, affected == 0);
                for (index, doc) in documents.iter().enumerate() {
                    let findings = &fresh[doc.uri.as_str()];
                    if (1..=affected).contains(&index) {
                        let [finding] = findings.as_slice() else {
                            panic!("expected one finding in {}: {findings:?}", doc.path)
                        };
                        assert_eq!(finding["code"], "PNX2322");
                        let offset = doc.text.find("42").unwrap();
                        let lines = Lines::new(&doc.text);
                        assert_eq!(
                            finding["range"],
                            json!({"start":lines.position(offset).unwrap(),"end":lines.position(offset + 2).unwrap()})
                        );
                    } else {
                        assert!(findings.is_empty(), "{}: {findings:?}", doc.path);
                    }
                }

                let mut samples = [Samples::default(), Samples::default()];
                for round in 0..=rounds {
                    for (direction, (from, token, replacement, next, expected)) in [
                        (provider.text.as_str(), old, new, edited.as_str(), &fresh),
                        (edited.as_str(), new, old, provider.text.as_str(), &base),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        version += 1;
                        let lines = Lines::new(from);
                        let range = Range {
                            start: lines.position(offset).unwrap(),
                            end: lines.position(offset + token.len()).unwrap(),
                        };
                        let edit = json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                            "textDocument":{"uri":provider.uri,"version":version},
                            "contentChanges":[{"range":range,"text":replacement}]
                        }});
                        // The response follows all diagnostics for the edit on stdio.
                        let barrier = json!({"jsonrpc":"2.0","id":version,"method":"clojure/serverInfo/raw","params":{}});
                        let mut notifications = Vec::with_capacity(affected + 1);
                        let started = Instant::now();
                        send_message(&mut input, &edit);
                        send_message(&mut input, &barrier);
                        let mut publish_us = 0;
                        loop {
                            let message = read_message(&mut output).unwrap();
                            if message["id"] == version {
                                assert!(message.get("result").is_some(), "{message}");
                                break;
                            }
                            publish_us = started.elapsed().as_micros();
                            notifications.push(message);
                        }
                        let mut published = BTreeMap::new();
                        for mut message in notifications {
                            assert_eq!(message["method"], "textDocument/publishDiagnostics");
                            let mut params = message["params"].take();
                            let file = params["uri"].as_str().unwrap().to_owned();
                            for finding in params["diagnostics"].as_array_mut().unwrap() {
                                finding
                                    .as_object_mut()
                                    .unwrap()
                                    .remove("relatedInformation");
                            }
                            assert!(
                                published.insert(file, params).is_none(),
                                "duplicate publication"
                            );
                        }
                        assert_eq!(
                            published.len(),
                            affected + 1,
                            "{name}, version {version}: {published:?}"
                        );
                        for (index, doc) in documents.iter().enumerate().take(affected + 1) {
                            assert_eq!(
                                published[&doc.uri],
                                json!({
                                    "uri": doc.uri, "version": if index == 0 { version } else { 1 },
                                    "diagnostics": expected[doc.uri.as_str()]
                                })
                            );
                        }

                        let report = check(&mut session, &documents, next);
                        assert_eq!(diagnostics(&report, &documents, next), *expected);
                        assert!(report.complete);
                        assert_eq!(report.ok, direction == 1 || fresh_report.ok);
                        assert_eq!(
                            report.stats.checked_functions + report.stats.reused_functions,
                            functions
                        );
                        if round > 0 {
                            samples[direction].record(publish_us, &report);
                        }
                    }
                }
                let [apply, undo] = samples;
                scenarios.insert(
                    name,
                    json!({"apply": apply.summary(), "undo": undo.summary()}),
                );
            }

            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","id":version + 1,"method":"shutdown"}),
            );
            assert_eq!(
                read_message(&mut output).unwrap().get("result"),
                Some(&Value::Null)
            );
            send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
            assert_eq!(
                std::fs::read_to_string(&provider.path).unwrap(),
                provider.text
            );
            json!({"binary":binary,"open_documents":documents.len(),"affected_callers":callers,
            "unaffected_callers":controls,"functions":functions,"edits":scenarios})
        },
    )
}

#[test]
fn body_and_contract_edits_match_fresh_cross_file_diagnostics() {
    probe(Path::new(env!("CARGO_BIN_EXE_parenox")), 2, 1, 2, 1);
}

#[test]
#[ignore = "measures cross-file edit latency in a generated project"]
fn cross_file_editor_benchmark() {
    let binary = std::env::var_os("PARENOX_LSP_BINARY").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_parenox")),
        PathBuf::from,
    );
    println!("{}", probe(&binary, 16, 8, 256, 50));
}
