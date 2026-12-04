# Parenox reference

Command, contract, and editor reference for [Parenox](../README.md). Static
analysis checks Clojure source without running it. Run repository examples
from the project root; `just --list` lists more examples.

## CLI conventions

Build with `cargo build --locked --release`. If `parenox` is not on `PATH`,
use `./target/release/parenox` from the checkout. Use `parenox --help` or
`parenox COMMAND --help` for all flags.

`check` prints pretty diagnostics to stderr; `--format plain`,
`--format json` and `--format sarif` print to stdout. `--json` is short
for `--format json`.
Pretty output displays repeated findings at one source span together with
their distinct call contexts. JSON carries individual occurrences and IDs.
Use `--color always|never` to override automatic color. Suggested edits
are never applied automatically.

| Check exit code | Meaning |
|---|---|
| 0 | All findings are accepted by an explicit suppression, the baseline, or `--allow-incomplete` |
| 1 | Diagnostics not accepted by the selected options |
| 2 | Usage, configuration, or I/O error |

`complete: true` means the implemented checks had enough information,
not that the program is correct at runtime. `--allow-incomplete` changes
the exit status, not what the checker analyzes. It accepts coverage warnings
but not findings reported as errors. JSON uses a direct report for a single
file without externs; a project report groups per-file results under `files`.
SARIF stores the same severity and source ranges as JSON. It reports
coverage as `runs[0].properties.parenoxComplete`; the exit status is
the same as in other formats.

To check an editor buffer or a pipe without opening a file:

```sh
parenox check --stdin-filename src/app.cljc --format json - < edited.cljc
```

The name labels findings and selects `.clj` or `.cljc`; it need not exist.
Stdin must be UTF-8 and is limited to 4 MiB. An explicit `--config`
can supply externs, dependency sources or suppressions, but its own
source paths are not checked in this mode. The buffer label cannot
also name a configured disk input.

Each diagnostic has a stable rule `code` and an opaque occurrence `id`. IDs
can change when the source span or path changes. The optional `contract`
object gives the origin's qualified `name`, `kind`, and file `path` when
available. The primary span remains at the use being checked.
When a separate contract supplied the argument types of an inline callback,
`callback_contract` gives that origin alongside the contract for the failing
operation inside the callback.
For a nested argument mismatch, `mismatch_path` describes the failing field
or element. Literal maps and vectors can locate the exact value in source.
Computed arguments retain their range and report the failing path in a note.
`PNX9005` marks files blocked by a cycle in the analysis dependency graph.
That graph includes both explicit loads such as `:require` and inferred
source references. The diagnostic points at a load when a site is known;
otherwise its note says that no explicit load site was recorded. A cycle
in the analysis graph does not by itself prove a Clojure load cycle.

A call with a definite argument mismatch has an unknown result type.
Signature help shows the expected arguments and declared result for that call.
A call target that can be nil because no `cond` test matched reports the
fallthrough alongside the error at the call site.
The standard `identity` function keeps its argument type when used through a
local alias, including fixed `apply` spreads and collection callbacks.
Top-level calls use available function contracts to check arguments and
arity. Calls to an earlier local function without a contract report partial
coverage, and a checked call still reports a gap for its load-time effects.
Direct top-level `do` forms expose their JVM declarations and calls in
source order. Groups with a direct reader namespace change remain unchecked.
Top-level `letfn` groups whose body registers specs expose those spec keys.
Specs that capture a local function retain an unchecked type. A registration
that does not capture a local can use the normal spec type rules.
A direct spec predicate backed by an earlier unary function in the same file
can register a spec with an unchecked input type. A qualified predicate from
a loaded source namespace follows the same rule if its public declaration
accepts one argument. A proved arity mismatch is reported on the predicate
symbol. Anonymous predicates and the standard `inst?` and `fn?` predicates
also report input coverage gaps.
`fn?` and `ifn?` refine branches for known JVM values. Keywords and
ordinary map literals implement `IFn`; `fn?` checks the distinct `Fn`
interface. A structural function contract supplies invocation types for
`ifn?` and leaves the concrete `Fn` class test open.

A function body without a checked signature can still report a proved
argument mismatch at a call to a required library with an EDN extern.
The body retains its coverage warning. Unresolved macros and aliases
that do not load a library do not establish an evaluated call.
In a file with statically resolved `defmulti` and `defmethod` declarations,
the checker also reports definite misuse of loaded `clojure.string` functions,
`subs`, and the core string parsers inside method bodies. Proven out-of-bounds
indices in `nth` and `subvec` are reported too. Parameters start with unknown
types. Hover can show types proved inside the method. With `--check-unannotated`,
the checker also uses a named method's fixed and variadic parameter lists to
check recursive calls, including `apply` with a known argument count. It reports
unchecked dispatch and parameter types once per file in this mode.

### Targeted suppressions

Write `;; parenox-ignore PNX2322: reason` before the next form. The reason
is required. The directive applies only to that rule and form, not siblings,
quoted data, discards, or inactive reader branches. Supported rules are
`PNX2322` (type mismatch), `PNX2741` (missing key), `PNX2801`
(out-of-bounds index), and `PNX2802` (unhandled dispatch value). Suppressions
do not change inferred types; JSON retains the original finding in
`suppressed` and the report remains incomplete. Invalid directives and
unmatched ones in fully checked code report `PNX9006` and `PNX9007`.

### Diagnostic baselines

Record existing type findings during adoption, then use the same source scope
and checking flags in CI.

```sh
parenox check --allow-incomplete --emit-baseline > parenox-baseline.json
parenox check --allow-incomplete --baseline parenox-baseline.json
```

Run both commands from the project root. The baseline stores the path,
containing top-level form, range within that form, diagnostic code, message
and occurrence count. Adding lines before a form preserves its matches.
An edit to the containing form or an additional occurrence can report a new
finding. The eligible codes are the four targeted type-suppression codes
above. Reader failures, resolution errors and coverage diagnostics keep
their regular status.

Generation writes the baseline JSON to stdout and remaining diagnostics
to stderr. Applying it keeps matched diagnostics under `baselined` in JSON,
with their original IDs and spans. SARIF records them with
`baselineState: "unchanged"`. The coverage status still describes the
underlying analysis.

## A project-sized example

The [clinic example](../examples/clinic) checks a service and HTTP boundary
across namespaces. Run `just errors` to see three deliberate type errors,
or `just agent-loop` to fix them in memory and measure incremental checking.

### Project configuration

From a project directory, run `parenox check`, or supply one or more files
and directories. Source scans include `.clj` and `.cljc`, skip hidden entries
and do not follow symlinks within a directory. Explicitly supplied source
roots may be symlinks. The checker uses the `:clj` branches of `.cljc`.
Files named `data_readers.clj` or `data_readers.cljc` without a namespace
declaration are checked as reader tables. The checker validates symbol pairs
and reports conflicting mappings across tables in the snapshot. It does
not invoke tag handlers.

```edn
{:paths ["src"]
 :externs ["externs/api.edn"]
 :dependency-externs ["externs/dependencies.edn"]
 :dependency-sources ["../vendor/library/src"]
 :suppress {"PNX9002" "Allow partial coverage during adoption"}}
```

All keys in this `parenox.edn` example are optional. Relative paths resolve
from its directory. Select another file with `--config FILE`. For `check`,
positional paths replace `:paths` and skip the default `parenox.edn` unless
`--config` is supplied. Repeated `--externs` or `--dependency-externs` flags
replace their matching configured list.

`:suppress` maps exact diagnostic code strings to reasons. It applies to
source reports in `check` and project diagnostics in `lsp`. `PNX9002`
includes the per-file warning about bodies checked with unknown parameter
types. A rule suppresses every occurrence of its code, including errors
and warnings that share that code.
JSON retains the original diagnostic, config path, and reason under
`suppressed`. Suppressed findings leave the report incomplete and do not
affect type inference. Use `--config parenox.edn` to apply the rules when
passing positional paths.

Without configured source roots, Parenox falls back to `deps.edn`. Use
`--deps FILE` to select a different manifest or repeat `--alias NAME` to
include alias paths. Either option selects manifest paths instead of
`:paths`. When `check` takes paths from `deps.edn`, project source
directories supply Java class metadata first, in manifest order. They are followed by direct declared JARs already on
disk: local JARs and exact cached Maven coordinates from the manifest and
selected aliases. Parenox does not download them or check their Clojure
source files.
Selected `:classpath-overrides` can replace metadata for direct libraries
with a local JAR or a directory of classes. For an override of a
transitive library, provide a resolved `--classpath` instead.

As an alternative, use `--classpath classpath.txt`, produced by
`clojure -Spath -M:test > classpath.txt`. Its directories supply source
files and its entries can supply Java class metadata. It cannot be
combined with positional paths, `--deps`, or `--alias`.

`:dependency-sources` adds explicit files or directories for analysis by
`check` and `lsp`, including their named specs.
Bulk formatting excludes dependency-only paths. For Clojure analysis of
a dependency, supply a source checkout or use externs.

Use `parenox definition --file FILE --offset N` to find the definition of a
saved reference from the CLI. The offset is measured in UTF-8 bytes from
the start of the file.

### Formatting

`fmt` supports `.clj`, `.cljc`, `.cljs`, and `.edn`. The CLI and language
server both use `:format` from `parenox.edn`. The formatter reads the default
configuration even with explicit source paths.

Use `parenox fmt --stdin-filename src/app.cljc -` to print a formatted
stdin buffer. The name selects the dialect; it is not opened or written.
Input must be UTF-8 and is limited to 4 MiB. `--check` reports whether
formatting would change the buffer; `--write` is not available for stdin.
When the label is the default `parenox.edn`, formatting uses the default
rules instead of reading the saved copy. An explicit `--config` must
name a different file.

```edn
{:format {:indent-width 2
          :insert-final-newline? true
          :preserve-comment-forms? false
          :indent-rules {my.macros/with-resource :block
                         my.macros/combine :align
                         my.macros/wrap {:body-after 2}}}}
```

The default indent is two spaces (allowed: 1–8). `:block` uses a fixed indent;
`:align` aligns with the first argument when it shares the head's line.
For a macro with leading arguments followed by a body,
`{:body-after N}` aligns the first `N` arguments and uses block indentation
for the rest. `N` is a non-negative integer; 0 is equivalent to `:block`.
Comments and discarded forms do not count as arguments.
Rules match the head symbol as written. Formatting preserves literal text,
comments, discards, and reader branches. It does not wrap lines.
Set `:preserve-comment-forms? true` to leave the text of top-level
`(comment ...)`, `(clojure.core/comment ...)` and `(cljs.core/comment ...)`
forms unchanged in the CLI and editor. Nested forms and EDN are not
affected. The default is `false`.

```sh
parenox fmt src/demo/core.clj
parenox fmt --check
parenox fmt --write src
```

The first command previews one file on stdout. `--check` exits 1 if any
file would change. `--write` updates files only after the whole batch parses.
In the editor, range formatting can still edit an intact selection before
an unrelated reader error, or after a malformed form with a known end.
It leaves the malformed text alone. Whole-file formatting still rejects
reader errors.

When the editor requests formatting on Enter, Parenox uses the same
indentation rules to adjust only the current line's leading spaces and tabs.
It can indent an unfinished collection with missing closing delimiters at
the end of the buffer, or an intact form separated from a reader error.
In an unclosed `#?` with complete simple feature/result pairs, Enter
aligns the next line with the feature names. This also applies to an
unclosed `#?@` in a list or vector when the completed values are lists
or vectors.
It leaves ambiguous input alone, including
unterminated strings and the contents of reader discards. Within syntax
quotes, `~` and `~@` restore code indentation when they leave the last
enclosing syntax quote. Outside syntax quotes, ordinary quotes keep data
indentation.
Formatting and selection requests share the syntax tree for an open
buffer until the next accepted edit. After a check, they can reuse
the tree built by the checker instead of parsing again. EDN, text with
`#?` and buffers with multiple reader errors still use the formatter's
own parse.

When only spacing changes, the language server sends edits for the
changed whitespace instead of replacing unchanged identifiers or literals.
Adding a missing final newline is a separate edit at the end of the file.

### Linting

```sh
parenox lint --alias test --fail-level error --format json
```

`lint` scans `.clj`, `.cljs` and `.cljc` sources. With no paths,
it uses the project's source roots from `parenox.edn` or `deps.edn`.
Use `--deps FILE` to select a manifest without reading the current
directory's project config. Use `--alias NAME` to select paths, as in `check`.
It does not scan configured dependency sources or read extern files.
Explicit files, directories and stdin bypass project discovery.

It reports empty `do` forms, identical literal branches of `if`, and
reader errors. It doesn't expand macros or run project code.
For `.cljc` it checks the `:clj` branch by default. Plain text is the default; JSON
includes a rule code and source span for each finding.

For CI systems that consume [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/os/sarif-v2.1.0-os.html),
run from the checkout root so that file URIs are relative to it:

```sh
parenox lint --alias test --fail-level error --format sarif > lint.sarif
```

The report includes rule IDs, levels, messages and source ranges. A
warning is still in the report when it does not fail the build.

For editor buffers and pipes, use:

```sh
printf '%s\n' '(do)' | parenox lint --stdin-filename scratch.clj - --format json
```

The name selects the dialect and labels findings; Parenox does not open
that file. Stdin must be UTF-8 and at most 4 MiB. Use a single `-` and no
other source paths.

`parenox lint --config lint.edn src` reads one explicit EDN file. For example,
`{:rules {:empty-do :off :constant-if-test :warning}}` turns off `empty-do`
and reports literal `nil`, `false`, and `true` conditions. Reader errors
cannot be disabled.

Set `:cljc-branches :both` in the same file to lint both platforms,
or `:cljc-branches :cljs` to lint only the ClojureScript branch. This
does not change how `.clj` and `.cljs` files are read.

Use `:namespace-rules {example.core {:unused-alias :off}}` to
override individual levels for one exact namespace. If the file
does not have one unambiguous `ns` declaration, the global levels apply.
This option cannot suppress reader errors.

The opt-in `unused-binding` rule currently checks only simple bindings
of JVM `let*` in known expression positions. It skips groups where
a macro or reader form could hide a use; it does not check ordinary `let`.
Enable `unreachable-do-tail` to mark the first form after a direct
one-argument `throw` in a JVM `do` body. It does not infer reachability
through branches, calls, or macro expansion.
`shadowed-let-binding` is also opt-in: it marks a repeated simple name
in the same JVM `let*` binding vector, excluding names starting with `_`.
`discarded-pure-do-value` marks a string, number, or keyword used as an
intermediate expression in a JVM `do`. It is off by default and does not
flag the returned value or code already unreachable after a direct throw.
Enable `unused-alias` to find an explicit namespace alias not used as
a prefix in the file. The rule considers both platforms of a portable
file and does not suggest removing the dependency itself.
In ClojureScript, a string module imported with `:as` can also be used
as a bare value or constructor. The check counts these potential uses
without resolving local bindings.

Enable `unused-import` with `{:rules {:unused-import :warning}}` to
find JVM imports whose short names do not appear in the file. Type
hints, quoted symbols and macro arguments can count as written uses.
The rule skips sources with visible dynamic namespace lookup or mutation.

`duplicate-refer` marks a repeated name in one explicit `:refer` vector;
it does not combine names across library specifications or branches.
`docstring-leading-trailing-whitespace` is off by default. It marks
leading or trailing whitespace in explicit top-level docstrings, not
indentation inside the docstring or `:doc` metadata.
Enable `single-key-in` to find written one-element vector paths in
recognized JVM `get-in`, `assoc-in`, and `update-in` calls. It skips
unknown macro arguments and names that might shadow core. It suggests
the simpler call but does not apply a rewrite. In standard `clojure.test`
forms, it also checks the bodies of `deftest` and `testing`, and the
expression in `(is (nil? expr))`. It does not expand user assertions.
In stock JVM `->`, it checks a written path in a final supported
step or before a suffix of valid stock `assoc` steps. It also walks
the two arguments of stock `with-meta`. An unknown following step
can treat the threaded form as data, so it blocks this check.
Enable `reduce-without-init` to flag recognized JVM `reduce` calls that
omit the initial value, including a final `reduce` step of `->` or `->>`.
It suggests choosing an initial value and does not rewrite the call.
Both rules check the input, results and default of a recognized JVM
`case`, not its literal dispatch labels. In a recognized JVM `when-let`,
they check the test expression and body, not the binding pattern.
In stock JVM `cond` with complete test/result pairs, the
`reduce-without-init` rule checks tests and results without expanding
the macro.
For a stock JVM `reify` with methods matched to an earlier local
`defprotocol`, the rule also checks direct calls in the method bodies.
Method heads and parameter vectors are not expression positions.
A single, static `(:refer-clojure :exclude [name ...])` hides only
the listed unqualified names. It does not hide qualified
`clojure.core` calls. Other referral shapes and ambiguous names
remain conservative.
For a single-step JVM `->>`, `single-key-in` also checks the
arguments of a proven earlier private function in the same file.
The function must have a fixed matching arity and no ambiguous
binding or metadata. Unknown calls, macros and longer pipelines
do not gain this check.

To let those two rules check the body of a project macro, opt in with a
data-only contract in the same lint file:

```edn
{:rules {:reduce-without-init :warning}
 :macro-body-after {example.wrappers/with-logging 1}}
```

The key is the fully qualified macro symbol. The non-negative decimal count
skips that many arguments. The rest are expressions in the caller's
scope, with no names added by the macro. Use a contract only when that
assumption holds. This does not enable rules by itself. The caller must
use the full name or a static `:as` alias from an explicit `:require`
of the target namespace in a plain `ns` without metadata or an attribute
map. Bare names, `:refer`, `:as-alias`, and ambiguous or changed mappings
are not modeled. Only the JVM dialect
uses the contract. Built-in `clojure.core` and `clojure.test` forms are not
configurable. Parenox does not load or expand the macro.

List known ordinary functions in the same file when rules should inspect
their arguments:

```edn
{:rules {:single-key-in :warning}
 :function-calls #{example.tools/inspect example.tools/compare}}
```

These symbols use the same static import and rebinding checks as macro
models. Declare only functions whose arguments are ordinary expressions.
In a file that imports a declared function's namespace, the lint walk
also recognizes the body of stock JVM `with-redefs` with statically
resolved external targets, and both operands of unshadowed binary `=`
in stock `clojure.test/is`. These additional positions apply across that
file once it imports a declared namespace. They assume stock assertion
dispatch and skip a visible `assert-expr` extension or a redefinition of
a stock form or a declared function. No project code runs.

To verify ordinary calls from source, repeat `--function-source` for the
actual JVM provider files. This is separate from the paths being linted:

```sh
parenox lint --config lint.edn --function-source src/example/tools.cljc src/app.cljc
```

With this flag, a function listed in `:function-calls` must resolve to a
plain public JVM `defn` with a fixed, matching arity in the supplied
sources. Missing, ambiguous, or unsupported declarations do not fall back
to the manual contract. This mode checks `single-key-in` in the arguments
of verified calls and can follow a suffix of verified steps in stock
`->`. It stops at unknown steps. Supply the actual source revision:
Parenox does not discover providers, load namespaces, expand macros, or
infer arbitrary runtime Var changes.

By default (`--fail-level warning`), lint exits with 1 on a warning or an
error. With `--fail-level error`, only errors make lint exit with 1.
Warnings still appear in plain text, JSON and SARIF, for both files and
stdin.
Lint exits with 0 if no finding meets the threshold, or 2 for usage,
configuration, or I/O errors. Use `parenox check` separately for type checking.
See the [linter design](design/linter.md) for rule coverage and the proposal
for explicitly enabled Clojure rules.

## Contracts and externs

### Function and data contracts

Declare contracts with named `s/def` specs, source `s/fdef`, or quoted
`:t/sig` metadata. Matching `s/fdef` and `:t/sig` declarations must agree.
`:t/sig` and `:t/guard` accept the quote prefix and the explicit
`(quote ...)` form.
Public functions need a contract for full checking. Parenox can infer calls to
supported single-arity private helpers from their arguments. A reachable typed
call establishes coverage. The checker still resolves names in dead branches.
It can also check a private function independently when the body builds
literal data from plain parameters. Recursive helpers and helpers passed
as values require a signature. Other private bodies need a reachable typed
call or a signature.

An initializer can capture local roots from consecutive `def` forms with
inert initializers. Parenox supports bare reads, vector elements, and map
values after a static namespace declaration. Public snapshots contain the
captured data, including values read from private roots. Reader discards with
checked read behavior and proven standard `comment` forms can appear between
the definitions. Possible reader effects, opaque intervening expressions,
dynamic roots, evaluated metadata, and reads in map keys or set members leave
an analysis gap.
In a stable namespace scope, vector elements and map values can also read
proved earlier local roots across inert declarations. Those roots can be
captured collections themselves.
Consecutive bare aliases can forward the same captured literal data. Each
public alias can export that value to EDN. A proven bare read keeps later
initializers eligible for folding. An unchecked effect ends that proof.
An explicit top-level `alter-var-root` with a Var operand, including one
inside a top-level `do` in another namespace, withholds the target `def`'s
initializer type from project checks. The checker reports the resulting gap
at the definition.
In a stable scope, an initializer can fold standard `str` over string,
keyword and nil literals and proven earlier local roots of those types.
It also accepts fixed integer arithmetic and `count` over a proven string
or nil. String lengths use JVM UTF-16 code units. The result stays exact up
to 1024 UTF-8 bytes and is available in public extern snapshots. A root
that may have changed leaves a coverage gap.

An initializer can also fold standard `clojure.set/union` over inline sets
or earlier local literal sets in a stable scope. It accepts up to 32 sets,
256 written members in total and 64 KiB per set literal. Supported members
include symbols, keywords, strings, characters, booleans, nil and exact
integers in the signed long range. The largest set supplies the initial
members. A two-set tie chooses the left set. With three or more sets a tie
chooses the last largest set, then adds the original remaining inputs in
order. Equivalent numbers with different JVM classes leave a coverage gap
for variadic calls because iteration and lookup can return different classes.
Unknown roots and unsupported members also leave a coverage gap.

`def` initializers can also fold standard `+`, `-`, `*`, `inc`, and `dec`
over fixed integer literals and nested calls in a stable namespace scope.
Overflow and unresolved operators leave a coverage gap. Proven results
are available to dependent checks and export as decimal EDN integers.

`def` initializers may read `Long/MIN_VALUE` and `Long/MAX_VALUE` when
the qualifier resolves to `java.lang.Long`. Parenox checks for competing
namespaces and exports the proven values as decimal EDN integers. A bare
read in an adjacent `def` can capture a proven bound, including from a
source name with literal `:const` or `:private` metadata.
A regex literal in a source `def` has type `java.util.regex.Pattern`.
The reader records capture counts for supported syntax, including Java
control escapes, noncapturing groups, and inline flags outside comment mode.
On the JVM, the standard two-argument `re-find` and `re-matches` also
accept known `StringBuilder` and `StringBuffer` text. They use non-nil
`String` for a top-level capture
known to participate in every successful match. Possible omissions, such
as optional captures or captures in alternatives, retain nil.
`re-find` and `re-matches` use that count through source vars, local bindings,
and `re-pattern` on an existing `Pattern`. For the one-argument JVM
`(re-find matcher)`, Parenox reports an operand known not to be a
`Matcher`. It does not infer a match from the mutable matcher state.
Exporting the regex object as an EDN literal value is unsupported.

```clojure
(ns example.labels (:require [clojure.spec.alpha :as s]))

(s/def ::name string?)
(s/def ::label (s/keys :req-un [::name]))

(defn label {:t/sig '[::label :-> string?]} [entry]
  (:name entry))

(s/fdef render :args (s/alt :short (s/cat :text string?)
                            :prefixed (s/cat :prefix string? :text string?))
               :ret string?)
(defn render
  ([text] text)
  ([prefix text] (str prefix text)))
```

- `s/fdef` targets a local `defn` or `defn-`. Use `s/cat` with fixed
  arguments and an optional final `(s/* T)`, or `s/alt` with distinct fixed
  arities and one shared `:ret`. Other argument regexes, overlapping
  arities, and `:fn` conditions remain unchecked.
- For several `:t/sig` arities, use a vector or list of signature vectors.
  `[number? & string? :-> number?]` gives each extra argument the same type;
  an exact fixed clause takes precedence at a matching argument count.
- `s/keys` is an open map shape. A literal map contract, such as
  `{:name string?}`, is closed. Use `(t/map {:req {:id string?} :opt {:label string?} :extra :open})`
  for inline required and optional fields. Omit `:extra` for a closed shape.
  An optional field can be absent; a present nil still needs a nilable type.
- `s/keys` checks key presence even when the value spec is missing. The
  unknown field type still reports incomplete coverage. A missing spec
  referenced directly is an error. Named specs resolve across source files
  and via declared aliases, including `:as-alias`.
- `:as-alias` also resolves auto-qualified keywords and supports navigation.
  Runtime calls through an alias-only namespace report `PNX9003` when loading
  is unconfirmed. Ordinary `ns` requires establish loading directly or through
  fully read project namespaces with unambiguous source resources. The implicit
  `clojure.core` namespace and references to the current namespace are already
  available. A `:refer` on an alias-only libspec requires proof of an earlier
  direct load in that `ns`.
- The standard `clojure.core` catalog follows the version pinned in
  `deps.edn`. A public Var with an unchecked type reports a coverage gap.
  A macro with an unchecked scope reports the gap at its operator.
- Repeating a field with the same spec in `s/keys` preserves its type and
  required presence. Different unqualified specs that resolve to the same
  field still report a collision.
- `(s/coll-of (s/tuple K V) :kind map?)` checks map entries using `K`
  for keys and `V` for values. Without `:kind`, `s/coll-of` supports
  `any?` and modeled map element shapes, including `::locations` from
  lsp4clj. For a map input, the elements are its entries. An empty map
  satisfies the element constraint. An individual map entry can itself
  satisfy the constraint when both its key and value have the required shape.
- `s/every` checks the supported collection kind and length options,
  including `:count`, `:min-count`, and `:max-count`. The report marks
  element types as unchecked because the runtime samples elements.
- `:count` in `s/coll-of` and `s/every` is exact for counted kinds such as
  vectors and sets. Spec checks uncounted sequences with `bounded-count`.
  When the kind can admit those inputs, Parenox retains the guaranteed
  bounds and marks the remaining count constraint as unchecked.
- A `some?` spec accepts non-nil values, including `false`, subject to
  Spec's reserved invalid value.
- `s/fspec` uses `s/cat` and `:ret` for callback contracts. Direct
  fixed-arity calls can supply types to `fn` and `#()` arguments, including
  values at declared keys in a literal map argument. Fixed callback contracts
  also reach fields through nested literal maps when the contract declares
  each key on the path. For maps with known source-order evaluation, a
  computed key can select the field when its value is proved exactly.
  Each such field receives its own callback type. A literal closure can use
  the function signature from `(s/nilable (s/fspec ...))`.
  A nilable map supplies field types when the argument is a map literal.
  General callback and variadic inference remain limited.
- `t/all` supports a fixed generic arity with up to three type parameters.
  At most one parameter can come from an immediate callback result. Inference uses
  arguments, not the expected return. Use `(a :< number?)` for a supported
  scalar bound. Empty collections alone do not establish an element type.
  A later argument or required field can supply evidence when an earlier
  projection is empty or has an unknown type.
  A type parameter can be inferred solely from a callback result.
  For a known callback return shape, each required map field can supply evidence.
  If the callback value may be one of several checked functions, each
  alternative must supply evidence and the result includes all of their types.
  A dictionary can supply independent key and value types through
  `(s/map-of k v)`, including for the parameters of an inline callback.
  A callback field in a literal map can use type arguments inferred from other
  arguments of the call or from required ordinary fields in the outer map.
  The callback can be nested through declared fields of closed maps.
  Nilable callbacks and nilable map arguments can use type parameters
  established by another argument or a required ordinary field.
  Optional fields are checked when present. A single required callback field
  can supply the result type parameter through a path of required fields
  when the other fields have independent types.
  See [generic callbacks](../examples/generic_callbacks.clj),
  [two-input inference](../examples/generic_zip.clj), and
  [typed map boundaries](../examples/map_boundary).

A successful `s/valid?` narrows supported scalars, open maps and
collection element shapes in the true branch.
The standard `s/check-asserts` requires a Boolean flag and returns the
input. Changes to the global assertion setting report a coverage gap.
For a named `s/coll-of` of modeled `s/keys :req-un` maps, `s/conform`
can convert fields recursively in a vector of known elements.
It preserves extra unqualified fields, returns `::s/invalid` when an
element fails, and tracks overflow in nested `int` calls. For a map
entry, it preserves `MapEntry` when both elements retain their JVM
identity and returns a vector when one changes. Open maps,
registry-sensitive qualified keys, unknown entry identity and other
unmodeled reconstruction cases report an analysis gap.
An approximate map shape does not prove the runtime predicate returns true.
Recursive specs, dynamic spec names, and unsupported projections report gaps.

A direct spec alias can use a target registered earlier in the same
source. A reference to a later registration reports `PNX9001` on the
alias. An existing `s/keys` map may resolve its field registrations later.
[JVM fixture](../tests/fixtures/spec-alias-order.clj)

A modeled `s/or` with named map branches returns a `MapEntry` with the
selected tag and conformed value. It tries branches in source order and
preserves exceptions from branches it visits. The input contract remains
the union of accepted maps. [JVM fixture](../tests/fixtures/spec-document-changes-entry.clj)

The `::document-changes` pattern in lsp4clj conforms a collection of
tagged entries and projects their values with `map second`. The checker
models the resulting sequence for known ordered or empty collections and
small set literals. For a nonempty set, the result preserves the possible
value types. Set traversal and deduplication can change the order and
length. Validation and conversion errors precede the lazy sequence.
[JVM fixture](../tests/fixtures/spec-document-changes.clj)

The `::changes` form uses `(s/coll-of (s/tuple string? ::edits) :kind map?)`.
On a known closed map, the checker preserves string keys and conforms
each edit collection. A key of another type rejects its entry before
its value is conformed. `::workspace-edit` can use this dictionary and
`:document-changes` in the same input. [JVM fixture](../tests/fixtures/spec-workspace-changes.clj)

As a spec predicate, core `identity` accepts truthy values and excludes
`:clojure.spec.alpha/invalid`. For a named scalar spec defined directly
with `identity`, `s/conform` returns the input on success and `s/valid?`
can narrow the input in the true branch.

A literal set used as a spec predicate rejects `nil`, `false`, and
`:clojure.spec.alpha/invalid`, including when those values occur in the set.
Parenox can check `s/valid?` and `s/conform` against small sets of supported
scalar literals. A literal union in `:t/sig` can include `nil` and `false`.
Use `false?` or `(s/nilable false?)` to validate canonical false values.

A named spec of the form `(s/and string? #(= % "create"))` checks one
literal string when both predicates resolve to core functions. It preserves
the input on success and narrows `s/valid?` to the matching string. The
exported contract uses a singleton set and can be imported without the
provider source. [JVM fixture](../tests/fixtures/spec-file-kind.clj)

Use `int?` in source contracts and conditions to check for a JVM `Byte`,
`Short`, `Integer`, or `Long`. For example, `2147483648` satisfies
`int?` and `1N` satisfies only `integer?`. Parenox reports `PNX9004`
when an argument's class is required by a contract and cannot be proven.

Guarded finite sets such as `(s/and int? #{9223372036854775807})`
retain exact signed long values through checking and extern import.
An `integer?` guard also accepts equal BigInt values.
[JVM fixture](../tests/fixtures/signed-long-types.clj)

With proven fixed-precision integer operands, `+`, `-`, `*`, `inc`, and
`dec` return a fixed-precision integer on success. Safe results retain their
known value or range. When overflow is possible, the checker accounts
for `ArithmeticException` without assuming the compiler's unchecked
math setting. [JVM fixture](../tests/fixtures/fixed-arithmetic.clj)

Unary `+` and `*` preserve nil. A direct variadic arithmetic call can
throw during an inlined step before computing later operands. A call
through `apply` or a local arithmetic function alias computes its operands
before invoking the function. `+`, `-`, and `*` keep their types when
passed as callbacks. A root write leaves the JVM's compiler-inlined
arities available and makes calls through the changed Var unchecked.

For `(s/and integer? (s/conformer int))` with the core functions,
`integer?` accepts Clojure integers, including BigInt. A successful input
must fit a signed 32-bit integer and can have any integral storage class.
The normal result is a JVM `Integer` and satisfies `int?`.
In a direct `s/conform` on this named scalar spec, a non-integer returns
`:clojure.spec.alpha/invalid` and overflow throws. `s/valid?` distinguishes
true, false, and an exception. Arbitrary conformers and user predicates
remain outside the modeled cases. See the
[JVM fixture](../tests/fixtures/spec-int-conformer.clj).

`name` preserves strings and extracts the exact name of literal keywords
and symbols. A general symbol can return a string or nil. `namespace`
extracts the exact namespace of a qualified literal and returns nil for an
unqualified identifier. A general keyword or symbol can return either.
Both calls diagnose a proved argument mismatch at the argument span. An
unverified argument leaves a coverage gap and an unknown result. A custom
JVM `Named` implementation can return a string or nil or throw.

For a loaded `(s/conformer name)` registration, `s/valid?` returns true on a
normal result and propagates exceptions, including `NullPointerException`
for nil input.
The unrestricted conformer has no static input projection. Function
contracts and extern snapshots can declare an explicit supported input
domain such as `(s/or :text string? :key keyword?)`.

Named specs can use the same literal enum map as a predicate and a
conformer. In `(s/and int? event-types (s/conformer event-types))`,
`event-types` must be a uniquely defined, non-dynamic map declared earlier
in the same file. The checker supports up to 32 signed 32-bit decimal
keys and keyword, nil or false values. A mapped keyword other than
`:clojure.spec.alpha/invalid` is a successful result. On a successful
`s/valid?`, the original value narrows to one of the accepted integer
keys. Direct `s/conform` returns the mapped keyword or the invalid marker.
Exported EDN uses a guarded set such as
`(clojure.spec.alpha/and clojure.core/int? #{1 2 3})`. The guard
preserves the JVM integer-class restriction when importing the contract.
For example, the imported contract accepts `1` and rejects `1N`.

For the two-arm `:code-action/kind` spec in lsp4clj, the checker models
the local keyword-to-string table and the `string?` branch. A mapped
keyword produces its table value. String input keeps its identity.
The accepted input types also survive export and source-free import.
[JVM fixture](../tests/fixtures/spec-code-action-kind.clj)

For a local `clojure.set/map-invert` of a prior literal keyword-to-code
table, `(s/and integer? table (s/conformer table))` models the inverse
spec with a finite, class-independent input domain. The table needs
unique signed 32-bit decimal codes and an explicit load of `clojure.set`.
An exported `(s/and integer? #{1 2})` accepts `1` and `1N` as the same
code. The inverse var itself exports as an inert map, including any
entries whose value is the spec invalid marker. Inference and export use the
same captured map. An unchecked data reader call before the inversion
prevents proving the result.

### EDN externs

Externs are trusted, inert declarations for qualified names, not
implementations:

```edn
{vendor.store/find [string? :-> (clojure.spec.alpha/nilable map?)]
 vendor.uri/decode (t/nil-preserving [string? :-> string?])
 vendor.text/has-prefix? {:sig [t/any t/any :-> boolean?]
                          :guard [:then 1 string?]}
 vendor.store/default-limit {:value 50}
 vendor.bindings/with-bindings {:macro :let-like}
 vendor.service/operation {:macro :fn-like}}
```

A checked source declaration takes precedence. Built-in string search and
core string parsing rules apply when their names lack an explicit contract.
Duplicate externs or attempts to replace other modeled built-ins report
`PNX2790`. Literal values describe the
initializer, not later runtime changes. A `:let-like` description supplies
lexical scope for sequential bindings, not the macro's result, effects, or
tail positions; such calls still report `PNX9009`.
Bindings can use symbols and ordinary map or vector destructuring.
Known source macros with unknown scope report `PNX9001` at the call.
Their arguments are treated as syntax until a supported scope describes
how the macro binds them.
A `:fn-like` description checks names in a function-shaped body. Supply a
literal keyword or symbol, optional docstring and attribute map, a parameter
vector, and the body. The checker resolves destructured parameters and local
uses. `PNX9009` marks the remaining gap for inferred types, generated
definitions and expansion effects.
Add `:sig` to a `:fn-like` extern to check the body against declared
parameter and return types. The signature describes the function body.
The report still marks generated definitions and expansion effects as
unchecked.
Use `{:macro :malli-fn-like}` for a known top-level function-definition
macro with Malli-style inline `:-` schemas. The checker supports a single fixed
parameter vector with primitive schemas, `[:maybe schema]`, and
`[:or schema ...]`. Registry-dependent schemas and macro expansion
effects report `PNX9009`. The checker reports `PNX9003` for unresolved
local Vars in the body when top-level forms leave the namespace inventory
incomplete.
Add `:generated true` when the loaded provider generates the macro's Var.
This contract applies to names whose source Var inventory is incomplete.
Written source declarations still take precedence.

A `def` initialized by a qualified call to a loaded function can retain
the declared result type. Arguments can be literals, earlier local vars, or
qualified Vars with known initialized types in loaded namespaces.
Map lookups preserve declared field types. Calls to a returned function
report mismatches with the factory contract as their source. Load-time
effects remain unchecked.
Stable `def` initializers that call standard `constantly` with inert data
also preserve the returned function's result type across namespaces.
A qualified Var read such as `(def defaults catalog/options)` carries
the loaded source or extern's type into the new definition. Literal map
fields, fixed vector positions, and function contracts remain available at
later uses. A proven read leaves other eligible function bodies available
for inference. An unproved root value leaves a gap at the initializer.
The standard `set` applied to a fixed ordinary vector of exact scalars can
also preserve membership across definitions, including when the vector comes
from another loaded namespace.

A stable public `defn` with one fixed arity can infer a signature for a
single literal scalar, vector, or keyword-keyed map. It can also return an
unhinted parameter directly or copy up to three parameters into required map
fields and fixed vector positions, including in nested structures.
One standard `let` with plain sequential bindings can name intermediate
data values. Each initializer and the final expression must be in this data
subset.
Calls preserve the supplied types and ordinary collection evidence across
namespaces, including for fields copied from arguments. Explicit source and
extern signatures take precedence. A pure `if`, `when`, or `when-not` can
infer a finite union, including nil for an omitted branch. When it tests a
parameter directly or via the standard `nil?` or `some?`, callers select the
literal branch if they can prove the test. Exported signatures retain the union.
A root write leaves the direct compiler inline of standard `nil?` intact.
Calls through its Var value retain a coverage gap after the write.
Computed bodies outside these forms and destructured parameters still require
a signature.

A top-level call to a loaded source function can check its argument expressions
and known arities without a `:t/sig` annotation. `PNX9001` marks unchecked
parameter types and load-time effects. If an argument provably stops evaluation,
the call's runtime arity is unreachable. When the call is reached, a proven
arity mismatch terminates it with `clojure.lang.ArityException`. A detected
write to the Var root removes the arity proof.

Use `(t/nil-preserving [Arg :-> Result])` in an extern for a unary function
whose result is Nil exactly when its input is Nil. Write the non-Nil input
and result types in the vector. A call with a proven non-Nil argument returns
the written result type. A call with Nil returns Nil. A call whose argument
can be either retains the nullable signature. Extern validation requires
evidence of the relation between the input and result.

An extern may attach a guard to one or more fixed signatures. The guarded
argument index must exist in every signature.
The `:guard` vector uses a 1-based argument index. `:then` refines
the argument when the result is true. `:both` also excludes the predicate's
type when the result is false. Both require a Boolean result.
`[:some 1 string?]` refines the first argument when the call returns a
non-nil value, including `false`. It works with direct tests and simple
`let` locals tested with `nil?` or `some?`.
`check` trusts the declaration.
`validate-externs` requires a verified source guard that supports the promise.
For a source guard shared by several arities, the same parameter must occupy
the same position in each clause and every clause must prove the guard.

### Validating library externs

`parenox validate-externs --config parenox.edn` checks source bodies and
compares the library's `:externs` promises against its public definitions.
`:dependency-externs` are trusted for calls but not validated. Validation
requires a complete check. A known mismatch reports `PNX2322`; missing
definitions and unproven compatibility report `PNX9011`.

### Exporting public contracts

`parenox export-externs > current-api.edn` writes a checked snapshot of public
function signatures, verified guards, and literal vars, with named specs
inlined. It requires a complete source check and verifies that the generated
EDN preserves those contracts before printing it.
If the checks need Java metadata from a resolved classpath, pass the same
`--classpath classpath.txt` file you would use with `check`.
Snapshots above the export size or nesting limits report `PNX9012`.

### Proposing named spec contracts

`parenox propose-contracts` reads named `s/def` forms and writes EDN to
stdout. Each proposal includes the original form and its location, the input
domain, the result of `s/conform`, and a list of unknown parts. `Input (Any)`
binds the value named `Input` in the result type, including when the value is
`nil`, `false`, or `:clojure.spec.alpha/invalid`.
Use `t/any` in a type signature when the slot accepts every Clojure value.

The `:externs` map contains the generated entries whose conversions
round-trip independently of the source. Use `--externs-only` to print this
map directly. Load it with `check --externs` or `:externs` in `parenox.edn`.
The command marks resolved entries already supplied by an extern file as
`:existing` and leaves them in that file. Proposals whose conversions cannot
be exported have `:extern nil`.

Named spec externs use a qualified keyword and a map with `:spec` and `:ns`.
`:ns` names the namespace that registers the spec. The consumer needs an
explicit `:require` or `:use` of that namespace for `s/conform` or `s/valid?`.
Parenox also uses the input domain in source function signatures. A source
registration or a source file providing the declared namespace takes
precedence. References to named spec externs from
another `s/def` or from signatures inside extern files remain outside this
workflow. The current exporter supports strings, finite sets of strings, and
single-field map conformers. The conditional forms cover `when (vector? input)`
and the signature-help pattern that passes through maps after testing for
vectors. Literal maps retain their shape in the return type. A general map
type includes both results because a JVM object can implement both interfaces.

Guarded map projections also cover the semantic-tokens pattern. It tests
keyword lookups for truthiness and then constructs a nested map from further
lookups and boolean conversions. Repeated reads from a literal map retain
the types established by the guard. For opaque inputs, each lookup can
return a different value or throw. The proposal describes the normal result
and marks the accepted input domain and exception classes as unknown.
Its EDN still supports checking calls to `s/conform` and `s/valid?`.
Using that spec as a function argument type reports an unchecked input.

A map projection can also contain a lookup and fallback that read the same
Var. The text-document-sync proposal includes the adjacent literal initializer
in `:initial-table`. The initializer and spec must follow the namespace
declaration. The EDN contract reads the qualified Var in both places
and preserves Clojure truthiness. A root change can alter the lookup or fallback
result, so the runtime value and exception classes remain unknown.

`s/keys` with direct child specs declared in the same source file and runtime
namespace can be exported as a bundle. Selecting the parent adds its referenced
specs to the generated EDN. Generation reuses matching contracts
from files passed with `--externs`. Pass the generated and reused files to the
consumer. Import resolves children across all supplied EDN files. Missing or
conflicting children prevent checking the parent. Each child must have the
same runtime `:ns` as the parent, and the consumer must load that namespace.

Bundles can contain nested `s/keys` and direct keyword aliases. A source
alias must follow its target registration in the same file. The exported
alias keeps its target keyword, as in `{:spec :wire/position :ns wire}`.
Import resolves the graph from all supplied entries before using it. Cycles,
missing targets and graphs exceeding the supported bounds report a gap.
To evaluate the forms on a JVM, register alias targets before the aliases.

Imported bundles check literal maps with known keyword fields at each level.
Additional qualified keys use their loaded registry definitions. The checker reports
an analysis gap when the registry entry is unavailable, or when the input
may be an opaque map implementation. Required keys are tested before
field conversion. Child specs with unchecked inputs retain that limitation
when the parent is used as an input type.

The lsp4clj `position` bundle reuses the checked `int` conversion for `line`
and `character`. The successful input range is signed `Int32`, and `int`
returns a JVM `Integer`. For standard JVM integer classes, exceeding the
signed `int` range throws `ArithmeticException` if the value fits a `long`.
Exceeding the signed `long` range throws `IllegalArgumentException`.
Non-integer input returns the spec invalid marker, or `false` from `s/valid?`.
Proposal result types describe return values. The exported form retains the
conversion and its exception behavior. Broad arbitrary-width input types
allow additional exceptions from custom JVM numeric methods.
For imported integer conversions, `s/valid?` alone gives no range guarantee
about the original integers. Virtual conversion methods can return a different
numeric value.

The lsp4clj `:file-event/type` contract converts the fixed integers `1`, `2`
and `3` to `:created`, `:changed` and `:deleted`. It preserves the `int?`
guard, so an equal arbitrary-precision integer such as `1N` is invalid.
The exporter supports 1 to 32 distinct decimal `Int32` keys with literal
keyword values. Auto-resolved keywords and `:clojure.spec.alpha/invalid`
are outside this form. The predicate and conformer must use identical
literal tables or a single literal table from the immediately preceding
`def`. The JVM captures the table when it registers the spec. The exported
form inlines it in both stages and can be imported alone or inside the
`did-change-watched-files-params` bundle.

The default `s/coll-of` form with a named map spec can also be exported.
The source element spec must be registered earlier in the same file. The
spec on the JVM resolves the element on first use and caches the outcome.
Parenox checks imported calls on proven literal vectors of up to 32 elements.
It evaluates vector expressions before checking elements in encounter order.
Conformance stops at an invalid element or an exception. The normal result
preserves the vector shape and each converted element. Other collection
shapes can report an analysis gap.
This also works for a literal vector in a literal map field, such as `:edits`
in the lsp4clj `text-document-edit` spec. At every map level the checker
requires proof of an ordinary map and checks required keys before values.
When traversal order is unknown, different map fields can contribute both
an invalid result and a possible exception.

The lsp4clj `changes` spec also exports the map form
`(s/coll-of (s/tuple string? ::edits) :kind map?)`. For a literal map with
known keys, Parenox checks each key before its value and preserves each
URI in the output alongside its conformed vector of edits. A rejected key
skips its own value's spec. Another entry may already have thrown an
exception. The imported contract checks literal maps and bounded literal
vectors. Other collection implementations can report an analysis gap.

Run the lsp4clj 2.0.1 examples with the pinned `coercer.clj` source.

```sh
coercer=$(mktemp -d)/coercer.clj
curl -fsSL https://raw.githubusercontent.com/clojure-lsp/lsp4clj/1ff6c687f4e2af214d30df0d50749ea4a15b42c8/src/lsp4clj/coercer.clj -o "$coercer"
just build
target/release/parenox propose-contracts "$coercer" \
  --spec :server-capabilities/code-lens-provider \
  --spec :server-capabilities/signature-help-provider \
  --spec :server-capabilities/semantic-tokens-provider \
  --spec :server-capabilities/text-document-sync \
  --spec :lsp4clj.coercer/server-capabilities \
  --spec :lsp4clj.coercer/position \
  --spec :lsp4clj.coercer/range \
  --spec :lsp4clj.coercer/additional-text-edits \
  --spec :lsp4clj.coercer/text-document-edit \
  --spec :lsp4clj.coercer/changes \
  --spec :file-event/type \
  --spec :lsp4clj.coercer/did-change-watched-files-params \
  --spec :markup/kind
just pilot-contract-smoke "$coercer"
clojure -M tests/fixtures/spec-code-lens-provider.clj
clojure -M tests/fixtures/spec-conditional-provider.clj
clojure -M tests/fixtures/spec-signature-help-provider.clj
clojure -M tests/fixtures/spec-semantic-tokens-provider.clj
clojure -M tests/fixtures/spec-text-document-sync.clj
clojure -M tests/fixtures/spec-server-capabilities.clj
clojure -M tests/fixtures/spec-position.clj
clojure -M tests/fixtures/spec-range.clj
clojure -M tests/fixtures/spec-additional-text-edits.clj
clojure -M tests/fixtures/spec-text-document-edit.clj
clojure -M tests/fixtures/spec-workspace-changes.clj
clojure -M tests/fixtures/spec-enum-conformer.clj
```

The smoke test imports generated EDN in a consumer with no provider source.
It checks the exact output field type of the lens conformer, both branches
of the vector conformers, and the signature-help map and vector inputs. It
checks `s/conform` and `s/valid?` on the capabilities bundle and a type error
for `"html"` in place of `"markdown"`. In the editor, hover on a named spec
declaration or a resolved type reference shows its inferred contract and source
location.

### Comparing releases

```sh
parenox diff-externs --before previous-api.edn --after current-api.edn --json
```

Use `--before-config` and `--after-config` when either side relies on source
specs. Each side resolves its own specs; dependency externs are not part of
the public comparison. Exit 0 means that the new snapshot preserves the old
promises. Incompatible and unproven changes exit 1; usage and I/O errors
exit 2. Changed literal values can break compatibility even at the same
type. JSON includes a structured path to the failure, such as an argument's
nested field.

## Current scope

| Area | What Parenox checks |
|---|---|
| Flow | Lexical scopes, conditionals, literal `case` and `condp =`, `loop`/`recur`, `try`/`catch`, core threading, and selected predicates |
| Maps | Presence, required/optional fields, open and closed shapes, dictionaries, stable lookup narrowing, and supported reads, updates, and projections |
| Collections | Vectors, sets, map entries, sequences, positional destructuring, and selected calls including `mapv`, `filterv`, `some`, `every?`, `reduce`, and `reduce-kv` |
| JVM | Selected regex, string, and exception operations; instance methods with local bytecode when dispatch is known |
| Unannotated code | Source name resolution, known arities, selected string checks, and argument mismatches against explicit externs |

Clojure truthiness distinguishes nil and false from zero and empty
collections. Core `boolean` converts nil and boxed Boolean values with
the JVM's Boolean conversion. A separately boxed false can pass an `if`
test while `boolean` returns false for that value.
Saved results from standard predicates such as `string?`, `keyword?`, `nil?`,
and `some?` narrow the original value in Boolean tests. A saved `some?` result
still treats `false` as present. A positive scalar test can narrow a JVM value
declared with a broader interface to the tested scalar type.
A comparison of standard `count` with an integer literal can narrow a
union of inputs with known lengths. Both branches keep only the alternatives
whose count can satisfy the test. For a local collection with a proven
length bound, the comparison itself can also return an exact boolean.
The same bounds apply when a local binding stores the comparison's result.
For JVM strings, these comparisons can also constrain the UTF-16 length.
The bounds apply to indexed reads and to the supported String methods.
A proved in-bounds `charAt` adds no bounds exception to its enclosing
`try`.
Saved binary order comparisons with an integer literal also keep the tested
range for fixed-precision integers in the JVM int domain.
A missing key is not a present nil or false. `get` and map
destructuring defaults apply only to absence, and their default expressions
are evaluated eagerly. Clojure 1.13 checked lookups such as `req!`,
`:keys!`, and `:syms!` require presence and preserve the field's value
type. In `:keys`, a keyword such as `::catalog/item` binds `item` from
the resolved keyword. In `:syms`, the key is a symbol, including in
qualified directives such as `:catalog/syms`. Checked directives can
require supported scalar literal keys after `&`.
[JVM fixture](../tests/fixtures/map-binding-shorthands.clj)

A sequence with known positions can supply alternating keys and values to
a map binding. Later values replace earlier ones at the same key. An
unpaired final value can be `nil`, a proven closed ordinary map, a map
entry, a proven ordinary vector with two elements, or a sequence of map
entries with known positions. An empty sequence becomes an empty map,
and a single item becomes the saved input as-is.
Nested map evidence is retained in literal sequences
read from source vars or EDN externs. The checker can handle finite
alternatives of supported inputs, including branches that yield maps or
`nil`. Open sequences and unproved trailing collections report a coverage
gap.

`:select` binds the entries for selected keys, and `:all` includes the
rest of the input map. Both support `:or` defaults on closed maps or
`nil` inputs. A present `nil` value takes precedence over a default.
When the input and defaults are both `nil`, the projection yields `nil`.
Ordered nested map bindings project their children under the parent keys.
A named child result is read when the enclosing projection is computed.
Open maps and nested bindings with unproved ordering or keys report a
coverage gap.
`:excess` binds entries outside the selection and yields `nil` when no
entries remain. For ordered nested bindings over closed maps or `nil`, it
collects child map leftovers under their parent keys. A local default can
supply its binding while the excess map reflects the original input.
`:missing` binds a map from absent required keys to `nil`, or `nil` when
all required keys are present. A local for an absent required key also
binds to `nil`, and present `nil` or `false` values still satisfy the key
requirement. For ordered nested bindings over closed maps or `nil`, a
child's missing keys are collected under its parent key. The enclosing
projection reads a named child result after the other bindings. A local
that shadows the accumulator reports a coverage gap.
On a proven ordinary map, `dissoc` matches exact fixed-precision integers
and Clojure `BigInt` keys with the same value. `select-keys` stores the
selector's key object. A selector whose stored integer class is unmodeled
reports a coverage gap at the selector argument.

Positional bindings fill missing positions with nil. In
`[head & tail :as whole]`, `whole` holds the original collection and
`tail` holds the remaining seq or nil. See `just checked`, `just defaults`,
and `just presence`.

The core `map?` predicate recognizes modeled persistent maps and narrows
an unknown local or a known field to a map in the true branch. A general
numeric type can overlap with `IPersistentMap` through a JVM subclass.
Those numeric values keep both branches possible.

`for` and `doseq` check seqable inputs, sequential bindings, destructuring,
and `:let`, `:when`, and `:while`. `for` evaluates the first source expression
immediately but defers traversal and the body. `doseq` is eager and normally
returns nil; with no bindings or only `:let` clauses it returns the last body
expression. `some->` and `some->>` skip the remaining steps on nil and pass
false through. A stable read of the original input keeps the non-nil type
in later steps. A standard `seq` guard narrows a stable local or map lookup by
emptiness. `when-first` makes the same nonempty refinement inside its body
and binds the first element, which can itself be nil or false.

Sequence operations such as `seq`, `first`, and `drop` use JVM class
metadata to recognize `Iterable`, `CharSequence`, `Map`, and `Seqable`
sources. The element type is unknown without Clojure collection evidence.
Use `iterator-seq` to adapt a raw Java iterator before traversal.

A tuple spec checks indexed positions. Sequence and reduction operations
require evidence of ordinary vector behavior before they use those positions.
For a structural tuple with unconfirmed traversal, Parenox reports a coverage
gap and withholds exact callback types. Indexed reads retain the tuple contract.
After a static `ns` declaration, Parenox can infer the exact string for a
top-level `def` that calls standard `str` with literal strings, keywords and nil.
Auto-resolved keywords use the initializer's namespace and its declared aliases.
In the same stable scope, `(into #{} (keys table))` preserves the keys of
an ordinary literal map. An empty vector destination preserves positions
when the map's iteration order is proved.
For a small literal vector, `into {}` with a standard `map`
transducer can build a literal map in a `def` initializer. An entry can
contain the callback argument and literal values.
The expression `(->> input (map name) vec)` can also produce an exact string
vector when `input` is a literal vector of keywords and strings or names an
adjacent literal definition of that vector. The participating core operators
must resolve to their standard definitions.
An opaque top-level effect ends this analysis for later initializers. The bounded
result is a source literal that can be exported as EDN.
A later data reader call can change an earlier var's root. Parenox withholds
proofs about literals loaded before such a call, including during extern
validation.
A static `ns` can be followed by literal definitions and literal `require` forms
that establish reader aliases. This covers `:as-alias` and `:as` for libraries
the `ns` already loads. Each alias takes effect after the full `require` form
has been read. If a top-level form with unchecked effects ends this proof,
later uses of the introduced aliases report a coverage gap. An unresolved alias
after a `require` that may load a library is also a coverage gap.
A literal `in-ns` in this prelude supplies the current namespace for subsequent
unqualified auto-resolved keywords and maps within the same evidence boundary.
Aliases in the entered namespace and subsequent unchecked effects can leave
the reader context unresolved. Parenox reports those cases as coverage gaps.
A tagged literal's payload uses the reader namespace at the time it is read.
An unchecked data reader call can change that namespace after the payload
completes. Later auto-resolved keywords and maps then have a coverage gap.
Duplicate checks on auto-resolved keywords in a collection with a data
reader call require their resolved values.
Reader discards can still call data readers while consuming their operands.
The checker reports an active tag inside `#_` at its written span.
The JVM also compiles regexes in discarded and inactive conditional forms.
When that validation is unchecked, the regex receives a coverage diagnostic.
The reader reports unmatched groups and definitely unclosed character classes
in simple regex literals.
A top-level call to the standard `comment` macro still goes through the reader.
The checker omits its body from declaration and dependency collection when
it can establish the reader and macro behavior. Unchecked regular expressions
in the body and active tag handlers that may already have run leave coverage
open.
Map shapes can use literal nil, booleans, characters, keywords, strings,
symbols and supported exact integers as keys. `{label string?}` in a contract
describes a map such as `{'label "text"}`. In an ordered map literal, a symbol
can supply a key when its checked value is exact. Branch narrowing can
establish that value. Clojure 1.13 alpha11 preserves the order of literals with
up to eight entries, or up to 64 when every key after the eighth is a keyword.
In these maps the checker follows evaluation from each key to its value and
retains an exact key when it can prove the result. A single-entry map also
pinpoints a type mismatch at its value expression. A proven runtime key or set
element collision produces `PNX2790` after operand evaluation and stops
collection construction.
Parenox models the JVM's 32-bit conversion for associative reads when the
exact integer fits in a signed long. A vector rejects boxed `Byte` and
`Short` keys, which can still satisfy `int?`. The checker accounts for a miss
in `get` and `find` and an `IllegalArgumentException` in vector invocation.
String lookup and `nth` accept these two classes.
[JVM fixture](../tests/fixtures/index-key-classes.clj)
In unannotated functions, resolved `nth` and `subvec` calls can report a
proven bounds error even when the function lacks a checked signature.
On a known string, `get`, `nth` and `String.charAt` preserve an exact
character at a known UTF-16 position. A surrogate code unit has type
`Character`.
Vector invocation retains the evidence for a stored collection at a proven
index. A vector `find` preserves the original queried key in its entry.
Map `find` uses the stored key domain because numeric equality and
comparators can match a different key.
`key` and `val` preserve the selected field of a known map entry, including
a false or nil value. A proved nil argument throws `NullPointerException`.
A proved non-entry argument throws `ClassCastException`. The checker reports
either mismatch at the argument. An input that might implement
`java.util.Map.Entry` leaves a coverage gap if the implementation is unknown.
For a dictionary contract with an unknown comparator, a disjoint key type
alone cannot establish that `get`, `contains?` or `req!` will miss.
Ordinary map lookups use the original key's value. The separate `nth`
operation checks for overflow.
For a proven ordinary map, exact integer queries with known JVM
representations can select the same field across classes. Narrowing an
`integer?` input to a value can still leave a custom BigInteger's hash
behavior unchecked. `find` returns the stored key.
For a known ordinary map, conditional keys with exact integer alternatives
use the same equality rules. A `req!` lookup can prove presence when every
alternative addresses a present key.
On a proven ordinary map, `assoc` can write an exact fixed-precision
integer key and replace a modeled stored key through an equivalent `BigInt`.
Creating a `BigInt` key or updating an equivalent key with an unproved
stored class reports a coverage gap.
When passed to `reduce-kv`, invoked through `apply`, or saved in a
local, the standard `assoc` keeps the same map and vector update rules.
The standard `vector` also preserves its positions through local aliases
and fixed spreads. Lazy `map` with standard `identity` or `vector`
preserves positions from fixed ordinary vectors. Traversal remains
deferred. `into` can use these positions to place known pairs or map
entries in an ordinary map. A supported `map` transducer checks each
produced entry before advancing to the next callback invocation.
Two-argument `into` keeps the initial value for a proven empty source.
A nil target builds a list in reverse order when the source is a fixed
sequence. A false target with a proved nonempty source reports a type
error at the target.
Explicit top-level `alter-var-root` writes to modeled vars such as
`assoc` and `identity` withhold the built-in rule. Only checks that
reference the modified var need reconsideration after an edit.
`reduce-kv` can also traverse a fixed ordinary list of JVM map entries.
It checks each entry before invoking the reducer and honors an early
`reduced` result. An open input or an unproved entry reports a coverage gap.
For a vector with length bounds, the initial value is a normal result
only when the vector may be empty. Small exact lengths also preserve the
indices supplied to the reducer. For open lengths the indices retain their
JVM integer type. An empty vector still casts the reducer
to a callable without invoking it.
The fallback for a proven empty JVM array returns the initial value.
A nonempty primitive array fails on its first boxed element. A reference
array without element evidence leaves an entry-type gap.
An empty string likewise returns the initial value. On the nonempty path,
its first character fails the map-entry cast before the reducer runs.
Ratio literals use exact arithmetic to establish integral values and their JVM
class, including when the operands exceed 128 bits.
[JVM fixture](../tests/fixtures/numeric-map-key-classes.clj)
A proven lookup miss retains the evidence for a supplied default collection.
Lookup arguments still evaluate before the lookup selects that default.
Symbols use themselves as lookup keys when called. Direct calls, fixed
spreads through `apply` and collection callbacks preserve the selected
value and the optional missing-key default.
The `number?` predicate can accept a JVM object with a custom `ILookup`.
Parenox reports a coverage gap when the receiver's type leaves this behavior
open.

`alength` uses the JVM array overload selected by a direct type hint such as
`^bytes`, `^ints`, `^objects`, `^byte/1` or `^"[B"`. Hints follow ordinary
`let` aliases. The checker verifies the receiver's type and nilability
independently of its hint. `bytes?` supplies byte-array type evidence in
contracts and guards. One-argument array constructors handle numeric sizes,
nil and ordinary literal vectors with compatible elements. Two-argument
initializers and opaque sequence inputs report incomplete analysis.
[Clojure Java interop](https://clojure.org/reference/java_interop)

Clojure primitive function clauses use `long` and `double` with up to four
fixed arguments. Parenox checks these restrictions and reports illegal
type hints on named rest parameters at the tag. An unboxed numeric
literal or a direct primitive conversion determines the JVM class of a
`let` initializer. Parenox reports a conflicting explicit tag at the binding.
Primitive function arguments supply the converted numeric type inside the
body. A boxed return can be converted to the declared primitive. An
incompatible unboxed return or `recur` operand gets a compiler diagnostic at
the expression. When the compiler class cannot be established, the checker
reports incomplete analysis.
[Clojure Java interop](https://clojure.org/reference/java_interop)

`conj` preserves fields when adding known map entries, pairs, or proven
ordinary maps to an ordinary map. A fixed sequence supplied as one item
must contain `java.util.Map.Entry` values. A two-element vector is a pair
when supplied directly. Unknown map implementations retain a coverage gap.

Set invocation and lookups through `get`, `get-in` and `req!` use the stored
element's type. An ordinary literal set can prove that a key is absent.
Small literal sets with exact scalar
members can also prove presence, including `nil` and `false`. Small
`conj` updates with exact scalar members keep that evidence and retain the
original stored object for an equivalent member. `disj` removes equivalent
scalar members from small ordinary sets and preserves the evidence for the
remaining members. A one-argument call returns its input. With removal
keys, `nil` and `false` yield `nil`. A set with an unknown comparator
keeps lookup and `contains?` open even when the searched spelling differs
from the known stored values.
`set` checks `nil`, strings and proven ordinary vectors, fixed lists, and sets.
It preserves membership for small collections of exact scalars and for
short strings whose UTF-16 units can be represented as character literals.
That behavior carries through local function aliases, fixed `apply` spreads,
and supported callbacks.
Known non-seqable scalars report a type error at the argument and can
reach an `IllegalArgumentException` catch. Open inputs leave a coverage gap.
If equivalent inputs have different JVM representations, Parenox leaves
the stored member unresolved because traversal and lookup can return
different objects. For an ordinary set with exact members, `count` and
the emptiness checks are exact. `first`, `seq`, `next`, and `rest` can use
the number of members without assuming an iteration order.
Two-argument `into` can extend a small ordinary set with a fixed collection
of exact scalars. A stable `def` can preserve the resulting membership for
other namespaces. When different JVM numeric classes represent equivalent
members, traversal and lookup can expose different objects and the checker
reports a coverage gap.
`into` with the standard `cat` transducer flattens one level of fixed
ordinary vectors and lists into a proven vector or small set. `nil` supplies
no elements. A reached non-seqable input is an `IllegalArgumentException`,
while open input shapes or hashing effects leave a coverage gap.
Exact members of a small ordinary literal set remain available through
source vars and EDN extern values. Changing membership can invalidate a
dependent check even when the set's inferred element type stays the same.
In a direct map destructuring binding, Clojure 1.13 evaluates the `:or`
defaults before the value to destructure. A default can run even when its
key is present or unused. A proven runtime failure in a default or initializer
leaves later bindings and the body subject to compiler checks.
After those expressions return, a known nil input with only ordinary
optional keys binds nil or the default without introducing an exception path.
A required key in the same shorthand patterns raises `IllegalArgumentException`.
Variadic bindings such as `[x & {:keys [limit] :as opts}]` can use known
keyword/value pairs, a single options map, or pairs followed by a literal map.
With an open rest sequence, Parenox reports partial coverage for the map conversion.
On the JVM, a dot in a local parameter or binding name produces `PNX1001`
on the written binding. Dots in destructuring keys are allowed when the local
name is valid. A named `fn` can use dots in its own name.
An explicit `:import` can name a JVM class in the default package, such as
`(:import SampleParser)`. The JVM resolves the class on the runtime classpath.
Default JVM classes and supported Clojure interfaces such as
`clojure.lang.IRecord` and `clojure.lang.IDeref` have type `java.lang.Class`
when used as values. Class values from other imports may require the
runtime classpath and report incomplete analysis.
The standard `instance?` expects a non-nil `java.lang.Class` as its
first argument. A nil object returns false. The checker can also prove
results for recognized literal class names and known JVM object types.
Tests against `String`, `Character`, `Boolean`, `Class`, `Number`, and
`Object` refine locals and map fields in the matching and remaining branches
when the class name resolves to the standard JVM class.
The standard `prefer-method` requires a JVM multimethod as its first
argument and returns that multimethod. The checker recognizes stable
source `defmulti` definitions and built-in multimethods such as
`print-method`. Dispatch preferences and conflicts with existing
preferences still report incomplete analysis.
One-argument `atom` returns a JVM Atom. A stable `def` with an inert
initializer retains that reference type across namespaces. The stored
value can change independently. For `add-watch`, Parenox
checks the reference and callback. A known Atom calls its watch with
four arguments on update. A nil callback is skipped. The returned
reference stays an Atom even when the callback will throw on update.
Callback execution and the watch state report incomplete analysis.
`reset!` on a known Atom returns the written value, preserving its exact
type. Updates of shared atoms still report unchecked validators and watch
callbacks. A direct update of a fresh one-argument `atom` has no such gap.
For a plain `defrecord` with unhinted fields, the generated positional
factory `->Record` preserves each field's input type, including nil
and false. The check follows a loaded namespace and fixed spreads
through `apply`. For a literal map, a fixed sequence of known entries,
or nil, `map->Record` retains extra fields and supplies nil for absent
record fields. A root write to `clojure.core/into` leaves the conversion
from entries unchecked. Other input shapes, hinted fields and custom
record implementations report incomplete analysis.
In the defining file, the field-only JVM overloads `(Record. ...)`
and `(new Record ...)` preserve the same field types. The checker
recognizes the generated constructor arities. Metadata and extension
arguments leave a coverage gap.
The JVM `ns-unmap` requires a namespace or namespace symbol and an
unqualified mapping name. It returns nil on success. Changes to the
namespace mappings report a coverage gap.
An unqualified name such as `step.next` can denote a JVM class. When Parenox
can verify an ordinary function with that name in the current file or in a
unique source namespace reached through `:refer`, it reports `PNX9001` at the
bare use and withholds the function's type there. Qualify the var to use its
contract. Lexical bindings and explicit Var operands keep their scope.
`let*` checks its local bindings in order and inherits the enclosing tail
position. The compiler form accepts symbol/value pairs in its binding vector.
`recur` must target a supported tail position and analysis is
bounded when argument types keep growing.

When `if` chooses between two inline functions passed to `reduce`,
`some`, `every?`, `not-any?` or `not-every?`, the collection operation
keeps its chosen callback throughout.
The callback sees the branch's types for captured locals and receives the
inferred element type. A reducer also sees the evolving accumulator type.
`some` returns the first truthy callback result, or nil if every result is
falsey or the collection is empty. On sequences with known positions, the
checker stops visiting elements once the result is guaranteed truthy.
`every?` returns false on the first falsey result and true when it
reaches the end. Its callback sees the inferred collection element type.
`not-any?` returns false on the first truthy result and true at the end.
`not-every?` returns true on the first falsey result and false at the end.
Both use the original core functions captured at initialization.
All four searches accept JVM arrays. Primitive arrays supply boxed elements
to the predicate, and a known empty array skips predicate invocation.
An inline `fn` saved in `let` can specialize in direct calls and supported
collection operations, including a checked callback contract. It retains
the lexical bindings from its definition. A named local `fn` can call itself
through its lexical name, including across supported arities. Its parameters
and inner bindings can shadow that name. Recursive analysis is bounded.
Using that function as data leaves a coverage gap.
`fn*` supports symbol parameters in direct calls and modeled inline callbacks.
A map at the start of its body evaluates as an ordinary expression. When
`fn`, `fn*`, and `#()` are used as values, Parenox checks their lexical names
and clause syntax. A reachable literal with an unchecked function type
reports a coverage gap.
`partial` can supply a callback to modeled calls such as `mapv` and `reduce`.
Its saved arguments evaluate at construction and are checked against the
target when it runs. A call to `partial` with just the target keeps that value.
`comp` supplies a callback to modeled calls and can be called directly.
It evaluates its functions in written order. At invocation, the rightmost
function receives all the arguments and each remaining function receives
the previous result, including nil or false.
`juxt` also evaluates its functions in written order. It invokes each one
with the original arguments in that same order and returns their results
in a vector. With a bounded number of functions, each position keeps its
own result type.
`some-fn` and `every-pred` also work as immediate callees and callbacks.
Both evaluate their predicates at construction and stop invoking them when
the result is determined. `every-pred` returns a Boolean. `some-fn` returns
the first truthy value. If there are one to three arguments and one to three
predicates, a search without a match returns the last falsey value. Searches
with no arguments return nil, as do larger searches without a match.
The checker follows Clojure's call order for fixed and variadic arguments
and reports a coverage gap when it reaches the analysis step limit.

Vector `:pre` conditions are checked after parameter binding and on each
`recur` iteration. Vector `:post` conditions run after a normal return, with
`%` bound to the body's value. Successful assertions can refine later
conditions. The body is checked with the original bindings because
`*assert*` can elide preconditions and postconditions at compile time.
A failed assertion can throw `AssertionError`. Even an empty `:post`
vector removes the function body's tail position. The first body map takes
precedence over parameter metadata when a body form follows it.

Literal `case` branches compare integer values across fixed and arbitrary
precision classes within the JVM signed `long` range. A selected branch keeps
the subject's numeric class and can refine a known field or local. `nth`
accepts exact integer indices in the signed `int` range across those classes.
`identical?` tests JVM object identity. Parenox can prove the result for nil,
written interned literals, and some pairs of distinct scalar values.
A comparison with nil narrows either operand, and a successful comparison
with a keyword literal narrows the matching value to that keyword.
A direct two-argument call keeps Clojure's compiler inline after a root write.
Calls through the changed Var report a coverage gap.
`count` returns a JVM fixed-precision integer in the signed `int` range.
It keeps exact sizes for tuple shapes and map entries, and counts UTF-16
code units in literal strings. Counting an open sequence can realize
values and throw.
Two-argument `filter` and `remove` check the predicate against the source
element type. `filter` keeps elements whose predicate result is truthy.
`remove` keeps elements whose predicate result is nil or false. Stock
predicates such as `map?` can narrow those elements. The checker accounts
for deferred calls when a consumer such as `count` realizes the sequence.
On fixed ordinary vectors, stock predicates can establish the exact
positions and count of the surviving elements.
`into []` also checks a `remove` transducer over a fixed ordinary vector,
including inside a supported composition. Later stages see the surviving
values with their updated positions.

Literal matches in `case` and guards using `=` refine values with a known
scalar class. A numeric `case` match on a known integer retains its JVM
class constraints. Open JVM values can match literals through custom
`equals` or `equiv`. When every label fits in a signed int, a match can
establish `number?` on a general subject. A custom JVM Number can match an
integer label without satisfying `integer?`. For `(= nil value)`, the
left operand makes the test exact.

Standard `condp =` checks literal nil, boolean, character, string, keyword,
and quoted symbol tests with a known subject of those types. Matching clauses
narrow a local or stable map selector in the result expression. Tests run in
source order and the first match wins. Dynamic predicates, numeric or computed
tests, unknown subjects, and `:>>` clauses report incomplete analysis.

Standard `apply str` can consume one `map` expression over a proven ordinary
finite vector or nil when the mapper is `str` or `partial` applied to `str`.
Captured arguments are evaluated before the collection. The consumer can keep
the exact joined text when the mapped strings are known.

Ordinary call arguments, vector literal elements and bound arguments to
standard `partial` are evaluated in source order. After a proven runtime failure,
later expressions still get compiler checks such as name resolution. Their
runtime types and diagnostics are withheld, including when a vector literal
supplies `apply` arguments.
A literal vector, `nil`, or a call to standard `list` can supply the final
arguments to `apply`. Standard `concat` also supplies exact positions when
all operands are literal vectors without metadata or `nil`. The checker
uses the written positions to infer callback types for a checked function.
Modeled ordinary built-ins, checked function values, and inferred private
helpers report wrong arity once the call can run and its operands can return.
A reached arity failure participates in `catch clojure.lang.ArityException`.
Direct calls to standard JVM inliners such as `inc` and `count` can also fail
arity checks at compile time.
With a fixed or generic callback contract, a function literal evaluates its
metadata at the argument position. Inline callees, prepared callbacks and
`let` initializers follow the same evaluation order. Contextual inference
runs after the eager operands can return. Compiler checks still cover the
closure on unreachable paths. They resolve names and check syntax inside
ordinary `fn`, `fn*`, and `#()` literals there.
When a direct argument to a checked contract is an `if`, either branch can
provide an inline or local callback with parameters typed by the contract. Each
closure retains the branch's narrowed types for captured locals. Other branch
expressions are checked at argument evaluation, and their resulting values
must satisfy the same contract.
An omitted alternative supplies `nil`. The same inference applies to standard
`if-not`, `when`, `when-not`, `if-let`, `when-let`, `if-some`, `when-some`,
and `when-first`. A callback in the final position retains the locals bound
by the conditional. Earlier forms evaluate in branch scope before the closure
is created. A `do` sequence in the argument or at the end of the branch can
also produce a contextual callback in its final form.
A `let` or `let*` expression used as the argument can produce the callback
after evaluating its bindings. Its final form can also return a local
callback created by one of those bindings.
Nested branches and sequences can return a written closure or a callback
from an enclosing `let`. Each reachable closure receives the argument
contract in its own scope.
Direct calls and supported collection operations can use a closure produced
by a `do` or `let` expression. They evaluate that expression before the
remaining operands and invoke the closure with its lexical bindings.
A predicate-controlled choice between two callback expressions applies to
the whole vector transformation, including the evaluation of its collections.
Earlier forms in the selected branch evaluate before the callback and an
omitted alternative supplies `nil`.
`apply` also resolves a predicate-controlled target before checking its
fixed arguments and spread. A direct call whose operator is a conditional
checks written arguments against the selected function in each branch.
A literal `nil` in the operator position is a compiler error. A computed
target known to be `nil` raises `NullPointerException` when invoked, after
its arguments have evaluated.
A direct call casts the evaluated operator to `IFn` before evaluating its
arguments. Parenox reports that cast failure for known JVM integer classes
and regular expressions. Higher-order calls evaluate their eager operands
before reaching a corresponding cast inside the operation.
The same rule applies to a declared callback field in a literal map. With a
generic contract, each reachable alternative can use inferred input types and
contribute evidence for the result parameter.
Sequential bodies apply the same rule to later forms and to function
postconditions. A proven failure in `finally` also prevents a normal result
from the enclosing `try`.
Conditional expressions combine the types and collection facts of branches
that can return a value. A proven runtime failure in the condition or dispatch
expression leaves the results unavailable and still allows compiler checks.
Vector metadata is checked after the elements and before the contextual
callback invocation when the vector supplies `apply` arguments.
The checker supports up to eight literal keyword keys in both vector and
callback metadata. Wrappers merge before their values are evaluated, with the
outer value taking precedence for a shared key. Hover shows flow-narrowed
local types at evaluated metadata values.

Verified `:t/guard '[:then value string?]` narrows the argument after a true
result. Use `:both` only if the checker can also verify the false branch.
An unproved guard reports `PNX9008` and doesn't narrow callers. See
[checked predicates](../examples/checked_guards.clj).

On known String receivers, checked JVM calls include `length`, `charAt`,
`startsWith(String)`, `endsWith(String)`, and `indexOf(String)`.
Offsets count UTF-16 code units. A String hint identifies the class but
does not rule out nil.

In checked bodies, or with `check --check-unannotated`, Parenox can also
read public instance signatures and qualified static signatures from the
local JDK or `--classpath`. It does not load classes or run the JVM.
For example,
`(.plusDays ^LocalDate date "30")` reports a mismatch on `"30"`.
A misspelled member can suggest a nearby name. With only a hint, a missing
method leaves a coverage warning because the JVM can fall back to reflection.
A hint also does not erase the possible nil from `java.util.Map.get`.
Resolved `java.util.regex.Matcher/quoteReplacement(String)` and
`java.net.URI.toString()` return non-nil strings on success. A nil
argument or receiver can still throw, respectively.

The checker also reads public Java fields, such as `Integer/MAX_VALUE`
and `(.-x (Point. 1 2))` after importing `java.awt.Point`. A bare member
with no arguments in the dot form still prefers a public zero-argument
method; `.-field` requests only a field. Reference fields are treated
as possibly nil. Reflective reads that cannot be resolved still leave
a coverage warning. Field writes are not checked by this feature.
[Clojure member access](https://clojure.org/reference/java_interop)

For overloads, an exact compiler argument class wins over a compatible
one, and a more specific signature wins when the choice is provable.
For example, `1` selects `long`, but `(int 1)` selects `int` when both
are available. A known ambiguous call reports an error on the method
name; calls that may depend on reflection report a coverage gap.

Varargs take one explicit array, not a series of trailing arguments.
For example, use `(String/format "%s" (object-array ["value"]))`.
Use an empty array for zero varargs. Some reference-array component
types, argument classes and return types still leave coverage gaps.

For `clojure.core/format`, a literal JVM template can include `%f` with
width and precision, as in `(format "%.0fms" (float elapsed))`. The
argument must be a JVM `Float`, `Double`, `BigDecimal`, or `nil`. A value
whose JVM class cannot be proved leaves a coverage warning. Dynamic
templates, argument indices, and unsupported flags still leave gaps.

With a compiler-proven array, `alength` supplies Java `int` and a
single-index `aget` supplies the exact primitive component type for
overload resolution. For example, `(Math/abs (aget (int-array [-5]) 0))`
selects `Math.abs(int)`. Reference array reads use the JVM helper's
declared `Object` return for overload selection. Analysis can still
track the precise, potentially nil runtime component separately.

The checker recognizes JVM member and constructor syntax. In
`(. receiver (method args...) trailing...)`, Clojure/JVM takes arguments
from the nested method list. Project reference checks in untyped bodies
follow the receiver and evaluated operands of `.` and `new`.
Known explicit throws can narrow the set of reachable handlers. Ordinary
calls may throw.
JVM class metadata can prove that a value is a `Throwable` for `throw` or
an `ex-info` cause. A stock `(instance? Throwable value)` guard can supply
the same proof in its true branch. For a thrown object with a known standard
exception class, compatible `catch` clauses receive the object type. Open
throws keep the possible handlers reachable.
With a complete class hierarchy in the local bytecode, `catch` and the
`thrown?` assertions can use application exception classes. A `catch` binding
retains the class for checking JVM member calls. An unavailable hierarchy
retains a coverage gap.
`ex-message` returns a nullable string. Ordinary non-exception values such
as nil, scalar values, and literal collections produce nil. A known
`ex-info` message retains its nullness through local bindings and reachable
`catch` clauses, including when read through the JVM `getMessage` method.
`ex-cause` and JVM `getCause` retain the cause type of a known `ex-info`
value through those same scopes. For an arbitrary Throwable, `ex-cause`
returns a nullable Throwable. Proven non-exception values produce nil.
Explicit imports and the pinned Clojure/JVM default imports resolve as class
values, which report a type analysis coverage gap.
[JVM default import table](https://github.com/clojure/clojure/blob/cbf52795e0b8767c93980e73c437212cf8a29a36/src/jvm/clojure/lang/RT.java#L40-L147)

Array class spellings such as `String/1` and `int/2` resolve as class values
when the component is known. A loaded namespace or alias takes precedence.
Public constructors use the same overload rules as methods. Use
`(new File "notes.txt")`, `(File. "notes.txt")`, or
`(File/new "notes.txt")` after importing `java.io.File`. Constructors
are looked up on the named class, not its parents.

The checker keeps a constructed object's class and the declared reference
type of a checked method result. For example, after importing
`java.io.File`, `(.getName (File. "a.txt"))` does not need a hint, nor
does `(let [f (File. "a.txt")] (.getName f))`. A constructor's normal
result is non-nil; a reference returned by a method may be nil or an
instance of a subclass. Use a nil check before dereferencing such a
result, for example `(when-some [p (.toPath (File. "a.txt"))] (.isAbsolute p))`.
Explicit JetBrains `@NotNull` and JSpecify `@NonNull` on the outer return
type remove nil from a checked static method, a final method or class,
or a virtual method on a known exact receiver. Conflicting annotations
retain the JVM reference's possible nil result. Parameter, array element,
and generic argument annotations describe their own type positions.
Explicit non-null annotations on method parameters require non-nil
arguments at the annotated positions. The selected JVM descriptor governs
overload resolution and the method's normal result type. Ambiguous parameter
positions report incomplete nullness analysis when the call may pass nil.
Resolved JVM fields use explicit non-null annotations on their outer types.
When a field name matches several visible declarations, each declaration
must exclude null before the checker removes nil from the result.
For a directly resolved Java expression, the checker also keeps the
exact JVM field or return descriptor for overload resolution. In
`(String/valueOf Integer/MAX_VALUE)` it selects the `int` overload;
`(Arrays/copyOf (.toCharArray "abc") (int 2))` selects the `char[]` overload
and keeps that array class when passed directly to another Java call.
Simple `let` and `let*` bindings and their local aliases also keep that
descriptor, so `(let [n Integer/MAX_VALUE x n] (Math/abs x))` selects
the `int` overload without a hint. For arrays,
`(let [chars (.toCharArray "abc") copy chars] (String. copy))` selects
the `char[]` constructor. An explicit type hint can change class selection
where Clojure allows it.

The descriptor describes the declared type, not the runtime subclass
or whether a reference is nil. A reflective call or an arbitrary Clojure
function does not establish this evidence. Destructuring does not
establish a new primitive or array descriptor.
Generic type parameters and array element nullability are not inferred
from JVM descriptors.

`do` and simple `let` results can carry the descriptor of their last
expression into a Java overload. An `if` can carry it when both written
branches agree, or when one is nil and the other proves a reference or
array class. Different primitive widths do not become proof of one
primitive class. An unproved branch can prevent exact selection even if
it is known to be dead at runtime.

Simple `loop`/`loop*` locals account for the compiler's widening of
`int` to `long` and `float` to `double`. For example,
`(loop [x Integer/MIN_VALUE] (Math/abs x))` selects `Math.abs(long)`,
which returns `2147483648`. A compatible `recur` can preserve the
descriptor, including through simple aliases and `inc`/`dec` on proven
`long` or `double` locals. A compatible reference or array can retain its
declared class even if a later `recur` supplies nil; that does not make
the value non-nil. The checker uses only simple bindings and recognized
tail forms. It considers incompatible `recur` arguments even in a dead
branch and does not choose an overload from the initializer alone.

On a qualified call, attach `^[...]` (short for `^{:param-tags [...]}`)
to select an exact signature before checking the call's arguments:
`(^[String] File/new "notes.txt")`,
`(^[int] StringBuilder/.append builder 1)`. The receiver is not a
parameter tag. Use `_` to leave a parameter unspecified, but the
vector must still match exactly one overload. An array tag such as
`int/1` selects an array parameter, including a vararg parameter.
Tags on unqualified calls are ignored, as on Clojure/JVM.
A qualified method or constructor with explicit tags can also be used as
a function value, for example `(mapv ^[] String/.length ["a" "bc"])` or
`(let [make ^[String] String/new] (make "hello"))`. The receiver is the
first argument of an instance method value. Varargs still need one
explicit array. Untagged member values and receiver or parameter types
without a flow model leave a coverage warning. A loaded namespace or
alias with the class name takes precedence.

`clojure.string/upper-case`, `lower-case`, and `capitalize` use the
value's JVM `toString` method. The checker accepts proven non-nil
arguments and reports nil as an invalid input. `false` is a non-nil
value. `clojure.string/blank?` accepts String, nil, and false in the
modeled subset. A false result implies the argument is truthy. `trim`
requires a String in the modeled subset.
With a literal search string, `starts-with?`, `ends-with?`, and `includes?`
can narrow a receiver's set of possible string literals in both branches.
The same refinement follows the predicate's Boolean result through local
bindings. It applies to the receiver the search actually read.
A saved `and` result can carry operand refinements when it is truthy.
A saved `or` result can carry them when it is falsey.
The checker accepts other JVM `CharSequence` values where the stock functions
accept them and tracks the UTF-16 indices from `index-of` and `last-index-of`.
After a successful direct search in an `if` test, `let` initializer, or
conditional binding, the checker can treat its lexically tracked receiver
as non-nil.
The core `parse-long`, `parse-boolean`, and `parse-double` functions require
strings. Their return types include nil when parsing can fail. The checker
infers exact integer and Boolean results from string literals and checks
whether a literal matches the JVM's decimal or hexadecimal floating-point syntax.
`parse-uuid` returns a `UUID` or nil, and `uuid?` can refine that result.
ASCII literals follow the JVM's UUID syntax, including short groups.
Non-ASCII literals of plausible length retain both possible outcomes.

`keyword` preserves exact keys for ordinary literal names, including small
unions of namespace and name strings. This lets map lookups keep the type of
the selected field. A single unsupported input type produces nil at runtime.
The two-argument form expects a string or nil namespace and a non-nil string
name. Constructor spellings that need separate JVM namespace and name values
retain the general keyword type.
`symbol` preserves ordinary literal names through string and keyword conversions.
Its two-argument form keeps the namespace separate, so `(symbol nil "a/b")`
has no namespace. Symbols constructed with a JVM null name report incomplete
analysis of their behavior.

A literal Boolean assignment to the core `*warn-on-reflection*` var in
the opening block after a statically resolved `ns` is supported. The
checker leaves `*assert*`, `*unchecked-math*`, and computed or unresolved
assignments as coverage gaps.

Source checking analyzes standard `clojure.test/deftest` bodies containing
`is` assertions, nested `testing` groups with literal string descriptions,
and lexical `let`, `letfn` or `doseq` bindings around those forms. It follows
`do`, `if`, `when`, `when-not`, `if-let`, `when-let`, `if-some`, and `when-some`
around assertions and checks ordinary setup calls with resolved contracts. `doseq`
supports destructured elements and binding modifiers. A failing initializer
can stop the test before later assertions. Standard `are`
substitutes each row into the assertion template and reports operand errors at the
original row values. Templates can contain scalar forms, lists, vectors,
and quotes with simple symbol parameters. Map templates with distinct literal
keyword keys after substitution are checked when both maps preserve entry order.
Set templates are checked when substitution produces distinct literal keywords.
Colliding keys, auto-resolved keywords in keys or set elements, unordered map
templates, and tables beyond the expansion limits retain a coverage gap.
Modeled assertions include scalar literals, bound locals, map and set
expressions, selected core predicates, and supported core macros and special
forms such as `if`, `try`, and the threading forms. Standard assertions can
continue after a caught exception. An operand that provably diverges stops
runtime analysis of later assertions while their compiler checks still run.
The checker also handles `instance?` and `thrown?` or `thrown-with-msg?`
with a recognized JVM exception class. Operands use the same contracts and
source diagnostics as checked function bodies. A message assertion checks the regex on paths where the
exception can be caught. A nil exception message reports a type mismatch.
When its nullness is unknown, the checker reports incomplete message coverage.
A single expression proved to fail with the expected exception can omit
the corresponding type or bounds diagnostic. The runtime test command reports
assertion outcomes. Computed assertion labels, custom assertion dispatch, and
explicit root writes that change the standard test expansion retain coverage gaps.

Unknown macros, runtime-created declarations, and unsupported reader or
numeric semantics remain explicit coverage gaps. In checked code, an
unavailable external operator reports `PNX9003` at its name. A declaration
is needed to establish the scope and evaluation of its operands. An
unavailable `:refer :all` also leaves unqualified operators unresolved.
The same applies when unmodeled source declarations can introduce public Vars.
An unchecked initializer or evaluated declaration metadata can introduce
Vars while the namespace loads. Unresolved qualified references to that
namespace leave a coverage gap.
Explicitly qualified core calls still resolve to their known contracts. An
untyped source call reports `PNX9002` and a comparison without enough
type information can report `PNX9004`. An unknown field does not hide a
definite mismatch elsewhere in the value.

For `#'name` and `(var alias/name)`, a complete source inventory can prove
that the target Var is absent and report `PNX2304` at its name. A bare Var
operand looks up namespace mappings even inside a lexical binding.
This reference check also runs in untyped function bodies and visits
branches that the JVM compiles even when they cannot run.
The JVM checks the first operand of `var` and ignores any trailing forms
after reading them.
Private Vars in source can be referenced this way. Var object types remain
outside the checked subset.

## Lossless syntax

`parenox syntax FILE` prints the Rowan concrete syntax tree and reports
reader errors. Comments, whitespace, original literal spellings, discards,
inactive reader branches, and malformed input remain in the tree. The
shared reader exposes semantic forms with original spans; checking does
not build the syntax tree. `reader::parse`, `parse_with`, and `parse_edn`
are available to Rust callers. None of these run tagged readers or macros.
In Clojure source, physical CRLF and CR inside strings and character
literals read as LF, matching JVM file loading. Escaped values and EDN data
keep their original line endings. The CST retains the physical spelling.
A syntax quote that returns a written symbol or keyword through immediate
unquote participates in duplicate-key and duplicate-member checks. A
namespaced map compares the qualified name and retains the written syntax.
A tagged metadata descriptor preserves the tag and payload. Analysis reports
the unchecked data reader call at that span.
Selected splicing conditionals can splice the lists produced by quote and
unquote prefixes, as well as collections returned directly by unquote in a
syntax quote. Splices that need expansion of a general syntax quote or an
anonymous function report `PNX9001`.
A selected feature or splice that depends on the return
value of a tagged reader reports `PNX9001` at the tagged form. This also covers
tag names, symbolic number names and namespaced map prefixes supplied by a
data reader. Read-time evaluation (`#=`) and the reader nesting limit report
coverage gaps. EDN rejects `#=`.
EDN tag dispatch follows Clojure/JVM 1.13 and requires an initial Latin-1
letter after `#`. The remainder of the tag can contain Unicode.

## Editor integration

Start `parenox lsp` over stdin and stdout. It shares project configuration
with `check`; `lsp --alias test` includes test roots. Unsaved buffers
participate in analysis and navigation. A nested project can use its nearest
`parenox.edn` or `deps.edn`. Outside configured roots and without a nested
project, a buffer has no project context.

- `.clj` and `.cljc`: diagnostics, completion, definition, hover, find usages,
  highlights, document outline, and workspace symbols. Closed files contribute
  declarations and usages. Opaque macro expansions are not indexed.
- Start `parenox lsp --check-unannotated` to check recognized function and
  method bodies without signatures in open buffers. Parameters without
  contracts remain unknown. Unsaved changes to a provider can update
  diagnostics in its open consumers.
- Open `.cljs` buffers get lexical semantic tokens from their syntax
  tree, including keywords and reader discards, without JVM resolution.
- Clients that advertise semantic token deltas can reuse the last result
  ID for an open buffer. A current ID returns an empty edit list when the
  tokens are unchanged. An unknown ID requests a fresh full token list.
- **Lint diagnostics** are opt-in. Start `parenox lsp --lint` for the
  built-in defaults, or use `--lint-config FILE` for the same rules as
  `parenox lint --config FILE`. They appear beside checker diagnostics
  in open `.clj` and `.cljc` buffers; open `.cljs` buffers get lint only.
  The server does not read lint configuration from the workspace automatically.
- **Diagnostic locations** link to the `:t/sig` annotation, `s/fdef`
  registration or EDN key that supplied a contract or callback type when the
  client supports related information. Source links follow unsaved edits.
  Extern links use the analysed EDN file on disk and are hidden while an open
  editor for that extern contains unsaved changes.
- Clients that advertise document diagnostics can pull findings for open
  buffers with `textDocument/diagnostic`. Passing a current result ID
  returns an unchanged report. Push clients receive diagnostic notifications.
- **Hover** shows the var's docstring and argument lists from project source
  or a local dependency JAR. For `defmulti`, a literal `fn` dispatcher
  supplies argument lists unless the author specifies `:arglists`. Checked
  signatures and their origin appear when available. Source vars with checked
  literal initializers show their value type at declarations and evaluated
  reads. Function parameters and
  local bindings show the type inferred
  when they receive a value. Reads show the type proved at that occurrence,
  including narrowing in a branch. Markdown is used when the client prefers it.
  A keyword used for a lookup shows the result type at that occurrence,
  including keyword calls, `get`, `req!`, and each segment of an inlined
  two-argument `get-in` with a literal path. With a default argument, the
  final path keyword shows the result of the whole lookup.
  A keyword passed as a callback shows the combined type of its reached
  lookup results. An empty collection or an earlier stop can leave it
  uninvoked.
  Contextual types inside local functions require evidence about how they
  are called. A use outside checked calls can withhold these types in
  that function, its captured local functions, and its peers in a
  `letfn` group.
  A reader error later in the buffer can leave local types available in
  preceding complete functions. These prefix types are scoped to queries
  in that buffer. A named spec defined in the same file needs a complete
  source snapshot for registration.
- **Inlay hints** show compact inferred types beside local bindings in checked
  function clauses. They follow the editor's requested range and the current
  buffer. A type hint requires a reachable binding and enough type evidence.
  Functions without signatures can show proven local types with unknown input
  types. Their extern references require a loaded provider, and any available
  source arities must support the extern contract. The query leaves out
  unannotated clauses that exceed its analysis budget.
  A reached simple binding with a direct literal initializer can retain its
  hint through gaps in other parts of an unannotated clause. Other hints use
  clauses whose body check found no error or coverage gap.
  Proven local types can help explain a mismatch with the declared return type.
  Complete functions before a reader error can still show hints in their
  checked prefix. The server requests a refresh from clients that support it
  after a saved extern changes. Editor changes and disk reloads also trigger
  a refresh when they affect a public function signature, a verified guard,
  or the availability of an alias for an open buffer in the project.
- **ClojureDocs** downloads the public compact EDN export over HTTPS in
  the background when the cache is missing, invalid, or at least 24 hours old. The
  server uses the last valid snapshot while a refresh runs or fails. The
  cache is `parenox/clojuredocs.edn` under `$XDG_CACHE_HOME` when set to an
  absolute path, `~/Library/Caches` on macOS, `~/.cache` on other Unix systems,
  or `%LOCALAPPDATA%` on Windows. Use `parenox lsp --clojuredocs-offline`
  to use the cache without downloading, or `parenox lsp --clojuredocs FILE`
  to pin a local compact EDN export. Hover adds examples, related symbols
  and notes for a resolved var. The request
  `clojure/clojuredocs/raw` takes an object such as
  `{"symName":"map","symNs":"clojure.core"}` and returns the entry or
  `null` when no entry is available. [Export downloads](https://github.com/clojure-emacs/clojuredocs-export-edn#exported-data)
- **Project completion** suggests namespace names in `:require` and public
  vars in `:refer` or after an alias such as `provider/`. The index includes
  closed files and unsaved edits. Try hovering `provider/count-offset` and
  completing the `demo.arities.provider` libspec in
  [the arity example](../examples/arities/app.clj).
- **Local completion** suggests visible parameters and bindings in supported
  expression positions, including function operators. It follows the order of
  `let` bindings and the scope of conditional bindings. A local that shadows a
  core var appears once as a plain name. Missing closing delimiters at EOF can
  be supplied for the query. Completion replaces the whole written symbol.
  At an empty expression position it inserts the selected name at the cursor.
  In `:or` values of a direct map destructuring in `let` or a function
  parameter, completion uses the scope before the pattern introduces names.
  A parameter default can also use ordinary parameters written later.
  A candidate can show its inferred type at the cursor, including narrowing
  inside a branch. Details combine types when the checker visits the same
  occurrence more than once. Names remain available when a type cannot be
  determined. With only closing delimiters missing at EOF, local and lookup
  hover can also use the recovered form. Reader diagnostics still describe
  the current buffer.
- **Local spelling quick fix** replaces an unresolved symbol reported as
  `PNX2304` when exactly one visible local name is one edit away. It uses the
  range of the current diagnostic.
- **Qualify a dotted var** replaces the token at a class-resolution warning
  in a checked call or callback. The edit uses a verified spelling for the
  source function. Known JVM class names keep their own meaning.
- **Keyword value completion** suggests literal values from the declared
  argument type of a checked call. Type `:` or a prefix such as
  `:fr` to complete the keyword in place. Threaded calls use the parameter
  supplied by the written argument. Inside plain map arguments, completion
  shows known required and optional keys and finite keyword values for the
  field being edited. Keys already present elsewhere in the map are omitted.
  The query can close open delimiters at EOF or supply a temporary value for
  the last key in a plain map. Reader diagnostics describe the current buffer.
- **Dependency completion** suggests public Clojure vars when typing an
  alias such as `str/` from `[clojure.string :as str]`. It reads source in
  cached JARs for direct `deps.edn` dependencies and selected aliases.
  The editor uses the same direct `:classpath-overrides` and dependency
  order as `check`. If an override cannot be resolved, the server logs the
  problem and keeps project source navigation without using inferred JARs.
  If the project did not declare Clojure, the editor can also use the
  cached core JAR for the installed Clojure CLI.
  Aliases from a literal top-level `(require '[clojure.string :as str])`
  are available after the call, including inside an unfinished form.
  For a resolved dependency graph, run `clojure -Spath > classpath.txt`
  in the project and start `parenox lsp --classpath classpath.txt`.
  [Clojure CLI reference](https://clojure.org/reference/clojure_cli)
- **Java completion** suggests public top-level classes in an `:import`
  clause. Use a package-qualified prefix such as `java.util.UU` or a short
  prefix in a group such as `[java.util UU]`. Incomplete import groups
  work in unsaved buffers. `UUID/` suggests public static members and
  `UUID/.` suggests public instance methods, including inherited methods.
  Methods show overload signatures. Parenox reads class files in dependency
  JARs, classpath directories and the local JDK's JMOD archives or `rt.jar`.
  Set `JAVA_HOME` when the JDK is outside the editor's PATH.
  See [the Java completion example](../examples/java_import_completion.clj)
  and [Clojure's Java interop reference](https://clojure.org/reference/java_interop#_member_access).
- **Signature Help** shows parameters, docstrings, overloads and the active
  argument for calls to source functions. For a resolved `defmulti` with a
  literal `fn` dispatcher, it uses the dispatcher's parameter lists.
  Checked calls can specialize generic parameters from the actual arguments,
  including in threading
  forms. The tooltip includes the result type and the contract's origin.
  Complete functions before a reader error can still show specialized calls.
  Calls with conflicting specializations show the declaration. Source
  arglists and qualified checked declarations are also available when
  missing closing delimiters can be recovered at the end of the file.
- **Go to Declaration** opens the local alias or refer clause for a source
  usage. **Go to Definition** opens the provider. Invoke it on a namespace
  name or an `:as` or `:as-alias` binding in `:require` to jump to the
  namespace declaration. Prefix groups such as `(my.app [routes :as r])`
  resolve the child `routes` to `my.app.routes`. If two sources declare
  that namespace, the location is ambiguous. **Go to Implementation**
  opens source `defmethod` registrations for a resolved `defmulti`,
  and method definitions for a resolved protocol method in `defrecord`,
  `deftype`, `extend-type`, `extend-protocol` and `reify` in recognized
  expression bodies.
- **Document links** open a local source file from a simple namespace name
  in the first `ns` form's `:require` in `.clj` and `.cljc`.
  In `.cljc`, this includes simple libspecs in a selected JVM reader
  branch. Inactive branches, unknown or ambiguous namespaces, JAR
  sources, and prefix groups are not linked. The reader conditional may
  wrap an individual libspec or a whole `:require` clause.
- **Go to Definition** also follows a quoted library name, alias or
  `:refer` name in a completed top-level `(require ...)` form. Later
  uses follow bindings introduced by calls above them. A lexical binding
  takes precedence for an unqualified name.
- **Rename** returns versioned workspace edits when the client supports
  them. It covers ordinary source vars and lexical bindings. Linked editing
  covers proven lexical bindings within one file. Definition, references and
  rename follow reads in `:or` values of a direct map destructuring in `let`
  or a function parameter. Dots are permitted when renaming the self-binding
  of a named `fn` or `fn*`. Ordinary JVM locals require a name without dots.
  For a dotted JVM var name, qualify its ordinary reads and calls first.
  `var` and `#'` can still refer to it by its unqualified name.
- **Call Hierarchy** groups source calls by resolved caller or callee.
  **Code Lens** resolves reference counts on source var declarations.
- Semantic tokens work for the whole file or a specified range. Folding
  follows multi-line declarations, and selection expansion follows the
  syntax tree. Clients that opt into `experimental.testTree` get source
  `clojure.test` trees for open buffers.
- **Go to Definition** on a named spec in `:t/sig`, `s/fdef`, `s/def`, or a
  supported direct `s/valid?` call opens its source `s/def`. It follows
  qualified keys and aliases. Ordinary keyword values and ambiguous declarations
  have no spec target. Completed forms before reader errors remain usable.
- **Go to Definition** also opens public vars and namespace declarations
  in local JAR sources from the selected classpath. It follows `:as`,
  `:refer` and qualified names. Source definitions and lexical bindings
  take precedence. Archive locations use `jar:` URIs and can be opened
  through `clojure/dependencyContents`.
- **Go to Definition** on an imported class, an evaluated class name,
  the class qualifier in `UUID/randomUUID` or `UUID/.toString`, or a
  constructor class in `(UUID. ...)` or `(new UUID ...)` opens the
  Java file at its start. Local bindings take precedence for evaluated
  names such as the first argument to `instance?`.
  The winning class must be public, top-level and backed by a local JDK
  module with source in `lib/src.zip`. The editor opens its `jar:` URI through
  `clojure/dependencyContents`. The location identifies the class source.
- **Generate s/fdef** works on supported top-level, single-arity `.clj`
  functions. Unknown types produce a commented draft for review; existing
  contracts are not replaced.
- **Change nested if to cond** follows the `else` chain and leaves a
  nested `if` in a result branch intact. Use the code action or invoke
  `if->cond-refactor` with arguments `[uri, line, character]` near the
  opening `if`. The edit retains comments and reader discards and
  qualifies `clojure.core/cond` when the local spelling is shadowed.
- **Change cond to nested if** rewrites core `cond` and
  `clojure.core/cond` with complete test and result pairs. An empty
  `cond` becomes `nil`. Use the code action or `cond->if-refactor`
  with arguments `[uri, line, character]` near the opening `cond`.
- **Remove one element from get/get-in** exposes the first keyword or
  quoted symbol in a two-argument `get-in` with a literal vector path,
  or turns a direct core `get` of the key into a call to that key.
  Invoke `get-in-less` with `[uri, line, character]` at the opening
  parenthesis. The edit preserves comments, reader discards and any
  default on direct `get` calls.
- **Unwind whole get/get-in** exposes all callable literal keys in a
  two-argument `get-in` with a vector path. Invoke `get-in-none` with
  `[uri, line, character]` at the opening parenthesis. `get-in-all`
  can fold the resulting quoted key calls back into the path.
- **Cycle privacy** toggles top-level `defn`, `defn-`, `def` and `defonce`.
  It preserves unrelated metadata and uses the current editor snapshot.
  Invoke the code action or send `workspace/executeCommand` with
  `"command":"cycle-privacy"` and arguments `[uri, line, character]`.
  Clients advertising `workspace.applyEdit` receive an edit request.
  Edits carry the open document version for clients with `documentChanges`.
- **Change auto-resolved keyword to namespaced** switches the selected
  `::key` to `:current.namespace/key`. The reverse action changes the
  spelling back. Invoke either action or send `cycle-keyword-auto-resolve`
  with `[uri, line, character]`. Parenox uses the explicit source namespace
  and skips tokens in reader discards, ambiguous namespace contexts and
  dependency source.
- **Thread first** rewrites a call to `->` by moving its first argument
  into the initial position of the pipeline. Send `workspace/executeCommand`
  with `"command":"thread-first"` and arguments `[uri, line, character]`
  pointing to the opening parenthesis. The command uses the current buffer
  and preserves comments in supported calls. Quoted forms, reader discards,
  and calls inside existing threading forms are skipped.
- **Thread first all** follows the first argument through nested calls and
  emits the innermost step first. The code action runs `thread-first-all`
  with `[uri, line, character]` against the current buffer. Comments and
  reader discards in retained arguments stay in the replacement.
- **Thread last all** follows the last argument and builds a `->>` chain.
  The `thread-last` command moves one argument into a `->>` form.
  **Unwind thread once** and **Unwind whole thread** expand ordinary
  `->` and `->>` chains into calls, preserving comments and reader
  discards. Their editor commands are `thread-last-all`, `unwind-thread`
  and `unwind-all`. A client that rejects `workspace/applyEdit` receives
  an error with its failure reason.
- **Change coll to list, vector, map or set** keeps the text inside the
  selected collection and changes its delimiters. At an opening delimiter,
  `cycle-coll` tries the next type in the order list, map, vector, set.
  The `change-coll` command takes `[uri, line, character, type]`.
  When converting to a set, Parenox separates `#{` from a preceding
  token that would otherwise consume `#`. It skips replacements with
  reader errors on supported branches. The branch table of a reader
  conditional stays a list, and a collection directly spliced by `#?@`
  can only be changed to a list or vector. For nested splices, Parenox
  checks the surrounding conditional before offering map or set. Threading
  skips the branch table but still works on calls inside its branches.
- **Move all expressions to get/get-in** combines nested keyword lookups,
  resolved core `get` calls and `get-in` calls with vector paths. Invoke
  the action or `get-in-all` with `[uri, line, character]` at the opening
  parenthesis. The edit preserves comments, reader discards and vector
  keys. A lookup with a default can remain the receiver of the combined
  path. In portable source the moved keys must be literals.
- **Reformat Code** uses project settings for the whole unsaved document
  or the physical lines touched by a selection. Range formatting uses the
  surrounding indentation and preserves unselected lines. Whole-file
  formatting rejects reader errors; range formatting can leave a damaged
  form alone. Open `.edn` buffers also report reader diagnostics.
  Incremental LSP positions are UTF-16.

Watch events from the editor can refresh closed files and configuration.
A failed project reload preserves the last valid project snapshot.

### RustRover and JetBrains IDEs

1. Install [LSP4IJ](https://plugins.jetbrains.com/plugin/23257-lsp4ij), then
   run `cargo install --locked --path .` from this checkout.
2. In **Settings → Languages & Frameworks → Language Servers (LSP4IJ)**,
   choose **Import from custom template…** and select the
   [Parenox template directory](../integrations/lsp4ij/parenox).
3. Set the command to `parenox lsp` or the full path to the built binary
   followed by `lsp`. Disable overlapping file mappings from other
   Clojure language servers to avoid duplicate diagnostics.

### Local Clojure LSP pilot

Run `just pilot-setup` for the pinned checkout at
`playground/clojure-lsp` and a local release build. It does not overwrite
local changes to an existing checkout. Run `just pilot-check json`
for the read-only project report; Maven dependencies are not resolved.

In the Parenox RustRover workspace, use this command to analyze the pilot:

```text
"$PROJECT_DIR$/target/release/parenox" lsp --deps "$PROJECT_DIR$/playground/clojure-lsp/deps.edn" --alias test
```

Keep `:format` in the workspace's `parenox.edn`. Use
`just pilot-format-smoke` and `just pilot-navigation-smoke` for read-only
checks of the editor workflows. Reports on the unmodified pilot can include
coverage gaps, not upstream bugs.

## JVM evaluation

```sh
parenox eval --project tests/fixtures/jvm-project --format json \
  --expr "(require 'demo.routing)" --expr '(demo.routing/status {:route :home})'
```

`eval` evaluates forms in order in one JVM starting in the `user` namespace.
You can supply several forms in a single `--expr` or repeat the option.
Definitions and namespace changes are visible to subsequent forms. The
project directory defaults to the current directory. Use `--alias NAME`
to select classpath and JVM options and `--clojure EXECUTABLE` to select
the Clojure CLI. The evaluator supplies its own entry point.

Stdout carries the last value as printed by Clojure. With `--format json`,
stdout carries one report. For example, the command above returns
`{"version":1,"ok":true,"value":":found"}`. The Clojure value `nil` appears
as the string `"nil"`. Program output and diagnostics go to stderr.
Exit 0 means the value was reported. Exit 2 means evaluation or launch
failed and a JSON report includes `run_error` in place of `value`.

Use `--timeout-ms 5000` to supervise an external runtime for up to five seconds.
If the deadline expires, eval returns exit 124 and JSON reports
`run_error.phase` as `execution`. Program output already written remains
on stderr. On Unix, interrupting a supervised eval with SIGINT or SIGTERM
returns 130 or 143. With redirected stdin, Parenox stops the child's
process group. With terminal stdin or on Windows, supervision stops the
direct child.

### Parenox evaluation

```sh
parenox eval --backend parenox --format json \
  --expr '(defn adder [step] (fn [total] (+ total step)))' \
  --expr '((adder 2) 40)'
```

The built-in Rust evaluator uses the same result, log and exit-code
conventions and starts in `user`. It supports `nil`, booleans, signed
64-bit integers, strings, keywords, vector and small map literals, quoted
data, `let`, `if`, `do`, `loop`/`recur`, plain `ns` and top-level
initialized `def`. `loop` takes simple symbol bindings (no destructuring).
`recur` must be in tail position and supply one value per binding. It
evaluates all arguments before rebinding and does not grow the stack.
`and` and `or` short-circuit and return the selected value unchanged.
`when` and `when-not` evaluate the body only on the matching truth value.
The last expression can contain a tail-position `recur`.
Small loops over integer locals with pure arithmetic are lowered once, so
they don't resolve local names or core calls on every iteration. Other
loops use the same general evaluator as the rest of the script.

`fn`, `fn*` and top-level `defn` compile one or several arities to
native bytecode. Each clause accepts up to 20 required simple symbol
parameters. An exact arity wins over the single optional variadic clause.
Rest is a sequence of the extra
arguments, or nil if there are none. Closures capture lexical values,
can be stored and passed to other functions, and read Vars from the
namespace where they were defined. Named `fn` supports recursion; tail
`recur` in a fixed-arity function reuses the call frame. Function bodies support `let`, conditionals,
literal collections and the core operations below. `loop` remains
available outside compiled function bodies. Variadic `recur`,
destructuring, and `#()` are not supported by this backend.

`->` and `->>` thread source forms without running them during expansion.
The native runner supports a restricted `defmacro` with one fixed arity
whose body builds a form using `list`, raw parameters and simple quoted
data. It does not run arbitrary macro bodies or support syntax quote in
these templates. The [Pliers JAR comparison](design/native-archives.md#published-package-parity)
exercises this subset.

The initial core functions are `+`, `-`, `*`, `inc`, `<` (signed integers),
`=`, `not=`, `not`, `str`, `keyword`, `count`, `first`, `get`, `get-in`, `contains?`,
`assoc`, `dissoc`, `println` and `prn`. `first` supports nil, lists and
vectors; `count` also handles maps and counts UTF-16 units in strings.
Map and vector lookups distinguish a missing entry from a stored nil or
false. `get-in` takes a list, vector or nil path. String membership by
integer index uses UTF-16 units, but reads that would return a Java
character aren't supported.
`assoc` updates a map or vector; for nil it creates a map. A vector index
equal to its length appends a value. `dissoc` removes keys from a map and
leaves nil unchanged. Updates return new values without changing the
input collections.
`=` compares lists and vectors by their items and maps without considering
key order. `not=` negates that comparison. Only nil and false make `not`
return true. The integer loop fast path also accepts binary `=` tests.
Repeated source arguments share the session.
Arithmetic reports signed 64-bit overflow. Maps accept up to eight scalar
keys, including after updates. Earlier complete forms retain their effects
if a later form cannot be read.

The engine runs in the Parenox process and checks `--timeout-ms` during
execution. Unsupported forms report the source argument and location.
Use `run` for local library loading. General macro expansion, Java interop
and the `test` command are outside this backend slice.
`just own-eval-smoke` compares it with the project's pinned JVM.

### Parenox file execution

```sh
parenox run --backend parenox --alias dev script.clj -- "two words" -n
parenox run --backend parenox --alias dev --main app.core -- "two words" -n
parenox run --backend parenox --alias app -- "two words" -n
# Or select roots explicitly without reading deps.edn:
parenox run --backend parenox --src-path src script.clj
```

The same built-in evaluator runs a `.clj` or `.cljc` file or calls a
namespace's `-main` without invoking an external runtime or falling back to
the JVM. Parenox loads a main namespace through the same source roots
as libraries and passes each argument as a string. The entry function
uses the same arity rules as any other function; its return value is ignored.
A relative path is resolved from `--project` (the current directory by
default). Parenox checks that an explicit script path exists and has
a supported extension before resolving dependencies. Shebangs are
allowed; `.cljc` selects `:clj` reader
conditionals. `*file*` is the absolute script path in a script, a
resource-relative path during namespace load, and `"NO_SOURCE_PATH"`
inside `-main`. `*command-line-args*` is a list of strings, or nil
with no arguments.

Use `-` as the script path to read one UTF-8 script from stdin:

```sh
printf '%s\n' '(prn [*file* *command-line-args*])' |
  parenox run --backend parenox - -- "two words"
```

In the native backend, stdin is read through EOF, up to 4 MiB, and uses
the same reader mode as a `.clj` file. `*file*` is nil; errors are
labeled `<stdin>`. This does not start a REPL. `--timeout-ms`
cannot interrupt a blocking read.

For `--alias app` without a script or `--main`, define the entry point
in `deps.edn`:

```edn
{:aliases {:app {:main-opts ["-m" "app.core" "from alias"]}}}
```

Arguments after the namespace come before arguments after `--` on
the command line. The last selected alias that supplies `:main-opts`
wins; other aliases can still supply paths and dependencies. Native
`:main-opts` accepts only this `-m` form and cannot be combined with an
explicit script or `--main`.

With source roots selected, `(ns app (:require [local.math :as math]))`
loads Clojure source. A plain namespace symbol or `[local.math]` loads it
without an alias; use the full namespace in qualified calls.
One string immediately after the namespace name is accepted as documentation.
The native runner does not expose namespace metadata or accept attribute maps.
`(:refer-clojure :exclude [get])` omits an unqualified core reference
without hiding `clojure.core/get`. Other `:refer-clojure` options are
unsupported. For each namespace the runner looks for `.clj` in
root order, then for `.cljc` with the `:clj` branch selected. Each namespace
loads once per run. Cycles, missing namespaces and unsupported require
clauses are errors.

The runner reads `deps.edn` automatically from `--project` when it exists.
Use `--alias NAME` to select project aliases. Parenox uses `:paths`,
path aliases, alias path additions and replacements, and local dependencies
declared with `:local/root` in `:deps`, `:extra-deps` or `:replace-deps`.
Local dependencies can be directories with their own `deps.edn` or
`.jar` files. Paths and local roots are relative to the declaring manifest.
A JAR supplies only `.clj` and `.cljc` source: Parenox does not extract files,
load `.class` entries, or resolve dependencies from its embedded POM.
Declare any additional dependencies of a `:local/root` JAR in the project
manifest.

An ordinary Maven coordinate with a fixed `:mvn/version` uses its cached
JAR and sibling POM. Native `run` downloads the pair if either is missing.
Use `--offline` to require both files to already be cached, or prepare the
cache separately with `deps fetch`:

```sh
parenox deps fetch --alias app
parenox run --backend parenox --offline --alias app -- "two words" -n
```

`deps fetch` reads `deps.edn` in the current directory or `--project DIR`.
Use the same `--alias NAME` selections as for `run`. It uses Maven Central
and Clojars by default; top-level `:mvn/repos` values of the form
`{"name" {:url "https://…/"}}` add or override repositories. Downloads
use HTTPS without redirects. A cached pair is not downloaded again.
The cache defaults to `~/.m2/repository`; `:mvn/local-repo` can override it.
Neither command starts a JVM. Use repositories you trust: Parenox does
not check remote checksums or signatures.

The native runner supports source JARs with flat POMs and no runtime
dependencies except the built-in Clojure core. Other transitive
dependencies, parent POMs, profiles, snapshots and Git coordinates
are rejected. The pinned `org.clojure/clojure` `1.13.0-alpha11`
coordinate selects the reference version without downloading or
loading a JVM library.

Without a manifest, standalone scripts still run. To override the
manifest, supply one or more `--src-path` roots without `--alias`.
Roots can be directories or local JARs, relative to `--project` when
not absolute. Use projects and roots you trust: loading source evaluates
its top-level forms.

Program output goes to stdout. Only forms that print produce output;
the last value is not printed automatically. Errors include the file,
line and column where available and go to stderr. Exit 1 means a
load or execution failure, 2 means an invalid selection or dependency
resolution failure, and 124 means a cooperative timeout.
`--timeout-ms` is checked between forms, loop iterations, and bounded
batches of up to 128 bytecode instructions. The VM also checks before
starting program output and before returning success. It does not interrupt
a blocking read or write. Downloads have separate network timeouts. The JVM remains
the default for `run`. Native execution of `:exec-fn` is unsupported.

`just own-run-smoke` compares the built-in runner against pinned JVM
Clojure, including the [local namespace fixture](../tests/fixtures/native-project).
The [source archive probe](design/native-archives.md) shows where a real
published library still stops.
`just bench-own-run /path/to/bb` compares startup and execution on
identical scripts and verifies output and exit status.

### Evaluation with clojurust

```sh
parenox eval --backend clojurust --cljrs /path/to/cljrs --src-path src \
  --project my-app --expr "(require '[my-app.routes :as routes])" \
  --expr '(routes/status {:route :home})' --format json
```

The native backend uses the same value, log and exit-code conventions.
Repeated `--expr` arguments share one process and namespace state.
Use `--src-path` to load local libraries. Empty, comment-only and
discard-only arguments leave the preceding value in place. Evaluation
can define `-main` without invoking it.

Clojurust parses each argument before evaluating its forms. If an argument
contains a reader error, earlier forms in that argument have no effect.
A standalone reader conditional with no matching branch evaluates to
`nil` on the tested revision. Native errors report the underlying message
when available.

## Run an application

```sh
parenox run --project my-app --main my-app.main -- argument
parenox run --project my-app --alias dev -- argument
parenox run --project my-app script.clj -- argument
parenox run --project my-app - -- argument < script.clj
```

The JVM backend is the default. It runs the Clojure CLI in the project
directory, inherits stdin, stdout and stderr, and forwards the program's
status. Relative script paths are resolved from that directory. Arguments
after `--` go to the program. Repeat `--alias` to pass aliases in order.
Clojure CLI applies the aliases' `:main-opts` as usual, so an alias can
supply the entry point. [Clojure CLI reference](https://clojure.org/reference/clojure_cli)

`--timeout-ms` supervises the child and returns 124 if the time expires.
On Unix, SIGINT and SIGTERM during a supervised run terminate and reap the
child and return 130 and 143 respectively. With redirected input, Parenox
signals the child's process group. Terminal runs keep the child in the
foreground process group for interactive input.

### Portable scripts with clojurust

```sh
parenox run --backend clojurust --cljrs /path/to/cljrs \
  --project tests/fixtures/portable-runtime --src-path src summary.cljc

parenox run --backend clojurust --cljrs /path/to/cljrs \
  --project my-app --src-path src --main my-app.main -- argument

parenox run --backend clojurust --cljrs /path/to/cljrs \
  --project my-app --deps-paths --alias local --main my-app.main -- argument
```

Clojurust is an external executable. Parenox uses `cljrs` from PATH by
default and has tested revision `793ad97e`. The backend accepts `.cljc`
and `.cljrs` scripts and loads namespaces from explicit `--src-path`
directories. It runs without Java or a project manifest. Use `:cljrs`
for a reader conditional branch specific to this backend.
`--deps-paths` selects existing local source directories from the
project's `deps.edn` for native `run`, `eval` and `test`. Repeat `--alias`
to select path settings in order. This includes `:extra-paths`,
`:replace-paths` and alias path references. Choose either `--deps-paths`
or explicit `--src-path` roots for an invocation.

Scripts run their top-level forms. If they define `-main` in the final
namespace, clojurust calls it with the arguments after `--` and awaits an
asynchronous entry point. With `--main`, Parenox searches the selected
source roots in order, looking for `.cljrs` before `.cljc` in each root.
The selected file must declare the requested namespace and an active,
direct `-main`. Use a script path for entry points generated by a macro.
The JVM backend applies Clojure CLI dependency and launch settings and
supports Java interop.
See the tested behavior and differences in the
[portable runtime trial](design/type-checker-research.md#portable-runtime-trial).

## JVM tests

```sh
parenox test --alias test my-app.routes-test
parenox test --alias test --var my-app.routes-test/decodes-unicode
parenox test --alias test --discover
```

`test` launches the project's standard Clojure CLI and runs `clojure.test`
against saved files. Repeat `--var` to select several qualified tests;
discovery finds `*_test.clj` and `*_test.cljc` in the selected source roots.
Both namespace and var runs use test fixtures; only whole-namespace runs
use namespace hooks.
Use `--project DIR` or `--clojure EXECUTABLE` to override the defaults.
Reports include local failure locations when the runtime supplies them.
With `--format json`, stdout carries one report and runtime logs go to
stderr. Exit 0 means success, 1 means test failures or errors, and 2 means
the requested run did not complete. Run `just jvm-test-smoke` for examples.

Pass `--timeout-ms 5000` to stop a test run after five seconds on either
backend. A timeout exits 124 and preserves logs already written. JSON
reports an incomplete run with phase `execution` and zero summary counts.
With redirected stdin on Unix, supervision stops the runtime's process
group. Text and JSON keep their usual stream conventions.

### Native tests with clojurust

```sh
parenox test --project my-app --backend clojurust --cljrs /path/to/cljrs \
  --src-path src --src-path test my-app.routes-test
```

Pass one or more test namespaces and repeat `--src-path` for their local
source roots. `--discover` finds `*_test.cljc` and `*_test.cljrs` in those
explicit roots using the native reader branches. In text mode Parenox
forwards stdout, stderr and the clojurust exit status. On the pinned
backend, a missing test namespace exits 1 in this mode.

Use `--format json` for versioned counts and findings. Test logs go to
stderr. Tests that fail or raise errors exit 1. A failed namespace load
or a selection with zero tests exits 2 and includes `run_error`. Native
findings can include the test name and assertion or error text. Source
positions and exception classes are absent from native findings.
Repeat `--var NAMESPACE/NAME` to select specific tests in either format.
The runner loads all selected namespaces before checking those vars. It
runs private test vars owned by their namespace, and reports an invalid
selection for ordinary, missing or referred vars. `use-fixtures` is
available on the JVM backend.
`just native-run-smoke /path/to/cljrs` exercises both report formats.
`just native-medley-smoke /path/to/medley /path/to/cljrs` compares a
portable application and its JSON test report byte for byte on both
runtimes. It reads Medley revision `54f45abc16ecd30121d05ef52014af8c65d4635f`
from the local Git checkout and starts clojurust with a clean environment
and an empty executable search path. The full Medley test namespace runs
on the JVM. Its test macro import has reader branches for `:clj` and
`:cljs`, which leaves `deftest` unbound on the pinned clojurust build.

## Local nREPL

```sh
parenox nrepl --port 7888
parenox nrepl --port 7888 --eval '(def total 40)' --eval '(+ total 2)'
parenox nrepl --port 7888 --load-file src/my_app/routes.clj --eval '(my-app.routes/status {})'
printf '%s\n' '(+ total 2)' | parenox nrepl --port 7888 --eval '(def total 40)' --eval-stdin
```

The client only connects explicitly to an existing server on `127.0.0.1`.
With no load or eval request it lists supported operations. Otherwise it
clones a session, loads saved files in order, runs the `--eval` expressions,
and evaluates the UTF-8 source from `--eval-stdin` last. An editor or agent
can pipe a selection to `--eval-stdin` and close the input. The client stops
after a load or eval error and closes the session. JSON separates values,
`out`, `err`, exceptions, and completion in `loads` and `evals`.
Each result's optional `namespace` contains the last nonempty `ns` field
the server reported during that operation.
Exit 1 means a load or eval error. Exit 2 means a client or protocol error.
`--timeout-ms` changes the per-operation timeout (default 5000 ms).
After an `eval` or `load-file` timeout, Parenox keeps the values and output
already read. It opens a separate loopback connection to interrupt the
request when the server advertises `interrupt`, then asks the server to
close the session. Each cleanup operation has a one-second limit.
`session_closed` records whether the server confirmed closure. The server
determines whether it can stop the evaluation thread.
Opening or checking sources never starts or connects to nREPL.
`just nrepl-runtime-smoke /path/to/nrepl-1.5.2.jar /path/to/java /path/to/cljrs`
starts both pinned servers on loopback for a namespace and session smoke test.

## Performance and development

- `parenox-frontend` owns the reader, forms and CST. `parenox-analysis`
  owns source contracts, type checking and project sessions. `parenox-types`
  owns type representations, compatibility and specialization. `parenox-formatter`
  uses the frontend's CST. `parenox-classpath` reads local dependency
  archives. `parenox-lsp` owns protocol, text coordinates and editor features.
  `parenox-runtime` owns the Parenox, JVM and clojurust backends.
  The root package wires the CLI, disk projects and process supervision.
- `just verify` runs formatting checks, Clippy, and tests.
- `just agent-loop` measures the clinic edit scenario in an in-process
  `Session`; `just bench` runs a synthetic single-file workload.
  `just bench-wide-project` measures a shared namespace with 128 consumers.
  `just bench-java-project` measures instance method checking with a local
  JDK. `parenox bench FILE` measures in-process checks.
- `just runtime-smoke` uses Clojure/JVM. Run
  `clojure -M tests/fixtures/spec-int-conformer.clj` and
  `clojure -M tests/fixtures/spec-enum-conformer.clj` to verify the
  conformers against the pinned JVM reference.

See [research and pilot results](design/type-checker-research.md),
[benchmarks](../benchmarks), and the [next development prompt](next-prompt.md).
