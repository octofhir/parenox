# Local source archives in the native runner

The native runner can load Clojure source from an explicit local JAR.
Use `:local/root` in `deps.edn` or add the JAR with `--src-path`.
Directories and archives share one search order: look for `.clj`
across the roots, then look for `.cljc` and select its `:clj` branch.

Parenox reads the selected entry as UTF-8, up to 4 MiB, without
extracting it. Errors in that code report the archive, entry and
source position. It does not open compiled classes. A `:local/root`
JAR is a leaf: the runner does not use its embedded POM. Declare its
other local dependencies separately in the project manifest.

## Maven coordinates

The same native runner now accepts this ordinary `deps.edn`:

```edn
{:deps {org.clojure/clojure {:mvn/version "1.13.0-alpha11"}
        dev.chrisodonnell/pliers {:mvn/version "0.1.0"}}}
```

For Pliers it opens the JAR and sibling POM under
`dev/chrisodonnell/pliers/0.1.0` in the Maven cache. The default cache is
`~/.m2/repository`; a project's top-level `:mvn/local-repo` can override it.
The native runner downloads a missing pair itself; `--offline` disables
that. It does not invoke an external tool.
The [published POM](https://repo.clojars.org/dev/chrisodonnell/pliers/0.1.0/pliers-0.1.0.pom)
has SHA-256 `9597be7edb88af54b1aac538231b973d69784cb63d44a85968eb277d0814fb27`.
Its only runtime dependency is older Clojure, supplied by the built-in
runtime's supported core subset.

```sh
parenox deps fetch
parenox run --backend parenox --offline probe.clj
```

The first command prepares the cache from `deps.edn`. Like native
`run`, it only fetches on a cache miss. It validates the POM coordinates
and supported dependencies, and requires Clojure namespace source
in a downloaded JAR before installing it. A cache hit checks the POM
and that both files exist; the runtime opens a cached JAR when it needs
to load a namespace.
Both files come from the same HTTPS repository. Fetching does not load or
evaluate source or run Maven. It does not check remote checksums or signatures;
use repositories you trust.

Concurrent installers for the same release wait up to two seconds for the
cache lock or reuse the completed pair if both files match their verified
bytes. They never overwrite a different file or reuse a partial pair. If a
process died before completing the pair, a leftover `.parenox-install`
causes a timeout rather than being removed by another writer.

```sh
just native-pliers-fetch-smoke /path/to/seeded/jvm/repository
```

This tests both `deps fetch` and native `run --alias app` with Pliers
absent from a temporary cache. It then checks a warm run with unreachable
repositories and compares both the script and alias with the pinned JVM.
The reference cache is used only to seed the pinned JVM artifacts.

```sh
just native-pliers-maven-smoke /path/to/populated/repository
```

The smoke test uses the same cache and script for native Parenox and
Clojure/JVM `1.13.0-alpha11`. Both remote repositories point to an empty
local directory. In addition to Pliers, a fresh JVM cache needs the JAR/POM
pairs for Clojure `1.13.0-alpha11`, `spec.alpha` `0.6.249` and
`core.specs.alpha` `0.6.148-alpha12`, plus the `pom.contrib` POMs at
`1.4.0` and `1.4.5`. The native runner never opens the core JAR.

This is not Maven resolution in general. It accepts fixed non-snapshot
versions and flat POMs with no compile/runtime dependency except Clojure
at the pin or an older stable 1.x release. It rejects missing cache files
when offline, parent POMs, profiles, nonempty dependency management and
other transitive dependencies. Empty dependency management blocks emitted
by Leiningen are accepted. Dependencies scoped to `provided` or `test`
are not inherited by consumers. POMs use a bounded XML parser with DTDs
disabled, rather than an ad hoc text scan; nothing in the POM is executed.

## Published package parity

[Pliers 0.1.0](https://clojars.org/dev.chrisodonnell/pliers/versions/0.1.0)
has one source namespace containing four macros built from Clojure
list construction, with no Java interop. Download the
[published JAR](https://repo.clojars.org/dev/chrisodonnell/pliers/0.1.0/pliers-0.1.0.jar)
and verify its SHA-256:
`8339a8e6d01881349efd71e2f289556519122c6aeec63a8940d6293e8a2a7ddb`.

```sh
just native-pliers-smoke /path/to/pliers-0.1.0.jar
```

The [script](../../tests/fixtures/native-pliers.clj) supplies the
unmodified JAR through `:local/root` on both backends. It exercises
all four public macros, including `->` and `->>` in compiled function
bodies. Its effectful arguments show which expressions run once or
twice; a quoted call stays data. The test compares byte-for-byte
stdout, stderr and exit 0 with Clojure/JVM `1.13.0-alpha11`. It
also checks that a wrong-arity call exits 1 on both backends. The
native process has an empty executable search path and no Java
environment variables.

```sh
just native-pliers-alias-smoke /path/to/populated/repository
```

The [alias program](../../tests/fixtures/native-pliers-alias.clj)
uses the same four macros and prints its positional arguments,
`*command-line-args*` and `*file*`. The test covers defaults alone,
defaults followed by CLI arguments (including an empty string),
and too few arguments. A second entry point uses `[& args]` and checks
that rest is nil without arguments and a sequence otherwise. The tested Clojure CLI `1.12.7.1681` drops empty
strings inside `:main-opts`; Parenox preserves them.

The same smoke also uses a small application that imports the published
JAR. A string passed to `+` is a checker error, and an unused Java import
is a lint warning. The test checks the repaired source in a `serve`
session before saving it, then verifies that `fmt --write` and
`fmt --check` agree. Running the alias with an empty executable search path prints
`[("preset" "from CLI") 42]`, matching the pinned JVM with status 0.

## Published artifact probes

[Medley 1.9.0](https://clojars.org/dev.weavejester/medley/versions/1.9.0)
uses an empty dependency management block and declares ClojureScript as
`provided`. To reproduce the source loading boundary using an ordinary
`dev.weavejester/medley {:mvn/version "1.9.0"}` coordinate, seed a disposable
Maven cache with the pinned JVM artifacts and the published Medley JAR/POM:

- JAR SHA-256: `78d9598cd6eec467a54c464b2fb8020bcc5120ad484aa795f7f0aa7b3b183e13`
- POM SHA-256: `9c0c57560ea60737e85e185c9245ac7478fe47fa716002680413591b778affe5`

```sh
PARENOX_MEDLEY_MAVEN_CACHE=/path/to/cache \
  cargo test --locked --test native_archive published_cached_medley_maven -- --ignored
```

JVM Clojure `1.13.0-alpha11` prints `2` from `find-first` and exits 0.
Native Parenox resolves the same Maven coordinate and compiles
`dedupe-by`, including its call to `sequence` with a transducer. It
stops in `drop-upto` with
`medley/core.cljc:447:11: Unsupported function or macro: drop-while`
and exits 1 with empty stdout. This is a namespace loading probe,
not a successful native run of Medley. The local JAR probe also checks
that running the script twice gives the same diagnostic and leaves the
archive unchanged:

```sh
just native-medley-archive-smoke /path/to/medley-1.9.0.jar
```

[borkdude/dynaload 0.3.5](https://clojars.org/borkdude/dynaload/versions/0.3.5)
is one of the dependencies declared by the pinned Clojure LSP project.
Download the [published JAR](https://repo.clojars.org/borkdude/dynaload/0.3.5/dynaload-0.3.5.jar)
to a local temporary directory. The tested JAR had SHA-256
`0887c0cdb9afcecd7c496ea258a32e43aa72e766f3f0632e1bd0f5245ca8c24c`.

```sh
just native-archive-smoke /path/to/dynaload-0.3.5.jar
```

The probe supplies the same JAR via `:local/root` to both backends.
Clojure/JVM `1.13.0-alpha11` calls the library and prints `42`.
The native runner reaches `borkdude/dynaload.cljc` inside the
unmodified JAR and rejects its unsupported macro body with exit 1.
This verifies source loading, not compatibility with dynaload.
