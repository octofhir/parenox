//! Download and install source artifacts for the native dependency graph.
mod http;

use std::path::Path;

use parenox_classpath::{CachedSourceJar, install_source_jar, source_artifact_path};

use crate::cli::DepsCommand;
use crate::config::{fetch_native_deps, validate_native_maven_dependencies};

pub(super) fn run(command: DepsCommand) -> Result<u8, String> {
    let DepsCommand::Fetch { project, aliases } = command;
    let mut fetched = 0;
    fetch_native_deps(
        &project.join("deps.edn"),
        &aliases,
        &mut |repo, repos, lib, version| {
            let artifact = download_source_jar(repo, repos, lib, version)?;
            fetched += 1;
            Ok(artifact)
        },
    )?;
    println!("Fetched {fetched} Maven artifact(s)");
    Ok(0)
}

/// Fetch an exact source artifact; the graph decides when the cache needs it.
pub(super) fn download_source_jar(
    repo: &Path,
    repos: &[String],
    lib: &str,
    version: &str,
) -> Result<CachedSourceJar, String> {
    let relative = source_artifact_path(lib, version)?;
    let (jar, pom) = http::fetch(repos, &relative)
        .map_err(|error| format!("Could not fetch {lib} {version}: {error}"))?;
    install_source_jar(repo, lib, version, &jar, &pom, |deps| {
        validate_native_maven_dependencies(lib, version, deps)
    })
}
