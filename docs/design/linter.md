# Parenox linter

## Available now

`parenox lint PATH...` checks explicit `.clj`, `.cljs` and `.cljc` files
or directories. With no paths it uses the project's source roots from
`parenox.edn` or `deps.edn`, including paths from selected `--alias` values.
Use `--deps FILE` to lint a project from a different working directory.
It reads lint rules only from an explicit `--config`. It does not scan
dependency sources or run project code.

Use `--format json` for a versioned report with `path`, `code`, `level`,
`message` and a source `span` per finding. Spans use zero-based byte offsets
with an exclusive end; lines and columns start at one. Use `--format sarif`
for CI systems that consume SARIF 2.1.0. Exit status is `1` if a finding
meets the threshold, `0` otherwise, and `2` for usage, configuration or I/O
errors. The threshold is `warning` by default; `--fail-level error` keeps
warnings visible without failing the build.

For editor buffers or piped input, use `parenox lint --stdin-filename src/app.clj -`. The filename labels findings and selects the dialect; it is not opened and need not exist. Use exactly one `-`, with no file or directory arguments. The filename must end in `.clj`, `.cljs`, or `.cljc`; stdin must be UTF-8 and at most 4 MiB. `--config` and `--format` work the same way as for files.

The `parenox-linter` crate uses the shared reader. It reports reader failures and skips the rest of that branch. Most rules select the `:clj` branch in `.cljc` by default. Rules that inspect expressions visit known positions and skip arguments to unknown calls rather than treating possible macro data as code. The linter doesn't expand macros or resolve names. No findings does not mean the file was type-checked or fully analyzed.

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
| `unused-alias` | An explicit namespace alias with no written use as a prefix in the file | `:off` |
| `unused-import` | An imported JVM class with no written use by its short name | `:off` |
| `duplicate-refer` | A repeated symbol in one `:require` libspec's `:refer` vector | `:off` |
| `docstring-leading-trailing-whitespace` | Whitespace at either end of an explicit top-level docstring | `:off` |
| `single-key-in` | A written one-element vector path in known JVM `get-in`, `assoc-in` or `update-in` calls | `:off` |
| `reduce-without-init` | A known JVM `reduce` call without an initial value | `:off` |

To override rule levels, run `parenox lint --config lint.edn src` and put one EDN map in `lint.edn`:

```edn
{:rules {:empty-do :off
         :identical-if-literals :error
         :unused-alias :warning
         :duplicate-refer :warning}
 :cljc-branches :both}
```

The optional `:rules` map accepts only the built-in rule keywords and the levels `:off`, `:warning`, and `:error`. Omitted rules keep their defaults. Unknown keys, duplicate keys, and invalid levels are errors. Reader findings are always errors and cannot be disabled. This is Parenox's own format; it does not support clj-kondo configs, includes, tags, or hooks.

`:namespace-rules` lets one namespace override individual rule levels. For example, keep `unused-alias` enabled globally but leave the existing warning in the Clojure LSP pilot file out of CI:

```edn
{:rules {:unused-alias :warning}
 :namespace-rules {clojure-lsp.feature.signature-help {:unused-alias :off}}}
```

Keys are exact, unqualified namespace symbols. They are not file paths or patterns. Rules not listed for the namespace keep their global levels. Parenox uses the global levels if a checked branch fails to read, lacks a leading static `ns`, visibly changes namespace, or declares a different namespace from another checked branch. For `unused-alias`, this agreement also covers the other dialect that the rule reads. Like [clj-kondo's namespace overrides](https://github.com/clj-kondo/clj-kondo/blob/master/doc/config.md#config-in-ns), this is useful for gradual adoption, but the formats differ. Parenox only reads the explicitly supplied configuration; it does not take overrides from source metadata.

An unknown clause, malformed libspec, explicit `:load`, or unrecognized
declaration shape also keeps the global levels. This is a conservative
test for applying overrides, not a namespace validator. It does not
report errors for those clauses or change how ordinary rules inspect them.

`:macro-body-after` is an optional map from fully qualified symbols to
non-negative decimal argument counts. It lets `single-key-in` and
`reduce-without-init` visit a suffix of a JVM macro call already in a
known expression position. It assumes that the suffix is evaluated in
the caller's scope and declares no new bindings. The rule walk skips the
prefix; it neither runs nor inspects the macro definition and does not
turn on rules by itself. Only a full name or a static `:as` alias from
an explicit `:require` in a plain `ns` can match the symbol. Namespace
metadata and attribute maps can run code, so such headers do not enable
models. This is not a clj-kondo configuration or a hook.

`:function-calls` declares a set of fully qualified ordinary functions.
It shares static import resolution with macro models and visits all
arguments, not a suffix. Only files that load one of the declared
namespaces gain the additional stock test contexts: the body of
`with-redefs` with statically known external targets and the operands
of a stock binary equality assertion. This enables those test positions
throughout such a file, even outside the declared calls. Visible
assertion extensions and core, test and declared function redefinitions
keep those contexts opaque. No implementation is loaded
or executed to infer these declarations.

`:cljc-branches` accepts `:clj` (the default), `:cljs`, or `:both`. It doesn't affect `.clj` or `.cljs` files. In `:both` mode, Parenox checks the two reader branches separately and reports findings in source order. Findings with the same code, level, span and message appear once. An error in one branch does not hide findings in the other. JVM-only rules still run only on the JVM branch. `unused-alias` checks both branches once regardless of this setting.

`unused-binding` starts with JVM `let*`, a [compiler special form](https://github.com/clojure/clojure/blob/master/src/jvm/clojure/lang/Compiler.java), rather than `let`, a macro whose resolution can change. It tracks names in initializers and nested scopes in known expression positions, such as a `def` initializer, `do`, `if`, or a collection literal. It ignores names beginning with `_`. It leaves a binding group alone if any expression could hide a reference, for example an unknown call, a tagged literal, an auto-namespaced map, metadata, or a syntax quote. It does not check destructuring, function parameters, or ClojureScript. Enable it with `{:rules {:unused-binding :warning}}`.

`unreachable-do-tail` checks the same known JVM expression positions. In a `do`, a direct unqualified `(throw expr)` stops runtime evaluation before the following sibling. The rule points at that first sibling. It does not infer that a conditional, `try`, macro or function call always throws, or check the exception's type. Enable it with `{:rules {:unreachable-do-tail :warning}}`.

`shadowed-let-binding` reports the second and later declarations of a simple local in one JVM `let*` binding vector. The later initializer still sees the previous binding, so rebinding can be intentional. The rule ignores names beginning with `_` and doesn't compare names across nested scopes or expand `let` or other macros. Enable it with `{:rules {:shadowed-let-binding :warning}}`.

`discarded-pure-do-value` checks explicit JVM [`do`](https://clojure.org/reference/special_forms#do) forms in known expression positions. Only the last expression supplies the result. The rule points at earlier string, number, and keyword literals, but skips literals after a direct `throw`, `nil` and booleans, and values produced by calls. Enable it with `{:rules {:discarded-pure-do-value :warning}}`.

`unused-alias` checks simple `:as` and `:as-alias` declarations in the leading `ns` form. It looks for `alias/name`, `::alias/key` and `#::alias{}` in the rest of the file, including quoted forms and macro arguments. A bare name normally does not count, but a ClojureScript string module imported with `:as` can be used as a bare value or constructor. The rule keeps these potential uses without resolving local bindings. An ordinary `:alias/key` keyword or text in a comment, string or reader discard does not count. The warning points at the alias, not the library: a require can still be needed for referred vars or side effects.

On `.cljc`, a shared declaration is kept if either the JVM or ClojureScript branch uses it. Separate declarations are checked separately. The rule skips files with reader errors or conditional features other than `:clj`, `:cljs` and `:default`. It also skips ambiguous declarations and files that visibly change or inspect namespaces at runtime. It cannot infer uses generated by arbitrary macros or constructed at runtime. Enable it with `{:rules {:unused-alias :warning}}`.

`unused-import` checks `:import` in a leading static `ns` and points at the class token. It recognizes the short class name in constructors, member references, array class symbols and type hints. A fully qualified class name doesn't need its import. The rule keeps ambiguous uses, including names written in quoted data and macro arguments. It skips an incomplete JVM branch and code that visibly inspects the namespace, for example by passing `resolve` as a function. It runs only in the selected JVM branch and doesn't load classes, expand macros or edit the file. Enable it with `{:rules {:unused-import :warning}}`.

`duplicate-refer` points at the second and later occurrences of the same symbol in a `:refer` vector in the leading `ns` form. It checks each explicit `:require` libspec and each selected reader branch separately. Quoted and discarded forms are not counted. Prefix libspecs and macro referrals are outside this rule. Enable it with `{:rules {:duplicate-refer :warning}}`. It does not edit the file.

### Clojure LSP pilot

Parenox and [clj-kondo 2026.10.26](https://github.com/clj-kondo/clj-kondo/releases/tag/v2026.10.26) checked the same 127 source and test files under `lib/src`, `lib/test`, `cli/src` and `cli/test` at Clojure LSP `1e93ac5`. The clj-kondo run used a clean configuration directory and disabled its cache. With [`unused-alias`](https://github.com/clj-kondo/clj-kondo/blob/master/doc/linters.md#unused-alias) enabled on both, the one finding matched at `lib/src/clojure_lsp/feature/signature_help.clj:7:28`: the `shared` prefix is unused, but the file uses `assoc-some` and `fast=` through `:refer`. This comparison is for one rule, not overall lint coverage.

On the same preloaded files, 20 alternating runs per configuration through the release Rust linter API had a median of 119.6 ms with the rule off and 127.7 ms with it on, including reader work. The timing ranges overlapped. This sample contains only `.clj` files; it does not measure the extra reads on `.cljc`.

In a separate copy of the same `signature_help.clj`, adding a second `fast=` to `:refer` produced one `duplicate-refer` warning in both Parenox and [clj-kondo](https://github.com/clj-kondo/clj-kondo/blob/master/doc/linters.md#duplicate-refer). Both pointed at the added token on line 7, columns 60–65 (exclusive end). Neither reported a duplicate in the unmodified file.

With `docstring-leading-trailing-whitespace` enabled, both tools reported
one warning on those files, at `lib/src/clojure_lsp/shared.clj:109:3–42`
(exclusive end). Both were silent on the docstring after removing its
trailing space in a temporary copy.

For `single-key-in`, Parenox and clj-kondo agreed on two findings:
`lib/src/clojure_lsp/internal_api.clj:32:43–62` and
`lib/test/clojure_lsp/feature/completion_test.clj:920:99–111`.
The other two clj-kondo findings are inside `with-redefs` and other
calls outside the supported expressions.

With `reduce-without-init`, Parenox matched two of clj-kondo's five
findings, at `lib/src/clojure_lsp/classpath.clj:159:10–28` and
`lib/src/clojure_lsp/feature/completion_lib.clj:153:8–22`.
Other findings occur in expressions the rule does not follow.

### Unused imports on Malli

On [Malli `91d3c1b`](https://github.com/metosin/malli/blob/91d3c1bb81288d5b2e3d260fd9847da3b74c631c/test/malli/parser_test.cljc), Parenox and clj-kondo 2026.10.26 found the same three `unused-import` warnings in `test/malli/parser_test.cljc`. Both pointed at `IFn`, `PersistentArrayMap`, and `PersistentHashMap` on line 15 (columns 35–38, 39–57, and 58–75). For the same source from disk or stdin, Parenox kept all three warnings in JSON and SARIF at both failure thresholds.

Neither tool reported an unused import on the pinned Clojure LSP pilot. Both flagged an added `InputStream` import in a temporary copy of `lib/src/clojure_lsp/internal_api.clj` at line 21, columns 18–29.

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
