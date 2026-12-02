use std::env::{self, VarError};
use std::fs;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use parenox_lsp::text::Lines;
use serde_json::{Value, json};

use super::{Fixture, latencies, lsp_server_args, read_message, send_message, uri};

const ALIAS: &str = " :as shared";
const DEFAULT_EDITS: usize = 120;
const MAX_EDITS: usize = 100_000;

#[test]
#[ignore = "measures editor linting on the pinned Clojure LSP checkout"]
fn clojure_lsp_pilot_lint_latency() {
    let edits = match env::var("PARENOX_LINT_EDITS") {
        Ok(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|&count| (2..=MAX_EDITS).contains(&count) && count.is_multiple_of(2))
            .expect("PARENOX_LINT_EDITS must be an even integer from 2 to 100000"),
        Err(VarError::NotPresent) => DEFAULT_EDITS,
        Err(error) => panic!("Invalid PARENOX_LINT_EDITS: {error}"),
    };
    let timeout = Duration::from_secs(60)
        + Duration::from_millis(5 * edits.saturating_sub(DEFAULT_EDITS) as u64);
    let project = std::env::var_os("PARENOX_LSP_PILOT")
        .map_or_else(|| PathBuf::from("playground/clojure-lsp"), PathBuf::from)
        .canonicalize()
        .unwrap();
    let binary = std::env::var_os("PARENOX_LSP_BINARY").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_parenox")),
        PathBuf::from,
    );
    let path = project.join("lib/src/clojure_lsp/feature/signature_help.clj");
    let original = fs::read_to_string(&path).unwrap();
    let offset = original
        .find(ALIAS)
        .expect("expected :as shared in the pinned source");
    let lines = Lines::new(&original);
    let start = lines.position(offset).unwrap();
    let end = lines.position(offset + ALIAS.len()).unwrap();
    let warning = json!({
        "source":"parenox-lint", "code":"unused-alias", "severity":2,
        "range":{"start":lines.position(offset + " :as ".len()).unwrap(), "end":end},
        "message":"Namespace alias shared is not used as a prefix in this file"
    });
    // Keep a known type mismatch in both unsaved versions. The actual edits
    // only remove and restore the unused alias from the upstream file.
    let source = format!(
        "{original}\n(defn parenox-lint-pilot-probe {{:t/sig '[:-> int?]}} [] \"not an integer\")\n"
    );
    let probe_line = Lines::new(&source)
        .position(source.rfind("not an integer").unwrap())
        .unwrap()
        .line;
    let file = uri(&path);
    let fixture = Fixture::new("lint pilot");
    let config = fixture.0.join("lint.edn");
    fs::write(&config, "{:rules {:unused-alias :warning}}\n").unwrap();

    let run = |enabled| {
        let child = if enabled {
            lsp_server_args(
                &binary,
                [
                    "lsp",
                    "--alias",
                    "dev",
                    "--lint-config",
                    config.to_str().unwrap(),
                ],
            )
        } else {
            lsp_server_args(&binary, ["lsp", "--alias", "dev"])
        };
        lsp_with_deadline(child, timeout, |mut input, mut output| {
            let mut exchange = |input: &mut ChildStdin, message| {
                let started = Instant::now();
                send_message(input, &message);
                let reply = read_message(&mut output).expect("LSP closed stdout");
                (reply, started.elapsed().as_micros())
            };
            let (initialized, _) = exchange(
                &mut input,
                json!({
                    "jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&project)}
                }),
            );
            let server = &initialized["result"]["serverInfo"];
            assert_eq!(server["name"], "parenox", "{initialized}");
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            );
            let mut samples = Vec::with_capacity(edits);
            let mut typer = Vec::new();
            for version in 1..=1 + edits {
                let has_alias = version % 2 == 1;
                let update = if version == 1 {
                    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                        "textDocument":{"uri":file,"version":version,"languageId":"clojure","text":source}
                    }})
                } else {
                    let (previous_end, text) = if has_alias { (start, ALIAS) } else { (end, "") };
                    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                        "textDocument":{"uri":file,"version":version},"contentChanges":[{
                            "range":{"start":start,"end":previous_end},"text":text
                        }]
                    }})
                };
                let (published, elapsed) = exchange(&mut input, update);
                assert_eq!(
                    published["method"], "textDocument/publishDiagnostics",
                    "{published}"
                );
                assert_eq!(published["params"]["uri"], file);
                assert_eq!(published["params"]["version"], version);
                let diagnostics = published["params"]["diagnostics"].as_array().unwrap();
                let (lint, checked): (Vec<Value>, Vec<Value>) = diagnostics
                    .iter()
                    .cloned()
                    .partition(|diagnostic| diagnostic["source"] == "parenox-lint");
                let expected = if enabled && has_alias {
                    std::slice::from_ref(&warning)
                } else {
                    &[]
                };
                assert_eq!(lint, expected, "version {version}");
                if version == 1 {
                    assert_eq!(checked.len(), 7, "{published}");
                    assert!(
                        checked
                            .iter()
                            .any(|d| d["code"] == "PNX2322"
                                && d["range"]["start"]["line"] == probe_line),
                        "{published}"
                    );
                    typer = checked;
                } else {
                    assert_eq!(checked, typer, "version {version}");
                    samples.push(elapsed);
                }
            }
            let (shutdown, _) = exchange(
                &mut input,
                json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
            );
            assert_eq!(shutdown["id"], 2);
            assert_eq!(shutdown.get("result"), Some(&Value::Null));
            send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
            let summary = json!({
                "server":server,"edits":samples.len(),"type_diagnostics":typer.len(),
                "lint_with_alias":usize::from(enabled),"lint_without_alias":0,
                "publish_us":latencies(samples)
            });
            (summary, typer)
        })
    };
    let (off, off_types) = run(false);
    let (on, on_types) = run(true);
    assert_eq!(off_types, on_types);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    println!(
        "{}",
        json!({"source_bytes":original.len(),"overlay_bytes":source.len(),"off":off,"on":on})
    );
}

fn lsp_with_deadline<T: Send>(
    mut child: Child,
    timeout: Duration,
    run: impl FnOnce(ChildStdin, BufReader<ChildStdout>) -> T + Send,
) -> T {
    let stop = Instant::now() + timeout;
    let input = child.stdin.take().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    thread::scope(|scope| {
        let (done, completion) = mpsc::sync_channel(1);
        let worker = scope.spawn(move || {
            let _ = done.send(run(input, output));
        });
        let result = completion.recv_timeout(stop.saturating_duration_since(Instant::now()));
        if let Err(error) = &result {
            let _ = child.kill();
            let _ = child.wait();
            if let Err(panic) = worker.join()
                && *error == mpsc::RecvTimeoutError::Disconnected
            {
                std::panic::resume_unwind(panic);
            }
        }
        let result = result
            .unwrap_or_else(|error| panic!("LSP probe failed ({timeout:?} deadline): {error}"));
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "LSP exited with {status}");
                return result;
            }
            if Instant::now() >= stop {
                let _ = child.kill();
                let _ = child.wait();
                panic!("LSP did not exit within the {timeout:?} probe deadline");
            }
            thread::sleep(Duration::from_millis(5));
        }
    })
}
