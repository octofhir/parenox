# Type checker research for Parenox

Parenox checks Clojure source without loading namespaces or running project code. Keep the Rust reader, checker and incremental session; borrow rules that improve the guarantees we can give on existing Clojure.

## Current checker

| Area | What this means for Parenox |
|---|---|
| Contracts and externs | Parenox reads `s/def`, `:t/sig`, single-arity `s/fdef` and explicitly selected EDN files with trusted library declarations. Cross-file extern conflicts are reported at both declarations without picking a winner. Externs cannot replace a modeled built-in. |
| Project configuration | `parenox.edn` selects source paths, library externs and separately trusted dependency externs. Relative paths resolve from the config file. The editor also checks unsaved buffers. |
| Library contract validation | Compare selected promises to public source contracts and check source bodies without trusting those promises. Check fixed and variadic dispatch, and report incompatible or unproved promises at their EDN location. |
| Contract change reports | Compare old and new extern snapshots with independent spec environments. Check whether every old call is still covered without analyzing implementation bodies. Report invalid inputs instead of inferring removals from them. |
| Compatibility explanations | Report a rejected arity, argument, result or nested field. Follow the failed comparison only after it has been classified, so ordinary checking does not build diagnostic paths. |
| Exported contracts | Export checked public function signatures and literal vars as standalone EDN. Bound inline expansion by snapshot bytes and reader nesting. Reload the generated snapshot without source specs and refuse incomplete, unreadable or lossy exports. |
| Literal externs | Keep exact EDN data separate from its inferred type. Compare initializer values in release reports without executing code. |
| Nil, maps and guards | `get` distinguishes explicit nil from absence. Truthiness and `some?` disagree on false. Right-biased `merge` preserves required keys when an optional field can overwrite their value. |
| Map projection and removal | `select-keys` projects finite keyword and string choices into a closed shape. `dissoc` tracks the absence of a removed literal key even in an open shape. |
| Map traversal | `keys` and `vals` preserve the selected entry component, including optional emptiness. Finite map sequences retain known length and treat each position as any possible element. |
| Entry lookup | `find` returns a typed entry for a present key and nil for absence. With a finite set of possible keys, each result entry keeps its key paired with its associated value type. |
| Key-value reduction | `reduce-kv` checks a three-argument reducer with paired map entry types or vector ordinals. It shares the accumulator and early-exit analysis used by `reduce`. |
| Map value transforms | `update-vals` checks the updater against declared field and dictionary value types. Successful returns preserve key types and track fields that may be absent. |
| Map construction | `zipmap` checks matching positions and rightmost duplicate keys. `update-keys` preserves values and rejects overlapping destination keys when uniqueness cannot be proven. |
| Grouping | `group-by` checks the key callback and preserves known order within each group. Dynamic groups use a dictionary of vectors and share the map callback budget. |
| Merge callbacks | `merge-with` invokes the callback only for possible overlaps, passes values left to right and keeps one-sided outcomes for optional conflicts. |
| Tagged unions | Literal tests on a map selector narrow its owner. Local aliases keep that relation until rebinding, and finite map tags support exhaustiveness checks in `case`. |
| Checked predicates | `:t/guard` verifies true and false implications independently for a restricted Boolean expression. A body edit that changes the proven contract invalidates that predicate's callers. |
| Contextual callbacks | Fixed-arity `s/fspec` supplies parameter and result types to inline callbacks passed in direct calls. Checking the body does not execute it or add its throws to argument evaluation. |
| Generic callbacks | In `t/all`, a direct argument or a vector's element type determines the input parameter. A callback's body or named contract can supply the result parameter, including for a vector of results. The generic body is checked with both parameters abstract. |
| Generic contract equivalence | Renaming binders leaves a contract equivalent. Incremental checks reuse passing callers, but rerun checks that emitted diagnostics so their messages use the current names. |
| Primitive bounds | A bound such as `(a :< number?)` is checked against call evidence. The generic body may use `a` as a number, but cannot return an arbitrary number as `a`. Changing the bound invalidates affected callers. |
| Named generic callbacks | Specialize from the expected fixed-arity inputs, including a known callback argument's result if needed. Check the final signature for compatibility without using the expected return as evidence. |
| Typed map boundaries | Closed literal map contracts distinguish required fields from optional or missing keys. `t/all` can infer from a required field or dictionary values, including in a callback result. The storage example uses a trusted extern, not inferred SQL or a live database. |
| Independent input parameters | A fixed-arity `t/all` can infer up to two independent inputs and one optional callback result. Roles come from the signature positions, and an unknown input does not suppress definite errors on another. |
| Nullable generic results | `(s/nilable a)` preserves a known parameter type alongside `nil`, for example in a dictionary lookup. A nullable callback result alone cannot witness a parameter. |
| Macro scopes | An EDN `:let-like` description supplies sequential lexical bindings for an external macro. Result, effects and tail positions remain explicitly unchecked. |
| Compatibility | Structural checks distinguish a proven match, a mismatch and an unproven comparison. An unknown field cannot hide a known mismatch elsewhere. Recursive specs still report a gap. Function compatibility checks variance for matching arities. |
| Diagnostics | Parenox exposes spans, stable rule codes, occurrence IDs, the contract source and a `complete` flag. Repeated checks of the same snapshot keep the occurrence IDs. A source comment can suppress a rule for one form. A CLI baseline can accept matching type findings while keeping them visible in JSON and SARIF. |

## What to borrow from other languages

| Source | Use in Parenox | Do not carry over |
|---|---|---|
| [TypeScript narrowing](https://www.typescriptlang.org/docs/handbook/2/narrowing) and [`satisfies`](https://www.typescriptlang.org/docs/handbook/release-notes/typescript-4-9.html#the-satisfies-operator) | Preserve literal tags through map checks. Narrow the whole map union on a discriminant and check exhaustiveness only when its domain is known. Reuse the existing inferred/precise value split. | JS `undefined`, unchecked indexed reads, or a general mapped/conditional/template type language before concrete use cases. |
| [Flow](https://flow.org/en/docs/types/type-guards/) and [Typed Racket](https://docs.racket-lang.org/ts-guide/occurrence-typing.html) | Keep independent facts for truthy and falsey branches. Track facts by lexical binding and stable path so a guard on `(:status x)` can narrow `x`. Prove each direction of a user guard separately. | Treating an arbitrary predicate as a proof, or keeping a fact across rebinding or a new mutable read. |
| [Elixir](https://elixir.hexdocs.pm/gradual-set-theoretic-types.html) | Keep key presence independent of value type. Required, optional and absent keys fit `MapSlot`; preserve them through writes, merging and destructuring before adding row variables. | Using gradual compatibility for unknown values as proof or changing Clojure truthiness to match another language. |
| [Luau](https://luau.org/types/) and [its subtyping analysis](https://luau.org/news/2022-10-31-luau-semantic-subtyping/) | Pass expected argument types into callbacks. Start with one constrained callback contract and an explicit analysis budget rather than replacing the existing callback paths. | Mutable-table inference rules for persistent maps, executing user type functions, or adopting full semantic subtyping. |
| [Python typing and typeshed](https://typing.python.org/en/latest/spec/distributing.html) and [Sorbet RBI](https://sorbet.org/docs/rbi) | Keep externs inert, record each contract's origin, and report conflicts instead of silently replacing core. A declaration for project code must supply inputs for checking its body, not hide the body. | Loading a library to discover types during `check`, or treating a library signature as proof of its implementation. |
| [Sorbet check levels](https://sorbet.org/docs/static) and [TypeScript project references](https://www.typescriptlang.org/docs/handbook/project-references.html) | Change diagnostic policy independently from type semantics. Keep exported types separate from diagnostic completeness and trust; compare warm results with a clean check after every kind of interface edit. | A new build graph or daemon before measuring the session we already have; counting annotations as coverage. |
| [Koka](https://arxiv.org/abs/1406.2061) | Extend the existing exception analysis with the distinction between effects now and effects when a returned callback or lazy value runs. A handler only removes the exceptions it can catch. | A general effect language, runtime handlers or a single `pure` flag. |

The analysis session records which Vars and project inputs each cached check
reads. An edit reruns checks whose inputs changed. The language server can
return an unchanged diagnostic report when the client already has its result
ID. A CLI baseline supports adopting type checking on existing projects.
These choices follow ideas described by Astral's ty. [Incremental language
server](https://docs.astral.sh/ty/features/language-server/#fine-grained-incrementality),
[diagnostic baselines](https://docs.astral.sh/ty/suppression/#baselines).

## Crabjure: a Rust reference for Clojure analysis

[Crabjure](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/README.md) is closer to Parenox than the language checkers above: it reads Clojure source, preserves trivia and resolves scopes without executing project macros. Its macro and dependency code is useful as a reference, not as a type system to port.

- **Macro scopes.** Its [archetype catalog](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/crates/crabjure-config/src/lib.rs) describes which forms introduce locals (`let-like`, `defn-params`, `for-like`, and others). Start with a declarative description of one binding macro. Keep it separate from the rule that models evaluation, result type and effects: a macro with `let`-like bindings can still catch exceptions or skip its body.
- **Binding identity.** Its [lexical HIR](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/crates/crabjure-hir/README.md) links source nodes to explicit scopes. For stable-path refinements in Parenox, add binding identity to the current environment first. That is enough to distinguish two shadowed names without replacing Rowan or adding a new full AST.
- **Resolution and dependency caches.** Its [resolver](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/crates/crabjure-resolver/src/lib.rs) records where names resolved and loads dependency information lazily. Reuse Parenox's namespace interfaces and record that origin when we add versioned externs. Consider lazy library indexes only if measurements show a need.

Compare equivalent workloads on the same corpus and report coverage alongside speed. Measure cold lint runs and warm type-check runs against their corresponding baselines.

## Tooling roadmap through December 2026

Parenox should offer one native installation for everyday Clojure work. A developer opens an existing `deps.edn` project, gets diagnostics and navigation in the editor, runs tests on the project's runtime, and checks the same contracts in CI. The type checker adds depth to this workflow with map and nil analysis, explainable diagnostics, and public API compatibility checks.

### Shared project analysis

- Use the same project inputs for the existing `Session` in the CLI and LSP. Resolve source roots, aliases, namespace interfaces and contract origins once per relevant revision. Use the same resolution facts for diagnostics and navigation, including when a local shadows a var.
- Keep one reader for forms and source spans. Build the lossless Rowan CST in every read. Syntax consumers receive the CST and reader errors. Semantic consumers receive the decoded forms they need for analysis. Keep name resolution, expansion and execution outside the reader. Retain the source and analysis needed by active clients and measure the cost before adding a persistent index.
- Start with local `deps.edn` source roots and explicit aliases. Accept a classpath resolved by the Clojure CLI for dependency interfaces. Index the relevant dependencies on demand and invalidate their consumers when an interface changes. Report missing dependency information as incomplete analysis. [Clojure CLI classpath reference](https://clojure.org/reference/clojure_cli#_classpath)
- Keep static analysis source-only. Execution commands take an explicit runtime and project configuration. Use the project's Clojure/JVM for the first test or REPL integration. Evaluate native execution by invoking a pinned `cljrs` binary for a portable `.cljc` fixture. Check reader conditionals, dependency loading and test output before claiming native support for a project. [nREPL operations](https://nrepl.org/nrepl/ops.html), [clojurust at `793ad97e`](https://github.com/csm/clojurust/blob/793ad97e57cc797878a09c66771d651cfab1ee9b/README.md)

Crabjure informs lexical binding identity, declarative macro scopes and lazy dependency indexing. Clojure LSP sets the editor workflow to match. Clojure/JVM, pinned in `deps.edn`, is the semantic reference. clojurust is an actively developed native execution option with its own `:cljrs` reader branch, dependencies, REPL and test runner. [Crabjure](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/README.md), [Clojure LSP features](https://clojure-lsp.io/features/), [clojurust commit, November 17](https://github.com/csm/clojurust/commit/793ad97e57cc797878a09c66771d651cfab1ee9b)

### Crate boundaries and dependency budget

- `parenox` provides the public library and binary entry points and wires CLI, disk projects and runtime adapters. It re-exports the library API.
- `parenox-lsp` owns protocol framing, UTF-16 positions, completion, refactoring edits and editor features.
- `parenox-frontend` owns source locations, semantic forms, the reader and the Rowan CST. `parenox-analysis` uses it with Serde to expose checking, project sessions and externs. `parenox-formatter` uses the CST for standalone formatting. Formatting and analysis can build independently.
- For each new external dependency, record the needed capability, reuse options and the minimal Cargo features. Compare `cargo tree --locked -e normal,build` before and after. Measure clean and representative incremental builds on the same toolchain and machine, and record default release binary size. Measure the default CLI build as well as any opt-in integration. Include transitive features in the review because workspace feature unification can pull optional code back into a build.

Local baseline for `34ed757` on macOS arm64 with Rust 1.100.0. A locked, offline release build took 30.17 s with an empty target directory and an existing Cargo package cache. The immediate rebuild without source edits took 0.05 s. The binary was 4,309,056 bytes. Cargo reported 27 distinct dependency packages in the normal and build graph, excluding Parenox itself.

### Release slices

| Target | Deliverable | Acceptance scenario |
|---|---|---|
| November 25 | Project context and benchmark baseline | Open a Clojure CLI project with a source alias and a local dependency. CLI and session resolve the same namespaces. Record cold process time, peak RSS and the clinic edit round trip. |
| December 8 | First editor workflow | Open that project through a stdio LSP adapter. Get diagnostics, hover with the type and contract origin, and go to a definition across namespaces. An unsaved edit refreshes the affected diagnostics. An incomplete form keeps navigation available for unaffected code. |
| December 20 | Local project workflow | Check and format the pinned Clojure LSP checkout from RustRover. Audit the reader, macro and standard-library gaps on that checkout before adding CI requirements. |
| December 31 | Tooling preview | Verify the editor workflow on two pinned public projects. Run one portable fixture on JVM Clojure and clojurust and record the supported operations and any divergence. Publish the resource and correctness results with the preview. |

The first implementation slice is `deps.edn` source-root and alias support wired through the existing session, with one cross-namespace definition query that works on ordinary unannotated code. Then expose that query and the existing diagnostics through LSP. Regex literals, string declarations and JVM member checks enter the release backlog where they unblock a pilot. Formatting, completion and rename are follow-up consumers of the same source and resolution data.

### Editor feature parity

Parenox should cover the [Clojure LSP editor workflows](https://clojure-lsp.io/features/)
before claiming it can replace Clojure LSP. The tooling preview is not that
milestone. Match the behavior users rely on, not necessarily the implementation
or command names. Use the pinned [local Clojure LSP pilot](../reference.md#local-clojure-lsp-pilot)
to compare both servers on the same files and unsaved edits in RustRover.
Track current gaps and the comparison command in the [parity matrix](lsp-parity.md).

| Slice | Workflows to compare |
|---|---|
| Project analysis | Resolve local and dependency vars, ClojureScript branches, macro scopes and Java interop. Compare lint findings, missing information and project-specific rules separately. |
| Navigation | Find declarations, implementations and references; list file and workspace symbols; highlight usages and show incoming and outgoing calls. |
| Editing assistance | Complete locals, vars, aliases, Java names, dependencies and snippets. Show documentation and signature help, and classify names for syntax highlighting. |
| Safe edits | Support rename, file and range formatting, namespace cleanup, imports, extraction, inlining, and structural edits. Compare edits and preserve comments and lexical bindings. |
| Project tools | Show references on declarations, navigate the test and project trees, and expose dependency stubs and server inspection. |

Start with two parallel tracks: fix analysis gaps on the pilot and add standard
`textDocument/codeAction` support. The first contract action should offer a
reviewable `s/fdef` for a single-arity `defn`. Reuse the namespace's existing
`clojure.spec.alpha` alias, leave an existing contract alone, and derive only
types the checker can explain. Observed calls alone do not prove which inputs
a function accepts. Leave unknown types explicit in a draft, not in a checked
contract. Compare the proposed edit and its check result on the same buffer.

Use [clj-kondo's lint configuration](https://github.com/clj-kondo/clj-kondo/blob/master/doc/config.md)
and [cljfmt's indentation rules](https://github.com/weavejester/cljfmt/blob/master/docs/INDENTS.md)
as separate benchmarks. Keep project settings in one `parenox.edn` shared by
the CLI and editor. Compare lint findings on the same sources with real bugs
reported separately from analysis gaps. For formatting, compare the actual
edits as well as whether they preserve syntax, comments, and all reader
branches. Whole-file and selected-line indentation and spacing are
available. Line wrapping and richer macro indentation remain open.

### First pilot project

The [first product iteration](first-product-iteration.md) records the final
RustRover workflow, JVM test results, and measurements on the pinned pilots.

Use [lambdaisland/uri at `e439c2ca`](https://github.com/lambdaisland/uri/tree/e439c2ca068849df620e1c9275466cb1e8171aaa). It has a small source tree, a `deps.edn` test alias, `.cljc` reader conditionals, a URI record and a JVM-specific namespace for encoding operations. Keep the pinned checkout in a temporary test workspace. Parenox's Cargo dependency graph stays independent of the pilot. [Project configuration](https://github.com/lambdaisland/uri/blob/e439c2ca068849df620e1c9275466cb1e8171aaa/deps.edn), [Upstream tests](https://github.com/lambdaisland/uri/blob/e439c2ca068849df620e1c9275466cb1e8171aaa/test/lambdaisland/uri_test.cljc)

1. Open the project with the `:test` alias and resolve `normalize/percent-decode` from `lambdaisland.uri` to its definition in `lambdaisland.uri.normalize`.
2. Misspell that var in an unsaved editor buffer, verify the diagnostic and its disappearance after a correction, and compare the result with a clean CLI check of the same text.
3. Run the upstream JVM test suite. Change one expectation in a temporary copy and verify that the failure points to the correct test and source line.

The first editor trial used Neovim 0.12.5 with its built-in LSP client. The call in `src/lambdaisland/uri.cljc` at line 134 resolves to `src/lambdaisland/uri/normalize.cljc` at line 82. Hover identifies the qualified var, and an unfinished form appended in the editor produces a reader diagnostic while the earlier reference still resolves. The project has no checked contract for this var, so the hover reports unavailable type information.

The provider also defines a table of regular expressions. Parenox can
prove that this narrow initializer shape cannot add Vars: stock `let`
binds strings, and stock `str` and `re-pattern` build a fixed keyword
map. It does not evaluate the initializer. Lexical shadows, modified
core operators or unknown expressions still block the proof.
`just uri-editor-smoke /path/to/uri` now catches exactly one `PNX2304`
on the `normalize/percent-decoe` typo at line 134 and clears it on undo.
The pinned JVM rejects the same edit with `No such var`. Diagnostics and
function counts are unchanged on the original URI and Clojure LSP code.

### Portable runtime trial

The [portable test namespace](../../tests/fixtures/jvm-project/test/demo/portable_test.cljc)
ran on Clojure/JVM `1.13.0-alpha11` and clojurust `793ad97e`. Each runtime passed
three tests and seven assertions, including its reader branch, present nil
values versus absent keys, Clojure truthiness, and dereferencing an updated
map. Run the comparison with `just portable-runtime-smoke /path/to/cljrs`.

On macOS 26.5 arm64 and Java 21.0.2, ten fresh processes per runtime with
warmed dependency caches had median times of 631 ms for `parenox test` on the
JVM and 15.2 ms for `cljrs test`. The clojurust release build took 3m 08s and
produced a 41.2 MB executable. These timings cover this fixture's test
execution and runtime startup. [Pinned clojurust source](https://github.com/csm/clojurust/tree/793ad97e57cc797878a09c66771d651cfab1ee9b)

The expanded corpus adds lexical bindings and closures, `loop/recur`,
sequences, immutable collections, namespace loading, macros, dynamic
vars and exception data. `just native-run-smoke /path/to/cljrs` compares
the printed value and output of a portable script, checks command-line
arguments and reader branches, and verifies an exception's exit status.
`just portable-runtime-smoke /path/to/cljrs` now passes five tests and
ten assertions on each runtime.

`just native-run-smoke /path/to/cljrs` exercises the same files on the
pinned JVM and Clojurust. Repeated `require` loads the namespace once,
and `:as` and `:refer` resolve its public var. A cross-namespace macro
resolves its helper at its definition and evaluates the argument once.
Nested dynamic bindings are restored across `catch` and `finally`.
Both runtimes preserve exception data and write uncaught exception
diagnostics to stderr with exit status 1. Binding `*out*` to `*err*`
redirects `println` only on the JVM.

The mixed `clojure.test` fixture produced four tests, four assertions,
one pass, one failure, two errors, and exit status 1 on both runtimes.
Parenox's JVM runner sends the JSON report with source locations to
stdout and the test log to stderr. The pinned native runner sends its
human-readable counts, test output and exception data to stdout and
leaves stderr empty.

The [core.async fixture](../../tests/fixtures/portable-runtime/core-async/channel.cljc)
uses an unbuffered channel. Both runtimes let `go` transfer the value
and close the channel, and the consumer prints `[{:answer 42} nil]`.
Stdout matches byte for byte, stderr is empty, and both exit 0. The
[timeout fixture](../../tests/fixtures/portable-runtime/core-async/timeout.cljc)
adds `alts!!` with a `timeout` port. On JVM core.async 1.8.741 it has the
same outcome. Native exits 1 with empty stdout because `timeout`
returns a future and `alts!!` expects channel ports. Keep the backend's
existing scheduler for the covered exchange. The
[timeout port fixture](../../tests/fixtures/portable-runtime/core-async/timeout-port.cljc)
uses the JVM port directly. Its clojurust branch waits for the built-in
future in `go` and closes an ordinary channel. Both runtimes pass the
same data-win, timer-win, repeated-read and losing-take assertions.
Code that needs a portable timeout port can make this conversion at the
call site and keep clojurust's future API available elsewhere.
[Pinned native async built-ins](https://github.com/csm/clojurust/blob/793ad97e57cc797878a09c66771d651cfab1ee9b/crates/cljrs-async/src/builtins.rs)

Parenox ran three Medley 1.9.0 calls on both backends from a temporary
project with untouched upstream `src` and the pinned JVM dependency.
`find-first`, `dissoc-in` and `update-existing` printed
`[4 {:version 1} {:count 5}]` after the same log line and both exited 0.
The native run used an empty `PATH` and no Java environment variables.
Medley's full upstream suite passed 53 tests and 280 assertions on the
JVM. The native suite stopped on `unbound symbol: deftest` during loading
because the test namespace imports `deftest` in `:clj` and `:cljs`
branches. [Pinned Medley source and tests](https://github.com/weavejester/medley/tree/54f45abc16ecd30121d05ef52014af8c65d4635f)

| Capability | JVM | Clojurust |
| --- | --- | --- |
| Script and namespace loading | Clojure CLI classpath and aliases | `.cljc` or `.cljrs` with explicit source roots |
| Reader conditionals | `:clj` | `:cljrs` and legacy `:rust` |
| Script arguments | `*command-line-args*` | Arguments to an optional `-main` |
| Dynamic vars and output | Binding `*out*` to `*err*` redirects `println` | Custom dynamic vars passed the fixture. The `*out*` probe still printed to stdout. |
| Java interop and JVM dependencies | Project JVM and dependencies | Use the JVM backend for these projects |

The engine comparison ran the same Medley script in ten fresh processes
per runtime after one warm-up on macOS arm64, with dependencies cached.
The standalone embedding probe used `Runtime::builder` in tree-walk
mode, installed `cljrs-stdlib`, and evaluated forms with the clojurust
reader. It matched the portable script and Medley output and passed the
five portable tests. [Clojurust runtime builder](https://github.com/csm/clojurust/blob/793ad97e57cc797878a09c66771d651cfab1ee9b/crates/cljrs-runtime/src/runtime.rs)

| Option | Median fresh launch | Release executable | Coverage and upkeep |
| --- | ---: | ---: | --- |
| Project JVM via Parenox | 861 ms | 7.6 MB Parenox plus project JVM | Clojure 1.13 reference and JVM libraries |
| External clojurust via Parenox | 22.9 ms | 7.6 MB Parenox plus 41.2 MB cljrs | Verified portable corpus with a separately installed EPL-1.0 executable |
| Embedded clojurust probe | 11.0 ms | 7.25 MB standalone probe | Same measured portable cases and EPL-1.0 engine crates. The host owns runtime initialization and stream and process behavior. |
| Parenox Rust engine | Not part of this Medley trial | Not part of this trial | Own evaluator for a smaller subset; see the script trial below |

Keep the external backend in `parenox-runtime` for the current release.
It covers the tested portable cases and keeps Clojure CLI compatibility
and native engine upgrades independent. The embedding measurement shows
the size and startup potential of a narrower host. Future adoption needs
a host API that can preserve streams, failure reporting and cancellation.

The built-in evaluator now also runs supported files using
`parenox run --backend parenox`. It does not delegate to clojurust,
Babashka or the JVM. Keep the two runtime tracks separate: the JVM has
project dependency and Java interop support; the built-in engine targets
portable scripts and reports missing features. Use the
[Babashka launch trial](../../benchmarks/README.md#built-in-script-runner-versus-babashka)
to compare startup without conflating it with language coverage or
interpreter throughput.

### Pinned URI editor measurements

On macOS 26.5 arm64 with Rust 1.100.0, the same URI checkout used five Clojure
files under `src` and `test`. Both builds located `percent-decode` and detected
and cleared the exact same unsaved typo in each pair of edits.

| Workload | Baseline `6125176` | Iteration `3b4f056` |
|---|---:|---:|
| Fresh CLI check median, 50 processes | 3.20 ms | 3.36 ms |
| Fresh LSP initialize median, 10 subsequent processes | 2.12 ms | 2.20 ms |
| Warm edit and diagnostic p95, 200 edits | 0.415 ms | 0.420 ms |
| Warm hover p95 | 32 µs | 29 µs |
| Warm definition p95 | 37 µs | 35 µs |
| LSP resident memory after edits | 5.80 MiB | 5.81 MiB |
| Release binary | 4,661,024 bytes | 4,762,144 bytes |

The first interactive startup also showed a 311 ms sample on the iteration
build. The subsequent launches used warmed filesystem caches. The warm
timings cover the stdio round trip. Run `just uri-editor-bench /path/to/uri`
and pass a second argument to compare a separately built binary.

### Performance and correctness

- Run `just agent-loop` for regressions in the existing incremental path. Verify that warm diagnostics and definition targets match a clean session after source, alias and dependency changes. Check that CLI and editor diagnostics agree on the same revision and that stale editor results are discarded.
- Measure end-to-end cold startup, peak and idle RSS, idle CPU, release binary size and p95 editor latency on fixed inputs. Include an unsaved edit with a diagnostic, hover, navigation and their protocol overhead. Measure explicit runtime invocations with their child processes included. Compare the equivalent editor and CI workflows on the same hardware and report diagnostic accuracy and unsupported features alongside performance.
- Use one analysis process per workspace and block on incoming requests while idle. Keep warm edits within 50 ms p95 on the pinned pilot projects as an initial target. Set a peak RSS budget once the two project baselines are recorded and preserve the clinic baseline with each added feature.

## Two checker iterations on project source

### Contracts, comprehensions and String members

- `s/fdef` checks each fixed `s/alt` branch against the corresponding
  `defn` body and callers in other namespaces. The JVM spec instrumentation
  accepts the zero-, one- and two-argument branches of the same contract and
  rejects incorrect argument types. Same-arity alternatives and nested regex
  arities are not modeled. Callback `s/fspec` still uses `s/cat`.
- [Crabjure at `a1a1f322`](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/crates/crabjure-resolver/src/visitor.rs)
  gathers all `for-like` binding names to avoid unresolved-name findings.
  Parenox binds sequentially instead: in `[x ["ab"] x x]`, the second source
  sees the previous `x`, and the body sees a character. Tests adapt the map-entry
  iteration in the pilot's `feature/command.clj` and URI traversal in
  `feature/file_management.clj`. JVM checks distinguish the first source
  expression (evaluated immediately) from the lazy `for` body. Deferred
  exception classes are not tracked individually.
- On the JVM, `(.indexOf "😀." ".")` returns 2, and a String-hinted nil receiver
  still throws. The checker covers `startsWith(String)`, `endsWith(String)`
  and `indexOf(String)`. Type hints select the class without proving non-nil.
  Code-point and offset overloads report incomplete coverage.

### Dependency source and PostgreSQL corpus

The pinned Clojure LSP pilot (`1e93ac58bede574786c5cc75b0fd3a51bc224f7a`)
uses Maven artifact `com.github.clojure-lsp/lsp4clj 2.0.1`. A check with
`--deps` discovers local source roots; it does not analyze Clojure source in
cached Maven JARs. It cannot take extra positional roots. The actual
[`:lsp4clj.coercer/range` declaration](https://github.com/clojure-lsp/lsp4clj/blob/1ff6c687f4e2af214d30df0d50749ea4a15b42c8/src/lsp4clj/coercer.clj#L31-L37)
is in `coercer.clj`. In a separate `parenox.edn`, set
`:dependency-sources` to that file from a v2.0.1 checkout and run
`parenox check --config /path/to/parenox.edn --deps playground/clojure-lsp/deps.edn --alias test`.
Both missing-`range` findings disappear. A checked call with no `:start`
now gets a missing-key error. With both keys present, the scalar
`(s/and integer? (s/conformer int))` checks remain incomplete. The JVM
accepts the valid sample but throws for `2147483648` as a line number.

Crabjure's resolver keeps source provenance and fetches matched namespaces
on demand. Parenox keeps explicit inputs and uses the existing Session:
editing or removing a dependency's spec rechecks its consumers, and
a dependent call's `s/fdef` error names the source contract file. There is
no artifact download, JAR index, or spec execution.

[Typespec HEAD `dfc58974f6ae1f6e4e90c2ad9686fd2ddce91f21`](https://github.com/HealthSamurai/typespec/commit/dfc58974f6ae1f6e4e90c2ad9686fd2ddce91f21)
was unchanged from the starting revision. Its pg tests exercise loop
fixed points, source contracts and use-site Java hints. Both checkers
accepted a numeric index loop adapted from `pg/fetch` and detected a
string back edge. The new [context-web-pg corpus](../../examples/context-web-pg)
compares the same source and the same EDN boundary without loading HTTP or
PostgreSQL. On the `reduce-separated-old` pattern from
[`context-clj/pg` at `aa8ea0eb`](https://github.com/context-clj/pg/blob/aa8ea0eb565e7f70f80f3248e6a83198628e1047/src/dsql/core.clj),
Parenox previously rejected `[field & more]` and did not detect
`(inc field)` as a type error. Both now accept the positive loop and
locate the same String/Number error in the negative loop. At that
checkpoint, Typespec narrowed an open map on `(s/valid? ::row row)`;
Parenox still reported the call as unmodeled and flagged the resulting
return type.

### Runtime and editor comparison

[cljrs HEAD `793ad97e57cc797878a09c66771d651cfab1ee9b`](https://github.com/csm/clojurust/tree/793ad97e57cc797878a09c66771d651cfab1ee9b)
was unchanged. `just portable-runtime-smoke /path/to/cljrs` passed three
tests and seven assertions per runtime: the same `.cljc` selects `:clj` on
Clojure/JVM `1.13.0-alpha11` and `:cljrs` on cljrs. Parenox checks the JVM
branch, not Java interop semantics on cljrs.

With JVM [nREPL 1.5.2](https://github.com/nrepl/nrepl/tree/7d67ef71e6957ecaa941b006f966053909de85c9)
and cljrs nREPL, both the reference client and Parenox exercised
`describe`, `clone`, `eval` and `close` on explicit loopback connections.
State survived two evals (value 42); a thrown exception produced
`eval-error` and then `done`. Both confirmed closure. In the same
`(binding [*out* *err*] (println "err"))` scenario, JVM nREPL sent `err`,
whereas cljrs sent `out`; cljrs omitted `root-ex`. Parenox preserves
the server's fields. A local test server covers timeout, mid-request
disconnect and an absent advertised operation. Timeouts do not cancel
evaluation on the server.

Both language servers handled the same unsaved extra `)` after
`(def first-value "😀")`: UTF-16 range `1:23–1:24` (zero-based). Both
cleared the error and showed the renamed declaration after the next
unsaved edit. cljrs keeps outline entries after a stray delimiter and
lists both reader branches; Parenox keeps completed declarations before
the error and shows the selected JVM branch. cljrs requests full-content
sync; Parenox accepts full-content and range changes. CLI/LSP regression
tests check matching argument findings from wave one and from an unsaved
dependency spec edit in wave two. The next editor task is jumping from a
spec reference to its source `s/def`.

### Pilot and clinic measurements

On macOS 26.7.1 arm64 with Rust 1.99.1, the unmodified pilot produced
the same diagnostics before and after both waves: 129 source files,
one error-severity missing-spec finding and 2,223 warnings. None was a
verified program error. The default pilot has no checked function bodies;
it measures source analysis, not body-check coverage. With the explicit
`lsp4clj` source, the two missing-range findings are gone. The 6 errors
and 2,337 warnings in that run include the additional source file;
all 6 errors are in that file, not the original checkout.

| Workload | Baseline | Wave 1 | Wave 2 |
|---|---:|---:|---:|
| Fresh pilot CLI median, 15 processes | 57.70 ms | 58.41 ms | 58.13 ms |
| Pilot analyzer median in those processes | 44.47 ms | 44.89 ms | 44.75 ms |
| Clinic warm round trip p95, 100 iterations | 67.7 µs | 74.4 µs | 67.7 µs |
| Clinic body edit p95, 100 iterations | 112.2 µs | 132.8 µs | 118.3 µs |

The CLI measurements alternate release binaries on the same pilot, with
two warm-up runs per binary excluded. `just agent-loop` found and fixed the
same three seeded clinic errors at each checkpoint. `just verify` passed
with both waves integrated, including the loopback nREPL tests.

## Follow-up: use named specs in code and navigate to their source

The [context-web-pg corpus](../../examples/context-web-pg) now passes
completely. Its negative files still report two type errors. In
`checked-row`, only the successful branch of `s/valid?` gets the row's
required keys and field types. There is no runtime call during analysis
and no false-branch complement. The pinned JVM can reject a map with a
correct `:title` if an extra qualified key fails its registered spec.
It also accepts a three-argument `s/valid?`; that argument is evaluated
but doesn't change lookup of a literal spec keyword.

The JVM uses the last repeated `s/keys` option and resolves colliding
unqualified fields by its own precedence. Parenox reports these cases
instead of using an ambiguous shape to narrow a value. Unqualifying
`:wire/nested/title` preserves `:nested/title`. An edit or removal of a
spec used only in a function body, including through a private helper,
invalidates the cached caller without rechecking unrelated functions.

Go to Definition resolves spec references in supported type forms and
direct `s/valid?` calls to the source key in `s/def`. Tests open a
reference in a portable file, jump to a closed file, shift the destination
in an unsaved buffer, then remove the declaration. Duplicate declarations
have no target.

`just verify` and `just agent-loop` passed. The raw Clojure LSP pilot
kept identical diagnostics (one missing-spec error and 2,223 warnings).
Alternating 15 fresh release processes per binary, median pilot CLI time
was 60.40 ms before and 61.06 ms after this follow-up. In nine alternating
clinic runs per binary, median warm p95 was 47.0 → 45.7 µs and body-edit
p95 was 71.1 → 77.3 µs. The clinic timings varied between runs.

The next precision case at that checkpoint was upstream `lsp4clj.coercer` 2.0.1:
`(s/and integer? (s/conformer int))` for the fields in `::range`.
Compare a normal integer, a string and an integer outside the Java int
range without conflating input validity with the conformed result.

## Checked JVM integer conformer

`lsp4clj` v2.0.1 uses the exact built-in pattern for `::line`,
`::character` and `::version`. A `Number` is not proof of `integer?`,
and an integer is not necessarily in the Java `int` range. The checker keeps
the predicate domain, the input on successful validation and the conformed
result separate. The successful input and result share the `Int32` value
range, but the checker does not equate their JVM classes.

Reproduce the scalar and nested-range cases on the Clojure/JVM version
pinned in `deps.edn`:

```sh
clojure -M tests/fixtures/spec-int-conformer.clj
```

| Input | `s/valid?` | `s/conform` |
|---|---|---|
| `42`, `42N`, or `84/2` | true | `java.lang.Integer` with value 42 |
| `"42"`, `42.0`, or `85/2` | false | `:clojure.spec.alpha/invalid` |
| `2147483648` or `-2147483649` | `ArithmeticException` | `ArithmeticException` |
| `9223372036854775808N` | `IllegalArgumentException` | `IllegalArgumentException` |

The fixture also checks both inclusive `int` bounds. Parenox models
these outcomes for direct scalar spec calls and rejects strings and known
overflow in typed `::range` inputs. It does not model the transformed
result of `s/conform` on the whole map, custom conformers, or dynamic spec
names. Very large ratio literals whose divisibility is unknown remain
unproven. [Spec API](https://clojure.github.io/spec.alpha/clojure.spec.alpha-api.html#var-conform)

The unmodified Clojure LSP pilot kept identical diagnostics: one
missing-spec error and 2,223 warnings. The run with the real v2.0.1
`coercer.clj` loaded through `:dependency-sources` went from 6 errors
and 2,337 warnings to 5 errors and 2,329 warnings. All nine removals
are in the dependency: `::line`, `::character`, `::version`, two other
uses of `integer?`, and the `::severity` spec. There were no new
diagnostics. A separate caller using that same source now passes an
ordinary `::range` and gets two type mismatches for a string and for
overflow at `:start :line`, instead of four unproven checks.

In 15 alternating fresh processes per release binary, median pilot CLI
time was 52.82 ms before and 52.35 ms after. The clinic edit scenario
still found and fixed all three planted errors. The checkout was not
modified.

## Fixed-precision integer predicate

The fixture in `tests/fixtures/spec-int-conformer.clj` checks the
[`:error/code` declaration in lsp4clj 2.0.1](https://github.com/clojure-lsp/lsp4clj/blob/1ff6c687f4e2af214d30df0d50749ea4a15b42c8/src/lsp4clj/coercer.clj#L17-L18)
on the Clojure/JVM version pinned in `deps.edn` (`1.13.0-alpha11`).

| Value | JVM class | `integer?` | `int?` | `s/conform :error/code` |
|---|---|---|---|---|
| `2147483648` | `Long` | true | true | `2147483648` |
| `1N` | `clojure.lang.BigInt` | true | false | invalid |
| `(biginteger 1)` | `java.math.BigInteger` | true | false | invalid |
| `:failed` | `clojure.lang.Keyword` | false | false | `:failed` |
| `"failed"` | `String` | false | false | invalid |
| `1/2` | `clojure.lang.Ratio` | false | false | invalid |

The checker tracks the fixed-precision class and numeric range separately.
For example, the reader reduces `2/2` to a `Long`, while
`9223372036854775808/9223372036854775808` produces a `BigInt` with the
same numeric value. A successful `(s/conform ::line 1N)` produces an
`Integer` that satisfies `int?`. A successful `s/valid?` check of
`::line` on its own proves the input range and preserves any existing
class evidence. A shadowed `int?` is checked as an ordinary call and
provides no built-in narrowing.

### Pilot results

Baseline `fd2410f` and the updated build use the same pinned Clojure LSP
checkout. The second run adds the upstream `coercer.clj` through
`:dependency-sources` in a temporary `parenox.edn`.

| Run | `PNX9001` errors | `PNX9001` warnings | `PNX9002` warnings | Checker time (ms) | Median CLI time (ms) |
|---|---:|---:|---:|---:|---:|
| `just pilot-check json` | 1 → 1 | 864 → 864 | 1,359 → 1,359 | 53.52 → 53.26 | 65.71 → 65.86 |
| Pilot with `coercer.clj` | 5 → 4 | 970 → 969 | 1,359 → 1,359 | 56.46 → 54.27 | 66.65 → 66.95 |

Checker time comes from the JSON reports. The median CLI time includes
process startup and JSON output over 15 alternating fresh processes per
release binary on an Apple M1. Both pilots still exit 1 for remaining errors.
The dependency run removes the `Unsupported type int?` error in
`:error/code` and the custom-predicate warning on the `int?` stage of
`:file-event/type`.

- **Confirmed type errors.** A separate caller using the same dependency
  source accepted `:failed`, `2147483648` and `(s/conform ::wire/line 1N)`.
  Passing `1N`, `"failed"` or `1/2` to the typed function produced a
  `PNX2322` error at each argument.
- **Incomplete checks.** Passing a general `integer?` argument produced
  `PNX9004` (error severity) because its class could not be verified.
  The enum map predicate and conformer stages of `:file-event/type` still
  report `PNX9001`. The input shape of `:error/code` is supported.
  Direct `s/conform` on that spec and arbitrary conformers remain unchecked.

`just verify` and the pinned JVM fixture passed. `just agent-loop` found
and fixed all three deliberate clinic errors. In the 100 warm requests,
median round-trip time was 33.3 → 25.9 µs and p95 was 119.6 → 41.0 µs
in the sampled runs.

### Workspace build measurements

With Rust 1.100.0 on the same machine, a clean locked release build took
31.28 → 38.46 s across the combined feature and crate split. The baseline
also took 36.29 s in a second source directory. After touching only
`src/output.rs`, a warm release rebuild took 21.25 → 5.36 s. Cargo
rebuilt the root package alone after the split. The release binary grew
from 6,140,176 to 6,175,456 bytes. `cargo tree --locked -e normal,build`
showed the same third-party packages.

## Literal enum map conformer

[`:file-event/type` in lsp4clj 2.0.1](https://github.com/clojure-lsp/lsp4clj/blob/1ff6c687f4e2af214d30df0d50749ea4a15b42c8/src/lsp4clj/coercer.clj#L9-L13)
uses `int?` followed by two lookups in the same map. The predicate lookup
checks truthiness. The conformer returns the corresponding keyword.
On the pinned JVM, the map alone finds `:created` for both `1` and `1N`,
while the spec rejects `1N` at `int?`. Missing keys, false, nil and
`:clojure.spec.alpha/invalid` map results all fail conformance.

Parenox proves the input set `1 | 2 | 3`, narrows the true branch of
`s/valid?` to possible input keys, and infers the corresponding result of
a direct `s/conform` on the named spec or its alias. The project cache
rechecks consumers if an enum key or result changes, including a result
edit that leaves the accepted keys and source spans unchanged. Decimal
integer keys also work in ordinary literal maps and direct lookups.

The pattern requires a unique, earlier literal map in the same file,
with at most 32 decimal keys in the signed 32-bit range. The reader may
prove an integer's class and range without proving its exact value for a
radix or ratio spelling. Such a value remains unproven at a typed enum
call. Computed maps, different predicate and conformer maps, direct
conformation of a whole event map, and export of finite integer domains
remain outside this slice.

| Pilot | Errors | `PNX9001` warnings | `PNX9002` warnings | Median CLI time (ms) |
|---|---:|---:|---:|---:|
| `just pilot-check json` | 1 → 1 | 864 → 864 | 1,359 → 1,359 | 66.10 → 61.97 |
| With upstream `coercer.clj` | 4 → 4 | 969 → 964 | 1,359 → 1,359 | 68.43 → 64.90 |

The median covers 15 alternating fresh processes per release binary on
an Apple M1. The ordinary pilot kept the same codes, severities and source
spans. The dependency run removed three warnings on the literal map's
integer keys and two on the enum stages of `:file-event/type`.

A typed caller using the upstream `::file-event` accepts codes 1, 2 and 3.
It reports `PNX2322` at inputs with code 4, `1N` or `"1"`, and
`PNX9004` when only `int?` is known for the code. A direct scalar
`(s/conform :file-event/type 1)` satisfies a `:created` result contract.

`just verify` passed 643 tests, and both conformer fixtures passed on
the pinned JVM. `just agent-loop` fixed all three deliberate clinic
errors. Across five alternating clinic runs of 100 warm requests each,
the median of the run p50 values was 26.3 → 27.7 µs, and the median of the
run p95 values was 35.0 → 39.0 µs.

### Keyword enum tables

The same literal-table pattern accepts `keyword?` keys and produces fixed
integers. On Clojure 1.13.0-alpha11, the 25 completion item kinds and two
insert-text formats in lsp4clj 2.0.1 return the `Long` values in their
tables. Accepted keys include exact qualified entries and entries mapped
to zero. False, nil, and the invalid marker remove entries from the domain.
The invalid marker is also excluded as an input key. The checker exports
the finite keyword domain for consumers using externs without source.

The configured pilot went from 2,309 to 2,293 warnings with zero errors.
Twelve enum-stage warnings disappeared from completion, symbol, code
action, inlay hint, and test tree specs. Four dependent collection-shape
warnings disappeared. Computed inverse tables and wider numeric outputs
remain analysis gaps. [JVM fixture](../../tests/fixtures/spec-keyword-enum.clj)

## Signature help and LSP data contracts

Parenox and Clojure LSP 2026.05.05-12.58.26 returned identical signature
help for the call to `get-active-parameter-index` in a temporary copy of
the pinned project's `signature_help.clj`. The integration test covers
overloads, variadic arguments, aliases, lexical shadowing and an unsaved
call missing its closing delimiters. Core built-ins and externs without
source declarations remain outside this slice. [Clojure LSP signature help](https://clojure-lsp.io/features/#signature-help)

The dependency pilot removed the `:kind map?` and repeated `:message`
errors, leaving two errors and 2,322 warnings. A typed caller using the
real specs rejects a keyword key in `::changes` and a missing `:message`
in `::diagnostic`. The upstream `::edits` element collection still lacks
`:kind`, and the upstream `::message` value spec is absent.

Across 15 alternating release runs, median CLI time was 61.76 → 65.33 ms
for the ordinary pilot and 63.37 → 66.98 ms with dependency source.
The clinic scenario fixed all three planted errors. The median warm p95
across five clinic runs was 42.3 → 40.8 µs. `just verify` passed 647
tests and `just pilot-navigation-smoke` passed.

## Range formatting and the identity predicate

On a misindented line in a temporary copy of the pinned
`signature_help.clj`, applying either server's range edits produced the
same file. Clojure LSP returned an edit for the enclosing form. Parenox
returned one insertion on the selected line. A sweep of 744 selections
across 248 pilot files preserved unselected bytes and was idempotent.

The pinned JVM fixture confirms that `identity` accepts `0`, empty
strings and empty collections in spec, while nil, false and the spec
invalid marker fail. The dependency pilot removed `Unsupported type
identity` and retains the `any?` error. The ordinary pilot kept identical
diagnostics. The source `:error` arm of `::any-or-error` still has an
unchecked conformer, so a typed caller passing false reports `PNX9004`.

Median CLI time over 15 alternating runs was 64.92 → 65.03 ms on the
ordinary pilot and 66.94 → 66.62 ms with dependency source. Clinic warm
p95 was 37.8 → 39.2 µs across five runs. `just verify` passed 653 tests,
and the clinic scenario fixed all three deliberate errors.

## The universal spec predicate

The Clojure 1.13 fixture accepts nil, false and ordinary values for
`any?`. Spec conformance rejects the reserved `::s/invalid` marker.
Parenox tracks this distinction in named specs, checked arguments and
collections with an explicit `:kind`. The pinned Clojure LSP pilot
with `lsp4clj` went from one error to zero.

Parenox also checks `(s/coll-of any?)` without `:kind`. The accepted
domain includes queues, lists, vectors, sets and maps. Map entries count
as elements, and the reserved invalid marker is excluded only at the
element boundary. Conformance can rebuild sequence-like inputs as lists.
The dependency pilot lost one warning for its command arguments spec.
The ordinary pilot's 2,224 findings matched the preceding build.

For lsp4clj's `::locations`, the checker now preserves the nested location
map as the collection's element type, including through externs. The
input check distinguishes empty maps, nonempty maps that yield entries,
and entry values whose key and value each satisfy the location shape.
A successful `s/valid?` exposes that shape to sequence operations such
as `first`. The [pinned JVM fixture](../../tests/fixtures/spec-location-collection.clj)
also covers invalid values, range overflow and conformance that rebuilds
a map entry as a plain vector.
With the lsp4clj source loaded, the pinned pilot kept zero errors and
reported 2,312 warnings, down from 2,321. Warnings for unkinded collection
specs fell from 28 to 19.

Nested `s/conform` now handles known vectors of closed maps with
unqualified keys. It resolves each required child spec, distinguishes
`::s/invalid` from a thrown overflow and stops after a failing vector
element. Editing a nested conformer invalidates callers even if their
input type is unchanged. Open or registry-sensitive maps and nonempty
collections outside the modeled result shapes still report an analysis gap.
The pinned pilot kept its 2,312 warnings and zero errors.
In ten alternating release CLI runs of that pilot, median time moved
from 113.6 ms to 118.7 ms. Timing ranges overlapped from 96.4 ms to
143.2 ms, so this run does not establish the size of a change.

For a location map entry, equal values can still yield different JVM
objects. The checker preserves a `MapEntry` when child conformers
retain both objects and yields a vector when a child changes, as in
`BigInt` to JVM `Integer`. The JVM fixture verifies identical reuse
with cached boxed integers at -128 and 127, and tests 128 against the
local VM's cache behavior. When identity cannot be proven, Parenox
reports `PNX9001`. The quoted-map CLI example now checks completely.
The pinned pilot still had 2,312 warnings and zero errors. In ten
alternating release runs across the combined snapshots, the median
was 70.4 ms before the change and 66.1 ms after it.

### Text edit collections

Lsp4clj 2.0.1 defines `::text-edit` with required `:new-text` and
`:range` fields. Its three collection specs use `s/coll-of` without
`:kind`. The [JVM fixture](../../tests/fixtures/spec-text-edit.clj)
confirms that conforming lists and sequences produces a persistent list
in encounter order. Nested positions become JVM `Integer` values, and
an invalid element stops conformance before any later overflow.

Parenox now checks this reconstruction for lists and sequences of known
length and preserves provably empty sets and vectors. Nonempty sets,
unbounded collection shapes and open or registry-sensitive map shapes
still produce a conformance gap. The CLI regression exports and validates
the required fields and the return contract for a conformed list. It
then deletes the provider source, checks the imported return as a list
and rejects six invalid inputs with diagnostics pointing to the externs.
For a small direct hash set literal, the checker tracks each input
member before joining their types. Conformance yields a set of converted
edits. Traversal order is unspecified by the static model. When one
member rejects and another overflows, either result is possible. The JVM
fixture reproduces both outcomes by varying a map field that affects its
hash. The same fixture shows how reinsertion into a sorted set can invoke
its comparator with converted values. General `set?` inputs keep a gap.

The pinned pilot's diagnostics matched before and after the change. With
the lsp4clj source configured, 130 files produced 2,312 warnings and zero
errors.

### Folding range collections

The `::folding-ranges` input is a collection of maps with required
`:start-line` and `:end-line` and a modeled optional `:kind` predicate.
Lsp4clj 2.0.1 leaves five child value specs unregistered. The checker
retains presence constraints and modeled fields inside the collection,
including on the successful side of `s/valid?`. It reports the missing
value specs individually. Adding the registration in another source file
updates the checked callers. The [JVM fixture](../../tests/fixtures/spec-folding-ranges.clj)
also covers late conversion of a coordinate and the reserved invalid
marker.

With the pinned lsp4clj source configured, the pilot reported 2,309
warnings and zero errors. Three unkinded collection warnings were
removed at lines 174, 356 and 418 of `coercer.clj`.

A named spec backed by core `keyword?` rejects
`:clojure.spec.alpha/invalid`. Parenox models that domain through
`s/valid?`, `s/conform`, aliases, and both orders of `s/and` with `any?`.
In a folding range input the known optional `:kind` field rejects the
sentinel when present. Ordinary keyword predicates and map annotations
continue to accept it. The narrower type round-trips through externs
as an `s/and` of `keyword?` and `any?`. The pinned pilot's diagnostics
matched before and after this refinement.

`s/conform` models closed keyword maps with known presence, including
qualified fields declared by `:req` and `:opt` and unqualified fields
declared by `:req-un` and `:opt-un`. It checks required keys first,
leaves absent optional keys out of the result and uses the registered
child conversion for present keys.
Fields with missing registrations retain their values and the checker
reports the missing registration. A new registration rechecks consumers
that depend on the enclosing spec. Known ordered collections, small hash
set literals and two-element map entries use the same child conversions.
An extra qualified key uses a self-contained registered conversion from
the same file or a namespace loaded through an explicit `ns` `:require`
or `:use`. This can rebuild a map entry when conversion
changes the identity of one of its values. The cache tracks registration
origin and conversion, so a consumer is checked again after the registration
moves or its output changes. Unavailable and unsupported registrations,
unproven loads, and open input shapes report analysis gaps. Aliases and
composite extra specs need load evidence for their child registrations.
[JVM optional-key fixture](../../tests/fixtures/spec-optional-keys.clj),
[JVM qualified-key fixture](../../tests/fixtures/spec-qualified-keys.clj),
[JVM extra-key fixture](../../tests/fixtures/spec-extra-registry.clj)

For lsp4clj's `:error/code`, `(s/conformer second)` unwraps the tag
from a choice of core `keyword?` and `int?` predicates. A successful
conversion preserves the original object. The checker models the fixed
integer or non-sentinel keyword input, the conformed value and the
sentinel on failure. It retains identity when that conversion runs on a
map field and supplies the input domain in source-free externs. Runtime
checks require evidence that the spec and the registrations reached
through its aliases or fields are loaded. A direct `:require` or `:use`
provides that evidence. The same source file also provides it.
[JVM error-code fixture](../../tests/fixtures/spec-error-code.clj)

The two inverse completion-item enums in lsp4clj use `integer?` and
`clojure.set/map-invert`. Fixed and arbitrary-precision classes with the
same integer value match the same code. Exact values survive a checked
`int` conversion, including when it is nested inside another conformer.
Parenox proves a bounded inversion from earlier non-dynamic literal vars
with unique codes. It checks registry load evidence, models the inverse
map as literal data and exports a standalone `(s/and integer? #{...})`
input contract. The fixture checks representation equality, a nested
map, `MapEntry` reconstruction and the marker as ordinary map data.
[JVM inverse enum fixture](../../tests/fixtures/spec-inverse-enum.clj)

The lsp4clj `:markup/kind` string set accepts `"plaintext"` and
`"markdown"`. `s/conform` keeps the original string object. A general
`String` can conform to either literal or produce the invalid marker.
When `s/valid?` succeeds, the original value narrows to the accepted
strings. `::markup-content` uses that conversion for its `:kind` field
and preserves a `MapEntry` when its fields preserve identity. The finite
input domain round-trips through externs without the provider source.
[JVM markup fixture](../../tests/fixtures/spec-markup-content.clj)

For lsp4clj's `::documentation`, `s/or` chooses a string or a named
map spec and `(s/conformer second)` projects the conformed value.
Parenox models the two branches in order, including the invalid marker
and a field conformer's exception. It checks that the named
registrations are loaded and that source declarations cannot force a
forward branch before registration. A failed resolution on the JVM can
persist after a later registration. Early registry aliases and
initializers whose effects are unknown leave a coverage diagnostic.
Externs preserve the accepted string and map input shapes.
[JVM documentation fixture](../../tests/fixtures/spec-documentation.clj)

The inline map branch of lsp4clj's `::marked-string` requires
`:language` and `:value`. Without registered field specs, the keys
only need to be present. The checker retains the field coverage
findings and models conformance for a known input value. Adding a
registration can change an unchanged caller's behavior and triggers
rechecking. Registered inline fields export their constraints as part
of the string-or-map input contract.
[JVM marked-string fixture](../../tests/fixtures/spec-marked-string.clj)

The collection branch of `::contents` accepts strings and marked maps.
It accepts an empty map and rejects nonempty maps because their members
are map entries. A nonempty markup map can then conform through the
markup branch. Ordered conformance stops at the first invalid element
or exception. A literal hash set can be checked without assuming its
iteration order. The checker reconstructs a vector when conformance
changes either member of a `MapEntry`. A successful validation of a
broad map allows the empty case as well as the markup shape.
[JVM contents fixture](../../tests/fixtures/spec-contents.clj)

## Typespec comparison

The [Typespec demo](https://github.com/HealthSamurai/typespec/tree/8e2fe4e5dd411fc752429b66743c91a6f53a2bb7/demo)
at `8e2fe4e` gives both checkers the same seven Clojure files. Run
`clojure -M:check check --root demo --json` in the Typespec checkout. From
the Parenox checkout, run:

```sh
./target/release/parenox check /path/to/typespec/demo/src --allow-incomplete --json
./target/release/parenox check /path/to/typespec/demo/src --allow-incomplete --check-unannotated --json
```

Before the JVM method checks, Typespec reported 26 errors and six warnings.
Parenox reported 12 errors and
21 warnings by default, or 13 errors and eight warnings with
`--check-unannotated`. Both detect the missing `case` arm, nil passed to
`upper-case`, the status outside the declared set, swapped arguments, and
addition of line titles. Neither raw count measures accuracy: the reports
group findings differently and Parenox does not interpret Typespec's escape
directives. Compare individual source locations.

| Case in the demo | What the comparison shows |
|---|---|
| `export.clj:20,24,51` | Typespec finds the bad argument to `LocalDate.plusDays`, a nullable `Map.get` result, and a misspelled Java member. Parenox does not diagnose those calls. Its class-file reader already supplies JVM member metadata for completion. |
| `billing.clj:52` | Typespec rejects a string passed to a parameter constrained by `:pre`. Parenox reports the missing checked signature. On the pinned JVM, compiling with `*assert*` false skips the precondition; it is not unconditional type evidence. |
| `billing.clj:40` | Typespec flags the misspelled key inside a literal `get-in` path. Parenox does not flag this example. Extra keys are allowed in open maps, so a typo hint should not turn every undeclared key into a type error. |
| `intake.clj:10,25,41` | Typespec flags the optional parent of a required destructure, the omitted keyword argument, and nullable values used without testing `:missing`. Neither Parenox mode finds these demo errors. |

Start with JVM calls on known receivers and the required destructuring cases.
Use paired good and bad fixtures, including an unknown receiver and a nilable
Java result. The pinned JVM also shows that `[^String x] x` returns the input
unchanged: a hint can affect member resolution without proving a runtime
parameter contract.

With the bytecode checks and `--check-unannotated`, Parenox now reports
wrong arguments to `plusDays`, nil from `Map.get` at its dereference, and
the `getYears` typo. The typo is a warning with a suggested edit: on the
pinned JVM, a `^LocalDate` hint does not prevent that unresolved call from
reflecting successfully on a `Period` receiver.

For measuring quality, the
[coverage report](https://github.com/HealthSamurai/typespec/blob/8e2fe4e5dd411fc752429b66743c91a6f53a2bb7/features/F810-type-coverage.md)
is a useful model: it separates visited expressions, proved checks, unchecked
obligations, and assumptions. On this demo it counted 168 visited expressions
and 105 proved, with `complete: false`. Use the demo to catch regressions and
the pinned [Ring Core corpus](https://github.com/HealthSamurai/typespec/blob/8e2fe4e5dd411fc752429b66743c91a6f53a2bb7/docs/ring-core-check.md)
to measure new findings on real code.

### JVM parser alternatives

[Ristretto's class-file crate](https://docs.rs/ristretto_classfile/0.35.0/ristretto_classfile/)
can read, write, and verify JVM class files independently of its runtime.
Use it as a reference only: Parenox owns the class-file reader, classpath
lookup, and dispatch rules. The cold lookup cost came mostly from reading
the JDK archive directory, not decoding the class. Keep the reader and
reuse the archive directory within the session.

[Crabjure's Java analysis](https://github.com/ribelo/crabjure#features) uses
JVM reflection through JNI or a daemon. That is a reference for interop
behavior, not a bytecode parser to use in Parenox. [ClojureRust's interop](https://github.com/csm/clojurust#interop)
targets native Rust functions rather than JVM class files.

### Reuse decisions

Crabjure at `a1a1f32` describes itself as a proof of concept and has no
published crate. Its
[resolver](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/crates/crabjure-resolver/src/interop.rs#L84-L119)
checks for a Java name and whether it is static; it does not resolve
overloads. Keep JNI out of the analyzer. The useful ideas are its
[bounded, classpath-aware cache](https://github.com/ribelo/crabjure/blob/a1a1f3224d77f9e5d89de4ababf1aa2445e5ade1/crates/crabjure-jvm/src/cache.rs#L46-L83),
declarative macro contracts, and a fixed corpus for comparing findings and
latency.

Ristretto's `0.35.0` crates are MIT or Apache-2.0 and require Rust 1.99.1.
Keep `ristretto_classfile` as an external test reference, not a parser
dependency: compare descriptors, constructors, arrays, and bridge flags on
the same corpus. If we decide to trial a crate, start with
[`ristretto_jimage`](https://github.com/theseus-rs/ristretto/blob/v0.35.0/ristretto_jimage/README.md)
behind a separate experiment for JRE or jlink images that have
`$JAVA_HOME/lib/modules` but no `jmods`. Check the target images first:
[`0.35.0` does not read compressed resources](https://github.com/theseus-rs/ristretto/blob/v0.35.0/ristretto_jimage/src/index.rs#L185-L204).
Do not use the class loader or VM in analysis. The Maven resolver is only
a candidate for an explicit Maven backend, not a replacement for `tools.deps`.

The JVM cache now evicts entries instead of refusing to index new classes
at its limit. Each view holds up to 256 parsed classes and 64 misses, so
missing classes cannot evict useful entries. Tests cover 300 classes
and 270 misses. Refreshing the classpath compares ordered paths and JAR
metadata, including replacements at the same path. It discards stale
hits, misses, and cached checks without stat calls during Java call
resolution. Tests cover replacement, deletion, recreation, and precedence.
The LSP watches configured in-project JARs known at startup; other archives
are refreshed when the project reloads. Edits inside classpath directories
are not tracked.

Overload selection now uses a bytecode descriptor tied to the exact
source expression, separate from the Clojure flow type. This preserves
primitive widths, declared references, and JVM array classes in direct
chains without treating a nullable reference as non-nil. The witness
does not pass through arbitrary Clojure calls or reflection. A
[512-file benchmark](../../benchmarks/README.md#exact-java-descriptors-in-overload-chains)
tracks both coverage and time on this path.

Simple `let`/`let*` locals keep that evidence in their lexical bindings,
separate from flow values. Ordinary aliasing preserves the declared JVM
type; shadowing replaces it. The
[local benchmark](../../benchmarks/README.md#exact-java-descriptors-through-local-bindings)
exercises this separately from direct chains.

`loop`/`loop*` use a separate proof: the pinned JVM widens `int` to
`long` and `float` to `double`. Check all recognized lexical tail
`recur` paths, even dead branches, before installing a descriptor.
If a slot can require boxing, drop its proof and the proofs of aliases
that depend on it. Keep this separate from the runtime flow type, which
can still include nil or evolve across iterations.

Compound expressions receive a witness for their own source position,
not the position of a child expression. A normal `do` or simple `let`
can use its final expression's class. An `if` must prove compatible
classes from both source branches; one branch may be nil if the other
has a reference or array class. Runtime narrowing and a dead branch
alone do not prove the JVM's selected overload.

Array intrinsics derive compiler evidence only from a proved array
expression, not from its Clojure flow type. On the pinned JVM,
single-index `aget` on a reference array selects an `Object`-returning
helper even when the element's runtime class is known. Keep that
erasure for overload resolution and retain nullable component facts
for runtime flow checks.

[Java's six standard charset constants](https://docs.oracle.com/en/java/javase/21/docs/api/java.base/java/nio/charset/StandardCharsets.html)
are non-nil on a successful field read. Apply this only after
resolving the static field on `java.nio.charset.StandardCharsets`
with the `Charset` descriptor. Keep the compiler descriptor, the
possible effect of class initialization and the usual nullable result
for other reference fields. The
[pinned JVM fixture](../../tests/fixtures/jvm-standard-charsets.clj)
decodes a percent-escaped UTF-8 string like Clojure LSP's
`shared/unescape-uri` and also dereferences a genuinely nullable field.
On the pinned Clojure LSP checkout (`1e93ac5`), a full body check
removed precisely three false errors at `shared.clj:202`: the direct
finding and the two copies with caller notes. Both builds checked
1,486 functions across 129 files and reported 957 warnings with
`--allow-incomplete`. Errors fell from 45 to 42, and all other
diagnostic records were identical.

The three exact static overloads of
[`MessageDigest.getInstance`](https://docs.oracle.com/en/java/javase/21/docs/api/java.base/java/security/MessageDigest.html#getInstance(java.lang.String))
return a non-nil digest when they succeed. Keep the normal argument,
exception and descriptor checks. Don't assume the algorithm or
provider is available, and don't apply this to unrelated methods
with the same name or return type. The
[pinned JVM fixture](../../tests/fixtures/jvm-message-digest.clj)
checks the digest from Clojure LSP's `shared/md5` pattern, the two
provider overloads, and a parameter-tagged method value. An absent
provider can still yield nil from `Security.getProvider`.
On Clojure LSP `1e93ac5`, the full body check removed only the false
nullable-receiver error at `shared.clj:691`. Both builds checked
1,486 functions across 129 files and reported 957 warnings with
`--allow-incomplete`. Errors fell from 42 to 41.

## Conditional local choices

A binding such as `(when-not referred (or alias namespace))` returns
`alias` when `referred` is falsey and `alias` is truthy. Keep this
relationship for a single-body stock `when` or `when-not` with a
two-operand stock `or`. Refine the saved value only when a branch
proves both tests on the original locals. A shadowing binding does
not inherit that proof, and a non-nil test alone does not exclude
`false`. A modeled write to either core operator invalidates the
cached check.

The [pinned JVM fixture](../../crates/parenox-analysis/tests/fixtures/guarded_or.clj)
checks both paths and a missing guard that throws. On Clojure LSP
`1e93ac5`, the full body check removed only the nil error for
`chosen-alias-or-ns` at `add_missing_libspec.clj:675`. A truthy
value of unknown type still has an unchecked `symbol` conversion.
The exact diagnostic comparison went from 41 to 40 errors with 957
warnings in both builds. Both covered the same 1,486 functions across
129 files.

## String split limits

`clojure.string/split` passes its optional limit to JVM
`Pattern.split` as a signed 32-bit integer. Reject a proved
out-of-range fixed integer or `BigInt` at that argument and do not
infer a successful vector from the call. A `BigInt` beyond signed
64-bit range fails during the preceding conversion to long. Keep
the normal numeric argument check: the pinned JVM also accepts
in-range fractional values by truncation, including ratios and
decimals. The overflow rule does not apply to a replaced
`clojure.string/split`.

The [pinned JVM fixture](../../crates/parenox-analysis/tests/fixtures/split_limit.clj)
checks the limit `2` from Clojure LSP's `ident-split`, the limit
`-1` from its line splitter, both signed 32-bit boundaries, and
definite overflow. An input of unknown type still has an unchecked
number obligation rather than a definite range error.

On Clojure LSP `1e93ac5`, the unmodified snapshot kept identical
diagnostics: 40 errors and 957 warnings. In a separate copy, replacing
only the limit `2` at `rename.clj:15` with `2147483648` adds exactly one
`PNX2801` on that argument and changes no other diagnostic. Each check
covered 1,486 functions across 129 files.

## Constant format templates

For stock `clojure.core/format`, check sequential `%s`, `%d`, `%x`
and `%X`, plain width, zero-padded integer width, and non-consuming
`%%` and `%n`. The template must be constant; it may come from a
folded `str`. Extra arguments are allowed. The
[integer conversions](https://docs.oracle.com/en/java/javase/21/docs/api/java.base/java/util/Formatter.html)
accept fixed-width JVM integers, `java.math.BigInteger`, and nil, but
not Clojure `BigInt`. Report a mismatch only if no known alternative
is valid.
If any specifier is outside this subset, leave the whole template
unchecked instead of guessing its argument order.

The [pinned JVM fixture](../../crates/parenox-analysis/tests/fixtures/format_templates.clj)
covers the `%03d` form from Clojure LSP's library completion and the
`%02X` form from lambdaisland/uri. It verifies the accepted inputs
and exception classes for both decimal and hexadecimal conversions.
The first decimal-only check of Clojure LSP `1e93ac5` retained all prior
findings and added two coverage warnings, for `%.0f` and `%032x` in
`shared.clj`.
In a separate copy, adding a second `%s` without an argument at
`completion_snippet.clj:87` raised `MissingFormatArgumentException`
on the pinned JVM. The full check added exactly one `PNX2554` there
in addition to the two coverage warnings. Every check covered the
same 1,486 functions across 129 files. The callback wrapping the real
`%03d` call is still unchecked; the fixture isolates formatting
from callback analysis.

Adding hexadecimal conversions removed just the `%032x` warning
from Clojure LSP: 40 errors and 958 warnings, still covering 1,486
functions in 129 files. On lambdaisland/uri `e439c2c`, the warning at
`platform.clj:15` now points at the unproven `byte` argument, not the
template. The numeric range precondition does not rule out a ratio.
In a separate copy, replacing that argument with a string produced
one `PNX2322` instead of the warning, matching the pinned JVM's
`IllegalFormatConversionException`. All URI checks covered the same
39 functions in five files.

## Repeated checks of unannotated bodies

A `Session` configured with `with_unannotated_bodies(true)` reuses body
findings when the file and the project inputs it sees are unchanged. The
cache keeps findings before suppression, so report policy does not change
those results or force a recheck. The
[Clojure LSP and 512-file measurements](../../benchmarks/README.md#full-body-checks-on-clojure-lsp-and-512-files)
show a faster repeat check and body-only edit with identical diagnostics
and coverage. An EDN extern, spec, runtime load graph, modeled root
write, or classpath change still invalidates all cached unannotated
bodies. For changes to published source interfaces alone, the body
pass records which Vars it read, including lookups that found no
declaration. An export edit refreshes the dependent bodies in an
unchanged file. A wildcard refer depends on the namespace's exports as a
whole. Queries that read all the tables depend on all of them.
Rebuilt models publish their new interfaces before this comparison,
so a re-exported alias invalidates consumers of the alias as well.

Run `cargo run --locked --release --example unannotated_bench -- --contract-edit`
to check an edit that changes one 512-file project's source signature
from `int?` to `string?`. Only one consumer uses the contract. The
checker keeps all 16,354 bodies in scope, with identical diagnostics
to the earlier cache and to a fresh check. The edit rechecks 34
bodies instead of 16,354 and still reports the new argument error
at the consumer. Add `--shared-provider` to make all 511 consumers
use the same provider. The cache keeps checks for the 510 files
that only read its unchanged Var. Results are cached per file.

## Destructuring after narrowing a sibling field

Clojure LSP destructures `exit-message` and `options` from the same
map. On paths where `exit-message` is falsey, the variant that lacks
`options` can be impossible. Refresh the projected local after narrowing
the map, even if the remaining member of its prior union is unknown.
Removing the known nil alternative does not prove that the remaining
value is callable.

At `cli/src/clojure_lsp/main.clj:191:17` on `1e93ac5`, this removes
two false `PNX2322` errors (one each through rename and references).
All other findings and per-file coverage are identical: 38 errors
instead of 40, 958 warnings, and 1,486 functions across 129 files.
The [JVM fixture](../../crates/parenox-analysis/tests/fixtures/selected_map_options.clj)
also keeps a real failure: if the variant lacking `options` can take
the same branch, calling it still throws on Clojure `1.13.0-alpha11`.

## Exact URI-to-Path factory result

The [JDK URI overload of `Paths.get`](https://docs.oracle.com/en/java/javase/21/docs/api/java.base/java/nio/file/Paths.html#get(java.net.URI))
returns a `Path` when it succeeds. Keep the concrete receiver class
unknown: the file system provider chooses it. Do not extend the rule
to other descriptors or same-named classes. Virtual calls such as
`getParent` and `toString` still do not get a non-nil guarantee from
their bytecode descriptors.

On Clojure LSP `1e93ac5`, this removes three false receiver errors
for one expression at `shared.clj:196:11`, including two copies
reported through callers. The downstream string result remains
nullable. Both checks cover the same functions in all 129 files.
The [pinned JVM fixture](../../crates/parenox-analysis/tests/fixtures/jvm_uri_paths.clj)
checks URI conversion, a root path with no parent, a user-defined
`Path.toString` returning nil, and an unsupported URI scheme. A
separate checker case keeps the error when a namespace alias resolves
the same spelling to a Clojure Var instead of the JDK method.

## Lazy `keep` results

The two-argument `clojure.core/keep` checks its callback against the source's
element type and infers a lazy sequence of the callback's non-nil results.
This preserves `false`. A possible nil result lowers the minimum output
length to zero, while the source still bounds the maximum. When a standard
`identity` callback consumes a proven literal vector, the checker can keep
the exact surviving positions. Construction checks the operands immediately
and defers traversal and callback effects. `into` still checks its supported
`keep` transducer, and a standalone transducer reports its analysis gap.

The [source-path fixture](../../tests/fixtures/lazy_keep.clj) isolates the
filtering step in the pinned Clojure LSP `parse-source-paths` function. With
a contract for the input vector, the checker proves the resulting sequence
contains only strings. The pinned JVM fixture check agrees on `nil`, `false`,
and the callback throwing when the lazy sequence is read.

Default CLI diagnostics match on Clojure LSP `1e93ac5` and Malli `91d3c1b`.
With `--check-unannotated`, Malli's 1,124 checked functions yield the same
diagnostics. Clojure LSP still checks 1,486 functions and reports 51 errors
and 949 warnings, up from 42 and 929. The nine additional errors point to
three source locations across repeated checked call paths. They concern the
nullable result of `name` on a symbol and two dereferences of a `JarFile`
whose earlier dereference does not currently narrow the callback's receiver.

Across ten alternating release runs per build and project, median analyzer
time for full body checks moved from 149.17 to 151.45 ms on Clojure LSP and
from 66.70 to 66.11 ms on Malli.

## Java time projections

On a successful call, `LocalDateTime.toLocalDate` and
`LocalDateTime.toLocalTime` return a date and a time, respectively.
`OffsetDateTime.toInstant` and `ZonedDateTime.toInstant` return an
`Instant`. The checker uses these guarantees for the matching descriptors
on the final JDK classes. A call through an overridable interface can still
return nil.

On Malli `91d3c1b` with `--check-unannotated`, this removes three false
receiver errors in `malli/experimental/time/generator.cljc`. Both versions
check 1,124 functions across 70 files, with 425 warnings. The
[pinned JVM fixture](../../crates/parenox-analysis/tests/fixtures/jvm_time_projections.clj)
also covers a nullable receiver, an interface implementation returning nil,
and a conversion that throws on overflow.

## Indexed lazy callbacks

Direct `map-indexed` and `keep-indexed` calls check the callback with a
zero-based JVM index followed by the source element. A bounded source gives
the checker an upper limit for the index. Mapping preserves the source
length on a normal traversal. Keeping drops nil results and retains false,
and its length can shrink. Construction checks operand evaluation separately
from traversal. The single-argument calls report an analysis gap for the
stateful transducer.

On a fixed ordinary vector, the stock `vector` callback gives the lazy
result an exact index and value at each position. `into []` also checks a
single `map-indexed` or `keep-indexed` transducer over a fixed ordinary
vector or nil. Callback invocations run eagerly in this context. Filtering
keeps the original input ordinals, and element errors point to the written
element after the synthesized index.

`just pilot-diff-full` found identical diagnostics and coverage for both
changes on Clojure LSP `1e93ac5` and Malli `91d3c1b`. The direct-call
support moved median analyzer time from 170.82 to 172.20 ms on Clojure LSP
and from 75.04 to 75.15 ms on Malli over 20 alternating runs per project
and build. The transducer and fixed-position changes moved those medians
from 148.58 to 148.50 ms and from 62.97 to 62.52 ms over 40 runs each.
The [pinned Clojure implementation](https://github.com/clojure/clojure/blob/clojure-1.13.0-alpha11/src/clj/clojure/core.clj#L7187-L7282)
defines the callback order and nil filtering.

## Names of constructed symbols

`symbol` preserves the name supplied as a string or keyword. The checker
carries that evidence through local bindings, compatible branches and
repeated calls to `symbol`. This gives `name` a string result on those
values. A symbol from an open input still has a nullable name. On the
pinned JVM, even `(qualified-symbol? (symbol "scope" nil))` returns
true, and `name` on that value returns nil.

The comparison on pinned Clojure LSP and Malli found identical diagnostics
and coverage. In 20 alternating runs per project and build, median analyzer
time moved from 148.49 to 147.97 ms on Clojure LSP and from 62.63 to
62.30 ms on Malli.

## A shared local in conditional threading

A short `cond->` or `cond->>` can use the same local to decide whether
to construct a collection and whether to update it later. The checker
tracks one shared local across the steps. It uses stock `and`, `or`, and
`not` to relate the decisions when the test completes successfully.

Repeated calls to `seq` on an open input can yield different results.
A custom `Seqable` on Clojure `1.13.0-alpha11` can skip a step on its
first `seq` call and take a later step on its second. The comparison on
pinned Malli and Clojure LSP retained the same diagnostics and coverage.
Across 20 alternating checks per build and project, median analyzer
time moved from 152.96 to 153.51 ms on Clojure LSP and from 64.97 to
65.68 ms on Malli.

## Java cursor adapters

`iterator-seq` and `enumeration-seq` check for a non-nil implementation
of the corresponding Java interface. They return nil for an exhausted
cursor and a lazy sequence with unknown element types otherwise. The
first availability check runs immediately. Reading an element can run
cursor code later and can return nil as an element.

`Collections.enumeration` and `entries()` on an exact JDK `JarFile`
or `ZipFile` return non-nil enumerations on normal completion.
An overridable `entries()` can return nil. The
[JVM fixture](../../tests/fixtures/jvm-sequence-adapters.clj) checks both
calls and exercises delayed reads and a real override returning nil.

On Clojure LSP `1e93ac5`, full body checks now report the nullable
`entries()` result at one call site in `feature/java_interop.clj:39`
across four checked paths. The 949 warnings and coverage of 1,486
functions are unchanged. Malli `91d3c1b` keeps its diagnostics and
coverage of 1,124 functions.

Over 40 alternating release runs per build and project, median analyzer
time moved from 154.15 to 154.04 ms on Clojure LSP and from 63.62 to
63.50 ms on Malli.

## Resource scope in `with-open`

The standard macro binds resources in order and closes them in reverse.
The checker visits its initializers, body and implicit JVM calls to
`close`. A failed later initializer still closes earlier resources.
An exception from cleanup replaces a pending result or exception on that
path. An empty binding vector preserves the ordinary body and permits
tail `recur`. The lexical scope is shared with navigation.

On Clojure LSP `1e93ac5`, this checks the implicit cleanup in
`feature/java_interop.clj:67`. Full body checks report seven additional
nullable receiver findings across two expressions at that site.
Coverage remains 1,486 functions, and Malli's diagnostics and coverage
are unchanged. The stdio language server shows a resource's inferred
type on hover and updates it after an unsaved initializer edit.

Over 40 alternating release runs per build and project, median analyzer
time moved from 187.18 to 185.75 ms on Clojure LSP and from 82.83 to
83.13 ms on Malli.

## Local references in JVM calls

Go to Definition and Find References follow the receiver and written
arguments of JVM member forms, including nested member syntax.
A bare dotted operator uses that scope when the source and referral
information establish that it is JVM shorthand. A referred macro
keeps its own argument scope.

In the stdio editor probe, Go to Definition on `input` in
`(.read input)` resolves to the binding in `with-open`. Find References
returns both the binding and the receiver, including after an unsaved
initializer edit.

In seven alternating pairs of 100,000 stdio definition requests, the
median whole-process time was 0.71 s with null results and 0.80 s when
each request returned the resource binding. Both measurements include
startup, the initial document check and response serialization.

## Single-symbol syntax quotes

A syntax quote containing just a symbol produces a symbol with a
non-nil name. A written qualifier also proves that the result is
qualified. This covers syntax-quoted aliases and auto-gensyms.
The checker keeps this fact through private calls and checks for
its loss when a later loop iteration supplies a different value.
Collection templates and unquoted expressions retain their expansion
diagnostics.

On Malli `91d3c1b`, specializing `qualify-in-ns` for syntax-quoted
arguments removes six false `re-matches` argument errors and 30
warnings in `test/malli/generator_ast.clj`. The generic call can
still receive a qualified symbol with a nil name. Malli still
covers 1,124 functions. The Clojure LSP findings and coverage
remain the same.

Across 40 alternating release runs per build, median analyzer time
moved from 190.50 to 189.90 ms on Clojure LSP and from 81.42 to
81.14 ms on Malli.

## Composed mapping transducers

`into []` and `into {}` check compositions of stock `map` and
`map-indexed` transducers over a fixed ordinary vector, list or nil.
The checker evaluates the callback expressions before the collection
and runs all stages for each item in order. A throwing callback ends
the traversal. Numeric map keys and fixed vector positions retain
their types.

An editor fixture follows the parser-building pattern in Malli with
`(into {} (comp (map name) (map-indexed vector)) [:left :right])`.
Hover shows `{0: "left", 1: "right"}`. Replacing `:right` with `7`
in the unsaved buffer reports the bad argument on that number.

Full body checks on the two pinned projects produced the same findings
and coverage. In 40 alternating release runs per build, median analyzer
time moved from 196.07 to 192.47 ms on Clojure LSP and from 79.00
to 78.12 ms on Malli.

### Filtering before indexing

For vector results, composed stages can also use `filter`, `keep`
and `keep-indexed`. Each indexed stage counts the values that reach
that stage. A conditional filter gives subsequent ordinals an interval
and bounds the output length. `keep` and `keep-indexed` drop nil
and preserve false.

For `(into [] (comp (filter some?) (map-indexed vector))
[nil false nil :tag])` the editor shows `[[0 false] [1 :tag]]`.
Replacing the second nil with `:inserted` in the buffer adds
`[1 :inserted]` and shifts `:tag` to index 2.

Both pinned projects retained the same findings and coverage. Over 40
alternating release runs, median analyzer time moved from 153.47 to
153.96 ms on Clojure LSP and from 64.16 to 63.86 ms on Malli.

Recursively checking the source keeps the transducer's callback
preparation and execution in separate stack frames. In an unoptimized
x86-64 Linux build, the composition-specific frames held during source
recursion shrank from 7,456 to 1,176 bytes per level. The 120-level
regression test checks on a 2 MiB thread.

### Ordering bounded integers

The four core ordering operators compare closed bounds when both operands
are JVM fixed-precision integers. For an index in `[0, 2)`,
`(< index 2)` is true and `(> index 1)` is false. When the bounds allow
both outcomes, the result remains Boolean. Direct calls and known
`apply` spreads share the same inference. Operands still evaluate eagerly,
and the comparison itself stops after the first false pair.

The expected values in the bounded-ordering fixture agree with Clojure
1.13.0-alpha11. Both pinned projects produced the same findings and
coverage in 40 alternating release runs. Median analyzer time moved from
162.08 to 161.51 ms on Clojure LSP and from 63.80 to 63.74 ms on Malli.

An ordering test against an integer literal narrows a bounded fixed
integer in the selected branch. The same rule works for a field of a
known map. A true comparison chain applies the constraints of every
adjacent pair. A false binary comparison applies the opposite bound.

Clojure 1.13.0-alpha11 inlines the direct two-operand comparison. An
explicit root write leaves this compiled comparison intact. Calls
through the changed Var, including `apply` and variadic calls, report
a coverage warning.

With branch narrowing, 40 alternating release checks kept both pinned
projects' findings and coverage. Median analyzer time moved from
159.28 to 158.62 ms on Clojure LSP and from 67.22 to 67.67 ms on Malli.

## JVM array index ranges

Known array lengths and bounded integer indices determine whether an
access is always in bounds, always out of bounds, or can do either.
The same bounds inform `aget`, array stores, `nth`, `get`, and
`contains?`. A three-argument `nth` keeps its fallback on the
out-of-bounds path. When the entire range misses, the result also
retains the fallback's literal collection shape. `alength` produces
a nonnegative JVM int even when the exact length is unknown.

The array fixture covers negative, valid, and too-large positions.
Its read, store, fallback, and membership behavior agrees with
Clojure 1.13.0-alpha11.

Both pinned projects kept the same findings and coverage in 40 alternating
release runs. Median analyzer time moved from 158.59 to 158.16 ms on
Clojure LSP and from 65.10 to 65.17 ms on Malli.

## Lexical bindings in test bodies

Assertions inside ordinary `let` use the same sequential bindings
and destructuring as function bodies. A throwing initializer can stop
the rest of a test, including statements after a nested `testing`.
An exception raised by an `is` operand is reported by the test runtime
and the next assertion remains reachable.

The lexical binding fixture reports the invalid argument at its
local use. Both pinned projects kept the same findings and function
coverage in 40 alternating release runs. Median analyzer time moved
from 157.94 to 161.20 ms on Clojure LSP and from 111.79 to 112.66 ms
on Malli.

## Reusing assertion checks across project snapshots

Each checked test file retains its assertion findings, checked offsets,
and the published Vars read while checking. A source or model change
invalidates the file. An edit to an exported Var invalidates results for
files that read it, including files outside the current editor selection.
The checker still applies the current assertion dispatch rules and deduplicates
findings against the current source reference pass when building a report.

A synthetic project with 128 namespaces and 4,096 test bodies took
40.60 ms before and 6.77 ms after for a warm check. Changing an unrelated
Var took 40.39 and 6.91 ms. Changing a Var used by 16 test namespaces took
41.28 and 12.60 ms. Cold checks took 50.23 and 56.82 ms. These are medians
of five alternating release runs of 21 snapshots per scenario. Diagnostic
reports, including occurrence IDs, matched after removing timing and counters.

Large snapshots run pending test files in the same worker pool as pending
unannotated bodies. Each worker records the Vars read by its test files.
Warm snapshots and small document selections reuse the existing serial path.
The report still collects assertions and source references in file order.

With 4,096 tests across 128 files, the median cold check fell from 47.08
to 24.19 ms. An edit to a Var read by 16 test files took 7.87 and 7.95 ms.
When all 128 files read the changed Var, the corresponding median fell from
51.78 to 20.81 ms. Every paired diagnostic report matched after removing
timing and counters. In 40 alternating default CLI runs, median analyzer
time fell from 46.78 to 39.24 ms on pinned Clojure LSP and from 25.43 to
20.59 ms on pinned Malli. Findings and coverage matched in both checker modes.

## Parallel checks for large batches of functions

Checked function bodies read the same published model. When a file has a
large batch of bodies to check, up to eight workers share that batch and
start with the largest bodies. Reports collect results in function order.
The clinic and single-body edits use the serial path.

On macOS arm64, 31 alternating release runs over 6,000 checked functions
with identical diagnostic reports took 32.96 and 27.83 ms median analyzer
time for small bodies. Bodies with nested collections and callbacks took
170.22 and 96.16 ms. System `time` measured peak resident memory of 90.34
and 92.66 MiB for the latter workload. The synthetic `agent_loop` scenario
with 6,000 functions measured 36.65 and 31.17 ms for the first check,
307 and 266 µs for warm checks, and 43.10 and 42.05 ms per single-body edit.
The two pinned projects' results matched across 40 alternating runs.
Their analyzer medians were 163.95 and 163.65 ms for Clojure LSP and
68.69 and 68.80 ms for Malli.

## Parallel checks for project references

After publishing the project model, Parenox can check top-level calls,
referred Vars, and lexical references in several files concurrently. A
small document selection checks references on the caller thread. Findings
keep their file order and diagnostic IDs.

Five alternating release runs of `agent_loop --wide-project 512` with
4,000 provider functions and 21 snapshots per scenario measured cold
checks at 41.50 and 30.19 ms, warm checks at 19.11 and 7.92 ms, and
one-consumer edits at 19.19 and 7.98 ms. With 128 consumers the corresponding
medians were 22.36 and 19.69 ms, 4.21 and 1.91 ms, and 4.28 and 1.98 ms.
In 40 alternating checks of each pinned project, all findings and coverage
matched. Median analyzer time was 165.36 and 161.19 ms on Clojure LSP and
68.19 and 67.18 ms on Malli.

## Reusing source reference checks across edits

After the first snapshot, the session retains each file's reference findings
and the revisions of the provider files it consulted. A source edit invalidates
that file's results and any results tied to its previous revision. Changes to
published Vars invalidate the reference checks that read them. Classpath,
spec, and other project-wide input changes invalidate the reference pass.
The first report avoids retaining reference results or tracking provider revisions.

On the 512-consumer workload, the median warm check fell from 7.83 to 3.64 ms
and the median one-consumer edit from 7.86 to 3.71 ms. Cold checks took 30.71
and 30.55 ms. Peak resident memory moved from 72.89 to 74.00 MiB. Five
alternating release runs checked 21 snapshots per scenario. Both pinned projects
kept their findings and coverage in 40 paired runs in each checker mode.
Across three 240-edit runs on the pinned Clojure LSP sources, p95 for the
overflow edit fell from 5.29 to 4.13 ms. Each run matched 26 complete
checkpoint reports against fresh checks.

In five paired runs of 21 arity edits with 512 consumers, a provider change
affecting one file took 8.91 and 4.50 ms at the median. Changing the provider
used by all 512 took 10.68 and 11.28 ms. The reports matched including their
finding IDs, and a fresh session reproduced the reports for both signatures.

## Parallel checks for unannotated bodies

In opt-in unannotated checking, large batches of files with pending bodies
use the same workers. Each worker records the Vars read by each body against
the shared published source tables. A later edit can reuse bodies that read
other Vars. Small requests and warm caches use the caller thread.

Five paired release runs with 15 snapshots per phase compared two builds on
512 files and 16,385 checked bodies. Median cold time was 163.40 and 103.74 ms,
warm time was 9.01 and 9.25 ms, and the edit took 9.52 and 9.96 ms. With 20,961
bodies and a shared provider, cold time was 176.36 and 100.05 ms, warm time
was 8.01 and 8.13 ms, and an edit that rechecked two bodies took 9.56 and
9.78 ms. The covered bodies, diagnostic content, and IDs matched in every
paired run. The annotated control's cold median was 135.87 and 136.04 ms.
Peak resident memory for the 16,385-body workload was about 176 and 181 MiB.
Across 40 alternating release checks, Clojure LSP took 160.83 and 86.49 ms
median analyzer time, and Malli took 66.20 and 51.57 ms. Their diagnostics
and coverage matched in both builds.

## Reusing unannotated bodies after an edit within a file

For edits within existing single-arity definitions, the checker compares
the top-level forms and function headers and checks that the file's declared
interface still matches. The body cache records which local helpers were
specialized. Editing one of those helpers invalidates the caller. A clean
body can move, and findings are checked again when their source positions
or the positions of their helpers move.

In five alternating release runs with 13 snapshots per phase, adding
4,096 functions to the edited file made a single body edit recheck 4,129
bodies before and one after. Median edit time was 43.00 and 23.49 ms, and
p95 was 51.43 and 25.07 ms. In the smaller workload the edit rechecked 33
bodies before and one after, with medians of 9.87 and 9.54 ms. Reports and
coverage matched in each comparison.

Across 120 alternating edits to a `clojure.string/split` call in the pinned
Clojure LSP checkout, each edit rechecked 13 and six bodies. Every checkpoint
matched a fresh check. On the overflow edit, p95 was 5.74 and 5.21 ms.

## JVM return nullness from class files

The class reader extracts explicit JetBrains `@NotNull` and JSpecify
`@NonNull` from method declaration or return type annotations. The checker
uses the contract for static and final dispatch and for a known exact
receiver. Parameter and nested type annotations do not supply a contract
for the outer return value. Conflicting annotations keep the return nullable.
[JVM class file specification](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.7.20)
and [JSpecify nullness specification](https://jspecify.dev/docs/spec/).

A compiled Java fixture went from eight possible-nil findings to four.
The remaining findings correspond to a conflicting annotation, a parameter
annotation, an array element annotation, and a virtual method whose override
returns null. The expected return values were verified on the pinned Clojure JVM.

In five alternating release runs on a 512-file project with 4,097 Java calls,
cold analysis took 38.75 ms before and 38.71 ms after. Warm analysis took
2.98 and 2.99 ms. The edited snapshot took 3.07 and 3.08 ms.

Method parameter annotations constrain the original argument after Java
overload selection. A compiled fixture produced two findings at explicit
non-null parameters. Its methods returned values on the tested nil calls,
and Parenox continued checking the later expressions. Metadata with a
different parameter count produced a coverage finding at the possible nil
argument. On the same descriptor benchmark, cold, warm, and edit medians
were 38.57, 3.00, and 3.07 ms before, and 38.59, 3.02, and 3.11 ms after.

## JVM field nullness from class files

The reader uses explicit declaration or outer type annotations on the
field. When several visible declarations have the same descriptor, each
must provide non-null evidence. [JVM field type annotation layout](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.7.20)
and [JSpecify nullness specification](https://jspecify.dev/docs/spec/).

A compiled fixture produced seven findings before and four after.
The static field, instance field, and annotated outer array were resolved
as non-nil. The other findings cover an array-element annotation,
conflicting annotations, an unannotated reference, and a hidden field.
Clojure 1.13.0-alpha11 produced the expected values for all seven reads.

Five alternating release runs over 128 files and 4,097 JVM field calls
measured cold medians of 25.75 and 25.05 ms, warm medians of 0.86 and
0.83 ms, and edit medians of 1.02 and 0.99 ms. The 40 alternating checks
on each pinned project matched in diagnostics and coverage.

## Exception message assertions

The stock `thrown-with-msg?` assertion evaluates its pattern after catching
the specified class. A modeled `ex-info` call keeps evidence about whether
its message is nil. This lets the checker validate a caught message and
report an explicit coverage gap where the message has an unknown nullness.

Four generic test coverage findings in a fixture became two type errors
and one message coverage finding. The JVM run confirmed the evaluation
order and assertion outcomes on Clojure 1.13.0-alpha11. In 40 alternating
release checks, diagnostics and coverage matched on both pinned projects.
Their analyzer medians were 125.27 and 127.06 ms for Clojure LSP and 80.51
and 76.69 ms for Malli.

The same exception evidence carries the cause type established by a stock
`ex-info` constructor into reachable handlers. Both `ex-cause` and the JVM
`getCause` method can use that type. Open virtual calls can still raise an
exception through an override.

Thirty-one paired release checks of 4,000 functions constructing and catching
`ex-info` matched after removing timing and counters. Median analyzer time
was 36.17 and 35.55 ms. The pinned Clojure fixture verified cause identity,
message and cause access through a handler, and exceptions from an overridden
cause accessor.

## Metabase backend snapshot

The source benchmark uses 4,763 tracked `.clj` and `.cljc` files from `src`,
`test`, `enterprise/backend`, `modules`, `dev`, and `bin`. These files
total 1,244,132 lines. The source-only run uses Parenox's
built-in contracts. A separate manifest run uses the selected Metabase
aliases and locally available dependency archives.
[Metabase revision](https://github.com/metabase/metabase/tree/41c8541962e84ce7e3202d01875c0c56ff8d407f)

The broad dependency scan treated back-references in top-level
`comment` blocks as load-order edges. This blocked 3,665 files on reported
cycles. Removing those edges from scheduling raised the number of checked
bodies from 5,810 to 28,632. The checker keeps analysis gaps for unsupported
macro calls, and explicit namespace-load cycles still block checking.
With `--check-unannotated`, 145 files had complete coverage.

Over five alternating release runs with `--check-unannotated`, median
CLI wall time increased from 2.39 s to 5.38 s as the checker visited the
newly available bodies. Peak resident memory increased from 1.21 GiB to
1.48 GiB. The process measurement includes file I/O and JSON output.

Build the release CLI with `just build`, then create a report inside the
Metabase checkout.

```sh
/path/to/parenox/target/release/parenox check src test enterprise/backend modules dev bin \
  --check-unannotated --allow-incomplete --format json > /tmp/metabase-report.json
```

Run the in-memory edit benchmark from the Parenox checkout. The edit
changes one expression in `metabase.util.string/elide`. The benchmark
compares the incremental report with a fresh check, including diagnostic IDs.
The edit reparsed one file and rechecked three bodies, reusing 28,629 body
results. In five runs the median warm check took 274 ms and the median
edit check took 246 ms. These measurements use an existing in-memory session.

```sh
just bench-project /path/to/metabase /tmp/metabase-report.json \
  src/metabase/util/string.clj '(- max-length 3)' '(- max-length 4)' 5
```

The edit profile spent much of its time checking whether an unreadable
source could shadow a namespace resource. The checker now groups those
sources by their normalized file stem and checks the full path suffix
within that group. Two 40-edit runs in opposite build order moved median
edit times from 254 and 257 ms to 126 and 129 ms. The original and edited
reports matched across both builds, including diagnostic IDs.

Metabase re-exports its Malli-style `defn` and `defn-` macros. Save the
following extern declarations and add `--externs /path/to/macros.edn` to
the source command above.

```clojure
{metabase.util.malli/defn  {:macro :malli-fn-like :generated true}
 metabase.util.malli/defn- {:macro :malli-fn-like :generated true}}
```

The checker reached the bodies of 6,201 of the 6,684 declarations. The
remaining 483 used multiple arities or variadic parameters. Unknown inline
schemas and expansion effects appear as coverage findings. The source report
without these externs matched the preceding release, including diagnostic IDs.

The configured check exposed a false `drop` type error in
`metabase.graph.core/transitive` for a `LinkedHashSet`. Traversal
now uses JVM class hierarchy evidence for the interfaces accepted by the
stock Clojure sequence reader. The configured report removed six type
errors and two coverage findings. A Clojure 1.13.0-alpha11 probe confirmed
traversal on a linked hash set, a Java map, and a string buffer.

### Reader storage

The Metabase snapshot contains 5,181,287 semantic forms. Growing their
child vectors left 2,641,867 unused slots, about 242 MiB at 96 bytes per
slot. The reader now assembles short delimited forms in a stack buffer
and allocates each retained vector at its final length. This reduced
requested heap memory for the retained forms by about 193 MiB.

In five paired release checks with the Malli externs, median peak RSS fell
from 1.72 GiB to 1.55 GiB. Median wall time moved from 6.66 s to 6.63 s.
Every pair matched in diagnostics, diagnostic IDs, and coverage.

Boxing shorthand anonymous functions and the aliases on auto-resolved
maps reduced each semantic form from 96 to 80 bytes on arm64. The same
allocation profile measured about 87 MiB less retained form storage.
Median peak RSS fell from 1.55 GiB to 1.45 GiB in five paired Malli checks
and from 1.30 GiB to 1.20 GiB in three paired checks with built-in contracts.
Reports matched across each comparison, including diagnostic IDs.

Storing line and column in 32-bit fields reduced each form from 80 to
64 bytes and saved about 87 MiB of requested allocations for the parsed
forms. In five paired release runs with the Malli externs, median peak
RSS fell from 1.46 GiB to 1.34 GiB and wall time from 6.37 s to 6.35 s.
Three pairs with built-in contracts moved from 1.21 GiB to 1.10 GiB.
Diagnostic IDs, positions, and coverage matched in both modes.

### Conditional threading in Malli bodies

Checking `filters->where` in Metabase's session management namespace
briefly needed about 165 MiB to represent the vector alternatives of a
single `cond->` chain. The inline schema adapter can now compact terminal
vector-building steps when it cannot use a return schema. Body errors,
postconditions, and primitive return checks still use the ordinary
checker rules.

Five paired release checks with the Malli externs moved median peak RSS
from 1.34 GiB to 1.16 GiB and wall time from 6.36 s to 5.49 s. The
full reports matched in diagnostics, IDs, positions, and coverage.

### Source buffers

The multi-file CLI `check` command shares each loaded source buffer
with the analysis session. The same text remains available for diagnostics
and baselines through the end of the run.

In five paired Malli checks on Metabase, median peak RSS fell from
1.16 GiB to 1.09 GiB. Three paired checks with the built-in contracts
moved from 1.10 GiB to 1.03 GiB. Every comparison produced the same
diagnostics, IDs, positions, and coverage.

### Closed files in the editor

When a project exceeds 16 MiB of loaded source, the editor check packs the
semantic forms of closed files between reading and model construction.
Once a file publishes its model, the checker can release those forms.
The session keeps the source, declarations, runtime load facts, and
symbol outlines. Navigation loads a file's semantic forms when it needs
their structure. Namespace and workspace symbol lookups use the index.

Five paired release runs on the Metabase snapshot opened
`src/metabase/util/string.clj`, edited `elide` six times, queried symbols
and references, and sent a watcher event for a closed file. The workspace
used built-in contracts. Times and resident memory below are medians.

| Operation or checkpoint | Before | After |
| --- | ---: | ---: |
| First file open | 680 ms | 1,014 ms |
| In-memory edit | 77 ms | 46 ms |
| Workspace symbol search | 29 ms | 24 ms |
| Find references to `deferred-tru` | 34 ms | 145 ms |
| RSS after edits | 0.94 GiB | 0.55 GiB |
| RSS after finding references | 0.94 GiB | 0.57 GiB |
| RSS after the watcher event | 1.01 GiB | 0.63 GiB |

Diagnostic publications matched in every run. The complete protocol
responses also matched in a pair that included definition, hover, and
reference requests. The slower reference search reflects reconstruction
of closed trees in source files visited by the lexical search.

Reference search now uses a per-snapshot namespace index and filters
candidates by the target namespace and each file's aliases and referrals.
Workers visit the remaining files in parallel and release temporary trees
after the traversal.

Three paired release runs for each request compared against the initial
closed-file storage change. Both LSP transcripts produced identical
responses. The table reports medians. RSS growth measures the difference
immediately before and after the reference request.

| Target | Reference search before | Reference search after | RSS growth before | RSS growth after |
| --- | ---: | ---: | ---: | ---: |
| `metabase.util.i18n/deferred-tru` | 146 ms | 47 ms | 35 MiB | 24 MiB |
| `metabase.util.date-2/format` | 1,029 ms | 49 ms | 275 MiB | 23 MiB |

On the first document check, workers decode packed forms in windows of
up to 2 MiB of source. A larger file can occupy its own window. Models
publish in dependency order after each window is ready.

In three paired release runs with phase timing, the median first snapshot
check fell from 1.03 s to 0.91 s. The median process peak rose from
571 MiB to 583 MiB. The LSP responses matched in all runs.
