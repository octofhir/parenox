//! Build the same four entry points as clojure.core/complement.
use std::sync::Arc;

use super::{
    Arity, Builtin, CallSite, Closure, Function, Instruction, MAX_NESTING_DEPTH, Method, Op, Slot,
    Value, nesting_limit,
};

pub(super) fn create(args: Vec<Value>, site: &CallSite<'_>) -> Result<Value, String> {
    let count = args.len();
    let [predicate] = <[Value; 1]>::try_from(args)
        .map_err(|_| format!("Wrong number of args ({count}) passed to: complement"))?;
    let depth = predicate.depth() + 1;
    if depth > MAX_NESTING_DEPTH {
        return Err(nesting_limit());
    }

    let mut code = Vec::new();
    let [first, one, two, rest] = [
        Arity::Fixed(0),
        Arity::Fixed(1),
        Arity::Fixed(2),
        Arity::Variadic(2),
    ]
    .map(|arity| {
        let entry = code.len();
        let mut emit = |op| {
            code.push(Instruction {
                op,
                span: site.span,
            });
        };
        let spread = matches!(arity, Arity::Variadic(_));
        if spread {
            emit(Op::Constant(Value::Builtin(Builtin::Apply)));
        }
        emit(Op::Load(Slot::Capture(0)));
        for index in 0..arity.slots() {
            emit(Op::Load(Slot::Local(index)));
        }
        emit(Op::Call {
            count: arity.slots() + usize::from(spread),
            name: Some("complement predicate".into()),
            head: site.head,
        });
        emit(Op::Builtin(Builtin::Not, 1));
        emit(Op::Return);
        Method { arity, entry }
    });

    Ok(Value::Closure(Arc::new(Closure {
        function: Arc::new(Function {
            name: "complement".into(),
            path: site.path.into(),
            first,
            overloads: vec![one, two, rest],
            code,
        }),
        captures: super::Captures::Lexical(vec![predicate]),
        depth,
    })))
}
