//! Core functions supported by the Parenox evaluator.
use std::io::Write;

use super::{Engine, Value, equality, lookup, update};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Builtin {
    Arithmetic(IntegerBinary),
    Less,
    Equal,
    NotEqual,
    Not,
    IsNil,
    IsInstance,
    Inc,
    Str,
    Keyword,
    Count,
    First,
    Second,
    Seq,
    Next,
    Nnext,
    IsEmpty,
    Get,
    GetIn,
    Contains,
    Assoc,
    Dissoc,
    Transient,
    AssocMut,
    Persistent,
    Reduce,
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
            "=" => Self::Equal,
            "not=" => Self::NotEqual,
            "not" => Self::Not,
            "nil?" => Self::IsNil,
            "instance?" => Self::IsInstance,
            "inc" => Self::Inc,
            "str" => Self::Str,
            "keyword" => Self::Keyword,
            "count" => Self::Count,
            "first" => Self::First,
            "second" => Self::Second,
            "seq" => Self::Seq,
            "next" => Self::Next,
            "nnext" => Self::Nnext,
            "empty?" => Self::IsEmpty,
            "get" => Self::Get,
            "get-in" => Self::GetIn,
            "contains?" => Self::Contains,
            "assoc" => Self::Assoc,
            "dissoc" => Self::Dissoc,
            "transient" => Self::Transient,
            "assoc!" => Self::AssocMut,
            "persistent!" => Self::Persistent,
            "reduce" => Self::Reduce,
            "reduced" => Self::Reduced,
            "reduced?" => Self::IsReduced,
            "ensure-reduced" => Self::EnsureReduced,
            "unreduced" => Self::Unreduced,
            "println" => Self::Println,
            "prn" => Self::Prn,
            _ => Self::Arithmetic(IntegerBinary::named(name)?),
        })
    }

    pub(super) fn writes_state(self) -> bool {
        matches!(self, Self::Transient | Self::AssocMut | Self::Persistent)
    }

    pub(super) fn uses_state(self) -> bool {
        self.writes_state() || matches!(self, Self::Count | Self::Get)
    }

    pub(super) fn apply_with_state(
        self,
        args: &[Value],
        output: &mut dyn Write,
        engine: &mut Engine,
    ) -> Result<Value, String> {
        match (self, args) {
            (Self::Transient, [Value::Map(map)]) => engine
                .transients
                .create(map.items())
                .map(Value::TransientMap),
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
            _ => self.apply(args, output),
        }
    }

    pub(super) fn check_inline_arity(self, count: usize) -> Result<(), String> {
        if count != 1 {
            match self {
                Self::Inc => return Err(arity("inc", count)),
                Self::Count => return Err(arity("count", count)),
                _ => {}
            }
        }
        Ok(())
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
            Self::Equal | Self::NotEqual => {
                let negated = matches!(self, Self::NotEqual);
                if args.is_empty() {
                    return Err(arity(if negated { "not=" } else { "=" }, 0));
                }
                let same = args
                    .windows(2)
                    .all(|pair| equality::equivalent(&pair[0], &pair[1]));
                Ok(Value::Bool(same != negated))
            }
            Self::Not => match args {
                [value] => Ok(Value::Bool(!value.truthy())),
                _ => Err(arity("not", args.len())),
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
                    [Value::Vector(values) | Value::List(values)] => values.items().len(),
                    [Value::Map(entries)] => entries.items().len(),
                    [_] => {
                        return Err(
                            "Parenox count supports nil, strings, vectors, lists and maps".into(),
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
                    [Value::Vector(values) | Value::List(values)] => {
                        Ok(values.items().get(index).cloned().unwrap_or(Value::Nil))
                    }
                    [_] => Err(format!("Parenox {name} supports nil, vectors and lists")),
                    _ => Err(arity(name, args.len())),
                }
            }
            Self::Seq | Self::Next | Self::Nnext => {
                let (name, skip) = match self {
                    Self::Seq => ("seq", 0),
                    Self::Next => ("next", 1),
                    Self::Nnext => ("nnext", 2),
                    _ => unreachable!("sequence operation"),
                };
                match args {
                    [Value::Nil] => Ok(Value::Nil),
                    [Value::List(items) | Value::Vector(items)] => {
                        Ok(items.nonempty_suffix(skip).map_or(Value::Nil, Value::List))
                    }
                    [_] => Err(format!("Parenox {name} supports nil, lists and vectors")),
                    _ => Err(arity(name, args.len())),
                }
            }
            Self::IsEmpty => {
                let empty = match args {
                    [Value::Nil] => true,
                    [Value::List(items) | Value::Vector(items)] => items.items().is_empty(),
                    [Value::Map(items)] => items.items().is_empty(),
                    [_] => {
                        return Err("Parenox empty? supports nil, lists, vectors and maps".into());
                    }
                    _ => return Err(arity("empty?", args.len())),
                };
                Ok(Value::Bool(empty))
            }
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
            Self::Transient | Self::AssocMut | Self::Persistent => {
                unreachable!("transient operations require session state")
            }
            Self::Reduce => unreachable!("reduce invokes its reducer in the VM"),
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
