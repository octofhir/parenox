//! Results and exceptions of JVM identifier operations.
use crate::checker::{Checker, LiteralContainer, Value, flow::has_closed_scalar_class, nil_part};
use crate::reader::Span;
use crate::types::Type;
use crate::{ContractOrigin, Diagnostic};

#[derive(Default)]
struct IdentifierCheck {
    rejected: bool,
    unchecked: bool,
    unknown_symbol_name: bool,
}

#[derive(Clone, Copy)]
pub(super) enum IdentifierPart {
    Name,
    Namespace,
}

impl IdentifierPart {
    pub(super) fn for_name(name: &str) -> Option<Self> {
        match name {
            "clojure.core/name" => Some(Self::Name),
            "clojure.core/namespace" => Some(Self::Namespace),
            _ => None,
        }
    }

    fn expected(self) -> &'static str {
        match self {
            Self::Name => "String | clojure.lang.Named",
            Self::Namespace => "clojure.lang.Named",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::Name => "Pass a string, keyword, symbol, or another Named value.",
            Self::Namespace => "Pass a keyword, symbol, or another Named value.",
        }
    }
}

pub(in crate::checker) fn identifier_name(spelling: &str) -> &str {
    identifier_parts(spelling).1
}

fn identifier_parts(spelling: &str) -> (Option<&str>, &str) {
    let spelling = spelling.strip_prefix(':').unwrap_or(spelling);
    spelling
        .split_once('/')
        .filter(|(namespace, _)| !namespace.is_empty())
        .map_or((None, spelling), |(namespace, name)| {
            (Some(namespace), name)
        })
}

#[derive(Clone, Copy)]
pub(in crate::checker) enum QualifiedIdentifier {
    Keyword,
    KeywordOrSymbol,
}

impl QualifiedIdentifier {
    pub(in crate::checker) fn for_name(name: &str) -> Option<Self> {
        match name {
            super::CORE_QUALIFIED_KEYWORD => Some(Self::Keyword),
            super::CORE_QUALIFIED_IDENT => Some(Self::KeywordOrSymbol),
            _ => None,
        }
    }

    pub(in crate::checker) fn subject(self) -> Type {
        match self {
            Self::Keyword => Type::Keyword,
            Self::KeywordOrSymbol => Type::union([Type::Keyword, Type::QualifiedSymbol]),
        }
    }

    pub(super) fn result(self, input: &Type) -> Type {
        match input {
            Type::Key(text) => Type::Bool(identifier_parts(text).0.is_some()),
            Type::Sym(text) if matches!(self, Self::KeywordOrSymbol) => {
                Type::Bool(identifier_parts(text).0.is_some())
            }
            Type::QualifiedSymbol => Type::Bool(matches!(self, Self::KeywordOrSymbol)),
            Type::SimpleSymbol => Type::Bool(false),
            Type::Union(parts) => Type::union(parts.iter().map(|ty| self.result(ty))),
            Type::Never => Type::Never,
            ty if ty.known_intersection(&self.subject()) == Some(Type::Never) => Type::Bool(false),
            _ => Type::Boolean,
        }
    }
}

fn keyword_literal(namespace: Option<&str>, name: &str) -> Type {
    identifier_spelling(":", namespace, name).map_or(Type::Keyword, Type::Key)
}

fn identifier_spelling(prefix: &str, namespace: Option<&str>, name: &str) -> Option<String> {
    // Retain spellings whose parts round-trip through the ordinary reader.
    let component = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.?!*+".contains(&b))
    };
    let length = namespace.map_or(0, str::len).saturating_add(name.len());
    if length > 1024 || !namespace.is_none_or(component) || !(name == "/" || component(name)) {
        return None;
    }
    Some(match namespace {
        Some(namespace) => format!("{prefix}{namespace}/{name}"),
        None => format!("{prefix}{name}"),
    })
}

fn interned_parts(text: &str) -> (Option<&str>, &str) {
    text.split_once('/')
        .filter(|_| text != "/")
        .map_or((None, text), |(namespace, name)| (Some(namespace), name))
}

fn symbol_literal(namespace: Option<&str>, name: &str) -> Type {
    if namespace.is_none() && matches!(name, "nil" | "false" | "true") {
        return Type::SimpleSymbol;
    }
    identifier_spelling("", namespace, name).map_or_else(
        || {
            if namespace.is_some() {
                Type::QualifiedSymbol
            } else {
                Type::SimpleSymbol
            }
        },
        Type::Sym,
    )
}

fn keyword_from_parts(namespace: &Type, name: &Type) -> Type {
    fn members(ty: &Type) -> &[Type] {
        match ty {
            Type::Union(parts) => parts.as_ref(),
            ty => std::slice::from_ref(ty),
        }
    }
    let namespaces = members(namespace);
    let names = members(name);
    if namespaces.len().saturating_mul(names.len()) > 64 {
        return Type::Keyword;
    }
    let namespace_type = Type::String.nilable();
    Type::union(
        namespaces
            .iter()
            .filter(|ty| ty.known_intersection(&namespace_type) != Some(Type::Never))
            .flat_map(|namespace| {
                names.iter().map(move |name| match (namespace, name) {
                    (Type::Nil, Type::Str(name)) => keyword_literal(None, name),
                    (Type::Str(namespace), Type::Str(name)) => {
                        keyword_literal(Some(namespace), name)
                    }
                    (_, name) if name.known_intersection(&Type::String) == Some(Type::Never) => {
                        Type::Never
                    }
                    _ => Type::Keyword,
                })
            }),
    )
}

impl Checker<'_> {
    pub(super) fn make_keyword(&mut self, args: &[(Value, Span)]) -> Value {
        let [(input, _)] = args else {
            let [(namespace, namespace_span), (name, name_span)] = args else {
                unreachable!("keyword arity was checked");
            };
            let namespace_type = Type::String.nilable();
            self.expect(
                namespace,
                &namespace_type,
                *namespace_span,
                "Keyword namespace",
            );
            if !namespace.known.subtype_of(&namespace_type) {
                self.class_cast();
                if namespace.known.known_intersection(&namespace_type) == Some(Type::Never) {
                    return Value::new(Type::Never);
                }
            }
            self.expect(name, &Type::String, *name_span, "Keyword name");
            if !name.known.subtype_of(&namespace_type) {
                self.class_cast();
            }
            if nil_part(&name.known) != Type::Never {
                self.null_pointer();
            }
            return Value::new(keyword_from_parts(&namespace.known, &name.known));
        };
        Value::new(self.keyword_conversion(&input.known, input.literal_container.as_ref()))
    }

    fn keyword_conversion(&mut self, input: &Type, proof: Option<&LiteralContainer>) -> Type {
        match input {
            Type::Never | Type::Key(_) | Type::Keyword | Type::SpecKeyword => input.clone(),
            Type::String => Type::Keyword,
            Type::Str(text) | Type::Sym(text) => {
                let (namespace, name) = interned_parts(text);
                keyword_literal(namespace, name)
            }
            Type::Symbol | Type::SimpleSymbol | Type::QualifiedSymbol => {
                // Symbol.intern can construct a Symbol with a null name.
                self.null_pointer();
                Type::Keyword
            }
            Type::Union(members) => Type::union(
                members
                    .iter()
                    .map(|member| self.keyword_conversion(member, proof)),
            ),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.keyword_conversion(upper, proof)
            }
            ty if has_closed_scalar_class(ty)
                || matches!(
                    ty,
                    Type::Uuid | Type::JvmArray(_) | Type::JvmAtom | Type::JvmClass
                )
                || proof.is_some_and(|proof| proof.proves_ordinary_collection_class(ty)) =>
            {
                Type::Nil
            }
            _ => {
                self.null_pointer();
                Type::Keyword.nilable()
            }
        }
    }

    pub(super) fn make_symbol(&mut self, args: &[(Value, Span)]) -> Value {
        let [(input, span)] = args else {
            let [namespace, name] = args else {
                unreachable!("symbol arity was checked");
            };
            let expected = Type::String.nilable();
            for ((value, span), label) in [(namespace, "Symbol namespace"), (name, "Symbol name")] {
                self.expect(value, &expected, *span, label);
                if !value.known.subtype_of(&expected) {
                    self.class_cast();
                    if value.known.known_intersection(&expected) == Some(Type::Never) {
                        return Value::new(Type::Never);
                    }
                }
            }
            if nil_part(&name.0.known) != Type::Never {
                if name.0.known.subtype_of(&expected) {
                    self.symbol_gap(
                        name.1,
                        "Symbols with a JVM null name have unchecked behavior",
                    );
                }
                return Value::new(Type::Unknown);
            }
            let result = match (&namespace.0.known, &name.0.known) {
                (Type::Nil, Type::Str(name)) => symbol_literal(None, name),
                (Type::Str(namespace), Type::Str(name)) => symbol_literal(Some(namespace), name),
                (Type::Nil, _) => Type::SimpleSymbol,
                (Type::Str(_) | Type::String, _) => Type::QualifiedSymbol,
                _ => Type::Symbol,
            };
            return Value {
                symbol_name_known: true,
                ..Value::new(result)
            };
        };
        let mut check = IdentifierCheck::default();
        let result =
            self.symbol_conversion(&input.known, input.literal_container.as_ref(), &mut check);
        if check.rejected {
            let mut diagnostic = Diagnostic::type_mismatch(
                *span,
                "Argument 1 of clojure.core/symbol",
                "String | Symbol | Keyword | clojure.lang.Var".into(),
                input.ty.to_string(),
            );
            diagnostic.notes.clone_from(&input.notes);
            self.diagnostics.push(diagnostic);
        }
        if check.unchecked {
            self.symbol_gap(
                *span,
                "Cannot verify the input can be converted to a symbol",
            );
        }
        Value {
            symbol_name_known: result != Type::Never
                && !check.unchecked
                && (input.symbol_name_known || !check.unknown_symbol_name),
            ..Value::new(result)
        }
    }

    fn symbol_gap(&mut self, span: Span, message: &str) {
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", span, message);
        diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/symbol"));
        self.diagnostics.push(diagnostic);
    }

    fn symbol_conversion(
        &mut self,
        input: &Type,
        proof: Option<&LiteralContainer>,
        check: &mut IdentifierCheck,
    ) -> Type {
        match input {
            Type::Never | Type::Sym(_) => input.clone(),
            Type::Symbol | Type::SimpleSymbol | Type::QualifiedSymbol => {
                check.unknown_symbol_name = true;
                input.clone()
            }
            Type::String | Type::Keyword | Type::SpecKeyword => Type::Symbol,
            Type::Key(text) => {
                let (namespace, name) = identifier_parts(text);
                symbol_literal(namespace, name)
            }
            Type::Str(text) => {
                let (namespace, name) = interned_parts(text);
                symbol_literal(namespace, name)
            }
            Type::Union(members) => Type::union(
                members
                    .iter()
                    .map(|member| self.symbol_conversion(member, proof, check)),
            ),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.symbol_conversion(upper, proof, check)
            }
            ty if has_closed_scalar_class(ty)
                || matches!(ty, Type::Uuid | Type::JvmArray(_) | Type::JvmMultiFn)
                || proof.is_some_and(|proof| proof.proves_ordinary_collection_class(ty)) =>
            {
                check.rejected = true;
                self.illegal_argument();
                Type::Never
            }
            _ => {
                check.unchecked = true;
                self.may_throw();
                Type::Symbol
            }
        }
    }

    pub(super) fn check_identifier(
        &mut self,
        name: &str,
        part: IdentifierPart,
        (input, span): &(Value, Span),
    ) -> Value {
        let mut check = IdentifierCheck::default();
        let result = self.infer_identifier(
            part,
            &input.known,
            input.literal_container.as_ref(),
            &mut check,
        );
        if check.unchecked {
            let mut diagnostic = Diagnostic::analysis_gap(
                "PNX9001",
                *span,
                format!(
                    "Argument 1 of {name}: cannot verify {} against {}",
                    input.ty,
                    part.expected()
                ),
            );
            diagnostic.contract = Some(ContractOrigin::builtin(name));
            self.diagnostics.push(diagnostic);
            return Value::new(Type::Unknown);
        }
        if check.rejected {
            let mut diagnostic = Diagnostic::type_mismatch(
                *span,
                &format!("Argument 1 of {name}"),
                part.expected().into(),
                input.ty.to_string(),
            );
            diagnostic.notes = input.notes.clone();
            diagnostic.help = Some(part.help().into());
            self.diagnostics.push(diagnostic);
        }
        Value::new(
            if matches!(part, IdentifierPart::Name) && input.symbol_name_known {
                result.without_nil()
            } else {
                result
            },
        )
    }

    pub(in crate::checker) fn name_result(&mut self, input: &Type) -> Type {
        self.infer_identifier(
            IdentifierPart::Name,
            input,
            None,
            &mut IdentifierCheck::default(),
        )
    }

    fn infer_identifier(
        &mut self,
        part: IdentifierPart,
        input: &Type,
        proof: Option<&LiteralContainer>,
        check: &mut IdentifierCheck,
    ) -> Type {
        use IdentifierPart::{Name, Namespace};
        match input {
            Type::Never => Type::Never,
            Type::Str(_) | Type::String if matches!(part, Name) => input.clone(),
            Type::Key(identifier) | Type::Sym(identifier) => match part {
                Name => Type::Str(identifier_name(identifier).to_owned()),
                Namespace => identifier_parts(identifier)
                    .0
                    .map_or(Type::Nil, |namespace| Type::Str(namespace.to_owned())),
            },
            Type::Keyword | Type::SpecKeyword if matches!(part, Name) => Type::String,
            Type::SimpleSymbol if matches!(part, Namespace) => Type::Nil,
            Type::QualifiedSymbol if matches!(part, Namespace) => Type::String,
            Type::Keyword
            | Type::SpecKeyword
            | Type::Symbol
            | Type::SimpleSymbol
            | Type::QualifiedSymbol => Type::String.nilable(),
            Type::Nil => {
                check.rejected = true;
                self.null_pointer();
                Type::Never
            }
            Type::Union(members) => Type::union(
                members
                    .iter()
                    .map(|ty| self.infer_identifier(part, ty, proof, check)),
            ),
            Type::Parameter(parameter) if let Some(upper) = parameter.upper.as_ref() => {
                self.infer_identifier(part, upper, proof, check)
            }
            ty if has_closed_scalar_class(ty)
                || matches!(ty, Type::Uuid | Type::JvmArray(_))
                || proof.is_some_and(|proof| proof.proves_ordinary_collection_class(ty)) =>
            {
                check.rejected = true;
                self.class_cast();
                Type::Never
            }
            // A user-defined Named can throw or return a nullable String.
            _ => {
                check.unchecked = true;
                self.may_throw();
                Type::String.nilable()
            }
        }
    }
}
