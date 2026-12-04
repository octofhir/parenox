//! Reuse unannotated results after edits inside existing function bodies.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::super::{Model, contracts::function_parts, interfaces::LocalInterface};
use super::CheckedBody;
use crate::reader::{Form, Kind, Span};
use crate::source_forms::SourceForms;

pub(super) struct BodySource {
    text: Arc<str>,
    forms: Arc<SourceForms>,
    interface: Arc<LocalInterface>,
}

impl BodySource {
    pub(super) fn new(model: &Model, source: &Arc<str>) -> Self {
        Self {
            text: source.clone(),
            forms: model.source_forms.clone(),
            interface: model.local_interface.clone(),
        }
    }

    pub(super) fn retain_after_edit(
        &mut self,
        model: &Model,
        source: &Arc<str>,
        bodies: &mut BTreeMap<(bool, usize), CheckedBody>,
    ) -> bool {
        if bodies.is_empty()
            || self.text.as_ref() == source.as_ref()
            || self.interface != model.local_interface
            || self.forms.len() != model.source_forms.len()
        {
            return false;
        }
        let forms = self.forms.iter().zip(model.source_forms.iter());
        let offsets = model.unchecked_definition_offsets();
        let mut changed_bodies = BTreeSet::new();
        let mut changed_helpers = BTreeSet::new();
        let mut shifted_helpers = BTreeSet::new();
        let mut shifted_declarations = false;
        for (old, new) in forms.clone() {
            let same_text = text_matches((&self.text, old.span), (source, new.span));
            if same_text && old.span == new.span {
                continue;
            }
            let header = ordinary_header(new);
            let helper = header.and_then(|(name, _)| {
                model
                    .local_function(name)
                    .filter(|function| function.span == new.span && function.inferred())
            });
            let offset = new.span.start.offset;
            let ordinary = header.is_some() && (offsets.contains(&offset) || helper.is_some());
            if !same_text {
                // Changes to declarations or function headers can change resolution.
                if !ordinary
                    || !ordinary_header(old).zip(header).is_some_and(
                        |((_, old_header), (_, new_header))| {
                            text_matches((&self.text, old_header), (source, new_header))
                        },
                    )
                {
                    return false;
                }
                changed_bodies.insert(offset);
                if let Some(helper) = helper {
                    changed_helpers.insert(helper.name.as_str());
                }
            }
            if old.span != new.span {
                if let Some(helper) = helper {
                    shifted_helpers.insert(helper.name.as_str());
                } else if !ordinary {
                    shifted_declarations = true;
                }
            }
        }

        let mut previous = std::mem::take(bodies);
        for (old, new) in forms {
            let offset = new.span.start.offset;
            if !offsets.contains(&offset)
                || changed_bodies.contains(&offset)
                || ordinary_header(new).is_none()
            {
                continue;
            }
            let Some(body) = previous.remove(&(false, old.span.start.offset)) else {
                continue;
            };
            let helpers = &body.local_helpers;
            // Findings and their call-chain notes contain absolute source positions.
            if helpers
                .iter()
                .any(|name| changed_helpers.contains(name.as_str()))
                || (!body.diagnostics.is_empty()
                    && (old.span != new.span
                        || shifted_declarations
                        || helpers
                            .iter()
                            .any(|name| shifted_helpers.contains(name.as_str()))))
            {
                continue;
            }
            bodies.insert((false, offset), body);
        }
        *self = Self::new(model, source);
        true
    }
}

fn ordinary_header(form: &Form) -> Option<(&str, Span)> {
    let Kind::List(items) = &form.kind else {
        return None;
    };
    let [head, name, tail @ ..] = items.as_slice() else {
        return None;
    };
    if !matches!(
        head.symbol()?,
        "defn" | "defn-" | "clojure.core/defn" | "clojure.core/defn-"
    ) {
        return None;
    }
    let parameters = function_parts(tail).0.first()?;
    parameters.vector()?;
    Some((
        name.symbol()?,
        Span {
            start: form.span.start,
            end: parameters.span.end,
        },
    ))
}

fn text_matches((old, before): (&str, Span), (new, after): (&str, Span)) -> bool {
    old.get(before.start.offset..before.end.offset)
        .zip(new.get(after.start.offset..after.end.offset))
        .is_some_and(|(old, new)| old == new)
}
