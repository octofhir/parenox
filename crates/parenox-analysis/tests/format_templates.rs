use std::path::Path;
use std::process::Command;

use parenox_analysis::{ContractKind, Session, Source};

const FIXTURE: &str = include_str!("fixtures/format_templates.clj");
const FORMAT: &str = "clojure.core/format";

#[test]
fn full_body_checks_report_format_mismatches_and_explain_unchecked_templates() {
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("format_templates.clj", FIXTURE);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| {
            finding
                .contract
                .as_ref()
                .is_some_and(|origin| origin.kind == ContractKind::Builtin && origin.name == FORMAT)
        })
        .map(|finding| {
            let text = &FIXTURE[finding.span.start.offset..finding.span.end.offset];
            (finding.code.as_str(), finding.severity, text)
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX9001", "warning", "(biginteger 7)"),
            ("PNX2322", "error", r#""7""#),
            ("PNX2322", "error", "7N"),
            ("PNX2554", "error", r#""%s %% %n %03d""#),
            ("PNX2322", "error", "7"),
            ("PNX2554", "error", "(format)"),
            ("PNX9001", "warning", r#"(if fixed? 7 "7")"#),
            ("PNX9001", "warning", r#"(if has-template? "%d" nil)"#),
            ("PNX9001", "warning", "template"),
            ("PNX9001", "warning", r#""%2$s %d""#),
            ("PNX2322", "error", r#""not local""#),
            ("PNX9001", "warning", "byte"),
            ("PNX2322", "error", r#""not a byte""#),
            ("PNX2322", "error", "7N"),
            ("PNX9001", "warning", r#""%#x""#),
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 22);
    assert!(report.diagnostics.iter().any(|finding| {
        finding.code == "PNX2322"
            && finding.message.contains("Formatting argument 2")
            && finding.span.start.line() == 17
    }));
    for (code, conversion) in [("PNX2322", "%X"), ("PNX2322", "%x"), ("PNX9001", "%X")] {
        assert!(report.diagnostics.iter().any(|finding| {
            finding.code == code && finding.message.contains(&format!("({conversion})"))
        }));
    }
}

#[test]
fn floating_fields_use_jvm_boxes_and_leave_unknown_formats_unchecked() {
    let source = include_str!("fixtures/format_floating.clj");
    let report = Session::default()
        .with_unannotated_bodies(true)
        .check("format_floating.clj", source);
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|finding| {
            finding
                .contract
                .as_ref()
                .is_some_and(|origin| origin.kind == ContractKind::Builtin && origin.name == FORMAT)
        })
        .map(|finding| {
            (
                finding.code.as_str(),
                &source[finding.span.start.offset..finding.span.end.offset],
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("PNX2322", "1/2"),
            ("PNX2322", "7"),
            ("PNX2322", "7N"),
            ("PNX2322", "9223372036854775808"),
            ("PNX2322", r#""7""#),
            ("PNX2554", r#""%.1f""#),
            ("PNX2322", "(float 7)"),
            ("PNX9001", "(if ratio? 1/2 7.0)"),
            ("PNX9001", "template"),
            ("PNX9001", r#""%+8.1f""#),
            ("PNX9001", r#""%2$.1f""#),
            ("PNX9001", r#""%.1s""#),
            ("PNX9001", r#""%.f""#),
            ("PNX9001", r#""%.2147483648f""#),
            ("PNX9001", r#""%0.1f""#),
        ],
        "{report:#?}"
    );
    assert_eq!(report.stats.checked_functions, 13);

    let portable = Session::default().with_unannotated_bodies(true).check(
        "format_floating.cljc",
        r#"(ns portable)
        (defn timed [] #?(:clj (format "%.1f" 7.0) :cljs (format "%.1f" "cljs")))"#,
    );
    assert_eq!(portable.stats.checked_functions, 1);
    assert_eq!(
        portable
            .diagnostics
            .iter()
            .map(|finding| finding.code.as_str())
            .collect::<Vec<_>>(),
        ["PNX9002"]
    );
}

#[test]
fn a_root_write_removes_stock_format_contract_even_from_a_cached_body() {
    let user = Source {
        path: "user.clj",
        source: r#"(ns consumer) (defn out [] (format "%d" "text"))"#,
    };
    let writer = Source {
        path: "writer.clj",
        source: "(ns writer) (alter-var-root #'clojure.core/format (constantly (fn [& _] nil)))",
    };
    let mut session = Session::default().with_unannotated_bodies(true);
    let stock = session.check_project(&[user], None);
    assert!(
        stock.files[0]
            .diagnostics
            .iter()
            .any(|finding| finding.code == "PNX2322"),
        "{stock:#?}"
    );
    assert_eq!(
        session.check_project(&[user], None).stats.reused_functions,
        1
    );
    let changed = session.check_project(&[user, writer], None);
    assert!(
        changed.files[0]
            .diagnostics
            .iter()
            .all(|finding| finding.severity != "error"),
        "{changed:#?}"
    );
    assert_eq!(changed.files[0].stats.checked_functions, 1);
}

#[test]
fn an_explicit_extern_can_supply_its_own_format_contract() {
    let caller = Source {
        path: "caller.clj",
        source: r#"(ns caller) (defn out {:t/sig '[:-> number?]} [] (format "%d"))"#,
    };
    let externs = Source {
        path: "runtime.edn",
        source: "{clojure.core/format [string? :-> number?]}",
    };
    let report = Session::default().check_project(&[caller], Some(externs));
    assert!(report.ok && report.complete, "{report:#?}");
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn format_templates_match_the_pinned_clojure_jvm() {
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "007" (format-templates/sort-text)))
      (assert (= (str "é  x:null:007%" (System/lineSeparator))
                 (format-templates/mixed-fields)))
      (assert (= "null" (format-templates/decimal-or-nil false)))
      (assert (= "7" (format-templates/big-integer)))
      (assert (= "7" (format-templates/maybe-wrong-decimal true)))
      (assert (= "7" (format-templates/maybe-template true)))
      (assert (= "007" (format-templates/computed-constant)))
      (assert (= "two 7" (format-templates/positional-template)))
      (assert (= "local" (format-templates/local-format)))
      (assert (= ["EF" (str (apply str (repeat 31 "0")) "a") "NULL"]
                 (format-templates/hex-formats)))
      (assert (= "EF" (format-templates/byte->hex 239)))
      (assert (= :wrong-type
                 (try (format-templates/byte->hex 1/2)
                      (catch java.util.IllegalFormatConversionException _ :wrong-type))))
      (assert (= "0xef" (format-templates/alternate-hex)))
      (doseq [f [format-templates/wrong-decimal
                 format-templates/wrong-bigint
                 format-templates/qualified-format
                 format-templates/wrong-upper-hex
                 format-templates/wrong-lower-hex]]
        (assert (= :wrong-type
                   (try (f)
                        (catch java.util.IllegalFormatConversionException _ :wrong-type)))))
      (doseq [specifier ["d" "x" "X"] width ["" "3" "032"]
              :let [template (str "%" width specifier)]]
        (doseq [value [(byte 7) (short 7) (int 7) (long 7) (biginteger 7) nil]]
          (assert (string? (format template value))))
        (doseq [value [7N "7" 7.0 (float 7) 7M 1/2 \a true :a]]
          (assert (= :wrong-type
                     (try (format template value)
                          (catch java.util.IllegalFormatConversionException _ :wrong-type))))))
      (assert (= :missing-arg
                 (try (format-templates/missing-decimal)
                      (catch java.util.MissingFormatArgumentException _ :missing-arg))))
      (assert (= :missing-template
                 (try (format-templates/missing-template)
                      (catch clojure.lang.ArityException _ :missing-template))))
      (assert (= :wrong-template
                 (try (format-templates/wrong-template)
                      (catch ClassCastException _ :wrong-template)))))"#;
    check_jvm("format_templates.clj", oracle);
}

#[test]
#[ignore = "requires the pinned Clojure CLI/JVM"]
fn floating_fields_match_the_pinned_clojure_jvm() {
    let oracle = r#"(do
      (assert (= "1.13.0-alpha11" (clojure-version)))
      (assert (= "12ms" (format-floating/elapsed-ms 1000000 13000000)))
      (assert (= ["     7.0" "000007.0" "null" "value % 7.0 8"]
                 (format-floating/valid-boxes)))
      (doseq [f [format-floating/wrong-ratio
                 format-floating/wrong-integer
                 format-floating/wrong-bigint
                 format-floating/wrong-oversized-integer
                 format-floating/wrong-string
                 format-floating/shadowed-cast
                 #(format-floating/mixed-num true)]]
        (assert (try (f) false (catch java.util.IllegalFormatConversionException _ true))))
      (assert (try (format-floating/missing-value)
                   false
                   (catch java.util.MissingFormatArgumentException _ true)))
      (assert (= "7.0" (format-floating/mixed-num false)))
      (assert (= ["    +7.0" "7.0" "t"] (format-floating/unchecked-flags-and-indices))))"#;
    check_jvm("format_floating.clj", oracle);
}

fn check_jvm(fixture: &str, oracle: &str) {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = package.parent().unwrap().parent().unwrap();
    let fixture = package.join("tests/fixtures").join(fixture);
    let output = Command::new("clojure")
        .current_dir(workspace)
        .args(["-J-Duser.language=en", "-J-Duser.country=US", "-M", "-i"])
        .arg(fixture)
        .args(["-e", oracle])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
