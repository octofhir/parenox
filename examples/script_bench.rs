//! Compare complete native script launches with a supplied Babashka binary.
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
struct Options {
    #[arg(long, default_value = "target/release/parenox")]
    binary: PathBuf,
    #[arg(long)]
    babashka: PathBuf,
    #[arg(long, default_value_t = 50)]
    iterations: usize,
    #[arg(long, default_value_t = 512)]
    bindings: usize,
    #[arg(long, default_value_t = 10_000)]
    loop_iterations: i64,
}

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Result<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path =
            std::env::temp_dir().join(format!("parenox-script-bench-{}-{stamp}", process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn launch(
    executable: &Path,
    parenox: bool,
    root: &Path,
    script: &str,
    expected: &[u8],
) -> Result<u64> {
    let mut command = Command::new(executable);
    command
        .current_dir(root)
        .env_remove("BABASHKA_PRELOADS")
        .env_remove("BABASHKA_CLASSPATH")
        .env_remove("JAVA_HOME");
    if parenox {
        command.args(["run", "--backend", "parenox"]);
    }
    command.arg(script);
    if parenox {
        command.arg("--");
    }
    command.args(["two words", "-n"]);
    let start = Instant::now();
    let output = command.output()?;
    let elapsed = start.elapsed().as_micros() as u64;
    if !output.status.success() || output.stdout != expected || !output.stderr.is_empty() {
        return Err(format!(
            "{} {script}: expected successful output {expected:?}; got {output:?}",
            executable.display()
        )
        .into());
    }
    Ok(elapsed)
}

fn timings(mut samples: Vec<u64>) -> Value {
    samples.sort_unstable();
    let mid = samples.len() / 2;
    let median = if samples.len().is_multiple_of(2) {
        (samples[mid - 1] as f64 + samples[mid] as f64) / 2.0
    } else {
        samples[mid] as f64
    };
    json!({
        "p50_us": median,
        "p95_us": samples[(samples.len() * 95).div_ceil(100) - 1],
    })
}

fn main() -> Result<()> {
    let options = Options::parse();
    if options.iterations == 0 || options.bindings == 0 || options.loop_iterations <= 0 {
        return Err("Iterations, loop iterations and bindings must be positive".into());
    }
    let loop_iterations = i128::from(options.loop_iterations);
    let loop_total = i64::try_from(loop_iterations * (loop_iterations - 1) / 2)?;
    let parenox = options.binary.canonicalize()?;
    let babashka = options.babashka.canonicalize()?;
    let version = Command::new(&babashka).arg("--version").output()?;
    if !version.status.success() {
        return Err(format!("Could not read the Babashka version: {version:?}").into());
    }
    let workspace = Workspace::new()?;
    let root = &workspace.0;
    fs::write(
        root.join("hello.clj"),
        include_str!("../benchmarks/own-run/hello.clj"),
    )?;
    let mut bindings = String::from("(let [total 0\n");
    for _ in 0..options.bindings {
        writeln!(bindings, "      total (inc total)")?;
    }
    bindings.push_str("      ]\n  (prn [total (first *command-line-args*)]))\n");
    fs::write(root.join("bindings.clj"), bindings)?;
    fs::write(
        root.join("loop.clj"),
        format!(
            "(prn (loop [i 0 total 0]\n  (if (< i {loop_iterations}) (recur (inc i) (+ total i)) total)))\n"
        ),
    )?;
    let checksum = format!("[{} \"two words\"]\n", options.bindings);
    let loop_checksum = format!("{loop_total}\n");
    let mut results = Vec::new();
    for (script, expected) in [
        ("hello.clj", b"[42 \"two words\" 2]\n".as_slice()),
        ("bindings.clj", checksum.as_bytes()),
        ("loop.clj", loop_checksum.as_bytes()),
    ] {
        launch(&parenox, true, root, script, expected)?;
        launch(&babashka, false, root, script, expected)?;
        let mut own = Vec::with_capacity(options.iterations);
        let mut bb = Vec::with_capacity(options.iterations);
        for round in 0..options.iterations {
            let runs = [(&parenox, true, &mut own), (&babashka, false, &mut bb)];
            if round.is_multiple_of(2) {
                for (binary, builtin, samples) in runs {
                    samples.push(launch(binary, builtin, root, script, expected)?);
                }
            } else {
                for (binary, builtin, samples) in runs.into_iter().rev() {
                    samples.push(launch(binary, builtin, root, script, expected)?);
                }
            }
        }
        results.push(json!({"script": script, "parenox": timings(own), "babashka": timings(bb)}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "babashka_version": String::from_utf8_lossy(&version.stdout).trim(),
            "platform": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH},
            "iterations": options.iterations,
            "bindings": options.bindings,
            "loop_iterations": options.loop_iterations,
            "scope": "Fresh processes with warm filesystem caches; includes startup, reading, evaluation, output and exit. Each sample checks byte-identical stdout, empty stderr and exit 0.",
            "results": results,
        }))?
    );
    Ok(())
}
