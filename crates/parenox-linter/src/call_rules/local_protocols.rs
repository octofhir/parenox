//! Evidence for a reify of one earlier, ordinary protocol in this file.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{Form, Kind};

use super::local_functions::{MAX_POSITIONAL_ARITY, reflection_flag, simple_symbol};
use super::{WrittenNames, core_exclusions, function_evidence, strip_first};

type Method<'a> = (&'a str, usize);

pub(super) struct LocalProtocols<'a> {
    protocols: BTreeMap<&'a str, Protocol<'a>>,
    method_vars: BTreeSet<&'a str>,
}

struct Protocol<'a> {
    end: usize,
    methods: BTreeSet<Method<'a>>,
}

impl<'a> LocalProtocols<'a> {
    pub(super) fn from_body(
        body: &'a [Form],
        names: &WrittenNames<'_>,
        declaration: &'a Form,
        clauses: &'a [Form],
    ) -> Option<Self> {
        if !body.iter().any(|form| {
            matches!(&form.kind, Kind::List(items) if items.first().and_then(raw_symbol)
                .and_then(|head| names.core_name(head)) == Some("defprotocol"))
        }) {
            return None;
        }
        let mut protocols = BTreeMap::new();
        let mut method_vars = BTreeSet::new();
        let mut interfaces = BTreeSet::new();
        let mut declared = BTreeSet::new();
        // Ignore the dictionary of local candidates if its prelude may
        // supply the same name (e.g. via an import or explicit referral).
        let exclusions = core_exclusions(declaration, clauses);
        let mut namespace = WrittenNames::default();
        if !clauses.iter().all(|clause| {
            exclusions
                .as_ref()
                .is_some_and(|excluded| std::ptr::eq(clause, excluded.clause))
                || namespace.collect(clause)
        }) {
            return None;
        }
        let declare = |name, declared: &mut BTreeSet<&'a str>| {
            !namespace.possibly_bound.contains(name) && declared.insert(name)
        };
        for form in body {
            if reflection_flag(form) {
                continue;
            }
            let Kind::List(items) = &form.kind else {
                return None;
            };
            let [head, target, tail @ ..] = items.as_slice() else {
                return None;
            };
            let spelling = raw_symbol(head)?;
            let raw_target = raw_symbol(target);
            let target = simple_symbol(target.without_metadata())?;
            if !declare(target, &mut declared)
                || !tail
                    .iter()
                    .all(function_evidence::inspectable_protocol_body)
            {
                return None;
            }
            match (spelling, names.core_name(spelling), tail) {
                ("def", _, [_] | [_, _]) => {
                    if tail.len() == 2 && !tail[0].is_string() {
                        return None;
                    }
                }
                (_, Some("defn" | "defn-"), _) => {
                    let signature = strip_first(tail, Form::is_string);
                    let signature = strip_first(signature, |form| form.map().is_some());
                    if !function_evidence::declaration_arities(signature) {
                        return None;
                    }
                }
                (_, Some("defprotocol"), _) if raw_target.is_some() => {
                    // Defprotocol emits a JVM interface named after the munged
                    // protocol. Don't assume two equal class names are distinct.
                    if !interfaces.insert(munged_name(target)?) {
                        return None;
                    }
                    let forms = strip_first(tail, Form::is_string);
                    let methods = protocol_methods(forms)?;
                    let mut earlier = None;
                    for &(method, _) in &methods {
                        if earlier == Some(method) {
                            continue;
                        }
                        earlier = Some(method);
                        // These Vars would affect subsequent top-level declarations.
                        if matches!(method, "defprotocol" | "defn" | "defn-")
                            || !declare(method, &mut declared)
                        {
                            return None;
                        }
                        method_vars.insert(method);
                    }
                    protocols.insert(
                        target,
                        Protocol {
                            end: form.span.end.offset,
                            methods,
                        },
                    );
                }
                // Do not guess what other top-level macros might declare.
                _ => return None,
            }
        }
        (!protocols.is_empty()).then_some(Self {
            protocols,
            method_vars,
        })
    }

    pub(super) fn shadows(&self, head: &str) -> bool {
        self.method_vars.contains(head)
    }

    pub(super) fn method_bodies<'f>(
        &self,
        args: &'f [Form],
        offset: usize,
    ) -> Option<Vec<&'f [Form]>> {
        let (protocol, clauses) = args.split_first()?;
        let protocol = self.protocols.get(raw_symbol(protocol)?)?;
        if protocol.end > offset || clauses.len() != protocol.methods.len() {
            return None;
        }
        let mut implemented = BTreeSet::new();
        let mut bodies = Vec::new();
        for clause in clauses {
            let Kind::List(items) = &clause.kind else {
                return None;
            };
            let [head, params, body @ ..] = items.as_slice() else {
                return None;
            };
            let signature = (method_name(head)?, plain_arity(params)?);
            if !protocol.methods.contains(&signature) || !implemented.insert(signature) {
                return None;
            }
            bodies.push(body);
        }
        Some(bodies)
    }
}

fn raw_symbol(form: &Form) -> Option<&str> {
    match &form.kind {
        Kind::Symbol(name) => Some(name),
        _ => None,
    }
}

fn method_name(form: &Form) -> Option<&str> {
    let name = simple_symbol(form)?;
    // This proof doesn't reconcile a protocol method with inherited
    // Object methods or reify's implicit IObj/IMeta implementation.
    if matches!(
        name,
        "getClass"
            | "notify"
            | "notifyAll"
            | "wait"
            | "clone"
            | "finalize"
            | "hashCode"
            | "equals"
            | "toString"
            | "meta"
            | "withMeta"
    ) {
        return None;
    }
    name.bytes()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'?' | b'!'))
        .then_some(name)
}

fn munged_name(name: &str) -> Option<String> {
    // Clojure/JVM Compiler.munge spellings for this ASCII subset.
    // Even without literal underscores, e.g. pull? and pull-QMARK-
    // both emit pull_QMARK_, so spelling alone doesn't prove uniqueness.
    let mut munged = String::new();
    for byte in name.bytes() {
        match byte {
            b'-' => munged.push('_'),
            b'?' => munged.push_str("_QMARK_"),
            b'!' => munged.push_str("_BANG_"),
            ch if ch.is_ascii_alphanumeric() || ch == b'_' => munged.push(char::from(ch)),
            _ => return None,
        }
    }
    Some(munged)
}

fn plain_arity(form: &Form) -> Option<usize> {
    let Kind::Vector(params) = &form.kind else {
        return None;
    };
    if params.is_empty() || params.len() > MAX_POSITIONAL_ARITY {
        return None;
    }
    let mut names = BTreeSet::new();
    params
        .iter()
        .all(|arg| simple_symbol(arg).is_some_and(|name| names.insert(name)))
        .then_some(params.len())
}

fn protocol_methods(forms: &[Form]) -> Option<BTreeSet<Method<'_>>> {
    let mut names = BTreeSet::new();
    let mut methods = BTreeSet::new();
    let mut jvm_signatures = BTreeSet::new();
    for form in forms {
        let Kind::List(items) = &form.kind else {
            return None;
        };
        let (head, params) = items.split_first()?;
        let name = method_name(head)?;
        let params = if let [params @ .., doc] = params
            && doc.is_string()
        {
            params
        } else {
            params
        };
        if !names.insert(name) || params.is_empty() {
            return None;
        }
        let munged = munged_name(name)?;
        for param in params {
            let arity = plain_arity(param)?;
            if !methods.insert((name, arity)) || !jvm_signatures.insert((munged.clone(), arity)) {
                return None;
            }
        }
    }
    (!methods.is_empty()).then_some(methods)
}
