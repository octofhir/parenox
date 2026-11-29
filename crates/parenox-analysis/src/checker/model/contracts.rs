//! Annotated signatures and function declarations.
use std::collections::BTreeMap;

pub(super) fn has_inline_override(inline: Option<&Form>) -> bool {
    // The JVM compiler casts a non-nil :inline value to IFn, including false.
    inline.is_some_and(|form| !matches!(form.without_metadata().kind, Kind::Nil))
}

fn record_factory_fields(fields: &[Form]) -> Option<Vec<String>> {
    if fields.len() > crate::checker::function_forms::MAX_FIXED_PARAMETERS {
        return None;
    }
    let mut names = std::collections::BTreeSet::new();
    fields
        .iter()
        .map(|field| {
            let Kind::Symbol(name) = &field.kind else {
                return None;
            };
            (!name.contains(['/', '.'])
                && !matches!(
                    name.as_str(),
                    "&" | "__meta" | "__extmap" | "__hash" | "__hasheq"
                )
                && names.insert(name))
            .then(|| format!(":{name}"))
        })
        .collect()
}

pub(in crate::checker) fn function_parts(
    tail: &[Form],
) -> (&[Form], impl Iterator<Item = &[Form; 2]> + Clone) {
    let (arms, maps) = function_parts_with_attributes(tail);
    (arms, attributes(maps))
}

fn function_parts_with_attributes(tail: &[Form]) -> (&[Form], [Option<&Form>; 2]) {
    let tail = if tail.first().is_some_and(Form::is_string) {
        &tail[1..]
    } else {
        tail
    };
    let (leading, arms) = match tail.split_first() {
        Some((first, rest)) if first.map().is_some() => (Some(first), rest),
        _ => (None, tail),
    };
    let (trailing, arms) = match arms.split_last() {
        Some((last, rest))
            if arms.first().and_then(Form::vector).is_none() && last.map().is_some() =>
        {
            (Some(last), rest)
        }
        _ => (None, arms),
    };
    (arms, [trailing, leading])
}

fn attributes(maps: [Option<&Form>; 2]) -> impl Iterator<Item = &[Form; 2]> + Clone {
    maps.into_iter()
        .flatten()
        .filter_map(Form::map)
        .flat_map(|entries| entries.as_chunks::<2>().0)
}
use std::sync::Arc;

use super::{
    Contract, Declarations, Function, Globals, Model, Signature,
    type_forms::read_type_with_parameters,
};
use crate::checker::function_forms::{
    Clause, ClauseMode, function_clause, function_clauses, split_rest,
};
use crate::reader::{Form, Kind, Span};
use crate::types::{
    Arity, ExtraFields, MAX_CALLBACK_MAP_DEPTH, MAX_TYPE_PARAMETERS, Parameter, Parameters,
    RecordFactoryInput, Type,
};
use crate::{ContractKind, ContractOrigin};

fn callback_map_argument(ty: &Type, callback_slot: &impl Fn(&Type) -> bool, depth: usize) -> bool {
    let Type::Map(map) = ty.nilable_member().unwrap_or(ty) else {
        return false;
    };
    matches!(map.extra, ExtraFields::Closed)
        && map.fields.values().all(|field| {
            !field.ty.contains_parameter()
                || (depth == 0 && matches!(field.ty, Type::Parameter(_)))
                || callback_slot(&field.ty)
                || (depth < MAX_CALLBACK_MAP_DEPTH
                    && callback_map_argument(&field.ty, callback_slot, depth + 1))
        })
}

impl Model {
    pub(crate) fn has_source_arity_origin(&self, origin: &crate::ContractOrigin) -> bool {
        self.unchecked_functions
            .get(&origin.name)
            .and_then(|function| function.arities.as_deref())
            .is_some_and(|arities| arities.origin == *origin)
    }

    pub(crate) fn has_record_factory_origin(&self, origin: &crate::ContractOrigin) -> bool {
        self.literals
            .get(&origin.name)
            .is_some_and(|literal| literal.contract.as_deref() == Some(origin))
    }

    pub(in crate::checker) fn local_record_factory(
        &self,
        class: &str,
        offset: usize,
    ) -> Option<&super::vars::LiteralVar> {
        let defined = self.record_classes.get(class)?;
        if *defined >= offset
            || self.known_java_class(class)
            || self.names.refers.contains_key(class)
        {
            return None;
        }
        let symbol = format!("{}/{class}", self.namespace());
        if self.literals.contains_key(&symbol)
            || self.functions.contains_key(&symbol)
            || self.unchecked_functions.contains_key(&symbol)
        {
            return None;
        }
        self.literals
            .get(&format!("{}/->{class}", self.namespace()))
    }

    pub(crate) fn source_contract_span(&self, origin: &ContractOrigin) -> Option<Span> {
        let function = self.functions.get(&origin.name)?;
        if function.contract.as_ref()?.origin.as_ref() != origin {
            return None;
        }
        function.contract_span
    }

    fn contract_type(
        &mut self,
        form: &Form,
        source: &str,
        parameters: Option<&Parameters>,
        globals: &Globals,
    ) -> Type {
        read_type_with_parameters(
            &self.names,
            form,
            source,
            parameters,
            Some(&globals.spec_unchecked_inputs),
            &mut self.diagnostics,
            |key, _| track_spec(&mut self.external_specs, globals, key),
        )
    }

    pub(super) fn read_function<'a>(
        &mut self,
        (definition, declarations, forms): (
            super::declarations::FunctionSource,
            &Declarations,
            &'a [Form],
        ),
        source: &str,
        globals: &Globals,
        fdefs: &mut BTreeMap<String, &[Form]>,
        guards: &mut BTreeMap<String, &'a Form>,
        source_arities_known: bool,
    ) {
        let form = definition.form(forms);
        let Kind::List(xs) = &form.without_metadata().kind else {
            unreachable!()
        };
        let span = form.span;
        let Some(symbol) = xs.get(1).and_then(Form::symbol) else {
            self.error("PNX9001", span, "defn requires a function name");
            return;
        };
        let Some(name) = self.definition_name(symbol, xs[1].span, "defn") else {
            return;
        };
        let source_arities_known = source_arities_known && !self.root_writes.contains(symbol);
        let fdef = fdefs.remove(&name);
        if self.literals.contains_key(&name) {
            self.error("PNX2790", xs[1].span, format!("Duplicate var {name}"));
            return;
        }
        let (arms, attr_maps) = function_parts_with_attributes(&xs[2..]);
        let attrs = attributes(attr_maps);
        let attribute = |key| {
            attrs
                .clone()
                .find_map(|[name, value]| (name.keyword() == Some(key)).then_some(value))
        };
        let default_private = xs[0]
            .symbol()
            .is_some_and(|s| self.resolve(s) == "clojure.core/defn-");
        let private_form = attribute(":private").or_else(|| {
            if default_private {
                None
            } else {
                xs[1].metadata(":private")
            }
        });
        let private = if let Some(form) = private_form {
            match form.without_metadata().kind {
                Kind::Bool(value) => value,
                _ => {
                    self.error(
                        "PNX9001",
                        form.span,
                        ":private currently requires a literal boolean",
                    );
                    default_private
                }
            }
        } else {
            default_private
        };
        let metadata = |key| attribute(key).or_else(|| xs[1].metadata(key));
        let opaque_callable = || {
            has_inline_override(metadata(":inline"))
                || [":dynamic", ":macro"].iter().any(|key| {
                    metadata(key).is_some_and(|form| {
                        !matches!(form.without_metadata().kind, Kind::Nil | Kind::Bool(false))
                    })
                })
        };
        let signature = metadata(":t/sig");
        let guard = metadata(":t/guard").filter(|guard| {
            // An inline expansion or a dynamic var can bypass the verified body.
            if opaque_callable() {
                self.error(
                    "PNX9008",
                    guard.span,
                    ":t/guard cannot describe a dynamic, inline, or macro var",
                );
                false
            } else {
                true
            }
        });
        let inferred = signature.is_none() && fdef.is_none();
        let clauses = match function_clauses(arms, span) {
            Ok(clauses) => clauses,
            Err(diagnostic) => {
                self.diagnostics.push(*diagnostic);
                return;
            }
        };
        let data_body_eligible = inferred
            && source_arities_known
            && !opaque_callable()
            && metadata(":tag").is_none()
            && matches!(form.kind, Kind::List(_))
            && matches!(xs[0].kind, Kind::Symbol(_))
            && self.inert_function_metadata(&xs[1], attr_maps)
            && arms
                .first()
                .is_some_and(|arm| matches!(arm.kind, Kind::Vector(_) | Kind::List(_)))
            && clauses.values().all(|clause| {
                clause.conditions.pre.is_empty()
                    && clause.conditions.post.is_none()
                    && matches!(clause.parameter_vector.kind, Kind::Vector(_))
            });
        let inferred_signature = if data_body_eligible && !private && clauses.len() == 1 {
            clauses
                .iter()
                .find(|(arity, _)| matches!(arity, Arity::Fixed(_)))
                .and_then(|(_, clause)| {
                    self.infer_data_signature(declarations, &name, clause, source, globals)
                })
                .filter(|_| {
                    let has_extern = globals.extern_declaration(&name).is_some();
                    self.literal_function_externs
                        .insert(name.clone(), has_extern);
                    !has_extern
                })
        } else {
            None
        };
        let (inferred_signature, inferred_return) = inferred_signature
            .map_or((None, None), |(signature, result)| {
                (Some(signature), Some(result))
            });
        if inferred && inferred_signature.is_none() && (!private || clauses.len() > 1) {
            let message = if private {
                format!("Multi-arity private function {name} needs a :t/sig annotation")
            } else {
                format!("Public function {name} needs a :t/sig or s/fdef signature")
            };
            let arities = (source_arities_known && !opaque_callable())
                .then(|| clauses.keys().copied().collect());
            self.remember_unchecked_function(name, symbol, arities, private);
            self.error("PNX9002", span, message);
            return;
        }
        let arities: BTreeMap<_, _> = clauses
            .into_iter()
            .map(|(arity, clause)| (arity, clause.span))
            .collect();
        let declared = if let Some(signature) = signature {
            if signature.quote_operand().is_none() {
                self.error("PNX9001", signature.span, ":t/sig must be quoted data");
            }
            let Some(signatures) = self.parse_signatures(signature, source, &name, globals) else {
                return;
            };
            Some((signatures, signature.span, ContractKind::TSig))
        } else {
            inferred_signature.map(|signature| {
                (
                    vec![signature],
                    xs[1].without_metadata().span,
                    ContractKind::Inferred,
                )
            })
        };
        let spec_signature = if let Some(fdef) = fdef {
            let Some(spec_signatures) = self.parse_fdef(fdef, source, globals) else {
                let arities = (source_arities_known && !opaque_callable())
                    .then(|| arities.keys().copied().collect());
                self.remember_unchecked_function(name, symbol, arities, private);
                return;
            };
            if let Some((signatures, _, _)) = &declared
                && *signatures != spec_signatures
            {
                self.error(
                    "PNX2790",
                    fdef[1].span,
                    format!("s/fdef and :t/sig disagree for {name}"),
                );
            }
            Some((spec_signatures, fdef[1].span, ContractKind::SFdef))
        } else {
            None
        };
        let (contract, contract_span) =
            if let Some((signatures, signature_span, kind)) = declared.or(spec_signature) {
                if !arities
                    .keys()
                    .copied()
                    .eq(signatures.iter().map(Signature::arity))
                {
                    self.error(
                        "PNX2554",
                        signature_span,
                        "Signature arities must match the function's parameters",
                    );
                    return;
                }
                let mut contract = Contract::new(signatures, &name, kind, &self.path);
                contract.inferred_return = inferred_return;
                (Some(contract), Some(signature_span))
            } else {
                (None, None)
            };
        let function = Function {
            name: name.clone(),
            private,
            arities,
            contract,
            contract_span,
            data_body_eligible: private && data_body_eligible,
            ordinary_dotted: super::bare_dotted_name(symbol) && !opaque_callable(),
            span,
            source: definition,
        };
        if let Some(guard) = guard {
            guards.insert(name.clone(), guard);
        } else {
            guards.remove(&name);
        }
        self.names.refers.remove(symbol);
        if self.functions.insert(name.clone(), function).is_some() {
            self.error("PNX2790", span, format!("Duplicate function {name}"));
        }
    }

    pub(in crate::checker) fn source_clause(
        &self,
        function: &Function,
        arity: Arity,
    ) -> Clause<'_> {
        let form = function.source.form(&self.source_forms);
        let Kind::List(items) = &form.without_metadata().kind else {
            unreachable!("function declarations point to source lists");
        };
        let (arms, _) = function_parts_with_attributes(&items[2..]);
        let span = function.arities[&arity];
        let forms = if arms.first().and_then(Form::vector).is_some() {
            arms
        } else {
            let arm = arms
                .iter()
                .find(|arm| arm.span == span)
                .expect("checked arity belongs to this definition");
            let Kind::List(forms) = &arm.without_metadata().kind else {
                unreachable!("checked arity declarations are lists");
            };
            forms
        };
        function_clause(forms, span, ClauseMode::Checked).expect("validated function clause")
    }

    pub(super) fn read_unchecked_function(&mut self, name_form: &Form, op: &str, private: bool) {
        let symbol = name_form.symbol().unwrap();
        if let Some(name) = self.definition_name(symbol, name_form.span, op) {
            self.remember_unchecked_function(name, symbol, None, private);
        }
    }

    pub(super) fn read_factory(
        &mut self,
        factory: super::declarations::TypeFactory<'_>,
        stable: bool,
        globals: &Globals,
    ) {
        let symbol = &factory.name;
        let Some(name) = self.definition_name(symbol, factory.span, "factory") else {
            return;
        };
        let stable = stable && !self.root_writes.contains(symbol);
        if stable
            && !self.functions.contains_key(&name)
            && !self.literals.contains_key(&name)
            && !self.unchecked_functions.contains_key(&name)
            && let Some(fields) = factory.record_fields.and_then(record_factory_fields)
        {
            if !factory.by_key
                && let Some(class) = symbol.strip_prefix("->")
            {
                self.record_classes
                    .insert(class.into(), factory.span.start.offset);
            }
            let literal = super::vars::LiteralVar {
                ty: Type::RecordFactory {
                    fields: fields.into(),
                    input: if factory.by_key {
                        let written =
                            globals.track_core_call_writes("into", &mut self.data_core_writes);
                        RecordFactoryInput::Map {
                            stock_conversion: !written,
                        }
                    } else {
                        RecordFactoryInput::Positional
                    },
                },
                contract: Some(Arc::new(crate::ContractOrigin {
                    name: name.clone(),
                    kind: ContractKind::RecordFactory,
                    path: Some(self.path.clone()),
                })),
                ..super::vars::LiteralVar::unknown(false)
            };
            self.insert_literal(symbol, name, literal, factory.span);
            return;
        }
        self.remember_unchecked_function(
            name,
            symbol,
            stable.then(|| Box::<[Arity]>::from([factory.arity])),
            false,
        );
    }

    fn remember_unchecked_function(
        &mut self,
        name: String,
        symbol: &str,
        arities: Option<Box<[Arity]>>,
        private: bool,
    ) {
        self.names.refers.remove(symbol);
        self.unchecked_functions
            .entry(name)
            .and_modify(|function| {
                function.arities = None;
                function.private |= private;
            })
            .or_insert_with_key(|name| super::UncheckedFunction {
                arities: arities.map(|counts| {
                    Arc::new(super::SourceArities {
                        counts,
                        origin: crate::ContractOrigin {
                            name: name.clone(),
                            kind: ContractKind::SourceArity,
                            path: Some(self.path.clone()),
                        },
                    })
                }),
                private,
            });
    }

    pub(super) fn parse_signatures(
        &mut self,
        form: &Form,
        source: &str,
        owner: &str,
        globals: &Globals,
    ) -> Option<Vec<Signature>> {
        if let Kind::List(items) = &form.unquoted().kind
            && items.first().and_then(Form::symbol) == Some("t/all")
        {
            return self
                .parse_generic_signature(items, form.span, source, owner, globals)
                .map(|signature| vec![signature]);
        }
        let types = match &form.unquoted().without_metadata().kind {
            Kind::Vector(items) | Kind::List(items) => Some(items.as_slice()),
            _ => None,
        };
        let Some(arms) =
            types.filter(|arms| !arms.is_empty() && arms.iter().all(|arm| arm.vector().is_some()))
        else {
            return self
                .parse_signature(form, source, None, globals)
                .map(|signature| vec![signature]);
        };
        let mut signatures = BTreeMap::new();
        for arm in arms {
            let signature = self.parse_signature(arm, source, None, globals)?;
            let count = signature.arity();
            if signatures.insert(count, signature).is_some() {
                self.error(
                    "PNX2554",
                    arm.span,
                    format!("Duplicate signature arity {count}"),
                );
                return None;
            }
        }
        if !Arity::valid_set(signatures.keys().copied()) {
            self.error("PNX2554", form.span,
                "A variadic signature must be unique and require at least as many arguments as every fixed signature");
            return None;
        }
        Some(signatures.into_values().collect())
    }

    pub(super) fn parse_extern_signatures(
        &mut self,
        form: &Form,
        source: &str,
        owner: &str,
        globals: &Globals,
    ) -> Option<Vec<Signature>> {
        let Kind::List(items) = &form.unquoted().without_metadata().kind else {
            return self.parse_signatures(form, source, owner, globals);
        };
        if items.first().and_then(Form::symbol) != Some("t/nil-preserving") {
            return self.parse_signatures(form, source, owner, globals);
        }
        let [_, signature] = items.as_slice() else {
            self.error(
                "PNX9001",
                form.span,
                "Expected (t/nil-preserving [Arg :-> Result])",
            );
            return None;
        };
        let signature = self.parse_signature(signature, source, None, globals)?;
        let Some(signature) = signature.into_nil_preserving() else {
            self.error(
                "PNX9001",
                form.span,
                "t/nil-preserving needs one fixed argument and a result type, both excluding Nil",
            );
            return None;
        };
        Some(vec![signature])
    }

    fn parse_generic_signature(
        &mut self,
        forms: &[Form],
        span: Span,
        source: &str,
        owner: &str,
        globals: &Globals,
    ) -> Option<Signature> {
        let [_, binders, signature] = forms else {
            self.error(
                "PNX9001",
                span,
                "Expected (t/all [Parameter ...] [Arg ... :-> Result])",
            );
            return None;
        };
        let Some(binders) = binders
            .vector()
            .filter(|xs| (1..=MAX_TYPE_PARAMETERS).contains(&xs.len()))
        else {
            self.error(
                "PNX9001",
                binders.span,
                "t/all supports up to three type parameters, of which at most one can come from a callback result",
            );
            return None;
        };
        let mut parameters: Vec<Arc<Parameter>> = Vec::with_capacity(binders.len());
        for form in binders {
            let parameter = self.parse_type_parameter(form, source, owner, globals)?;
            if parameters
                .iter()
                .any(|previous| previous.name == parameter.name)
            {
                self.error(
                    "PNX9001",
                    form.span,
                    "Type parameters must have distinct names",
                );
                return None;
            }
            parameters.push(parameter);
        }
        let parameters = Arc::new(Parameters {
            binders: parameters.into_boxed_slice(),
            output: None,
        });
        let mut signature = self.parse_signature(signature, source, Some(parameters), globals)?;
        if signature.rest.is_some() {
            self.error("PNX9001", span, "t/all requires fixed arity");
            return None;
        }
        let parameters = signature.parameters.as_ref().unwrap();
        let leaf = |ty: &Type| matches!(ty, Type::Parameter(_)) || !ty.contains_parameter();
        let value_slot =
            |ty: &Type| leaf(ty) || parameters.iter().any(|p| ty.has_parameter_slot(p));
        let result_slot =
            |ty: &Type| value_slot(ty) || parameters.iter().any(|p| ty.has_nullable_parameter(p));
        let callback_slot = |ty: &Type| {
            ty.contextual_signature().is_some_and(|(_, callback)| {
                callback.rest.is_none()
                    && callback.parameters.is_none()
                    && callback.args.iter().all(value_slot)
                    && result_slot(&callback.ret)
            })
        };
        let structural_result = parameters
            .iter()
            .any(|parameter| signature.ret.has_structural_result_parameter(parameter));
        if (!result_slot(&signature.ret) && !structural_result)
            || !signature.args.iter().all(|ty| {
                value_slot(ty) || callback_slot(ty) || callback_map_argument(ty, &callback_slot, 0)
            })
        {
            self.error("PNX9001", span,
                "A type parameter can appear directly, as a vector element, a dictionary key or value, a required map field, in a supported callback position, a nullable result, or inside required map fields and fixed tuple positions of a result");
            return None;
        }
        let mut output = None;
        for (index, parameter) in parameters.iter().enumerate() {
            if signature.input_witness(parameter).is_some() {
                continue;
            }
            if output.is_some()
                || !signature.output_callback(parameter).is_some_and(|witness| {
                    (signature.ret.has_parameter_slot(parameter)
                        || signature.ret.has_nullable_parameter(parameter))
                        && witness
                            .signature
                            .args
                            .iter()
                            .all(|ty| !ty.mentions_parameter(parameter))
                        && signature
                            .args
                            .iter()
                            .enumerate()
                            .all(|(i, ty)| i == witness.index || !ty.mentions_parameter(parameter))
                })
            {
                self.error("PNX9001", binders[index].span, format!("Type parameter {} needs an ordinary argument or must be the only parameter inferred from a callback result used by the call's result type", parameter.name));
                return None;
            }
            output = Some(index);
        }
        Arc::make_mut(signature.parameters.as_mut().unwrap()).output = output;
        Some(signature)
    }

    fn parse_type_parameter(
        &mut self,
        binder: &Form,
        source: &str,
        owner: &str,
        globals: &Globals,
    ) -> Option<Arc<Parameter>> {
        let (name, upper) = match &binder.without_metadata().kind {
            Kind::List(items) if matches!(items.as_slice(), [_, op, _] if op.keyword() == Some(":<")) => {
                (&items[0], Some(&items[2]))
            }
            Kind::Symbol(_) => (binder, None),
            _ => {
                self.error(
                    "PNX9001",
                    binder.span,
                    "Expected a type parameter name or (name :< bound)",
                );
                return None;
            }
        };
        let Some(name) = name
            .symbol()
            .filter(|name| !name.contains('/') && *name != "&")
        else {
            self.error(
                "PNX9001",
                name.span,
                "A type parameter must be an unqualified symbol",
            );
            return None;
        };
        let upper = if let Some(form) = upper {
            let ty = if form.symbol().is_some() {
                let ty = self.contract_type(form, source, None, globals);
                match ty {
                    Type::Number
                    | Type::String
                    | Type::Boolean
                    | Type::Character
                    | Type::Keyword
                    | Type::Symbol => Some(ty),
                    Type::Unknown => return None, // contract_type already reported this bound.
                    _ => None,
                }
            } else {
                super::type_forms::literal_int_in_domain(&self.names, form, source)
            };
            let Some(ty) = ty else {
                self.error(
                    "PNX9001",
                    form.span,
                    "A type parameter bound must be a primitive predicate or a literal s/int-in range",
                );
                return None;
            };
            Some(ty)
        } else {
            None
        };
        Some(Arc::new(Parameter {
            owner: owner.into(),
            name: name.into(),
            upper,
        }))
    }

    fn parse_signature(
        &mut self,
        form: &Form,
        source: &str,
        parameters: Option<Arc<Parameters>>,
        globals: &Globals,
    ) -> Option<Signature> {
        let Some(types) = form.unquoted().vector() else {
            self.error("PNX9001", form.span, "Expected [Arg ... :-> Result]");
            return None;
        };
        if types.len() < 2
            || types[types.len() - 2].keyword() != Some(":->")
            || types[..types.len() - 2]
                .iter()
                .any(|t| t.keyword() == Some(":->"))
        {
            self.error("PNX9001", form.span, "Expected [Arg ... :-> Result]");
            return None;
        }
        let (args, rest) = match split_rest(&types[..types.len() - 2]) {
            Ok(parts) => parts,
            Err(span) => {
                self.error("PNX1001", span, "& requires exactly one rest element type");
                return None;
            }
        };
        if args.len() > 20 {
            self.error(
                "PNX2554",
                form.span,
                "Clojure/JVM supports at most 20 fixed parameters",
            );
            return None;
        }
        let args = args
            .iter()
            .map(|t| self.contract_type(t, source, parameters.as_deref(), globals))
            .collect();
        let ret = self.contract_type(
            types.last().unwrap(),
            source,
            parameters.as_deref(),
            globals,
        );
        let rest =
            rest.map(|form| self.contract_type(form, source, parameters.as_deref(), globals));
        Some(Signature {
            args,
            rest,
            ret,
            parameters,
            nil_preserving: false,
        })
    }
}

pub(super) fn track_spec(
    dependencies: &mut BTreeMap<String, (Option<Type>, bool)>,
    globals: &Globals,
    key: &str,
) -> Option<Type> {
    let ty = globals.specs.get(key);
    dependencies
        .entry(key.to_owned())
        .or_insert_with(|| (ty.cloned(), globals.spec_unchecked_inputs.contains(key)));
    ty.cloned()
}
