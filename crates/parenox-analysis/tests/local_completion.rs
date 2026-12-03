use std::collections::BTreeSet;

use parenox_analysis::{Session, Source};

#[test]
fn local_completion_follows_changes_to_the_provider_call_target() {
    let caller = "(ns caller (:require [api :as api]))\n(defn run [fragment] (-> frag api/echo))";
    let provider = "(ns api)\n(defn echo [x] x)\n(defmacro omit [_] nil)";
    let opaque = format!("{provider}\n(omit nil)");
    let initializer = format!("{provider}\n(def value (omit nil))");
    let replaced = format!("{provider}\n(defmacro echo [_] nil)");
    let offset = caller.rfind("frag").unwrap();
    let paths = BTreeSet::from(["caller.clj"]);
    let mut session = Session::default();

    for (source, expected) in [
        (provider, &["fragment"][..]),
        (&opaque, &[]),
        (provider, &["fragment"]),
        (&initializer, &[]),
        (provider, &["fragment"]),
        (&replaced, &[]),
        (provider, &["fragment"]),
    ] {
        session.check_project_documents(
            &[
                Source {
                    path: "api.clj",
                    source,
                },
                Source {
                    path: "caller.clj",
                    source: caller,
                },
            ],
            &[],
            &paths,
        );
        let items = session.complete_local("caller.clj", offset, "frag", 10);
        let names: Vec<_> = items.iter().map(|item| item.name.as_ref()).collect();
        assert_eq!(names, expected, "{source}");
    }
}
