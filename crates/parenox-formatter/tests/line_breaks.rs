use std::fs;
use std::path::PathBuf;

use parenox_formatter::{FormatOptions, Language, format, format_lines};
use parenox_frontend::{reader, syntax::SyntaxKind};

#[test]
fn whole_and_range_formatting_keep_two_breaks_after_a_character_literal() {
    let options = FormatOptions::default();
    for token in ["\\\r", "#_\\\r"] {
        let source = format!("(ns mixed)\r\n(prn {token}\t  \n)\r\n(def  untouched 1)\r\n");
        let expected = format!("(ns mixed)\r\n(prn {token} \n)\r\n(def untouched 1)\r\n");
        let formatted = format(&source, Language::Clojure, &options).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(
            format(&formatted, Language::Clojure, &options).unwrap(),
            formatted
        );
        assert_eq!(character_tokens(&source), character_tokens(&formatted));

        let start = source.find("\r\t").unwrap() + 1;
        let end = start + "\t  \n".len();
        let selected = format_lines(&source, Language::Clojure, &options, start..end).unwrap();
        assert_eq!(
            selected,
            format!("(ns mixed)\r\n(prn {token} \n)\r\n(def  untouched 1)\r\n")
        );
        assert_eq!(character_tokens(&source), character_tokens(&selected));
        assert_eq!(
            format_lines(&selected, Language::Clojure, &options, start..start + 2).unwrap(),
            selected
        );
    }
}

#[test]
#[ignore = "requires the pinned Clojure LSP checkout from just pilot-fetch"]
fn preserves_a_physical_newline_literal_in_the_clojure_lsp_cli() {
    let pilot = std::env::var_os("PARENOX_FORMAT_PILOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../playground/clojure-lsp")
        });
    let path = pilot.join("cli/src/clojure_lsp/main.clj");
    let source = fs::read_to_string(&path).unwrap();
    let literal = "(string/join \\newline)";
    assert!(source.contains(literal));
    let overlay = source.replacen(literal, "(string/join \\\r   \n)", 1);
    let start = overlay.find("\r   \n").unwrap() + 1;
    let options = FormatOptions::default();
    let selected = format_lines(&overlay, Language::Clojure, &options, start..start + 4).unwrap();
    assert_eq!(selected, overlay.replacen("\\\r   \n", "\\\r \n", 1));
    let formatted = format(&overlay, Language::Clojure, &options).unwrap();
    assert_eq!(character_tokens(&formatted), character_tokens(&overlay));
    assert_eq!(
        format(&formatted, Language::Clojure, &options).unwrap(),
        formatted
    );
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}

fn character_tokens(source: &str) -> Vec<String> {
    let syntax = reader::parse(source);
    assert!(syntax.errors.is_empty(), "{:?}", syntax.errors);
    syntax
        .syntax()
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == SyntaxKind::Character)
        .map(|token| token.text().to_owned())
        .collect()
}
