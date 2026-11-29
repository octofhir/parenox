use super::*;

#[test]
fn hover_shows_the_lookup_type_at_each_evaluated_keyword_occurrence() {
    let fixture = Fixture::new("lookup hover");
    let path = fixture.0.join("src/lookup_hover.clj");
    let document = uri(&path);
    let source = r#"(ns lookup-hover (:require [clojure.spec.alpha :as s]))
(s/def ::path string?)
(defn uri {:t/sig '[{:path (s/nilable string?)} :-> string?]} [ref]
  (if (nil? (:path ref))
    "missing"
    (do "🦊" (subs (:path ref) 0))))
(defn fallback {:t/sig '[:-> string?]} [] (get {} :path "fallback"))
(defn nested {:t/sig '[{:ref {:path string?}} :-> string?]} [base]
  (get-in base [:ref :path]))
(defn data {:t/sig '[:-> t/any]} [] {:path '(:path {})})
(defn shadow {:t/sig '[(s/fspec :args (s/cat :m map? :k keyword?) :ret string?) :-> string?]} [get]
  (get {} :path))
(defn with-default {:t/sig '[:-> string?]} [] (get-in {} [:missing :path] "fallback"))
(defn via-route {:t/sig '[{:ref {:path (s/nilable string?)}} :-> string?]} [base]
  (let [route [:ref :path]]
    (if (some? (get-in base route)) (subs (get-in base [:ref :path]) 0) "missing")))
(defn via-entry {:t/sig '[(t/map {:opt {:path string?}}) :-> string?]} [base]
  (let [entry (find base :path)]
    (if entry (subs (:path base) 0) "missing")))
(defn via-flag {:t/sig '[(t/map {:opt {:path string?}}) :-> string?]} [base]
  (let [present? (contains? base :path)]
    (if present? (subs (:path base) 0) "missing")))
"#;
    fs::write(&path, source).unwrap();
    let broken = source.replace("(nil? (:path ref))", "(some? (:path ref))");
    let at = |text: &str, line, keyword: &str| {
        let row = text.lines().nth(line).unwrap();
        row[..row.rfind(keyword).unwrap()].encode_utf16().count()
    };
    let hover = |id, text, line, keyword| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/hover","params":{
            "textDocument":{"uri":document},"position":{"line":line,"character":at(text,line,keyword)+1}
        }})
    };
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":document,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let replies = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":document,"languageId":"clojure","version":1,"text":source}
        }}),
        hover(2, source, 1, "::path"),
        hover(3, source, 3, ":path"),
        hover(4, source, 5, ":path"),
        hover(5, source, 6, ":path"),
        hover(6, source, 8, ":ref"),
        hover(7, source, 8, ":path"),
        hover(8, source, 9, ":path"),
        hover(9, source, 11, ":path"),
        change(2, &broken),
        hover(10, &broken, 5, ":path"),
        change(3, source),
        hover(11, source, 5, ":path"),
        hover(12, source, 12, ":path"),
        hover(13, source, 15, ":path"),
        hover(14, source, 18, ":path"),
        hover(15, source, 21, ":path"),
        json!({"jsonrpc":"2.0","id":16,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id| &replies.iter().find(|reply| reply["id"] == id).unwrap()["result"];
    let spec = result(2)["contents"]["value"].as_str().unwrap();
    assert!(
        spec.contains("Inferred from s/def") && spec.contains("Input type String"),
        "{spec}"
    );
    for (id, line, key, inferred) in [
        (3, 3, ":path", "Nil | String"),
        (4, 5, ":path", "String"),
        (5, 6, ":path", "\"fallback\""),
        (6, 8, ":ref", "{:path: String}"),
        (7, 8, ":path", "String"),
        (10, 5, ":path", "Nil"),
        (11, 5, ":path", "String"),
        (12, 12, ":path", "\"fallback\""),
        (13, 15, ":path", "String"),
        (14, 18, ":path", "String"),
        (15, 21, ":path", "String"),
    ] {
        let start = at(source, line, key);
        let hover = result(id);
        assert_eq!(hover["contents"]["value"], format!("{key}\n{inferred}"));
        assert_eq!(
            hover["range"],
            json!({
                "start":{"line":line,"character":start},"end":{"line":line,"character":start+key.len()}
            })
        );
    }
    assert_eq!(result(8), &Value::Null);
    assert_eq!(result(9), &Value::Null);
    let diagnostics = |version| {
        replies
            .iter()
            .find(|reply| {
                reply["method"] == "textDocument/publishDiagnostics"
                    && reply["params"]["version"] == version
            })
            .unwrap()["params"]["diagnostics"]
            .as_array()
            .unwrap()
    };
    assert!(diagnostics(1).is_empty());
    let [diagnostic] = diagnostics(2).as_slice() else {
        panic!("{replies:#?}")
    };
    assert_eq!(diagnostic["code"], "PNX2322");
    assert!(diagnostics(3).is_empty());
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}

#[test]
fn editing_index_guards_publishes_current_index_and_lookup_diagnostics() {
    let fixture = Fixture::new("ranged index");
    let document = uri(&fixture.0.join("src/indices.clj"));
    let source = r#"(ns indices (:require [clojure.spec.alpha :as s]))
(defn choice {:t/sig '[(s/int-in 0 2) :-> #{:first :second}]} [i]
  (nth [:first :second] i))
(defn visible {:t/sig '[boolean? any? :-> #{:first :second :missing}]} [long? i]
  (let [xs (if long? [:first :second] [:first])
        valid? (s/int-in-range? 0 (count xs) i)]
    (if valid? (xs i) :missing)))
(defn option {:t/sig '[boolean? boolean? :-> #{:first :second :missing}]} [long? first?]
  (let [xs (if long? [:first :second] [:first])
        i (if first? 0 1)]
    (if (s/int-in-range? 0 (count xs) i) (get xs i :wrong) :missing)))
(defn path-option {:t/sig '[boolean? boolean? :-> #{:first :second :missing}]} [long? first?]
  (let [xs (if long? [{:label :first} {:label :second}] [])
        i (if first? 0 1)]
    (if (s/int-in-range? 0 (count xs) i) (get-in xs [i :label] :wrong) :missing)))
(defn contained {:t/sig '[boolean? (s/int-in -1 3) :-> #{:first :second :outside}]} [long? i]
  (let [xs (if long? [:first :second] [:first])]
    (if (contains? xs i) (nth xs i :unreachable) :outside)))
(defn wide-option {:t/sig '[int? :-> #{:first :outside}]} [i]
  (get [:first] i :outside))
"#;
    let edited = source
        .replace("s/int-in 0 2", "s/int-in 2 4")
        .replace("(xs i)", "([] i)")
        .replace("(get xs i :wrong)", "(get [] i :wrong)")
        .replace("[i :label]", "[i :absent]")
        .replace("(s/int-in -1 3)", "(s/and int? #{4294967296})")
        .replace("(get [:first] i :outside)", "(get [:first] i :wrong)");
    let change = |version, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":document,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let replies = transcript(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":uri(&fixture.0)}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":document,"languageId":"clojure","version":1,"text":source}
        }}),
        change(2, &edited),
        change(3, source),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let diagnostics = |version| {
        replies
            .iter()
            .find_map(|reply| {
                let params = &reply["params"];
                (reply["method"] == "textDocument/publishDiagnostics"
                    && params["uri"] == document
                    && params["version"] == version)
                    .then(|| params["diagnostics"].as_array().unwrap().as_slice())
            })
            .unwrap()
    };
    assert!(diagnostics(1).is_empty(), "{replies:#?}");
    let findings = diagnostics(2);
    if findings.len() != 6 {
        panic!("{replies:#?}")
    }
    let line = 17;
    let row = edited.lines().nth(line).unwrap();
    let column = row.find(" i :unreachable").unwrap() + 1;
    assert!(
        findings.iter().any(|finding| {
            finding["code"] == "PNX2801"
                && finding["range"]
                    == json!({
                        "start":{"line":line,"character":column},
                        "end":{"line":line,"character":column+1}
                    })
                && finding["message"]
                    .as_str()
                    .unwrap()
                    .contains("outside the JVM int range")
        }),
        "{findings:#?}"
    );
    for line in [2, 6] {
        let row = edited.lines().nth(line).unwrap();
        let column = row.rfind(" i)").unwrap() + 1;
        assert!(
            findings.iter().any(|finding| {
                finding["code"] == "PNX2801"
                    && finding["range"]
                        == json!({
                            "start":{"line":line,"character":column},
                            "end":{"line":line,"character":column+1}
                        })
            }),
            "{findings:#?}"
        );
    }
    for line in [8, 12, 19] {
        assert!(
            findings.iter().any(|finding| {
                finding["code"] == "PNX2322"
                    && finding["range"]["start"]["line"] == line
                    && finding["message"].as_str().unwrap().contains(":wrong")
            }),
            "{findings:#?}"
        );
    }
    assert!(diagnostics(3).is_empty(), "{replies:#?}");
}
