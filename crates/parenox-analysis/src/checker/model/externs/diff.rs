//! Compare resolved extern declarations without consulting implementation bodies.
use std::collections::{BTreeMap, BTreeSet};

use super::{ExternCache, ExternalDeclaration};
use crate::checker::model::GuardMode;
use crate::reader::Span;
use crate::types::{Compatibility, Type, extern_drift};
use crate::{ExternChange, ExternChangeKind as Change, ExternDefinition, ExternMismatch};

impl ExternCache {
    pub fn changes_from(&self, before: &Self) -> Vec<ExternChange> {
        let before = before.surface();
        let after = self.surface();
        let names: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
        names
            .into_iter()
            .filter_map(|name| {
                let old = before.get(name).copied();
                let new = after.get(name).copied();
                let (kind, mismatch) = match (old, new) {
                    (None, Some(_)) => (Change::Added, None),
                    (Some(_), None) => (Change::Removed, None),
                    (Some((old, _)), Some((new, _))) => changed(old, new)?,
                    (None, None) => unreachable!(),
                };
                let (argument_count, detail) =
                    mismatch.map_or((None, None), |(count, detail)| (Some(count), Some(detail)));
                Some(ExternChange {
                    name: name.into(),
                    kind,
                    argument_count,
                    detail,
                    before: old.map(definition),
                    after: new.map(definition),
                })
            })
            .collect()
    }

    fn surface(&self) -> BTreeMap<&str, (&ExternalDeclaration, Span)> {
        let spans: BTreeMap<_, _> = self
            .files
            .iter()
            .flat_map(|file| file.spans.iter())
            .collect();
        self.table
            .iter()
            .flat_map(|table| table.namespaces.values())
            .flat_map(|table| {
                table
                    .iter()
                    .map(|(name, declaration)| (name.as_str(), (declaration, *spans[name])))
            })
            .collect()
    }
}

fn changed(
    old: &ExternalDeclaration,
    new: &ExternalDeclaration,
) -> Option<(Change, Option<(usize, ExternMismatch)>)> {
    use ExternalDeclaration::{Function, Literal, Macro, Spec};
    match (old, new) {
        (Function(old), Function(new)) => {
            let guard_change = if old.guard == new.guard {
                None
            } else {
                Some(match (&old.guard, &new.guard) {
                    (Some(_), None) => Change::Breaking,
                    (Some(old), Some(new)) if !new.supports(old) => Change::Unproven,
                    _ => Change::Compatible,
                })
            };
            if old.signatures.len() == new.signatures.len()
                && old
                    .signatures
                    .iter()
                    .zip(new.signatures.iter())
                    .all(|(a, b)| a.same_type(b))
            {
                return guard_change.map(|change| (change, None));
            }
            Some(match extern_drift(&new.signatures, &old.signatures) {
                None => (guard_change.unwrap_or(Change::Compatible), None),
                Some((count, Compatibility::Mismatch, detail)) => {
                    (Change::Breaking, Some((count, detail)))
                }
                Some((count, _, detail)) => (Change::Unproven, Some((count, detail))),
            })
        }
        (Macro(old), Macro(new))
            if old.shape() == new.shape() && old.signatures() == new.signatures() =>
        {
            None
        }
        (Literal(old), Literal(new)) => {
            (old.edn != new.edn).then_some((Change::ValueChanged, None))
        }
        (Spec(old), Spec(new)) => (old.conversion != new.conversion
            || old.alias != new.alias
            || old.registration.namespace != new.registration.namespace)
            .then_some((Change::Unproven, None)),
        _ => Some((Change::Breaking, None)),
    }
}

fn definition((extern_, span): (&ExternalDeclaration, Span)) -> ExternDefinition {
    let declaration = match extern_ {
        ExternalDeclaration::Function(contract) => {
            let signature = Type::Function(contract.signatures.clone());
            contract.guard.as_ref().map_or_else(
                || signature.to_string(),
                |guard| {
                    format!(
                        "{signature} with {} guard on argument {} ({})",
                        match guard.mode {
                            GuardMode::Then => "true-branch",
                            GuardMode::Both => "two-way",
                            GuardMode::Some => "non-nil-result",
                        },
                        guard.argument + 1,
                        guard.ty,
                    )
                },
            )
        }
        ExternalDeclaration::Macro(scope) => match scope.signatures() {
            Some(signatures) => format!(
                "{{:macro {} :sig {}}}",
                scope.shape(),
                Type::Function(signatures.clone())
            ),
            None if scope.describes_generated_var() => {
                format!("{{:macro {} :generated true}}", scope.shape())
            }
            None => format!("{{:macro {}}}", scope.shape()),
        },
        ExternalDeclaration::Literal(literal) => format!("{{:value {}}}", literal.edn),
        ExternalDeclaration::Spec(spec) => {
            let result = spec
                .conversion
                .proposal_result()
                .expect("checked extern spec");
            format!(
                "{} -> {result} (registered by {})",
                spec.conversion.success_input(),
                spec.registration.namespace
            )
        }
        ExternalDeclaration::PendingSpec(_) => unreachable!("merged externs are resolved"),
    };
    ExternDefinition {
        origin: extern_.origin().clone(),
        span,
        declaration,
    }
}
