use parenox_formatter::{FormatOptions, Language, indent_after_enter};

#[test]
fn enter_aligns_calls_and_data_using_surrounding_source_columns() {
    let options = FormatOptions::default();
    for (buffer, expected) in [
        ("(f :x\r\n|\r\n  )", "(f :x\r\n   \r\n  )"),
        ("(let [x 1\r   |", "(let [x 1\r      "),
        ("(list '(when 1\n    |:a))", "(list '(when 1\n        :a))"),
        ("(list :x\r\n    |)", "(list :x\r\n)"),
    ] {
        let cursor = buffer.find('|').unwrap();
        let mut source = buffer.replacen('|', "", 1);
        let (range, indent) =
            indent_after_enter(&source, Language::Clojure, &options, cursor).unwrap();
        source.replace_range(range, &indent);
        assert_eq!(source, expected, "{buffer:?}");
    }
}

#[test]
fn enter_indents_an_intact_form_but_not_one_touched_by_a_reader_error() {
    let options = FormatOptions::default();
    for (buffer, expected) in [
        ("(broken {:odd})\r\n(f :x\r\n\t|z)\r\n", Some("   ")),
        ("(f :x\r\n\t|z)\r\n(g \"unfinished", Some("   ")),
        ("(f {:odd}\r\n\t|:y)\r\n", None),
        ("(f :x\r\n\t|{:odd})\r\n", None),
        ("(broken {:odd}\r\n(f :x\r\n\t|z)\r\n", None),
    ] {
        let cursor = buffer.find('|').unwrap();
        let source = buffer.replacen('|', "", 1);
        assert_eq!(
            indent_after_enter(&source, Language::Clojure, &options, cursor),
            expected.map(|indent| (cursor - 1..cursor, indent.to_owned())),
            "{buffer:?}",
        );
    }
}

#[test]
fn enter_recovers_missing_delimiters_inside_quotes_but_not_missing_operands() {
    let options = FormatOptions::default();
    for (buffer, expected) in [
        ("(list '(when 1\r\n\t|", Some(8)),
        ("`(do\r\n\t|", Some(2)),
        ("`(do ~(map inc\r\n\t|", Some(11)),
        ("`(do ~@(map inc\r\n\t|", Some(12)),
        ("'\r\n\t|", None),
        ("`(do ~\r\n\t|", None),
        ("`(do ]\r\n\t|", None),
        ("`(do {:odd}\r\n\t|", None),
    ] {
        let cursor = buffer.find('|').unwrap();
        let source = buffer.replacen('|', "", 1);
        assert_eq!(
            indent_after_enter(&source, Language::Clojure, &options, cursor),
            expected.map(|spaces| (cursor - 1..cursor, " ".repeat(spaces))),
            "{buffer:?}"
        );
    }
}

#[test]
fn enter_recovers_statically_prefixed_maps_but_not_damaged_namespaces() {
    let options = FormatOptions::default();
    for (buffer, expected) in [
        ("#:dep{:type :v\r\n\t|", Some(6)),
        ("#::{:type :v\r\n|", Some(4)),
        ("#::dep{:type :v\r\n\t|", None),
        ("#:dep\r\n\t|", None),
        ("#:#_x{:type :v\r\n\t|", None),
        ("#:[dep\r\n\t|", None),
        ("#:dep{:type :v]\r\n\t|", None),
    ] {
        let cursor = buffer.find('|').unwrap();
        let source = buffer.replacen('|', "", 1);
        let indent_start = if source.as_bytes()[cursor - 1] == b'\t' {
            cursor - 1
        } else {
            cursor
        };
        assert_eq!(
            indent_after_enter(&source, Language::Clojure, &options, cursor),
            expected.map(|spaces| (indent_start..cursor, " ".repeat(spaces))),
            "{buffer:?}"
        );
    }
}

#[test]
fn enter_indents_only_complete_pairs_in_an_open_reader_conditional() {
    let options = FormatOptions::default();
    for (buffer, expected) in [
        ("#?(:clj (inc n)\r\n\t|", Some(3)),
        ("   #? (:clj [x] :default {:x 1}\r\n\t|", Some(7)),
        ("#?(clj [x]\r\n\t|", None),
        ("#?(:else [x]\r\n\t|", None),
        ("#?(:bb [x]\r\n\t|", None),
        ("#?(:clj 1 :cljs\r\n\t|", None),
        ("#?(:clj #?(:cljs x)\r\n\t|", None),
        ("#?(:clj #_ignored [x]\r\n\t|", None),
        ("#?(:clj [x}\r\n\t|", None),
    ] {
        let cursor = buffer.find('|').unwrap();
        let source = buffer.replacen('|', "", 1);
        assert_eq!(
            indent_after_enter(&source, Language::Clojure, &options, cursor),
            expected.map(|spaces| (cursor - 1..cursor, " ".repeat(spaces))),
            "{buffer:?}"
        );
    }
}

#[test]
fn enter_indents_after_complete_splices_in_a_list_or_vector() {
    let options = FormatOptions::default();
    for (buffer, expected) in [
        ("(items #?@(:clj [x]\r\n\t|", Some(11)),
        ("[#?@(:cljs () :default []\r\n\t|", Some(5)),
        ("#?@(:clj [x]\r\n\t|", None),
        ("['#?@(:clj [x]\r\n\t|", None),
        ("[#?@(:clj 1\r\n\t|", None),
        ("[#?@(:clj #{x}\r\n\t|", None),
        ("[#?@(:clj [] :cljs\r\n\t|", None),
        ("[#?@(:clj [x}\r\n\t|", None),
        ("[#?@(:bb [x]\r\n\t|", None),
    ] {
        let cursor = buffer.find('|').unwrap();
        let source = buffer.replacen('|', "", 1);
        assert_eq!(
            indent_after_enter(&source, Language::Clojure, &options, cursor),
            expected.map(|spaces| (cursor - 1..cursor, " ".repeat(spaces))),
            "{buffer:?}"
        );
    }
}
