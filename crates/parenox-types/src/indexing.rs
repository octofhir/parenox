//! Positions for the modeled Clojure indexed collections.
use super::{IntegerClass, IntegerRange, LengthBounds, Type};

pub enum IndexedItem<'a> {
    Present(&'a Type),
    PresentChar(char),
    Optional(&'a Type),
    Absent(Option<usize>),
}

pub enum IndexedRange {
    Present(Type),
    Optional(Type),
    Absent,
}

impl IndexedItem<'_> {
    fn with_bounds(self, position: Option<usize>, bounds: LengthBounds) -> Self {
        match (position, self) {
            (Some(index), Self::Optional(element)) if index < bounds.min => Self::Present(element),
            (Some(index), _) if bounds.max.is_some_and(|max| index >= max) => {
                Self::Absent((bounds.max == Some(bounds.min)).then_some(bounds.min))
            }
            (_, item) => item,
        }
    }
}

impl Type {
    pub fn vector_range(&self, min: i32, max: i32) -> Option<IndexedRange> {
        let mut shape = self;
        while let Self::BoundedCollection(collection, _) = shape {
            shape = collection;
        }
        let positions = match shape {
            Self::Tuple(items) => Some(items.as_ref()),
            Self::MapEntry(items) => Some(items.as_slice()),
            Self::Vector(_) => None,
            _ => return None,
        };
        let bounds = self.length_bounds();
        let limit = positions.map_or(i32::MAX as usize, <[Self]>::len);
        let maximum = bounds.max.unwrap_or(limit).min(limit);
        let first = min.max(0) as usize;
        let Ok(last) = usize::try_from(max) else {
            return Some(IndexedRange::Absent);
        };
        if first >= maximum || first > last {
            return Some(IndexedRange::Absent);
        }
        let item = match shape {
            Self::Vector(element) => element.as_ref().clone(),
            _ => Self::union(
                positions?
                    .get(first..=last.min(maximum - 1))?
                    .iter()
                    .cloned(),
            ),
        };
        Some(if min >= 0 && last < bounds.min.min(maximum) {
            IndexedRange::Present(item)
        } else {
            IndexedRange::Optional(item)
        })
    }

    pub fn is_vector_lookup_key(&self) -> bool {
        match self {
            Self::Union(parts) => parts.iter().all(Self::is_vector_lookup_key),
            ty => ty.is_lookup_key(true) || ty.integer_i32_bounds().is_some(),
        }
    }

    pub fn vector_lookup_range(&self, key: &Type) -> Option<IndexedRange> {
        let (min, max) = key.integer_i32_bounds()?;
        Some(match self.vector_range(min, max)? {
            IndexedRange::Present(item) if key.may_be_byte_or_short() => {
                IndexedRange::Optional(item)
            }
            range => range,
        })
    }

    /// The position when an associative operation accepts this numeric class.
    pub fn associative_index(&self) -> Option<i32> {
        match self {
            Self::Integer(index) => Some(*index),
            Self::Integral(_) if self.is_lookup_key(true) => {
                self.exact_long_value().map(|value| value as i32)
            }
            _ => None,
        }
    }

    /// Possible positions after ordinary vector lookup converts an integer key to int.
    pub fn associative_index_bounds(&self) -> Option<(i32, i32)> {
        if let Self::Parameter(parameter) = self {
            return parameter.upper.as_ref()?.associative_index_bounds();
        }
        self.associative_index()
            .map(|index| (index, index))
            .or_else(|| self.integer_i32_bounds())
            .or_else(|| {
                let range = self.integer_type()?.range;
                (self.has_stable_integer_conversion()
                    && matches!(range, IntegerRange::Any | IntegerRange::OutsideInt32))
                .then_some((i32::MIN, i32::MAX))
            })
    }

    pub fn is_stable_vector_key(&self) -> bool {
        match self {
            Self::Nil => true,
            Self::Union(parts) => parts.iter().all(Self::is_stable_vector_key),
            ty => ty.has_stable_integer_conversion() && ty.associative_index_bounds().is_some(),
        }
    }

    /// Vectors reject Byte and Short keys even when their value fits an index.
    pub fn may_be_byte_or_short(&self) -> bool {
        if let Self::Parameter(parameter) = self {
            return parameter
                .upper
                .as_ref()
                .is_some_and(Self::may_be_byte_or_short);
        }
        self.integer_type().is_some_and(|integer| {
            matches!(integer.class, IntegerClass::Any | IntegerClass::Fixed)
                && self
                    .integer_i32_bounds()
                    .map_or(integer.range == IntegerRange::Any, |(min, max)| {
                        min <= i32::from(i16::MAX) && max >= i32::from(i16::MIN)
                    })
        })
    }

    pub fn sequential_item(&self, index: usize) -> Option<Type> {
        match self {
            Type::Nil | Type::Unknown | Type::Never => Some(self.clone()),
            Type::Union(parts) => parts
                .iter()
                .map(|part| part.sequential_item(index))
                .collect::<Option<Vec<_>>>()
                .map(Type::union),
            _ => match self.nth_item(i32::try_from(index).ok()?)? {
                IndexedItem::Present(item) => Some(item.clone()),
                IndexedItem::PresentChar(value) => Some(Type::Char(value)),
                IndexedItem::Optional(item) => Some(item.clone().nilable()),
                IndexedItem::Absent(_) => Some(Type::Nil),
            },
        }
    }

    pub fn nth_item(&self, index: i32) -> Option<IndexedItem<'_>> {
        match self {
            Type::Seq(element) | Type::List(element) => Some(match index {
                0 => IndexedItem::Present(element),
                1.. => IndexedItem::Optional(element),
                _ => IndexedItem::Absent(None),
            }),
            Type::SeqTuple(items) | Type::ListTuple(items) => {
                Some(fixed_item(items, usize::try_from(index).ok()))
            }
            Type::BoundedCollection(collection, bounds) => Some(
                collection
                    .nth_item(index)?
                    .with_bounds(usize::try_from(index).ok(), *bounds),
            ),
            _ => self.indexed_item(index),
        }
    }

    pub fn indexed_item(&self, index: i32) -> Option<IndexedItem<'_>> {
        if let Type::Parameter(parameter) = self {
            return parameter.upper.as_ref()?.indexed_item(index);
        }
        let position = usize::try_from(index).ok();
        let fixed = match self {
            Type::Tuple(items) => items.as_ref(),
            Type::MapEntry(items) => items.as_ref(),
            Type::Vector(element) if **element == Type::Never => &[],
            Type::Vector(element) => {
                return Some(match position {
                    Some(_) => IndexedItem::Optional(element),
                    None => IndexedItem::Absent(None),
                });
            }
            Type::BoundedCollection(collection, bounds) => {
                return Some(
                    collection
                        .indexed_item(index)?
                        .with_bounds(position, *bounds),
                );
            }
            Type::Str(text) => {
                let mut length = 0;
                for (index, unit) in text.encode_utf16().enumerate() {
                    if position == Some(index) {
                        return Some(char::from_u32(u32::from(unit)).map_or(
                            IndexedItem::Present(&Type::Character),
                            IndexedItem::PresentChar,
                        ));
                    }
                    length = index + 1;
                }
                return Some(IndexedItem::Absent(Some(length)));
            }
            Type::String => {
                return Some(match position {
                    Some(_) => IndexedItem::Optional(&Type::Character),
                    None => IndexedItem::Absent(None),
                });
            }
            _ => return None,
        };
        Some(fixed_item(fixed, position))
    }
}

fn fixed_item(items: &[Type], index: Option<usize>) -> IndexedItem<'_> {
    match index.and_then(|index| items.get(index)) {
        Some(item) => IndexedItem::Present(item),
        None => IndexedItem::Absent(Some(items.len())),
    }
}
