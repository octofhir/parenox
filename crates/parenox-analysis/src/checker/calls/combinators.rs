//! Construction and invocation of core callable combinators.
use super::super::literal_vector_value;
use super::search::{MAX_SEARCH_STEPS, Search};
use super::{Callable, Checker, Env, PreparedCallable, Value};
use crate::reader::{Form, Span};
use crate::types::Type;

#[derive(Clone, Copy)]
pub(super) enum Combiner {
    Comp,
    Juxt,
    EveryPred,
    SomeFn,
}

impl Combiner {
    pub(super) fn resolve(qualified: &str) -> Option<Self> {
        Some(match qualified {
            "clojure.core/comp" => Self::Comp,
            "clojure.core/juxt" => Self::Juxt,
            "clojure.core/every-pred" => Self::EveryPred,
            "clojure.core/some-fn" => Self::SomeFn,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Comp => "comp",
            Self::Juxt => "juxt",
            Self::EveryPred => "every-pred",
            Self::SomeFn => "some-fn",
        }
    }
}

pub(super) struct CombinedCallable<'form, 'model> {
    combiner: Combiner,
    pub(super) stages: Vec<PreparedCallable<'form, 'model>>,
    pub(super) returns: bool,
}

impl<'model> Checker<'model> {
    pub(super) fn prepare_combiner<'form>(
        &mut self,
        combiner: Combiner,
        forms: &'form [Form],
        span: Span,
        env: &Env,
    ) -> PreparedCallable<'form, 'model> {
        let kind = match (combiner, forms) {
            (Combiner::Comp, []) => Callable::Builtin("clojure.core/identity".into()),
            (Combiner::Comp, [target]) => return self.prepare_callable(target, env),
            (_, []) => {
                self.error(
                    "PNX2554",
                    span,
                    format!("{} requires at least one function", combiner.name()),
                );
                self.arity_error();
                Callable::Value(Value::new(Type::Never))
            }
            _ => {
                let mut returns = true;
                let mut stages = Vec::with_capacity(forms.len());
                for stage in forms {
                    let prepared =
                        self.inspect_path(returns, |checker| checker.prepare_callable(stage, env));
                    returns &= prepared.returns();
                    stages.push(prepared);
                }
                Callable::Combined(CombinedCallable {
                    combiner,
                    stages,
                    returns,
                })
            }
        };
        PreparedCallable::new(kind, span)
    }

    pub(super) fn call_combiner(
        &mut self,
        callable: &CombinedCallable<'_, '_>,
        args: Vec<(Value, Span)>,
        call: Span,
        env: &Env,
        mut invoked: bool,
    ) -> Value {
        match callable.combiner {
            Combiner::Comp => {
                let mut stages = callable.stages.iter().rev();
                let rightmost = stages
                    .next()
                    .expect("a composition has at least two stages");
                let mut result = self.call_prepared(rightmost, args, call, env, invoked);
                let mut producer = rightmost.span;
                // The rightmost function receives all arguments. Each
                // earlier function receives one value, including nil or false.
                for stage in stages {
                    let reached = invoked && result.known != Type::Never;
                    result =
                        self.call_prepared(stage, vec![(result, producer)], call, env, reached);
                    producer = stage.span;
                }
                result
            }
            Combiner::Juxt => {
                let values = callable.stages.iter().map(|stage| {
                    let inputs = if invoked { args.clone() } else { Vec::new() };
                    let result = self.call_prepared(stage, inputs, call, env, invoked);
                    invoked &= result.known != Type::Never;
                    result
                });
                literal_vector_value(values, callable.stages.len(), true)
            }
            Combiner::EveryPred | Combiner::SomeFn => {
                self.call_predicate_combiner(callable, &args, call, env, invoked)
            }
        }
    }

    fn call_predicate_combiner(
        &mut self,
        callable: &CombinedCallable<'_, '_>,
        args: &[(Value, Span)],
        call: Span,
        env: &Env,
        invoked: bool,
    ) -> Value {
        let search = match callable.combiner {
            Combiner::EveryPred => Search::Every,
            Combiner::SomeFn => Search::Some,
            _ => unreachable!("only predicate combiners use short-circuiting"),
        };
        let stages = &callable.stages;
        let mut walked = vec![false; stages.len()];
        let mut found = Value::new(Type::Never);
        let start = self.diagnostics.len();
        if invoked {
            let preserve_falsey =
                matches!(search, Search::Some) && stages.len() <= 3 && args.len() <= 3;
            let mut exhausted = search.exhausted();
            for (predicate, argument) in predicate_pairs(stages.len(), args.len()) {
                if self.search_steps >= MAX_SEARCH_STEPS {
                    for stage in stages {
                        self.withhold_callback_facts(stage, env);
                    }
                    self.unchecked_form(
                        call,
                        &format!(
                            "{} step analysis limit ({MAX_SEARCH_STEPS}) exceeded",
                            callable.combiner.name()
                        ),
                    );
                    exhausted = search.unchecked_result();
                    break;
                }
                self.search_steps += 1;
                walked[predicate] = true;
                let value = self.call_prepared(
                    &stages[predicate],
                    vec![args[argument].clone()],
                    call,
                    env,
                    true,
                );
                if preserve_falsey {
                    exhausted = value.clone();
                    exhausted.narrow(value.known.falsey());
                }
                let (matched, continues) = search.step(value);
                found = found.join(matched);
                if !continues {
                    exhausted = Value::new(Type::Never);
                    break;
                }
            }
            found = found.join(exhausted);
        }
        for (stage, ran) in stages.iter().zip(walked) {
            if !ran {
                self.call_prepared(stage, Vec::new(), call, env, false);
            }
        }
        self.dedup_diagnostics(start);
        found
    }
}

fn predicate_pairs(predicates: usize, arguments: usize) -> impl Iterator<Item = (usize, usize)> {
    // The fixed arities run a predicate across all arguments before the next
    // predicate. The variadic tail only switches order with up to three predicates.
    let fixed = arguments.min(3);
    let first = (0..predicates).flat_map(move |p| (0..fixed).map(move |a| (p, a)));
    let by_argument = predicates <= 3;
    let (outer, inner) = if by_argument {
        (arguments - fixed, predicates)
    } else {
        (predicates, arguments - fixed)
    };
    first.chain((0..outer).flat_map(move |i| {
        (0..inner).map(move |j| {
            if by_argument {
                (j, fixed + i)
            } else {
                (i, fixed + j)
            }
        })
    }))
}
