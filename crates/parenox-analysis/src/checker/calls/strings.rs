//! Type checks for JVM string functions with type-dependent behavior.
use super::{
    Checker, Compatibility, Env, Span, Type, Value, arithmetic::excludes_number, call_returns,
    has_closed_scalar_class,
};
use crate::Diagnostic;
use crate::reader::Form;
use crate::types::{IntegerRange, IntegerType, MAX_TUPLE_ITEMS};

const MAX_CONCATENATED_STRING_BYTES: usize = 1024;

pub(in crate::checker) fn is_string_search(name: &str) -> bool {
    matches!(
        name,
        "clojure.string/index-of" | "clojure.string/last-index-of"
    ) || string_predicate(name).is_some()
}

pub(in crate::checker) fn string_predicate(name: &str) -> Option<fn(&str, &str) -> bool> {
    match name {
        "clojure.string/starts-with?" => Some(|text, needle| text.starts_with(needle)),
        "clojure.string/ends-with?" => Some(|text, needle| text.ends_with(needle)),
        "clojure.string/includes?" => Some(|text, needle| text.contains(needle)),
        _ => None,
    }
}

fn literal_predicate_result(
    ty: &Type,
    needle: &str,
    matches: fn(&str, &str) -> bool,
) -> Option<bool> {
    match ty {
        Type::Str(text) => Some(matches(text, needle)),
        Type::Union(parts) => {
            let mut results = parts
                .iter()
                .map(|part| literal_predicate_result(part, needle, matches));
            let first = results.next()??;
            results.all(|result| result == Some(first)).then_some(first)
        }
        _ => None,
    }
}

pub(in crate::checker) fn concatenate_literal_strings(
    parts: impl IntoIterator<Item: AsRef<str>>,
) -> Type {
    let mut text = String::new();
    for part in parts {
        let part = part.as_ref();
        if part.len() > MAX_CONCATENATED_STRING_BYTES - text.len() {
            return Type::String;
        }
        text.push_str(part);
    }
    Type::Str(text)
}

impl Checker<'_> {
    pub(super) fn clojure_string_search(&mut self, name: &str, args: &[(Value, Span)]) -> Type {
        let [(receiver, receiver_span), (needle, needle_span), tail @ ..] = args else {
            unreachable!("string search arity was checked");
        };
        let predicate = string_predicate(name);
        let receiver_invalid = self.reject_search_text(receiver, *receiver_span, name);
        let needle_invalid = if name == "clojure.string/includes?" {
            self.reject_search_text(needle, *needle_span, name)
        } else {
            let expected = if predicate.is_some() {
                Type::String
            } else {
                Type::union([Type::String, Type::Character])
            };
            self.expect(needle, &expected, *needle_span, name);
            needle.known.known_intersection(&expected) == Some(Type::Never)
        };
        if let [(index, span)] = tail {
            self.expect(index, &Type::Number, *span, name);
        }
        if receiver_invalid
            || needle_invalid
            || tail.iter().any(|(index, _)| excludes_number(index))
        {
            self.may_throw();
            return Type::Never;
        }
        if let Some(predicate) = predicate {
            if let Type::Str(needle) = &needle.known
                && let Some(result) = literal_predicate_result(&receiver.known, needle, predicate)
            {
                return Type::Bool(result);
            }
            self.may_throw();
            return Type::Boolean;
        }
        let backward = name == "clojure.string/last-index-of";
        let start = match tail {
            [] => Some(if backward { i32::MAX } else { 0 }),
            [(index, _)] => index
                .known
                .subtype_of(&Type::Integral(IntegerType::FIXED))
                .then(|| index.known.exact_long_value().map(|start| start as i32))
                .flatten(),
            _ => unreachable!("string search arity was checked"),
        };
        if let (Type::Str(text), Some(start)) = (&receiver.known, start)
            && let Some(found) = literal_string_index(text, &needle.known, start, backward)
        {
            return found.map_or(Type::Nil, Type::Integer);
        }
        self.may_throw();
        Type::Integral(IntegerType::FIXED_INT32).nilable()
    }

    fn reject_search_text(&mut self, value: &Value, span: Span, name: &str) -> bool {
        // Other CharSequence implementations can also return normally.
        let invalid = (value.literal_container.is_some()
            || has_closed_scalar_class(&value.known)
            || matches!(value.known, Type::JvmArray(_)))
            && value.known.known_intersection(&Type::String) == Some(Type::Never);
        if invalid {
            self.diagnostics.push(Diagnostic::type_mismatch(
                span,
                name,
                "Non-nil CharSequence".into(),
                value.ty.to_string(),
            ));
        }
        invalid
    }

    pub(super) fn str_result(&mut self, args: &[(Value, Span)]) -> Type {
        if !args
            .iter()
            .all(|(value, _)| matches!(value.known, Type::Str(_) | Type::Nil))
        {
            self.may_throw();
            return Type::String;
        }
        concatenate_literal_strings(args.iter().filter_map(|(value, _)| match &value.known {
            Type::Str(part) => Some(part),
            _ => None,
        }))
    }

    pub(super) fn split_string(&mut self, args: &[(Value, Span)]) -> Type {
        let [(text, text_span), (pattern, pattern_span), limit @ ..] = args else {
            unreachable!("string split arity was checked");
        };
        self.expect(
            text,
            &Type::String,
            *text_span,
            "Argument 1 of clojure.string/split",
        );
        self.expect(
            pattern,
            &Type::Pattern,
            *pattern_span,
            "Argument 2 of clojure.string/split",
        );
        if let [(limit, span)] = limit {
            const CONTEXT: &str = "Argument 3 of clojure.string/split";
            self.expect(limit, &Type::Number, *span, CONTEXT);
            // Pattern.split accepts a JVM int. Only rule out conversions
            // already proved to overflow; in-range ratios and decimals work.
            if !self.globals.project_namespaces.contains("clojure.string")
                && !self.globals.has_modeled_root_write("clojure.string/split")
                && let Type::Integral(integer) = &limit.known
                && limit.known.has_stable_integer_conversion()
            {
                match integer.range {
                    IntegerRange::OutsideInt32 | IntegerRange::ExactLong(_) => {
                        self.arithmetic_exception();
                    }
                    IntegerRange::OutsideInt64 => self.illegal_argument(),
                    _ => return Type::Vector(Box::new(Type::String)),
                }
                self.error(
                    "PNX2801",
                    *span,
                    format!("{CONTEXT} is outside the signed 32-bit range"),
                );
                return Type::Never;
            }
        }
        Type::Vector(Box::new(Type::String))
    }

    pub(super) fn substring(
        &mut self,
        forms: &[Form],
        span: Span,
        env: &Env,
        stock: bool,
    ) -> Value {
        const NAME: &str = "clojure.core/subs";
        let args = self.typed_args(forms, env);
        let returns = call_returns(&args);
        if stock && (!returns || !self.path_reachable) {
            return Value::new(Type::Never);
        }
        let diagnostic_start = self.diagnostics.len();
        if !(2..=3).contains(&args.len()) {
            self.error(
                "PNX2554",
                span,
                "subs requires a string, start and optional end",
            );
            self.note_builtin_contract(diagnostic_start, NAME);
            if stock {
                self.arity_error();
                return Value::new(Type::Never);
            }
            return Value::new(Type::Unknown);
        }
        if !returns {
            return Value::new(Type::Never);
        }
        let value = self.substring_value(&args);
        self.note_builtin_contract(diagnostic_start, NAME);
        value
    }

    fn substring_value(&mut self, args: &[(Value, Span)]) -> Value {
        self.may_throw();
        let start = self.diagnostics.len();
        let (input, input_span) = &args[0];
        if !input.is_rejected() {
            self.expect(input, &Type::String, *input_span, "subs text");
        }
        for (value, span) in &args[1..] {
            if !value.is_rejected() {
                self.expect(value, &Type::Number, *span, "subs index");
            }
        }
        // A union with a valid String or Number path can still return.
        // Bounds and result inference require operands that might be accepted.
        let impossible_operand = self.diagnostics[start..]
            .iter()
            .any(|d| d.code == "PNX2322")
            && (input.literal_container.is_some()
                || input.known.known_intersection(&Type::String) == Some(Type::Never)
                || args[1..].iter().any(|(index, _)| excludes_number(index)));
        if impossible_operand || args.iter().any(|(value, _)| value.stops_evaluation()) {
            return Value::rejected_runtime_call();
        }
        if args.iter().any(|(value, _)| value.is_rejected()) {
            return Value::rejected_call();
        }
        let text = match &input.known {
            Type::Str(text) => Some(text),
            _ => None,
        };
        let length = text.map(|text| text.encode_utf16().count());
        let mut invalid = false;
        for (value, span) in &args[1..] {
            if let Some(index) = value.known.exact_integer_value()
                && (index < 0 || length.is_some_and(|len| index as usize > len))
            {
                self.error(
                    "PNX2801",
                    *span,
                    format!("Substring index {index} is out of bounds"),
                );
                invalid = true;
            }
        }
        if invalid {
            return Value::new(Type::Never);
        }
        let start = known_index(&args[1].0);
        let end = args.get(2).map_or(length, |(value, _)| known_index(value));
        if let (Some(start), Some(end)) = (start, end) {
            if end < start {
                self.error(
                    "PNX2801",
                    args.last().unwrap().1,
                    format!("Substring end {end} precedes start {start}"),
                );
                return Value::new(Type::Never);
            }
            if let Some(text) = text {
                let units: Vec<_> = text.encode_utf16().skip(start).take(end - start).collect();
                if let Ok(slice) = String::from_utf16(&units) {
                    return Value::new(Type::Str(slice));
                }
            }
        }
        Value::new(Type::String)
    }

    pub(super) fn regex_match(
        &mut self,
        forms: &[Form],
        span: Span,
        env: &Env,
        name: &str,
        stock: bool,
    ) -> Value {
        if name == "clojure.core/re-find"
            && let [matcher] = forms
        {
            return self.regex_find_matcher(matcher, span, env, stock);
        }
        let args = self.typed_args(forms, env);
        let start = self.diagnostics.len();
        let [(pattern, pattern_span), (text, text_span)] = args.as_slice() else {
            self.error(
                "PNX2554",
                span,
                format!("{name} requires a pattern and text"),
            );
            self.note_builtin_contract(start, name);
            return Value::new(Type::Unknown);
        };
        if !call_returns(&args) {
            return Value::new(Type::Never);
        }
        self.may_throw();
        self.expect(
            pattern,
            &Type::Pattern,
            *pattern_span,
            &format!("Argument 1 of {name}"),
        );
        if !stock || !known_regex_text(&text.known) {
            self.expect(
                text,
                &Type::String,
                *text_span,
                &format!("Argument 2 of {name}"),
            );
        }
        self.note_builtin_contract(start, name);

        let groups = || Type::Vector(Box::new(Type::String.nilable()));
        let result = match pattern.pattern_captures {
            Some(captures) if captures.count == 0 => Type::String,
            Some(captures) if usize::from(captures.count) < MAX_TUPLE_ITEMS => Type::Tuple(
                std::iter::once(Type::String)
                    .chain((0..captures.count).map(|index| {
                        if captures.required & (1_u32 << index) != 0 {
                            Type::String
                        } else {
                            Type::String.nilable()
                        }
                    }))
                    .collect(),
            ),
            Some(_) => groups(),
            None => Type::union([Type::String, groups()]),
        };
        Value::new(result.nilable()).with_ordinary_tuple()
    }

    fn regex_find_matcher(&mut self, form: &Form, span: Span, env: &Env, stock: bool) -> Value {
        const UNCHECKED: &str = "The stateful Matcher overload of re-find is unchecked";
        // A replacement may be a macro and need not evaluate its operand.
        if !stock {
            return self.unchecked_form(span, UNCHECKED);
        }
        let matcher = self.infer(form, env);
        if matcher.stops_evaluation() || !self.path_reachable {
            return Value::new(Type::Never);
        }
        if !definitely_not_matcher(&matcher.known) {
            return self.unchecked_form(span, UNCHECKED);
        }

        let start = self.diagnostics.len();
        let mut diagnostic = Diagnostic::type_mismatch(
            form.span,
            "Argument 1 of clojure.core/re-find",
            "java.util.regex.Matcher".into(),
            matcher.ty.to_string(),
        );
        diagnostic.notes = matcher.notes;
        self.diagnostics.push(diagnostic);
        self.note_builtin_contract(start, "clojure.core/re-find");
        if matcher.known == Type::Nil {
            self.null_pointer();
        } else if matcher.known.without_nil() == matcher.known {
            self.class_cast();
        } else {
            self.may_throw();
        }
        Value::new(Type::Never)
    }

    pub(super) fn case_string(&mut self, name: &str, (value, span): &(Value, Span)) -> Type {
        const NON_NIL: &str = "Non-nil value";
        if self.partial_scope.is_some() && value.known.contains_unknown() {
            return Type::String;
        }
        match non_nil_compatibility(&value.known) {
            Compatibility::Proven => {}
            Compatibility::Unproven => self.unproven_expectation(value, NON_NIL, *span, name),
            Compatibility::Mismatch => {
                let mut diagnostic =
                    Diagnostic::type_mismatch(*span, name, NON_NIL.into(), value.ty.to_string());
                diagnostic.notes = value.notes.clone();
                let remaining = value.ty.without_nil();
                if remaining != Type::Never && remaining.subtype_of(&Type::String) {
                    diagnostic.suggestions.push(self.nil_string_fallback(*span));
                } else {
                    diagnostic.help =
                        Some("Handle Nil before converting the value to a string.".into());
                }
                self.diagnostics.push(diagnostic);
            }
        }
        if value.known == Type::Nil {
            Type::Never
        } else {
            Type::String
        }
    }

    pub(super) fn blank_string(&mut self, (value, span): &(Value, Span)) -> Type {
        self.expect(
            value,
            &Type::union([Type::String, Type::Nil, Type::Bool(false)]),
            *span,
            "clojure.string/blank?",
        );
        match &value.known {
            input if input.truthy() == Type::Never => Type::Bool(true),
            Type::Str(text) if text.is_empty() => Type::Bool(true),
            _ => Type::Boolean,
        }
    }

    pub(super) fn join_string(&mut self, (value, span): &(Value, Span)) -> Type {
        let start = self.diagnostics.len();
        let returns = self.join_input(&value.known, *span);
        self.dedup_diagnostics(start);
        if returns { Type::String } else { Type::Never }
    }

    fn join_input(&mut self, ty: &Type, span: Span) -> bool {
        match ty {
            Type::Map(_) => true,
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.join_input(upper, span)
            }
            Type::Union(parts) => {
                let mut returns = false;
                for part in parts {
                    returns |= self.join_input(part, span);
                }
                returns
            }
            _ => self.seq_type(ty, "clojure.string/join", span) != Type::Never,
        }
    }

    pub(super) fn replace_string(&mut self, args: &[(Value, Span)], span: Span) -> Type {
        let [
            (text, text_span),
            (pattern, pattern_span),
            (replacement, replacement_span),
        ] = args
        else {
            unreachable!("replace arity is checked before dispatch");
        };
        self.expect(
            text,
            &Type::String,
            *text_span,
            "Argument 1 of clojure.string/replace",
        );
        if pattern.known.subtype_of(&Type::Character) {
            self.expect(
                replacement,
                &Type::Character,
                *replacement_span,
                "Character replacement",
            );
        } else if pattern.known.subtype_of(&Type::String) {
            self.expect(
                replacement,
                &Type::String,
                *replacement_span,
                "String replacement",
            );
        } else {
            let text_patterns = Type::union([Type::String, Type::Pattern]);
            if pattern.known.subtype_of(&text_patterns) {
                if !replacement.known.subtype_of(&Type::String) {
                    self.diagnostics.push(Diagnostic::analysis_gap(
                        "PNX9001",
                        *replacement_span,
                        "Regex replacement callback types are unavailable",
                    ));
                }
            } else {
                let supported = Type::union([Type::Character, text_patterns]);
                if pattern.known.subtype_of(&supported) {
                    self.diagnostics.push(Diagnostic::analysis_gap(
                        "PNX9001",
                        span,
                        "Replacement overloads require a known match type",
                    ));
                } else {
                    self.expect(
                        pattern,
                        &supported,
                        *pattern_span,
                        "Argument 2 of clojure.string/replace",
                    );
                }
            }
        }
        Type::String
    }
}

fn literal_string_index(
    text: &str,
    needle: &Type,
    start: i32,
    backward: bool,
) -> Option<Option<i32>> {
    // Bound allocation and UTF-16 substring work on the literal path.
    let limit = MAX_CONCATENATED_STRING_BYTES;
    if text.len() > limit {
        return None;
    }
    let text: Vec<_> = text.encode_utf16().collect();
    let needle: Vec<_> = match needle {
        Type::Str(needle) if needle.len() <= limit => needle.encode_utf16().collect(),
        Type::Char(ch) if ch.len_utf16() == 1 => vec![*ch as u16],
        _ => return None,
    };
    let Some(last) = text.len().checked_sub(needle.len()) else {
        return Some(None);
    };
    let matches = |&index: &usize| text[index..].starts_with(&needle);
    let found = if backward {
        usize::try_from(start)
            .ok()
            .and_then(|start| (0..=start.min(last)).rev().find(matches))
    } else {
        let start = start.max(0) as usize;
        let start = if needle.is_empty() {
            start.min(last)
        } else {
            start
        };
        (start..=last).find(matches)
    };
    Some(found.map(|index| index as i32))
}

fn non_nil_compatibility(ty: &Type) -> Compatibility {
    match ty {
        Type::Nil => Compatibility::Mismatch,
        Type::Any | Type::Unknown | Type::SpecValue => Compatibility::Unproven,
        Type::Parameter(parameter) => parameter
            .upper
            .as_ref()
            .map_or(Compatibility::Mismatch, non_nil_compatibility),
        Type::Union(parts) => Compatibility::all(parts.iter().map(non_nil_compatibility)),
        _ => Compatibility::Proven,
    }
}

fn definitely_not_matcher(ty: &Type) -> bool {
    match ty {
        Type::JvmObject { class, exact } => *exact && class.as_ref() != "java.util.regex.Matcher",
        Type::Union(parts) => parts.iter().all(definitely_not_matcher),
        ty => has_closed_scalar_class(ty) || matches!(ty, Type::JvmArray(_)),
    }
}

fn known_regex_text(ty: &Type) -> bool {
    match ty {
        Type::String | Type::Str(_) => true,
        // Pattern.matcher takes a CharSequence. The final JDK buffer
        // classes, like String, yield non-nil text for a matched group.
        Type::JvmObject { class, .. } => {
            matches!(
                class.as_ref(),
                "java.lang.StringBuilder" | "java.lang.StringBuffer"
            )
        }
        Type::Union(parts) => parts.iter().all(known_regex_text),
        _ => false,
    }
}

fn known_index(value: &Value) -> Option<usize> {
    usize::try_from(value.known.exact_integer_value()?).ok()
}
