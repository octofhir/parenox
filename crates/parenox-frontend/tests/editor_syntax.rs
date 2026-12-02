use std::sync::Arc;

use parenox_frontend::reader::{self, Conditionals};

#[test]
fn checking_and_editing_agree_on_shared_reader_syntax_and_errors() {
    for source in [
        "(ns file (:require [lib :as l]))\r\n(def ^String x #custom {:k ::l/a})\r\n",
        "#_{:ignore true} (def x #\"🦊\") ; parenox:ignore PNX9001\n",
        "(ns file)\r\n(defn f []\r\n (let [x 1]\r\n\t",
        "(def x {:missing})\n(def y \"done\")",
    ] {
        let expected = reader::parse(source);
        let source = Arc::<str>::from(source);
        for conditionals in [Conditionals::Reject, Conditionals::Select(":clj")] {
            let (_, error, syntax) = reader::read_for_check_recovering_with_syntax(
                &source,
                conditionals,
                Some("parenox:ignore"),
            );
            assert_eq!(error.as_ref(), expected.errors.first());
            let syntax = syntax.unwrap().for_source(&source).unwrap();
            assert_eq!(syntax.errors, expected.errors);
            assert_eq!(syntax.syntax().green(), expected.syntax().green());
        }
    }
}

#[test]
fn sharing_requires_an_exact_source_and_editor_compatible_parse() {
    for source in [
        "(def x #?(:clj 1 :cljs 2))",
        "(def x \"#? is text here\")",
        ")\n} \n",
    ] {
        let (_, _, syntax) = reader::read_for_check_recovering_with_syntax(
            &Arc::from(source),
            Conditionals::Reject,
            None,
        );
        assert!(syntax.is_none(), "{source:?}");
    }
    let (_, _, syntax) = reader::read_for_check_recovering_with_syntax(
        &Arc::from("(def x 1)"),
        Conditionals::Reject,
        None,
    );
    assert!(syntax.unwrap().for_source("(def x 2)").is_none());
}
