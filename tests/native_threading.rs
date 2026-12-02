use std::fs;
use std::process::Command;

use parenox_runtime::Engine;
use serde_json::json;

const SCRIPT: &str = r#"
(ns portable.threading)
(defn log [message value] (println message) value)
(defn subtract [a b] (- a b))
(defn compiled []
  [(clojure.core/-> (log "first seed" 20)
                   (subtract (log "first inner" 3))
                   (subtract (log "first outer" 2))
                   inc)
   (clojure.core/->> (log "last seed" 3)
                    (subtract (log "last inner" 20))
                    (subtract (log "last outer" 40))
                    inc)])
(defn sum-to [n sum]
  (if (< 0 n)
    (->> (+ sum n) (recur (- n 1)))
    sum))
(defn locally-shadowed []
  (let [-> (fn [x y] (- x y))]
    (-> 8 3)))
(prn (compiled))
(prn [(-> {:a 1} (get :a) inc)
      (->> 5 (- 3))
      (-> :unchanged)
      (-> :quoted (quote))
      (-> 3 (sum-to 0))
      (let [-> (fn [x y] (- x y))] (-> 8 3))
      (locally-shadowed)])
"#;

const OUTPUT: &str = concat!(
    "first seed\nfirst inner\nfirst outer\n",
    "last outer\nlast inner\nlast seed\n",
    "[16 24]\n",
    "[2 -2 :unchanged :quoted 6 5 5]\n",
);

#[test]
fn threads_in_call_order_in_the_evaluator_and_vm() {
    let mut output = Vec::new();
    let result = Engine::default()
        .eval(&[SCRIPT.into()], &mut output, None)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(result, "nil");
    assert_eq!(output, OUTPUT.as_bytes());
}

#[test]
fn threading_errors_keep_source_coordinates_and_bound_generated_depth() {
    let mut output = Vec::new();
    let error = Engine::default()
        .eval(
            &["(defn wrong []\n  (-> 1\n      (missing)))".into()],
            &mut output,
            None,
        )
        .unwrap_err();
    let diagnostic = serde_json::to_value(error).unwrap();
    assert_eq!(diagnostic["line"], json!(3));
    assert_eq!(diagnostic["column"], json!(8));
    assert!(diagnostic["message"].as_str().unwrap().contains("missing"));

    let too_deep = format!("(-> 0 {})", "inc ".repeat(128));
    let error = Engine::default()
        .eval(&[too_deep], &mut output, None)
        .unwrap_err();
    assert!(error.to_string().contains("threaded form nesting limit"));
    let error = Engine::default()
        .eval(&["(->)".into()], &mut output, None)
        .unwrap_err();
    assert!(error.to_string().contains("requires an initial expression"));
    assert!(output.is_empty());
}

#[test]
#[ignore = "requires the Clojure CLI and the pinned JVM Clojure in deps.edn"]
fn threading_agrees_with_pinned_clojure_jvm() {
    let path = std::env::temp_dir().join(format!("parenox-threading-{}.clj", std::process::id()));
    fs::write(&path, SCRIPT).unwrap();
    let output = Command::new("clojure").arg("-M").arg(&path).output();
    fs::remove_file(path).unwrap();
    let output = output.unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, OUTPUT.as_bytes());
    assert!(output.stderr.is_empty(), "{output:?}");
}
