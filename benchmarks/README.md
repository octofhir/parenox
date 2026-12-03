# Parenox benchmarks

## Rust test runner

`just test-parallel` runs the workspace tests with Cargo Nextest and runs
Rust doctests with Cargo. On macOS arm64 with warm build artifacts, both
`just test` and `just test-parallel` passed 2,358 tests and skipped 166.
Across three alternating runs per command with Nextest 0.9.105, median wall
time was 20.02 s and 15.79 s, respectively. Summed user and system CPU time
rose from 19.41 s to 45.35 s.

## Checker comparison on real projects

Build both Parenox revisions with `cargo build --locked --release --bin parenox`
in separate checkouts. The recipe uses `just pilot-fetch` for Clojure LSP
`1e93ac58bede574786c5cc75b0fd3a51bc224f7a`. Prepare a clean Malli checkout at
`91d3c1bb81288d5b2e3d260fd9847da3b74c631c` and pass its path to the recipe.

```sh
just pilot-diff /path/to/baseline/target/release/parenox \
  target/release/parenox /path/to/malli 30 > pilot-diff.json
```

Both executables run `check --deps deps.edn --alias test --allow-incomplete
--format json` from each pilot's root. The report lists added and removed
diagnostics and suppressions with their source spans and payloads, plus changes
to the file list and per-file `ok` and `complete` flags. It ignores occurrence
IDs and ordering and preserves repeated findings. Each build also reports its
total and incomplete file counts and the sum of fresh and reused function
checks. A diagnostic change is a comparison result. A failed command or
inconsistent results across runs cause the recipe to fail.

Timings report p50 and p95 in microseconds for the fresh CLI process and the
analyzer's `stats.elapsed_us`. Runs alternate which build goes first and
discard an initial warm-up pair. Use the same machine and toolchain for both
builds. The pilots exercise partial analysis of existing Clojure projects.

Use `just pilot-diff-full` with the same arguments to pass
`--check-unannotated` to both builds. The JSON field `check_unannotated`
records the selected mode. Compare timings within one mode and check the
function counts to confirm both runs exercised the intended bodies.

## Completion ranking

`just completion-eval /path/to/malli` evaluates eight tasks from
[`completion.edn`](completion.edn) through the stdio language server. The
tasks use pinned Clojure LSP `1e93ac5`, Malli `91d3c1b` and a typed-map fixture.
Use the same JDK for comparisons because the tasks include a Java method.
The recipe prepares the Clojure LSP checkout through `just pilot-fetch`.

```sh
just completion-eval /path/to/malli
just completion-eval /path/to/malli /path/to/baseline/target/release/parenox
```

For each task, the harness shortens one token in an unsaved buffer and
requests completion. A candidate counts if its edit restores the original
source at that site. The report shows its rank in reply order and its rank
by LSP sort key (`sortText`, falling back to the label), along with the top
five labels and first and repeated request latency. It reports top-one and
top-three counts and mean reciprocal rank. A missing answer contributes zero
to the mean. The sort-key score models LSP sorting, which editors can combine
with their own ranking.

The required map key `:score` was first in reply order and fourth by label.
Providing `sortText` moved it to first by sort key while preserving the order
between the optional keys. On this suite, top-three coverage rose from six to
seven tasks and mean reciprocal rank from 0.65625 to 0.75. In Clojure LSP's
`signature_help.clj`, the final `assoc-some` step in `->` calls a function from
a namespace that also declares macros. Lexical completion now uses the source
declaration to recognize that call. The nested argument `arglist-str` moved
from missing to first, bringing top-three coverage to all eight tasks and mean
reciprocal rank to 0.875.

JVM call completion uses the number of written operands to prioritize methods
with the matching descriptor arity. The `System/getProperty` completion in
Clojure LSP's `shared.clj` moved from second to first in reply order and by
sort key. Seven of the eight tasks now rank first, with a mean reciprocal rank
of 0.9375.

## Linting with the same two rules

On Clojure LSP `1e93ac5`, both tools checked the same 127 `.clj` files with
only `unused-alias` and `docstring-leading-trailing-whitespace` enabled.
Both reported exactly two warnings with matching paths, rule IDs, levels
and start/end positions. Run `just pilot-lint-smoke /path/to/clj-kondo`
against the pinned checkout to reproduce the comparison of findings.

The same smoke compares the opt-in `reduce-without-init` rule separately.
Parenox matches four findings without a macro model and all five with
`:macro-body-after {clojure-lsp.shared/logging-task 1}`. The fifth match
is `classpath.clj:52:10–22`. The linter does not execute the pilot or
load the macro. For `single-key-in`, the smoke also checks two exact
matches without function contracts and four with explicit contracts for
`clojure-lsp.clj-depend/analyze-uri!` and
`clojure-lsp.clj-depend/analyze-paths!`. The added matches are at
`clj_depend_test.clj:111:114–126` and `160:114–126`. The timings below
still cover only the two rules at the start of this section.

On macOS arm64, native release Parenox `2f44f04` took 40.32 ms p50 and
42.71 ms p95; native clj-kondo `2026.10.26` took 939.74 and 978.06 ms.
These are 30 fresh processes per tool in alternating order after two
warm-up rounds. The filesystem was warm and JSON traveled through pipes.
clj-kondo used `--repro`, `--cache false`, an empty config directory and
`:linters ^:replace` with the two selected rules. These numbers do not
compare the default rules or prove equivalent lint coverage.

In a separate comparison before and after the `unused-alias` scan change,
preloaded inputs went through the Rust linter API without subprocesses
or file I/O. Across eight alternating pairs of 20 scans per revision,
the median of per-run p50s was 30.85 → 30.36 ms. Findings matched exactly,
including messages. This sample did not measure `.cljc` with branches.

## Portable and ClojureScript lint findings

Medley `54f45ab`, URI `e439c2c`, Malli `91d3c1b`, and the rewrite-clj
1.2.50 source JAR contributed 109 `.cljc` and 10 `.cljs` files. Both tools
used the same explicit file lists and five opt-in rules: `unused-alias`,
`duplicate-refer`, `docstring-leading-trailing-whitespace`, `single-key-in`
and `reduce-without-init`. No project code or hooks ran.

For `.cljc`, Parenox used `:cljc-branches` and clj-kondo `2026.10.26`
used `:cljc {:features [:clj]}`, `[:cljs]`, or `[:clj :cljs]`. The latter
setting selects the branches; `--lang` does not override a file extension.
`just lint-report-diff ROOT PARENOX.json KONDO.json` compares paths, rules,
levels and both endpoints as physical byte ranges. This accounts for
clj-kondo's UTF-16 columns and Parenox's Unicode-scalar columns.

| File type / branch | Files | Exact matches | Parenox only | clj-kondo only |
| --- | ---: | ---: | ---: | ---: |
| `.cljc` / JVM | 109 | 19 | 4 | 16 |
| `.cljc` / ClojureScript | 109 | 12 | 0 | 22 |
| `.cljc` / both | 109 | 22 | 1 | 17 |
| `.cljs` | 10 | 0 | 0 | 0 |

All eight docstring findings match in each `.cljc` mode. Neither tool
reported any of the five rules on these ten `.cljs` files. Parenox's
`unused-alias` checks both platform branches even in a single-branch run,
so the directional rows compare different alias policies. It also avoids
changing a file's imports on the evidence of unknown reader features such
as `:bb`. The two false warnings for JS module values in Malli's
`.cljc` files were removed. The residual call-rule differences do not
establish bugs: Parenox keeps the two call rules JVM-only and leaves
unknown expression positions opaque. These are findings, not timings.

Five of the eight previously missed JVM `single-key-in` findings in
rewrite-clj now match without a project model:
`custom_zipper/utils.cljc:81:36–40`, `101:37–41`,
`paredit.cljc:144:34–45`, and `zip/editz.cljc:85:26–34` and
`98:43–46`.
The first three are stock `->` steps at the end of the chain or
followed only by stock `assoc`; the two in `utils.cljc` also pass
through stock `with-meta`.

The fourth match comes from keeping unrelated core names visible
after `:refer-clojure :exclude [replace]`. The same change matches
two `reduce-without-init` findings: URI `uri.cljc:127:3–32` after
`:exclude [uri?]`, and Malli `impl/regex.cljc:236:3–240:14` after
`:exclude [+ * repeat cat]`.

The fifth match uses the earlier, unambiguous `defn-` in the same
file to prove that the final `->>` step evaluates its arguments.
It is the only finding added by that change; ClojureScript reports
are unchanged.

With source evidence enabled, the last three rewrite-clj findings
also match: `paredit.cljc:241:35–44`, `753:36–47`, and `757:41–44`.
Supply `node.cljc` and `zip.cljc` with `--function-source` and list their
three callees in `:function-calls`. The linter reads their JVM `defn`
declarations; it does not execute or expand them. On the same cohort
this gives 22 exact matches in the JVM view (4 Parenox only, 13
clj-kondo only), and 25 in both branches (1 and 14). Both ClojureScript
reports and all other findings remain unchanged. Without this opt-in,
the table above still applies.

Two more `reduce-without-init` ranges match with or without source
evidence: Malli `transform.cljc:40:5–45:59` in a stock `cond`
result, and `registry.cljc:59:21–71` in a proved `reify` method.
The 13 remaining findings reported only by clj-kondo in the JVM
view with source evidence are portable alias-policy differences.

## Shared namespace

`just bench-wide-project` checks edits in an in-process Rust `Session`.
The generated project has one provider with 4,000 typed functions and
128 consumer namespaces with 8,320 calls in total. The scenario checks for
one arity error per consumer, fixes and restores one error, and verifies
that the provider's function checks are reused. The current recipe measures
analyzer work, not source-file reads or transport.

To compare revisions, run the chosen workload in each source checkout:

```sh
just bench-wide-project 30 4000
just bench-wide-project 12 1000 1024
```

The third argument sets the number of consumers. The second command uses
1,025 files.

The historical measurements below used the former JSON Lines transport,
including JSON and pipe overhead. The runs compared arm64 macOS release
builds (Rust 1.100.0) before and after the declaration index and parallel
reader, with `57e34ca` as the baseline. They are not measurements of the
current in-process recipe.

| Generated project | Cold open p50 | Warm check p50 | One edit p50 |
|---|---:|---:|---:|
| 129 files, 4,000 provider functions (30 iterations) | 184 → 33 ms | 158 → 6.8 ms | 165 → 7.4 ms |
| 1,025 files, 1,000 provider functions (12 iterations) | 427 → 78 ms | 397 → 41 ms | 392 → 39 ms |

### Cross-file edits in the editor

`just cross-file-editor-bench` runs one stdio LSP session with a provider,
16 callers of its edited function, and eight callers of a different function
in the same namespace. The provider also has 256 unrelated typed functions.
The body edit replaces a number with another number. The contract edit
changes an argument from `number?` to `string?`, so every affected caller
reports a type mismatch at its original argument. Undo clears the mismatches.
All edits are incremental UTF-16 ranges over the same unsaved provider buffer.

The benchmark times `didChange` through the last diagnostic publication.
A following LSP request marks the end of each edit and lets the benchmark
check that the server only published for the edited document and callers
whose diagnostics changed. Each edit agrees with a fresh `Session` on
the diagnostic codes, messages, severities and ranges. A separate warm
`Session` run in the Rust harness reports analysis time and the number of
checked and reused functions. The output includes 50 samples each for
applying and undoing both edits, after an initial warm-up pair for each.

```sh
just cross-file-editor-bench
just cross-file-editor-bench /path/to/another/release/parenox
```

The optional binary path selects the LSP process. The in-process `Session`
measurements always come from the checkout that builds the harness.

In one arm64 macOS release run against `70b3792`, the body edit checked one
function and reused 281. The contract edit checked 17 and reused 265. Both
counts held on undo. The p95 from applying the edit through the last
diagnostic publication was 1.53 ms for the body and 1.74 ms for the contract.

## Clojure LSP pilot

Use the checkout from `just pilot-fetch` (revision `1e93ac5`) and include its
test sources. The JSON report includes the in-process check time in
`stats.elapsed_us`. Compare diagnostics and coverage separately from timings.

```sh
./target/release/parenox check --deps playground/clojure-lsp/deps.edn \
  --alias test --allow-incomplete --format json
```

The pilot exercises reading, resolution and partial analysis of 129 real
files. It does not measure full type checking of a typed codebase: the report
is incomplete. Across 30 fresh CLI processes, including disk reads and JSON
output, p50 fell from 76.6 to 58.5 ms and p95 from 101.7 to 77.3 ms. The
median of the process peak RSS rose from 54.7 to 56.3 MiB. The two JSON reports
matched after removing `elapsed_us` fields.

## Java instance methods

The Java tables below record historical release comparisons. They use
analyzer time even where the harness ran a separate CLI process. The
current recipes check in process. To compare current revisions, run the
same recipe in each source checkout with the same JDK.

`just bench-java-project` generates 128 files with 2,049 calls to
`LocalDate.getYear` and `LocalDate.plusDays`. It measures internal analyzer
time, not process startup or JSON transport. The cold check reads the first
class from the JDK; warm checks and edits reuse the bytecode index. The edit
alternates a number and a string in one call and verifies that only that
function is rechecked.

```sh
just bench-java-project 50 2048
```

The old binary reports 2,049 coverage warnings on the valid input. The new
binary checks those calls without warnings, so warm timings also reflect the
smaller diagnostic report. Use a local JDK that supplies `jmods` or `rt.jar`.

Release measurements on arm64 macOS and OpenJDK 21 (p50 analyzer time):

| Workload | Before | With JVM method checks |
|---|---:|---:|
| Generated Java workload: cold, 30 processes | 21.4 ms | 26.5 ms |
| Generated Java workload: warm, 50 checks | 3.0 ms | 1.8 ms |
| Generated Java workload: one edit, 50 checks | 4.3 ms | 2.1 ms |
| Typespec demo: cold, 30 processes, `--check-unannotated` | 2.1 ms | 7.5 ms |
| Clojure LSP pilot: cold, 30 processes | 64.1 ms | 62.4 ms |

The pilot reports are identical apart from timings. The Typespec demo adds
two type errors and one reflective-member warning. See the
[demo reproduction](../docs/design/type-checker-research.md#typespec-comparison).

## Java overloads and varargs

`just bench-java-overload-project` generates 128 files with 2,049 calls
to overloaded `StringBuilder.append` and varargs `String.format`.
The edit switches one call between the `int` and `String` overloads and
verifies that only that function is rechecked.

```sh
just bench-java-overload-project 50 2048
```

The old binary reports 2,050 coverage warnings on this input. The new
binary checks it without warnings. Warm and edit timings include
processing cached diagnostics, so the two binaries do different amounts
of reporting work.

Release measurements on an Apple M3 Pro with OpenJDK 21, median of three
run medians in milliseconds. Each run uses 30 fresh processes and 50
warm checks and edits.

| Workload | Before | New resolver, same ZIP version | Updated build |
|---|---:|---:|---:|
| Overloads and varargs, cold | 14.60 | 14.73 | 13.31 |
| Overloads and varargs, warm | 1.40 | 0.47 | 0.50 |
| Overloads and varargs, one edit | 1.54 | 0.56 | 0.61 |
| Fixed-arity `LocalDate` calls, cold | 13.31 | 12.79 | 13.50 |
| Fixed-arity `LocalDate` calls, warm | 0.50 | 0.56 | 0.46 |
| Fixed-arity `LocalDate` calls, one edit | 0.62 | 0.70 | 0.56 |

## Java constructors and parameter tags

`just bench-java-constructor-project` generates 128 files with 2,049 calls
to overloaded constructors and methods. It compares automatic constructor
selection with exact signatures on `String/new` and
`StringBuilder/.append`. The edit changes an explicit `int` tag to
`long` and verifies that only one function is rechecked.

```sh
just bench-java-constructor-project 50 2048
```

Release measurements in milliseconds on an Apple M3 Pro with OpenJDK 21:
median of three run medians, with 30 fresh processes and 50 warm checks
and edits per run.

| Workload | Before | After |
|---|---:|---:|
| Constructors and tags, cold | 10.22 | 12.64 |
| Constructors and tags, warm | 1.38 | 0.47 |
| Constructors and tags, one edit | 1.46 | 0.56 |
| Existing overload workload, cold | 13.96 | 13.75 |
| Existing overload workload, warm | 0.49 | 0.48 |
| Existing overload workload, one edit | 0.59 | 0.58 |

The old binary reports 2,049 coverage warnings in the constructor and tag
scenario. The new one checks those calls without warnings. Cold time now
includes reading their class files; the warm comparison includes the
reduced diagnostic reporting.

## Java method and constructor values

`just bench-java-value-project` generates 128 files with 2,049 tagged JVM
function values. It maps `String/.length` and `Integer/parseInt` over
literal vectors and calls `String/new` through a local binding. The edit
changes one argument and verifies that only its function is rechecked.

```sh
just bench-java-value-project 50 2048
```

Release measurements in milliseconds on an Apple M3 Pro with OpenJDK 21:
median of three run medians, with 30 fresh processes and 50 warm checks
and edits per run.

| Workload | Before | After |
|---|---:|---:|
| JVM function values, cold | 11.99 | 15.04 |
| JVM function values, warm | 1.11 | 0.46 |
| JVM function values, one edit | 1.18 | 0.54 |
| Direct Java constructors and tags, cold | 11.99 | 11.99 |
| Direct Java constructors and tags, warm | 0.46 | 0.46 |
| Direct Java constructors and tags, one edit | 0.55 | 0.54 |

The former checker emitted 2,049 coverage warnings for the function
values. The new checker reads their class files and checks them without
warnings, so the warm runs do less reporting work.

## Java method chains without hints

`just bench-java-chain-project` generates 128 files with 2,049 chains
using `File` constructors and the results of `getName` and `toPath`.
It includes a regular `let` binding and a nil guard on the returned path.
An edit changes one filename and rechecks just that function.

```sh
just bench-java-chain-project 50 2048
```

Release measurements in milliseconds on an Apple M3 Pro with OpenJDK 21:
median of three run medians, with 30 fresh processes and 50 warm checks
and edits per run.

| Workload | Before | After |
|---|---:|---:|
| Java chains, cold | 16.49 | 16.71 |
| Java chains, warm | 1.35 | 0.43 |
| Java chains, one edit | 1.43 | 0.53 |
| Existing constructor workload, cold | 12.36 | 12.33 |
| Existing constructor workload, warm | 0.46 | 0.47 |
| Existing constructor workload, one edit | 0.54 | 0.54 |

The old binary emits 2,731 coverage warnings. The new one checks the
chains without warnings. The warm comparison includes the cost of
reporting those warnings.

After changing the JVM cache to evict entries, a control repeat of the
same scenario gave 19.87 → 19.74 ms cold, 0.56 → 0.56 ms warm and
0.70 → 0.70 ms for an edit. These are medians of five run medians
measured in a separate session from the preceding table. Both builds
reported zero warnings for this small set of recurring classes. The
new cache also passes the regression with 300 distinct classes; the old
limit stopped checking new classes after 256 cache entries.

After adding classpath refresh, the same JDK-only workload (128 files,
2,049 calls) measured 18.93 → 20.55 ms cold, 0.489 → 0.516 ms warm, and
0.609 → 0.660 ms after a one-file edit. These are medians of three run
medians on macOS ARM64, with no diagnostics in either build. Cold results
varied from 18.39 to 21.25 ms across the runs. This is a check for overhead
on an unchanged classpath, not a timing of JAR replacement.

### Java field reads

`just bench-java-field-project 40 2048` checks `Integer/MAX_VALUE` and
`(.-x (Point. 1 2))` across 128 files, then changes one field read.
On macOS ARM64, the median of three run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Fields, 2,049 reads | 26.33 → 23.85 ms | 2.74 → 1.45 ms | 3.31 → 1.31 ms |
| Control: 2,049 method/constructor chains | 27.72 → 29.12 ms | 0.93 → 1.09 ms | 1.43 → 1.31 ms |

The old build reported 2,049 coverage warnings for the field workload;
the new build checks the reads without warnings. The field comparison
includes the cost of producing those warnings. Neither build reports
diagnostics in the control. These are internal checker times, not
process startup or protocol times.

### Exact Java descriptors in overload chains

`just bench-java-descriptor-project 18 16384` generates 512 namespaces
and checks 16,385 functions. The workload passes primitive fields,
primitive method results, a declared reference result, and a `char[]`
through overloaded calls and a constructor. The edit changes one
function's static field read. On macOS ARM64 with OpenJDK 21.0.13.1,
the median of three run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Overload chains, 512 files | 141.18 → 134.34 ms | 10.69 → 3.61 ms | 10.77 → 3.99 ms |
| Control: method chains, 128 files | 18.86 → 20.46 ms | 0.59 → 0.56 ms | 0.75 → 0.71 ms |

The old build reported 19,662 coverage warnings on the new workload;
the new build checked it without diagnostics. The warm and edit timings
include the cost of returning cached findings in the old build. Both
builds reported zero diagnostics in the control. All timings measure
the release checker's internal work, not process startup or JSON transport.

The pinned clojure-lsp checkout was a separate disk-project control:
129 files, 2,106 diagnostics in both builds, and 39.43 → 45.05 ms for
the default partial check. That run checked zero contracted bodies.
The exploratory `--check-unannotated` run on the old build was stopped
before it returned, so this is not a full-analysis comparison on clojure-lsp.

### Exact Java descriptors through local bindings

`just bench-java-local-project 18 16384` checks 16,385 functions across
512 generated namespaces. The source binds Java field and return values
in `let`/`let*`, aliases them without hints, and uses the locals in
overloaded Java calls and constructors. The edit changes one function's
static field read without moving the other functions. On macOS ARM64
with OpenJDK 21, the median of three run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Overloads through local bindings, 512 files | 209.14 → 211.83 ms | 11.04 → 3.82 ms | 11.37 → 4.20 ms |
| Control: direct overload chains, 512 files | 136.51 → 136.40 ms | 4.04 → 3.99 ms | 4.43 → 4.34 ms |

Coverage warnings went from 19,662 to zero on the local binding
workload. Both builds reported zero diagnostics in the direct control.
Warm and edit results include the old cost of returning cached findings.
The benchmark asserts that only one function is rechecked on each edit.
These are internal checker times, excluding process startup and JSON
transport. A disk control on the repository's `examples` directory
(134 files, 360 checked functions, 178 findings in both builds) was
9.94 → 9.88 ms cold, the median of nine checks per build.

### Exact Java descriptors through loop and recur

`just bench-java-loop-project 16 16384` checks 16,385 functions across
512 generated namespaces. It exercises Java `int` and `float` initializers,
sequential aliases, self-rebinding, `inc`/`dec`, and an array carried into
an overloaded constructor. The edit changes a single field read without
moving the remaining functions. On macOS ARM64 with OpenJDK 21, the
median of three run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Overloads through loops, 512 files | 347.87 → 329.63 ms | 15.98 → 6.53 ms | 15.81 → 9.68 ms |
| Control: overloads through let, 512 files | 361.18 → 326.90 ms | 10.54 → 5.77 ms | 11.20 → 6.74 ms |

Coverage warnings went from 16,385 to zero on the loop workload; both
builds reported zero diagnostics in the control. Cold run medians
varied from 221.47 to 360.39 ms before and 325.73 to 386.03 ms after.
The control also varied, so the cold medians do not establish a
speedup. Warm and edit timings include the old cost of returning cached
warnings. Each edit still rechecks just one function. Timings exclude
process startup and JSON transport.

### Exact Java descriptors through if and do

`just bench-java-branch-project 16 16384` checks 16,385 functions in 512
generated namespaces. The calls use matching primitive branches, array
branches including nil, the last expression of `do`, and an `if` result
bound by `let`. The edit changes one function's static field read. On
macOS ARM64 with OpenJDK 21, the median of three run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Overloads through if and do, 512 files | 161.45 → 134.88 ms | 9.41 → 3.41 ms | 9.81 → 3.67 ms |
| Control: overloads through loop, 512 files | 211.72 → 191.12 ms | 4.06 → 3.33 ms | 4.49 → 3.73 ms |

Coverage warnings went from 16,385 to zero in the new workload. There
were no diagnostics in either build of the control. The control also
moved, so the timings do not isolate the cost of the new class evidence.
Warm and edit values include the old cost of returning cached warnings.
The benchmark checks that the edit only rechecks one function. Timings
exclude process startup and JSON transport.

### Java overloads after array reads

`just bench-java-array-project 16 16384` checks 16,385 functions across
512 generated namespaces. It passes results from `alength` and
single-index `aget` to overloaded Java methods, using primitive arrays,
a local array binding and an object array. The edit changes one array
element in one function. On macOS ARM64 with OpenJDK 21, the median of
three run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Overloads after array reads, 512 files | 128.06 → 127.40 ms | 9.76 → 3.21 ms | 10.09 → 3.58 ms |
| Control: overloads through if and do, 512 files | 154.25 → 135.71 ms | 3.86 → 3.24 ms | 4.11 → 3.53 ms |

Coverage warnings went from 16,385 to zero in the array workload.
Warm and edit values include the old cost of returning cached warnings.
Both builds produced zero diagnostics in the control, which also varied.
The benchmark checks that an edit rechecks only one function. Timings
exclude process startup and JSON transport.

## Full body checks on Clojure LSP and 512 files

The project check with `--check-unannotated` finished on the pinned
Clojure LSP checkout (`1e93ac5`, alias `test`, no dependency source
or externs). It checked 1,486 functions across 129 files and reported
45 errors and 957 warnings with `--allow-incomplete`. These counts
describe analysis results, not validated bugs in Clojure LSP. Both
revisions returned exit 1 and identical CLI JSON except for timings.

On macOS arm64, Rust 1.100.0 and OpenJDK 21.0.13.1, the median of three
paired run medians (8 checks per phase in each run, alternating order)
was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Clojure LSP, 129 files | 117.75 → 119.86 ms | 77.99 → 10.21 ms | 79.76 → 12.47 ms |
| Array workload without contracts, 512 files | 104.67 → 104.69 ms | 81.25 → 9.24 ms | 80.99 → 9.58 ms |
| Control: same arrays with contracts, 512 files | 110.20 → 109.53 ms | 3.74 → 3.47 ms | 3.56 → 3.43 ms |

These are checker times from a fresh or reused release `Session`,
excluding process startup, source-file I/O and JSON. Cold timings
overlapped and do not establish a speedup. The original Clojure LSP
session rechecked all 1,486 bodies in every phase. The new session
reuses all bodies on an unchanged snapshot and rechecks 69 after
editing an extension test in `shared.clj`. The unannotated array
workload covers 16,385 bodies and reports 512 coverage warnings in
both builds. After editing a literal, the new session rechecks 33
bodies in one file instead of all 16,385. The typed control reports
no diagnostics and still rechecks just one body after the edit.
Reports matched exactly across revisions after removing timing and
combining checked and reused counts, including counts for each file.
Each incremental edit also matched a fresh check of the edited snapshot.

The baseline (`f05e543`) profile used macOS `sample` for three seconds
at 1 ms intervals over a loop of cold, warm and edit phases. The
body-check call inside `check_unannotated_bodies` appeared in 723 of
2,328 main-thread samples on Clojure LSP and 610 of 2,388 on the
unannotated array workload. The first cache kept raw findings for
unchanged files while the project inputs matched. It invalidated all
unannotated bodies when exports, specs, externs, runtime loads, root
writes or classpath changed. That speedup was for repeated checks and
local edits. It did not widen or narrow analysis coverage.

To reproduce, build the CLI and the benchmark in release mode. For the
baseline, copy the benchmark example and its shared array generator into
a separate `f05e543` checkout before building. Run both benchmark
binaries from the repository that contains the pilot sources:

```sh
just pilot-fetch
cargo build --locked --release --bin parenox --example unannotated_bench
./target/release/parenox check --deps playground/clojure-lsp/deps.edn \
  --alias test --check-unannotated --allow-incomplete --json > /tmp/parenox-pilot.json
./target/release/examples/unannotated_bench --iterations 8 \
  --pilot-report /tmp/parenox-pilot.json --reports /tmp/parenox-pilot-results.json
./target/release/examples/unannotated_bench --iterations 8 \
  --reports /tmp/parenox-array-results.json
./target/release/examples/unannotated_bench --iterations 8 --typed-arrays
```

Set `JAVA_HOME` to the same JDK for all runs. Build with
`CARGO_PROFILE_RELEASE_DEBUG=1` for sampling. Compare the files from
`--reports` with `cmp`; the benchmark checks the incremental and fresh
results locally before writing them.

### A source contract edit

Run the same example with `--contract-edit`. This replaces the first
array file with a typed provider and adds one call in a consumer.
The edit changes the provider's return contract and value from an
integer to a string. The consumer must report an error.

On the same machine, taking the median of three paired run medians
with eight checks per phase and alternating build order:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| 512 files, change source contract | 100.35 → 102.36 ms | 8.56 → 8.63 ms | 78.54 → 8.68 ms |
| Clojure LSP, same local edit as above | 107.95 → 111.70 ms | 8.56 → 8.77 ms | 10.62 → 10.65 ms |
| 512 files, local edit without a contract | 101.80 → 106.34 ms | 9.10 → 9.20 ms | 9.36 → 9.29 ms |

These compare the first, whole-project invalidation cache with the
cache that tracks reads of published source interfaces. The contract
edit rechecks 34 of the same 16,354 bodies (one provider and the bodies
in the affected consumer file). Both builds start with 511 findings
and report the same new argument error after the edit. The controls
also produce identical reports. Tracking adds some work on a cold
check; the change targets latency after source contract edits.

With `--contract-edit --shared-provider`, all 511 consumers read the
same namespace. One reads the changed signature and 510 read a
different Var. Compared with namespace-level tracking at `47d66a9`,
tracking individual Vars rechecks 34 of 16,865 bodies instead of
16,864. Across three alternating pairs of 10 checks per phase on
macOS arm64 with Corretto 22.0.1 class metadata, the median of the
per-run medians was 135.41 → 138.58 ms cold, 11.69 → 11.74 ms warm,
and 101.13 → 12.20 ms after the edit. All three pairs produced
identical findings and coverage, including the new argument error.

### Individual bodies in an unchanged consumer file

`--contract-edit --extra-consumer-functions 4096` adds 4,096 functions
to the same file as the edited contract's consumer. The extra functions
read a stable Var from the same provider. The incremental session keeps
each body's findings and records the published Vars it reads. A provider
edit refreshes the bodies that read its changed export. Changes to a
wildcard import still invalidate the dependent file, and changes to a
file's source or declaration model still rebuild its body checks.

Across three alternating pairs of 10 checks on macOS arm64 with Corretto
22.0.1 class metadata, the median of the run medians was:

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| 4,096 extra functions in the consumer | 208.21 → 224.69 ms | 16.19 → 16.65 ms | 38.69 → 18.71 ms |
| Shared provider without extra functions | 161.15 → 180.00 ms | 13.59 → 14.26 ms | 14.23 → 14.63 ms |

The larger edit rechecks 2 of 20,961 bodies instead of 4,130. The
control rechecks 2 of 16,865 instead of 34. All paired reports matched
including diagnostics and coverage. The body cache shares identical
read sets within each file. Peak RSS on the larger workload was
219.3 MiB before and 234.9 MiB after, measured with three iterations
per process.

### CLI diagnostic baselines

On the pinned Clojure LSP and Malli projects, baseline generation
captured 61 and 2 existing type findings, respectively. Applying it
retained those occurrences in the JSON audit fields. Clojure LSP still
reported the unresolved spec and exited 1. With `--allow-incomplete`,
Malli exited 0 and retained its coverage warnings.

Across 30 alternating CLI runs per policy and project with full body
checks enabled, median wall time moved from 174.00 to 175.95 ms on
Clojure LSP and from 98.99 to 97.10 ms on Malli. Both modes covered
the same 1,486 and 1,124 functions, respectively.

### Integrated revision against `f05e543`

A clean build of `f05e543` and the integrated revision ran four alternating
pairs with 16 checks per phase. These are medians of the per-run median
release `Session` times on the same macOS arm64 host and JDK 21.0.13.1,
without CLI startup or I/O.

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Clojure LSP, 129 files | 107.82 → 110.16 ms | 72.95 → 8.77 ms | 73.62 → 10.73 ms |
| Unannotated arrays, 512 files | 100.02 → 102.82 ms | 78.07 → 8.98 ms | 77.89 → 8.90 ms |
| Source contract edit, 512 files | 101.88 → 103.87 ms | 79.63 → 8.99 ms | 79.33 → 9.02 ms |

The typed array control stayed near 3.5 ms warm and 3.4 ms after an
edit. All synthetic reports matched exactly after normalizing timings
and combining checked and reused counts. Both real-project builds
covered the same 1,486 functions, including matching per-file counts.
Errors fell from 45 to 40 and warnings went from 957 to 958. The changed
findings come from checker rules, not from dropping bodies. The timings
show faster rechecks, not a cold speedup.

### Long-lived Clojure LSP session

Use the same pinned checkout and CLI JSON report as above. In soak mode,
`--iterations` counts single edits, not pairs: the first edit replaces
the split limit `2` at `feature/rename.clj:15` with `2147483648`; the next
restores it. One live session sees both snapshots. The example reads the
project once and never writes to the checkout.

```sh
perl -e 'alarm shift; exec @ARGV' 60 ./target/release/examples/unannotated_bench \
  --soak --pilot-report /tmp/parenox-pilot.json --iterations 300 --checkpoint-every 50
perl -e 'alarm shift; exec @ARGV' 600 ./target/release/examples/unannotated_bench \
  --soak --pilot-report /tmp/parenox-pilot.json --iterations 20000
```

Each edit checks the coverage and error counts and verifies the exact
`PNX2801` location on overflow and its absence on restore. Checkpoints
compare full findings and per-file coverage against fresh checks of
both snapshots, including the first and last two edits. By default
they run every 250 edit pairs. Only checkpoints serialize reports.

The 300-edit run checked eight complete reports. Each edit covered
1,486 functions across 129 files, rechecking 13 and reusing 1,473.
The error count alternated between 41 and 40. Output separates cold
check times from overflow and restore timings and includes the wall
time spent checking and comparing reports, excluding source-file reads.

The final release build completed 80,000 edits and 322 full report
checkpoints on Clojure LSP `1e93ac5` in 15 min 21 s. Every edit
rechecked 13 functions, reused 1,473, and covered the same 129 files.
The error count and the edited finding restored on every other step.
The checkout was unchanged. Observed p50/p95 were 11.22/13.21 ms for
overflow and 11.23/13.23 ms for restore. This tests long-lived session
correctness, not a before/after speedup.

### Replacing project files

`just bench-file-churn` checks one stable file and a different temporary
file in each snapshot. The default workload replaces the temporary file
1,000 times. Every snapshot checks its 40 functions and reuses the stable
function. The files are generated in memory.

On macOS arm64, the median of five paired peak resident memory measurements
fell from 267.9 MiB to 6.1 MiB after releasing files absent from the
current project check. Both builds checked all 40,000 temporary bodies
without findings.
Measure the release binary directly to exclude Cargo from the peak.

```sh
cargo build --locked --release --example file_churn
/usr/bin/time -l target/release/examples/file_churn --iterations 1000 --functions 40
```

### Narrowing and the URI factory

Compared with `a794685` on macOS arm64, Rust 1.100.0 and JDK
21.0.13.1. These are medians of three alternating pairs with eight
release `Session` checks per phase, excluding startup, I/O and JSON.

| Workload | Cold before → after | Warm before → after | Edit before → after |
|---|---:|---:|---:|
| Clojure LSP, 129 files | 120.20 → 120.22 ms | 9.46 → 9.39 ms | 11.40 → 11.51 ms |
| Unannotated arrays, 512 files | 111.67 → 110.95 ms | 10.21 → 10.21 ms | 10.20 → 9.86 ms |

Both pilot versions cover 1,486 functions and recheck 69 after the
edit. The original and edited reports each lose exactly the same five
false receiver or call-target errors; all other findings and per-file
coverage match. Both array versions cover 16,385 functions, recheck 33
after the edit, and produce identical normalized reports. These results
confirm the diagnostic changes, not a speedup.

## Built-in script runner versus Babashka

`just bench-own-run /path/to/bb` compares `parenox run --backend parenox`
with `bb` in an empty project. Both processes read the same files:
[a small script](own-run/hello.clj), a generated `let` with 512
successive bindings, an integer accumulator using `loop`/`recur`, and
that same accumulator in a function compiled before `:ready`. There are
also two compiled accumulators: one calls a single-arity closure, the
other calls fixed and variadic branches of a multi-arity closure. The
`reduce` script sums the same integers as the loop up to 100,000 items
using a fixed-arity callback. The `next-traversal` script sums the same
vector by taking successive tails with `next`. Both build their input
vector before `:ready`; startup includes that setup. The `if-let` script checks a
flat vector binding with rest on each tail-recursive call. The
`transient-map` script updates a single key in a compiled loop and
freezes the map once after the last update. Both
runtimes receive the same arguments in a temporary project with no
executables on `PATH`. Every timed launch must have identical stdout,
empty stderr and exit 0. The order alternates; the filesystem cache is
warm but every launch starts a new process.

The benchmark now separates launch to the first `:ready` line from
`:ready` to the result line, and also reports time through process exit.
The parent times each interval for each launch; it does not subtract
aggregate startup times from total times. A runtime may read or
compile code on either side of the marker. Both intervals include
pipe overhead, and the parent can read both lines together on very
short workloads. The work interval is not a CPU time or an instruction
throughput measurement.

Before the multi-arity scenario was added,
`just bench-own-run /path/to/bb 30 512 100000` gave these medians on
macOS 26.7.1 arm64 with Babashka 1.13.228:

| Script | Startup, Parenox / Babashka | Work, Parenox / Babashka |
|---|---:|---:|
| Small script | 3.78 / 12.68 ms | 0.003 / 1.55 ms |
| 512 sequential bindings | 4.20 / 13.09 ms | 0.08 / 3.82 ms |
| Integer loop, 100,000 iterations | 3.85 / 12.69 ms | 1.35 / 3.54 ms |
| Captured closure, 100,000 calls | 4.01 / 13.25 ms | 10.45 / 7.64 ms |

On the closure workload, Parenox starts sooner but takes longer between
the markers. All launches printed the same result and exited with
status 0. These timings do not establish Clojure compatibility.

### Compiled calls with a deadline

On the same closure script, macOS sampled the timed VM loop for three
seconds. The per-instruction clock check accounted for 1,726 of 2,199
main-thread samples. The VM now polls in groups of up to 128
instructions, and still checks before entering, returning successfully
or starting output.

On macOS arm64 with Babashka 1.13.228, the median of three alternating
30-launch round medians was:

| Parenox mode | Startup before → after | Work before → after |
|---|---:|---:|
| `--timeout-ms 2000` | 4.37 → 4.05 ms | 38.10 → 10.79 ms |
| No deadline | 4.13 → 3.99 ms | 10.62 → 10.05 ms |

This isolates the timed path on one script with 100,000 closure calls.
It does not establish an untimed speedup or general compatibility.
For each binary, run the same benchmark with and without
`--parenox-timeout-ms 2000`:

```sh
./target/release/examples/script_bench --binary /path/to/parenox \
  --babashka /path/to/bb --iterations 30 --loop-iterations 100000 \
  --parenox-timeout-ms 2000
```

The timer is set only for Parenox. Babashka remains an independent
output check, not a timed baseline; every launch must still produce
the expected output and exit 0.

The following comparisons predate the marker and cover the entire launch.

Before lowering integer loops, on an Apple M3 Pro with
[Babashka 1.13.228](https://github.com/babashka/babashka/releases/tag/v1.13.228),
the median of three runs of 50 launches was:

| Script | Parenox p50 / p95 | Babashka p50 / p95 |
|---|---:|---:|
| Small script | 4.74 / 5.45 ms | 16.76 / 18.88 ms |
| 512 sequential bindings | 5.29 / 6.76 ms | 19.85 / 25.27 ms |
| Loop, 10,000 iterations | 7.24 / 9.13 ms | 15.88 / 20.60 ms |

On a separate run of 30 launches with a 100,000-iteration loop
(`just bench-own-run /path/to/bb 30 512 100000`), Parenox took
24.87 / 26.55 ms and Babashka took 18.46 / 20.12 ms.

After lowering small pure integer loops, a separate paired measurement
on the same machine gave these p50 results (median of three runs of 30
launches per build):

| Script | Parenox before | Parenox after | Babashka alongside the new build |
|---|---:|---:|---:|
| Small script | 7.59 ms | 8.33 ms | 27.21 ms |
| 512 sequential bindings | 9.54 ms | 8.38 ms | 30.84 ms |
| Loop, 100,000 iterations | 40.02 ms | 9.12 ms | 30.17 ms |

Absolute times were higher than in the earlier session, so compare builds
within a session. The last row exercises the integer fast path; it says
nothing about loops that still use the general evaluator or about Clojure
coverage.

After adding subtraction and multiplication, rechecking the existing
100,000-iteration sum across three runs of 20 launches gave p50
11.50 → 11.38 ms for Parenox. This controls for regressions in the older
arithmetic path; it does not benchmark the new operators.

After adding equality, the same sum control in a separate session was
6.02 → 5.88 ms (median of three runs of 20 launches per build). It does
not measure the new equality path.

After adding short-circuit forms, the same sum control was 6.78 → 5.88 ms
under the same protocol in a separate session. The sum does not exercise
the new forms.

After adding template macros and threading, the existing controls used
two alternating pairs of 30 launches. Parenox's per-run p50 work times
for 512 sequential bindings were 84.5–85.0 µs before and 93.0–96.0 µs
after. For the 100,000-iteration integer loop they overlapped
(1.34–1.36 ms before, 1.33–1.38 ms after). Every launch still passed the
same output and exit checks against Babashka. These scripts measure
existing runtime paths, not macro expansion or Pliers throughput.

These are not comparisons with checkers for other languages.
