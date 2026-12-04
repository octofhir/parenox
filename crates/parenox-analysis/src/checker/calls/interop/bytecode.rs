//! Conservative call checks from the public JVM method table.
use std::sync::Arc;

use parenox_classpath::{JavaFields, JavaMember, JavaOverloads, JavaSurface};

use super::overload::Selection;
use super::{Checker, Env, Form, JvmResult, Span, Type, Value};
use crate::reader::Kind;
use crate::types::{Compatibility, IntegerType, JvmArrayClass, Signature};
use crate::{ContractOrigin, Diagnostic, Suggestion};

#[derive(Clone, Copy)]
pub(super) enum MemberSyntax {
    Method,
    Dot,
    Field,
    QualifiedStatic,
}

#[derive(Clone, Copy)]
pub(super) struct MemberSite<'a> {
    pub name: &'a str,
    pub token: Span,
    pub prefix: &'a str,
    pub syntax: MemberSyntax,
    pub compiler_class: bool,
    pub parameter_tags: Option<&'a Form>,
}

pub(super) struct MemberArguments<'a> {
    pub typed: &'a [(Value, Span)],
    pub forms: &'a [Form],
    pub env: &'a Env,
}

const VARARGS_HELP: &str =
    "Pass the varargs in one explicit JVM array; Clojure does not pack them.";

impl Checker<'_> {
    pub(in crate::checker) fn jvm_member_value(
        &mut self,
        name: &str,
        span: Span,
        tags: Option<&Form>,
    ) -> Value {
        let tags = tags.filter(|form| !matches!(form.without_metadata().kind, Kind::Nil));
        let (qualifier, name) = name.split_once('/').unwrap();
        let Some(class) = self.model.java_hint_class(qualifier) else {
            return self.unchecked_form(span, "JVM class metadata is unavailable");
        };
        let Some(java) = &self.globals.java else {
            return self.unchecked_form(span, "JVM class metadata is unavailable");
        };
        let constructor = name == "new";
        let receiver = name.strip_prefix('.');
        if !constructor
            && receiver.is_none()
            && (tags.is_none()
                || java
                    .surface(class, false)
                    .is_some_and(|surface| surface.complete && !surface.methods.contains_key(name)))
            && let Some(fields) = java.fields(class, false)
            && fields.descriptors.contains_key(name)
        {
            return self.read_bytecode_field(
                &fields,
                class,
                MemberSite {
                    name,
                    token: span,
                    prefix: "",
                    syntax: MemberSyntax::Field,
                    compiler_class: true,
                    parameter_tags: None,
                },
                None,
                true,
                span,
            );
        }
        let Some(tags) = tags else {
            return self
                .unchecked_form(span, "JVM member values without :param-tags are unchecked");
        };
        let constructors;
        let surface;
        let overloads = if constructor {
            constructors = java.constructors(class);
            let Some(constructors) = constructors.as_deref() else {
                return self.unchecked_form(span, "JVM constructor metadata is unavailable");
            };
            Some(constructors)
        } else {
            surface = java.surface(class, receiver.is_some());
            let Some(surface) = surface.as_deref().filter(|surface| surface.complete) else {
                return self
                    .unchecked_form(span, "JVM member hierarchy is unavailable or incomplete");
            };
            surface.methods.get(receiver.unwrap_or(name))
        };
        let origin = ContractOrigin::builtin(&format!("{class}/{name}"));
        let Some(overloads) = overloads else {
            let mut diagnostic = Diagnostic::new(
                "PNX2339",
                span,
                format!("No public JVM method {class}/{name}"),
            );
            diagnostic.contract = Some(origin);
            self.diagnostics.push(diagnostic);
            return Value::new(Type::Never);
        };
        let method = match self.select_tagged_overload(overloads, tags, &origin) {
            Ok(method) => method,
            Err(ty) => return Value::new(ty),
        };
        let (parameters, result) = method.method_types().unwrap();
        let mut args = Vec::with_capacity(parameters.len() + usize::from(receiver.is_some()));
        if receiver.is_some() {
            let ty = constructed_type(class);
            if matches!(ty, Type::JvmObject { .. }) {
                return self.unchecked_form(span, "JVM method value needs a modeled receiver type");
            }
            args.push(ty);
        }
        // Generated Clojure functions have at most 20 positional parameters.
        if args.len() + parameters.len() > 20 {
            self.error(
                "PNX2554",
                span,
                "A JVM method value cannot have more than 20 arguments",
            );
            return Value::new(Type::Never);
        }
        let static_class = (!constructor && receiver.is_none()).then_some(class);
        for descriptor in parameters {
            // A generic reference-array type cannot prove a particular JVM
            // component type. Do not turn that cast into a broader contract.
            if reference_array(descriptor) && descriptor != "[Ljava/lang/Object;" {
                return self.unchecked_form(
                    span,
                    "JVM method value needs a modeled array component type",
                );
            }
            let Some(ty) = method_parameter_domain(static_class, method, descriptor) else {
                return self.unchecked_form(span, "JVM method value needs modeled parameter types");
            };
            args.push(ty);
        }
        let ret = if constructor {
            constructed_type(class)
        } else {
            method_result_type(static_class, method, result)
        };
        Value {
            contract: Some(Arc::new(origin)),
            ..Value::new(Type::Function(
                [Signature {
                    args,
                    rest: None,
                    ret,
                    parameters: None,
                    nil_preserving: false,
                }]
                .into(),
            ))
        }
    }

    pub(super) fn check_bytecode_method(
        &mut self,
        site: MemberSite<'_>,
        class: &str,
        exact_class: bool,
        receiver: Option<(&Value, Span)>,
        arguments: MemberArguments<'_>,
        span: Span,
    ) -> Value {
        let args = arguments.typed;
        let instance = receiver.is_some();
        let kind = if instance { "instance" } else { "static" };
        // The narrow default pass over unannotated code only retains a small
        // set of existing builtin findings. Do not open archives for that pass.
        if self.partial_scope.is_some() {
            return self.unchecked_form(span, "JVM call is outside the supported member set");
        }
        let Some(java) = &self.globals.java else {
            return self.unchecked_form(span, "JVM class metadata is unavailable");
        };
        if matches!(site.syntax, MemberSyntax::Field) {
            let Some(fields) = java.fields(class, instance) else {
                return self.unchecked_form(span, "JVM class metadata is unavailable");
            };
            return self.read_bytecode_field(&fields, class, site, receiver, exact_class, span);
        }
        let Some(surface) = java.surface(class, instance) else {
            return self.unchecked_form(span, "JVM class metadata is unavailable");
        };
        if !surface.complete {
            return self.unchecked_form(span, "JVM member hierarchy is incomplete");
        }
        let methods = surface.methods.get(site.name);
        let dot_field = matches!(site.syntax, MemberSyntax::Dot)
            && methods.is_none_or(|methods| !methods.by_arity.contains_key(&0));
        let qualified_field = matches!(site.syntax, MemberSyntax::QualifiedStatic)
            && args.is_empty()
            && methods.is_none();
        if dot_field || qualified_field {
            let Some(fields) = java.fields(class, instance) else {
                return self.unchecked_form(span, "JVM field metadata is unavailable");
            };
            if (dot_field && !instance)
                || !fields.complete
                || fields.descriptors.contains_key(site.name)
            {
                return self.read_bytecode_field(&fields, class, site, receiver, exact_class, span);
            }
        }
        let dot = if instance { "." } else { "" };
        let origin = ContractOrigin::builtin(&format!("{class}/{dot}{}", site.name));
        let Some(methods) = methods else {
            let message = format!("{class} has no public {kind} method {}", site.name);
            let mut diagnostic = if exact_class || site.parameter_tags.is_some() {
                Diagnostic::new("PNX2339", site.token, message)
            } else {
                Diagnostic::analysis_gap(
                    "PNX9001",
                    site.token,
                    format!("{message}; the call can reflect on a different runtime receiver"),
                )
            };
            if let Some(name) = similar_member(&surface, site.name, args.len()) {
                diagnostic.help = Some(format!("Did you mean {name}?"));
                diagnostic.suggestions.push(Suggestion {
                    message: format!("use {name} if that is the intended method"),
                    span: site.token,
                    replacement: format!("{}{name}", site.prefix),
                    applicability: "requires-review",
                });
            }
            diagnostic.contract = Some(origin);
            self.diagnostics.push(diagnostic);
            self.may_throw();
            return Value::new(if exact_class || site.parameter_tags.is_some() {
                Type::Never
            } else {
                Type::Unknown
            });
        };
        let method = match self.select_bytecode_signature(
            site,
            methods,
            &origin,
            &arguments,
            span,
            exact_class,
        ) {
            Ok(method) => method,
            Err(ty) => return Value::new(ty),
        };
        let (params, result) = method.method_types().unwrap();

        if let Some((receiver, receiver_span)) = receiver
            && explicitly_nullable(&receiver.known)
        {
            // The lookup class may be a type hint, not the class that
            // declares the selected method. This check is only about nil.
            let mut diagnostic = Diagnostic::type_mismatch(
                receiver_span,
                &origin.name,
                "Non-nil JVM receiver".into(),
                receiver.ty.to_string(),
            );
            diagnostic.contract = Some(origin.clone());
            diagnostic.notes.clone_from(&receiver.notes);
            self.diagnostics.push(diagnostic);
            self.null_pointer();
            if receiver.known == Type::Nil {
                return Value::new(Type::Never);
            }
        }
        let static_class = (!instance && exact_class).then_some(class);
        if !self.check_bytecode_arguments(method, &params, &arguments, &origin, static_class) {
            return Value::new(Type::Never);
        }
        if surface.is_map
            && site.name == "get"
            && params == ["Ljava/lang/Object;"]
            && let Some((receiver, _)) = receiver
        {
            if class == "java.util.Map" && receiver.is_literal_map() {
                return self.lookup(receiver, &args[0].0.known, None, span);
            }
            return Value::with_notes(
                Type::Unknown.nilable(),
                vec![
                    "java.util.Map.get may return nil when a key is absent or maps to nil.".into(),
                ],
            );
        }
        Value {
            // Share the parser's descriptor and retain the result suffix.
            // Leave unusual names containing a method delimiter unchecked.
            jvm_result: (site.compiler_class
                && method.declared_in_public_class
                && result != "V"
                && method
                    .descriptor
                    .split_once(')')
                    .is_some_and(|(_, suffix)| suffix == result))
            .then(|| JvmResult::new(method.descriptor.clone(), span)),
            ..Value::new(if let Some((receiver, _)) = receiver {
                instance_result_type(
                    class,
                    method,
                    result,
                    site.compiler_class || exact_class,
                    &receiver.known,
                )
            } else {
                method_result_type(static_class, method, result)
            })
        }
    }

    fn read_bytecode_field(
        &mut self,
        fields: &JavaFields,
        class: &str,
        site: MemberSite<'_>,
        receiver: Option<(&Value, Span)>,
        exact_class: bool,
        expression: Span,
    ) -> Value {
        let MemberSite {
            name,
            token: span,
            compiler_class,
            ..
        } = site;
        if !fields.complete {
            return self.unchecked_form(span, "JVM field hierarchy is incomplete");
        }
        let (kind, member) = if receiver.is_some() {
            ("instance", ".-")
        } else {
            ("static", "")
        };
        let origin = ContractOrigin::builtin(&format!("{class}/{member}{name}"));
        let Some(descriptor) = fields.descriptors.get(name) else {
            if !exact_class {
                return self.unchecked_form(
                    span,
                    &format!(
                        "{class} has no public {kind} field {name}; the access can reflect on a different runtime receiver"
                    ),
                );
            }
            let mut diagnostic = Diagnostic::new(
                "PNX2339",
                span,
                format!("{class} has no public {kind} field {name}"),
            );
            diagnostic.contract = Some(origin);
            self.diagnostics.push(diagnostic);
            self.may_throw();
            return Value::new(Type::Never);
        };
        let Some(descriptor) = descriptor else {
            return self.unchecked_form(span, "Conflicting JVM field descriptors");
        };
        if !exact_class && !compiler_class {
            return self
                .unchecked_form(span, "JVM field selection depends on the runtime receiver");
        }
        if let Some((receiver, receiver_span)) = receiver
            && explicitly_nullable(&receiver.known)
        {
            let mut diagnostic = Diagnostic::type_mismatch(
                receiver_span,
                &origin.name,
                format!("Non-nil {class}"),
                receiver.ty.to_string(),
            );
            diagnostic.contract = Some(origin);
            diagnostic.notes.clone_from(&receiver.notes);
            self.diagnostics.push(diagnostic);
            self.null_pointer();
            if receiver.known == Type::Nil {
                return Value::new(Type::Never);
            }
        }
        self.may_throw();
        let ty = if receiver.is_none()
            && exact_class
            && class == "java.nio.charset.StandardCharsets"
            && descriptor.as_ref() == "Ljava/nio/charset/Charset;"
            && matches!(
                name,
                "US_ASCII" | "ISO_8859_1" | "UTF_8" | "UTF_16" | "UTF_16BE" | "UTF_16LE"
            ) {
            // The platform guarantees these constants. The bytecode field
            // descriptor alone cannot establish that an arbitrary reference
            // (including a static final field) is non-nil.
            Type::JvmObject {
                class: "java.nio.charset.Charset".into(),
                exact: false,
            }
        } else if fields.is_nonnull(name) {
            result_type(descriptor).without_nil()
        } else {
            result_type(descriptor)
        };
        Value {
            jvm_result: compiler_class.then(|| JvmResult::new(descriptor.clone(), expression)),
            ..Value::new(ty)
        }
    }

    pub(super) fn check_bytecode_constructor(
        &mut self,
        site: MemberSite<'_>,
        class: &str,
        arguments: MemberArguments<'_>,
        span: Span,
    ) -> Value {
        if self.partial_scope.is_some() {
            return self.unchecked_form(span, "JVM call is outside the supported member set");
        }
        let Some(constructors) = self
            .globals
            .java
            .as_ref()
            .and_then(|java| java.constructors(class))
        else {
            return self.unchecked_form(span, "JVM constructor metadata is unavailable");
        };
        let origin = ContractOrigin::builtin(&format!("{class}/new"));
        let method = match self.select_bytecode_signature(
            site,
            &constructors,
            &origin,
            &arguments,
            span,
            true,
        ) {
            Ok(method) => method,
            Err(ty) => return Value::new(ty),
        };
        let (params, _) = method.method_types().unwrap();
        if !self.check_bytecode_arguments(method, &params, &arguments, &origin, None) {
            return Value::new(Type::Never);
        }
        // A constructor's expression class is the class being constructed.
        Value {
            jvm_result: Some(JvmResult::new(
                format!("L{};", class.replace('.', "/")).into(),
                span,
            )),
            ..Value::new(constructed_type(class))
        }
    }

    fn select_bytecode_signature<'a>(
        &mut self,
        site: MemberSite<'_>,
        overloads: &'a JavaOverloads,
        origin: &ContractOrigin,
        arguments: &MemberArguments<'_>,
        span: Span,
        exact_class: bool,
    ) -> Result<&'a JavaMember, Type> {
        let count = arguments.typed.len();
        if let Some(tags) = site.parameter_tags {
            let method = self.select_tagged_overload(overloads, tags, origin)?;
            let expected = method.parameters().count();
            if expected != count {
                let mut diagnostic = Diagnostic::new(
                    "PNX2554",
                    site.token,
                    format!(
                        "{} selected by :param-tags expects {expected} arguments, got {count}",
                        origin.name
                    ),
                );
                diagnostic.contract = Some(origin.clone());
                if method.variable_arity {
                    diagnostic.help = Some(VARARGS_HELP.into());
                }
                self.diagnostics.push(diagnostic);
                self.may_throw();
                return Err(Type::Never);
            }
            return Ok(method);
        }
        let Some(candidates) = overloads.by_arity.get(&count) else {
            let mut message = format!(
                "{} has no public JVM overload with {count} arguments",
                origin.name
            );
            if overloads.variable_arity {
                message.push_str("; JVM varargs require an explicit array");
            }
            let mut diagnostic = if exact_class {
                Diagnostic::new("PNX2554", site.token, message)
            } else {
                Diagnostic::analysis_gap("PNX9001", site.token, message)
            };
            if overloads.variable_arity {
                diagnostic.help = Some(VARARGS_HELP.into());
            }
            diagnostic.contract = Some(origin.clone());
            self.diagnostics.push(diagnostic);
            self.may_throw();
            return Err(if exact_class {
                Type::Never
            } else {
                Type::Unknown
            });
        };
        match candidates.as_slice() {
            [method] => Ok(method),
            _ if !site.compiler_class => Err(self.unchecked_form(
                span,
                "JVM overload selection depends on the runtime receiver and arguments",
            ).known),
            _ => match self.select_overload(candidates, arguments.forms, arguments.typed, arguments.env) {
                Selection::Selected(method) => Ok(method),
                Selection::Ambiguous => {
                    let mut diagnostic = Diagnostic::new(
                        "PNX1001",
                        site.token,
                        format!("Ambiguous JVM overload for {}", origin.name),
                    );
                    diagnostic.help = Some(format!(
                        "Use ^[parameter types] {} to select a single JVM overload.", origin.name
                    ));
                    diagnostic.contract = Some(origin.clone());
                    self.diagnostics.push(diagnostic);
                    self.may_throw();
                    Err(Type::Never)
                }
                Selection::Reflective => Err(self.unchecked_form(span, "No JVM overload matches the compiler argument classes; the call can fall back to reflection").known),
                Selection::Unknown => Err(self.unchecked_form(
                    span,
                    "Cannot resolve the JVM overload from the available argument classes",
                ).known),
            },
        }
    }

    fn check_bytecode_arguments(
        &mut self,
        method: &JavaMember,
        params: &[&str],
        arguments: &MemberArguments<'_>,
        origin: &ContractOrigin,
        static_class: Option<&str>,
    ) -> bool {
        let args = arguments.typed;
        if method.parameter_nullness_unchecked()
            && let Some((_, site)) = args
                .iter()
                .find(|(value, _)| nonnull_argument(&value.known) != Compatibility::Proven)
        {
            let mut finding = Diagnostic::analysis_gap(
                "PNX9001",
                *site,
                "JVM parameter nullness positions are ambiguous",
            );
            finding.contract = Some(origin.clone());
            self.diagnostics.push(finding);
        }
        let mut cannot_call = false;
        for (index, (descriptor, (argument, site))) in params.iter().zip(args).enumerate() {
            let varargs = method.variable_arity && index + 1 == params.len();
            let Some(expected) = method_parameter_domain(static_class, method, descriptor) else {
                let declared = self.java_expression_descriptor(
                    &arguments.forms[index],
                    argument,
                    arguments.env,
                );
                let compatibility = if declared
                    .and_then(|declared| self.reference_assignable(declared, descriptor))
                    == Some(true)
                {
                    Compatibility::Proven
                } else {
                    self.java_reference_argument(&argument.known, descriptor)
                };
                match compatibility {
                    Compatibility::Proven => {
                        self.check_parameter_nullness(method, index, argument, *site, origin);
                    }
                    Compatibility::Unproven => {
                        self.unchecked_form(
                            *site,
                            "JVM reference argument compatibility is unchecked",
                        );
                    }
                    Compatibility::Mismatch => {
                        let context = format!("Argument {} of {}", index + 1, origin.name);
                        let expected = descriptor
                            .strip_prefix('L')
                            .and_then(|d| d.strip_suffix(';'))
                            .unwrap_or(descriptor);
                        let mut diagnostic = Diagnostic::type_mismatch(
                            *site,
                            &context,
                            expected.replace('/', "."),
                            argument.ty.to_string(),
                        );
                        diagnostic.contract = Some(origin.clone());
                        self.diagnostics.push(diagnostic);
                        if !matches!(argument.known, Type::Union(_)) {
                            cannot_call = true;
                        }
                    }
                }
                continue;
            };
            match argument.known.compatibility(&expected) {
                Compatibility::Mismatch => {
                    let context = format!("Argument {} of {}", index + 1, origin.name);
                    let mut diagnostic = Diagnostic::type_mismatch(
                        *site,
                        &context,
                        expected.to_string(),
                        argument.ty.to_string(),
                    );
                    if varargs {
                        diagnostic.help = Some(VARARGS_HELP.into());
                    }
                    diagnostic.contract = Some(origin.clone());
                    diagnostic.notes.clone_from(&argument.notes);
                    self.diagnostics.push(diagnostic);
                    if argument.known.known_intersection(&expected) == Some(Type::Never) {
                        cannot_call = true;
                    }
                }
                Compatibility::Unproven => {
                    self.unchecked_form(*site, "Cannot verify the JVM argument");
                }
                Compatibility::Proven => {
                    let diagnostics_before = self.diagnostics.len();
                    // The flow type stores array shape, not the JVM component.
                    // A declared component proves assignability, but a
                    // returned array can still have a narrower runtime class.
                    if reference_array(descriptor)
                        && *descriptor != "[Ljava/lang/Object;"
                        && argument.known != Type::Nil
                    {
                        let declared = self.java_expression_descriptor(
                            &arguments.forms[index],
                            argument,
                            arguments.env,
                        );
                        let provided = declared.or_else(|| {
                            self.array_construction(&arguments.forms[index], arguments.env)
                        });
                        match provided
                            .and_then(|provided| self.reference_assignable(provided, descriptor))
                        {
                            Some(false) if declared.is_none() => {
                                let mut diagnostic = Diagnostic::type_mismatch(
                                    *site,
                                    &format!("Argument {} of {}", index + 1, origin.name),
                                    (*descriptor).to_owned(),
                                    provided.unwrap().to_owned(),
                                );
                                diagnostic.contract = Some(origin.clone());
                                if varargs {
                                    diagnostic.help = Some(VARARGS_HELP.into());
                                }
                                self.diagnostics.push(diagnostic);
                                cannot_call = true;
                            }
                            Some(true) => {}
                            Some(false) | None => {
                                self.unchecked_form(
                                    *site,
                                    "Cannot verify the JVM array component type",
                                );
                            }
                        }
                    }
                    if self.diagnostics.len() == diagnostics_before {
                        self.check_parameter_nullness(method, index, argument, *site, origin);
                    }
                }
            }
        }
        self.may_throw();
        // Matching a JVM signature does not rule out runtime effects.
        !cannot_call
    }

    pub(in crate::checker) fn java_reference_argument(
        &self,
        ty: &Type,
        descriptor: &str,
    ) -> Compatibility {
        let actual = match ty {
            Type::Nil => return Compatibility::Proven,
            Type::Union(parts) => {
                return Compatibility::all(
                    parts
                        .iter()
                        .map(|ty| self.java_reference_argument(ty, descriptor)),
                );
            }
            Type::JvmObject { class, exact } => {
                return match self
                    .reference_assignable(&format!("L{};", class.replace('.', "/")), descriptor)
                {
                    Some(true) => Compatibility::Proven,
                    Some(false) if *exact => Compatibility::Mismatch,
                    _ => Compatibility::Unproven,
                };
            }
            Type::String | Type::Str(_) => "Ljava/lang/String;",
            Type::Character | Type::Char(_) => "Ljava/lang/Character;",
            Type::Boolean | Type::Bool(_) => "Ljava/lang/Boolean;",
            Type::JvmClass => "Ljava/lang/Class;",
            Type::Uuid => "Ljava/util/UUID;",
            Type::Pattern => "Ljava/util/regex/Pattern;",
            _ => return Compatibility::Unproven,
        };
        match self.reference_assignable(actual, descriptor) {
            Some(true) => Compatibility::Proven,
            Some(false) => Compatibility::Mismatch,
            _ => Compatibility::Unproven,
        }
    }

    fn check_parameter_nullness(
        &mut self,
        method: &JavaMember,
        index: usize,
        argument: &Value,
        span: Span,
        origin: &ContractOrigin,
    ) {
        if !method.parameter_requires_nonnull(index) {
            return;
        }
        let expected = "Non-nil JVM argument";
        match nonnull_argument(&argument.known) {
            Compatibility::Proven => {}
            Compatibility::Unproven => {
                self.unproven_expectation(argument, expected, span, &origin.name);
            }
            Compatibility::Mismatch => {
                let mut finding = Diagnostic::type_mismatch(
                    span,
                    &format!("Argument {} of {}", index + 1, origin.name),
                    expected.into(),
                    argument.ty.to_string(),
                );
                finding.contract = Some(origin.clone());
                finding.notes.clone_from(&argument.notes);
                self.diagnostics.push(finding);
                // Report the contract violation and keep checking subsequent
                // expressions with the selected method's result type.
            }
        }
    }
}

fn nonnull_argument(ty: &Type) -> Compatibility {
    match ty {
        Type::Nil => Compatibility::Mismatch,
        Type::Unknown | Type::Any | Type::SpecValue => Compatibility::Unproven,
        Type::Union(parts) => Compatibility::all(parts.iter().map(nonnull_argument)),
        Type::Parameter(parameter) => parameter
            .upper
            .as_ref()
            .map_or(Compatibility::Unproven, nonnull_argument),
        _ => Compatibility::Proven,
    }
}

fn explicitly_nullable(ty: &Type) -> bool {
    match ty {
        Type::Nil => true,
        Type::Union(types) => types.iter().any(explicitly_nullable),
        _ => false,
    }
}

fn constructed_type(class: &str) -> Type {
    standard_class_type(class).unwrap_or_else(|| Type::JvmObject {
        class: class.into(),
        exact: true,
    })
}

fn standard_class_type(class: &str) -> Option<Type> {
    Some(match class {
        "java.lang.String" => Type::String,
        "java.lang.Character" => Type::Character,
        "java.lang.Boolean" => Type::Boolean,
        "java.lang.Class" => Type::JvmClass,
        "java.util.UUID" => Type::Uuid,
        "java.util.regex.Pattern" => Type::Pattern,
        _ => return None,
    })
}

fn parameter_domain(descriptor: &str) -> Option<Type> {
    Some(match descriptor {
        // Clojure casts numeric arguments through Number for direct Java calls.
        "B" | "D" | "F" | "I" | "J" | "S" => Type::Number,
        "C" => Type::Character,
        "Z" => Type::Boolean,
        "Ljava/lang/Object;" => Type::Any,
        "Ljava/lang/String;" => Type::String.nilable(),
        "Ljava/lang/Number;" => Type::Number.nilable(),
        "Ljava/lang/Character;" => Type::Character.nilable(),
        "Ljava/lang/Boolean;" => Type::Boolean.nilable(),
        other if reference_array(other) => Type::JvmArray(JvmArrayClass::Reference).nilable(),
        other => Type::JvmArray(primitive_array(other)?).nilable(),
    })
}

fn method_parameter_domain(
    static_class: Option<&str>,
    method: &JavaMember,
    descriptor: &str,
) -> Option<Type> {
    if static_class.is_some_and(|class| matcher_quote_replacement(class, method)) {
        // The JVM descriptor accepts null; quoteReplacement dereferences it.
        Some(Type::String)
    } else {
        parameter_domain(descriptor)
    }
}

fn matcher_quote_replacement(class: &str, method: &JavaMember) -> bool {
    class == "java.util.regex.Matcher"
        && method.name == "quoteReplacement"
        && method.descriptor.as_ref() == "(Ljava/lang/String;)Ljava/lang/String;"
}

fn reference_array(descriptor: &str) -> bool {
    descriptor.starts_with("[L") || descriptor.starts_with("[[")
}

fn method_result_type(static_class: Option<&str>, method: &JavaMember, result: &str) -> Type {
    if let Some(class) = static_class {
        // These contracts describe normal returns only; the call can still throw.
        if matcher_quote_replacement(class, method) {
            return Type::String;
        }
        match (class, method.name.as_str(), method.descriptor.as_ref()) {
            (
                "java.security.MessageDigest",
                "getInstance",
                "(Ljava/lang/String;)Ljava/security/MessageDigest;"
                | "(Ljava/lang/String;Ljava/lang/String;)Ljava/security/MessageDigest;"
                | "(Ljava/lang/String;Ljava/security/Provider;)Ljava/security/MessageDigest;",
            ) => {
                return Type::JvmObject {
                    class: class.into(),
                    exact: false,
                };
            }
            ("java.nio.file.Paths", "get", "(Ljava/net/URI;)Ljava/nio/file/Path;") => {
                // Its provider determines the concrete class, not nullability.
                return Type::JvmObject {
                    class: "java.nio.file.Path".into(),
                    exact: false,
                };
            }
            (
                "java.util.Collections",
                "enumeration",
                "(Ljava/util/Collection;)Ljava/util/Enumeration;",
            ) => return result_type(result).without_nil(),
            ("java.lang.System", "lineSeparator", "()Ljava/lang/String;") => return Type::String,
            _ => {}
        }
    }
    annotated_result_type(method, result, false)
}

fn instance_result_type(
    class: &str,
    method: &JavaMember,
    result: &str,
    direct_dispatch: bool,
    receiver: &Type,
) -> Type {
    let exact_receiver = matches!(
        super::single_nonnil(receiver),
        Type::JvmObject { class: actual, exact: true } if actual.as_ref() == class
    );
    match (class, method.name.as_str(), method.descriptor.as_ref()) {
        ("java.net.URI", "toString", "()Ljava/lang/String;") => Type::String,
        ("java.nio.charset.Charset", "name", "()Ljava/lang/String;") if direct_dispatch => {
            Type::String
        }
        ("java.time.LocalDateTime", "toLocalDate", "()Ljava/time/LocalDate;") => {
            constructed_type("java.time.LocalDate")
        }
        ("java.time.LocalDateTime", "toLocalTime", "()Ljava/time/LocalTime;") => {
            constructed_type("java.time.LocalTime")
        }
        (
            "java.time.OffsetDateTime" | "java.time.ZonedDateTime",
            "toInstant",
            "()Ljava/time/Instant;",
        ) => constructed_type("java.time.Instant"),
        // A type hint does not rule out an override of entries().
        (
            "java.util.jar.JarFile" | "java.util.zip.ZipFile",
            "entries",
            "()Ljava/util/Enumeration;",
        ) if exact_receiver => result_type(result).without_nil(),
        _ => annotated_result_type(method, result, exact_receiver),
    }
}

fn annotated_result_type(method: &JavaMember, descriptor: &str, exact_receiver: bool) -> Type {
    let result = result_type(descriptor);
    if method.returns_nonnull(exact_receiver) {
        result.without_nil()
    } else {
        result
    }
}

pub(in crate::checker::calls) fn result_type(descriptor: &str) -> Type {
    match descriptor {
        "V" => Type::Nil,
        "B" | "I" | "S" => Type::Integral(IntegerType::FIXED_INT32),
        "J" => Type::Integral(IntegerType::FIXED),
        "D" | "F" => Type::NonIntegral,
        "C" => Type::Character,
        "Z" => Type::Boolean,
        "Ljava/lang/Object;" => Type::Unknown.nilable(),
        "Ljava/lang/String;" => Type::String.nilable(),
        "Ljava/lang/Character;" => Type::Character.nilable(),
        "Ljava/lang/Boolean;" => Type::Boolean.nilable(),
        "Ljava/lang/Number;" => Type::Number.nilable(),
        "Ljava/lang/Class;" => Type::JvmClass.nilable(),
        "Ljava/util/UUID;" => Type::Uuid.nilable(),
        "Ljava/util/regex/Pattern;" => Type::Pattern.nilable(),
        "Ljava/util/Iterator;" => Type::JvmIterator.nilable(),
        other if other.starts_with('L') && other.ends_with(';') => {
            let class = other[1..other.len() - 1].replace('/', ".");
            Type::JvmObject {
                class: class.into(),
                exact: false,
            }
            .nilable()
        }
        other if other.starts_with('[') => {
            Type::JvmArray(primitive_array(other).unwrap_or(JvmArrayClass::Reference)).nilable()
        }
        _ => Type::Unknown,
    }
}

fn primitive_array(descriptor: &str) -> Option<JvmArrayClass> {
    Some(match descriptor {
        "[Z" => JvmArrayClass::Boolean,
        "[B" => JvmArrayClass::Byte,
        "[C" => JvmArrayClass::Char,
        "[D" => JvmArrayClass::Double,
        "[F" => JvmArrayClass::Float,
        "[I" => JvmArrayClass::Int,
        "[J" => JvmArrayClass::Long,
        "[S" => JvmArrayClass::Short,
        _ => return None,
    })
}

fn similar_member<'a>(surface: &'a JavaSurface, name: &str, arity: usize) -> Option<&'a str> {
    let mut candidates = surface.methods.iter().filter(|(candidate, methods)| {
        candidate.is_ascii()
            && name.is_ascii()
            && one_edit_apart(name.as_bytes(), candidate.as_bytes())
            && methods.by_arity.contains_key(&arity)
    });
    let (candidate, _) = candidates.next()?;
    candidates.next().is_none().then_some(candidate)
}

fn one_edit_apart(left: &[u8], right: &[u8]) -> bool {
    if left.len() > right.len() {
        return one_edit_apart(right, left);
    }
    let shared = left.iter().zip(right).take_while(|(a, b)| a == b).count();
    let (left, right) = (&left[shared..], &right[shared..]);
    match (left, right) {
        ([_, tail @ ..], [_, other @ ..]) if tail == other => true,
        ([a, b, tail @ ..], [c, d, other @ ..]) if a == d && b == c && tail == other => true,
        (left, [_, tail @ ..]) => left == tail,
        _ => false,
    }
}
