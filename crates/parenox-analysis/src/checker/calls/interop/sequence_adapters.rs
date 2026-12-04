//! The stock Clojure adapters for Java cursors.
use super::{Checker, Compatibility, Span, Type, Value, has_closed_scalar_class};
use crate::{ContractOrigin, Diagnostic};

pub(in crate::checker::calls) enum SequenceAdapter {
    Iterator,
    Enumeration,
}

impl SequenceAdapter {
    pub(in crate::checker::calls) fn for_name(name: &str) -> Option<Self> {
        match name {
            "clojure.core/iterator-seq" => Some(Self::Iterator),
            "clojure.core/enumeration-seq" => Some(Self::Enumeration),
            _ => None,
        }
    }

    fn interface(&self) -> (&'static str, &'static str) {
        match self {
            Self::Iterator => ("java.util.Iterator", "Ljava/util/Iterator;"),
            Self::Enumeration => ("java.util.Enumeration", "Ljava/util/Enumeration;"),
        }
    }
}

impl Checker<'_> {
    pub(in crate::checker::calls) fn is_jvm_seqable(&self, class: &str) -> bool {
        // These interfaces are accepted by RT.seqFrom. A raw Iterator needs
        // iterator-seq, and Sequential alone is only a marker interface.
        const INTERFACES: [(&str, &str); 4] = [
            ("clojure.lang.Seqable", "clojure/lang/Seqable"),
            ("java.lang.Iterable", "java/lang/Iterable"),
            ("java.lang.CharSequence", "java/lang/CharSequence"),
            ("java.util.Map", "java/util/Map"),
        ];
        INTERFACES.iter().any(|(name, _)| *name == class)
            || self
                .globals
                .java
                .as_ref()
                .and_then(|java| java.surface(class, true))
                .is_some_and(|surface| {
                    INTERFACES
                        .iter()
                        .any(|(_, name)| surface.classes.contains(*name))
                })
    }

    pub(in crate::checker::calls) fn sequence_adapter(
        &mut self,
        name: &str,
        adapter: SequenceAdapter,
        (input, span): &(Value, Span),
    ) -> Value {
        let (class, descriptor) = adapter.interface();
        let variants = match &input.known {
            Type::Union(parts) => parts.as_slice(),
            ty => std::slice::from_ref(ty),
        };
        let mut possible_input = false;
        let mut wrong_class = false;
        let mut unproven = false;
        let mut nullable = false;
        for ty in variants {
            if *ty == Type::Nil {
                nullable = true;
                continue;
            }
            let check = match ty {
                Type::JvmIterator if matches!(adapter, SequenceAdapter::Iterator) => {
                    Compatibility::Proven
                }
                Type::JvmObject { class: actual, .. } if actual.as_ref() == class => {
                    Compatibility::Proven
                }
                Type::JvmArray(_) => Compatibility::Mismatch,
                ty if has_closed_scalar_class(ty) => Compatibility::Mismatch,
                ty => self.java_reference_argument(ty, descriptor),
            };
            possible_input |= check != Compatibility::Mismatch;
            wrong_class |= check == Compatibility::Mismatch;
            unproven |= check == Compatibility::Unproven;
        }
        if nullable || wrong_class {
            self.diagnostics.push(Diagnostic::type_mismatch(
                *span,
                &format!("Argument 1 of {name}"),
                format!("Non-nil {class}"),
                input.ty.to_string(),
            ));
        } else if unproven {
            let mut finding = Diagnostic::analysis_gap(
                "PNX9001",
                *span,
                format!("Argument 1 of {name}: cannot verify Non-nil {class}"),
            );
            finding.contract = Some(ContractOrigin::builtin(name));
            self.diagnostics.push(finding);
        }
        if nullable {
            self.null_pointer();
        }
        if wrong_class {
            self.class_cast();
        }
        if !possible_input {
            return Value::new(Type::Never);
        }
        // The initial availability check can throw. Loading the elements
        // is deferred and may independently throw when the seq is consumed.
        self.may_throw();
        Value::new(Type::Seq(Box::new(Type::Unknown)).nilable())
    }
}
