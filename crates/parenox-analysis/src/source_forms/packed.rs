//! Temporary compact storage between reading a file and building its model.
use crate::reader::{AnonymousFunction, Form, Kind, Position, Span, SymbolicNumber};

pub(super) struct PackedForms(Box<[u8]>);

impl PackedForms {
    pub(super) fn new(forms: &[Form], source_bytes: usize) -> Self {
        let mut writer = Writer(Vec::with_capacity(source_bytes));
        writer.forms(forms);
        Self(writer.0.into_boxed_slice())
    }

    pub(super) fn unpack(&self) -> Box<[Form]> {
        Reader(&self.0).forms().into_boxed_slice()
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn number(&mut self, mut number: usize) {
        while number >= 128 {
            self.0.push(0x80 | (number & 0x7f) as u8);
            number >>= 7;
        }
        self.0.push(number as u8);
    }

    fn position(&mut self, position: Position) {
        self.number(position.offset);
        self.number(position.line());
        self.number(position.column());
    }

    fn string(&mut self, string: &str) {
        self.number(string.len());
        self.0.extend_from_slice(string.as_bytes());
    }

    fn forms(&mut self, forms: &[Form]) {
        self.number(forms.len());
        for form in forms {
            self.form(form);
        }
    }

    fn string_form(&mut self, tag: u8, string: &str) {
        self.0.push(tag);
        self.string(string);
    }

    fn collection(&mut self, tag: u8, forms: &[Form]) {
        self.0.push(tag);
        self.forms(forms);
    }

    fn prefix(&mut self, tag: u8, form: &Form) {
        self.0.push(tag);
        self.form(form);
    }

    fn form(&mut self, form: &Form) {
        self.position(form.span.start);
        self.position(form.span.end);
        match &form.kind {
            Kind::Symbol(text) => self.string_form(b's', text),
            Kind::AnonymousArgument(text) => self.string_form(b'a', text),
            Kind::Keyword(text) => self.string_form(b':', text),
            Kind::String(text) => self.string_form(b'"', text),
            Kind::Utf16String(units) => {
                self.0.push(b'u');
                self.number(units.len());
                for unit in units {
                    self.0.extend_from_slice(&unit.to_le_bytes());
                }
            }
            Kind::Regex {
                captures,
                required_captures,
            } => {
                self.0.push(b'r');
                self.number(captures.map_or(0, |count| usize::from(count) + 1));
                self.number(*required_captures as usize);
            }
            Kind::Character(ch) => {
                self.0.push(b'c');
                self.number(*ch as usize);
            }
            Kind::Number => self.0.push(b'0'),
            Kind::SymbolicNumber(SymbolicNumber::PositiveInfinity) => self.0.push(b'+'),
            Kind::SymbolicNumber(SymbolicNumber::NegativeInfinity) => self.0.push(b'-'),
            Kind::SymbolicNumber(SymbolicNumber::NaN) => self.0.push(b'?'),
            Kind::Bool(true) => self.0.push(b't'),
            Kind::Bool(false) => self.0.push(b'f'),
            Kind::Nil => self.0.push(b'n'),
            Kind::List(forms) => self.collection(b'(', forms),
            Kind::Vector(forms) => self.collection(b'[', forms),
            Kind::Map(forms) => self.collection(b'{', forms),
            Kind::Set(forms) => self.collection(b'#', forms),
            Kind::AnonymousFunction(function) => {
                self.0.push(b'F');
                self.number(function.required);
                self.0.push(u8::from(function.variadic));
                self.forms(&function.body);
            }
            Kind::AutoNamespacedMap { alias, entries } => {
                self.0.push(b'M');
                self.0.push(u8::from(alias.is_some()));
                if let Some(alias) = alias {
                    self.string(alias);
                }
                self.forms(entries);
            }
            Kind::Quote(form) => self.prefix(b'q', form),
            Kind::SyntaxQuote(form) => self.prefix(b'Q', form),
            Kind::Unquote {
                splicing: false,
                form,
            } => self.prefix(b'v', form),
            Kind::Unquote {
                splicing: true,
                form,
            } => self.prefix(b'V', form),
            Kind::Metadata(metadata, form) => {
                self.prefix(b'^', metadata);
                self.form(form);
            }
            Kind::Tagged(tag, form) => {
                self.prefix(b'T', tag);
                self.form(form);
            }
            Kind::Conditional {
                splicing: false,
                form,
            } => self.prefix(b'd', form),
            Kind::Conditional {
                splicing: true,
                form,
            } => self.prefix(b'D', form),
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, length: usize) -> &'a [u8] {
        let (bytes, rest) = self.0.split_at(length);
        self.0 = rest;
        bytes
    }

    fn byte(&mut self) -> u8 {
        let (&byte, rest) = self.0.split_first().expect("a packed form byte");
        self.0 = rest;
        byte
    }

    fn number(&mut self) -> usize {
        let mut result = 0;
        for shift in (0..usize::BITS).step_by(7) {
            let byte = self.byte();
            result |= usize::from(byte & 0x7f) << shift;
            if byte < 128 {
                return result;
            }
        }
        unreachable!("invalid packed integer");
    }

    fn position(&mut self) -> Position {
        let offset = self.number();
        let line = self.number();
        Position::new(offset, line, self.number())
    }

    fn string(&mut self) -> String {
        let length = self.number();
        String::from_utf8(self.bytes(length).to_vec()).expect("packed UTF-8 string")
    }

    fn forms(&mut self) -> Vec<Form> {
        let length = self.number();
        (0..length).map(|_| self.form()).collect()
    }

    fn boxed_form(&mut self) -> Box<Form> {
        Box::new(self.form())
    }

    fn form(&mut self) -> Form {
        let span = Span {
            start: self.position(),
            end: self.position(),
        };
        let kind = match self.byte() {
            b's' => Kind::Symbol(self.string()),
            b'a' => Kind::AnonymousArgument(self.string()),
            b':' => Kind::Keyword(self.string()),
            b'"' => Kind::String(self.string()),
            b'u' => {
                let length = self.number();
                Kind::Utf16String(
                    self.bytes(2 * length)
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&unit| u16::from_le_bytes(unit))
                        .collect(),
                )
            }
            b'r' => Kind::Regex {
                captures: self.number().checked_sub(1).map(|count| count as u16),
                required_captures: self.number() as u32,
            },
            b'c' => {
                Kind::Character(char::from_u32(self.number() as u32).expect("packed character"))
            }
            b'0' => Kind::Number,
            b'+' => Kind::SymbolicNumber(SymbolicNumber::PositiveInfinity),
            b'-' => Kind::SymbolicNumber(SymbolicNumber::NegativeInfinity),
            b'?' => Kind::SymbolicNumber(SymbolicNumber::NaN),
            b't' => Kind::Bool(true),
            b'f' => Kind::Bool(false),
            b'n' => Kind::Nil,
            b'(' => Kind::List(self.forms()),
            b'[' => Kind::Vector(self.forms()),
            b'{' => Kind::Map(self.forms()),
            b'#' => Kind::Set(self.forms()),
            b'F' => Kind::AnonymousFunction(Box::new(AnonymousFunction {
                required: self.number(),
                variadic: self.byte() == 1,
                body: self.forms(),
            })),
            b'M' => Kind::AutoNamespacedMap {
                alias: (self.byte() == 1).then(|| Box::new(self.string())),
                entries: self.forms(),
            },
            b'q' => Kind::Quote(self.boxed_form()),
            b'Q' => Kind::SyntaxQuote(self.boxed_form()),
            b'v' => Kind::Unquote {
                splicing: false,
                form: self.boxed_form(),
            },
            b'V' => Kind::Unquote {
                splicing: true,
                form: self.boxed_form(),
            },
            b'^' => Kind::Metadata(self.boxed_form(), self.boxed_form()),
            b'T' => Kind::Tagged(self.boxed_form(), self.boxed_form()),
            b'd' => Kind::Conditional {
                splicing: false,
                form: self.boxed_form(),
            },
            b'D' => Kind::Conditional {
                splicing: true,
                form: self.boxed_form(),
            },
            _ => unreachable!("invalid packed form tag"),
        };
        Form { kind, span }
    }
}

#[cfg(test)]
mod tests {
    use crate::reader::{self, Conditionals};

    use super::PackedForms;

    #[test]
    fn preserves_semantic_forms_and_positions() {
        let source = r#"
          ^:private demo/name
          [nil true false 19 8N 1/2 ##Inf ##-Inf ##NaN \u2603 "точка 💡" "\uD800"]
          {:status :ready :items #{:a :b}} #::demo{:x 1}
          #'demo/name #my.data/value [1 2] #"(a)(?:b)"
          #(list %1 %&)
          '(foo bar)
          `(foo ~x ~@xs)
          [#?(:clj :jvm :cljs :js) #?@(:clj [:jvm])]
        "#;
        let forms = reader::read_with(source, Conditionals::Preserve).unwrap();
        let unpacked = PackedForms::new(&forms, source.len()).unpack();
        assert_eq!(format!("{forms:#?}"), format!("{unpacked:#?}"));
    }
}
