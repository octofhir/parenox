# Editor syntax cache

Completion, selection expansion and the three formatting requests share
one lossless CST for the current open buffer. The cache keeps the green
tree, reader errors and the answer to whether Enter can safely use
recovered delimiters. It does not keep another source string or decoded
forms. The CST itself retains its tokens, including their text.

On a changed Clojure buffer, the checker can hand over the tree from its
analysis read. The editor verifies that the bytes still match. The
checker selects or rejects reader conditionals, but the formatter
preserves them, so files containing `#?` still get a separate lazy editor
parse. The same fallback applies to EDN, multiple syntax errors, and a
buffer opened over an already checked, identical file. Analysis
diagnostics are unchanged.

A successful edit replaces the buffer and drops its old tree. A stale
version or invalid edit batch changes neither. Closing the buffer drops the
cached tree. Selecting text in a closed project file does not retain a tree.

## Reproduce the timings

Run against the Clojure LSP checkout from `just pilot-fetch` (`1e93ac5`).
Set `PARENOX_LSP_BINARY` to an optimized Parenox binary. The same test can
drive the binaries before and after the cache change.

```sh
PARENOX_LSP_BINARY=target/release/parenox cargo test --locked --test lsp \
    clojure_lsp_pilot_syntax_latency -- --ignored --nocapture
```

The test opens 87,942 bytes of `lib/src/clojure_lsp/refactor/transform.clj`
as an unsaved overlay with a missing closing delimiter. It takes 40
first-Enter and 40 first-selection samples, plus 320 samples of each
request on an already queried buffer. The diagnostic update completes
before timing syntax requests. The benchmark reports edit round trips
separately, checks the edits and selections, hashes their payloads and
diagnostics for comparison, and checks that the real file stayed
unchanged.

## Repeated requests: the initial cache

On macOS arm64 with Rust 1.100.0, three alternating runs of each release
binary gave the following medians of the per-run percentiles. This
initial benchmark sent Enter as the first request on every revision.

| Request | Before p50 / p95 | After p50 / p95 |
|---|---:|---:|
| First Enter after an edit | 2,313 / 2,427 µs | 2,162 / 2,303 µs |
| Enter with a cached CST | 2,294 / 2,408 µs | 118 / 166 µs |
| Selection with a cached CST | 1,733 / 1,849 µs | 163 / 249 µs |

All six runs produced the same response hash. At this stage the first
request after a change still parsed the buffer separately.

## First request: reuse the checker's read

Using the initial cache as the baseline, four alternating pairs on the
same machine gave these medians of the per-run percentiles.

| Request | Before p50 / p95 | After p50 / p95 |
|---|---:|---:|
| First Enter | 4,187 / 5,343 µs | 1,294 / 2,260 µs |
| First selection | 3,254 / 4,100 µs | 511 / 1,239 µs |
| Edit through diagnostic completion | 8,821 / 10,410 µs | 8,771 / 10,047 µs |

System load varied. The first pair's median edit time was
3,690 → 3,306 µs, while later pairs were around 9 ms. These measurements
do not establish a change in edit time. First-Enter and first-selection
latencies fell in all four pairs; their responses and the published
diagnostics had identical hashes in all eight runs.

## Completion

Completion previously parsed the entire buffer to find the token under
the cursor, even when the editor already held the tree. It now takes
the same snapshot as formatting and selection. Candidate lookup and
replacement ranges are unchanged.

On the pinned checkout, the test completes `edit/to-top-or-subzip-top` in
`as->refer` at line 1887 of `refactor/transform.clj`. The real file stays
unchanged. The open buffer is truncated in that call and changes by one
character per revision. The test checks the exact UTF-16 replacement
range and compares hashes of completions and diagnostics across binaries.

```sh
PARENOX_LSP_BINARY=target/release/parenox cargo test --locked --release --test lsp \
    clojure_lsp_pilot_completion_latency -- --ignored --nocapture
```

Four alternating pairs on macOS arm64 with Rust 1.100.0 each took 80
first-completion and 80 repeated-completion samples. These are medians
of per-run percentiles.

| Request | Before p50 / p95 | After p50 / p95 |
|---|---:|---:|
| First completion after checking the edit | 2,134 / 3,382 µs | 189 / 278 µs |
| Repeated completion | 2,131 / 3,374 µs | 160 / 229 µs |

An isolated release parse of the same buffer had a median p50 of
1,464 µs in the baseline runs. All eight runs produced the same
completion and diagnostic hashes. The timings exclude the diagnostic
update that precedes the request.

## Keeping distinct line breaks

Whole-file and range formatting keep one separating space between a lone
carriage return and a separate line feed. Without it, trimming whitespace
can turn two lines into one CRLF, including when the carriage return
belongs to a Clojure character literal or a reader discard. Existing CRLF
sequences are not split.

The focused test replaces `\newline` with an equivalent literal in an
in-memory copy of `cli/src/clojure_lsp/main.clj` from the pinned checkout.
It checks that formatting preserves the literal, touches only the selected
line in range mode, and is idempotent in whole-file mode.

```sh
cargo test --locked -p parenox-formatter --test line_breaks -- --include-ignored
```

## Portable source from a published JAR

The bundled POM identifies `dev.weavejester:medley:1.9.0`. Its unchanged
`medley/core.cljc` formats to the same bytes from a file and from stdin.
The result is idempotent and preserves the CST structure and non-whitespace
tokens, including all 20 reader conditionals and both branches of each.
This checks source tooling, not native execution of Medley.

From the Parenox checkout, set `MEDLEY_JAR` to the local release archive:

```sh
cargo build --locked --bin parenox
bin="$PWD/target/debug/parenox"
tmp=$(mktemp -d)
mkdir -p "$tmp/original/medley"
unzip -p "$MEDLEY_JAR" medley/core.cljc > "$tmp/original/medley/core.cljc"
(
    set -e
    cd "$tmp" || exit 1
    file=original/medley/core.cljc
    "$bin" fmt "$file" > file.out
    "$bin" fmt --stdin-filename "$file" - < "$file" > stdin.out
    cmp file.out stdin.out
    "$bin" fmt --check --stdin-filename "$file" - < stdin.out
)
PARENOX_FORMAT_PILOT="$tmp/original" cargo test --locked --test formatter \
    pilot_formatting_is_lossless_and_idempotent -- --ignored
```

For lint, copy the file to `"$tmp/edited.cljc"`. Only in the `:cljs`
branch of `editable?` at line 42, wrap its body in `(if nil BODY false)`.
Enable `:constant-if-test` and select each branch mode:

```sh
"$bin" lint --format json "$tmp/edited.cljc"
for branch in clj cljs both; do
    printf '{:cljc-branches :%s :rules {:constant-if-test :warning}}\n' \
        "$branch" > "$tmp/$branch.edn"
    status=0
    "$bin" lint --format json --config "$tmp/$branch.edn" "$tmp/edited.cljc" || status=$?
    expected=1
    if [ "$branch" = clj ]; then expected=0; fi
    test "$status" -eq "$expected" || exit 1
done
```

The unchanged source has no findings. The edited copy also has none
with the default config or with `:clj` and the rule enabled. Both `:cljs`
and `:both` report the same single warning on `nil` at `42:16–19` and
exit 1. With `:both`, stdin gives the same JSON as the edited file.
