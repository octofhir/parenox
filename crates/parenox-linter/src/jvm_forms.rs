//! Rules restricted to known JVM expression positions, without expanding macros.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{Form, Kind};

use crate::config::RuleLevels;
use crate::{Code, Finding, Level};

pub(super) fn check(forms: &[Form], rules: RuleLevels<'_>, findings: &mut Vec<Finding>) {
    let unused_binding = rules.level(Code::UnusedBinding);
    let unreachable_do_tail = rules.level(Code::UnreachableDoTail);
    let shadowed_let_binding = rules.level(Code::ShadowedLetBinding);
    let discarded_pure_do_value = rules.level(Code::DiscardedPureDoValue);
    if unused_binding.is_none()
        && unreachable_do_tail.is_none()
        && shadowed_let_binding.is_none()
        && discarded_pure_do_value.is_none()
    {
        return;
    }
    let previous_count = findings.len();
    let mut walk = Walk {
        unused_binding,
        unreachable_do_tail,
        shadowed_let_binding,
        discarded_pure_do_value,
        locals: BTreeMap::new(),
        findings,
    };
    walk.visit_all(forms);
    if findings.len() != previous_count {
        findings.sort_by_key(|finding| finding.span.start.offset);
    }
}

struct Walk<'source, 'report> {
    unused_binding: Option<Level>,
    unreachable_do_tail: Option<Level>,
    shadowed_let_binding: Option<Level>,
    discarded_pure_do_value: Option<Level>,
    locals: BTreeMap<&'source str, bool>,
    findings: &'report mut Vec<Finding>,
}

impl<'source> Walk<'source, '_> {
    /// Whether every expression in this subtree was understood. An opaque
    /// subtree may use any currently visible local, even through macro expansion.
    fn visit(&mut self, form: &'source Form) -> bool {
        match &form.kind {
            Kind::Symbol(name) => {
                if let Some(used) = self.locals.get_mut(name.as_str()) {
                    *used = true;
                }
                true
            }
            Kind::List(items) => self.visit_list(items),
            Kind::Vector(items) | Kind::Map(items) | Kind::Set(items) => self.visit_all(items),
            Kind::Quote(_)
            | Kind::Nil
            | Kind::Bool(_)
            | Kind::String(_)
            | Kind::Utf16String(_)
            | Kind::Character(_)
            | Kind::Number
            | Kind::SymbolicNumber(_)
            | Kind::Keyword(_)
            | Kind::Regex { .. } => true,
            Kind::AnonymousFunction(_)
            | Kind::AnonymousArgument(_)
            | Kind::SyntaxQuote(_)
            | Kind::Unquote { .. }
            | Kind::AutoNamespacedMap { .. }
            | Kind::Metadata(_, _)
            | Kind::Tagged(_, _)
            | Kind::Conditional { .. } => false,
        }
    }

    fn visit_all(&mut self, forms: &'source [Form]) -> bool {
        let mut complete = true;
        for form in forms {
            // Don't short-circuit: independent nested scopes can still be checked.
            complete &= self.visit(form);
        }
        complete
    }

    fn visit_list(&mut self, items: &'source [Form]) -> bool {
        let Some((head, args)) = items.split_first() else {
            return true;
        };
        match &head.kind {
            Kind::Symbol(name) => match (name.as_str(), args) {
                ("quote", [_]) => true,
                ("do", _) => self.visit_do(args),
                ("if", [_, _] | [_, _, _]) | ("throw", [_]) | ("recur", _) => self.visit_all(args),
                ("def", [name, init]) if matches!(name.kind, Kind::Symbol(_)) => self.visit(init),
                ("def", [name, doc, init])
                    if matches!(name.kind, Kind::Symbol(_)) && doc.is_string() =>
                {
                    self.visit(init)
                }
                ("let*", [bindings, body @ ..]) => self.visit_let(bindings, body),
                _ => false,
            },
            Kind::Keyword(_) => self.visit_all(args),
            _ => false,
        }
    }

    fn visit_do(&mut self, body: &'source [Form]) -> bool {
        if self.unreachable_do_tail.is_some() || self.discarded_pure_do_value.is_some() {
            self.check_do_statements(body);
        }
        self.visit_all(body)
    }

    fn check_do_statements(&mut self, body: &[Form]) {
        for pair in body.windows(2) {
            let statement = &pair[0];
            if direct_throw(statement) {
                if let Some(level) = self.unreachable_do_tail {
                    self.findings.push(Finding {
                        code: Code::UnreachableDoTail,
                        level,
                        span: pair[1].span,
                        message: "Unreachable expression after throw".into(),
                    });
                }
                break;
            }
            if let Some(level) = self.discarded_pure_do_value
                && matches!(
                    statement.kind,
                    Kind::String(_)
                        | Kind::Utf16String(_)
                        | Kind::Number
                        | Kind::SymbolicNumber(_)
                        | Kind::Keyword(_)
                )
            {
                self.findings.push(Finding {
                    code: Code::DiscardedPureDoValue,
                    level,
                    span: statement.span,
                    message: "This literal's value is discarded by do".into(),
                });
            }
        }
    }

    fn visit_let(&mut self, bindings: &'source Form, body: &'source [Form]) -> bool {
        let Kind::Vector(items) = &bindings.kind else {
            return false;
        };
        let (bindings, leftover) = items.as_chunks::<2>();
        if !leftover.is_empty()
            || bindings
                .iter()
                .any(|[binding, _]| local_name(binding).is_none())
        {
            return false;
        }

        self.check_shadowed_let_bindings(bindings);

        let mut scope = self
            .unused_binding
            .map(|level| (level, Vec::with_capacity(bindings.len())));
        let mut complete = true;
        for [binding, init] in bindings {
            // The initializer sees earlier bindings, not the one it creates.
            complete &= self.visit(init);
            if let Some((_, previous)) = &mut scope {
                let name = local_name(binding).unwrap();
                previous.push((binding, name, self.locals.insert(name, false)));
            }
        }
        complete &= self.visit_all(body);
        if let Some((level, previous)) = scope {
            for (binding, name, shadowed) in previous.into_iter().rev() {
                let used = self.locals.remove(name).unwrap();
                if complete && !used && !name.starts_with('_') {
                    self.findings.push(Finding {
                        code: Code::UnusedBinding,
                        level,
                        span: binding.span,
                        message: format!("Unused local binding {name}"),
                    });
                }
                if let Some(used) = shadowed {
                    self.locals.insert(name, used);
                }
            }
        }
        complete
    }

    fn check_shadowed_let_bindings(&mut self, bindings: &[[Form; 2]]) {
        let Some(level) = self.shadowed_let_binding else {
            return;
        };
        if bindings.len() < 2 {
            return;
        }
        let mut seen = BTreeSet::new();
        for [binding, _] in bindings {
            let name = local_name(binding).unwrap();
            if !name.starts_with('_') && !seen.insert(name) {
                self.findings.push(Finding {
                    code: Code::ShadowedLetBinding,
                    level,
                    span: binding.span,
                    message: format!("Binding {name} shadows an earlier binding in the same let*"),
                });
            }
        }
    }
}

fn direct_throw(form: &Form) -> bool {
    matches!(
        &form.kind,
        Kind::List(items) if matches!(items.as_slice(), [head, _]
            if matches!(&head.kind, Kind::Symbol(name) if name == "throw"))
    )
}

fn local_name(form: &Form) -> Option<&str> {
    match &form.kind {
        Kind::Symbol(name) if name != "&" && !name.contains('/') => Some(name),
        _ => None,
    }
}
