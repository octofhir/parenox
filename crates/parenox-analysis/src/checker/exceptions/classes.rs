//! JVM exception classes used to select reachable handlers.
use std::sync::Arc;

use parenox_classpath::JavaSurface;

use super::map;
use crate::checker::Checker;
use crate::types::{Compatibility, ExtraFields, Type};

#[derive(Clone)]
pub(super) enum ExceptionClass {
    Throwable,
    Error,
    AssertionError,
    Exception,
    RuntimeException,
    IllegalArgumentException,
    ArityException,
    IllegalStateException,
    ClassCastException,
    NullPointerException,
    NegativeArraySizeException,
    ArithmeticException,
    IndexOutOfBoundsException,
    ArrayIndexOutOfBoundsException,
    ArrayStoreException,
    ExceptionInfo,
    IOException,
    FileNotFoundException,
    Nominal {
        name: Arc<str>,
        internal_name: Arc<str>,
        hierarchy: Arc<JavaSurface>,
    },
}

impl PartialEq for ExceptionClass {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nominal { name, .. }, Self::Nominal { name: other, .. }) => name == other,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

impl Eq for ExceptionClass {}

impl ExceptionClass {
    pub(super) fn known_jvm_class(name: &str) -> Option<Self> {
        if name.contains('.') {
            Self::resolve(name)
        } else {
            None
        }
    }

    pub(super) fn resolve(name: &str) -> Option<Self> {
        match name {
            "ExceptionInfo" | "clojure.lang.ExceptionInfo" => return Some(Self::ExceptionInfo),
            "clojure.lang.ArityException" => return Some(Self::ArityException),
            "java.io.IOException" => return Some(Self::IOException),
            "java.io.FileNotFoundException" => return Some(Self::FileNotFoundException),
            _ => {}
        }
        match name.strip_prefix("java.lang.").unwrap_or(name) {
            "Throwable" => Some(Self::Throwable),
            "Error" => Some(Self::Error),
            "AssertionError" => Some(Self::AssertionError),
            "Exception" => Some(Self::Exception),
            "RuntimeException" => Some(Self::RuntimeException),
            "IllegalArgumentException" => Some(Self::IllegalArgumentException),
            "IllegalStateException" => Some(Self::IllegalStateException),
            "ClassCastException" => Some(Self::ClassCastException),
            "NullPointerException" => Some(Self::NullPointerException),
            "NegativeArraySizeException" => Some(Self::NegativeArraySizeException),
            "ArithmeticException" => Some(Self::ArithmeticException),
            "IndexOutOfBoundsException" => Some(Self::IndexOutOfBoundsException),
            "ArrayIndexOutOfBoundsException" => Some(Self::ArrayIndexOutOfBoundsException),
            "ArrayStoreException" => Some(Self::ArrayStoreException),
            _ => None,
        }
    }

    fn internal_name(&self) -> &str {
        match self {
            Self::Throwable => "java/lang/Throwable",
            Self::Error => "java/lang/Error",
            Self::AssertionError => "java/lang/AssertionError",
            Self::Exception => "java/lang/Exception",
            Self::RuntimeException => "java/lang/RuntimeException",
            Self::IllegalArgumentException => "java/lang/IllegalArgumentException",
            Self::ArityException => "clojure/lang/ArityException",
            Self::IllegalStateException => "java/lang/IllegalStateException",
            Self::ClassCastException => "java/lang/ClassCastException",
            Self::NullPointerException => "java/lang/NullPointerException",
            Self::NegativeArraySizeException => "java/lang/NegativeArraySizeException",
            Self::ArithmeticException => "java/lang/ArithmeticException",
            Self::IndexOutOfBoundsException => "java/lang/IndexOutOfBoundsException",
            Self::ArrayIndexOutOfBoundsException => "java/lang/ArrayIndexOutOfBoundsException",
            Self::ArrayStoreException => "java/lang/ArrayStoreException",
            Self::ExceptionInfo => "clojure/lang/ExceptionInfo",
            Self::IOException => "java/io/IOException",
            Self::FileNotFoundException => "java/io/FileNotFoundException",
            Self::Nominal { internal_name, .. } => internal_name,
        }
    }

    fn parent(&self) -> Option<Self> {
        match self {
            Self::Throwable | Self::Nominal { .. } => None,
            Self::Error | Self::Exception => Some(Self::Throwable),
            Self::AssertionError => Some(Self::Error),
            Self::ArityException => Some(Self::IllegalArgumentException),
            Self::ArrayIndexOutOfBoundsException => Some(Self::IndexOutOfBoundsException),
            Self::RuntimeException | Self::IOException => Some(Self::Exception),
            Self::FileNotFoundException => Some(Self::IOException),
            _ => Some(Self::RuntimeException),
        }
    }

    pub(super) fn catches(&self, class: Option<&Self>) -> bool {
        if *self == Self::Throwable {
            return true;
        }
        let Some(class) = class else {
            return false;
        };
        if self == class {
            return true;
        }
        if let Self::Nominal { hierarchy, .. } = class {
            return hierarchy.classes.contains(self.internal_name());
        }
        class
            .parent()
            .is_some_and(|parent| self.catches(Some(&parent)))
    }

    pub(super) fn catch_binding_type(&self) -> Type {
        match self {
            Self::ExceptionInfo => Type::ExceptionInfo(Box::new(map(ExtraFields::Open))),
            Self::Nominal { name, .. } => Type::JvmObject {
                class: name.clone(),
                exact: false,
            },
            _ => Type::Throwable,
        }
    }
}

impl Checker<'_> {
    pub(super) fn exception_class(&self, name: &str) -> Result<ExceptionClass, Compatibility> {
        let resolved = self.model.class_name(name);
        if let Some(class) = ExceptionClass::resolve(resolved) {
            return Ok(class);
        }
        if matches!(
            resolved.strip_prefix("java.lang.").unwrap_or(resolved),
            "Object" | "String" | "Number" | "Boolean" | "Character" | "Long" | "Integer"
        ) {
            return Err(Compatibility::Mismatch);
        }
        let class = self
            .model
            .java_hint_class(name)
            .ok_or(Compatibility::Unproven)?;
        let hierarchy = self
            .globals
            .java
            .as_ref()
            .and_then(|java| java.surface(class, true))
            .filter(|hierarchy| hierarchy.complete)
            .ok_or(Compatibility::Unproven)?;
        if !hierarchy.classes.contains("java/lang/Throwable") {
            return Err(Compatibility::Mismatch);
        }
        Ok(ExceptionClass::Nominal {
            name: class.into(),
            internal_name: class.replace('.', "/").into(),
            hierarchy,
        })
    }
}
