use super::*;

#[test]
fn pull_diagnostics_reuses_results_and_refreshes_unchanged_consumers() {
    let fixture = Fixture::new("pull diagnostics");
    let provider_path = fixture.0.join("src/provider.clj");
    let consumer_path = fixture.0.join("src/consumer.clj");
    let good = "(ns provider) (def setting 7)";
    let bad = r#"(ns provider) (def setting "wrong")"#;
    let source = "(ns consumer (:require [provider :as p]))\n\
        (defn read-setting {:t/sig '[:-> int?]} [] (inc p/setting))";
    fs::write(&provider_path, good).unwrap();
    fs::write(&consumer_path, source).unwrap();
    let provider = uri(&provider_path);
    let consumer = uri(&consumer_path);
    lsp_with_deadline(
        lsp_server(),
        Duration::from_secs(15),
        |mut input, mut output| {
            let send_open = |input: &mut ChildStdin, uri: &str, text: &str| {
                send_message(
                    input,
                    &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                        "textDocument":{"uri":uri,"languageId":"clojure","version":1,"text":text}
                    }}),
                );
            };
            let pull = |input: &mut ChildStdin,
                        output: &mut BufReader<ChildStdout>,
                        id,
                        previous: Option<&str>| {
                let mut params = json!({"textDocument":{"uri":consumer}});
                if let Some(previous) = previous {
                    params["previousResultId"] = json!(previous);
                }
                send_message(
                    input,
                    &json!({"jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic","params":params}),
                );
                let reply = read_message(output).unwrap();
                assert_eq!(reply["id"], id, "{reply}");
                reply["result"].clone()
            };
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "rootUri":uri(&fixture.0), "capabilities":{
                        "textDocument":{"diagnostic":{}}, "workspace":{"diagnostics":{"refreshSupport":true}}
                    }
                }}),
            );
            let initialized = read_message(&mut output).unwrap();
            assert_eq!(
                initialized["result"]["capabilities"]["diagnosticProvider"],
                json!({"interFileDependencies":true,"workspaceDiagnostics":false})
            );
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            );
            send_open(&mut input, &consumer, source);
            let clean = pull(&mut input, &mut output, 2, None);
            assert_eq!(clean["kind"], "full");
            assert_eq!(clean["items"], json!([]));
            let clean_id = clean["resultId"].as_str().unwrap();
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                    "textDocument":{"uri":consumer,"version":2},"contentChanges":[{"text":format!("{source}\n")}]
                }}),
            );
            assert_eq!(
                pull(&mut input, &mut output, 3, Some(clean_id)),
                json!({"kind":"unchanged","resultId":clean_id})
            );

            send_open(&mut input, &provider, good);
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                    "textDocument":{"uri":provider,"version":2},"contentChanges":[{"text":bad}]
                }}),
            );
            let refresh = read_message(&mut output).unwrap();
            assert_eq!(refresh["method"], "workspace/diagnostic/refresh");
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","id":refresh["id"],"result":null}),
            );
            let changed = pull(&mut input, &mut output, 4, Some(clean_id));
            assert_eq!(changed["kind"], "full");
            assert_ne!(changed["resultId"], clean_id);
            let errors = changed["items"].as_array().unwrap();
            assert_eq!(errors.len(), 1, "{changed}");
            assert_eq!(errors[0]["code"], "PNX2322");
            let error_id = changed["resultId"].as_str().unwrap();
            assert_eq!(
                pull(&mut input, &mut output, 5, Some(error_id)),
                json!({"kind":"unchanged","resultId":error_id})
            );

            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{
                    "textDocument":{"uri":provider}
                }}),
            );
            let refreshed = read_message(&mut output).unwrap();
            assert_eq!(refreshed["method"], "workspace/diagnostic/refresh");
            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","id":refreshed["id"],"result":null}),
            );
            let restored = pull(&mut input, &mut output, 6, Some(error_id));
            assert_eq!(restored["kind"], "full");
            assert_eq!(restored["items"], json!([]));
            assert_ne!(restored["resultId"], error_id);

            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","id":7,"method":"shutdown"}),
            );
            assert_eq!(read_message(&mut output).unwrap()["id"], 7);
            send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
        },
    );
    assert_eq!(fs::read_to_string(provider_path).unwrap(), good);
}
