//! Value flow through generated record factories.
use super::{
    CallArguments, Checker, Env, Form, Signature, Span, Type, Value, call_returns,
    sequences::definitely_not_seqable,
};
use crate::types::{ExtraFields, Field, MapType, RecordFactoryInput};
use crate::{ContractOrigin, Diagnostic};

impl Checker<'_> {
    pub(super) fn record_factory(
        &mut self,
        fields: &[String],
        input: RecordFactoryInput,
        factory: &Value,
        call: CallArguments<'_>,
        span: Span,
    ) -> Value {
        let args = call.values;
        let origin = factory.contract.as_ref();
        let count = match input {
            RecordFactoryInput::Positional => fields.len(),
            RecordFactoryInput::Map { .. } => 1,
        };
        if args.len() != count {
            let mut diagnostic = Diagnostic::new(
                "PNX2554",
                span,
                format!(
                    "Record factory expects {} arguments, got {}",
                    count,
                    args.len()
                ),
            );
            diagnostic.contract = origin.map(|origin| origin.as_ref().clone());
            self.diagnostics.push(diagnostic);
            self.arity_error();
            return Value::new(Type::Never);
        }

        let shape = match input {
            RecordFactoryInput::Positional => record_shape(fields, args),
            RecordFactoryInput::Map { stock_conversion } => self.record_from_map(
                fields,
                &args[0],
                call.form_at(0),
                stock_conversion,
                origin.map(|origin| origin.as_ref()),
            ),
        };
        if self.type_query.is_some() {
            let signature = Signature {
                args: vec![Type::Any; count],
                rest: None,
                ret: shape.clone(),
                parameters: None,
                nil_preserving: false,
            };
            self.observe_call(span, call, &signature, &signature, origin);
        }
        Value::new(shape)
    }

    pub(super) fn jvm_record_constructor(
        &mut self,
        class: &str,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        let factory = self.model.local_record_factory(class, span.start.offset)?;
        let Type::RecordFactory {
            fields,
            input: RecordFactoryInput::Positional,
        } = &factory.ty
        else {
            return None;
        };
        let count = fields.len();
        if ![count, count + 2, count + 4].contains(&forms.len()) {
            self.eval_args(forms, env, false).for_each(drop);
            let mut diagnostic = Diagnostic::new(
                "PNX2554",
                span,
                format!(
                    "Record class {class} has constructors with {count}, {} or {} arguments, got {}",
                    count + 2,
                    count + 4,
                    forms.len()
                ),
            );
            diagnostic.contract = factory.contract.as_deref().cloned();
            self.diagnostics.push(diagnostic);
            return Some(Value::new(Type::Never));
        }
        let args: Vec<_> = self.eval_args(forms, env, true).collect();
        Some(if !call_returns(&args) {
            Value::new(Type::Never)
        } else if args.len() == count {
            Value::new(record_shape(fields, &args))
        } else {
            self.unchecked_form(
                span,
                "Record constructor metadata and extension arguments are unchecked",
            )
        })
    }

    fn record_from_map(
        &mut self,
        fields: &[String],
        (input, span): &(Value, Span),
        written: Option<&Form>,
        stock_conversion: bool,
        origin: Option<&ContractOrigin>,
    ) -> Type {
        let mut map = match &input.known {
            Type::Map(map) if input.is_literal_map() && map.extra == ExtraFields::Closed => {
                map.clone()
            }
            _ if stock_conversion
                && let Some(converted) =
                    self.map_from_fixed_entries(input, *span, written, origin) =>
            {
                match converted.known {
                    Type::Map(map) => map,
                    ty => return ty,
                }
            }
            ty if stock_conversion && definitely_not_seqable(ty) => {
                self.illegal_argument();
                let mut diagnostic = Diagnostic::type_mismatch(
                    *span,
                    "Argument of map record factory",
                    "Map, Nil or a source of map entries".into(),
                    input.ty.to_string(),
                );
                diagnostic.contract = origin.cloned();
                self.diagnostics.push(diagnostic);
                return Type::Never;
            }
            _ => {
                let mut diagnostic = Diagnostic::analysis_gap(
                    "PNX9001",
                    *span,
                    if stock_conversion {
                        "Cannot verify the map record factory's input shape"
                    } else {
                        "An explicit root write to clojure.core/into leaves record entry conversion unchecked"
                    },
                );
                diagnostic.contract = origin.cloned();
                self.diagnostics.push(diagnostic);
                return Type::Unknown;
            }
        };
        for key in fields {
            map.fields
                .entry(Type::Key(key.clone()))
                .or_insert_with(|| Field::new(Type::Nil, true));
        }
        Type::Map(map)
    }
}

fn record_shape(fields: &[String], args: &[(Value, Span)]) -> Type {
    Type::Map(MapType {
        fields: fields
            .iter()
            .zip(args)
            .map(|(key, (value, _))| {
                (
                    Type::Key(key.clone()),
                    Field::new(value.known.clone(), true),
                )
            })
            .collect(),
        extra: ExtraFields::Closed,
    })
}
