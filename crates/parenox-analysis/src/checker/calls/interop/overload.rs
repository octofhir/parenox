//! Overload selection for the Clojure compiler, not Java source invocation.
use std::borrow::Cow;

use parenox_classpath::{JavaMember, JavaOverloads};

use super::{Checker, Env, Form, Kind, Span, Type, Value};
use crate::checker::calls::arrays::array_constructor;
use crate::checker::jvm_primitives::JvmValueClass;
use crate::reader::array_class_component;
use crate::types::JvmArrayClass;
use crate::{ContractOrigin, Diagnostic};

pub(super) enum ArgumentClass<'a> {
    Nil,
    Known(Cow<'a, str>),
    Unknown,
}

impl ArgumentClass<'_> {
    fn is_exact(&self, parameter: &str) -> bool {
        matches!(self, Self::Known(descriptor) if descriptor == parameter)
    }
}

pub(super) enum Selection<'a> {
    Selected(&'a JavaMember),
    Ambiguous,
    Reflective,
    Unknown,
}

impl Checker<'_> {
    pub(super) fn select_tagged_overload<'a>(
        &mut self,
        overloads: &'a JavaOverloads,
        tags: &Form,
        origin: &ContractOrigin,
    ) -> Result<&'a JavaMember, Type> {
        let Kind::Vector(tags_list) = &tags.without_metadata().kind else {
            return Err(self.invalid_parameter_tags(tags, origin, ":param-tags must be a vector"));
        };
        let mut signature = Vec::with_capacity(tags_list.len());
        for tag in tags_list {
            if tag.symbol() == Some("_") {
                signature.push(None);
                continue;
            }
            let descriptor = match &tag.without_metadata().kind {
                Kind::Symbol(name) => self.hint_descriptor(name),
                // A textual tag is a binary class name (or an array descriptor),
                // not an import or a Clojure primitive alias.
                Kind::String(name)
                    if !name.contains('/') && (name.contains('.') || name.starts_with('[')) =>
                {
                    if name.starts_with('[') {
                        Some(Cow::Owned(name.replace('.', "/")))
                    } else {
                        self.hint_descriptor(name)
                    }
                }
                _ => None,
            };
            let Some(descriptor) = descriptor else {
                return Err(self.invalid_parameter_tags(
                    tag,
                    origin,
                    "Expected a JVM parameter type or _ in :param-tags",
                ));
            };
            signature.push(Some(descriptor));
        }
        let mut matches = overloads
            .by_arity
            .get(&signature.len())
            .into_iter()
            .flatten()
            .filter(|member| member.can_select_by_tags())
            .filter(|member| {
                member
                    .parameters()
                    .zip(&signature)
                    .all(|(param, tag)| tag.as_deref().is_none_or(|tag| tag == param))
            });
        let Some(method) = matches.next() else {
            return Err(self.invalid_parameter_tags(
                tags,
                origin,
                &format!(
                    ":param-tags match no public JVM overload for {}",
                    origin.name
                ),
            ));
        };
        if matches.next().is_some() {
            return Err(self.invalid_parameter_tags(
                tags,
                origin,
                &format!(
                    ":param-tags are ambiguous for {}; add more specific parameter types",
                    origin.name
                ),
            ));
        }
        Ok(method)
    }

    fn invalid_parameter_tags(
        &mut self,
        form: &Form,
        origin: &ContractOrigin,
        message: &str,
    ) -> Type {
        let mut diagnostic = Diagnostic::new("PNX1001", form.span, message);
        diagnostic.contract = Some(origin.clone());
        self.diagnostics.push(diagnostic);
        self.may_throw();
        Type::Never
    }

    pub(super) fn select_overload<'a>(
        &self,
        members: &'a [JavaMember],
        forms: &[Form],
        typed: &[(Value, Span)],
        env: &Env,
    ) -> Selection<'a> {
        let classes: Vec<_> = forms
            .iter()
            .zip(typed)
            .map(|(form, (value, _))| self.argument_class(form, value, env))
            .collect();
        if classes
            .iter()
            .any(|class| matches!(class, ArgumentClass::Unknown))
        {
            return Selection::Unknown;
        }

        // An exact signature wins even over another applicable overload.
        for member in members {
            if classes
                .iter()
                .zip(member.parameters())
                .all(|(arg, param)| arg.is_exact(param))
            {
                return Selection::Selected(member);
            }
        }

        let mut applicable = Vec::new();
        for member in members {
            let mut uncertain = false;
            let mut matches = true;
            for (arg, param) in classes.iter().zip(member.parameters()) {
                match self.applicable(arg, param) {
                    Some(true) => {}
                    Some(false) => {
                        matches = false;
                        break;
                    }
                    None => uncertain = true,
                }
            }
            if matches {
                if uncertain {
                    return Selection::Unknown;
                }
                applicable.push(member);
            }
        }

        match applicable.as_slice() {
            [] => Selection::Reflective,
            [member] => Selection::Selected(member),
            _ => {
                // Reflection does not specify method order. Select only a
                // signature that is more specific than every other match.
                let mut best = 0;
                for i in 1..applicable.len() {
                    if self.more_specific(applicable[i], applicable[best]) == Some(true) {
                        best = i;
                    }
                }
                let member = applicable[best];
                if applicable
                    .iter()
                    .enumerate()
                    .all(|(i, other)| i == best || self.more_specific(member, other) == Some(true))
                {
                    Selection::Selected(member)
                } else if applicable.len() <= 8
                    && applicable.iter().enumerate().all(|(i, a)| {
                        applicable.iter().skip(i + 1).all(|b| {
                            self.more_specific(a, b) == Some(false)
                                && self.more_specific(b, a) == Some(false)
                        })
                    })
                {
                    Selection::Ambiguous
                } else {
                    Selection::Unknown
                }
            }
        }
    }

    fn argument_class<'a>(
        &'a self,
        form: &'a Form,
        value: &'a Value,
        env: &'a Env,
    ) -> ArgumentClass<'a> {
        let known = |desc| ArgumentClass::Known(Cow::Borrowed(desc));
        match &form.without_metadata().kind {
            Kind::Nil => return ArgumentClass::Nil,
            Kind::String(_) | Kind::Utf16String(_) => return known("Ljava/lang/String;"),
            Kind::Bool(_) => return known("Ljava/lang/Boolean;"),
            Kind::Character(_) => return known("Ljava/lang/Character;"),
            _ => {}
        }
        if form.metadata(":tag").is_none()
            && let Some(descriptor) = self.java_expression_descriptor(form, value, env)
        {
            return known(descriptor);
        }
        if let Some(hint) = env.java_hint(form) {
            let Some(descriptor) = hint.name().and_then(|name| self.hint_descriptor(name)) else {
                return ArgumentClass::Unknown;
            };
            if form
                .symbol()
                .and_then(|name| env.jvm_descriptor(name))
                .and_then(|raw| super::descriptor_result(raw))
                .is_some_and(|original| original.len() == 1 && original != descriptor)
            {
                // A reference use cannot retag a primitive local to another class.
                return ArgumentClass::Unknown;
            }
            return ArgumentClass::Known(descriptor);
        }
        if let JvmValueClass::Primitive(primitive) = self.compiler_value_class(form, env) {
            return known(primitive_descriptor(primitive.name()).unwrap());
        }
        self.array_construction(form, env)
            .map_or(ArgumentClass::Unknown, known)
    }

    pub(super) fn array_construction(&self, form: &Form, env: &Env) -> Option<&'static str> {
        let Kind::List(items) = &form.without_metadata().kind else {
            return None;
        };
        let (operator, _) = items.split_first()?;
        use JvmArrayClass::*;
        Some(
            match array_constructor(&self.standard_core_name(operator, env)?)? {
                Boolean => "[Z",
                Byte => "[B",
                Char => "[C",
                Short => "[S",
                Int => "[I",
                Long => "[J",
                Float => "[F",
                Double => "[D",
                Reference => "[Ljava/lang/Object;",
                Any => return None,
            },
        )
    }

    pub(in crate::checker::calls) fn compiler_array_descriptor<'a>(
        &self,
        form: &Form,
        value: &'a Value,
        env: &'a Env,
    ) -> Option<Cow<'a, str>> {
        if form.metadata(":tag").is_none()
            && let Some(descriptor) = self.java_expression_descriptor(form, value, env)
        {
            return descriptor
                .starts_with('[')
                .then_some(Cow::Borrowed(descriptor));
        }
        if let Some(hint) = env.java_hint(form) {
            return self
                .hint_descriptor(hint.name()?)
                .filter(|descriptor| descriptor.starts_with('['));
        }
        self.array_construction(form, env).map(Cow::Borrowed)
    }

    fn hint_descriptor(&self, name: &str) -> Option<Cow<'static, str>> {
        let descriptor = match name {
            "booleans" => "[Z",
            "bytes" => "[B",
            "chars" => "[C",
            "shorts" => "[S",
            "ints" => "[I",
            "longs" => "[J",
            "floats" => "[F",
            "doubles" => "[D",
            "objects" => "[Ljava/lang/Object;",
            "String" | "java.lang.String" if self.model.class_name(name) == name => {
                "Ljava/lang/String;"
            }
            name if name.starts_with('[') => return Some(Cow::Owned(name.replace('.', "/"))),
            name => {
                if let Some(primitive) = primitive_descriptor(name) {
                    return Some(Cow::Borrowed(primitive));
                }
                let (component, rank) = match array_class_component(name) {
                    Some(component) => (component, name.rsplit_once('/')?.1.parse().ok()?),
                    _ => (name, 0),
                };
                let descriptor = if let Some(primitive) = primitive_descriptor(component) {
                    primitive.into()
                } else {
                    format!(
                        "L{};",
                        self.model.java_hint_class(component)?.replace('.', "/")
                    )
                };
                return Some(Cow::Owned(format!("{}{descriptor}", "[".repeat(rank))));
            }
        };
        Some(Cow::Borrowed(descriptor))
    }

    fn applicable(&self, arg: &ArgumentClass<'_>, param: &str) -> Option<bool> {
        let given = match arg {
            ArgumentClass::Nil => return Some(reference(param)),
            ArgumentClass::Known(given) => given.as_ref(),
            ArgumentClass::Unknown => return None,
        };
        if !reference(param) {
            // Reflector permits only these non-exact primitive conversions
            // during overload selection. Direct calls can cast more Numbers.
            return Some(
                given == param
                    || match param {
                        "I" => matches!(
                            given,
                            "J" | "S" | "B" | "Ljava/lang/Integer;" | "Ljava/lang/Long;"
                        ),
                        "J" => matches!(given, "I" | "S" | "B" | "Ljava/lang/Long;"),
                        "F" => matches!(given, "D" | "Ljava/lang/Float;"),
                        "D" => matches!(given, "F" | "Ljava/lang/Double;"),
                        "C" => given == "Ljava/lang/Character;",
                        "S" => given == "Ljava/lang/Short;",
                        "B" => given == "Ljava/lang/Byte;",
                        "Z" => given == "Ljava/lang/Boolean;",
                        _ => false,
                    },
            );
        }
        let assignable = self.reference_assignable(given, param)?;
        if !assignable
            && param.starts_with('L')
            && self.reference_assignable(given, "Lclojure/lang/IFn;") != Some(false)
        {
            // Clojure may adapt an IFn to a Java functional interface.
            return None;
        }
        Some(assignable)
    }

    fn more_specific(&self, left: &JavaMember, right: &JavaMember) -> Option<bool> {
        let mut better = false;
        let mut uncertain = false;
        for (a, b) in left.parameters().zip(right.parameters()) {
            if a == b {
                continue;
            }
            match if reference(a) && !reference(b) {
                Some(true)
            } else {
                self.reference_assignable(a, b)
            } {
                Some(true) => better = true,
                Some(false) => return Some(false),
                None => uncertain = true,
            }
        }
        (!uncertain).then_some(better)
    }

    pub(super) fn reference_assignable(&self, from: &str, to: &str) -> Option<bool> {
        if from == to {
            return Some(true);
        }
        if !reference(from) || !reference(to) {
            return Some(false);
        }
        if to == "Ljava/lang/Object;" {
            return Some(true);
        }
        if let Some(from) = from.strip_prefix('[') {
            return match to.strip_prefix('[') {
                Some(to) => self.reference_assignable(from, to),
                None => Some(matches!(
                    to,
                    "Ljava/lang/Cloneable;" | "Ljava/io/Serializable;"
                )),
            };
        }
        if to.starts_with('[') || from == "Ljava/lang/Object;" {
            return Some(false);
        }
        let from = from.strip_prefix('L')?.strip_suffix(';')?;
        let to = to.strip_prefix('L')?.strip_suffix(';')?;
        let base = self
            .globals
            .java
            .as_ref()?
            .surface(&from.replace('/', "."), true)?;
        if base.classes.contains(to) {
            Some(true)
        } else {
            base.complete.then_some(false)
        }
    }
}

fn reference(descriptor: &str) -> bool {
    descriptor.starts_with(['[', 'L'])
}

pub(super) fn primitive_descriptor(name: &str) -> Option<&'static str> {
    Some(match name {
        "boolean" => "Z",
        "byte" => "B",
        "char" => "C",
        "short" => "S",
        "int" => "I",
        "long" => "J",
        "float" => "F",
        "double" => "D",
        _ => return None,
    })
}
