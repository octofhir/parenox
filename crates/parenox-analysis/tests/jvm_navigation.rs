use parenox_analysis::{Session, Source};

#[test]
fn jvm_receiver_and_argument_symbols_resolve_to_bindings() {
    let source = r#"(ns callers)
      (defn call [receiver argument member]
        [(.member receiver argument)
         (. receiver (member argument))])"#;
    let path = "callers.clj";
    let mut session = Session::default();
    session.check(path, source);

    for name in ["receiver", "argument"] {
        let mut mentions = source.match_indices(name);
        let (binding, _) = mentions.next().unwrap();
        for (use_site, _) in mentions {
            let definition = session
                .definition(path, use_site)
                .unwrap_or_else(|| panic!("Missing definition for {name} at {use_site}"));
            assert_eq!(definition.span.start.offset, binding);
        }
        let references = session.references(path, binding, true);
        assert_eq!(
            references
                .into_iter()
                .map(|site| site.span.start.offset)
                .collect::<Vec<_>>(),
            source
                .match_indices(name)
                .map(|(offset, _)| offset)
                .collect::<Vec<_>>()
        );
    }
    assert!(
        session
            .definition(path, source.rfind("member").unwrap())
            .is_none()
    );
}

#[test]
fn operands_of_a_referred_dotted_macro_remain_opaque() {
    let provider = Source {
        path: "api.clj",
        source: "(ns api) (defmacro .member [& payload] nil)",
    };
    let caller = Source {
        path: "callers.clj",
        source: "(ns callers (:require [api :refer [.member]]))
                 (defn call [receiver argument] (.member receiver argument))",
    };
    let mut session = Session::default();
    session.check_project(&[provider, caller], None);
    for name in ["receiver", "argument"] {
        let use_site = caller.source.rfind(name).unwrap();
        assert!(session.definition(caller.path, use_site).is_none());
    }
}
