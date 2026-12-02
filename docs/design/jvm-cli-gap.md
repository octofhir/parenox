# What the pinned Clojure JAR provides

Parenox uses `org.clojure/clojure:1.13.0-alpha11` as its JVM reference.
This artifact is the Clojure/JVM implementation, not the Clojure CLI
distribution. It can start a Clojure program under Java when the
necessary JARs and paths are already on the classpath.

## What is actually in the archives

These counts come from the JAR entries in the local Maven cache, not
from a source checkout.

| Artifact | Bytes | `.class` entries | `.clj` entries |
|---|---:|---:|---:|
| `org.clojure/clojure:1.13.0-alpha11` | 4,318,091 | 3,703 | 49 |
| `org.clojure/spec.alpha:0.6.249` | 636,884 | 484 | 3 |
| `org.clojure/core.specs.alpha:0.6.148-alpha12` | 4,957 | 0 | 1 |

The core JAR's SHA-256 is
`8fa6f204adc5b218c76754c0ebeabf3d5de5b8ea267da999444917a86339780e`.
It includes the JVM launcher `clojure.main`, reader, compiler, runtime,
persistent collections and shaded ASM classes for emitting bytecode.
Source entries include `clojure.core`, `clojure.edn`, `clojure.test`,
`clojure.string`, `clojure.set`, `clojure.walk`, and JVM libraries
such as `clojure.java.io` and `clojure.java.process`. The archive has
no `.cljc` entries. Its manifest records Java 17 and has no
`Main-Class`; `java -jar` does not choose an entry point.

The core POM lists the other two rows as dependencies.
`spec.alpha` ships `clojure.spec.alpha`, its test tools and its
generator bridge. `core.specs.alpha` ships the source for checking
core macro arguments. With just the core JAR, even
`clojure.main --help` fails during initialization because
`clojure.spec.alpha` isn't available. With core and Spec, looking up
the version succeeds; macroexpanding `defn` still fails without
`clojure.core.specs.alpha`. The three JARs together pass both probes.

Parenox reads JAR source and class metadata for different purposes.
The native loader can run supported Clojure namespaces supplied as
source in JARs. The class-file reader supplies declarations for
analysis and the editor. Neither runs the JVM classes in the core
JAR. Even `clojure/core.clj` itself calls JVM implementation classes;
putting this JAR on native source roots does not add the JVM
implementation of core to Parenox.

## Two ways to start Clojure/JVM

`clojure.main` is the entry point once the classpath is ready. It can
load an init file with `-i`, evaluate expressions with `-e`, run
`-m ns`, read a script from disk, a classpath resource or stdin (`-`),
or start a REPL. `--report` selects error reporting. See the
[launcher reference](https://clojure.org/reference/repl_and_main).
This probe uses only the locally cached artifact and its two dependencies:

```sh
repo="${M2_REPOSITORY:-$HOME/.m2/repository}/org/clojure"
core="$repo/clojure/1.13.0-alpha11/clojure-1.13.0-alpha11.jar"
spec="$repo/spec.alpha/0.6.249/spec.alpha-0.6.249.jar"
core_specs="$repo/core.specs.alpha/0.6.148-alpha12/core.specs.alpha-0.6.148-alpha12.jar"
cp="$core:$spec:$core_specs"
java -cp "$cp" clojure.main --help
java -cp "$cp" clojure.main -e '(clojure-version)'
```

The last command prints `"1.13.0-alpha11"`. If the classpath also
includes the application and its dependencies, the same launcher can
run it, for example `java -cp "$cp:src" clojure.main -m demo.app`.
The launcher does not resolve `deps.edn` on its own.

The [Clojure CLI](https://clojure.org/reference/clojure_cli) is a
separate installed tool. It resolves paths and dependencies from
`deps.edn`, applies aliases and launches Java. `-M` selects
`clojure.main`; `-X` calls a function with a merged argument map;
`-T` selects a tool and its classpath. Those switches are not
`clojure.main` options. The local installation reported CLI
`1.12.7.1681` from `-Sdescribe` and supplied separate
`clojure-tools-1.12.7.1681.jar` and `exec.jar`.

The core JAR does contain `clojure.java.basis`, `clojure.repl.deps`
and `clojure.tools.deps.interop`. These let code inspect a basis or
ask the CLI to resolve new REPL libraries. The interop namespace
invokes the external `clojure -T` command; it does not bundle the
full resolver or install the CLI.

## What Parenox can do today

| Task | Parenox |
|---|---|
| Evaluate forms or run a script | `eval --expr` and `run` select JVM, clojurust or Parenox explicitly; JVM is the CLI default. `run -` reads a script from stdin on JVM or Parenox. The native evaluator is a subset. |
| Run a namespace main | `run --main ns` works on the JVM and natively. Native `-main` uses normal fixed or variadic arity selection and gets positional strings. |
| Run an existing `-M` alias | The JVM backend passes the alias to the installed CLI. Native `--alias` can run `:main-opts ["-m" "my.app" ...]` without an explicit entry point. The last alias supplying [`:main-opts`](https://clojure.org/reference/deps_edn#_main_opts) wins; command-line arguments follow the configured defaults. |
| Resolve dependencies | JVM execution delegates to the CLI. Native execution uses directories, local source archives and a bounded Maven subset. It can fetch missing JAR/POM pairs over HTTPS unless `--offline` is set. `deps fetch` can also prepare the cache without running code. Neither native path switches to Java. |
| Tests and interactive work | `test` uses the project's JVM or explicit clojurust runner. `nrepl` is a client for an existing server, not a local REPL. |
| Inspect source | `check`, `lint`, `fmt`, `syntax` and `lsp` do not execute the project. |

## What to build next

1. Add explicit initialization files with tests for order and failure.
   Keep them opt-in and separate from REPL startup.
2. Keep runtime coverage driven by unchanged packages. Probe which
   namespace forms, core operations and dependency rules block the
   next small package before targeting a large application's CLI.
   If a Java-only deployment needs to avoid the installed Clojure
   CLI, add an explicit JVM launcher accepting a precomputed
   classpath; do not make it an automatic fallback.

Do not treat `-X`, `-T`, dynamic dependency resolution, JVM interop
or a REPL as flag aliases. They need runtime or dependency semantics
beyond dispatching a script or a namespace entry point.
