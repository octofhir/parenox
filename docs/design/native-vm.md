# Native functions in Parenox

Parenox uses the shared reader and CST. The existing evaluator still runs
script forms. A supported `fn`, `fn*`, `#()`, top-level `defn` or `defn-` lowers
its body to instructions once per definition. Calling the resulting closure runs
those instructions in the same process, without invoking the JVM or clojurust.

## What to reuse

- Otter's `otter-bytecode/src/lib.rs` keeps code and source positions separate
  from execution state. `otter-compiler/src/functions.rs` and
  `otter-vm/src/closure.rs` separate a function's code from its environment.
  Keep those boundaries. Unlike JavaScript upvalues, these Clojure locals
  are immutable. Capture only the values the function actually references,
  using slot indices instead of a chain of mutable contexts. Keep Clojure
  truthiness and dispatch rules; don't carry over receivers, constructors,
  or register wordcode.
- Otter's `otter-vm/src/activation_stack.rs` and
  `otter-vm/src/interp/trace_roots.rs` keep live call inputs and global values
  visible to the collector. `otter-gc/tests/alloc_with_roots.rs` tests roots
  in caller slots and in an object being allocated. `otter-gc/tests/cycles.rs`
  exercises unreachable cycles. Borrow those test cases if we add a
  tracing heap, not the collector or the JIT calling convention.
- [Crabjure](https://github.com/ribelo/crabjure#macro-resolution) separates
  binding recognition from evaluation. A description such as `let-like`
  can tell the analyzer where a binding lives; it never tells the VM how to
  execute a macro. Its JNI reflection is a Java member discovery boundary,
  not a Clojure runtime. Keep Parenox's class-file reader and reserve Java
  calls for an explicitly selected JVM backend.
- [Ristretto's frame and call dispatch](https://raw.githubusercontent.com/theseus-rs/ristretto/main/ristretto_vm/src/frame.rs)
  separate local slots and temporary operands from shared bytecode. Calls
  hand control back to a dispatcher. Keep that split, but run Clojure
  instructions on a Rust-owned call stack. Ristretto implements JVM class
  loading and native methods for Java classes; recognizing a class-file
  signature does not provide either capability.

## Frame and object model

The compiler emits private in-memory instructions, with the original
source span on each instruction. A closure owns a shared code object and
references to the values it captures. Nested functions forward captures
that are needed by their own nested functions. Namespace Vars are names,
not captured roots: each call reads their current values in the definition
namespace. A named `fn` reads its own closure from the active frame.

`defn-` marks the Var private. A new reference from another namespace
is rejected, even when it uses a namespace alias. Code in the definition
namespace can still read the Var or pass its closure to a caller.
Previously compiled references still read its current value. Redefining
the Var with plain `def` or `defn` makes it public again. The native
runner can call a private `-main`; it is not a source reference.

`defn` and `defn-` accept a leading descriptive attribute map after
the optional docstring: literal `:doc` and `:added` strings and quoted
`:arglists`. These descriptions are not evaluated. Compiler directives
and reading Var metadata remain unsupported.

The VM holds the current closure, instruction index and locals per frame.
It shares an operand stack across frames, with a base index per frame.
Ordinary calls evaluate the target and arguments left to right before
checking arity. Some direct core calls can check arity before their
arguments. The VM uses a matching fixed clause first, then a variadic
clause if there are at least as many arguments as it requires. All clauses
share the closure's capture table, and the frame starts at the selected
clause's instruction index. A variadic call binds the remaining arguments
in one rest slot, or binds `nil` if there are none. Tail `recur` evaluates
all replacements, then rebinds the
nearest loop or function clause's slots without dispatching again or
pushing a frame.
In a variadic clause, the last replacement is the new rest value, not
another argument list to pack.

Compiled `loop` and `loop*` take simple symbol bindings. Initializers
run once, in order. A loop's `recur` preserves outer locals and earlier
operands still needed by the enclosing expression.

New captures and immutable collections can point only to existing values.
A named function can look itself up but does not store a reference to
itself. Handles to mutable maps do not own their backing storage.
There are no owning references through mutable objects to close a cycle.
Reference counting is sufficient for this graph; no GC dependency is needed. The
existing value depth limit includes closure captures, so building a chain
of captured closures in an outer loop cannot cause an unbounded recursive
drop. Ordinary calls have a separate frame limit.

Before adding a collector, first test a real cycle from a supported
operation, such as an atom holding a closure that captures that same atom.
A collector test should keep the cycle alive through a frame, a Var or
a call argument, then prove it is reclaimed after the last root is gone.
Also test allocation while the caller has live locals, captured values
and staged arguments. No such cycles exist in this slice.

## Local function groups

`letfn` binds a vector of named function declarations. All names are
visible in every declaration and in the body, so functions can refer
to later siblings and call each other recursively. Parameters and
nested locals can shadow those names. If a name is declared twice,
the later binding wins; both declarations still compile.

A function that leaves the body retains the group's code and external
captures. References to siblings are stored as indices rather than
owning references to other closures. Referring to the same member
twice yields the same function for equality. Separate evaluations of
a group create distinct functions.

The same fixed and variadic dispatch rules apply as for `fn`. A
member's `recur` goes to its own clause; `recur` in the last expression
of the `letfn` body can still target its surrounding loop or function.

## Bindings and sequences

`if-let` evaluates its initializer once and tests its truthiness before
binding anything. An empty vector is truthy, but `(seq [])` is `nil`.
Bindings are visible only in the then branch. Both branches keep the
surrounding tail position for `recur`. `when-let` uses the same test and
binding rules, runs its body in order only when the initializer is
truthy, and returns `nil` for no body or a falsey initializer.

`let`, `if-let` and `when-let` accept a simple symbol or a flat vector
such as `[head & tail :as original]`. Ordinary `let` evaluates each
initializer in order, with earlier names in scope. `:as` binds the
original value, not the tail or a converted sequence. Unpacking
accepts lists, vectors, map entries and `nil`; missing positions are
`nil` and a nonempty rest is a list. A pattern with only `:as` does
not inspect the value. Nested and map patterns remain unsupported.
The low-level `let*` and loop bindings still require simple symbols.

`fn`, `defn`, `defn-` and `letfn` also accept these flat vector patterns
in required or rest parameters. Each pattern is one argument for
arity selection. Plain parameters bind first, then patterns unpack in
parameter order, so a name bound by a pattern can shadow a plain
parameter. `recur` replaces the original argument slots and unpacks
the new values again. A closure created before `recur` retains its
previous bindings. `fn*` still requires symbols. Reading elements
from lazy inputs, strings or other seqable values is not supported
by vector patterns in this slice.

`seq`, `next` and `nnext` accept lists, vectors, queues, maps, map entries
and `nil`. They return a nonempty list after skipping zero, one or two items, or
`nil` if no items remain. `second` returns the second item or `nil`.
Items can themselves be `nil`. A tail normally shares its original
array at a new offset instead of copying the remaining items. The
depth limit still accounts for the retained array, including its
hidden prefix. `rest` skips one item like `next` but returns an empty list
instead of `nil` when no tail remains. `empty?` accepts lists, vectors,
`nil` and maps.

`#()` is lowered using the shared reader's parameter scope. `%` and `%1`
are the same parameter, `%N` supplies all slots up to N, and `%&` binds
the rest. Generated names do not collide with source locals. Quoting
the literal produces a `fn*` form with generated symbols. Nested `#()`
literals are rejected by the reader.

## Numeric predicates and comparison

`neg?` and `pos?` accept signed `Long` values. Both return false
for zero and work at both ends of the signed 64-bit range.

`compare` accepts arguments drawn from `Long` and `nil`. It returns
`-1`, `0` or `1` and orders `nil` before any `Long`. It compares
integers without subtraction. Other operand types are unsupported,
even when paired with `nil`. Native results use the existing signed
integer representation, not the JVM's boxed `Integer` class.

Direct calls to these functions check arity before evaluating
their arguments. Calls through a function value evaluate arguments
first, then check arity.

## Sequence endpoints

`last` returns the last item, or `nil` for an empty sequence.
`butlast` returns `nil` for zero or one item. Otherwise it returns a
chunked sequence of all but the last item, not a vector. Lists,
vectors, maps, map entries, queues and `nil` are supported. When
reading a map, both functions use its ordered `MapEntry` sequence.

Both calls exhaust a lazy input before returning, including any
final empty thunk. Discarding the last item in `butlast` does not
skip its effects. Repeated traversal reuses memoized results.
For an unknown-length input, `butlast` can materialize up to 262144
result items; `last` does not buffer the sequence.

## Deferred sequences

`lazy-seq` compiles its body as a closure without running it. The
result is truthy even when it later realizes to an empty sequence.
A consumer runs the closure on the same VM stack and under the
same deadline. Successful thunk returns are memoized; nested lazy
values normalize iteratively. Recursive demand for a value that is
still being normalized is an error. A failed invocation can be
retried; a successful outer invocation is not repeated if an inner
thunk fails.

`concat` evaluates its argument expressions from left to right, but
reads their sequences only as needed. It skips empty inputs without
forcing sources after the current item, and preserves demand on
a chunked lazy map. `rest` demands the current head; it does not
read the new head to check for emptiness as `next` does. `first`,
`second`, `seq`, `next`, `nnext`, `empty?` and `count` also consume
deferred sequences.

`cons` evaluates its two argument expressions before building the
sequence, but does not force an already lazy tail. Its `first` reads
only the head and its `rest` returns the lazy tail as supplied. `next`
checks whether that tail has an element. For an eager tail the
native runner copies the visible values into a printable list;
this does not preserve chunk boundaries of an eager vector tail.

Deferred sources can be lists, vectors, maps, map entries, queues,
`nil` and supported lazy sequences. The session owns at most
262144 deferred entries (thunks, concat cursors or realized values).
Handles do not own these entries or form reference cycles. Direct
printing, comparison and `apply` with these unknown-length tails
are unsupported. Known-length lazy maps still use the existing
`apply` path and now support `rest`.

## Lazy map

`(map f coll)` accepts one list, vector, map entry or `nil`. Creating
it does not call `f`; even an empty lazy sequence is truthy. `first`,
`second`, `seq`, `next`, `nnext`, `empty?` and `count` demand values as
needed. A list is mapped one item at a time; a vector or map entry
realizes its current chunk of up to 32 items. Sequence views of a
vector retain its chunk boundaries. Repeated reads reuse those results.

The dispatcher calls the mapper on the same VM stack and under the
same deadline as the consumer. It publishes only completed chunks.
A later native evaluation can retry a failed chunk; the pinned JVM
discards the failed thunk instead. Recursive demand for an in-progress
chunk is an error. The session owns at most 1024 map plans and prefixed
views in total. The 262144-item budget covers both memoized results and
explicit arguments stored before a lazy tail. Handles do not own these
plans or form reference cycles.

Mapping multiple collections, mapping an already lazy sequence, map
transducers, and direct printing and structural comparison of lazy
values are not supported. Use the supported consumers to read them.

## Lazy keep

`(keep f coll)` creates a lazy sequence without calling `f`. It
discards only `nil` callback results, not `false`. A list or other
unchunked input is read only as far as the next retained item.
For a vector, map entry or chunked sequence view, demand runs
the callback over the whole current chunk. Empty chunks are
skipped; a sliced vector retains its original chunk boundaries.

Supported sources are `nil`, lists, vectors, map entries, queues
and maps. A map supplies its real entries. Other source types
fail when read, not at sequence creation. The transducer arity
and an already-lazy source are unsupported.

Completed chunks, including skipped empty ones, are memoized.
`rest` can return the deferred tail without reading another chunk.
The session retains at most 262144 kept items. If a callback fails,
a later native request may retry the uncommitted chunk; the pinned
JVM discards the failed producer instead.

## Transducer sequences

`(sequence coll)` preserves an existing list or lazy sequence without
forcing it. It converts other supported collections to a sequence and
returns an empty list rather than `nil` for an empty input.

`(sequence xf coll)` calls `xf` once with an emitting function. The
resulting reducer receives `nil` and one input per step; its return value
is not an output. The emitting function can send zero, one or several
values per step, including `nil` and `false`. Its two-argument call returns
its first argument. The runtime does not call the zero-argument reducer
clause to initialize an accumulator.

Construction reads through the first emitted value, or through completion
if there is none. Forcing the result realizes chunks of up to 32 outputs
with one output of lookahead, regardless of the input's chunk boundaries.
Repeated reads use the same memo. On exhaustion or `reduced`, the reducer's
one-argument clause runs once with `nil`. It can emit final values, even
on an empty input.

The native binary form accepts one strict list, vector, map entry, map,
queue or `nil`. A map supplies its real entries. Lazy inputs and multiple
sources remain unsupported here. The emitting function is valid only
while its producer has a callback on the VM stack. The session accepts
at most 1024 producers and 262144 emissions, including lookahead and
outputs discarded after errors. If an active callback fails, native
Parenox retains completed chunks but cannot resume that producer. The
pinned JVM can resume an iterator after a step failure or retry a failed
completion; the native runner does not replay a stateful transform.

## Reduction

The native `reduce` accepts lists, vectors, map entries and `nil`. Without
an initial value, it starts with the first item, or calls the reducer with zero
arguments if the input is empty. With an initial value and no items,
it returns that value unchanged. Each step runs the reducer on the
same VM stack, under the same depth and time limits.

`reduced` wraps a value; `ensure-reduced` leaves an existing wrapper
unchanged. `reduced?` tests for a wrapper and `unreduced` removes one
layer. A wrapper returned by a two-argument step ends the reduction and
loses one layer. An initial value, a singleton input without an initial
value, or a result from the zero-argument call is not unwrapped.
Maps, sets, strings and arbitrary seqable objects are not supported here.

`reduce-kv` requires an initial value and accepts maps, vectors and
`nil`. It calls the reducer with the accumulator, key and value.
Vector keys are zero-based indices. Empty input returns the initial
value; a `reduced` step ends the fold without calling later items.

`every?` accepts lists, vectors, map entries, maps and `nil`. It
calls the predicate left to right and stops at the first false or
`nil` result. An empty input returns true without calling the predicate.
A map passes actual entries, not vectors, to the predicate.

`identity` is a first-class function of one argument. It returns
that value unchanged, including an unforced lazy sequence.
Arguments are evaluated before arity is checked.

`complement` captures the predicate value. The returned function calls
it with the original arguments, then negates its Clojure truthiness.
Wrapping does not call the predicate. It must be a supported callable
when invoked, and its reads of Vars still see their current values.
Calls with more than two arguments use the same `apply` path as a
Clojure function.

`apply` evaluates its arguments before spreading the final list,
vector, map entry or `nil`. It forwards fixed arguments first.
The resulting call uses the ordinary VM dispatcher and does not
reenter the Rust stack. A lazy map tail is supported for compiled
functions, not for built-ins. A function with only fixed clauses
realizes the entire tail before the call or arity error. For a function
with a variadic clause, the dispatcher examines only the prefix needed
by the pinned JVM's bounded argument count. Chunked inputs still
realize a whole chunk when touched.

An exact fixed overload takes precedence. Otherwise, a valid variadic
call binds its required arguments and passes through the unconsumed
tail. Surplus explicit arguments precede that tail without realizing
it. The original sequence and these views use the same memo. A variadic
call with no rest arguments still binds `nil`.

## Maps and metadata

`map?` is true for native persistent maps, not for transients or map
entries. `first`, `second`, `seq`, `rest`, `next` and `nnext` read a
map in storage order and expose actual `MapEntry` values, including
entries with a `nil` key or value. A map's sequence has no map metadata;
the empty tail is `nil` for `seq` and `next`, and an empty list for
`rest`.

`find` returns a map entry, not a vector, and distinguishes an absent
key from a present `nil`. `key` and `val` read entries. Entries can also
be printed, compared and unpacked like vectors. `empty` and `into`
work on supported persistent collections; `into` does not accept a
transducer. `record?` is false for native values: records are not
represented by this runtime.

`meta` and `with-meta` support persistent map metadata. Plain map
updates, `empty` and `into` preserve it, and `with-meta` with `nil`
clears it. Metadata does not change equality or ordinary printing.

## Persistent sets

`#{...}` creates a set distinct from a list or vector. The shared
reader rejects repeated literal forms, including inside a quote.
If different expressions produce equal values, the runtime rejects the
set after evaluating all of its elements. Native evaluation visits set
expressions in source order; the JVM can visit them in hash order.

`(conj s x ...)` adds values to a new set without changing `s`. Adding
an equal value keeps the existing member. `(contains? s x)` returns a
boolean: `nil` and `false` can both be present. Set equality ignores
insertion order and uses the same value comparison as membership. For
example, an equal vector and list are one member, not two. The native
printer uses the stored order; it is not the JVM's hash iteration order.

Sets hold at most 256 portable scalar or strict collection values,
including nested sets. Lazy sequences and opaque objects such as
closures and mutable handles cannot be members. Lookup is limited to
`contains?`; set invocation, metadata and sequence traversal are not
supported in this slice.

## Persistent queues

`clojure.lang.PersistentQueue/EMPTY` is a truthy empty queue. `conj`
adds items at the back, `peek` reads the front, and `pop` removes it
without changing earlier versions. An empty queue has no front item;
popping it returns an empty queue. Native `peek` and `pop` accept queues
and `nil`.

`into` takes a queue as a source or destination. When adding a batch
to a queue, it keeps the source's iteration order, including `nil`
and map entries. Queues support `empty`, `empty?`, `count`, `first`,
`second`, `seq`, `next` and `nnext`. A nonempty `seq` is an unchunked
list view, not a queue. Queue equality uses its ordered values and
ignores metadata. A queue preserves map metadata across `conj`,
`pop`, `empty` and `into`; the sequence does not inherit it.

The native implementation shares an immutable array with its sequence
views. Popping or taking a tail advances an offset; appending copies
the visible items once per batch. For output, print `(seq queue)`.
Printing the queue object itself is unsupported.

## Transient maps

`transient` creates an editable map from a native persistent map without
changing the original. `assoc!` changes the map shared by all aliases
and returns a handle to it. It accepts multiple pairs; a final key without
a value gets `nil`. Use `get` and `count` while the map is live.
`persistent!` returns a persistent map and invalidates every alias to
that transient. Reading, updating or freezing an invalidated handle
reports an error. The cooperative deadline is checked before each call
that changes state; a single call is not interrupted partway through.
The transient hides metadata while editable; the persistent map
recovers it, matching Clojure 1.13.0-alpha11.

The evaluator owns up to 1024 slots per session. Freezing a map lets the
session reuse its slot with a new generation; abandoned maps keep their
slots until the session ends. Handles store an ID, not an owning
reference to map contents. The same scalar-key, eight-entry and value
depth limits as for persistent maps apply. Transient vectors, sets,
promotion to larger maps and `get-in` through a transient are not
supported.

## Volatile cells

`(volatile! value)` allocates a cell. `deref` and `@cell` read it
without forcing the value. `(vreset! cell value)` replaces and returns
the value, including `nil` or `false`. Aliases share updates and compare
by cell identity. These three functions can be passed as values.

`(vswap! cell-expr f args...)` is a macro, not a function value. It
evaluates `cell-expr` once for the destination, evaluates `f`, reads
the cell produced by a second evaluation of `cell-expr`, then evaluates
the extra arguments. It calls `f` with the snapshot and those arguments
and writes and returns the result. A failed callback skips the final
write but does not undo earlier side effects. The callback uses ordinary
VM dispatch and its existing frame and time limits. Compiled bodies
reject a malformed swap before execution. Interpreted forms that are
validated on demand can run earlier expressions before reaching that
error.

Cells are session-owned, with at most 1024 allocations per session. A
handle does not own its cell, so a cell can hold a collection or closure
that refers back to it without an owning cycle. There is no reclamation
before the session ends. Printing a cell and using timed `deref` are
unsupported; native `deref` in this slice reads volatile cells only.

## JVM class values

The native runner recognizes `java.lang.Object`, `Class`, `Long`,
`Boolean` and `String`, with or without the `java.lang.` prefix, and
the qualified `clojure.lang.IEditableCollection`,
`clojure.lang.MapEntry` and `clojure.lang.PersistentQueue`.
Ordinary bindings take precedence over these names. Class values
can be passed to functions, compared, and given to `instance?`.

A native vector or map matches `IEditableCollection`, as its JVM
counterpart does. A list or sequence view does not, and `nil` never
matches any class. Only maps support transient operations in this subset.
`(clojure.lang.MapEntry. key value)` constructs a native entry, not
an arbitrary JVM object. A native queue matches `PersistentQueue`
but not `IEditableCollection`; its sequence matches neither.
`PersistentQueue/EMPTY` is an exact adapter for the qualified field,
not general JVM field access. The native runner does not load other
classes or invoke arbitrary Java constructors or methods. Select the
JVM backend for those operations.

## Verification and limits

Run the [closure fixture](../../tests/fixtures/native-closures.clj) on both
backends:

```sh
parenox run --backend parenox tests/fixtures/native-closures.clj
clojure -M tests/fixtures/native-closures.clj
just own-run-smoke
```

The JVM comparison uses Clojure 1.13.0-alpha11. The native test clears the
environment and puts an empty directory on `PATH`. The two runs check the
same stdout, stderr and status. They exercise escaping captures, shadowing,
passed functions, recursive calls, late Var reads, and evaluation order.
The error tests cover arity, non-tail `recur`, original source locations,
unsupported Java calls and bounded recursion and capture depth.

Each clause can have up to 20 required parameters and an optional
`& rest` parameter. A function can have at most one variadic
clause. Fixed arities must be distinct and cannot exceed the number of
required parameters in the variadic clause. A nonempty rest uses the
native immutable sequence representation, not a JVM `ArraySeq`.
Destructuring beyond these flat vector forms, pre/post conditions, and
arbitrary macro evaluation remain unsupported. Errors retain their
source position. Script-level loops still use the script evaluator.

## Local projects

The [multi-file fixture](../../tests/fixtures/native-project) is an
entry script and two separate sources. Run it with an explicit source root:

```sh
parenox run --backend parenox --project tests/fixtures/native-project \
  --src-path src main.clj
just own-run-smoke
```

The same fixture also has a project manifest. Select its `:dev` alias to
add a source path and a local dependency with its own local dependency:

```sh
parenox run --backend parenox --project tests/fixtures/native-project \
  --alias dev deps-main.clj
```

The CLI automatically resolves those roots from the project's `deps.edn`
and passes them to the engine. It does not evaluate the manifest or
invoke tools.deps.

In `ns`, each `:require` entry can be `namespace`, `[namespace]`, or
`[namespace :as alias]`. The first two forms load the namespace without
adding an alias; call its functions and macros by their full names. With
`:as`, Parenox resolves aliases inside the declaring namespace, including
in compiled functions and `::alias/keyword` literals. A compiled function
keeps the resolved namespace name, not an alias from whichever file calls
it. The [unaliased import fixture](../../crates/parenox-runtime/tests/fixtures/bare_require/run.clj)
uses both forms and prints the dependency's load effect only once. An
optional docstring immediately after the namespace name is accepted as
inert text; Parenox does not expose it as metadata. Namespace attribute
maps and extra or misplaced strings are not supported.

A namespace can use `(:refer-clojure :exclude [name ...])` to omit core
symbols from its unqualified lookup, including built-in macros. Qualified
`clojure.core/name`, local definitions and lexical bindings still work.
As on the pinned JVM, the clause does not remove existing references when
revisiting a namespace. Special forms and the bootstrap `ns` name remain
available; `:only` and `:rename` are not supported.

Relative roots are relative to the project. Dots in a namespace name
become directory separators and hyphens become underscores. Look for
`.clj` in root order, then `.cljc` in the same order. A `.cljc` library
uses the `:clj` reader branch. The loaded file must start with its matching
`ns` declaration and may not switch namespaces during evaluation.

Use source roots you trust. Paths that resolve outside a root are
rejected, but running source code is not isolation. The loader runs
each namespace once per run and reports missing resources and
cycles at the relevant `:require`. Dependencies share the run's
deadline. An error in a loaded function points to that function's file.
Already executed effects are not rolled back. The pinned JVM fixture
checks the same successful stdout, stderr and status, including a
dependency reached through two paths that prints just once.

Explicit `--src-path` roots replace the manifest and cannot be combined
with `--alias`. Without a manifest or explicit roots, standalone scripts
still run. The CLI can [fetch supported Maven source JARs](native-archives.md)
before running. It never fetches Git dependencies or switches to the JVM.
Other `ns` clauses, other libspec options and dynamic `require` are unsupported.

## Local source JARs

A source root can also be a local `.jar`, listed by `--src-path` or a
`:local/root` dependency. The archive is a leaf: the runner does not
resolve additional libraries from its POM or manifest.
Directory and archive roots share the same order: look for `.clj` in
every root before trying `.cljc`. Read only the matching source entry.
The loader never extracts the archive or reads JVM class entries.

The loader opens a JAR when a lookup first reaches it and reuses that
handle for the run. Each source entry must be UTF-8 and at most 4 MiB
after decompression. An absent entry continues the search; an unreadable
archive or a corrupt, invalid or oversized source stops it. Errors in
loaded code use `library.jar!/namespace/file.clj` and the original source
position. Inside the namespace, `*file*` stays the resource name
`namespace/file.clj`.

The [published Medley probe](native-archives.md#published-artifact-probes)
records where namespace loading stops in the unmodified Maven artifact.

## Application entry point

The same loader can start a namespace and call its `-main`:

```sh
parenox run --backend parenox --project tests/fixtures/native-project \
  --alias dev --main demo.entry-point -- "two words" --flag
```

The [entry point](../../tests/fixtures/native-project/dev/demo/entry_point.cljc)
lives under an alias path. Its dependency calls reach two local libraries
through the same manifest as the script example. It receives arguments as
positional UTF-8 strings. During loading and the call,
`*command-line-args*` also contains the argument list, or `nil` for no
arguments. A variadic `-main` can receive all arguments with `[& args]`:
alias-provided arguments come before those from the command line.
In a loaded namespace, `*file*` is its resource name; during
the entry call it is `"NO_SOURCE_PATH"`. The return value does not set the
exit code. Loading and calling share one deadline.

The pinned JVM tests compare the same stdout and exit status, including
wrong arity. Runtime errors in the native version use the loaded source
file and position. `:gen-class`, Java interop and general macro expansion
remain unsupported.

At the source-JAR checkpoint, the pinned Clojure LSP checkout
(`1e93ac5`) and its `:dev` alias failed at `cli/deps.edn:2:27`:
`borkdude/dynaload` was a Maven coordinate. Cached direct artifacts
now have a [limited path](native-archives.md#maven-coordinates),
but this does not make the application runnable. Running
`--main clojure-lsp.main -- --help` with only `--src-path cli/src` gets to
the source. It now accepts `:refer-clojure :exclude [run!]` and the bare
`borkdude.dynaload` libspec. Declaration validation stops at `:gen-class`
in `cli/src/clojure_lsp/main.clj:14:4`, before loading dependencies.
Bypassing the manifest isolates a source-level gap; it does not make the
application runnable.
