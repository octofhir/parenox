use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start() -> Self {
        Self::start_with_args(&[])
    }

    fn start_with_args(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_parenox"))
            .arg("serve")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn send(&mut self, request: Value) -> Value {
        writeln!(self.input, "{request}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], request["id"], "{response}");
        response
    }

    fn result(&mut self, request: Value) -> Value {
        let mut response = self.send(request);
        assert!(response["result"].is_object(), "{response}");
        response["result"].take()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("parenox {name} {}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_parenox"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CONSUMER: &str = r#"(ns app (:require [store :as store]))
    (defn title {:t/sig '[string? :-> string?]} [name]
      (db/title (store/normalize name)))"#;
const PROVIDER: &str = r#"(ns store)
    (defn normalize "Normalize a name." {:t/sig '[string? :-> string?]} [name] (str name))"#;
const EXTERNS: &str = "{db/title [string? :-> string?]}";

#[test]
fn opens_project_configuration_and_keeps_edits_in_memory() {
    let root = Fixture::new("agent project");
    fs::create_dir(root.0.join("src")).unwrap();
    fs::create_dir(root.0.join("test")).unwrap();
    for (path, source) in [
        (
            "deps.edn",
            r#"{:paths ["src"] :aliases {:test {:extra-paths ["test"]}}}"#,
        ),
        ("parenox.edn", r#"{:dependency-externs ["api.edn"]}"#),
        ("api.edn", EXTERNS),
        ("src/store.clj", PROVIDER),
        ("test/caller.cljc", CONSUMER),
    ] {
        fs::write(root.0.join(path), source).unwrap();
    }
    let caller = root.0.join("test/caller.cljc");
    let mut client = Client::start();
    let opened = client.result(json!({
        "op": "open_project", "root": root.0, "aliases": ["test"]
    }));
    let cli = root.cli(&["check", "--alias", "test", "--json"]);
    assert!(cli.status.success());
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["complete"], true);
    assert_eq!(opened["files"].as_array().unwrap().len(), 3);

    let target = client.result(json!({
        "op": "definition", "path": caller, "offset": CONSUMER.find("store/normalize").unwrap()
    }));
    assert_eq!(target["path"], json!(root.0.join("src/store.clj")));
    let hover = client.result(json!({
        "op": "hover", "path": caller, "offset": CONSUMER.find("store/normalize").unwrap()
    }));
    assert_eq!(hover["name"], "store/normalize");
    assert_eq!(hover["signatures"], json!(["[String -> String]"]));
    assert_eq!(hover["contract"]["kind"], "t_sig");
    assert_eq!(hover["contract"]["path"], target["path"]);
    assert_eq!(hover["documentation"], "Normalize a name.");
    assert_eq!(hover["arglists"], json!(["[name]"]));

    let changed = client.result(json!({
        "op": "update", "changes": [{
            "path": caller, "source": CONSUMER.replace("store/normalize name", "store/normalize 42")
        }]
    }));
    assert_eq!(changed["stats"]["parsed_files"], 1);
    assert_eq!(changed["files"][1]["diagnostics"][0]["code"], "PNX2322");
    assert_eq!(fs::read_to_string(&caller).unwrap(), CONSUMER);

    let failed = client.send(json!({
        "op": "open_project", "root": root.0, "aliases": ["absent"]
    }));
    assert_eq!(failed["error"]["code"], "invalid_request");
    let retained = client.result(json!({ "op": "update" }));
    assert_eq!(
        retained["files"][1]["diagnostics"],
        changed["files"][1]["diagnostics"]
    );

    let provider = root.0.join("src/store.clj");
    let extra = root.0.join("test/extra.clj");
    fs::write(&provider, PROVIDER.replace("[string? :->", "[number? :->")).unwrap();
    fs::write(&extra, "(ns extra)").unwrap();
    let refreshed = client.result(json!({ "op": "refresh_project" }));
    assert_eq!(refreshed["ok"], true, "{refreshed}");
    assert_eq!(refreshed["files"].as_array().unwrap().len(), 4);
    assert_eq!(refreshed["stats"]["parsed_files"], 2);
    client.result(json!({ "op": "update", "remove": [extra] }));
    let manifest = fs::read_to_string(root.0.join("deps.edn")).unwrap();
    fs::write(root.0.join("deps.edn"), "{:paths [\"src\"}").unwrap();
    let failed = client.send(json!({ "op": "refresh_project" }));
    assert_eq!(failed["error"]["code"], "invalid_request");
    assert_eq!(client.result(json!({ "op": "update" }))["ok"], true);
    fs::write(root.0.join("deps.edn"), manifest).unwrap();
    assert_eq!(
        client.result(json!({ "op": "refresh_project" }))["files"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(fs::read_to_string(&caller).unwrap(), CONSUMER);

    fs::write(&provider, PROVIDER).unwrap();
    fs::remove_file(&extra).unwrap();

    let classpath = std::env::join_paths(["src", "test"]).unwrap();
    fs::write(root.0.join("classpath.txt"), classpath.to_str().unwrap()).unwrap();
    let reopened = client.result(json!({
        "op":"open_project","root":root.0,"classpath":"classpath.txt"
    }));
    assert_eq!(reopened["ok"], true, "{reopened}");
    assert_eq!(reopened["files"].as_array().unwrap().len(), 3);

    let api = root.0.join("api.edn");
    client.result(json!({ "op": "update", "externs": { "path": api, "source": EXTERNS } }));
    fs::remove_file(&api).unwrap();
    assert_eq!(
        client.result(json!({ "op": "refresh_project" }))["ok"],
        true
    );

    let updated = PROVIDER
        .replace("Normalize a name.", "Normalize a patient label.")
        .replace("[name] (str name)", "[label] (str label)");
    let changed = client.result(json!({
        "op": "update", "changes": [{"path": provider, "source": updated}]
    }));
    assert_eq!(changed["ok"], true, "{changed}");
    let hover = client.result(json!({
        "op": "hover", "path": caller, "offset": CONSUMER.find("store/normalize").unwrap()
    }));
    assert_eq!(hover["name"], "store/normalize");
    assert_eq!(hover["signatures"], json!(["[String -> String]"]));
    assert_eq!(hover["contract"]["kind"], "t_sig");
    assert_eq!(hover["documentation"], "Normalize a patient label.");
    assert_eq!(hover["arglists"], json!(["[label]"]));
    assert_eq!(fs::read_to_string(provider).unwrap(), PROVIDER);
}

#[test]
fn full_agent_checks_reuse_unchanged_unannotated_bodies() {
    let mut client = Client::start_with_args(&["--check-unannotated"]);
    let opened = client.result(json!({
        "op": "open", "files": [
            {"path": "app.clj", "source": "(ns app) (defn answer [] (inc nil))"},
            {"path": "side.clj", "source": "(ns side) (defn other [] 42)"}
        ]
    }));
    assert_eq!(opened["stats"]["checked_functions"], 2, "{opened}");
    let has_mismatch = |report: &Value| {
        report["files"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "PNX2322")
    };
    assert!(has_mismatch(&opened), "{opened}");
    let repeated = client.result(json!({"op": "update"}));
    assert_eq!(repeated["stats"]["checked_functions"], 0, "{repeated}");
    assert_eq!(repeated["stats"]["reused_functions"], 2, "{repeated}");
    assert_eq!(
        repeated["files"][0]["diagnostics"],
        opened["files"][0]["diagnostics"]
    );
    let edited = client.result(json!({
        "op": "update", "changes": [
            {"path": "app.clj", "source": "(ns app) (defn answer [] (inc 41))"}
        ]
    }));
    assert_eq!(edited["stats"]["checked_functions"], 1, "{edited}");
    assert_eq!(edited["stats"]["reused_functions"], 1, "{edited}");
    assert!(!has_mismatch(&edited), "{edited}");
}

#[test]
fn edits_checks_and_formats_a_project_then_runs_a_local_namespace() {
    let root = Fixture::new("CI workflow");
    fs::create_dir_all(root.0.join("src/ci")).unwrap();
    fs::create_dir_all(root.0.join("commands/ci")).unwrap();
    fs::write(
        root.0.join("deps.edn"),
        r#"{:paths ["src"] :aliases {:report {:extra-paths ["commands"]}}}"#,
    )
    .unwrap();
    fs::write(
        root.0.join("src/ci/inputs.cljc"),
        "(ns ci.inputs)\n(def base #?(:clj 41 :cljs 0))\n",
    )
    .unwrap();
    let path = root.0.join("src/build.clj");
    let broken = concat!(
        "(ns build (:require [ci.inputs :as input]))\n",
        "(defn answer {:t/sig '[:-> int?]} []\n",
        "    (inc   \"bad\"))\n(do)\n",
    );
    fs::write(&path, broken).unwrap();
    let mut client = Client::start();
    let opened = client.result(json!({"op": "open_project", "root": root.0}));
    assert_eq!(opened["ok"], false, "{opened}");
    assert_eq!(opened["files"][0]["diagnostics"][0]["code"], "PNX2322");

    let fixed = broken.replace("\"bad\"", "input/base");
    let updated = client.result(json!({
        "op": "update", "changes": [{"path": path, "source": fixed}]
    }));
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["complete"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    fs::write(&path, &fixed).unwrap();

    let checked = root.cli(&["check", "--json"]);
    assert!(checked.status.success(), "{checked:?}");
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(
        checked["files"][0]["source_hash"],
        updated["files"][0]["source_hash"]
    );
    assert_eq!(
        checked["files"][0]["diagnostics"],
        updated["files"][0]["diagnostics"]
    );

    assert_eq!(root.cli(&["fmt", "--check"]).status.code(), Some(1));
    let formatted = root.cli(&["fmt", "--write"]);
    assert!(formatted.status.success(), "{formatted:?}");
    assert!(root.cli(&["fmt", "--check"]).status.success());
    assert_ne!(fs::read_to_string(&path).unwrap(), fixed);
    assert!(root.cli(&["check"]).status.success());

    let lint = root.cli(&["lint", "--fail-level", "error", "--format", "json"]);
    assert!(lint.status.success(), "{lint:?}");
    let lint: Value = serde_json::from_slice(&lint.stdout).unwrap();
    assert_eq!(lint["findings"][0]["code"], "empty-do");
    assert_eq!(lint["findings"][0]["level"], "warning");

    // Load the same portable source the checker found through deps.edn.
    fs::write(
        root.0.join("commands/ci/report.clj"),
        concat!(
            "(ns ci.report (:require [ci.inputs :as input]))\n",
            "(defn -main [] (prn ((fn [] (inc input/base)))))\n",
        ),
    )
    .unwrap();
    let run = root.cli(&[
        "run",
        "--backend",
        "parenox",
        "--alias",
        "report",
        "--main",
        "ci.report",
    ]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"42\n");
    assert!(run.stderr.is_empty(), "{run:?}");
}

#[test]
fn agent_hover_reads_the_current_overlay_and_reports_untyped_vars() {
    let mut client = Client::start();
    let app = "(ns app (:require [store :as p])) (defn f [] (p/label))";
    let hover = || json!({"op":"hover","path":"app.cljc","offset":app.find("p/label").unwrap()});
    let first = client.send(hover());
    assert_eq!(first["error"]["code"], "invalid_request");
    client.result(json!({"op":"open","files":[
        {"path":"app.cljc","source":app},
        {"path":"store.clj","source":"(ns store) (defn label [] (str \"a\"))"}
    ]}));
    let untyped = client.result(hover());
    assert_eq!(
        untyped,
        json!({"name":"store/label","signatures":[],"arglists":["[]"]})
    );
    client.result(json!({"op":"update","changes":[
        {"path":"store.clj","source":"(ns store) (defn label [] \"a\")"}
    ]}));
    let inferred = client.result(hover());
    assert_eq!(inferred["contract"]["kind"], "inferred");
    assert_eq!(inferred["signatures"], json!(["[ -> \"a\"]"]));
    client.result(json!({"op":"update","changes":[
        {"path":"store.clj","source":"(ns store) (defn label {:t/sig '[:-> string?]} [] \"a\")"}
    ]}));
    let typed = client.result(hover());
    assert_eq!(typed["signatures"], json!(["[ -> String]"]));
    client.result(json!({"op":"update","remove":["store.clj"]}));
    let gone = client.send(hover());
    assert_eq!(gone, json!({"id":null,"result":null}));
}

#[test]
fn definition_uses_unsaved_aliases_and_current_provider_spans() {
    let mut client = Client::start();
    let app = "(ns app (:require [first.store :as store]))\n(defn read-id [] (store/get-id))\n(def literal 'store/get-id)";
    let provider = "(ns first.store)\n(defn ^String get-id [] \"one\")";
    let lookup =
        |id, offset| json!({"op": "definition", "id": id, "path": "app.clj", "offset": offset});
    let offset = app.find("store/get-id").unwrap();
    client.result(json!({"op": "open", "id": 1, "files": [
        {"path": "app.clj", "source": app},
        {"path": "first.clj", "source": provider},
        {"path": "second.clj", "source": "(ns next.store)\n\n(defn get-id [] \"two\")"}
    ]}));
    let first = client.result(lookup(2, offset));
    let start = provider.find("get-id").unwrap();
    assert_eq!(first["path"], "first.clj");
    assert_eq!(first["span"]["start"]["offset"], start);
    assert_eq!(first["span"]["end"]["offset"], start + "get-id".len());
    assert!(client.send(lookup(3, app.rfind("store/get-id").unwrap()))["result"].is_null());

    let edited = app.replace("first.store", "next.store");
    client.result(
        json!({"op": "update", "id": 4, "changes": [{"path": "app.clj", "source": edited}]}),
    );
    let offset = edited.find("store/get-id").unwrap();
    let second = client.result(lookup(5, offset));
    assert_eq!(second["path"], "second.clj");
    assert_eq!(second["span"]["start"]["line"], 3);
    client.result(json!({"op": "update", "id": 6, "remove": ["second.clj"]}));
    assert!(client.send(lookup(7, offset))["result"].is_null());
}

#[test]
fn closing_one_diagnostic_keeps_the_other_occurrence_id() {
    let mut client = Client::start();
    let source = r#"(ns app)
        (defn first-label {:t/sig '[:-> string?]} [] 42)
        (defn second-label {:t/sig '[:-> string?]} [] 23)"#;
    let opened = client.result(json!({
        "id": 1, "op": "open", "files": [{"path":"app.clj","source":source}]
    }));
    let diagnostics = opened["files"][0]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0]["code"], diagnostics[1]["code"]);
    assert_ne!(diagnostics[0]["id"], diagnostics[1]["id"]);
    assert!(diagnostics[1]["id"].is_string());

    let warm = client.result(json!({"id": 2, "op": "update"}));
    assert_eq!(
        warm["files"][0]["diagnostics"].as_array().unwrap(),
        diagnostics
    );
    let fixed = client.result(json!({
        "id": 3, "op": "update",
        "changes": [{"path":"app.clj","source":source.replace("[] 42", "[] \"\"")}]
    }));
    assert_eq!(fixed["files"][0]["stats"]["reused_functions"], 1);
    let remaining = fixed["files"][0]["diagnostics"].as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["id"], diagnostics[1]["id"]);
}

#[test]
fn tracks_edits_and_drops_removed_providers_and_externs() {
    let mut client = Client::start();
    let opened = client.result(json!({
        "op": "open", "id": 1,
        "files": [
            {"path": "store.clj", "source": PROVIDER},
            {"path": "app.clj", "source": CONSUMER}
        ],
        "externs": {"path": "externs.edn", "source": EXTERNS}
    }));
    assert_eq!(opened["ok"], true, "{opened}");
    let warm = client.result(json!({"op": "update", "id": 2}));
    assert_eq!(warm["stats"]["parsed_files"], 0, "{warm}");
    assert_eq!(warm["stats"]["reused_functions"], 2, "{warm}");
    assert_eq!(warm["files"][0]["path"], "app.clj");

    let edited = client.result(json!({
        "op": "update", "id": 3, "changes": [{
            "path": "store.clj",
            "source": PROVIDER.replace("(str name)", "(str \"ID: \" name)")
        }]
    }));
    assert_eq!(edited["ok"], true, "{edited}");
    assert_eq!(edited["stats"]["parsed_files"], 1, "{edited}");
    assert_eq!(edited["stats"]["checked_functions"], 1, "{edited}");

    let removed = client.result(json!({"op": "update", "id": 4, "remove": ["store.clj"]}));
    assert_eq!(removed["files"].as_array().unwrap().len(), 2, "{removed}");
    assert_eq!(removed["files"][0]["diagnostics"][0]["code"], "PNX9003");

    let missing_external = client.result(json!({
        "op": "update", "id": 5,
        "changes": [{"path": "store.clj", "source": PROVIDER}], "externs": null
    }));
    assert_eq!(missing_external["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        missing_external["files"][0]["diagnostics"][0]["code"],
        "PNX9003"
    );
    assert!(
        missing_external["files"][0]["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("db/title")
    );

    let restored = client.result(json!({
        "op": "update", "id": 6, "externs": {"path": "externs.edn", "source": EXTERNS}
    }));
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(restored["files"].as_array().unwrap().len(), 3);
}

#[test]
fn request_errors_are_atomic_and_legacy_snapshots_are_independent() {
    let mut client = Client::start();
    let unopened = client.send(json!({"op": "update", "id": "premature"}));
    assert_eq!(unopened["error"]["code"], "invalid_request");
    let opened = client.result(json!({
        "op": "open", "files": [{"path": "first.clj", "source": PROVIDER}]
    }));
    assert_eq!(opened["ok"], true);

    for request in [
        json!({"op": "update", "id": 1,
               "changes": [{"path": "first.clj", "source": "broken"}],
               "remove": ["first.clj"]}),
        json!({"op": "update", "id": 2,
               "changes": [{"path": "second.clj", "source": ""}],
               "externs": {"path": "first.clj", "source": "{}"}}),
        json!({"op": "open", "id": 3, "files": [
                {"path": "second.clj", "source": ""}, {"path": "second.clj", "source": ""}]}),
    ] {
        assert_eq!(client.send(request)["error"]["code"], "invalid_request");
    }

    let one_off = client.result(json!({
        "id": 4, "files": [{"path": "first.clj", "source": "(ns another)"}]
    }));
    assert_eq!(one_off["ok"], true);
    assert_ne!(
        one_off["files"][0]["source_hash"],
        opened["files"][0]["source_hash"]
    );

    let retained = client.result(json!({"op": "update", "id": 5}));
    assert_eq!(retained["files"].as_array().unwrap().len(), 1, "{retained}");
    assert_eq!(
        retained["files"][0]["source_hash"],
        opened["files"][0]["source_hash"]
    );

    let replaced = client.result(json!({"op": "open", "id": 6, "files": []}));
    assert_eq!(replaced["files"], json!([]));
}

#[test]
fn replacing_an_extern_in_the_sources_own_namespace_invalidates_warm_checks() {
    let mut client = Client::start();
    let source = r#"(ns runtime)
        (defn run {:t/sig '[:-> number?]} [] (inc (backend)))
        (defn run-qualified {:t/sig '[:-> number?]} [] (inc (runtime/backend)))"#;
    let opened = client.result(json!({
        "id": 1, "op": "open", "files": [{"path": "runtime.clj", "source": source}],
        "externs": {"path": "external.edn", "source": "{runtime/backend [:-> number?]}"}
    }));
    assert_eq!(opened["ok"], true, "{opened}");
    let warm = client.result(json!({"id": 2, "op": "update"}));
    assert_eq!(warm["stats"]["reused_functions"], 2, "{warm}");

    let changed = client.result(json!({
        "id": 3, "op": "update",
        "externs": {"path": "external.edn", "source": "{runtime/backend [:-> string?]}"}
    }));
    assert_eq!(changed["ok"], false, "{changed}");
    assert_eq!(changed["stats"]["checked_functions"], 2, "{changed}");
    assert_eq!(changed["stats"]["parsed_files"], 1, "{changed}");
    for d in changed["files"][0]["diagnostics"].as_array().unwrap() {
        assert_eq!(d["code"], "PNX2322");
        assert_eq!(d["actual"], "String");
    }

    let removed = client.result(json!({"id": 4, "op": "update", "externs": null}));
    assert_eq!(removed["stats"]["checked_functions"], 2, "{removed}");
    let diagnostics = removed["files"][0]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2, "{removed}");
    assert!(diagnostics.iter().all(|d| d["code"] == "PNX2304"));

    let restored = client.result(json!({
        "id": 5, "op": "update",
        "externs": {"path": "external.edn", "source": "{runtime/backend [:-> number?]}"}
    }));
    assert_eq!(restored["ok"], true, "{restored}");
}

#[test]
fn tracked_projects_isolate_cache_entries_and_release_removed_snapshots() {
    let mut client = Client::start();
    let file = json!({"path": "store.clj", "source": PROVIDER});
    let externs = |path| json!({"path": path, "source": EXTERNS});
    let opened = client.result(json!({
        "op": "open", "files": [file], "externs": externs("first.edn")
    }));
    assert_eq!(opened["stats"]["parsed_files"], 2);

    let one_off = client.result(json!({"path": "store.clj", "source": "(ns temporary)"}));
    assert_eq!(one_off["ok"], true);
    let unchanged = client.result(json!({"op": "update"}));
    assert_eq!(unchanged["stats"]["parsed_files"], 0, "{unchanged}");
    assert_eq!(unchanged["stats"]["reused_functions"], 1, "{unchanged}");

    let removed = client.result(json!({
        "op": "update", "remove": ["store.clj"], "externs": externs("next.edn")
    }));
    assert_eq!(removed["ok"], true);
    let restored = client.result(json!({
        "op": "update", "changes": [file], "externs": externs("first.edn")
    }));
    assert_eq!(restored["stats"]["parsed_files"], 2, "{restored}");
    assert_eq!(restored["stats"]["checked_functions"], 1, "{restored}");

    let reopened = client.result(json!({"op": "open", "files": [file]}));
    assert_eq!(reopened["stats"]["parsed_files"], 1, "{reopened}");
    assert_eq!(reopened["stats"]["checked_functions"], 1, "{reopened}");
}

#[test]
fn repeated_file_edits_rebase_reused_checks_and_drop_deleted_results() {
    let mut client = Client::start();
    let original = "(ns shifted)\n(defn unchanged {:t/sig '[:-> number?]} [] 7)\n(defn removed {:t/sig '[:-> number?]} [] \"invalid\")";
    let update = |client: &mut Client, id, source| {
        client.result(json!({
            "id": id,
            "op": "update",
            "changes": [{"path": "shifted.clj", "source": source}]
        }))
    };
    let opened = client.result(json!({
        "id": 1,
        "op": "open",
        "files": [{"path": "shifted.clj", "source": original}]
    }));
    assert_eq!(opened["stats"]["checked_functions"], 2);
    assert_eq!(
        opened["files"][0]["diagnostics"][0]["span"]["start"]["line"],
        3
    );

    let shifted = update(&mut client, 2, format!("; first edit\n{original}"));
    assert_eq!(shifted["stats"]["reused_functions"], 1);
    assert_eq!(
        shifted["files"][0]["diagnostics"][0]["span"]["start"]["line"],
        4
    );

    let broken = update(&mut client, 3, format!("{original}\n("));
    assert_eq!(broken["stats"]["checked_functions"], 0);
    assert_eq!(broken["files"][0]["diagnostics"][0]["code"], "PNX9000");

    let without_error = original.lines().take(2).collect::<Vec<_>>().join("\n");
    let replacement = format!(
        "; restored in a second location\n\n{without_error}\n(defn new {{:t/sig '[:-> number?]}} [] 9)"
    );
    let restored = update(&mut client, 4, replacement);
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(restored["stats"]["checked_functions"], 1);
    assert_eq!(restored["stats"]["reused_functions"], 1);
    let warm = client.result(json!({"id": 5, "op": "update"}));
    assert_eq!(warm["ok"], true, "{warm}");
    assert_eq!(warm["stats"]["reused_functions"], 2);
}

#[test]
fn tracks_extern_arrays_and_rejects_duplicate_paths_atomically() {
    let mut client = Client::start();
    let app = json!({"path": "app.clj", "source": CONSUMER});
    let store = json!({"path": "store.clj", "source": PROVIDER});
    let labels = json!({"path": "labels.edn", "source": EXTERNS});
    let counts = json!({"path": "counts.edn", "source": "{db/count [:-> number?]}"});
    let opened = client.result(json!({
        "id": 1, "op": "open", "files": [app, store], "externs": [labels, counts]
    }));
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["files"].as_array().unwrap().len(), 4);
    let invalid = client.send(json!({
        "id": 2, "op": "update", "remove": ["store.clj"], "externs": [labels, labels]
    }));
    assert_eq!(invalid["error"]["code"], "invalid_request");
    let warm = client.result(json!({"id": 3, "op": "update"}));
    assert_eq!(warm["ok"], true, "{warm}");
    assert_eq!(warm["files"].as_array().unwrap().len(), 4);
    assert_eq!(warm["stats"]["parsed_files"], 0);

    let shortened = client.result(json!({"id": 4, "op": "update", "externs": [counts]}));
    assert_eq!(shortened["files"].as_array().unwrap().len(), 3);
    assert_eq!(shortened["stats"]["parsed_files"], 0);
    assert_eq!(shortened["files"][0]["diagnostics"][0]["code"], "PNX9003");
    let cleared = client.result(json!({"id": 5, "op": "update", "externs": []}));
    assert_eq!(cleared["files"].as_array().unwrap().len(), 2);

    let snapshot =
        client.result(json!({"id": 6, "files": [app, store], "externs": [labels, counts]}));
    assert_eq!(snapshot["ok"], true, "{snapshot}");
}

#[test]
fn releasing_selected_overlays_resumes_disk_refresh_without_touching_other_edits() {
    let root = Fixture::new("release disk overlays");
    fs::create_dir(root.0.join("src")).unwrap();
    fs::write(root.0.join("deps.edn"), r#"{:paths ["src"]}"#).unwrap();
    let provider = root.0.join("src/store.clj");
    let caller = root.0.join("src/caller.cljc");
    let virtual_file = root.0.join("src/untitled.clj");
    fs::write(&provider, PROVIDER).unwrap();
    fs::write(&caller, "(ns caller)").unwrap();
    let source_hash = |report: &Value, path: &std::path::Path| {
        report["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == path.to_str().unwrap())
            .map(|file| file["source_hash"].clone())
    };
    let mut client = Client::start();
    let opened = client.result(json!({"op":"open_project", "root": root.0}));
    let overlay = client.result(json!({
        "op": "update",
        "changes": [
            {"path": provider, "source": "(ns store) (def edited :unsaved)"},
            {"path": virtual_file, "source": "(ns untitled)"}
        ],
        "remove": [caller]
    }));
    let released = client.result(json!({"op":"refresh_project", "release": [provider, caller]}));
    for path in [&provider, &caller] {
        assert_eq!(source_hash(&released, path), source_hash(&opened, path));
    }
    assert_eq!(
        source_hash(&released, &virtual_file),
        source_hash(&overlay, &virtual_file)
    );

    fs::write(&provider, "(ns store) (def edited :from-disk)").unwrap();
    fs::remove_file(&caller).unwrap();
    let reloaded = client.result(json!({"op":"refresh_project"}));
    assert_ne!(
        source_hash(&reloaded, &provider),
        source_hash(&opened, &provider)
    );
    assert!(source_hash(&reloaded, &caller).is_none());
    assert!(source_hash(&reloaded, &virtual_file).is_some());

    let no_longer_open = client.result(json!({"op":"refresh_project", "release": [virtual_file]}));
    assert!(source_hash(&no_longer_open, &virtual_file).is_none());
}

#[test]
fn unsuccessful_release_keeps_extern_and_source_overlays_for_later_refreshes() {
    let root = Fixture::new("atomic overlay release");
    let manifest = root.0.join("parenox.edn");
    let disk_externs = root.0.join("api.edn");
    let provider = root.0.join("store.clj");
    let app = root.0.join("app.clj");
    fs::write(
        &manifest,
        r#"{:paths ["app.clj" "store.clj"] :externs ["api.edn"]}"#,
    )
    .unwrap();
    fs::write(&provider, PROVIDER).unwrap();
    fs::write(&app, CONSUMER).unwrap();
    fs::write(&disk_externs, EXTERNS).unwrap();
    let mut client = Client::start();
    let opened = client.result(json!({"op":"open_project", "root": root.0}));
    assert_eq!(opened["ok"], true, "{opened}");
    let edited = client.result(json!({
        "op":"update",
        "changes":[{"path": app, "source": format!("; unsaved\n{CONSUMER}")}],
        "externs":[{"path": disk_externs, "source":"{db/title [number? :-> string?]}"}]
    }));
    assert_eq!(edited["files"][0]["diagnostics"][0]["code"], "PNX2322");

    fs::remove_file(&disk_externs).unwrap();
    let release =
        json!({"id":"release", "op":"refresh_project", "release": [app], "release_externs": true});
    let failed = client.send(release.clone());
    assert_eq!(failed["error"]["code"], "invalid_request", "{failed}");
    fs::write(&disk_externs, EXTERNS).unwrap();
    let retained = client.result(json!({"op":"refresh_project"}));
    assert_eq!(
        retained["files"][0]["source_hash"],
        edited["files"][0]["source_hash"]
    );
    assert_eq!(
        retained["files"][0]["diagnostics"],
        edited["files"][0]["diagnostics"]
    );

    let released = client.result(release);
    assert_eq!(released["ok"], true, "{released}");
    assert_eq!(
        released["files"][0]["source_hash"],
        opened["files"][0]["source_hash"]
    );
    fs::write(&disk_externs, "{db/title [number? :-> string?]}").unwrap();
    let reloaded = client.result(json!({"op":"refresh_project"}));
    assert_eq!(reloaded["files"][0]["diagnostics"][0]["code"], "PNX2322");
}

#[cfg(unix)]
#[test]
fn disk_sessions_accept_source_paths_through_the_opened_root_alias() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("root path alias");
    let root = fixture.0.join("project");
    let alias = fixture.0.join("symbolic project");
    let source = root.join("src");
    let app = root.join("./src/app.clj");
    let alias_app = alias.join("src/app.clj");
    fs::create_dir_all(&source).unwrap();
    fs::write(root.join("deps.edn"), r#"{:paths ["./src"]}"#).unwrap();
    fs::write(&app, "(ns app) (def value 1)").unwrap();
    symlink(&root, &alias).unwrap();

    let mut client = Client::start();
    let open = client.result(json!({"op":"open_project", "root": alias}));
    let src_hash = &open["files"][0]["source_hash"];
    assert_eq!(open["files"][0]["path"], json!(app));
    assert_eq!(open["files"].as_array().unwrap().len(), 1);

    let buffer = "(ns app) (def value 2) (defn view [] value)";
    let updated = client.result(json!({
        "op":"update", "changes":[{"path": alias_app, "source": buffer}]
    }));
    assert_eq!(updated["files"].as_array().unwrap().len(), 1, "{updated}");
    assert_eq!(updated["files"][0]["path"], json!(app));
    assert_ne!(&updated["files"][0]["source_hash"], src_hash);
    let request =
        |op| json!({"op":op, "path": alias_app, "offset": buffer.rfind("value").unwrap()});
    assert_eq!(client.result(request("definition"))["path"], json!(app));
    assert_eq!(client.result(request("hover"))["name"], "app/value");
    assert_eq!(fs::read_to_string(&app).unwrap(), "(ns app) (def value 1)");

    let invalid = client.send(json!({
        "op":"update", "changes":[{"path": alias_app, "source": buffer}], "remove":[app]
    }));
    assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
    let retained = client.result(json!({"op":"refresh_project"}));
    assert_eq!(
        retained["files"][0]["source_hash"],
        updated["files"][0]["source_hash"]
    );
    let released =
        client.result(json!({"op":"refresh_project", "release":[alias.join("src/./app.clj")]}));
    assert_eq!(&released["files"][0]["source_hash"], src_hash);

    // Opening a snapshot discards the disk alias and keeps both labels distinct.
    let snapshot = client.result(json!({
        "op":"open", "files":[{"path": app, "source":"(ns app)"}]
    }));
    assert_eq!(snapshot["files"].as_array().unwrap().len(), 1);
    let updated = client.result(json!({
        "op":"update", "changes":[{"path": alias_app, "source":"(ns other)"}]
    }));
    assert_eq!(updated["files"].as_array().unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn an_aliased_virtual_source_keeps_its_identity_when_saved_removed_or_released() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("alias virtual source");
    let alias = fixture.0.join("alias");
    let root = fixture.0.join("project");
    let app = root.join("src/app.clj");
    let draft = root.join("src/new/draft.cljc");
    let alias_draft = alias.join("src/new/draft.cljc");
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(root.join("deps.edn"), r#"{:paths ["./src"]}"#).unwrap();
    fs::write(&app, "(ns app)").unwrap();
    symlink(&root, &alias).unwrap();

    let mut client = Client::start();
    client.result(json!({"op":"open_project", "root":alias}));
    let created = client.result(json!({
        "op":"update", "changes":[{"path":alias_draft, "source":"(ns new.draft) (def value :buffer)"}]
    }));
    assert_eq!(created["files"][1]["path"], json!(draft));
    assert!(!draft.exists());

    fs::create_dir(draft.parent().unwrap()).unwrap();
    fs::write(&draft, "(ns new.draft) (def value :disk)").unwrap();
    let saved = client.result(json!({"op":"refresh_project"}));
    assert_eq!(saved["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        saved["files"][1]["source_hash"],
        created["files"][1]["source_hash"]
    );

    let removed = client.result(json!({"op":"update", "remove":[alias_draft]}));
    assert_eq!(removed["files"].as_array().unwrap().len(), 1);
    let retained = client.result(json!({"op":"refresh_project"}));
    assert_eq!(retained["files"].as_array().unwrap().len(), 1);
    let released = client.result(json!({"op":"refresh_project", "release":[draft]}));
    assert_eq!(
        released["files"][1]["path"],
        json!(root.join("./src/new/draft.cljc"))
    );
    assert_ne!(
        released["files"][1]["source_hash"],
        created["files"][1]["source_hash"]
    );
    assert_eq!(
        fs::read_to_string(draft).unwrap(),
        "(ns new.draft) (def value :disk)"
    );
}

#[cfg(unix)]
#[test]
fn disk_file_alias_stays_with_its_overlay_when_retargeted_or_removed() {
    use std::os::unix::fs::symlink;

    let root = Fixture::new("transient source aliases");
    let source = root.0.join("src");
    let alternate = root.0.join("alternate");
    let first = source.join("app.clj");
    let second = alternate.join("app.clj");
    let alias = root.0.join("editor-link");
    let label = alias.join("app.clj");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&alternate).unwrap();
    fs::write(root.0.join("deps.edn"), r#"{:paths ["./src" "alternate"]}"#).unwrap();
    fs::write(&first, "(ns first-app) (def value 1)").unwrap();
    fs::write(&second, "(ns second-app) (def value 2)").unwrap();
    symlink(&source, &alias).unwrap();

    let mut client = Client::start();
    let open = client.result(json!({"op":"open_project", "root": root.0}));
    let first_path = root.0.join("./src/app.clj");
    let buffer = "(ns first-app) (def value 9) (defn view [] value)";
    let first_edit = client.result(json!({
        "op":"update", "changes":[{"path":label,"source":buffer}]
    }));
    assert_eq!(first_edit["files"].as_array().unwrap().len(), 2);
    assert_eq!(first_edit["files"][0]["path"], json!(first_path));
    assert_ne!(
        first_edit["files"][0]["source_hash"],
        open["files"][0]["source_hash"]
    );
    assert_eq!(
        first_edit["files"][1]["source_hash"],
        open["files"][1]["source_hash"]
    );

    fs::remove_file(&alias).unwrap();
    symlink(&alternate, &alias).unwrap();
    let refreshed = client.result(json!({"op":"refresh_project"}));
    assert_eq!(
        refreshed["files"][0]["source_hash"],
        first_edit["files"][0]["source_hash"]
    );
    let definition = client.result(json!({
        "op":"definition", "path":label, "offset":buffer.rfind("value").unwrap()
    }));
    assert_eq!(definition["path"], json!(first_path));
    let released =
        client.result(json!({"op":"refresh_project","release":[alias.join("./app.clj")]}));
    assert_eq!(
        released["files"][0]["source_hash"],
        open["files"][0]["source_hash"]
    );

    let second_edit = client.result(json!({
        "op":"update", "changes":[{"path":label,"source":"(ns second-app) (def value 8)"}]
    }));
    assert_eq!(second_edit["files"].as_array().unwrap().len(), 2);
    assert_eq!(second_edit["files"][1]["path"], json!(second));
    assert_ne!(
        second_edit["files"][1]["source_hash"],
        open["files"][1]["source_hash"]
    );
    fs::remove_file(&alias).unwrap();
    let removed = client.result(json!({"op":"update","remove":[label]}));
    assert_eq!(removed["files"].as_array().unwrap().len(), 1);
    let restored = client.result(json!({"op":"refresh_project","release":[label]}));
    assert_eq!(
        restored["files"][1]["source_hash"],
        open["files"][1]["source_hash"]
    );
    assert_eq!(
        fs::read_to_string(first).unwrap(),
        "(ns first-app) (def value 1)"
    );
    assert_eq!(
        fs::read_to_string(second).unwrap(),
        "(ns second-app) (def value 2)"
    );
}

#[cfg(unix)]
#[test]
fn disk_alias_lookup_does_not_guess_at_virtual_paths() {
    use std::os::unix::fs::symlink;

    let root = Fixture::new("unknown source alias");
    let source = root.0.join("src");
    let alias = root.0.join("editor-link");
    let virtual_file = alias.join("draft.cljc");
    fs::create_dir_all(&source).unwrap();
    fs::write(root.0.join("deps.edn"), r#"{:paths ["src"]}"#).unwrap();
    fs::write(source.join("app.clj"), "(ns app)").unwrap();
    symlink(&source, &alias).unwrap();

    let mut client = Client::start();
    client.result(json!({"op":"open_project","root":root.0}));
    let edited = client.result(json!({
        "op":"update","changes":[{"path":virtual_file,"source":"(ns draft)"}]
    }));
    assert_eq!(edited["files"][0]["path"], json!(virtual_file));
    assert!(!source.join("draft.cljc").exists());
}
