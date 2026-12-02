use parenox_formatter::{FormatOptions, Language, format, format_lines, indent_after_enter};

#[test]
fn formats_unquoted_calls_and_keeps_enclosing_quotes_as_data() {
    let options = FormatOptions::default();
    for (head, continuation, column) in [
        ("`(do ~@(map (fn [x] x)", "xs))", 12),
        ("`(do ~(map inc", "xs))", 11),
        ("'(map inc", "xs)", 2),
        ("`(list `(map inc", "xs))", 9),
        ("`(list `(skip ~(map inc", "xs)))", 16),
        ("`(list '(skip ~(map inc", "xs)))", 20),
        ("`(list ~'(map inc", "xs))", 10),
    ] {
        let source = format!("{head}\r\n\t{continuation}\r\n");
        let indentation = " ".repeat(column);
        let expected = format!("{head}\r\n{indentation}{continuation}\r\n");
        let start = head.len() + 2;
        assert_eq!(
            format(&source, Language::Clojure, &options).unwrap(),
            expected,
            "{source:?}",
        );
        assert_eq!(
            format_lines(&source, Language::Clojure, &options, start..source.len()).unwrap(),
            expected,
            "{source:?}",
        );
        assert_eq!(
            indent_after_enter(&source, Language::Clojure, &options, start + 1),
            Some((start..start + 1, indentation)),
            "{source:?}",
        );
    }
}
