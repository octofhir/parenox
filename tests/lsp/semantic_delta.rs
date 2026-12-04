use super::*;

fn apply_delta(before: &Value, change: &Value) -> Vec<Value> {
    let mut data = before["data"].as_array().unwrap().clone();
    for edit in change["edits"].as_array().unwrap().iter().rev() {
        let start = edit["start"].as_u64().unwrap() as usize;
        let delete = edit["deleteCount"].as_u64().unwrap() as usize;
        let inserted = edit["data"].as_array().into_iter().flatten().cloned();
        data.splice(start..start + delete, inserted);
    }
    data
}

#[test]
fn semantic_token_deltas_reuse_results_and_follow_dependency_edits() {
    let fixture = Fixture::new("semantic token deltas");
    let provider_path = fixture.0.join("src/provider.clj");
    let consumer_path = fixture.0.join("src/consumer.clj");
    let original = "(ns provider)\n(defn shape [x] x)\n";
    let provider_edit = "(ns provider)\n(defmacro shape [x] x)\n";
    let consumer_source = "(ns consumer (:require [provider :as p]))\n\
        (defn run [x] (p/shape x))\n";
    fs::write(&provider_path, original).unwrap();
    fs::write(&consumer_path, consumer_source).unwrap();
    let provider = uri(&provider_path);
    let consumer = uri(&consumer_path);

    lsp_with_deadline(
        lsp_server(),
        Duration::from_secs(15),
        |mut input, mut output| {
            let open = |input: &mut ChildStdin, uri: &str, text: &str| {
                send_message(
                    input,
                    &json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                        "textDocument":{"uri":uri,"languageId":"clojure","version":1,"text":text}
                    }}),
                );
            };
            let change = |input: &mut ChildStdin, uri: &str, version: u32, text: &str| {
                send_message(
                    input,
                    &json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                        "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
                    }}),
                );
            };
            let mut next_id = 1;
            let mut request = |input: &mut ChildStdin,
                               output: &mut BufReader<ChildStdout>,
                               method: &str,
                               params: Value| {
                let id = next_id;
                next_id += 1;
                send_message(
                    input,
                    &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                );
                let reply = read_message(output).unwrap();
                assert_eq!(reply["id"], id, "{reply}");
                assert!(reply.get("error").is_none(), "{reply}");
                reply["result"].clone()
            };
            let init = request(
                &mut input,
                &mut output,
                "initialize",
                json!({
                    "rootUri":uri(&fixture.0),
                    "capabilities":{"textDocument":{"diagnostic":{},"semanticTokens":{
                        "requests":{"full":{"delta":true},"range":true},"formats":["relative"],
                        "tokenTypes":["macro","function"],"tokenModifiers":[]
                    }}}
                }),
            );
            assert_eq!(
                init["capabilities"]["semanticTokensProvider"]["full"],
                json!({"delta":true})
            );
            open(&mut input, &provider, original);
            open(&mut input, &consumer, consumer_source);

            let full_params = json!({"textDocument":{"uri":consumer}});
            let delta_params =
                |id: &Value| json!({"textDocument":{"uri":consumer},"previousResultId":id});
            let full = "textDocument/semanticTokens/full";
            let delta = "textDocument/semanticTokens/full/delta";
            let first = request(&mut input, &mut output, full, full_params.clone());
            let first_id = &first["resultId"];
            assert!(first_id.is_string());
            assert!(!first["data"].as_array().unwrap().is_empty());
            let range = request(
                &mut input,
                &mut output,
                "textDocument/semanticTokens/range",
                json!({
                    "textDocument":{"uri":consumer},
                    "range":{"start":{"line":1,"character":0},"end":{"line":2,"character":0}}
                }),
            );
            assert!(range.get("resultId").is_none());
            assert_eq!(
                request(&mut input, &mut output, delta, delta_params(first_id)),
                json!({"resultId": first_id, "edits":[]})
            );

            change(&mut input, &provider, 2, provider_edit);
            let dependency = request(&mut input, &mut output, delta, delta_params(first_id));
            assert_ne!(&dependency["resultId"], first_id);
            let provider_tokens = request(&mut input, &mut output, full, full_params.clone());
            assert_ne!(provider_tokens["data"], first["data"]);
            assert_eq!(
                provider_tokens["data"],
                json!(apply_delta(&first, &dependency))
            );

            change(&mut input, &consumer, 2, &format!("\n{consumer_source}"));
            let moved = request(
                &mut input,
                &mut output,
                delta,
                delta_params(&dependency["resultId"]),
            );
            let recovered = request(&mut input, &mut output, delta, delta_params(first_id));
            assert!(recovered.get("edits").is_none());
            assert_eq!(recovered["resultId"], moved["resultId"]);
            assert_eq!(
                recovered["data"],
                json!(apply_delta(&provider_tokens, &moved))
            );

            change(&mut input, &consumer, 3, "");
            let deleted = request(
                &mut input,
                &mut output,
                delta,
                delta_params(&moved["resultId"]),
            );
            assert!(apply_delta(&recovered, &deleted).is_empty());
            assert_eq!(
                request(&mut input, &mut output, full, full_params.clone())["data"],
                json!([])
            );

            send_message(
                &mut input,
                &json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":full_params}),
            );
            open(&mut input, &consumer, consumer_source);
            let reopened = request(
                &mut input,
                &mut output,
                delta,
                delta_params(&moved["resultId"]),
            );
            assert!(reopened.get("edits").is_none());
            assert_ne!(reopened["resultId"], moved["resultId"]);
            assert_eq!(reopened["data"], provider_tokens["data"]);

            request(&mut input, &mut output, "shutdown", Value::Null);
            send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
        },
    );
}
