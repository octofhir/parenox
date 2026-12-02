use parenox_frontend::reader::{Form, Kind};

/// Visit written forms, including macro arguments, quoted data and metadata.
/// A visitor can stop at an unsupported form by returning false.
pub(super) fn visit_all(forms: &[Form], visit: &mut impl FnMut(&Form) -> bool) -> bool {
    forms.iter().all(|form| {
        visit(form)
            && match &form.kind {
                Kind::List(items)
                | Kind::Vector(items)
                | Kind::Map(items)
                | Kind::Set(items)
                | Kind::AutoNamespacedMap { entries: items, .. } => visit_all(items, visit),
                Kind::AnonymousFunction(f) => visit_all(&f.body, visit),
                Kind::Quote(form)
                | Kind::SyntaxQuote(form)
                | Kind::Unquote { form, .. }
                | Kind::Conditional { form, .. } => {
                    visit_all(std::slice::from_ref(form.as_ref()), visit)
                }
                Kind::Metadata(meta, form) | Kind::Tagged(meta, form) => {
                    visit_all(std::slice::from_ref(meta.as_ref()), visit)
                        && visit_all(std::slice::from_ref(form.as_ref()), visit)
                }
                _ => true,
            }
    })
}
