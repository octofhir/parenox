//! Bounded literal folds and effect proofs in def initializers.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use super::super::super::calls::{
    concatenate_literal_strings, fold_fixed_integers, identifier_name,
};
use super::super::{
    Declarations, Globals, Model, contracts::function_parts, declarations::symbols_match,
};
use super::{CapturedInitializer, InitializerAlias, def_initializer, initializers, sets};
use crate::checker::{
    Checker, Env, LiteralContainer, Value, exact_set_member, has_evaluated_metadata,
    maps::{literal_key_type, literal_map_in_source_order},
};
use crate::reader::{Form, IntegerLiteralClass, Kind, NumericLiteral, classify_number_with_class};
use crate::types::{ExtraFields, MAX_TUPLE_ITEMS, Type};

#[derive(Default)]
pub(in crate::checker::model) struct LiteralInitializerScope<'a> {
    source: &'a str,
    stable_limit: Option<usize>,
    scanned_forms: usize,
    blocked: bool,
    shadows: BTreeMap<&'a str, Option<usize>>,
    pub(in crate::checker::model) macro_inputs: BTreeMap<String, bool>,
    pub(in crate::checker::model) pattern_map_core_writes: Option<bool>,
    pub(in crate::checker::model) class_inputs: BTreeMap<String, bool>,
    pub(in crate::checker::model) set_namespace_in_project: Option<bool>,
    pub(in crate::checker::model) core_root_inputs: BTreeMap<&'static str, bool>,
    pub(in crate::checker::model) qualified_roots: BTreeMap<String, Option<InitializerAlias>>,
}

enum Foldable<'a> {
    Str(String),
    Collection(Form),
    Names(&'a [Form]),
    SetUnion(Vec<&'a Form>),
    FixedLong(i64),
    InertCall(Form),
}

const MAX_ARITHMETIC_DEPTH: usize = 16;

impl<'a> LiteralInitializerScope<'a> {
    pub(in crate::checker::model) fn new(source: &'a str) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    pub(in crate::checker::model) fn fold(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        index: usize,
        value: &'a Form,
        model: &Model,
    ) -> Option<CapturedInitializer> {
        let initializer = self.foldable(declarations, forms, globals, index, value, model)?;
        self.stable_initializer(declarations, forms, globals, index, value, model)
            .then_some(())?;
        let kind = match initializer {
            Foldable::Str(text) => Kind::String(text),
            Foldable::Collection(form) => return Some(CapturedInitializer::from_form(form)),
            Foldable::Names(items) => Kind::Vector(
                items
                    .iter()
                    .map(|item| name_item(declarations, item))
                    .collect::<Option<_>>()?,
            ),
            Foldable::SetUnion(items) => Kind::Quote(Box::new(Form {
                kind: Kind::Set(items.into_iter().cloned().collect()),
                span: value.span,
            })),
            Foldable::FixedLong(value) => return Some(CapturedInitializer::FixedLong(value)),
            Foldable::InertCall(form) => return Some(CapturedInitializer::InertCall(form.into())),
        };
        Some(CapturedInitializer::from_form(Form {
            kind,
            span: value.span,
        }))
    }

    // The URI character-class table uses stock let/str/re-pattern with
    // only strings and lexical locals. Prove the absence of new Vars,
    // without evaluating a regex or inferring the contents of the map.
    pub(in crate::checker::model) fn proves_inert_pattern_map(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        index: usize,
        value: &'a Form,
        model: &mut Model,
    ) -> bool {
        if !declarations.all_refers.is_empty()
            || value.span.end.offset - value.span.start.offset > initializers::MAX_SUBSTITUTED_BYTES
        {
            return false;
        }
        let proven = (|| {
            let Kind::List(items) = &value.kind else {
                return None;
            };
            let [operator, bindings, result] = items.as_slice() else {
                return None;
            };
            let (Kind::Vector(bindings), Kind::Map(entries)) = (&bindings.kind, &result.kind)
            else {
                return None;
            };
            let (bindings, []) = bindings.as_chunks::<2>() else {
                return None;
            };
            let (entries, []) = entries.as_chunks::<2>() else {
                return None;
            };
            if bindings.is_empty() || entries.is_empty() {
                return None;
            }
            self.initializer_operator(declarations, forms, globals, operator, "let")?;
            let mut locals = BTreeSet::new();
            for [pattern, init] in bindings {
                let Kind::Symbol(name) = &pattern.kind else {
                    return None;
                };
                if name == "&" || name.contains(['/', '.']) {
                    return None;
                }
                self.pattern_string(declarations, forms, globals, &locals, init)?;
                locals.insert(name.as_str());
            }
            for [key, value] in entries {
                if !matches!(&key.kind, Kind::Keyword(name) if !name.starts_with("::")) {
                    return None;
                }
                let Kind::List(call) = &value.kind else {
                    return None;
                };
                let [operator, text] = call.as_slice() else {
                    return None;
                };
                if locals.contains(operator.symbol()?) {
                    return None;
                }
                self.initializer_operator(declarations, forms, globals, operator, "re-pattern")?;
                self.pattern_string(declarations, forms, globals, &locals, text)?;
            }
            Some(())
        })()
        .is_some();
        if !proven {
            return false;
        }
        // Even a write to a helper used by a core operation (e.g. let uses
        // destructure) prevents this effect proof.
        let writes = globals.has_core_root_writes();
        self.pattern_map_core_writes = Some(writes);
        !writes
            && !model.check_project_core(globals)
            && self.stable_initializer(declarations, forms, globals, index, value, model)
    }

    fn pattern_string(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        locals: &BTreeSet<&str>,
        value: &'a Form,
    ) -> Option<()> {
        let leaf = |value: &Form| match &value.kind {
            Kind::String(_) | Kind::Utf16String(_) => true,
            Kind::Symbol(name) => locals.contains(name.as_str()),
            _ => false,
        };
        if leaf(value) {
            return Some(());
        }
        let Kind::List(items) = &value.kind else {
            return None;
        };
        let [operator, args @ ..] = items.as_slice() else {
            return None;
        };
        if locals.contains(operator.symbol()?) || !args.iter().all(leaf) {
            return None;
        }
        self.initializer_operator(declarations, forms, globals, operator, "str")
    }

    fn stable_initializer(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        index: usize,
        value: &'a Form,
        model: &Model,
    ) -> bool {
        let limit = *self
            .stable_limit
            .get_or_insert_with(|| declarations.initializer_scope_end(forms));
        if self.blocked || value.span.start.offset >= limit {
            return false;
        }
        if !self.stable_through(declarations, forms, globals, index + 1, model) {
            self.blocked = true;
            return false;
        }
        true
    }

    fn foldable(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        index: usize,
        value: &'a Form,
        model: &Model,
    ) -> Option<Foldable<'a>> {
        if let Kind::Symbol(symbol) = &value.kind {
            return self
                .platform_long(declarations, globals, symbol)
                .map(Foldable::FixedLong);
        }
        if matches!(value.kind, Kind::Map(_) | Kind::Vector(_)) {
            return initializers::capture_stable_collection(declarations, forms, model, value)
                .map(Foldable::Collection);
        }
        if let Some((head, operator, arguments)) = str_call(declarations, value) {
            if head.span.start.offset >= self.shadow_start(declarations, forms, operator, "str")?
                || value.span.end.offset - value.span.start.offset
                    > initializers::MAX_SUBSTITUTED_BYTES
            {
                return None;
            }
            let parts = arguments
                .iter()
                .map(|argument| {
                    str_argument(declarations, forms, model, argument).or_else(|| {
                        self.fixed_integer(
                            declarations,
                            forms,
                            argument,
                            MAX_ARITHMETIC_DEPTH,
                            Some(model),
                            globals,
                        )
                        .map(|number| Cow::Owned(number.to_string()))
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            let Type::Str(text) = concatenate_literal_strings(parts) else {
                return None;
            };
            return Some(Foldable::Str(text));
        }
        let Kind::List(items) = &value.kind else {
            return None;
        };
        if let [operator] = items.as_slice()
            && let Some((class, "lineSeparator")) =
                operator.symbol().and_then(|name| name.split_once('/'))
            && self.platform_class(declarations, globals, class, "java.lang.System")
        {
            // Read only the JVM return type, not the host's line separator.
            return Some(Foldable::InertCall(value.clone()));
        }
        if let [operator, argument] = items.as_slice()
            && let Some(name) = operator.symbol()
            && let Some(stock) = (match declarations.names.resolve_parts(name) {
                ("clojure.core", "atom") => Some("atom"),
                ("clojure.core", "constantly") => Some("constantly"),
                ("clojure.core", "set") => Some("set"),
                _ => None,
            })
            && (stock == "set" || initializers::inert(argument, false))
            && self
                .initializer_operator(declarations, forms, globals, operator, stock)
                .is_some()
            && (stock != "set" || self.fixed_set_input(argument, model, globals).is_some())
        {
            let head = Form {
                kind: Kind::Symbol(format!("clojure.core/{stock}")),
                span: operator.span,
            };
            return Some(Foldable::InertCall(Form {
                kind: Kind::List(vec![head, argument.clone()]),
                span: value.span,
            }));
        }
        if let [operator, target, argument] = items.as_slice()
            && self
                .initializer_operator(declarations, forms, globals, operator, "into")
                .is_some()
            && self
                .checked_initializer_value(target, model, globals)
                .is_some_and(|target| target.exact_set_members().is_some())
            && self.fixed_set_input(argument, model, globals).is_some()
        {
            return Some(Foldable::InertCall(Form {
                kind: Kind::List(vec![
                    Form {
                        kind: Kind::Symbol("clojure.core/into".into()),
                        span: operator.span,
                    },
                    target.clone(),
                    argument.clone(),
                ]),
                span: value.span,
            }));
        }
        if let Some(collection) = self.collect_map_keys(declarations, forms, globals, value, model)
        {
            return Some(Foldable::Collection(collection));
        }
        if let Some(collection) = self.collect_map_template(declarations, forms, globals, value) {
            return Some(Foldable::Collection(collection));
        }
        if value.span.end.offset - value.span.start.offset <= initializers::MAX_SUBSTITUTED_BYTES
            && let Some(value) = self.fixed_integer(
                declarations,
                forms,
                value,
                MAX_ARITHMETIC_DEPTH,
                None,
                globals,
            )
        {
            return Some(Foldable::FixedLong(value));
        }
        if let [head, arguments @ ..] = items.as_slice()
            && declarations.names.loads_library("clojure.set")
            && head.symbol().is_some_and(|name| {
                declarations.names.resolve_parts(name) == ("clojure.set", "union")
            })
        {
            let in_project = globals.project_namespaces.contains("clojure.set");
            self.set_namespace_in_project = Some(in_project);
            if in_project {
                return None;
            }
            return sets::union_members(
                declarations,
                forms,
                self.source,
                arguments,
                value.span.start.offset,
                model,
            )
            .map(Foldable::SetUnion);
        }
        let [thread, input, mapper, vector] = items.as_slice() else {
            return None;
        };
        let Kind::List(map_call) = &mapper.kind else {
            return None;
        };
        let [map, name] = map_call.as_slice() else {
            return None;
        };
        for (head, core) in [
            (thread, "->>"),
            (map, "map"),
            (name, "name"),
            (vector, "vec"),
        ] {
            let Kind::Symbol(operator) = &head.kind else {
                return None;
            };
            if declarations.names.resolve_parts(operator) != ("clojure.core", core)
                || head.span.start.offset
                    >= self.shadow_start(declarations, forms, operator, core)?
            {
                return None;
            }
        }
        let input = if let Kind::Symbol(symbol) = &input.kind {
            let (name, root) = initializers::adjacent_literal_def(declarations, forms, index)?;
            (symbol == name).then_some(root)?
        } else {
            input
        };
        let Kind::Vector(items) = &input.kind else {
            return None;
        };
        (input.span.end.offset - input.span.start.offset <= initializers::MAX_SUBSTITUTED_BYTES
            && items
                .iter()
                .all(|item| matches!(item.kind, Kind::String(_) | Kind::Keyword(_))))
        .then_some(Foldable::Names(items))
    }

    fn collect_map_keys(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        value: &'a Form,
        model: &Model,
    ) -> Option<Form> {
        let Kind::List(items) = &value.kind else {
            return None;
        };
        let [into, destination, keys] = items.as_slice() else {
            return None;
        };
        let ordered = match &destination.kind {
            Kind::Vector(items) if items.is_empty() => true,
            Kind::Set(items) if items.is_empty() => false,
            _ => return None,
        };
        let Kind::List(keys_items) = &keys.kind else {
            return None;
        };
        let [keys, operand] = keys_items.as_slice() else {
            return None;
        };
        for (operator, stock) in [(into, "into"), (keys, "keys")] {
            self.initializer_operator(declarations, forms, globals, operator, stock)?;
        }
        let (input, check_literal) = if let Kind::Symbol(local) = &operand.kind {
            if local.contains('/') || declarations.forward_vars.contains_key(local) {
                return None;
            }
            let ty = model.literal_root_type(&format!("{}/{local}", declarations.namespace()))?;
            if *ty != Type::Nil && !matches!(ty, Type::Map(map) if map.extra == ExtraFields::Closed)
            {
                return None;
            }
            (
                initializers::prior_initializer(
                    declarations,
                    forms,
                    local,
                    operand.span.start.offset,
                )?,
                false,
            )
        } else {
            (operand, true)
        };
        let keys = match &input.kind {
            Kind::Nil => Vec::new(),
            Kind::Map(entries)
                if entries.len() <= MAX_TUPLE_ITEMS * 2
                    && input.span.end.offset - input.span.start.offset
                        <= initializers::MAX_SUBSTITUTED_BYTES
                    && super::literal(input)
                    && !has_evaluated_metadata(input) =>
            {
                let pairs = entries.as_chunks::<2>().0;
                if ordered && !literal_map_in_source_order(pairs) {
                    return None;
                }
                if check_literal {
                    let mut checker = Checker::new(model, globals, self.source);
                    let result = checker.infer(input, &Env::new());
                    if !checker.diagnostics.is_empty()
                        || !matches!(result.known, Type::Map(map) if map.extra == ExtraFields::Closed)
                    {
                        return None;
                    }
                }
                pairs.iter().map(|[key, _]| key.clone()).collect()
            }
            _ => return None,
        };
        Some(Form {
            kind: if ordered {
                Kind::Vector(keys)
            } else {
                Kind::Set(keys)
            },
            span: value.span,
        })
    }

    fn collect_map_template(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        value: &'a Form,
    ) -> Option<Form> {
        let Kind::List(items) = &value.kind else {
            return None;
        };
        let [into, destination, transducer, source] = items.as_slice() else {
            return None;
        };
        let (Kind::Map(empty), Kind::List(mapper), Kind::Vector(input)) =
            (&destination.kind, &transducer.kind, &source.kind)
        else {
            return None;
        };
        if !empty.is_empty()
            || input.len() > 8
            || value.span.end.offset - value.span.start.offset > initializers::MAX_SUBSTITUTED_BYTES
            || has_evaluated_metadata(value)
        {
            return None;
        }
        let [map, callback] = mapper.as_slice() else {
            return None;
        };
        self.initializer_operator(declarations, forms, globals, into, "into")?;
        self.initializer_operator(declarations, forms, globals, map, "map")?;
        let (parameter, key, item) = match &callback.kind {
            Kind::AnonymousFunction(function) if function.required == 1 && !function.variadic => {
                let [vector, key, item] = function.body.as_slice() else {
                    return None;
                };
                self.initializer_operator(declarations, forms, globals, vector, "vector")?;
                (None, key, item)
            }
            Kind::List(items) => {
                let [function, parameters, body] = items.as_slice() else {
                    return None;
                };
                self.initializer_operator(declarations, forms, globals, function, "fn")?;
                let [parameter] = parameters.vector()? else {
                    return None;
                };
                let Kind::Symbol(parameter) = &parameter.kind else {
                    return None;
                };
                if parameter == "&" || parameter.contains(['/', '.']) {
                    return None;
                }
                let [key, item] = body.vector()? else {
                    return None;
                };
                (Some(parameter.as_str()), key, item)
            }
            _ => return None,
        };
        let argument = |form: &Form| {
            parameter.map_or_else(
                || matches!(form.kind, Kind::AnonymousArgument(_)),
                |parameter| matches!(&form.kind, Kind::Symbol(name) if name == parameter),
            )
        };
        if ![key, item]
            .iter()
            .all(|form| argument(form) || super::literal(form))
        {
            return None;
        }
        let literal_key = |form: &Form| literal_key_type(form, |name| declarations.names.key(name));
        let mut positions = BTreeMap::new();
        let mut output: Vec<[Form; 2]> = Vec::new();
        for input in input {
            literal_key(input)?;
            let key = if argument(key) { input } else { key };
            let item = if argument(item) { input } else { item };
            let position = *positions.entry(literal_key(key)?).or_insert(output.len());
            if let Some(entry) = output.get_mut(position) {
                entry[1] = item.clone();
            } else {
                output.push([key.clone(), item.clone()]);
            }
        }
        Some(Form {
            kind: Kind::Map(output.into_iter().flatten().collect()),
            span: value.span,
        })
    }

    fn initializer_operator(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        operator: &'a Form,
        stock: &'static str,
    ) -> Option<()> {
        let name = operator.symbol()?;
        if declarations.names.resolve_parts(name) != ("clojure.core", stock)
            || operator.span.start.offset >= self.shadow_start(declarations, forms, name, stock)?
        {
            return None;
        }
        (!globals.track_core_call_writes(stock, &mut self.core_root_inputs)).then_some(())
    }

    fn fixed_set_input(&mut self, argument: &Form, model: &Model, globals: &Globals) -> Option<()> {
        let value = self.checked_initializer_value(argument, model, globals)?;
        let (Type::Tuple(items), Some(LiteralContainer::Vector(_))) =
            (&value.known, value.literal_container)
        else {
            return None;
        };
        items
            .iter()
            .all(|item| exact_set_member(item).is_some())
            .then_some(())
    }

    fn checked_initializer_value(
        &mut self,
        argument: &Form,
        model: &Model,
        globals: &Globals,
    ) -> Option<Value> {
        let earlier_root = matches!(&argument.kind, Kind::Symbol(symbol)
            if !symbol.contains(['/', '.'])
                && model.literal_root_type(&format!("{}/{symbol}", model.namespace())).is_some());
        if !earlier_root && !initializers::inert(argument, false) {
            let name = model.loaded_initializer_var(argument)?;
            self.qualified_roots
                .entry(name.clone())
                .or_insert_with(|| globals.initializer_alias(&name))
                .as_ref()?;
        }
        let mut checker = Checker::new(model, globals, self.source);
        let value = checker.infer(argument, &Env::new());
        checker.diagnostics.is_empty().then_some(value)
    }

    fn fixed_integer(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        value: &'a Form,
        depth: usize,
        string_counts: Option<&Model>,
        globals: &Globals,
    ) -> Option<i64> {
        match &value.kind {
            Kind::Number => {
                let token = &self.source[value.span.start.offset..value.span.end.offset];
                match classify_number_with_class(token) {
                    (NumericLiteral::Integer(value), Some(IntegerLiteralClass::Long)) => {
                        Some(value)
                    }
                    _ => None,
                }
            }
            Kind::List(items) if depth > 0 => {
                let (head, args) = items.split_first()?;
                let Kind::Symbol(operator) = &head.kind else {
                    return None;
                };
                let ("clojure.core", core @ ("+" | "-" | "*" | "inc" | "dec" | "count")) =
                    declarations.names.resolve_parts(operator)
                else {
                    return None;
                };
                if head.span.start.offset
                    >= self.shadow_start(declarations, forms, operator, core)?
                {
                    return None;
                }
                if core == "count" {
                    let [text] = args else { return None };
                    return string_length(declarations, forms, string_counts?, text).map(i64::from);
                }
                if args.len() <= 1 && matches!(core, "+" | "*") {
                    let root = if core == "+" { "+" } else { "*" };
                    if globals.track_core_call_writes(root, &mut self.core_root_inputs) {
                        return None;
                    }
                }
                fold_fixed_integers(
                    &format!("clojure.core/{core}"),
                    args.iter().map(|arg| {
                        self.fixed_integer(
                            declarations,
                            forms,
                            arg,
                            depth - 1,
                            string_counts,
                            globals,
                        )
                    }),
                )
            }
            _ => None,
        }
    }

    fn platform_long(
        &mut self,
        declarations: &Declarations,
        globals: &Globals,
        symbol: &str,
    ) -> Option<i64> {
        let (class, field) = symbol.split_once('/')?;
        let value = match field {
            "MAX_VALUE" => i64::MAX,
            "MIN_VALUE" => i64::MIN,
            _ => return None,
        };
        self.platform_class(declarations, globals, class, "java.lang.Long")
            .then_some(value)
    }

    fn platform_class(
        &mut self,
        declarations: &Declarations,
        globals: &Globals,
        qualifier: &str,
        class: &str,
    ) -> bool {
        if declarations.names.aliases.contains_key(qualifier)
            || declarations.names.directly_loads(qualifier)
            || declarations.names.loads_library(qualifier)
            || declarations.java_class_candidate(qualifier) != Some(class)
        {
            return false;
        }
        let competing = globals.has_competing_class_namespace(qualifier);
        self.class_inputs.insert(qualifier.into(), competing);
        !competing
    }

    fn shadow_start(
        &mut self,
        declarations: &Declarations,
        forms: &[Form],
        operator: &'a str,
        name: &str,
    ) -> Option<usize> {
        *self
            .shadows
            .entry(operator)
            .or_insert_with(|| declarations.core_operator_shadow_start(forms, operator, name))
    }

    fn stable_through(
        &mut self,
        declarations: &'a Declarations,
        forms: &'a [Form],
        globals: &Globals,
        end: usize,
        model: &Model,
    ) -> bool {
        // Scan through the requested initializer after earlier roots have
        // been captured, so a proven alias is available at its load position.
        let unchecked = declarations.first_unchecked_dispatch();
        for (index, form) in forms.iter().enumerate().take(end).skip(self.scanned_forms) {
            if unchecked.is_some_and(|offset| offset < form.span.end.offset) {
                return false;
            }
            if declarations
                .discarded_comments
                .binary_search(&index)
                .is_ok()
            {
                continue;
            }
            if self.may_change_namespace(declarations, globals, form) {
                return false;
            }
            let Kind::List(items) = &form.without_metadata().kind else {
                continue;
            };
            let [head, name, tail @ ..] = items.as_slice() else {
                continue;
            };
            let Some(operator) = head.symbol() else {
                continue;
            };
            if let ("clojure.core", core @ ("defn" | "defn-" | "declare")) =
                declarations.names.resolve_parts(operator)
            {
                let stock_declaration = self
                    .shadow_start(declarations, forms, operator, core)
                    .is_some_and(|end| head.span.start.offset < end);
                if !stock_declaration
                    || !inert_definition_name(name)
                    || (core != "declare"
                        && !function_parts(tail)
                            .1
                            .all(|[key, value]| inert_attribute(key, value)))
                    || (core == "declare" && !tail.iter().all(inert_definition_name))
                {
                    return false;
                }
                continue;
            }
            if operator != "def" {
                continue;
            }
            if !inert_definition_name(name) {
                return false;
            }
            let Some(initializer) = def_initializer(tail) else {
                continue;
            };
            let captured_read = matches!(initializer.kind, Kind::Symbol(_))
                && model.captured_initializers.contains_key(&index);
            // The current initializer has already been folded. Check earlier
            // definitions as they enter the stable prefix.
            if index + 1 != end
                && !initializers::inert(initializer, false)
                && !captured_read
                && self
                    .foldable(declarations, forms, globals, index, initializer, model)
                    .is_none()
                && !platform_constructor(declarations, forms, initializer)
            {
                return false;
            }
        }
        self.scanned_forms = end;
        true
    }

    fn may_change_namespace(
        &mut self,
        declarations: &Declarations,
        globals: &Globals,
        form: &Form,
    ) -> bool {
        !symbols_match(form, &mut |symbol| {
            let (namespace, name) = declarations.names.resolve_parts(symbol);
            match namespace {
                "clojure.core" => !namespace_mutator(name),
                local if local == declarations.namespace() => true,
                _ => {
                    let qualified = format!("{namespace}/{name}");
                    !*self
                        .macro_inputs
                        .entry(qualified.clone())
                        .or_insert_with(|| globals.may_expand_initializer_macro(&qualified))
                }
            }
        })
    }
}

fn inert_definition_name(mut name: &Form) -> bool {
    while let Kind::Metadata(metadata, target) = &name.kind {
        let Kind::Map(entries) = &metadata.kind else {
            return false;
        };
        if !entries
            .as_chunks::<2>()
            .0
            .iter()
            .all(|[key, value]| inert_attribute(key, value))
        {
            return false;
        }
        name = target;
    }
    matches!(name.kind, Kind::Symbol(_))
}

fn inert_attribute(key: &Form, value: &Form) -> bool {
    initializers::inert(key, false)
        && (initializers::inert(value, false)
            || (key.keyword() == Some(":tag") && matches!(value.kind, Kind::Symbol(_))))
}

fn str_call<'a>(
    declarations: &Declarations,
    value: &'a Form,
) -> Option<(&'a Form, &'a str, &'a [Form])> {
    let Kind::List(items) = &value.kind else {
        return None;
    };
    let [head, arguments @ ..] = items.as_slice() else {
        return None;
    };
    let Kind::Symbol(operator) = &head.kind else {
        return None;
    };
    if declarations.names.resolve_parts(operator) != ("clojure.core", "str") {
        return None;
    }
    Some((head, operator, arguments))
}

fn str_argument<'a>(
    declarations: &Declarations,
    forms: &[Form],
    model: &'a Model,
    argument: &'a Form,
) -> Option<Cow<'a, str>> {
    match &argument.kind {
        Kind::Nil => Some(Cow::Borrowed("")),
        Kind::String(text) => Some(Cow::Borrowed(text.as_str())),
        Kind::Keyword(keyword) if !keyword.starts_with("::") => Some(Cow::Borrowed(keyword)),
        Kind::Keyword(keyword) => declarations.names.validation_key(keyword).map(Cow::Owned),
        Kind::Symbol(_) => match earlier_root_type(declarations, forms, model, argument)? {
            Type::Nil => Some(Cow::Borrowed("")),
            Type::Str(text) | Type::Key(text) => Some(Cow::Borrowed(text)),
            _ => None,
        },
        _ => None,
    }
}

fn string_length(
    declarations: &Declarations,
    forms: &[Form],
    model: &Model,
    form: &Form,
) -> Option<i32> {
    let text = match &form.kind {
        Kind::Nil => return Some(0),
        Kind::String(text) => text,
        Kind::Symbol(_) => match earlier_root_type(declarations, forms, model, form)? {
            Type::Nil => return Some(0),
            Type::Str(text) => text,
            _ => return None,
        },
        _ => return None,
    };
    i32::try_from(text.encode_utf16().count()).ok()
}

fn earlier_root_type<'a>(
    declarations: &Declarations,
    forms: &[Form],
    model: &'a Model,
    argument: &Form,
) -> Option<&'a Type> {
    let Kind::Symbol(name) = &argument.kind else {
        return None;
    };
    if name.contains('/') || declarations.forward_vars.contains_key(name) {
        return None;
    }
    initializers::prior_initializer(declarations, forms, name, argument.span.start.offset)?;
    model.literal_root_type(&format!("{}/{name}", declarations.namespace()))
}

fn name_item(declarations: &Declarations, item: &Form) -> Option<Form> {
    let text = match &item.kind {
        Kind::String(text) => text.clone(),
        Kind::Keyword(keyword) if keyword.starts_with("::") => {
            identifier_name(&declarations.names.validation_key(keyword)?).to_owned()
        }
        Kind::Keyword(keyword) => identifier_name(keyword).to_owned(),
        _ => return None,
    };
    Some(Form {
        kind: Kind::String(text),
        span: item.span,
    })
}

fn namespace_mutator(name: &str) -> bool {
    matches!(
        name,
        "alias"
            | "ns-unalias"
            | "refer"
            | "ns-unmap"
            | "alter-var-root"
            | "alter-meta!"
            | "reset-meta!"
            | "intern"
            | "eval"
            | "load"
            | "load-file"
            | "load-string"
            | "in-ns"
            | "require"
            | "use"
    )
}

fn platform_constructor(declarations: &Declarations, forms: &[Form], form: &Form) -> bool {
    let Kind::List(items) = &form.kind else {
        return false;
    };
    // A direct JDK constructor can run in the prefix with literal arguments
    // and static field reads. An arbitrary initializer can rebind a Var.
    let [head, arguments @ ..] = items.as_slice() else {
        return false;
    };
    let Some(operator) = head.symbol() else {
        return false;
    };
    let platform_class = |name: &str| {
        !declarations.names.aliases.contains_key(name)
            && declarations
                .java_class_candidate(name)
                .is_some_and(|class| class.starts_with("java."))
    };
    operator.strip_suffix('.').is_some_and(platform_class)
        && !declarations.names.refers.contains_key(operator)
        && declarations.source_var_before(forms, operator, head.span.start.offset).is_none()
        && arguments.iter().all(|argument| {
            initializers::inert(argument, false)
                || matches!(&argument.kind, Kind::Symbol(name) if name.split_once('/').is_some_and(|(class, _)| platform_class(class)))
        })
}
