//! JVM classes with an exact relation to the values represented natively.
//! This does not load a JVM, a class file, or user-provided Java code.
use super::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Class {
    Object,
    Metaobject,
    Long,
    Boolean,
    String,
    MapEntry,
    EditableCollection,
}

impl Class {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "Object" | "java.lang.Object" => Self::Object,
            "Class" | "java.lang.Class" => Self::Metaobject,
            "Long" | "java.lang.Long" => Self::Long,
            "Boolean" | "java.lang.Boolean" => Self::Boolean,
            "String" | "java.lang.String" => Self::String,
            "clojure.lang.MapEntry" => Self::MapEntry,
            "clojure.lang.IEditableCollection" => Self::EditableCollection,
            _ => return None,
        })
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Object => "java.lang.Object",
            Self::Metaobject => "java.lang.Class",
            Self::Long => "java.lang.Long",
            Self::Boolean => "java.lang.Boolean",
            Self::String => "java.lang.String",
            Self::MapEntry => "clojure.lang.MapEntry",
            Self::EditableCollection => "clojure.lang.IEditableCollection",
        }
    }

    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::EditableCollection => "interface",
            _ => "class",
        }
    }

    pub(super) fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Object => !matches!(value, Value::Nil),
            Self::Metaobject => matches!(value, Value::Class(_)),
            Self::Long => matches!(value, Value::Integer(_)),
            Self::Boolean => matches!(value, Value::Bool(_)),
            Self::String => matches!(value, Value::String(_)),
            Self::MapEntry => matches!(value, Value::MapEntry(_)),
            // Native vectors and maps represent ordinary persistent vectors
            // and array maps. Lists also represent seq views, not vectors.
            Self::EditableCollection => matches!(value, Value::Vector(_) | Value::Map(_)),
        }
    }
}
