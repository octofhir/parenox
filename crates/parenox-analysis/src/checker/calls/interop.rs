//! Contracts for supported JVM instance methods.
mod bytecode;
mod compound;
mod overload;
mod sequence_adapters;
mod type_tests;

pub(super) use bytecode::result_type as descriptor_runtime_type;
pub(super) use sequence_adapters::SequenceAdapter;

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use super::{Checker, Env, Form, Span, Type, Value, call_returns};
use crate::checker::flow::has_closed_scalar_class;
use crate::checker::model::{DeclaredValue, Model};
use crate::checker::{JvmResult, LiteralContainer};
use crate::core_names::CoreBinding;
use crate::reader::Kind;
use crate::types::{Compatibility, IndexedItem, IntegerType, JvmArrayClass};

use bytecode::{MemberArguments, MemberSite, MemberSyntax};

const INPUT_STREAM_READ: &str = "java.io.InputStream/.read";

#[derive(Clone, Copy)]
pub(super) enum QualifiedJvmMember {
    InputStreamRead,
    Iteration(IterationMember),
}

#[derive(Clone, Copy)]
pub(super) enum IterationMember {
    Iterator,
    HasNext,
    Next,
}

impl IterationMember {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "iterator" => Self::Iterator,
            "hasNext" => Self::HasNext,
            "next" => Self::Next,
            _ => return None,
        })
    }

    fn receiver_class(self) -> &'static str {
        match self {
            Self::Iterator => "java.lang.Iterable",
            Self::HasNext | Self::Next => "java.util.Iterator",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Iterator => "java.lang.Iterable/.iterator",
            Self::HasNext => "java.util.Iterator/.hasNext",
            Self::Next => "java.util.Iterator/.next",
        }
    }

    fn selects_class(self, class: &str) -> bool {
        class == self.receiver_class() || matches!((self, class), (Self::Iterator, "Iterable"))
    }

    fn known_receiver(self, value: &Value) -> bool {
        match self {
            Self::Iterator => {
                let ty = value.known.without_nil();
                crate::checker::maps::map_predicate(&ty) == Type::Bool(true)
                    || matches!(
                        value.literal_container,
                        Some(
                            LiteralContainer::Vector(_)
                                | LiteralContainer::NonemptyVector
                                | LiteralContainer::List(_)
                                | LiteralContainer::Set(_)
                        )
                    )
            }
            Self::HasNext | Self::Next => value.known.without_nil() == Type::JvmIterator,
        }
    }
}

#[derive(Clone, Copy)]
enum StringMethod {
    Length,
    CharAt,
    StartsWith,
    EndsWith,
    IndexOf,
}

impl StringMethod {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "length" => Some(Self::Length),
            "charAt" => Some(Self::CharAt),
            "startsWith" => Some(Self::StartsWith),
            "endsWith" => Some(Self::EndsWith),
            "indexOf" => Some(Self::IndexOf),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Length => "java.lang.String/length",
            Self::CharAt => "java.lang.String/charAt",
            Self::StartsWith => "java.lang.String/startsWith",
            Self::EndsWith => "java.lang.String/endsWith",
            Self::IndexOf => "java.lang.String/indexOf",
        }
    }

    fn arity(self) -> usize {
        match self {
            Self::Length => 0,
            Self::CharAt | Self::StartsWith | Self::EndsWith | Self::IndexOf => 1,
        }
    }

    fn unsupported_arity(self, arity: usize) -> bool {
        matches!(
            (self, arity),
            (Self::StartsWith, 2) | (Self::IndexOf, 2 | 3)
        )
    }

    fn result_descriptor(self) -> Option<Arc<str>> {
        static INT: OnceLock<Arc<str>> = OnceLock::new();
        static CHAR: OnceLock<Arc<str>> = OnceLock::new();
        static BOOLEAN: OnceLock<Arc<str>> = OnceLock::new();
        let (descriptor, slot) = match self {
            Self::Length => ("I", &INT),
            Self::CharAt => ("C", &CHAR),
            Self::StartsWith | Self::EndsWith => ("Z", &BOOLEAN),
            // This builtin models string flow, not compiler overload selection.
            Self::IndexOf => return None,
        };
        Some(Arc::clone(slot.get_or_init(|| descriptor.into())))
    }
}

pub(in crate::checker) fn is_modeled_string_member(name: &str) -> bool {
    StringMethod::parse(name).is_some()
}

impl Checker<'_> {
    pub(in crate::checker) fn close_resource(&mut self, binding: &Form, scope: &Env) -> Value {
        let span = binding.without_metadata().span;
        if scope
            .get(binding.symbol().unwrap())
            .is_some_and(|value| value.known == Type::Nil)
        {
            self.diagnostics.push(crate::Diagnostic::type_mismatch(
                span,
                "with-open calls .close",
                "Non-nil JVM receiver".into(),
                Type::Nil.to_string(),
            ));
            self.null_pointer();
            return Value::new(Type::Never);
        }
        self.jvm_instance_dot(
            dot_member_site("close", span, "", true),
            binding,
            &[],
            span,
            scope,
        )
    }

    fn direct_java_result<'a>(&self, form: &Form, value: &'a Value) -> Option<&'a JvmResult> {
        let result = value.jvm_result.as_ref()?;
        let form = form.without_metadata();
        if result.offset != form.span.start.offset {
            return None;
        }
        // A Clojure function can return the very same value, but its JVM
        // callable usually erases the declared result type.
        let jvm_expression = match &form.kind {
            Kind::Symbol(symbol) => self.model.known_java_member(symbol, self.globals),
            Kind::List(items) => {
                let operator = items.first()?.symbol()?;
                matches!(
                    operator,
                    "new" | "do" | "if" | "let" | "let*" | "clojure.core/let"
                ) || (!operator.contains('/')
                    && (operator.starts_with('.') || operator.ends_with('.')))
                    || self.model.known_java_member(operator, self.globals)
                    || matches!(
                        self.model.resolve(operator).as_str(),
                        "clojure.core/aget" | "clojure.core/alength"
                    )
            }
            _ => false,
        };
        jvm_expression.then_some(result)
    }

    pub(in crate::checker) fn java_expression_descriptor<'a>(
        &self,
        form: &Form,
        value: &'a Value,
        env: &'a Env,
    ) -> Option<&'a str> {
        let descriptor = self
            .direct_java_result(form, value)
            .map(|result| &result.descriptor)
            .or_else(|| env.jvm_descriptor(form.symbol()?))?;
        descriptor_result(descriptor)
    }

    pub(in crate::checker) fn java_binding_descriptor(
        &self,
        form: &Form,
        value: &Value,
        env: &Env,
    ) -> Option<Arc<str>> {
        self.direct_java_result(form, value)
            .map(|result| result.descriptor.clone())
            .or_else(|| env.jvm_descriptor(form.symbol()?).cloned())
            .or_else(|| {
                if matches!(value.known, Type::JvmArray(_)) {
                    // A stock array constructor declares the array class.
                    // The runtime type only confirms that analysis reached it.
                    self.array_construction(form, env).map(Arc::from)
                } else {
                    None
                }
            })
    }

    pub(in crate::checker) fn java_result_class<'a>(
        &self,
        form: &Form,
        value: &'a Value,
        env: &'a Env,
    ) -> Option<Cow<'a, str>> {
        let descriptor = self.java_expression_descriptor(form, value, env)?;
        let name = descriptor.strip_prefix('L')?.strip_suffix(';')?;
        Some(Cow::Borrowed(match single_nonnil(&value.known) {
            Type::JvmObject { class, .. }
                if class.len() == name.len()
                    && class.bytes().zip(name.bytes()).all(|(dotted, internal)| {
                        dotted == internal || (dotted == b'.' && internal == b'/')
                    }) =>
            {
                class
            }
            _ => match name {
                "java/lang/String" => "java.lang.String",
                "java/lang/Character" => "java.lang.Character",
                "java/lang/Boolean" => "java.lang.Boolean",
                "java/lang/Number" => "java.lang.Number",
                "java/lang/Object" => "java.lang.Object",
                "java/util/Iterator" => "java.util.Iterator",
                "java/lang/Class" => "java.lang.Class",
                "java/util/UUID" => "java.util.UUID",
                "java/util/regex/Pattern" => "java.util.regex.Pattern",
                _ => return Some(Cow::Owned(name.replace('/', "."))),
            },
        }))
    }

    pub(super) fn jvm_call(
        &mut self,
        head: &str,
        operator: Span,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        if head != "." && !env.contains_key(head) {
            let declared = self
                .model
                .declared_value(head, self.globals, operator.start.offset);
            if matches!(
                declared,
                Some(
                    DeclaredValue::Macro(_)
                        | DeclaredValue::OpaqueMacro
                        | DeclaredValue::PrivateMacro
                )
            ) || (declared.is_none()
                && (self.model.has_unavailable_wildcard_scope(head)
                    || self.model.standard_core_binding(
                        head,
                        &self.model.resolve(head),
                        self.globals,
                    ) == Some(CoreBinding::Macro)))
            {
                return None;
            }
        }
        if let Some(class) = head.strip_suffix('.').filter(|_| head != ".") {
            return Some(self.jvm_constructor(
                class,
                constructor_site(operator, None),
                forms,
                span,
                env,
            ));
        }
        let (receiver, member, args) = if head == "." {
            let Some((receiver, member, args)) = dot_form(forms) else {
                self.error(
                    "PNX1001",
                    span,
                    "A JVM member form requires a receiver and member name",
                );
                return Some(Value::new(Type::Unknown));
            };
            let (token, bare_dot) = match &forms[1].without_metadata().kind {
                Kind::List(items) => (&items[0], false),
                _ => (&forms[1], args.is_empty()),
            };
            (
                receiver,
                dot_member_site(member, token.without_metadata().span, "", bare_dot),
                args,
            )
        } else if let Some(member) = head.strip_prefix('.') {
            let Some((receiver, args)) = forms.split_first() else {
                self.error("PNX1001", span, format!("{head} requires a receiver"));
                return Some(Value::new(Type::Unknown));
            };
            (
                receiver,
                dot_member_site(member, operator, ".", args.is_empty()),
                args,
            )
        } else {
            return Some(self.unmodeled_jvm_call(None, forms, span, env));
        };
        if member.name.is_empty()
            || !member
                .name
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
        {
            return Some(self.unmodeled_jvm_call(Some(receiver), args, span, env));
        }
        if let Some(class) = receiver.symbol().filter(|name| {
            !env.contains_key(name)
                && (self.model.known_java_class(name)
                    || (name.contains('.') && Model::possible_java_class(name)))
        }) {
            // Shorthand expands a class symbol to a Class-valued expression,
            // whereas an unwrapped class in the long dot form is static.
            let class_value = (head != ".").then(|| Value::new(Type::JvmClass));
            let class = if class_value.is_some() {
                "java.lang.Class"
            } else if let Some(class) = self.model.java_hint_class(class) {
                class
            } else {
                return Some(self.unmodeled_jvm_call(Some(receiver), args, span, env));
            };
            let typed: Vec<_> = self.eval_args(args, env, true).collect();
            if !call_returns(&typed) || !self.path_reachable {
                return Some(Value::new(Type::Never));
            }
            return Some(
                self.check_bytecode_method(
                    MemberSite {
                        compiler_class: true,
                        ..member
                    },
                    class,
                    true,
                    class_value
                        .as_ref()
                        .map(|value| (value, receiver.without_metadata().span)),
                    MemberArguments {
                        typed: &typed,
                        forms: args,
                        env,
                    },
                    span,
                ),
            );
        }
        Some(self.jvm_instance_dot(member, receiver, args, span, env))
    }

    pub(super) fn qualified_jvm_member(&self, operator: &Form) -> Option<QualifiedJvmMember> {
        let symbol = operator.symbol()?;
        if parameter_tags(operator).is_some() || !self.model.known_java_member(symbol, self.globals)
        {
            return None;
        }
        let (class, member) = symbol.rsplit_once('/')?;
        let class = self.model.class_name(class);
        if class == "java.io.InputStream" && member == ".read" {
            return Some(QualifiedJvmMember::InputStreamRead);
        }
        let member = IterationMember::parse(member.strip_prefix('.')?)?;
        member
            .selects_class(class)
            .then_some(QualifiedJvmMember::Iteration(member))
    }

    pub(super) fn qualified_bytecode_call(
        &mut self,
        operator: &Form,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        let symbol = operator.symbol()?;
        let (class, member) = symbol.rsplit_once('/')?;
        let tags = parameter_tags(operator);
        if let Some(member) = self.qualified_jvm_member(operator) {
            let args = self.eval_args(forms, env, true).collect::<Vec<_>>();
            return Some(self.call_jvm_member(member, &args, span));
        }
        if tags.is_none()
            && member == ".getException"
            && matches!(
                self.model.class_name(class),
                "Exception" | "java.lang.Exception"
            )
        {
            let args = self.eval_args(forms, env, true).collect::<Vec<_>>();
            if call_returns(&args) && self.path_reachable {
                self.error(
                    "PNX2339",
                    operator.without_metadata().span,
                    "java.lang.Exception has no instance method getException",
                );
                self.illegal_argument();
            }
            return Some(Value::new(Type::Never));
        }
        let token = operator.without_metadata().span;
        if member == "new" {
            return Some(self.jvm_constructor(
                class,
                constructor_site(token, tags),
                forms,
                span,
                env,
            ));
        }
        let instance = member.starts_with('.');
        let name = member.strip_prefix('.').unwrap_or(member);
        if name.starts_with('-') {
            return None;
        }
        let class = self.model.java_hint_class(class)?;
        let args = self.eval_args(forms, env, true).collect::<Vec<_>>();
        if !call_returns(&args) || !self.path_reachable {
            return Some(Value::new(Type::Never));
        }
        let (receiver, typed, forms) = if instance {
            let [(receiver, receiver_span), args @ ..] = args.as_slice() else {
                self.error("PNX2554", span, format!("{symbol} requires a receiver"));
                self.arity_error();
                return Some(Value::new(Type::Never));
            };
            (Some((receiver, *receiver_span)), args, &forms[1..])
        } else {
            (None, args.as_slice(), forms)
        };
        Some(self.check_bytecode_method(
            MemberSite {
                name,
                token,
                prefix: symbol.strip_suffix(name).unwrap(),
                syntax: if instance {
                    MemberSyntax::Method
                } else {
                    MemberSyntax::QualifiedStatic
                },
                compiler_class: true,
                parameter_tags: tags,
            },
            class,
            !instance,
            receiver,
            MemberArguments { typed, forms, env },
            span,
        ))
    }

    pub(super) fn call_jvm_member(
        &mut self,
        member: QualifiedJvmMember,
        args: &[(Value, Span)],
        span: Span,
    ) -> Value {
        if !call_returns(args) || !self.path_reachable {
            return Value::new(Type::Never);
        }
        let start = self.diagnostics.len();
        let (ty, name) = match member {
            QualifiedJvmMember::InputStreamRead => {
                (self.check_input_stream_read(args, span), INPUT_STREAM_READ)
            }
            QualifiedJvmMember::Iteration(method) => (
                self.check_qualified_iteration(method, args, span),
                method.name(),
            ),
        };
        self.note_builtin_contract(start, name);
        Value::new(ty)
    }

    fn check_qualified_iteration(
        &mut self,
        method: IterationMember,
        args: &[(Value, Span)],
        span: Span,
    ) -> Type {
        let [(receiver, site)] = args else {
            self.error(
                "PNX2554",
                span,
                format!(
                    "{} expects a receiver and no member arguments",
                    method.name()
                ),
            );
            self.illegal_argument();
            return Type::Never;
        };
        self.check_iteration_receiver(method, receiver, *site)
    }

    fn check_iteration_receiver(
        &mut self,
        method: IterationMember,
        receiver: &Value,
        span: Span,
    ) -> Type {
        let nullable = receiver.known.without_nil() != receiver.known;
        let disjoint = receiver.known == Type::Nil
            || has_closed_scalar_class(&receiver.known)
            || matches!(receiver.known, Type::JvmArray(_))
            || (!matches!(method, IterationMember::Iterator)
                && matches!(
                    receiver.literal_container,
                    Some(
                        LiteralContainer::Map(_)
                            | LiteralContainer::GroupBuckets
                            | LiteralContainer::Vector(_)
                            | LiteralContainer::NonemptyVector
                            | LiteralContainer::Set(_)
                            | LiteralContainer::List(_)
                    )
                ));
        if nullable || disjoint {
            self.diagnostics.push(crate::Diagnostic::type_mismatch(
                span,
                method.name(),
                method.receiver_class().into(),
                receiver.ty.to_string(),
            ));
        }
        if nullable {
            self.null_pointer();
        } else if disjoint {
            self.class_cast();
        }
        if disjoint {
            return Type::Never;
        }
        self.may_throw();
        match method {
            IterationMember::Iterator => Type::JvmIterator,
            IterationMember::HasNext => Type::Boolean,
            IterationMember::Next => Type::Any,
        }
    }

    fn check_input_stream_read(&mut self, args: &[(Value, Span)], span: Span) -> Type {
        let [(receiver, receiver_span), member_args @ ..] = args else {
            self.error(
                "PNX2554",
                span,
                format!("{INPUT_STREAM_READ} requires a receiver"),
            );
            self.arity_error();
            return Type::Never;
        };
        if !matches!(member_args.len(), 0 | 1 | 3) {
            self.error(
                "PNX2554",
                span,
                format!(
                    "{INPUT_STREAM_READ} expects 0, 1 or 3 member arguments, got {}",
                    member_args.len()
                ),
            );
            self.illegal_argument();
            return Type::Never;
        }
        if receiver.known == Type::Nil
            || has_closed_scalar_class(&receiver.known)
            || matches!(
                receiver.known,
                Type::JvmArray(_) | Type::Throwable | Type::ExceptionInfo(_)
            )
        {
            self.diagnostics.push(crate::Diagnostic::type_mismatch(
                *receiver_span,
                INPUT_STREAM_READ,
                "java.io.InputStream".into(),
                receiver.ty.to_string(),
            ));
            if receiver.known == Type::Nil {
                self.null_pointer();
            } else {
                self.class_cast();
            }
            return Type::Never;
        }
        if let Some(((buffer, buffer_span), indices)) = member_args.split_first() {
            self.expect(
                buffer,
                &Type::JvmArray(JvmArrayClass::Byte),
                *buffer_span,
                INPUT_STREAM_READ,
            );
            for (argument, site) in indices {
                self.expect(argument, &Type::Number, *site, INPUT_STREAM_READ);
            }
        }
        self.may_throw();
        Type::Integral(IntegerType::FIXED_INT32)
    }

    pub(super) fn jvm_new_form(&mut self, forms: &[Form], span: Span, env: &Env) -> Value {
        let Some(args) = new_arguments(forms) else {
            self.error("PNX1001", span, "new requires a JVM class name");
            return Value::new(Type::Unknown);
        };
        let class = forms[0].symbol().unwrap();
        self.jvm_constructor(
            class,
            constructor_site(forms[0].without_metadata().span, None),
            args,
            span,
            env,
        )
    }

    fn jvm_constructor(
        &mut self,
        class: &str,
        site: MemberSite<'_>,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        if site.parameter_tags.is_none()
            && let Some(value) = self.jvm_record_constructor(class, forms, span, env)
        {
            return value;
        }
        let typed: Vec<_> = self.eval_args(forms, env, true).collect();
        if !call_returns(&typed) || !self.path_reachable {
            return Value::new(Type::Never);
        }
        let Some(class) = self.model.java_hint_class(class) else {
            return self.unchecked_form(span, "JVM constructor class is unresolved");
        };
        self.check_bytecode_constructor(
            site,
            class,
            MemberArguments {
                typed: &typed,
                forms,
                env,
            },
            span,
        )
    }

    pub(super) fn unmodeled_jvm_call(
        &mut self,
        receiver: Option<&Form>,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let receiver_returns = receiver.is_none_or(|receiver| {
            let class_syntax = receiver.symbol().is_some_and(|name| {
                !env.contains_key(name)
                    && (self.model.known_java_class(name)
                        || (name.contains('.') && Model::possible_java_class(name)))
            });
            class_syntax || !self.infer(receiver, env).stops_evaluation()
        });
        let operands_return = self
            .eval_args(forms, env, receiver_returns)
            .last()
            .is_none_or(|(value, _)| !value.stops_evaluation());
        self.check_path(receiver_returns && operands_return, |checker| {
            checker.unchecked_form(span, "JVM call is outside the supported member set")
        })
    }

    fn jvm_instance_dot(
        &mut self,
        member: MemberSite<'_>,
        receiver: &Form,
        args: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let receiver_type = self.infer(receiver, env);
        let receiver_returns = !receiver_type.stops_evaluation();
        let typed: Vec<_> = self.eval_args(args, env, receiver_returns).collect();
        if !receiver_returns || !call_returns(&typed) || !self.path_reachable {
            return Value::new(Type::Never);
        }
        let declared_result = if receiver.metadata(":tag").is_none() {
            self.java_result_class(receiver, &receiver_type, env)
        } else {
            None
        };
        let tag = if declared_result.is_none() {
            env.java_hint(receiver)
        } else {
            None
        };
        let method_name = (!matches!(member.syntax, MemberSyntax::Field)).then_some(member.name);
        if matches!(method_name, Some("getMessage" | "getCause"))
            && args.is_empty()
            && member.parameter_tags.is_none()
        {
            let class = tag.map_or(declared_result.as_deref(), |hint| {
                hint.name().map(|name| self.model.class_name(name))
            });
            if (tag.is_none() || class.is_some())
                && let Some((result, descriptor)) =
                    self.exception_member_result(&receiver_type, class, member.name)
            {
                return Value {
                    jvm_result: class
                        .is_some()
                        .then(|| JvmResult::new(descriptor.into(), span)),
                    ..Value::with_notes(result, receiver_type.notes)
                };
            }
        }
        if method_name == Some("getException") {
            if matches!(receiver_type.known, Type::ExceptionInfo(_)) {
                self.error(
                    "PNX2339",
                    span,
                    "clojure.lang.ExceptionInfo has no instance method getException",
                );
                self.illegal_argument();
                return Value::new(Type::Never);
            }
            if tag.and_then(|hint| hint.name()).is_some_and(|name| {
                matches!(
                    self.model.class_name(name),
                    "Exception" | "java.lang.Exception"
                )
            }) && !matches!(
                single_nonnil(&receiver_type.known),
                Type::JvmObject { exact: true, .. }
            ) {
                return self.unchecked_form(
                    span,
                    "java.lang.Exception has no getException; this reflective call depends on the runtime subclass",
                );
            }
        }
        if args.is_empty()
            && let Some(method) = method_name.and_then(IterationMember::parse)
        {
            let selected = match tag {
                Some(hint) => hint
                    .name()
                    .is_some_and(|name| method.selects_class(self.model.class_name(name))),
                None => method.known_receiver(&receiver_type),
            };
            if selected {
                let start = self.diagnostics.len();
                let result = self.check_iteration_receiver(
                    method,
                    &receiver_type,
                    receiver.without_metadata().span,
                );
                self.note_builtin_contract(start, method.name());
                return Value::new(result);
            }
        }
        let exact_string = !matches!(receiver_type.known, Type::Unknown | Type::Any | Type::Nil)
            && receiver_type.known.subtype_of(&Type::String.nilable());
        let string_receiver = match tag {
            Some(hint) => hint.name().is_some_and(|name| {
                matches!(self.model.class_name(name), "String" | "java.lang.String")
            }),
            None => declared_result.as_deref().map_or_else(
                || exact_string || receiver_type.known == Type::Nil,
                |class| class == "java.lang.String",
            ),
        };
        let compiler_receiver = tag.is_some()
            || matches!(
                receiver.without_metadata().kind,
                Kind::String(_) | Kind::Utf16String(_)
            );
        if let Some(method) = method_name.and_then(StringMethod::parse)
            && string_receiver
        {
            let start = self.diagnostics.len();
            let result = self.check_string_method(
                method,
                &receiver_type,
                receiver.without_metadata().span,
                &typed,
                span,
            );
            self.note_builtin_contract(start, method.name());
            let compiler_string =
                compiler_receiver || declared_result.as_deref() == Some("java.lang.String");
            return Value {
                jvm_result: if compiler_string && !matches!(result, Type::Never | Type::Unknown) {
                    method
                        .result_descriptor()
                        .map(|descriptor| JvmResult::new(descriptor, span))
                } else {
                    None
                },
                ..Value::new(result)
            };
        }
        let runtime_type = single_nonnil(&receiver_type.known);
        let class = match tag {
            Some(hint) => hint
                .name()
                .and_then(|name| self.model.java_hint_class(name)),
            None if declared_result.is_some() => declared_result.as_deref(),
            None if exact_string => Some("java.lang.String"),
            None if method_name == Some("get") && receiver_type.is_literal_map() => {
                Some("java.util.Map")
            }
            None if let Type::JvmObject { class, .. } = runtime_type => Some(class.as_ref()),
            None => None,
        };
        if let Some(class) = class {
            let exact = matches!(runtime_type,
                Type::JvmObject { class: actual, exact: true } if actual.as_ref() == class);
            let compiler_class = compiler_receiver || declared_result.is_some();
            if !compiler_class
                && !args.is_empty()
                && matches!(runtime_type, Type::JvmObject { exact: false, .. })
            {
                return self.unchecked_form(
                    span,
                    "JVM overload selection depends on the runtime subclass",
                );
            }
            return self.check_bytecode_method(
                MemberSite {
                    compiler_class,
                    ..member
                },
                class,
                exact || (exact_string && class == "java.lang.String"),
                Some((&receiver_type, receiver.without_metadata().span)),
                MemberArguments {
                    typed: &typed,
                    forms: args,
                    env,
                },
                span,
            );
        }
        let message = if is_modeled_string_member(member.name) {
            "JVM member analysis requires a known String receiver"
        } else {
            "JVM call is outside the supported member set"
        };
        self.unchecked_form(span, message)
    }

    fn check_string_method(
        &mut self,
        method: StringMethod,
        receiver: &Value,
        receiver_span: Span,
        args: &[(Value, Span)],
        span: Span,
    ) -> Type {
        if method.unsupported_arity(args.len()) {
            return self
                .unchecked_form(span, "This JVM String overload is not supported")
                .known;
        }
        if args.len() != method.arity() {
            self.error(
                "PNX2554",
                span,
                format!(
                    "{} expects {} member arguments, got {}",
                    method.name(),
                    method.arity(),
                    args.len()
                ),
            );
            self.may_throw();
            return Type::Unknown;
        }
        // An explicit tag selects the method but does not prove a non-null
        // receiver, or even that the compiler's cast will succeed.
        if receiver.known.compatibility(&Type::String) == Compatibility::Unproven {
            self.unchecked_form(
                receiver_span,
                "Cannot verify that the hinted JVM receiver is a non-nil String",
            );
        } else {
            self.expect(receiver, &Type::String, receiver_span, method.name());
        }
        if !receiver.known.subtype_of(&Type::String) {
            self.may_throw();
            if receiver.known == Type::Nil {
                return Type::Never;
            }
        }
        match method {
            StringMethod::Length => match &receiver.known {
                Type::Str(text) => {
                    i32::try_from(text.encode_utf16().count()).map_or(Type::Number, Type::Integer)
                }
                Type::BoundedCollection(collection, bounds)
                    if collection.subtype_of(&Type::String) && bounds.max == Some(bounds.min) =>
                {
                    i32::try_from(bounds.min).map_or(Type::Number, Type::Integer)
                }
                _ => Type::Number,
            },
            StringMethod::CharAt => {
                let (index, span) = &args[0];
                self.string_char_at(&receiver.known, index, *span)
            }
            StringMethod::StartsWith | StringMethod::EndsWith | StringMethod::IndexOf => {
                let (argument, argument_span) = &args[0];
                self.string_search(method, argument, *argument_span)
            }
        }
    }

    fn string_search(&mut self, method: StringMethod, argument: &Value, span: Span) -> Type {
        let compatibility = argument.known.compatibility(&Type::String);
        if compatibility == Compatibility::Unproven {
            return self
                .unchecked_form(span, "Cannot verify the argument to this JVM String method")
                .known;
        }
        if compatibility == Compatibility::Mismatch {
            let expected = if matches!(method, StringMethod::IndexOf) {
                // The JVM also has an int code-point overload. Recognize the
                // possible overload without trying to prove primitive conversion.
                let domain = Type::union([Type::String, Type::Number]);
                if argument.known.compatibility(&domain) != Compatibility::Mismatch {
                    return self
                        .unchecked_form(
                            span,
                            "Only the String overload of String.indexOf is supported",
                        )
                        .known;
                }
                domain
            } else {
                Type::String
            };
            self.expect(argument, &expected, span, method.name());
            self.may_throw();
            if argument.known == Type::Nil {
                return Type::Never;
            }
        }
        match method {
            StringMethod::IndexOf => Type::Number,
            _ => Type::Boolean,
        }
    }

    fn string_char_at(&mut self, text: &Type, index: &Value, span: Span) -> Type {
        self.expect(index, &Type::Number, span, "String.charAt index");
        let Some(index) = index.known.exact_integer_value() else {
            self.may_throw();
            return Type::Character;
        };
        if index >= 0 {
            if !text.subtype_of(&Type::String) {
                self.may_throw();
                return Type::Character;
            }
            match text.indexed_item(index) {
                Some(IndexedItem::Present(item)) => return item.clone(),
                Some(IndexedItem::PresentChar(value)) => return Type::Char(value),
                Some(IndexedItem::Absent(_)) => {}
                _ => {
                    self.may_throw();
                    return Type::Character;
                }
            }
        }
        self.may_throw();
        self.error(
            "PNX2801",
            span,
            format!("String.charAt index {index} is out of bounds"),
        );
        Type::Never
    }
}

fn single_nonnil(ty: &Type) -> &Type {
    if let Type::Union(parts) = ty
        && let [Type::Nil, value] = parts.as_slice()
    {
        value
    } else {
        ty
    }
}

fn descriptor_result(descriptor: &str) -> Option<&str> {
    if descriptor.starts_with('(') {
        descriptor.split_once(')').map(|(_, result)| result)
    } else {
        Some(descriptor)
    }
}

fn parameter_tags(operator: &Form) -> Option<&Form> {
    operator
        .metadata(":param-tags")
        .filter(|form| !matches!(form.without_metadata().kind, Kind::Nil))
}

fn constructor_site(token: Span, parameter_tags: Option<&Form>) -> MemberSite<'_> {
    MemberSite {
        name: "new",
        token,
        prefix: "",
        syntax: MemberSyntax::Method,
        compiler_class: true,
        parameter_tags,
    }
}

fn dot_member_site<'a>(
    name: &'a str,
    token: Span,
    prefix: &'a str,
    bare_dot: bool,
) -> MemberSite<'a> {
    let (name, syntax) = if bare_dot {
        name.strip_prefix('-')
            .map_or((name, MemberSyntax::Dot), |field| {
                (field, MemberSyntax::Field)
            })
    } else {
        (name, MemberSyntax::Method)
    };
    MemberSite {
        name,
        token,
        prefix,
        syntax,
        compiler_class: false,
        parameter_tags: None,
    }
}

pub(in crate::checker) fn new_arguments(forms: &[Form]) -> Option<&[Form]> {
    let (class, args) = forms.split_first()?;
    class.symbol().map(|_| args)
}

pub(in crate::checker) fn dot_form(args: &[Form]) -> Option<(&Form, &str, &[Form])> {
    let [receiver, member, tail @ ..] = args else {
        return None;
    };
    match &member.without_metadata().kind {
        Kind::List(xs) => {
            // The nested method list owns its arguments in JVM dot forms.
            let (head, args) = xs.split_first()?;
            Some((receiver, head.symbol()?, args))
        }
        _ => Some((receiver, member.symbol()?, tail)),
    }
}
