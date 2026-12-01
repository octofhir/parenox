# Checker benchmarks

## Shared namespace

`just bench-wide-project` starts the release CLI over JSON Lines. The generated
project has one provider with 4,000 typed functions and 128 consumer namespaces
with 8,320 calls in total. The scenario checks for one arity error per consumer,
fixes and restores one error, and verifies that the provider's function checks
are reused. Timings include JSON and pipe overhead, but not reading source files
from disk.

Run the same workload with two release binaries:

```sh
just bench-wide-project 30 4000 /tmp/parenox-before
just bench-wide-project 30 4000 target/release/parenox
```

The fourth argument sets the number of consumers. For example,
`just bench-wide-project 12 1000 target/release/parenox 1024` uses 1,025 files.

On arm64 macOS (Rust 1.100.0), comparing release builds before and after the
declaration index and parallel reader, with `57e34ca` as the baseline:

| Generated project | Cold open p50 | Warm check p50 | One edit p50 |
|---|---:|---:|---:|
| 129 files, 4,000 provider functions (30 iterations) | 184 → 33 ms | 158 → 6.8 ms | 165 → 7.4 ms |
| 1,025 files, 1,000 provider functions (12 iterations) | 427 → 78 ms | 397 → 41 ms | 392 → 39 ms |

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

`just bench-java-project` generates 128 files with 2,049 calls to
`LocalDate.getYear` and `LocalDate.plusDays`. It measures internal analyzer
time, not process startup or JSON transport. The cold check reads the first
class from the JDK; warm checks and edits reuse the bytecode index. The edit
alternates a number and a string in one call and verifies that only that
function is rechecked.

```sh
just bench-java-project 50 2048 /tmp/parenox-before-java
just bench-java-project 50 2048 target/release/parenox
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
just bench-java-overload-project 50 2048 /tmp/parenox-before-overloads
just bench-java-overload-project 50 2048 target/release/parenox
```

The old binary reports 2,050 coverage warnings on this input. The new
binary checks it without warnings. Warm and edit timings include
processing cached diagnostics, so the two binaries do different amounts
of reporting work.

Release measurements on an Apple M3 Pro with OpenJDK 21, median of three
run medians in milliseconds. Each run uses 30 fresh processes and 50
warm checks and edits.

| Workload | Before | New resolver, same ZIP version | Current build |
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
just bench-java-constructor-project 50 2048 /tmp/parenox-before-constructors
just bench-java-constructor-project 50 2048 target/release/parenox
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
just bench-java-value-project 50 2048 /tmp/parenox-before-java-values
just bench-java-value-project 50 2048 target/release/parenox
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
just bench-java-chain-project 50 2048 /tmp/parenox-before-java-types
just bench-java-chain-project 50 2048 target/release/parenox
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

## Built-in script runner versus Babashka

`just bench-own-run /path/to/bb` compares `parenox run --backend parenox`
with `bb` in an empty project. Both processes read the same files:
[a small script](own-run/hello.clj), a generated `let` with 512
successive bindings, and an integer accumulator using `loop`/`recur`.
Every timed launch must have identical stdout,
empty stderr and exit 0. The order alternates; the filesystem cache is
warm but every launch starts a new process.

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

These are not comparisons with checkers for other languages.
