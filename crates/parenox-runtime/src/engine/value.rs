//! Immutable values and printing for the Parenox evaluator.
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use parenox_frontend::reader::MAX_NESTING_DEPTH;

use super::{
    Builtin,
    java::Class,
    lazy::{LazyMapId, LazySeqId},
    queue::Queue,
    sets::Set,
    transients::TransientId,
    vm::Closure,
    volatiles::VolatileId,
};

pub(super) const MAX_MAP_ENTRIES: usize = 8;
const VECTOR_CHUNK: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Nil,
    Bool(bool),
    Integer(i64),
    String(Arc<str>),
    Keyword {
        namespace: Option<Arc<str>>,
        name: Arc<str>,
    },
    Symbol(Arc<str>),
    Class(Class),
    Vector(Collection<Value>),
    MapEntry(Collection<Value>),
    List(Collection<Value>),
    Map(Map),
    Set(Set),
    Queue(Arc<Queue>),
    TransientMap(TransientId),
    Volatile(VolatileId),
    LazyMap(LazyMapId),
    LazySeq(LazySeqId),
    Closure(Arc<Closure>),
    Reduced(Arc<Reduced>),
    Builtin(Builtin),
    Var {
        namespace: Arc<str>,
        name: Arc<str>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Reduced {
    value: Value,
    depth: usize,
}

impl PartialEq for Reduced {
    fn eq(&self, other: &Self) -> bool {
        // Reduced is a wrapper object, not another structural collection.
        std::ptr::eq(self, other)
    }
}

impl Eq for Reduced {}

#[derive(Clone, Debug)]
pub(super) struct Map {
    items: Arc<[(Value, Value)]>,
    metadata: Option<Arc<Self>>,
    entries_depth: u32,
    depth: u32,
}

impl PartialEq for Map {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}

impl Eq for Map {}

impl Map {
    pub(super) fn new(items: Vec<(Value, Value)>, metadata: Option<Arc<Self>>) -> Option<Self> {
        let entries_depth = 1 + items
            .iter()
            .map(|(key, value)| key.depth().max(value.depth()))
            .max()
            .unwrap_or(0);
        let depth = Self::checked_depth(entries_depth, metadata.as_deref())?;
        Some(Self {
            items: items.into(),
            metadata,
            entries_depth: entries_depth.try_into().expect("depth fits in u32"),
            depth,
        })
    }

    pub(super) fn checked_depth(entries_depth: usize, metadata: Option<&Self>) -> Option<u32> {
        let depth = entries_depth.max(metadata.map_or(0, |map| 1 + map.depth as usize));
        (depth <= MAX_NESTING_DEPTH).then(|| depth.try_into().expect("depth fits in u32"))
    }

    pub(super) fn items(&self) -> &[(Value, Value)] {
        &self.items
    }

    pub(super) fn cloned_metadata(&self) -> Option<Arc<Self>> {
        self.metadata.clone()
    }

    pub(super) fn with_entries(&self, entries: Vec<(Value, Value)>) -> Option<Self> {
        Self::new(entries, self.cloned_metadata())
    }
}

#[derive(Clone, Debug)]
pub(super) struct Collection<T> {
    items: Arc<[T]>,
    start: u32,
    depth: u16,
    chunked: bool,
}

impl<T: PartialEq> PartialEq for Collection<T> {
    fn eq(&self, other: &Self) -> bool {
        self.items() == other.items()
    }
}

impl<T: Eq> Eq for Collection<T> {}

impl<T> Collection<T> {
    fn checked(items: Vec<T>, child_depth: usize, chunked: bool) -> Option<Self> {
        let depth = child_depth + 1;
        (depth <= MAX_NESTING_DEPTH).then(|| Self {
            items: items.into(),
            start: 0,
            depth: u16::try_from(depth).expect("nesting limit fits in u16"),
            chunked,
        })
    }

    pub(super) fn items(&self) -> &[T] {
        &self.items[self.start as usize..]
    }

    pub(super) fn depth(&self) -> usize {
        self.depth as usize
    }
}

impl Collection<Value> {
    pub(super) fn sequence(items: Vec<Value>, chunked: bool) -> Option<Self> {
        let child_depth = items.iter().map(Value::depth).max().unwrap_or(0);
        Self::checked(items, child_depth, chunked)
    }

    // A sequence view of a vector retains the original chunk boundaries,
    // including a partial first chunk when the view starts mid-vector.
    pub(super) fn chunk_end(&self, index: usize) -> usize {
        if self.chunked {
            let position = (self.start as usize + index) % VECTOR_CHUNK;
            (index + (VECTOR_CHUNK - position)).min(self.items().len())
        } else {
            index + 1
        }
    }

    pub(super) fn nonempty_suffix(&self, skip: usize) -> Option<Self> {
        let visible = self.items().get(skip..)?;
        if visible.is_empty() {
            return None;
        }
        let start = self.start as usize + skip;
        if let Ok(start) = u32::try_from(start) {
            return Some(Self {
                items: self.items.clone(),
                start,
                // This view still owns the hidden prefix.
                depth: self.depth,
                chunked: self.chunked,
            });
        }
        // Rebase if advancing more than u32::MAX places in one buffer,
        // without making normal collections larger or restricting their length.
        Some(
            Self::sequence(visible.to_vec(), self.chunked)
                .expect("subsequence fits the value depth limit"),
        )
    }
}

impl Value {
    pub(super) fn is_scalar_map_key(&self) -> bool {
        matches!(
            self,
            Self::Nil
                | Self::Bool(_)
                | Self::Integer(_)
                | Self::String(_)
                | Self::Keyword { .. }
                | Self::Symbol(_)
        )
    }

    pub(super) fn keyword(spelling: &str) -> Self {
        match spelling.split_once('/') {
            Some((namespace, name)) if spelling != "/" => {
                Self::keyword_parts(Some(namespace), name)
            }
            _ => Self::keyword_parts(None, spelling),
        }
    }

    pub(super) fn keyword_parts(namespace: Option<&str>, name: &str) -> Self {
        Self::Keyword {
            namespace: namespace.map(Arc::from),
            name: name.into(),
        }
    }

    pub(super) fn vector(items: Vec<Value>) -> Option<Self> {
        Collection::sequence(items, true).map(Self::Vector)
    }

    pub(super) fn map_entry(key: Self, value: Self) -> Option<Self> {
        Collection::sequence(vec![key, value], true).map(Self::MapEntry)
    }

    pub(super) fn list(items: Vec<Value>) -> Option<Self> {
        Collection::sequence(items, false).map(Self::List)
    }

    pub(super) fn map(entries: Vec<(Value, Value)>) -> Option<Self> {
        Map::new(entries, None).map(Self::Map)
    }

    pub(super) fn empty_queue() -> Self {
        Self::Queue(Arc::new(Queue::empty()))
    }

    pub(super) fn meta(&self) -> Result<Self, String> {
        match self {
            Self::Map(map) => Ok(map
                .metadata
                .as_deref()
                .map_or(Self::Nil, |metadata| Self::Map(metadata.clone()))),
            Self::Queue(queue) => Ok(queue
                .metadata()
                .map_or(Self::Nil, |metadata| Self::Map(metadata.clone()))),
            Self::Var { .. } => Err("Parenox does not support Var metadata".into()),
            _ => Ok(Self::Nil),
        }
    }

    pub(super) fn with_meta(&self, metadata: &Self) -> Result<Self, String> {
        if !matches!(self, Self::Map(_) | Self::Queue(_)) {
            return Err("Parenox with-meta supports maps and queues only".into());
        }
        let metadata = match metadata {
            Self::Nil => None,
            Self::Map(metadata) => Some(metadata),
            _ => return Err("Parenox with-meta requires a map or nil as metadata".into()),
        };
        let nesting_limit = || "Parenox value nesting limit exceeded".to_owned();
        match self {
            Self::Map(map) => {
                let depth = Map::checked_depth(map.entries_depth as usize, metadata)
                    .ok_or_else(nesting_limit)?;
                Ok(Self::Map(Map {
                    items: map.items.clone(),
                    metadata: metadata.cloned().map(Arc::new),
                    entries_depth: map.entries_depth,
                    depth,
                }))
            }
            Self::Queue(queue) => queue
                .with_metadata(metadata)
                .map(|queue| Self::Queue(Arc::new(queue)))
                .ok_or_else(nesting_limit),
            _ => unreachable!("checked with-meta target"),
        }
    }

    pub(super) fn reduced(value: Self) -> Option<Self> {
        let depth = value.depth() + 1;
        (depth <= MAX_NESTING_DEPTH).then(|| Self::Reduced(Arc::new(Reduced { value, depth })))
    }

    pub(super) fn is_reduced(&self) -> bool {
        matches!(self, Self::Reduced(_))
    }

    pub(super) fn unreduced(self) -> Self {
        match self {
            Self::Reduced(reduced) => Arc::unwrap_or_clone(reduced).value,
            other => other,
        }
    }

    pub(super) fn depth(&self) -> usize {
        match self {
            Self::Vector(collection) | Self::List(collection) | Self::MapEntry(collection) => {
                collection.depth as usize
            }
            Self::Map(collection) => collection.depth as usize,
            Self::Set(set) => set.depth(),
            Self::Queue(queue) => queue.depth(),
            Self::Closure(closure) => closure.depth,
            Self::Reduced(reduced) => reduced.depth,
            _ => 0,
        }
    }

    pub(super) fn is_lazy_sequence(&self) -> bool {
        matches!(self, Self::LazyMap(_) | Self::LazySeq(_))
    }

    pub(super) fn truthy(&self) -> bool {
        !matches!(self, Self::Nil | Self::Bool(false))
    }

    pub(super) fn check_printable(&self) -> Result<(), String> {
        // Reused immutable subtrees need checking only once. Metadata and
        // closure captures are not traversed by the printer.
        let mut pending = Vec::new();
        let mut next = Some(self);
        let mut seen = HashSet::new();
        while let Some(value) = next.take().or_else(|| pending.pop()) {
            match value {
                Self::Queue(_) => {
                    return Err("Parenox does not support printing PersistentQueue; use seq".into());
                }
                Self::Volatile(_) => {
                    return Err(
                        "Parenox does not support printing volatile values; use deref".into(),
                    );
                }
                Self::LazySeq(_) => {
                    return Err("Parenox does not support printing lazy sequence values".into());
                }
                Self::LazyMap(_) => {
                    return Err("Parenox does not support printing lazy map values".into());
                }
                Self::Vector(items) | Self::List(items) | Self::MapEntry(items) => {
                    let items = items.items();
                    if !items.is_empty() && seen.insert(items.as_ptr().cast::<()>()) {
                        pending.extend(items);
                    }
                }
                Self::Set(set) => {
                    let items = set.items();
                    if !items.is_empty() && seen.insert(items.as_ptr().cast::<()>()) {
                        pending.extend(items);
                    }
                }
                Self::Map(map) => {
                    let entries = map.items();
                    if !entries.is_empty() && seen.insert(entries.as_ptr().cast::<()>()) {
                        pending.extend(entries.iter().map(|(_, value)| value));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Text returned by Clojure's `str` for this value.
    pub(super) fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Nil => Cow::Borrowed(""),
            Self::String(text) | Self::Symbol(text) => Cow::Borrowed(text),
            Self::Class(class) => Cow::Owned(format!("{} {}", class.kind(), class.name())),
            _ => Cow::Owned(self.to_string()),
        }
    }

    pub(super) fn display(&self, readable: bool) -> impl fmt::Display + '_ {
        PrintedValue {
            value: self,
            readable,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.display(true), f)
    }
}

struct PrintedValue<'a> {
    value: &'a Value,
    readable: bool,
}

impl fmt::Display for PrintedValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.value {
            Value::Nil => f.write_str("nil"),
            Value::Bool(value) => write!(f, "{value}"),
            Value::Integer(value) => write!(f, "{value}"),
            Value::String(text) if self.readable => write_quoted(f, text),
            Value::String(text) | Value::Symbol(text) => f.write_str(text),
            Value::Class(class) => f.write_str(class.name()),
            Value::Keyword {
                namespace: Some(namespace),
                name,
            } => write!(f, ":{namespace}/{name}"),
            Value::Keyword {
                namespace: None,
                name,
            } => write!(f, ":{name}"),
            Value::Vector(values) | Value::MapEntry(values) => {
                write_sequence(f, "[", "]", values.items(), self.readable)
            }
            Value::List(values) => write_sequence(f, "(", ")", values.items(), self.readable),
            Value::Set(values) => write_sequence(f, "#{", "}", values.items(), self.readable),
            Value::Map(entries) => {
                f.write_str("{")?;
                for (index, (key, value)) in entries.items().iter().enumerate() {
                    if index != 0 {
                        f.write_str(", ")?;
                    }
                    write!(
                        f,
                        "{} {}",
                        key.display(self.readable),
                        value.display(self.readable)
                    )?;
                }
                f.write_str("}")
            }
            Value::Queue(_) => f.write_str("#<persistent-queue>"),
            Value::TransientMap(_) => f.write_str("#<transient-map>"),
            Value::Volatile(_) => f.write_str("#<volatile>"),
            Value::LazyMap(_) => f.write_str("#<lazy-map>"),
            Value::LazySeq(_) => f.write_str("#<lazy-seq>"),
            Value::Var { namespace, name } => write!(f, "#'{namespace}/{name}"),
            Value::Closure(closure) => closure.fmt(f),
            Value::Reduced(_) => f.write_str("#<reduced>"),
            Value::Builtin(_) => f.write_str("#<builtin>"),
        }
    }
}

fn write_sequence(
    f: &mut fmt::Formatter<'_>,
    open: &str,
    close: &str,
    values: &[Value],
    readable: bool,
) -> fmt::Result {
    f.write_str(open)?;
    for (index, value) in values.iter().enumerate() {
        if index != 0 {
            f.write_str(" ")?;
        }
        write!(f, "{}", value.display(readable))?;
    }
    f.write_str(close)
}

fn write_quoted(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    f.write_str("\"")?;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        let escaped = match character {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            '\x08' => "\\b",
            '\x0c' => "\\f",
            _ => continue,
        };
        f.write_str(&text[start..index])?;
        f.write_str(escaped)?;
        start = index + character.len_utf8();
    }
    f.write_str(&text[start..])?;
    f.write_str("\"")
}

#[cfg(test)]
mod tests {
    use super::{MAX_NESTING_DEPTH, Value};

    #[test]
    fn readable_strings_escape_the_jvm_printer_characters() {
        let text = "\"\\\n\r\t\x08\x0c\0\x01\x1b\x7f\u{85}\u{2028}λ🙂";
        let value = Value::String(text.into());
        assert_eq!(
            value.to_string(),
            concat!(
                "\"",
                "\\\"",
                "\\\\",
                "\\n\\r\\t\\b\\f",
                "\0\x01\x1b\x7f\u{85}\u{2028}λ🙂",
                "\""
            )
        );
        assert_eq!(value.text(), text);
        assert_eq!(value.display(false).to_string(), text);
    }

    #[test]
    fn str_and_plain_print_differ_for_nil_and_nested_strings() {
        let value = Value::map(vec![
            (
                Value::keyword("items"),
                Value::vector(vec![
                    Value::String("λ".into()),
                    Value::Nil,
                    Value::Integer(42),
                ])
                .unwrap(),
            ),
            (
                Value::Symbol("symbols".into()),
                Value::list(vec![Value::String("🙂".into()), Value::Bool(false)]).unwrap(),
            ),
        ])
        .unwrap();
        let readable = "{:items [\"λ\" nil 42], symbols (\"🙂\" false)}";
        assert_eq!(value.to_string(), readable);
        assert_eq!(value.text(), readable);
        assert_eq!(
            value.display(false).to_string(),
            "{:items [λ nil 42], symbols (🙂 false)}"
        );
        assert_eq!(Value::Nil.text(), "");
        assert_eq!(Value::Nil.display(false).to_string(), "nil");
    }

    #[test]
    fn keyword_identity_retains_the_namespace_separator() {
        let unqualified = Value::keyword_parts(None, "a/b");
        let literal = Value::keyword("a/b");
        assert_ne!(unqualified, literal);
        assert_eq!(unqualified.text(), ":a/b");
        assert_eq!(literal.text(), ":a/b");

        let namespace_slash = Value::keyword_parts(Some("a/b"), "c");
        let name_slash = Value::keyword_parts(Some("a"), "b/c");
        assert_ne!(namespace_slash, name_slash);
        assert_eq!(namespace_slash.to_string(), ":a/b/c");
        assert_eq!(name_slash.to_string(), ":a/b/c");
        assert_eq!(Value::keyword("a/b/c"), name_slash);
        assert_eq!(Value::keyword("/"), Value::keyword_parts(None, "/"));
    }

    #[test]
    fn collection_depth_is_bounded_even_for_shared_preexisting_values() {
        let mut nested = Value::Nil;
        for level in 0..MAX_NESTING_DEPTH {
            nested = match level % 3 {
                0 => Value::vector(vec![nested]),
                1 => Value::list(vec![nested]),
                _ => Value::map(vec![(Value::keyword("child"), nested)]),
            }
            .unwrap();
        }
        assert_eq!(nested.depth(), MAX_NESTING_DEPTH);
        assert!(Value::vector(vec![nested.clone()]).is_none());
        assert!(Value::list(vec![nested.clone()]).is_none());
        assert!(Value::map(vec![(nested.clone(), Value::Nil)]).is_none());
        assert!(Value::map(vec![(Value::Nil, nested)]).is_none());
    }

    #[test]
    fn vars_print_as_var_references_and_only_nil_and_false_are_falsey() {
        let var = Value::Var {
            namespace: "portable.example".into(),
            name: "answer".into(),
        };
        assert_eq!(var.to_string(), "#'portable.example/answer");
        assert_eq!(var.text(), "#'portable.example/answer");
        assert!(var.truthy());
        assert!(!Value::Nil.truthy());
        assert!(!Value::Bool(false).truthy());
        assert!(Value::Bool(true).truthy());
        assert!(Value::Integer(0).truthy());
        assert!(Value::String("".into()).truthy());
        assert!(Value::list(Vec::new()).unwrap().truthy());
    }
}
