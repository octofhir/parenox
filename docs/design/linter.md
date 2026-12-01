# Parenox linter

## Available now

`parenox lint PATH...` checks explicit `.clj`, `.cljs` and `.cljc` files or directories. It doesn't discover configuration files, load dependencies, or run project code. Use `--format json` for a versioned report with `path`, `code`, `level`, `message` and a source `span` per finding. Spans use zero-based byte offsets with an exclusive end; lines and columns start at one. Exit status is `0` for no findings, `1` for any finding, and `2` for usage, configuration or I/O errors.

For editor buffers or piped input, use `parenox lint --stdin-filename src/app.clj -`. The filename labels findings and selects the dialect; it is not opened and need not exist. Use exactly one `-`, with no file or directory arguments. The filename must end in `.clj`, `.cljs`, or `.cljc`; stdin must be UTF-8. `--config` and `--format` work the same way as for files.

The `parenox-linter` crate uses the shared reader. It reports reader failures and skips the rest of that file. In `.cljc`, it selects the `:clj` feature only. It doesn't expand macros or resolve names. It visits known expression positions, recognizes common core forms by spelling, and skips arguments to unknown calls rather than treating possible macro data as code. No findings does not mean the file was type-checked or fully analyzed.

## Built-in rules and configuration

| Rule | Reports | Default |
| --- | --- | --- |
| `empty-do` | An empty `(do)` form | `:warning` |
| `identical-if-literals` | An `if` with the same scalar literal in both branches | `:warning` |
| `constant-if-test` | An `if` whose test is literally `nil`, `false` or `true` | `:off` |
| `unused-binding` | A simple local never referenced in a JVM `let*` | `:off` |
| `unreachable-do-tail` | The first expression after a direct `throw` in `do` | `:off` |
| `shadowed-let-binding` | A repeated name in the same JVM `let*` binding vector | `:off` |
| `discarded-pure-do-value` | An intermediate string, number, or keyword literal in JVM `do` | `:off` |

To override rule levels, run `parenox lint --config lint.edn src` and put one EDN map in `lint.edn`:

```edn
{:rules {:empty-do :off
         :identical-if-literals :error
         :constant-if-test :warning}}
```

The optional `:rules` map accepts only the built-in rule keywords and the levels `:off`, `:warning`, and `:error`. Omitted rules keep their defaults. Unknown keys, duplicate keys, and invalid levels are errors. Reader findings are always errors and cannot be disabled. This is Parenox's own format; it does not support clj-kondo configs, includes, tags, or hooks.

`unused-binding` starts with JVM `let*`, a [compiler special form](https://github.com/clojure/clojure/blob/master/src/jvm/clojure/lang/Compiler.java), rather than `let`, a macro whose resolution can change. It tracks names in initializers and nested scopes in known expression positions, such as a `def` initializer, `do`, `if`, or a collection literal. It ignores names beginning with `_`. It leaves a binding group alone if any expression could hide a reference, for example an unknown call, a tagged literal, an auto-namespaced map, metadata, or a syntax quote. It does not check destructuring, function parameters, or ClojureScript. Enable it with `{:rules {:unused-binding :warning}}`.

`unreachable-do-tail` checks the same known JVM expression positions. In a `do`, a direct unqualified `(throw expr)` stops runtime evaluation before the following sibling. The rule points at that first sibling. It does not infer that a conditional, `try`, macro or function call always throws, or check the exception's type. Enable it with `{:rules {:unreachable-do-tail :warning}}`.

`shadowed-let-binding` reports the second and later declarations of a simple local in one JVM `let*` binding vector. The later initializer still sees the previous binding, so rebinding can be intentional. The rule ignores names beginning with `_` and doesn't compare names across nested scopes or expand `let` or other macros. Enable it with `{:rules {:shadowed-let-binding :warning}}`.

`discarded-pure-do-value` checks explicit JVM [`do`](https://clojure.org/reference/special_forms#do) forms in known expression positions. Only the last expression supplies the result. The rule points at earlier string, number, and keyword literals, but skips literals after a direct `throw`, `nil` and booleans, and values produced by calls. Enable it with `{:rules {:discarded-pure-do-value :warning}}`.

## What clj-kondo does

- [Configuration](https://github.com/clj-kondo/clj-kondo/blob/master/doc/config.md) merges EDN from several sources, including per-project and namespace overrides. Rule levels and the diagnostic format are separate from rule implementation.
- [`:analyze-call` hooks](https://github.com/clj-kondo/clj-kondo/blob/master/doc/hooks.md#analyze-call) are keyed by the called var. They can inspect rewrite-clj nodes, read s-expressions, register findings against a node's position, or provide a different node for the analysis. [`:macroexpand` hooks](https://github.com/clj-kondo/clj-kondo/blob/master/doc/hooks.md#macroexpand) work with s-expressions and can lose source precision. The useful idea for Parenox is to keep node positions when inspecting code and make findings usable without rewriting it.
- [The hook implementation](https://github.com/clj-kondo/clj-kondo/blob/master/src/clj_kondo/impl/hooks.clj) evaluates Clojure in SCI with a curated set of host bindings. It also loads hook namespaces from the configured search path. [The hook docs](https://github.com/clj-kondo/clj-kondo/blob/master/doc/hooks.md#macros-from-source) describe an opt-in source marker that can extract macros into generated hook namespaces. Evaluator restrictions and the choice of which code to load are separate boundaries. Parenox should not copy automatic hook discovery, execute source annotations, or accept clj-kondo configuration or hook APIs as its own.

## Proposed Clojure rule API

This API is not implemented. Start with a read-only callback for a resolved call, not a macro transformer:

- An explicitly supplied rule manifest declares `:api-version`, namespaced rule IDs, target call symbols, levels and EDN options. Rule code comes from a separately named file. No loading from the analyzed sources, classpath, `require`, home directory, dependencies, or project configuration.
- Pass each callback an immutable map with `:callee`, the selected `:dialect`, `:options`, and `:node`. A node has an opaque per-file `:id`, a `:kind`, optional token text, `:children`, and a reader `:span`. Keep the actual Rust forms, syntax handles and host state private. Resolve a target without executing macros; if unresolved, don't invoke the callback.
- Return a vector of `{:node-id id :message "..."}` maps. The host checks that each ID belongs to the supplied tree and supplies the rule ID, level, file and span. Return no replacement nodes or edits. Emit results in a deterministic order.

For example, a rule attached to a deprecated callee could return:

```clojure
(defn deprecated-call [{:keys [node]}]
  [{:node-id (:id node)
    :message "Use the replacement API"}])
```

## Execution boundary

Keep ordinary linting static. If custom rules ship, run only files explicitly selected by the user for that invocation. Do not execute code from a checkout or editor settings automatically. Leave custom rules off in LSP by default; any editor support needs an explicit trust decision independent of project configuration.

Run callbacks on an isolated interpreter profile with pure operations only: no files, network, environment, clock, processes, host interop, dynamic loading, or access to the project runtime. Set hard limits on input, step count, recursion, allocation, output and findings; use an interruptible wall-time limit as a backstop. Report failures as incomplete rule results rather than silently dropping the check. Test those limits and capability restrictions before connecting the interpreter to `lint`; the general script runner alone is not that boundary.
