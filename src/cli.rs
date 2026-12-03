use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::extern_diff_cli::DiffOptions;

#[derive(Parser)]
#[command(
    about = "Clojure checker, linter, formatter, language server and runtime CLI",
    version
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Check Clojure files or a configured project.
    Check {
        #[command(flatten)]
        options: CheckOptions,
        /// Label the Clojure source read when '-' is the only input path.
        #[arg(long, value_name = "FILE")]
        stdin_filename: Option<PathBuf>,
        /// Accept analysis-coverage warnings and report incomplete checks.
        #[arg(long)]
        allow_incomplete: bool,
        /// Check recognized function and method bodies without a declared signature.
        #[arg(long)]
        check_unannotated: bool,
        /// Accept matching source type findings from this baseline file.
        #[arg(long, value_name = "FILE", conflicts_with = "emit_baseline")]
        baseline: Option<PathBuf>,
        /// Emit a JSON baseline of the current source type findings to stdout.
        #[arg(long, conflicts_with_all = ["format", "json"])]
        emit_baseline: bool,
    },
    /// Evaluate Clojure forms.
    Eval(EvalOptions),
    /// Run a Clojure script, namespace main or deps.edn alias.
    Run(RunOptions),
    /// Prepare project dependencies without running Clojure code.
    Deps {
        #[command(subcommand)]
        command: DepsCommand,
    },
    /// Run clojure.test namespaces on the project's JVM.
    Test(TestOptions),
    /// Send explicit requests to an existing local nREPL server.
    Nrepl(crate::nrepl::Options),
    /// Find a source var or local binding definition.
    Definition(DefinitionOptions),
    /// Check library bodies and validate the extern promises they ship.
    ValidateExterns(CheckOptions),
    /// Write checked public signatures and literal values as EDN to stdout.
    ExportExterns(CheckOptions),
    /// Propose named spec contracts, with source and inferred types, as EDN.
    ProposeContracts {
        #[command(flatten)]
        options: CheckOptions,
        /// Select a fully qualified spec keyword. Repeat to select multiple specs.
        #[arg(long = "spec", value_name = "KEYWORD")]
        specs: Vec<String>,
        /// Emit only the generated extern declarations.
        #[arg(long)]
        externs_only: bool,
    },
    /// Format Clojure and EDN files using parenox.edn.
    Fmt(FmtOptions),
    /// Run built-in source lint rules without running project code.
    Lint(LintOptions),
    /// Compare the public extern promises of two releases.
    DiffExterns(DiffOptions),
    /// Print the lossless syntax tree of a source file.
    Syntax {
        #[arg(value_name = "FILE")]
        path: String,
    },
    /// Serve editor diagnostics and navigation using LSP over stdio.
    Lsp(LspOptions),
    /// Measure repeated checks of a single source file.
    Bench {
        #[arg(value_name = "FILE")]
        path: String,
        #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..=1_000_000))]
        iterations: u32,
    },
}

#[derive(Subcommand)]
pub(crate) enum DepsCommand {
    /// Fetch supported source JARs from deps.edn into the local Maven cache.
    Fetch {
        /// Project directory containing deps.edn.
        #[arg(long, value_name = "DIR", default_value = ".")]
        project: PathBuf,
        /// Select a deps.edn alias. Repeat to combine aliases in order.
        #[arg(long = "alias", value_name = "NAME")]
        aliases: Vec<String>,
    },
}

#[derive(Args)]
pub(crate) struct JvmOptions {
    /// Project directory. JVM commands, Parenox run and --deps-paths read deps.edn here.
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub(crate) project: PathBuf,
    /// Select a deps.edn alias. Repeat to combine aliases in order.
    #[arg(long = "alias", value_name = "NAME")]
    pub(crate) aliases: Vec<String>,
    /// Clojure CLI executable (defaults to clojure).
    #[arg(long, value_name = "EXECUTABLE")]
    pub(crate) clojure: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct EvalOptions {
    #[command(flatten)]
    pub(crate) jvm: JvmOptions,
    #[command(flatten)]
    pub(crate) runtime: BackendOptions,
    /// Clojure source to evaluate. Repeat to evaluate in the same process.
    #[arg(
        long = "expr",
        value_name = "SOURCE",
        required = true,
        allow_hyphen_values = true
    )]
    pub(crate) expressions: Vec<String>,
    /// Terminate evaluation after this many milliseconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) timeout_ms: Option<u64>,
    /// Result format. Program output goes to stderr.
    #[arg(long, value_enum, default_value_t = RuntimeFormat::Text)]
    pub(crate) format: RuntimeFormat,
}

#[derive(Args)]
pub(crate) struct RunOptions {
    #[command(flatten)]
    pub(crate) jvm: JvmOptions,
    #[command(flatten)]
    pub(crate) runtime: BackendOptions,
    /// Invoke the namespace's -main.
    #[arg(long, value_name = "NAMESPACE", conflicts_with = "script")]
    pub(crate) main: Option<String>,
    /// Do not download missing dependencies with --backend parenox.
    #[arg(long)]
    pub(crate) offline: bool,
    /// Terminate execution if the run exceeds this many milliseconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) timeout_ms: Option<u64>,
    /// Script path relative to the project directory, or '-' for stdin with Parenox or JVM.
    #[arg(value_name = "SCRIPT")]
    pub(crate) script: Option<PathBuf>,
    /// Arguments passed to the program.
    #[arg(last = true, value_name = "ARGS")]
    pub(crate) args: Vec<OsString>,
}

#[derive(Args)]
pub(crate) struct BackendOptions {
    /// Clojure runtime to use.
    #[arg(long, value_enum, default_value_t = RuntimeBackend::Jvm)]
    pub(crate) backend: RuntimeBackend,
    /// External clojurust executable (defaults to cljrs).
    #[arg(long, value_name = "EXECUTABLE")]
    pub(crate) cljrs: Option<PathBuf>,
    /// Local source root for clojurust or Parenox run. Parenox also accepts source JARs.
    #[arg(long = "src-path", value_name = "DIR")]
    pub(crate) source_paths: Vec<PathBuf>,
    /// Use local source roots from deps.edn for clojurust, including selected alias paths.
    #[arg(long, conflicts_with = "source_paths")]
    pub(crate) deps_paths: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum RuntimeBackend {
    Jvm,
    Clojurust,
    Parenox,
}

#[derive(Args)]
pub(crate) struct TestOptions {
    #[command(flatten)]
    pub(crate) jvm: JvmOptions,
    #[command(flatten)]
    pub(crate) runtime: BackendOptions,
    /// Terminate execution if the tests exceed this many milliseconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) timeout_ms: Option<u64>,
    /// Test report format. JSON sends the runtime log to stderr.
    #[arg(long, value_enum, default_value_t = RuntimeFormat::Text)]
    pub(crate) format: RuntimeFormat,
    /// Run a test var. Repeat to select multiple vars. The JVM runs fixtures.
    #[arg(
        long = "var",
        value_name = "NAMESPACE/NAME",
        conflicts_with = "namespaces"
    )]
    pub(crate) vars: Vec<String>,
    /// Find conventional *_test namespaces in the selected runtime's source roots.
    #[arg(long, conflicts_with_all = ["namespaces", "vars"])]
    pub(crate) discover: bool,
    /// Namespaces to require and run with clojure.test.
    #[arg(value_name = "NAMESPACE", required_unless_present_any = ["vars", "discover"])]
    pub(crate) namespaces: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum RuntimeFormat {
    Text,
    Json,
}

#[derive(Args, Clone, Default)]
pub(crate) struct ProjectOptions {
    /// Source files or directories; defaults to parenox.edn or deps.edn paths.
    #[arg(value_name = "PATH")]
    pub(crate) paths: Vec<String>,
    /// Read project paths and externs from this EDN configuration.
    #[arg(long, value_name = "FILE")]
    pub(crate) config: Option<String>,
    /// Read source roots from this deps.edn file.
    #[arg(long, value_name = "FILE", conflicts_with = "paths")]
    pub(crate) deps: Option<String>,
    /// Select a local deps.edn alias. Repeat to combine aliases in order.
    #[arg(long = "alias", value_name = "NAME", conflicts_with = "paths")]
    pub(crate) aliases: Vec<String>,
    /// Use the source directories in a file produced by clojure -Spath.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["paths", "deps", "aliases"])]
    pub(crate) classpath: Option<String>,
}

#[derive(Args)]
pub(crate) struct DefinitionOptions {
    #[command(flatten)]
    pub(crate) project: ProjectOptions,
    /// Source file containing the reference.
    #[arg(long, value_name = "FILE")]
    pub(crate) file: String,
    /// Zero-based UTF-8 byte offset inside the reference.
    #[arg(long)]
    pub(crate) offset: usize,
}

#[derive(Args)]
pub(crate) struct CheckOptions {
    #[command(flatten)]
    pub(crate) project: ProjectOptions,
    /// Diagnostic format (stderr for pretty and for all export diagnostics).
    #[arg(long, value_enum, default_value_t = Format::Pretty)]
    format: Format,
    /// Shorthand for --format json.
    #[arg(long, conflicts_with = "format")]
    json: bool,
    /// Control ANSI color in pretty diagnostics.
    #[arg(long, value_enum, default_value_t = Color::Auto)]
    pub(crate) color: Color,
    /// Load an extern declaration file; repeat to load multiple files.
    #[arg(long, value_name = "FILE")]
    pub(crate) externs: Vec<String>,
    /// Load trusted dependencies separately from the externs being validated.
    #[arg(long, value_name = "FILE")]
    pub(crate) dependency_externs: Vec<String>,
}

impl CheckOptions {
    pub(crate) fn format(&self) -> Format {
        if self.json { Format::Json } else { self.format }
    }
}

#[derive(Args)]
pub(crate) struct LspOptions {
    #[command(flatten)]
    pub(crate) project: ProjectOptions,
    /// Check recognized function and method bodies without a declared signature in open buffers.
    #[arg(long)]
    pub(crate) check_unannotated: bool,
    /// Use a pinned compact EDN export for ClojureDocs requests and hover.
    #[arg(long, value_name = "FILE")]
    pub(crate) clojuredocs: Option<PathBuf>,
    /// Use cached ClojureDocs without downloading updates.
    #[arg(long)]
    pub(crate) clojuredocs_offline: bool,
    /// Publish built-in lint findings for open Clojure buffers.
    #[arg(long)]
    pub(crate) lint: bool,
    /// Enable lint diagnostics with settings from this explicit EDN file.
    #[arg(long, value_name = "FILE")]
    pub(crate) lint_config: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct FmtOptions {
    #[command(flatten)]
    pub(crate) project: ProjectOptions,
    /// Label the Clojure or EDN source read when '-' is the only input path.
    #[arg(long, value_name = "FILE", conflicts_with = "write")]
    pub(crate) stdin_filename: Option<PathBuf>,
    /// Exit 1 if formatting would change any file; do not write.
    #[arg(long)]
    pub(crate) check: bool,
    /// Update source files instead of printing one formatted file to stdout.
    #[arg(long, conflicts_with_all = ["check", "classpath"])]
    pub(crate) write: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
    Pretty,
    Plain,
    Json,
    Sarif,
}

#[derive(Args)]
pub(crate) struct LintOptions {
    /// Source files, directories or '-' for stdin; defaults to project paths.
    #[arg(value_name = "PATH")]
    pub(crate) paths: Vec<PathBuf>,
    /// Read source roots from this deps.edn file.
    #[arg(long, value_name = "FILE", conflicts_with = "paths")]
    pub(crate) deps: Option<PathBuf>,
    /// Include paths from a deps.edn alias. Repeat to combine aliases in order.
    #[arg(long = "alias", value_name = "NAME", conflicts_with = "paths")]
    pub(crate) aliases: Vec<String>,
    /// Use this filename for stdin diagnostics and dialect selection; do not open it.
    #[arg(long, value_name = "FILE")]
    pub(crate) stdin_filename: Option<PathBuf>,
    /// Read lint settings from an explicit EDN file. Lint config is never auto-loaded.
    #[arg(long, value_name = "FILE")]
    pub(crate) config: Option<PathBuf>,
    /// Read an explicit JVM source file to verify configured :function-calls. Repeat as needed.
    #[arg(long = "function-source", value_name = "FILE", requires = "config")]
    pub(crate) function_sources: Vec<PathBuf>,
    /// Finding output format.
    #[arg(long, value_enum, default_value_t = LintFormat::Plain)]
    pub(crate) format: LintFormat,
    /// Minimum finding level that makes lint exit with status 1.
    #[arg(long, value_enum, default_value_t = LintFailLevel::Warning)]
    pub(crate) fail_level: LintFailLevel,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum LintFailLevel {
    Warning,
    Error,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum LintFormat {
    Plain,
    Json,
    Sarif,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Color {
    Auto,
    Always,
    Never,
}
