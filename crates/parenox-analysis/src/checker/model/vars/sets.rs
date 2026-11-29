//! Exact inputs to bounded clojure.set initializers.
use std::collections::BTreeMap;

use super::super::super::exact_set_member;
use super::super::type_forms::literal_union_member;
use super::initializers::MAX_SUBSTITUTED_BYTES;
use super::{Declarations, Model, inert, prior_initializer};
use crate::reader::{Form, Kind, classify_number_with_class};
use crate::types::{MAX_TUPLE_ITEMS, Type};

const MAX_UNION_MEMBERS: usize = 256;

pub(super) fn union_members<'a>(
    declarations: &'a Declarations,
    forms: &'a [Form],
    source: &str,
    inputs: &'a [Form],
    before: usize,
    model: &Model,
) -> Option<Vec<&'a Form>> {
    if inputs.len() > MAX_TUPLE_ITEMS {
        return None;
    }
    let mut remaining = MAX_UNION_MEMBERS;
    let mut sets = Vec::with_capacity(inputs.len());
    for input in inputs {
        let members =
            literal_members(declarations, forms, source, input, before, remaining, model)?;
        remaining -= members.len();
        sets.push(members);
    }
    let seed = match sets.as_slice() {
        [] => return Some(Vec::new()),
        // The binary arity keeps the left set on a tie.
        [left, right] => usize::from(left.len() < right.len()),
        // bubble-max-key promotes the last largest set. All other sets keep their input order.
        _ => (0..sets.len()).max_by_key(|&index| sets[index].len())?,
    };
    let mut merged = std::mem::take(&mut sets[seed]);
    let variadic = inputs.len() > 2;
    for members in sets {
        for (key, value) in members {
            let stored = merged.entry(key).or_insert(value);
            if variadic
                && matches!(value.kind, Kind::Number)
                && member_class(source, stored) != member_class(source, value)
            {
                // Variadic union uses transient into. The key used by seq and the value
                // returned by get can have different classes, which literal EDN cannot encode.
                return None;
            }
        }
    }
    Some(merged.into_values().collect())
}

fn member_class(source: &str, form: &Form) -> Option<crate::reader::IntegerLiteralClass> {
    classify_number_with_class(&source[form.span.start.offset..form.span.end.offset]).1
}

fn literal_members<'a>(
    declarations: &'a Declarations,
    forms: &'a [Form],
    source: &str,
    input: &'a Form,
    before: usize,
    max_members: usize,
    model: &Model,
) -> Option<BTreeMap<Type, &'a Form>> {
    let input = match &input.kind {
        Kind::Symbol(local)
            if !local.contains('/') && !declarations.forward_vars.contains_key(local) =>
        {
            let qualified = format!("{}/{local}", declarations.namespace());
            match model.literal_root_type(&qualified)? {
                Type::Set(_) => prior_initializer(declarations, forms, local, before)?,
                _ => return None,
            }
        }
        _ => input,
    };
    let quoted = input.quote_operand();
    let Kind::Set(items) = &quoted.unwrap_or(input).kind else {
        return None;
    };
    if items.len() > max_members
        || input.span.end.offset - input.span.start.offset > MAX_SUBSTITUTED_BYTES
        || !inert(input, false)
    {
        return None;
    }
    let mut seen = BTreeMap::new();
    for item in items {
        let value = match (quoted.is_some(), &item.kind) {
            (true, Kind::Symbol(_)) => item,
            (false, Kind::Quote(_) | Kind::List(_)) => {
                let value = item.quote_operand()?;
                matches!(value.kind, Kind::Symbol(_)).then_some(value)?
            }
            (
                _,
                Kind::Number
                | Kind::Nil
                | Kind::Bool(_)
                | Kind::Keyword(_)
                | Kind::String(_)
                | Kind::Character(_),
            ) => item,
            _ => return None,
        };
        let ty = if matches!(value.kind, Kind::Number) {
            Type::from_numeric_token(&source[value.span.start.offset..value.span.end.offset])
        } else {
            literal_union_member(&declarations.names, value, source, true)?
        };
        if seen
            .insert(exact_set_member(&ty)?.into_owned(), value)
            .is_some()
        {
            return None;
        }
    }
    Some(seen)
}
