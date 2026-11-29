//! The supported type syntax shared by source contracts and spec declarations.
mod conjunction;
mod conversion;
mod function_specs;
pub(super) use conversion::{
    enum_conversion, inverted_literal, literal_integer_enum, live_lookup_conversion,
    live_lookup_projection, named_tagged_branches, projected_collection_child, resolves,
    source_conversion, string_keyed_map_child, structured_conversion, tagged_or, tagged_projection,
    tagged_projection_branches,
};
pub(super) use function_specs::read_function_spec;

use std::collections::{BTreeMap, BTreeSet};

use super::Names;
use crate::Diagnostic;
use crate::checker::function_forms::{lexical_function_clauses, split_method_name};
use crate::checker::maps::literal_key_type;
use crate::checker::quote::quoted_symbol;
use crate::reader::{Form, Kind, Span};
use crate::types::{
    Arity, ExtraFields, Field, IntegerClass, IntegerType, JvmArrayClass, LengthBounds,
    MAX_TUPLE_ITEMS, MapType, Parameters, SPEC_INVALID, Type,
};

pub(super) fn read_type(
    names: &Names,
    form: &Form,
    source: &str,
    diagnostics: &mut Vec<Diagnostic>,
    lookup: impl FnMut(&str, Span) -> Option<Type>,
) -> (Type, bool) {
    let mut reader = TypeReader {
        names,
        source,
        parameters: None,
        literal_shapes: false,
        unchecked_inputs: None,
        partial_input: false,
        diagnostics,
        lookup,
    };
    let ty = reader.parse(form);
    (ty, reader.partial_input)
}

pub(super) fn read_type_with_parameters(
    names: &Names,
    form: &Form,
    source: &str,
    parameters: Option<&Parameters>,
    unchecked_inputs: Option<&BTreeSet<String>>,
    diagnostics: &mut Vec<Diagnostic>,
    lookup: impl FnMut(&str, Span) -> Option<Type>,
) -> Type {
    TypeReader {
        names,
        source,
        parameters,
        literal_shapes: true,
        unchecked_inputs,
        partial_input: false,
        diagnostics,
        lookup,
    }
    .parse(form)
}

struct TypeReader<'a, F> {
    names: &'a Names,
    source: &'a str,
    parameters: Option<&'a Parameters>,
    literal_shapes: bool,
    unchecked_inputs: Option<&'a BTreeSet<String>>,
    partial_input: bool,
    diagnostics: &'a mut Vec<Diagnostic>,
    lookup: F,
}

pub(super) fn literal_int_in_domain(names: &Names, form: &Form, source: &str) -> Option<Type> {
    let Kind::List(items) = &form.without_metadata().kind else {
        return None;
    };
    let [head, start, end] = items.as_slice() else {
        return None;
    };
    resolves(names, head, "clojure.spec.alpha", "int-in")
        .then(|| int_in_domain(names, head, start, end, source).ok())
        .flatten()
}

fn int_in_domain(
    names: &Names,
    head: &Form,
    start: &Form,
    end: &Form,
    source: &str,
) -> Result<Type, (Span, &'static str)> {
    if head
        .symbol()
        .is_some_and(|name| names.spec_core_shadows.contains(name))
    {
        return Err((head.span, "The standard s/int-in macro is shadowed"));
    }
    let Some(min) = Type::written_long(start, source).filter(|value| i32::try_from(*value).is_ok())
    else {
        return Err((
            start.span,
            "s/int-in needs a literal start in the JVM int range",
        ));
    };
    let Some(exclusive) = Type::written_long(end, source) else {
        return Err((end.span, "s/int-in needs a literal exclusive end"));
    };
    Type::fixed_int_range(min, exclusive).ok_or((
        end.span,
        "s/int-in needs a literal end whose predecessor fits a JVM int",
    ))
}

impl<F: FnMut(&str, Span) -> Option<Type>> TypeReader<'_, F> {
    fn error(&mut self, code: &str, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(code, span, message));
    }

    fn lookup_spec(&mut self, key: &str, span: Span) -> Option<Type> {
        let ty = (self.lookup)(key, span)?;
        if self.unchecked_inputs.is_some_and(|keys| keys.contains(key)) {
            self.diagnostics.push(Diagnostic::analysis_gap(
                "PNX9001",
                span,
                format!("Spec {key} has an unchecked input type in this function contract"),
            ));
        }
        Some(ty)
    }

    fn spec(&mut self, key: &str, span: Span) -> Type {
        self.lookup_spec(key, span).unwrap_or_else(|| {
            self.error("PNX9001", span, format!("No declaration for spec {key}"));
            Type::Unknown
        })
    }

    fn map_fields(
        &mut self,
        forms: &[Form],
        fields: &mut BTreeMap<Type, Field>,
        required: bool,
    ) -> Option<()> {
        for [key, ty] in forms.as_chunks::<2>().0 {
            let Some(name) = literal_key_type(key, |key| self.names.key(key))
                .or_else(|| Type::integer_literal(key, self.source))
                .or_else(|| {
                    key.symbol()
                        .or_else(|| quoted_symbol(key))
                        .map(|name| Type::Sym(name.to_owned()))
                })
            else {
                self.error(
                    "PNX9001",
                    key.span,
                    "A literal map type requires nil, boolean, character, keyword, string, symbol or supported integer keys",
                );
                return None;
            };
            if fields
                .insert(name, Field::new(self.parse(ty), required))
                .is_some()
            {
                self.error("PNX9001", key.span, "Duplicate key in a literal map type");
                return None;
            }
        }
        Some(())
    }

    fn map_shape(&mut self, form: &Form, args: &[Form]) -> Option<MapType> {
        if let [options] = args
            && let Some(options) = options.map()
        {
            let mut map = MapType {
                fields: BTreeMap::new(),
                extra: ExtraFields::Closed,
            };
            let mut seen = std::collections::BTreeSet::new();
            for [key, value] in options.as_chunks::<2>().0 {
                let option = key.keyword();
                if !seen.insert(option) {
                    self.error("PNX9001", key.span, "Duplicate t/map option");
                    return None;
                }
                match (option, value.map(), value.keyword()) {
                    (Some(":req" | ":opt"), Some(fields), _) => {
                        self.map_fields(fields, &mut map.fields, option == Some(":req"))?;
                    }
                    (Some(":extra"), _, Some(":open")) => map.extra = ExtraFields::Open,
                    (Some(":extra"), _, Some(":closed")) => {}
                    _ => {
                        self.error(
                            "PNX9001",
                            key.span,
                            "t/map expects :req and :opt field maps and :extra :open or :closed",
                        );
                        return None;
                    }
                }
            }
            Some(map)
        } else {
            self.error(
                "PNX9001",
                form.span,
                "Expected (t/map {:req {...} :opt {...} :extra :open})",
            );
            None
        }
    }

    fn parse(&mut self, form: &Form) -> Type {
        if let Some(symbol) = form.symbol()
            && let Some(parameter) = self
                .parameters
                .and_then(|binders| binders.iter().find(|parameter| parameter.name == symbol))
        {
            return Type::Parameter(parameter.clone());
        }
        match &form.without_metadata().kind {
            Kind::Symbol(s) if self.literal_shapes && s == "t/any" => Type::Any,
            Kind::Symbol(s) if self.literal_shapes && s == "java.lang.Class" => Type::JvmClass,
            Kind::Symbol(s) if self.literal_shapes && s == "clojure.lang.Atom" => Type::JvmAtom,
            Kind::Symbol(s)
                if self.literal_shapes
                    && (s == "java.util.Iterator"
                        || self
                            .names
                            .imports
                            .get(s)
                            .is_some_and(|class| class == "java.util.Iterator")) =>
            {
                Type::JvmIterator
            }
            Kind::Symbol(s) => predicate_type(self.names, s).unwrap_or_else(|| {
                if self.names.spec_core_shadows.contains(s) {
                    return self.unchecked_predicate(
                        form.span,
                        format!("Source predicate {s} is unchecked"),
                    );
                } else if matches!(
                    self.names.resolve_parts(s),
                    ("clojure.core", "fn?" | "inst?")
                ) {
                    return self.unchecked_predicate(
                        form.span,
                        format!("Input type of predicate {s} is unchecked"),
                    );
                } else {
                    self.error("PNX9001", form.span, format!("Unsupported type {s}"));
                }
                Type::Unknown
            }),
            Kind::AnonymousFunction(function) => self.anonymous_predicate(
                form.span,
                Arity::new(function.required, function.variadic).accepts(1),
            ),
            Kind::Keyword(key) => self.spec(&self.names.key(key), form.span),
            Kind::Map(forms) if self.literal_shapes => {
                let mut fields = BTreeMap::new();
                self.map_fields(forms, &mut fields, true)
                    .map_or(Type::Unknown, |()| {
                        Type::Map(MapType {
                            fields,
                            extra: ExtraFields::Closed,
                        })
                    })
            }
            Kind::Set(xs) => {
                let mut types = Vec::new();
                for x in xs {
                    let ty = literal_union_member(self.names, x, self.source, self.literal_shapes)
                        .unwrap_or_else(|| {
                            self.error("PNX9001", x.span, "Unsupported literal union member");
                            Type::Unknown
                        });
                    if self.literal_shapes || spec_set_accepts_member(&ty) {
                        types.push(ty);
                    }
                }
                Type::union(types)
            }
            Kind::List(xs) => {
                let op = xs
                    .first()
                    .and_then(Form::symbol)
                    .map(|s| self.names.resolve(s));
                if self.literal_shapes && xs.first().and_then(Form::symbol) == Some("t/map") {
                    return self
                        .map_shape(form, &xs[1..])
                        .map_or(Type::Unknown, Type::Map);
                }
                match op.as_deref() {
                    Some("clojure.core/fn") if !self.literal_shapes => {
                        let (_, clauses) = split_method_name(&xs[1..]);
                        match lexical_function_clauses(clauses, form.span) {
                            Ok(clauses) => self.anonymous_predicate(
                                form.span,
                                clauses.keys().any(|arity| arity.accepts(1)),
                            ),
                            Err(diagnostic) => {
                                self.diagnostics.push(*diagnostic);
                                Type::Unknown
                            }
                        }
                    }
                    Some("clojure.spec.alpha/fspec") => self
                        .function_spec(&xs[1..], form.span, "s/fspec")
                        .map_or(Type::Unknown, |signature| {
                            Type::Function([signature].into())
                        }),
                    Some("clojure.spec.alpha/nilable") if xs.len() == 2 => {
                        self.parse(&xs[1]).nilable()
                    }
                    Some("clojure.spec.alpha/with-gen") if xs.len() == 3 => self.parse(&xs[1]),
                    Some("clojure.spec.alpha/and") => self.conjunction(form, &xs[1..]),
                    Some("clojure.spec.alpha/int-in") => self.int_in(xs, form.span),
                    Some("clojure.spec.alpha/conformer") if matches!(xs.len(), 2 | 3) => {
                        match source_conversion(self.names, form, self.source) {
                            Some(conversion) if conversion.is_field_conformer() => {
                                conversion.success_input()
                            }
                            _ => self.unchecked_conformer(form),
                        }
                    }
                    Some("clojure.spec.alpha/or") if xs.len() >= 3 && xs.len() % 2 == 1 => {
                        let mut types = Vec::new();
                        for pair in xs[1..].as_chunks::<2>().0 {
                            if pair[0].keyword().is_none() {
                                self.error("PNX9001", pair[0].span, "s/or requires keyword tags");
                            }
                            types.push(self.parse(&pair[1]));
                        }
                        Type::union(types)
                    }
                    Some("clojure.spec.alpha/tuple")
                        if (2..=MAX_TUPLE_ITEMS + 1).contains(&xs.len()) =>
                    {
                        Type::Tuple(xs[1..].iter().map(|item| self.parse(item)).collect())
                    }
                    Some("clojure.spec.alpha/map-of")
                        if xs.len() >= 3 && generation_options(&xs[3..]) =>
                    {
                        let key = self.parse(&xs[1]);
                        let value = self.parse(&xs[2]);
                        Type::Map(MapType::dictionary(key, value))
                    }
                    Some("clojure.spec.alpha/keys") if xs.len() % 2 == 1 => {
                        use std::collections::btree_map::Entry;

                        let mut fields: BTreeMap<String, (String, Field)> = BTreeMap::new();
                        let mut directives = BTreeSet::new();
                        let mut supported = true;
                        for pair in xs[1..].as_chunks::<2>().0 {
                            let directive = pair[0].keyword().unwrap_or("");
                            if !matches!(directive, ":req" | ":opt" | ":req-un" | ":opt-un") {
                                self.error("PNX9001", pair[0].span, "Unsupported s/keys directive");
                                supported = false;
                                continue;
                            }
                            if !directives.insert(directive) {
                                self.error("PNX9001", pair[0].span, "Repeated s/keys directive");
                                supported = false;
                            }
                            let Some(keys) = pair[1].vector() else {
                                self.error("PNX9001", pair[1].span, "s/keys requires key vectors");
                                supported = false;
                                continue;
                            };
                            for key in keys {
                                let Some(k) = key.keyword() else {
                                    self.error("PNX9001", key.span, "Expected a spec keyword");
                                    supported = false;
                                    continue;
                                };
                                let qualified = self.names.key(k);
                                let Some(field_key) = spec_field_key(&qualified, directive) else {
                                    self.error(
                                        "PNX9001",
                                        key.span,
                                        "s/keys needs qualified spec keys",
                                    );
                                    supported = false;
                                    continue;
                                };
                                let required = directive.starts_with(":req");
                                // Look up each source occurrence so navigation can
                                // resolve a repeated reference at its own span.
                                let value = self.lookup_spec(&qualified, key.span);
                                match fields.entry(field_key) {
                                    Entry::Occupied(mut entry) => {
                                        let (spec, field) = entry.get_mut();
                                        if *spec == qualified {
                                            field.required |= required;
                                        } else {
                                            self.error(
                                                "PNX9001",
                                                key.span,
                                                format!("Repeated field {}", entry.key()),
                                            );
                                            supported = false;
                                        }
                                    }
                                    Entry::Vacant(entry) => {
                                        let field = value.map_or_else(
                                            || {
                                                self.diagnostics.push(Diagnostic::analysis_gap(
                                                    "PNX9001",
                                                    key.span,
                                                    format!("No value spec for {qualified}; s/keys checks presence only"),
                                                ));
                                                Field::presence_only(required)
                                            },
                                            |ty| Field::new(ty, required),
                                        );
                                        entry.insert((qualified, field));
                                    }
                                }
                            }
                        }
                        if supported {
                            Type::Map(MapType {
                                fields: fields
                                    .into_iter()
                                    .map(|(name, (_, field))| (Type::Key(name), field))
                                    .collect(),
                                extra: ExtraFields::Open,
                            })
                        } else {
                            // Repeated options or colliding unqualified keys
                            // can alter both presence and the winning predicate.
                            Type::Unknown
                        }
                    }
                    Some("clojure.spec.alpha/coll-of" | "clojure.spec.alpha/every")
                        if xs.len() >= 2 =>
                    {
                        self.collection(
                            form,
                            &xs[1],
                            &xs[2..],
                            op.as_deref() == Some("clojure.spec.alpha/every"),
                        )
                    }
                    _ => {
                        self.error("PNX9001", form.span, "Unsupported type form");
                        Type::Unknown
                    }
                }
            }
            _ => {
                self.error("PNX9001", form.span, "Expected a type declaration");
                Type::Unknown
            }
        }
    }

    fn unchecked_predicate(&mut self, span: Span, message: impl Into<String>) -> Type {
        self.partial_input = true;
        self.diagnostics
            .push(Diagnostic::analysis_gap("PNX9001", span, message));
        Type::Unknown
    }

    fn int_in(&mut self, args: &[Form], span: Span) -> Type {
        let [head, start, end] = args else {
            self.error(
                "PNX2554",
                span,
                "s/int-in needs a start and an exclusive end",
            );
            return Type::Unknown;
        };
        int_in_domain(self.names, head, start, end, self.source)
            .unwrap_or_else(|(span, message)| self.unchecked_predicate(span, message))
    }

    fn anonymous_predicate(&mut self, span: Span, unary: bool) -> Type {
        if unary {
            self.unchecked_predicate(
                span,
                "Input type of this anonymous spec predicate is unchecked",
            )
        } else {
            self.error("PNX2554", span, "A spec predicate must accept one argument");
            Type::Unknown
        }
    }

    fn collection(&mut self, form: &Form, element: &Form, options: &[Form], sampled: bool) -> Type {
        let (pairs, extra) = options.as_chunks::<2>();
        if !extra.is_empty()
            || pairs.iter().any(|[key, _]| {
                !matches!(
                    key.keyword(),
                    Some(":kind" | ":gen-max" | ":count" | ":min-count" | ":max-count")
                ) && !(sampled && matches!(key.keyword(), Some(":distinct" | ":gen" | ":into")))
            })
        {
            self.error("PNX9001", form.span, "Unsupported type form");
            return Type::Unknown;
        }
        let kind = pairs
            .iter()
            .rfind(|[key, _]| key.keyword() == Some(":kind"))
            .map(|[_, kind]| kind);
        let counted = kind.and_then(Form::symbol).is_some_and(|symbol| {
            !self.names.spec_core_shadows.contains(symbol)
                && matches!(
                    self.names.resolve_parts(symbol),
                    ("clojure.core", "vector?" | "set?" | "map?")
                )
        });
        let Some(bounds) = self.collection_bounds(pairs, form.span, counted) else {
            return Type::Unknown;
        };
        let element_type = |reader: &mut Self| {
            if sampled {
                Type::Any
            } else {
                reader.parse(element)
            }
        };
        if sampled {
            if let Some(key) = element.keyword() {
                self.spec(&self.names.key(key), element.span);
            }
            self.partial_input = true;
            self.diagnostics.push(Diagnostic::analysis_gap(
                "PNX9001",
                element.span,
                "s/every samples elements; only the collection kind and length are checked",
            ));
        }
        let constrain = |ty| {
            if bounds == LengthBounds::UNBOUNDED {
                ty
            } else {
                Type::BoundedCollection(Box::new(ty), bounds)
            }
        };
        let Some(kind) = kind else {
            let element = element_type(self);
            if collection_element(&element) {
                return constrain(Type::SpecCollection(Box::new(element)));
            }
            self.diagnostics.push(Diagnostic::analysis_gap(
                "PNX9001",
                form.span,
                "A collection spec without :kind requires any?, numbers, strings, or modeled map shapes",
            ));
            return Type::Unknown;
        };
        let ty = match kind
            .symbol()
            .filter(|symbol| !self.names.spec_core_shadows.contains(*symbol))
            .map(|symbol| self.names.resolve_parts(symbol))
        {
            Some(("clojure.core", "set?")) => Type::Set(Box::new(element_type(self))),
            Some(("clojure.core", "vector?")) => Type::Vector(Box::new(element_type(self))),
            Some(("clojure.core", "seq?")) => {
                Type::union([Type::empty_seq(), Type::Seq(Box::new(element_type(self)))])
            }
            Some(("clojure.core", "list?")) => {
                Type::union([Type::empty_list(), Type::List(Box::new(element_type(self)))])
            }
            Some(("clojure.core", "map?")) if sampled => core_predicate_type("map?").unwrap(),
            Some(("clojure.core", "map?")) if bounds == LengthBounds::UNBOUNDED => {
                match &self.parse(element) {
                    // Each map member is an entry, even if its key or value
                    // happens to be the spec-invalid keyword.
                    Type::SpecValue | Type::SpecTruthy => core_predicate_type("map?").unwrap(),
                    Type::Tuple(items) if let [key, value] = items.as_ref() => {
                        Type::Map(MapType::dictionary(key.clone(), value.clone()))
                    }
                    _ => {
                        self.diagnostics.push(Diagnostic::analysis_gap(
                            "PNX9001",
                            element.span,
                            "A map collection spec requires a modeled entry predicate",
                        ));
                        Type::Unknown
                    }
                }
            }
            _ => {
                self.error("PNX9001", kind.span, "Unsupported collection kind");
                Type::Unknown
            }
        };
        if ty == Type::Unknown {
            ty
        } else {
            constrain(ty)
        }
    }

    fn collection_bounds(
        &mut self,
        pairs: &[[Form; 2]],
        span: Span,
        counted: bool,
    ) -> Option<LengthBounds> {
        let mut minimum = None;
        let mut maximum = None;
        let mut exact = None;
        let mut exact_span = span;
        for [key, value] in pairs {
            let limit = match key.keyword() {
                Some(":min-count") => &mut minimum,
                Some(":max-count") => &mut maximum,
                Some(":count") => {
                    exact_span = value.span;
                    &mut exact
                }
                _ => continue,
            };
            let Some(count) = Type::integer_literal(value, self.source)
                .and_then(|value| value.exact_integer_value())
                .and_then(|count| usize::try_from(count).ok())
            else {
                self.error(
                    "PNX9001",
                    value.span,
                    "Collection bounds require nonnegative integer literals",
                );
                return None;
            };
            *limit = Some(count);
        }
        let mut min = minimum.unwrap_or(0);
        if let Some(count) = exact {
            if counted {
                if count >= min && maximum.is_none_or(|max| count <= max) {
                    return Some(LengthBounds::exact(count));
                }
                self.error(
                    "PNX9001",
                    exact_span,
                    "Collection count conflicts with its length bounds",
                );
                return None;
            }
            // Spec calls bounded-count with this value as the traversal limit.
            // An uncounted collection can satisfy it by reaching the limit.
            min = min.max(count);
        }
        if maximum.is_some_and(|max| max < min) {
            self.error(
                "PNX9001",
                span,
                "Collection maximum is smaller than its minimum",
            );
            return None;
        }
        if let Some(count) = exact
            && maximum != Some(count)
        {
            self.partial_input = true;
            self.diagnostics.push(Diagnostic::analysis_gap(
                "PNX9001", exact_span,
                "Spec :count is exact only for counted inputs; this check retains the guaranteed length bounds",
            ));
        }
        Some(LengthBounds { min, max: maximum })
    }
}

fn collection_element(element: &Type) -> bool {
    match element {
        Type::Any
        | Type::SpecValue
        | Type::String
        | Type::Str(_)
        | Type::Number
        | Type::Integral(_) => true,
        Type::Map(map) => !map.has_unknown_value_constraint(),
        Type::Union(parts) => parts.iter().all(collection_element),
        _ => false,
    }
}

pub(in crate::checker::model) fn literal_union_member(
    names: &Names,
    form: &Form,
    source: &str,
    literal_shapes: bool,
) -> Option<Type> {
    Some(match &form.without_metadata().kind {
        Kind::String(value) => Type::Str(value.clone()),
        Kind::Character(value) => Type::Char(*value),
        Kind::Keyword(value) => Type::Key(names.key(value)),
        Kind::Bool(value) => Type::Bool(*value),
        Kind::Nil => Type::Nil,
        // Set lookup accepts all integer classes with the same numeric value.
        Kind::Number => Type::exact_long(Type::written_long(form, source)?, IntegerClass::Any),
        Kind::Symbol(value) if literal_shapes => Type::Sym(value.clone()),
        _ => Type::Sym(quoted_symbol(form)?.to_owned()),
    })
}

fn spec_set_accepts_member(member: &Type) -> bool {
    !matches!(member, Type::Nil | Type::Bool(false))
        && !matches!(member, Type::Key(key) if key == SPEC_INVALID)
}

pub(super) fn spec_field_key(qualified: &str, directive: &str) -> Option<String> {
    let (_, local) = qualified.split_once('/')?;
    Some(if directive.ends_with("-un") {
        format!(":{local}")
    } else {
        qualified.to_owned()
    })
}

fn predicate_type(names: &Names, symbol: &str) -> Option<Type> {
    if symbol == "java.util.regex.Pattern" {
        return Some(Type::Pattern);
    }
    let (namespace, local) = names.resolve_parts(symbol);
    if namespace == "clojure.core" && !names.spec_core_shadows.contains(symbol) {
        core_predicate_type(local)
    } else {
        None
    }
}

pub(super) fn core_predicate_type(name: &str) -> Option<Type> {
    Some(match name {
        "string?" => Type::String,
        "uuid?" => Type::Uuid,
        "char?" => Type::Character,
        "number?" => Type::Number,
        "integer?" => Type::Integral(IntegerType::ANY),
        "int?" => Type::Integral(IntegerType::FIXED),
        "bytes?" => Type::JvmArray(JvmArrayClass::Byte),
        "boolean?" => Type::Boolean,
        "false?" => Type::Bool(false),
        "any?" => Type::SpecValue,
        "some?" => Type::union([Type::SpecTruthy, Type::Bool(false)]),
        "identity" => Type::SpecTruthy,
        "keyword?" => Type::Keyword,
        "symbol?" => Type::Symbol,
        "simple-symbol?" => Type::SimpleSymbol,
        "qualified-symbol?" => Type::QualifiedSymbol,
        "nil?" => Type::Nil,
        "map?" => Type::Map(MapType {
            fields: BTreeMap::new(),
            extra: ExtraFields::Open,
        }),
        _ => return None,
    })
}

fn generation_options(options: &[Form]) -> bool {
    let (pairs, extra) = options.as_chunks::<2>();
    extra.is_empty()
        && pairs
            .iter()
            .all(|[key, _]| key.keyword() == Some(":gen-max"))
}
