//! Core functions supported by the Parenox evaluator.
use std::io::Write;

use super::{
    Engine, Value, collection_ops, comparison, equality, lookup, sequence::ProducerId, update,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Builtin {
    Arithmetic(IntegerBinary),
    Less,
    Compare,
    Equal,
    NotEqual,
    Not,
    Identity,
    Complement,
    IsNil,
    IsInstance,
    IsZero,
    IsNegative,
    IsPositive,
    IsRecord,
    IsMap,
    Inc,
    Str,
    Keyword,
    Count,
    First,
    Second,
    Seq,
    Sequence,
    SequenceSink(ProducerId),
    Rest,
    Last,
    ButLast,
    Cons,
    LazySeq,
    Concat,
    Next,
    Nnext,
    IsEmpty,
    Empty,
    Into,
    Conj,
    Peek,
    Pop,
    Get,
    GetIn,
    Find,
    Key,
    Val,
    MapEntry,
    Contains,
    Assoc,
    Dissoc,
    Transient,
    AssocMut,
    Persistent,
    Volatile,
    Deref,
    Vreset,
    Meta,
    WithMeta,
    Reduce,
    ReduceKv,
    Every,
    Map,
    Keep,
    Apply,
    Vector,
    Reduced,
    IsReduced,
    EnsureReduced,
    Unreduced,
    Println,
    Prn,
}

impl Builtin {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "<" => Self::Less,
            "compare" => Self::Compare,
            "=" => Self::Equal,
            "not=" => Self::NotEqual,
            "not" => Self::Not,
            "identity" => Self::Identity,
            "complement" => Self::Complement,
            "nil?" => Self::IsNil,
            "instance?" => Self::IsInstance,
            "zero?" => Self::IsZero,
            "neg?" => Self::IsNegative,
            "pos?" => Self::IsPositive,
            "record?" => Self::IsRecord,
            "map?" => Self::IsMap,
            "inc" => Self::Inc,
            "str" => Self::Str,
            "keyword" => Self::Keyword,
            "count" => Self::Count,
            "first" => Self::First,
            "second" => Self::Second,
            "seq" => Self::Seq,
            "sequence" => Self::Sequence,
            "rest" => Self::Rest,
            "last" => Self::Last,
            "butlast" => Self::ButLast,
            "cons" => Self::Cons,
            "concat" => Self::Concat,
            "next" => Self::Next,
            "nnext" => Self::Nnext,
            "empty?" => Self::IsEmpty,
            "empty" => Self::Empty,
            "into" => Self::Into,
            "conj" => Self::Conj,
            "peek" => Self::Peek,
            "pop" => Self::Pop,
            "get" => Self::Get,
            "get-in" => Self::GetIn,
            "find" => Self::Find,
            "key" => Self::Key,
            "val" => Self::Val,
            "clojure.lang.MapEntry." => Self::MapEntry,
            "contains?" => Self::Contains,
            "assoc" => Self::Assoc,
            "dissoc" => Self::Dissoc,
            "transient" => Self::Transient,
            "assoc!" => Self::AssocMut,
            "persistent!" => Self::Persistent,
            "volatile!" => Self::Volatile,
            "deref" => Self::Deref,
            "vreset!" => Self::Vreset,
            "meta" => Self::Meta,
            "with-meta" => Self::WithMeta,
            "reduce" => Self::Reduce,
            "reduce-kv" => Self::ReduceKv,
            "every?" => Self::Every,
            "map" => Self::Map,
            "keep" => Self::Keep,
            "apply" => Self::Apply,
            "vector" => Self::Vector,
            "reduced" => Self::Reduced,
            "reduced?" => Self::IsReduced,
            "ensure-reduced" => Self::EnsureReduced,
            "unreduced" => Self::Unreduced,
            "println" => Self::Println,
            "prn" => Self::Prn,
            _ => Self::Arithmetic(IntegerBinary::named(name)?),
        })
    }

    pub(super) fn requires_dispatch(self) -> bool {
        matches!(
            self,
            Self::Reduce
                | Self::ReduceKv
                | Self::Every
                | Self::Map
                | Self::Keep
                | Self::Apply
                | Self::Complement
                | Self::LazySeq
                | Self::Concat
                | Self::Cons
                | Self::Sequence
                | Self::SequenceSink(_)
        )
    }

    pub(super) fn consumes_lazy(self) -> bool {
        matches!(
            self,
            Self::Count
                | Self::First
                | Self::Second
                | Self::Seq
                | Self::Rest
                | Self::Last
                | Self::ButLast
                | Self::Next
                | Self::Nnext
                | Self::IsEmpty
        )
    }

    pub(super) fn writes_state(self) -> bool {
        matches!(
            self,
            Self::Transient | Self::AssocMut | Self::Persistent | Self::Volatile | Self::Vreset
        )
    }

    pub(super) fn uses_state(self) -> bool {
        self.writes_state()
            || self.consumes_lazy()
            || matches!(self, Self::Get | Self::Find | Self::Deref)
    }

    pub(super) fn apply_with_state(
        self,
        args: &[Value],
        output: &mut dyn Write,
        engine: &mut Engine,
    ) -> Result<Value, String> {
        match (self, args) {
            (Self::Volatile, [value]) => engine.volatiles.create(value.clone()),
            (Self::Volatile, _) => Err(arity("volatile!", args.len())),
            (Self::Deref, [Value::Volatile(id)]) => Ok(engine.volatiles.get(*id).clone()),
            (Self::Deref, [_]) => Err("Parenox deref requires a volatile".into()),
            (Self::Deref, [_, _, _]) => Err("Parenox timed deref is unsupported".into()),
            (Self::Deref, _) => Err(arity("deref", args.len())),
            (Self::Vreset, [Value::Volatile(id), value]) => Ok(engine.volatiles.reset(*id, value)),
            (Self::Vreset, [_, _]) => Err("Parenox vreset! requires a volatile".into()),
            (Self::Vreset, _) => Err(arity("vreset!", args.len())),
            (Self::Transient, [Value::Map(map)]) => {
                engine.transients.create(map).map(Value::TransientMap)
            }
            (Self::Transient, [_]) => Err("Parenox transient supports maps only".into()),
            (Self::Transient, _) => Err(arity("transient", args.len())),
            (Self::AssocMut, [Value::TransientMap(id), pairs @ ..]) if pairs.len() >= 2 => {
                engine.transients.assoc(*id, pairs)?;
                Ok(Value::TransientMap(*id))
            }
            (Self::AssocMut, _) if args.len() < 3 => Err(arity("assoc!", args.len())),
            (Self::AssocMut, _) => Err("Parenox assoc! requires a transient map".into()),
            (Self::Persistent, [Value::TransientMap(id)]) => engine.transients.persistent(*id),
            (Self::Persistent, [_]) => Err("Parenox persistent! requires a transient map".into()),
            (Self::Persistent, _) => Err(arity("persistent!", args.len())),
            (Self::Count, [Value::TransientMap(id)]) => engine
                .transients
                .count(*id)
                .map(|count| Value::Integer(count as i64)),
            (Self::Get, [Value::TransientMap(id), key, fallback @ ..]) if fallback.len() <= 1 => {
                Ok(engine
                    .transients
                    .get(*id, key)?
                    .or_else(|| fallback.first())
                    .cloned()
                    .unwrap_or(Value::Nil))
            }
            (Self::Find, [Value::TransientMap(id), key]) => {
                found_entry(key, engine.transients.get(*id, key)?)
            }
            _ => self.apply(args, output),
        }
    }

    pub(super) fn check_inline_arity(self, count: usize) -> Result<(), String> {
        let (name, expected) = match self {
            Self::Inc => ("inc", 1),
            Self::Count => ("count", 1),
            Self::IsNegative => ("neg?", 1),
            Self::IsPositive => ("pos?", 1),
            Self::Compare => ("compare", 2),
            _ => return Ok(()),
        };
        if count == expected {
            Ok(())
        } else {
            Err(arity(name, count))
        }
    }

    pub(super) fn apply(self, args: &[Value], output: &mut dyn Write) -> Result<Value, String> {
        match self {
            Self::Arithmetic(operation) => operation.apply(args).map(Value::Integer),
            Self::Less => {
                if args.is_empty() {
                    return Err(arity("<", 0));
                }
                for pair in args.windows(2) {
                    if integer(&pair[0])? >= integer(&pair[1])? {
                        return Ok(Value::Bool(false));
                    }
                }
                Ok(Value::Bool(true))
            }
            Self::Compare => match args {
                [left, right] => comparison::compare(left, right),
                _ => Err(arity("compare", args.len())),
            },
            Self::Equal | Self::NotEqual => {
                let negated = matches!(self, Self::NotEqual);
                if args.is_empty() {
                    return Err(arity(if negated { "not=" } else { "=" }, 0));
                }
                for pair in args.windows(2) {
                    if !equality::equivalent(&pair[0], &pair[1])? {
                        return Ok(Value::Bool(negated));
                    }
                }
                Ok(Value::Bool(!negated))
            }
            Self::Not => match args {
                [value] => Ok(Value::Bool(!value.truthy())),
                _ => Err(arity("not", args.len())),
            },
            Self::Identity => match args {
                [value] => Ok(value.clone()),
                _ => Err(arity("identity", args.len())),
            },
            Self::IsNil => match args {
                [value] => Ok(Value::Bool(matches!(value, Value::Nil))),
                _ => Err(arity("nil?", args.len())),
            },
            Self::IsInstance => match args {
                [Value::Class(class), value] => Ok(Value::Bool(class.accepts(value))),
                [_, _] => Err(
                    "Parenox instance? requires a supported Java class as its first argument"
                        .into(),
                ),
                _ => Err(arity("instance?", args.len())),
            },
            Self::IsZero => match args {
                [value] => Ok(Value::Bool(integer(value)? == 0)),
                _ => Err(arity("zero?", args.len())),
            },
            Self::IsNegative => match args {
                [value] => Ok(Value::Bool(integer(value)? < 0)),
                _ => Err(arity("neg?", args.len())),
            },
            Self::IsPositive => match args {
                [value] => Ok(Value::Bool(integer(value)? > 0)),
                _ => Err(arity("pos?", args.len())),
            },
            Self::IsMap => match args {
                [value] => Ok(Value::Bool(matches!(value, Value::Map(_)))),
                _ => Err(arity("map?", args.len())),
            },
            Self::IsRecord => match args {
                // The native runtime cannot construct records; its maps and
                // map entries are not records on the JVM either.
                [_] => Ok(Value::Bool(false)),
                _ => Err(arity("record?", args.len())),
            },
            Self::Inc => match args {
                [value] => integer(value)?
                    .checked_add(1)
                    .map(Value::Integer)
                    .ok_or_else(overflow),
                _ => Err(arity("inc", args.len())),
            },
            Self::Str => {
                let mut text = String::new();
                for value in args {
                    value.check_printable()?;
                    text.push_str(&value.text());
                }
                Ok(Value::String(text.into()))
            }
            Self::Keyword => match args {
                [value @ Value::Keyword { .. }] => Ok(value.clone()),
                [Value::String(name) | Value::Symbol(name)] => Ok(Value::keyword(name)),
                [_] => Ok(Value::Nil),
                [Value::Nil, Value::String(name)] => Ok(Value::keyword_parts(None, name)),
                [Value::String(namespace), Value::String(name)] => {
                    Ok(Value::keyword_parts(Some(namespace), name))
                }
                [_, _] => Err("keyword requires a string namespace and name".into()),
                _ => Err(arity("keyword", args.len())),
            },
            Self::Count => {
                let count = match args {
                    [Value::Nil] => 0,
                    [Value::String(text)] => text.encode_utf16().count(),
                    [Value::Vector(values) | Value::List(values) | Value::MapEntry(values)] => {
                        values.items().len()
                    }
                    [Value::Map(entries)] => entries.items().len(),
                    [Value::Queue(queue)] => queue.items().len(),
                    [_] => {
                        return Err(
                            "Parenox count supports nil, strings, vectors, lists, maps and queues"
                                .into(),
                        );
                    }
                    _ => return Err(arity("count", args.len())),
                };
                Ok(Value::Integer(count as i64))
            }
            Self::First | Self::Second => {
                let (name, index) = if self == Self::First {
                    ("first", 0)
                } else {
                    ("second", 1)
                };
                match args {
                    [Value::Nil] => Ok(Value::Nil),
                    [Value::Vector(values) | Value::List(values) | Value::MapEntry(values)] => {
                        Ok(values.items().get(index).cloned().unwrap_or(Value::Nil))
                    }
                    [Value::Queue(queue)] => {
                        Ok(queue.items().get(index).cloned().unwrap_or(Value::Nil))
                    }
                    [Value::Map(map)] => collection_ops::map_entry_at(map, index),
                    [_] => Err(format!(
                        "Parenox {name} supports nil, vectors and lists, as well as maps and queues"
                    )),
                    _ => Err(arity(name, args.len())),
                }
            }
            Self::Seq | Self::Rest | Self::Next | Self::Nnext => {
                let (name, skip) = match self {
                    Self::Seq => ("seq", 0),
                    Self::Rest => ("rest", 1),
                    Self::Next => ("next", 1),
                    Self::Nnext => ("nnext", 2),
                    _ => unreachable!("sequence operation"),
                };
                let suffix = match args {
                    [Value::Nil] => Value::Nil,
                    [Value::List(items) | Value::Vector(items) | Value::MapEntry(items)] => {
                        items.nonempty_suffix(skip).map_or(Value::Nil, Value::List)
                    }
                    [Value::Queue(queue)] => queue.seq(skip).unwrap_or(Value::Nil),
                    [Value::Map(map)] => collection_ops::map_seq(map, skip)?,
                    [_] => {
                        return Err(format!(
                            "Parenox {name} supports nil, lists and vectors, as well as maps and queues"
                        ));
                    }
                    _ => return Err(arity(name, args.len())),
                };
                if self == Self::Rest && matches!(suffix, Value::Nil) {
                    Ok(Value::list(Vec::new()).expect("empty list fits"))
                } else {
                    Ok(suffix)
                }
            }
            Self::Last => match args {
                [value] => collection_ops::last(value),
                _ => Err(arity("last", args.len())),
            },
            Self::ButLast => match args {
                [value] => collection_ops::butlast(value),
                _ => Err(arity("butlast", args.len())),
            },
            Self::IsEmpty => {
                let empty = match args {
                    [Value::Nil] => true,
                    [Value::List(items) | Value::Vector(items) | Value::MapEntry(items)] => {
                        items.items().is_empty()
                    }
                    [Value::Map(items)] => items.items().is_empty(),
                    [Value::Queue(queue)] => queue.items().is_empty(),
                    [_] => {
                        return Err(
                            "Parenox empty? supports nil, lists, vectors, maps and queues".into(),
                        );
                    }
                    _ => return Err(arity("empty?", args.len())),
                };
                Ok(Value::Bool(empty))
            }
            Self::Empty => match args {
                [value] => collection_ops::empty(value),
                _ => Err(arity("empty", args.len())),
            },
            Self::Into => match args {
                [] => Ok(Value::vector(Vec::new()).expect("empty vector fits")),
                [target] => Ok(target.clone()),
                [target, source] => collection_ops::into(target, source),
                [_, _, _] => Err("Parenox into does not support transducers".into()),
                _ => Err(arity("into", args.len())),
            },
            Self::Conj => match args {
                [] => Ok(Value::vector(Vec::new()).expect("empty vector fits")),
                [target] => Ok(target.clone()),
                [target, items @ ..] => collection_ops::conj(target, items),
            },
            Self::Peek => match args {
                [target] => collection_ops::peek(target),
                _ => Err(arity("peek", args.len())),
            },
            Self::Pop => match args {
                [target] => collection_ops::pop(target),
                _ => Err(arity("pop", args.len())),
            },
            Self::Get => match args {
                [collection, key, fallback @ ..] if fallback.len() <= 1 => {
                    Ok(lookup::get(collection, key)?
                        .or_else(|| fallback.first())
                        .cloned()
                        .unwrap_or(Value::Nil))
                }
                _ => Err(arity("get", args.len())),
            },
            Self::GetIn => match args {
                [collection, path, fallback @ ..] if fallback.len() <= 1 => {
                    Ok(lookup::get_in(collection, path)?
                        .or_else(|| fallback.first())
                        .cloned()
                        .unwrap_or(Value::Nil))
                }
                _ => Err(arity("get-in", args.len())),
            },
            Self::Find => match args {
                [collection, key] => found_entry(key, lookup::find(collection, key)?),
                _ => Err(arity("find", args.len())),
            },
            Self::Key | Self::Val => {
                let (name, index) = if self == Self::Key {
                    ("key", 0)
                } else {
                    ("val", 1)
                };
                match args {
                    [Value::MapEntry(items)] => Ok(items.items()[index].clone()),
                    [_] => Err(format!("Parenox {name} requires a map entry")),
                    _ => Err(arity(name, args.len())),
                }
            }
            Self::MapEntry => match args {
                [key, value] => make_entry(key, value),
                _ => Err(arity("clojure.lang.MapEntry.", args.len())),
            },
            Self::Contains => match args {
                [collection, key] => lookup::contains(collection, key).map(Value::Bool),
                _ => Err(arity("contains?", args.len())),
            },
            Self::Assoc => match args {
                [collection, pairs @ ..] if pairs.len() >= 2 => update::assoc(collection, pairs),
                _ => Err(arity("assoc", args.len())),
            },
            Self::Dissoc => match args {
                [collection, keys @ ..] => update::dissoc(collection, keys),
                _ => Err(arity("dissoc", args.len())),
            },
            Self::Volatile | Self::Deref | Self::Vreset => {
                unreachable!("volatile operations require session state")
            }
            Self::Transient | Self::AssocMut | Self::Persistent => {
                unreachable!("transient operations require session state")
            }
            Self::Meta => match args {
                [value] => value.meta(),
                _ => Err(arity("meta", args.len())),
            },
            Self::WithMeta => match args {
                [value, metadata] => value.with_meta(metadata),
                _ => Err(arity("with-meta", args.len())),
            },
            Self::Reduce
            | Self::ReduceKv
            | Self::Every
            | Self::Map
            | Self::Keep
            | Self::Apply
            | Self::Complement
            | Self::LazySeq
            | Self::Concat
            | Self::Cons
            | Self::Sequence
            | Self::SequenceSink(_) => {
                unreachable!("builtin requires VM dispatch")
            }
            Self::Vector => Value::vector(args.to_vec())
                .ok_or_else(|| "Parenox value nesting limit exceeded".into()),
            Self::Reduced | Self::EnsureReduced => match args {
                [value] if self == Self::EnsureReduced && value.is_reduced() => Ok(value.clone()),
                [value] => Value::reduced(value.clone())
                    .ok_or_else(|| "Parenox value nesting limit exceeded".into()),
                _ if self == Self::EnsureReduced => Err(arity("ensure-reduced", args.len())),
                _ => Err(arity("reduced", args.len())),
            },
            Self::IsReduced => match args {
                [value] => Ok(Value::Bool(value.is_reduced())),
                _ => Err(arity("reduced?", args.len())),
            },
            Self::Unreduced => match args {
                [value] => Ok(value.clone().unreduced()),
                _ => Err(arity("unreduced", args.len())),
            },
            Self::Println | Self::Prn => {
                for value in args {
                    value.check_printable()?;
                }
                print_line(output, args, matches!(self, Self::Prn))
                    .map_err(|error| format!("write Clojure output: {error}"))?;
                Ok(Value::Nil)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IntegerBinary {
    Add,
    Subtract,
    Multiply,
}

impl IntegerBinary {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "+" => Self::Add,
            "-" => Self::Subtract,
            "*" => Self::Multiply,
            _ => return None,
        })
    }

    pub(super) fn checked(self, left: i64, right: i64) -> Option<i64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
        }
    }

    fn apply(self, args: &[Value]) -> Result<i64, String> {
        let (initial, operands) = match self {
            Self::Add => (0, args),
            Self::Multiply => (1, args),
            Self::Subtract => match args {
                [] => return Err(arity("-", 0)),
                [value] => return integer(value)?.checked_neg().ok_or_else(overflow),
                [value, rest @ ..] => (integer(value)?, rest),
            },
        };
        operands.iter().try_fold(initial, |left, right| {
            self.checked(left, integer(right)?).ok_or_else(overflow)
        })
    }
}

fn integer(value: &Value) -> Result<i64, String> {
    if let Value::Integer(value) = value {
        Ok(*value)
    } else {
        Err(format!("Expected Long, got {value}"))
    }
}

pub(super) fn overflow() -> String {
    "long overflow".into()
}

fn make_entry(key: &Value, value: &Value) -> Result<Value, String> {
    Value::map_entry(key.clone(), value.clone())
        .ok_or_else(|| "Parenox value nesting limit exceeded".into())
}

fn found_entry(key: &Value, value: Option<&Value>) -> Result<Value, String> {
    value.map_or(Ok(Value::Nil), |value| make_entry(key, value))
}

fn arity(name: &str, count: usize) -> String {
    format!("Wrong number of args ({count}) passed to: {name}")
}

fn print_line(output: &mut dyn Write, args: &[Value], readable: bool) -> std::io::Result<()> {
    for (index, arg) in args.iter().enumerate() {
        if index != 0 {
            output.write_all(b" ")?;
        }
        write!(output, "{}", arg.display(readable))?;
    }
    writeln!(output)
}
