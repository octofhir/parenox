use super::*;

const SOURCE: &str = r#"(ns malli.edn
  (:require [edamame.core :as edamame :refer [parse-string]]
            [fixture.macros :as macros]
            [other.reader :as-alias unloaded]))

(defn parse [x options]
  (edamame/parse-string x (or options {:regex true})))
(defn local [parse-string options] (parse-string 0 options))
(defn skipped [options] (macros/ignore (edamame/parse-string 0 options)))
(defn unknown [options] (unloaded/parse 0 options))
"#;

const EXTERNS: &str = r#"{edamame.core/parse-string [[string? (clojure.spec.alpha/nilable map?) :-> t/any]]
                         other.reader/parse [[string? t/any :-> t/any]]
                         fixture.macros/ignore [[t/any :-> t/any]]}"#;

#[test]
fn full_body_diagnostics_follow_unsaved_provider_edits_and_standalone_buffers() {
    let fixture = Fixture::new("explicit full checking");
    let provider_path = fixture.0.join("src/provider.clj");
    let consumer_path = fixture.0.join("src/consumer.clj");
    let scratch_path = fixture.0.join("scratch.clj");
    let nested_path = fixture.0.join("nested/check.clj");
    let provider = uri(&provider_path);
    let consumer = uri(&consumer_path);
    let scratch = uri(&scratch_path);
    let nested = uri(&nested_path);
    let good = "(ns provider) (def setting 7)";
    let bad = r#"(ns provider) (def setting "wrong")"#;
    let caller =
        "(ns consumer (:require [provider :as p]))\n(defn read-setting [] (inc p/setting))";
    fs::write(&provider_path, good).unwrap();
    fs::write(&consumer_path, caller).unwrap();
    fs::create_dir(fixture.0.join("nested")).unwrap();
    fs::write(fixture.0.join("nested/deps.edn"), r#"{:paths ["."]}"#).unwrap();
    let invalid = "(ns check) (defn invalid [] (inc :wrong))";
    fs::write(&nested_path, invalid).unwrap();
    let open = |uri: &str, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"clojure","version":1,"text":text}
        }})
    };
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":provider,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        open(&consumer, caller),
        open(&provider, good),
        change(2, bad),
        change(3, good),
        open(&scratch, invalid),
        open(&nested, invalid),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ];
    let error_counts = |replies: &[Value], uri: &str| {
        replies
            .iter()
            .filter(|message| {
                message["method"] == "textDocument/publishDiagnostics"
                    && message["params"]["uri"] == uri
            })
            .map(|message| {
                let params = &message["params"];
                let errors = params["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|finding| finding["code"] == "PNX2322")
                    .count();
                (params["version"].as_u64().unwrap(), errors)
            })
            .collect::<Vec<_>>()
    };
    let ordinary = transcript(&messages);
    assert_eq!(error_counts(&ordinary, &consumer), [(1, 0)]);
    assert_eq!(error_counts(&ordinary, &scratch), [(1, 0)]);
    assert_eq!(error_counts(&ordinary, &nested), [(1, 0)]);

    let binary = Path::new(env!("CARGO_BIN_EXE_parenox"));
    let full = transcript_with(
        lsp_server_args(binary, ["lsp", "--check-unannotated"]),
        &messages,
    );
    assert_eq!(error_counts(&full, &consumer), [(1, 0), (1, 1), (1, 0)]);
    assert_eq!(error_counts(&full, &scratch), [(1, 1)]);
    assert_eq!(error_counts(&full, &nested), [(1, 1)]);
    assert_eq!(fs::read_to_string(provider_path).unwrap(), good);
    assert!(!scratch_path.exists());
}

#[test]
fn external_calls_in_untyped_bodies_recheck_overlays_and_extern_edits() {
    let fixture = Fixture::new("untyped externs");
    let path = fixture.0.join("src/edn.cljc");
    let macros = fixture.0.join("src/macros.clj");
    let externs = fixture.0.join("externs.edn");
    let broken = SOURCE.replace("parse-string x ", "parse-string 0 ");
    fs::write(&path, &broken).unwrap();
    fs::write(&macros, "(ns fixture.macros)\n(defmacro ignore [_] nil)").unwrap();
    fs::write(&externs, EXTERNS).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        r#"{:externs ["externs.edn"]}"#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_parenox"))
        .current_dir(&fixture.0)
        .args(["check", "--allow-incomplete", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let cli: Vec<_> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|file| file["diagnostics"].as_array().unwrap())
        .filter(|finding| finding["code"] == "PNX2322")
        .collect();
    let [cli] = cli.as_slice() else {
        panic!("{report}")
    };
    assert_eq!(report["complete"], false);
    assert_eq!(cli["expected"], "String");
    assert_eq!(cli["actual"], "Number");
    assert_eq!(cli["contract"]["name"], "edamame.core/parse-string");
    let start = cli["span"]["start"]["offset"].as_u64().unwrap() as usize;
    let end = cli["span"]["end"]["offset"].as_u64().unwrap() as usize;
    assert_eq!(&broken[start..end], "0");
    fs::write(&path, SOURCE).unwrap();

    let mut child = lsp_server();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut exchange = |message| {
        send_message(&mut input, &message);
        read_message(&mut output).unwrap()
    };
    assert_eq!(
        exchange(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "rootUri":uri(&fixture.0),"capabilities":{"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}
            }})
        )["id"],
        1
    );
    let register = exchange(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
    assert_eq!(register["method"], "client/registerCapability");
    send_message(
        &mut input,
        &json!({"jsonrpc":"2.0","id":register["id"],"result":null}),
    );
    let mut exchange = |message| {
        send_message(&mut input, &message);
        read_message(&mut output).unwrap()
    };
    let open = exchange(
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri(&path),"languageId":"clojure","version":1,"text":SOURCE}
        }}),
    );
    let edit = exchange(
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri(&path),"version":2},"contentChanges":[{"text":broken}]
        }}),
    );
    let watched = || {
        json!({"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles","params":{
            "changes":[{"uri":uri(&externs),"type":2}]
        }})
    };
    fs::write(&externs, "{}").unwrap();
    let removed = exchange(watched());
    fs::write(&externs, EXTERNS).unwrap();
    let restored = exchange(watched());
    assert_eq!(
        exchange(json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}))["id"],
        2
    );
    send_message(&mut input, &json!({"jsonrpc":"2.0","method":"exit"}));
    drop(input);
    assert!(child.wait().unwrap().success());

    for (publication, version, errors) in [
        (open, 1, 0),
        (edit, 2, 1),
        (removed, 2, 0),
        (restored, 2, 1),
    ] {
        assert_eq!(publication["method"], "textDocument/publishDiagnostics");
        assert_eq!(publication["params"]["version"], version);
        let diagnostics = publication["params"]["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics
                .iter()
                .any(|finding| finding["code"] == "PNX9002")
        );
        let invalid: Vec<_> = diagnostics
            .iter()
            .filter(|finding| finding["code"] == "PNX2322")
            .collect();
        assert_eq!(invalid.len(), errors, "{publication}");
        if let [diagnostic] = invalid.as_slice() {
            assert!(diagnostic.get("relatedInformation").is_none());
            assert_eq!(
                diagnostic["range"],
                json!({
                    "start":{"line":6,"character":24},"end":{"line":6,"character":25}
                })
            );
            let message = diagnostic["message"].as_str().unwrap();
            assert_eq!(message.lines().next().unwrap(), cli["message"]);
            assert!(message.contains("edamame.core/parse-string"));
            assert!(message.contains("externs.edn"));
        }
    }
    assert_eq!(fs::read_to_string(path).unwrap(), SOURCE);
}

#[test]
fn extern_locations_follow_the_saved_contract_and_hide_in_dirty_buffers() {
    let fixture = Fixture::new("related externs");
    let path = fixture.0.join("src/app.clj");
    let externs = fixture.0.join("externs.edn");
    let source = r#"(ns app (:require [vendor.words :as w]))
(defn parse {:t/sig '[:-> string?]} [] (do "🦊" (w/read-word 42)))"#;
    let saved = "{#_\"😀\" vendor.words/read-word [string? :-> string?]}\n";
    fs::write(&path, source).unwrap();
    fs::write(&externs, saved).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        r#"{:externs ["externs.edn"]}"#,
    )
    .unwrap();
    #[cfg(unix)]
    let edited = {
        let alias = fixture.0.join("extern alias.edn");
        std::os::unix::fs::symlink(&externs, &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let edited = externs.clone();
    let document = uri(&path);
    let edn = uri(&edited);
    let change = |version, text| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":edn,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let responses = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "rootUri":uri(&fixture.0),"capabilities":{"textDocument":{"publishDiagnostics":{"relatedInformation":true}}}
        }}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":document,"languageId":"clojure","version":1,"text":source}
        }}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":edn,"languageId":"edn","version":1,"text":saved}
        }}),
        change(2, "{}"),
        change(3, "\n{}"),
        json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":edn}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let errors: Vec<_> = responses
        .iter()
        .filter(|message| {
            message["method"] == "textDocument/publishDiagnostics"
                && message["params"]["uri"] == document
        })
        .flat_map(|message| {
            assert_eq!(message["params"]["version"], 1);
            message["params"]["diagnostics"].as_array().unwrap()
        })
        .filter(|finding| finding["code"] == "PNX2322")
        .collect();
    let [initial, dirty, restored] = errors.as_slice() else {
        panic!("{responses:?}");
    };
    assert_eq!(initial, restored);
    let related = initial["relatedInformation"].as_array().unwrap();
    assert_eq!(related.len(), 1);
    assert_eq!(
        related[0]["location"],
        json!({"uri":uri(&externs),"range":{
            "start":{"line":0,"character":8},"end":{"line":0,"character":30}
        }})
    );
    assert!(
        related[0]["message"]
            .as_str()
            .unwrap()
            .contains("vendor.words/read-word")
    );
    let mut without_location = (*initial).clone();
    without_location
        .as_object_mut()
        .unwrap()
        .remove("relatedInformation");
    assert_eq!(&without_location, *dirty);
    assert_eq!(fs::read_to_string(externs).unwrap(), saved);
}
#[test]
fn calls_to_factory_initialized_vars_report_the_extern_origin_in_editor_overlays() {
    let fixture = Fixture::new("factory extern");
    let path = fixture.0.join("src/consumer.clj");
    let document = uri(&path);
    let source = r#"(ns consumer (:require [demo.factory :as f]))
(def render (f/build 42))
(defn use-render {:t/sig '[:-> number?]} [] (render "ready"))"#;
    let edited = source.replace("\"ready\"", "false");
    fs::write(&path, source).unwrap();
    fs::write(
        fixture.0.join("parenox.edn"),
        r#"{:externs ["factory.edn"]}"#,
    )
    .unwrap();
    fs::write(
        fixture.0.join("factory.edn"),
        "{demo.factory/build [number? :-> (clojure.spec.alpha/fspec :args (clojure.spec.alpha/cat :name string?) :ret number?)]}",
    )
    .unwrap();
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":document,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":document,"version":1,"languageId":"clojure","text":source
        }}}),
        change(2, &edited),
        change(3, source),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    for (version, expected) in [(1, 0), (2, 1), (3, 0)] {
        let document = messages
            .iter()
            .find(|message| {
                message["method"] == "textDocument/publishDiagnostics"
                    && message["params"]["version"] == version
                    && message["params"]["uri"] == uri(&path)
            })
            .unwrap();
        let errors = document["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|finding| finding["severity"] == 1)
            .collect::<Vec<_>>();
        assert_eq!(errors.len(), expected, "{document}");
        if let [error] = errors.as_slice() {
            let line = edited.lines().nth(2).unwrap();
            let start = line.find("false").unwrap();
            assert_eq!(error["code"], "PNX2322");
            assert_eq!(
                error["range"],
                json!({
                    "start":{"line":2,"character":start},
                    "end":{"line":2,"character":start+5}
                })
            );
            let message = error["message"].as_str().unwrap();
            assert!(message.contains("expected String, got false"), "{message}");
            assert!(message.contains("demo.factory/build"));
            assert!(message.contains("factory.edn"));
        }
    }
}

#[test]
fn top_level_source_call_arguments_are_checked_in_editor_overlays() {
    let fixture = Fixture::new("top level source call");
    let path = fixture.0.join("src/consumer.clj");
    let document = uri(&path);
    let source = "(ns consumer (:require [registry :as r]))\n(r/install (inc 1))";
    let edited = source.replace("inc 1", "inc \"wrong\"");
    fs::write(&path, source).unwrap();
    fs::write(
        fixture.0.join("src/registry.clj"),
        "(ns registry) (defn install [value] (identity value))",
    )
    .unwrap();
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":document,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":document,"version":1,"languageId":"clojure","text":source
        }}}),
        change(2, &edited),
        change(3, source),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    for version in [1, 2, 3] {
        let diagnostics = messages
            .iter()
            .find(|message| {
                message["method"] == "textDocument/publishDiagnostics"
                    && message["params"]["version"] == version
                    && message["params"]["uri"] == document
            })
            .unwrap()["params"]["diagnostics"]
            .as_array()
            .unwrap();
        let [finding] = diagnostics.as_slice() else {
            panic!("{diagnostics:?}");
        };
        if version == 2 {
            assert_eq!(finding["code"], "PNX2322");
            assert_eq!(finding["severity"], 1);
            assert_eq!(
                finding["range"],
                json!({"start":{"line":1,"character":16},"end":{"line":1,"character":23}})
            );
        } else {
            assert_eq!(finding["code"], "PNX9001");
            assert_eq!(finding["severity"], 2);
        }
    }
}

#[test]
fn editor_explains_map_fields_inferred_from_a_source_initializer_contract() {
    let fixture = Fixture::new("initializer return map");
    let path = fixture.0.join("src/consumer.clj");
    let document = uri(&path);
    let source = r#"(ns consumer (:require [settings :as s]))
(def ui (s/fetch 42))
(defn enabled {:t/sig '[:-> #{false}]} [] (:enabled ui))"#;
    let edited = source.replace("#{false}", "#{true}");
    fs::write(&path, source).unwrap();
    fs::write(
        fixture.0.join("src/settings.clj"),
        r#"(ns settings) (defn fetch {:t/sig '[number? :-> {:enabled #{false}}]} [_] {:enabled false})"#,
    )
    .unwrap();
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":document,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":document,"version":1,"languageId":"clojure","text":source
        }}}),
        change(2, &edited),
        change(3, source),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    for version in [1, 2, 3] {
        let diagnostics = messages
            .iter()
            .find(|message| {
                message["method"] == "textDocument/publishDiagnostics"
                    && message["params"]["version"] == version
                    && message["params"]["uri"] == document
            })
            .unwrap()["params"]["diagnostics"]
            .as_array()
            .unwrap();
        let errors: Vec<_> = diagnostics
            .iter()
            .filter(|finding| finding["severity"] == 1)
            .collect();
        if version == 2 {
            let [finding] = errors.as_slice() else {
                panic!("{diagnostics:?}");
            };
            let line = edited.lines().nth(2).unwrap();
            let start = line.find("(:enabled ui)").unwrap();
            assert_eq!(finding["code"], "PNX2322");
            assert_eq!(
                finding["range"],
                json!({"start":{"line":2,"character":start},"end":{"line":2,"character":line.len()-1}})
            );
            let message = finding["message"].as_str().unwrap();
            assert!(message.contains("expected true, got false"), "{message}");
            assert!(message.contains("settings/fetch"), "{message}");
        } else {
            assert!(errors.is_empty(), "{diagnostics:?}");
        }
    }
}

#[test]
fn nested_inferred_types_survive_editor_changes_and_point_to_the_provider() {
    let fixture = Fixture::new("nested inferred result");
    let path = fixture.0.join("src/consumer.clj");
    let document = uri(&path);
    let source = r#"(ns consumer (:require [payload :as p]))
(defn enabled {:t/sig '[:-> #{true}]} [] (first (:flags (first (p/wrap true)))))"#;
    let edited = source.replace("wrap true", "wrap false");
    fs::write(&path, source).unwrap();
    fs::write(
        fixture.0.join("src/payload.clj"),
        "(ns payload) (defn wrap [enabled] [{:flags [enabled :stable]}])",
    )
    .unwrap();
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":document,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let messages = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":document,"version":1,"languageId":"clojure","text":source
        }}}),
        change(2, &edited),
        change(3, source),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    for version in [1, 2, 3] {
        let diagnostics = messages
            .iter()
            .find(|message| {
                message["method"] == "textDocument/publishDiagnostics"
                    && message["params"]["version"] == version
                    && message["params"]["uri"] == document
            })
            .unwrap()["params"]["diagnostics"]
            .as_array()
            .unwrap();
        if version == 2 {
            let [error] = diagnostics.as_slice() else {
                panic!("{diagnostics:?}");
            };
            let line = edited.lines().nth(1).unwrap();
            let start = line.find("(first (:flags").unwrap();
            assert_eq!(error["code"], "PNX2322");
            assert_eq!(
                error["range"],
                json!({"start":{"line":1,"character":start},"end":{"line":1,"character":line.len()-1}})
            );
            let message = error["message"].as_str().unwrap();
            assert!(message.contains("expected true, got false"), "{message}");
            assert!(message.contains("payload/wrap"), "{message}");
        } else {
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
        }
    }
}
