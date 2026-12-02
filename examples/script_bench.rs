//! Compare native script startup and execution with a supplied Babashka binary.
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const READY: &[u8] = b":ready\n";
const MAX_BENCH_VECTOR_ITEMS: i64 = 100_000;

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
    /// Also exercise Parenox's cooperative deadline. A timeout invalidates the run.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    parenox_timeout_ms: Option<u64>,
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
    timeout_ms: Option<u64>,
) -> Result<Launch> {
    let mut command = Command::new(executable);
    command
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", root.join("empty"));
    if parenox {
        command.args(["run", "--backend", "parenox"]);
        if let Some(timeout) = timeout_ms {
            command.arg("--timeout-ms").arg(timeout.to_string());
        }
    }
    command.arg(script);
    if parenox {
        command.arg("--");
    }
    command
        .args(["two words", "-n"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let start = Instant::now();
    let mut child = command.spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let (ready, result, status, output, errors) = thread::scope(|scope| {
        let stderr = scope.spawn(move || {
            let mut errors = Vec::new();
            stderr.read_to_end(&mut errors)?;
            Ok::<_, std::io::Error>(errors)
        });
        let mut output = Vec::new();
        stdout.read_until(b'\n', &mut output)?;
        let ready = Instant::now();
        stdout.read_until(b'\n', &mut output)?;
        let result = Instant::now();
        stdout.read_to_end(&mut output)?;
        let status = child.wait()?;
        Ok::<_, std::io::Error>((ready, result, status, output, stderr.join().unwrap()?))
    })?;
    let total = start.elapsed();
    if !status.success() || output.strip_prefix(READY) != Some(expected) || !errors.is_empty() {
        return Err(format!(
            "{} {script}: expected :ready and {expected:?}; got {status}, stdout {output:?}, stderr {errors:?}",
            executable.display()
        )
        .into());
    }
    Ok(Launch {
        startup: (ready - start).as_micros() as u64,
        work: (result - ready).as_micros() as u64,
        total: total.as_micros() as u64,
    })
}

struct Launch {
    startup: u64,
    work: u64,
    total: u64,
}

fn phases(samples: &[Launch]) -> Value {
    json!({
        "startup_to_ready": timings(samples.iter().map(|sample| sample.startup).collect()),
        "ready_to_result": timings(samples.iter().map(|sample| sample.work).collect()),
        "total": timings(samples.iter().map(|sample| sample.total).collect()),
    })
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
    let total = loop_iterations * (loop_iterations - 1) / 2;
    let loop_total = i64::try_from(total)?;
    let closure_total = i64::try_from(total + 3 * loop_iterations)?;
    let multi_arity_total = i64::try_from(3 * total + 14 * loop_iterations)?;
    let if_let_total = i64::try_from(total + 2 * loop_iterations)?;
    let parenox = options.binary.canonicalize()?;
    let babashka = options.babashka.canonicalize()?;
    let version = Command::new(&babashka).arg("--version").output()?;
    if !version.status.success() {
        return Err(format!("Could not read the Babashka version: {version:?}").into());
    }
    let workspace = Workspace::new()?;
    let root = &workspace.0;
    fs::create_dir(root.join("empty"))?;
    fs::write(
        root.join("hello.clj"),
        concat!(
            "(prn :ready)\n",
            include_str!("../benchmarks/own-run/hello.clj")
        ),
    )?;
    let mut bindings = String::from("(prn :ready)\n(let [total 0\n");
    for _ in 0..options.bindings {
        writeln!(bindings, "      total (inc total)")?;
    }
    bindings.push_str("      ]\n  (prn [total (first *command-line-args*)]))\n");
    fs::write(root.join("bindings.clj"), bindings)?;
    let integer_loop = format!(
        "(loop [i 0 total 0]\n  (if (< i {loop_iterations}) (recur (inc i) (+ total i)) total))"
    );
    fs::write(
        root.join("loop.clj"),
        format!("(prn :ready)\n(prn {integer_loop})\n"),
    )?;
    fs::write(
        root.join("compiled-loop.clj"),
        format!("(let [sum (fn [] {integer_loop})]\n  (prn :ready)\n  (prn (sum)))\n"),
    )?;
    fs::write(
        root.join("closures.clj"),
        format!(
            "(prn :ready)\n\
             (let [make (fn [n] (fn [x] (+ n x)))\n\
                   add (make 3)\n\
                   sum (fn [i total]\n\
                         (if (< i {loop_iterations}) (recur (inc i) (+ total (add i))) total))]\n\
               (prn (sum 0 0)))\n"
        ),
    )?;
    fs::write(
        root.join("multi-arity.clj"),
        format!(
            r#"(prn :ready)
(let [offset 3
      add (fn ([x] (+ x offset))
            ([x y] (+ x y offset))
            ([x y & xs] (+ x y (count xs) offset)))
      sum (fn [i total]
            (if (< i {loop_iterations})
              (recur (inc i) (+ total (add i) (add i 2) (add i 2 :extra)))
              total))]
  (prn (sum 0 0)))
"#
        ),
    )?;
    fs::write(
        root.join("if-let.clj"),
        format!(
            r#"(let [sum (fn [n total]
            (if-let [[value & tail] (if (< 0 n) [n :item] nil)]
              (recur (- value 1) (+ total value (count tail)))
              total))]
  (prn :ready)
  (prn (sum {loop_iterations} 0)))
"#
        ),
    )?;
    fs::write(
        root.join("transient-map.clj"),
        format!(
            r#"(let [sum (fn []
            (loop [i 0 m (transient {{:sum 0}})]
              (if (< i {loop_iterations})
                (recur (inc i) (assoc! m :sum (+ (get m :sum) i)))
                (get (persistent! m) :sum))))]
  (prn :ready)
  (prn (sum)))
"#
        ),
    )?;
    let vector_items = options.loop_iterations.min(MAX_BENCH_VECTOR_ITEMS);
    let mut values = String::new();
    for i in 0..vector_items {
        write!(values, "{i} ")?;
    }
    fs::write(
        root.join("reduce.clj"),
        format!(
            "(let [inputs [{values}]\n      sum (fn [xs] (reduce (fn [acc n] (+ acc n)) 0 xs))]\n  (prn :ready)\n  (prn (sum inputs)))\n"
        ),
    )?;
    fs::write(
        root.join("next-traversal.clj"),
        format!(
            r#"(let [inputs [{values}]
      sum (fn [xs]
            (loop [remaining (seq xs) total 0]
              (if remaining
                (recur (next remaining) (+ total (first remaining)))
                total)))]
  (prn :ready)
  (prn (sum inputs)))
"#
        ),
    )?;
    let vector_checksum = format!("{}\n", vector_items * (vector_items - 1) / 2);
    let checksum = format!("[{} \"two words\"]\n", options.bindings);
    let loop_checksum = format!("{loop_total}\n");
    let closure_checksum = format!("{closure_total}\n");
    let multi_arity_checksum = format!("{multi_arity_total}\n");
    let if_let_checksum = format!("{if_let_total}\n");
    let mut results = Vec::new();
    for (script, expected) in [
        ("hello.clj", b"[42 \"two words\" 2]\n".as_slice()),
        ("bindings.clj", checksum.as_bytes()),
        ("loop.clj", loop_checksum.as_bytes()),
        ("compiled-loop.clj", loop_checksum.as_bytes()),
        ("closures.clj", closure_checksum.as_bytes()),
        ("multi-arity.clj", multi_arity_checksum.as_bytes()),
        ("reduce.clj", vector_checksum.as_bytes()),
        ("next-traversal.clj", vector_checksum.as_bytes()),
        ("if-let.clj", if_let_checksum.as_bytes()),
        ("transient-map.clj", loop_checksum.as_bytes()),
    ] {
        launch(
            &parenox,
            true,
            root,
            script,
            expected,
            options.parenox_timeout_ms,
        )?;
        launch(&babashka, false, root, script, expected, None)?;
        let mut own = Vec::with_capacity(options.iterations);
        let mut bb = Vec::with_capacity(options.iterations);
        for round in 0..options.iterations {
            let runs = [(&parenox, true, &mut own), (&babashka, false, &mut bb)];
            if round.is_multiple_of(2) {
                for (binary, builtin, samples) in runs {
                    samples.push(launch(
                        binary,
                        builtin,
                        root,
                        script,
                        expected,
                        options.parenox_timeout_ms,
                    )?);
                }
            } else {
                for (binary, builtin, samples) in runs.into_iter().rev() {
                    samples.push(launch(
                        binary,
                        builtin,
                        root,
                        script,
                        expected,
                        options.parenox_timeout_ms,
                    )?);
                }
            }
        }
        results.push(json!({"script": script, "parenox": phases(&own), "babashka": phases(&bb)}));
    }
    let mut report = json!({
            "babashka_version": String::from_utf8_lossy(&version.stdout).trim(),
            "platform": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH},
            "iterations": options.iterations,
            "bindings": options.bindings,
            "loop_iterations": options.loop_iterations,
            "reduce_items": vector_items,
            "traversal_items": vector_items,
            "scope": "Fresh processes with warm filesystem caches. Startup ends when the parent reads :ready; work ends when it reads the result line. Phases include any reading/compilation and pipe overhead within their boundaries. Each sample checks byte-identical stdout, empty stderr and exit 0.",
            "results": results,
    });
    if let Some(timeout) = options.parenox_timeout_ms {
        report["parenox_timeout_ms"] = json!(timeout);
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
