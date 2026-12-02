//! Strict, offline resolution of source JARs described by literal Maven POMs.
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use roxmltree::{Document, Node, ParsingOptions};

use super::{maven_jar, valid_component};

pub const MAX_SOURCE_POM_BYTES: usize = 256 * 1024;
const MAX_POM_NODES: u32 = 8_192;
const MAVEN_NAMESPACE: &str = "http://maven.apache.org/POM/4.0.0";
const SCHEMA_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema-instance";

#[derive(Debug)]
pub struct CachedSourceJar {
    pub jar: PathBuf,
    /// Literal compile and runtime dependencies, in POM order.
    pub dependencies: Vec<(String, String)>,
}

/// Find the exact cached JAR and its sibling POM. This never runs Maven or
/// searches another repository; the caller decides how to traverse the graph.
pub fn cached_source_jar(
    repository: &Path,
    library: &str,
    version: &str,
) -> Result<CachedSourceJar, String> {
    let coordinate = format!("{library} {version}");
    let relative = source_artifact_path(library, version)?;
    let repo = repository.canonicalize().map_err(|error| {
        format!(
            "{coordinate}: Maven repository {}: {error}",
            repository.display()
        )
    })?;
    if !repo.is_dir() {
        return Err(format!(
            "{coordinate}: Maven repository {} is not a directory",
            repo.display()
        ));
    }
    let path = repo.join(relative);
    let jar = cached_file(&repo, &path, &coordinate, "JAR")?;
    let pom_path = path.with_extension("pom");
    let pom = cached_file(&repo, &pom_path, &coordinate, "POM")?;
    let read_error = |error| {
        format!(
            "{coordinate}: cached Maven POM {}: {error}",
            pom_path.display()
        )
    };
    let source = read_pom(&pom).map_err(read_error)?;
    let dependencies = source_pom_dependencies(&source, library, version).map_err(read_error)?;
    Ok(CachedSourceJar { jar, dependencies })
}

/// Return the standard local repository's relative JAR path for an exact release.
pub fn source_artifact_path(library: &str, version: &str) -> Result<PathBuf, String> {
    if !plain_library(library) || !fixed_release(version) {
        return Err(format!(
            "{library} {version}: expected a plain Maven library and fixed release version"
        ));
    }
    Ok(maven_jar(Path::new(""), library, version).expect("validated library and version"))
}

fn plain_library(name: &str) -> bool {
    name.split_once('/').is_some_and(|(group, artifact)| {
        group.split('.').all(valid_component) && valid_component(artifact)
    })
}

fn fixed_release(version: &str) -> bool {
    version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && valid_component(version)
        && !version.to_ascii_lowercase().contains("snapshot")
        && !timestamped_snapshot(version)
}

fn timestamped_snapshot(version: &str) -> bool {
    let Some((head, build)) = version.rsplit_once('-') else {
        return false;
    };
    let Some((_, timestamp)) = head.rsplit_once('-') else {
        return false;
    };
    let Some((date, time)) = timestamp.split_once('.') else {
        return false;
    };
    date.len() == 8
        && time.len() == 6
        && !build.is_empty()
        && date
            .bytes()
            .chain(time.bytes())
            .chain(build.bytes())
            .all(|byte| byte.is_ascii_digit())
}

fn cached_file(repo: &Path, path: &Path, coordinate: &str, kind: &str) -> Result<PathBuf, String> {
    let resolved = path.canonicalize().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            format!(
                "{coordinate}: missing cached Maven {kind} {}",
                path.display()
            )
        } else {
            format!(
                "{coordinate}: cached Maven {kind} {}: {error}",
                path.display()
            )
        }
    })?;
    if !resolved.starts_with(repo) {
        return Err(format!(
            "{coordinate}: cached Maven {kind} {} resolves outside the repository",
            path.display()
        ));
    }
    let info = fs::metadata(&resolved).map_err(|error| {
        format!(
            "{coordinate}: cached Maven {kind} {}: {error}",
            path.display()
        )
    })?;
    if !info.is_file() {
        return Err(format!(
            "{coordinate}: cached Maven {kind} {} is not a regular file",
            path.display()
        ));
    }
    Ok(resolved)
}

fn read_pom(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    if file.metadata().map_err(|error| error.to_string())?.len() > MAX_SOURCE_POM_BYTES as u64 {
        return Err(format!("POM exceeds {MAX_SOURCE_POM_BYTES} bytes"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_POM_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

pub(super) fn source_pom_dependencies(
    bytes: &[u8],
    library: &str,
    version: &str,
) -> Result<Vec<(String, String)>, String> {
    if bytes.len() > MAX_SOURCE_POM_BYTES {
        return Err(format!("POM exceeds {MAX_SOURCE_POM_BYTES} bytes"));
    }
    let source =
        std::str::from_utf8(bytes).map_err(|error| format!("POM is not UTF-8: {error}"))?;
    pom_dependencies(source, library, version)
}

type Element<'a, 'input> = Node<'a, 'input>;

fn pom_dependencies(
    source: &str,
    library: &str,
    version: &str,
) -> Result<Vec<(String, String)>, String> {
    let xml = Document::parse_with_options(
        source,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_POM_NODES,
            ..ParsingOptions::default()
        },
    )
    .map_err(|error| format!("invalid POM XML: {error}"))?;
    let project = xml.root_element();
    let name = project.tag_name();
    if name.name() != "project" || !matches!(name.namespace(), None | Some(MAVEN_NAMESPACE)) {
        return Err("expected a Maven <project> element".into());
    }
    project_fields(project)?;
    validate_dependency_management(project)?;
    if required(project, "modelVersion")? != "4.0.0" {
        return Err("only POM model version 4.0.0 is supported".into());
    }
    let actual_library = library_name(project)?;
    let actual_version = required(project, "version")?;
    if actual_library != library || actual_version != version {
        return Err(format!(
            "POM coordinates do not match {library} {version}; found {actual_library} {actual_version}"
        ));
    }
    if field(project, "packaging")?.is_some_and(|value| value != "jar") {
        return Err("only JAR POM packaging is supported".into());
    }
    let Some(dependencies) = child(project, "dependencies")? else {
        return Ok(Vec::new());
    };
    ensure_container(dependencies)?;
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for dependency in dependencies.children().filter(Node::is_element) {
        if !element_named(dependency, dependencies, "dependency") {
            return Err("expected <dependency> inside POM <dependencies>".into());
        }
        ensure_container(dependency)?;
        let scope = field(dependency, "scope")?.unwrap_or("compile");
        // A consumer does not inherit these dependencies from an archive.
        if matches!(scope, "provided" | "test") {
            continue;
        }
        if !matches!(scope, "compile" | "runtime") {
            return Err(format!("unsupported Maven dependency scope {scope}"));
        }
        dependency_fields(dependency)?;
        if field(dependency, "type")?.is_some_and(|value| value != "jar") {
            return Err("only JAR Maven dependency types are supported".into());
        }
        let name = library_name(dependency)?;
        let dependency_version = required(dependency, "version")?;
        if !plain_library(&name) || !fixed_release(dependency_version) {
            return Err(format!(
                "expected a plain Maven library and fixed release version, found {name} {dependency_version}"
            ));
        }
        if !seen.insert(name.clone()) {
            return Err(format!("duplicate Maven dependency {name}"));
        }
        result.push((name, dependency_version.into()));
    }
    Ok(result)
}

fn project_fields(project: Element<'_, '_>) -> Result<(), String> {
    reject_container_text(project)?;
    if project.attributes().any(|attr| {
        attr.namespace() != Some(SCHEMA_NAMESPACE)
            || !matches!(attr.name(), "schemaLocation" | "noNamespaceSchemaLocation")
    }) {
        return Err("unsupported POM project attributes".into());
    }
    let namespace = project.tag_name().namespace();
    for node in project.children().filter(Node::is_element) {
        let tag = node.tag_name();
        if tag.namespace() != namespace {
            return Err(format!("unsupported POM project element {}", tag.name()));
        }
        match tag.name() {
            "modelVersion" | "groupId" | "artifactId" | "version" | "packaging" | "dependencies"
            | "dependencyManagement"
            // Publishing/build metadata does not alter this literal runtime graph.
            | "name" | "description" | "url" | "inceptionYear" | "organization" | "licenses"
            | "developers" | "contributors" | "mailingLists" | "issueManagement" | "ciManagement"
            | "scm" | "repositories" | "pluginRepositories" | "build" | "reporting" => {}
            unsupported => return Err(format!("unsupported POM project element <{unsupported}>")),
        }
    }
    Ok(())
}

fn validate_dependency_management(project: Element<'_, '_>) -> Result<(), String> {
    let Some(management) = child(project, "dependencyManagement")? else {
        return Ok(());
    };
    // Leiningen emits an empty container even without managed dependencies.
    ensure_container(management)?;
    let mut elements = management.children().filter(Node::is_element);
    if let Some(dependencies) = elements.next() {
        if !element_named(dependencies, management, "dependencies") || elements.next().is_some() {
            return Err("unsupported POM project element <dependencyManagement>".into());
        }
        ensure_container(dependencies)?;
        if dependencies.children().any(|child| child.is_element()) {
            return Err("unsupported POM project element <dependencyManagement>".into());
        }
    }
    Ok(())
}

fn dependency_fields(dependency: Element<'_, '_>) -> Result<(), String> {
    let namespace = dependency.tag_name().namespace();
    for child in dependency.children().filter(Node::is_element) {
        let tag = child.tag_name();
        if tag.namespace() != namespace
            || !matches!(
                tag.name(),
                "groupId" | "artifactId" | "version" | "type" | "scope"
            )
        {
            return Err(format!(
                "unsupported Maven dependency modifier <{}>",
                tag.name()
            ));
        }
    }
    Ok(())
}

fn library_name(node: Element<'_, '_>) -> Result<String, String> {
    Ok(format!(
        "{}/{}",
        required(node, "groupId")?,
        required(node, "artifactId")?
    ))
}

fn element_named(node: Element<'_, '_>, parent: Element<'_, '_>, name: &str) -> bool {
    node.has_tag_name(name) && node.tag_name().namespace() == parent.tag_name().namespace()
}

fn allow_attribute_free(node: Element<'_, '_>) -> Result<(), String> {
    if node.attributes().len() != 0 {
        return Err(format!(
            "unexpected POM attributes on <{}>",
            node.tag_name().name()
        ));
    }
    Ok(())
}

fn ensure_container(node: Element<'_, '_>) -> Result<(), String> {
    allow_attribute_free(node)?;
    reject_container_text(node)
}

fn reject_container_text(node: Element<'_, '_>) -> Result<(), String> {
    if node
        .children()
        .any(|child| child.is_text() && child.text().is_some_and(|text| !text.trim().is_empty()))
    {
        return Err(format!(
            "unexpected POM text inside <{}>",
            node.tag_name().name()
        ));
    }
    Ok(())
}

fn child<'a, 'input>(
    node: Element<'a, 'input>,
    name: &str,
) -> Result<Option<Element<'a, 'input>>, String> {
    let mut matches = node
        .children()
        .filter(|child| element_named(*child, node, name));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(format!("duplicate POM <{name}> element"));
    }
    Ok(first)
}

fn field<'a>(parent: Element<'a, '_>, name: &str) -> Result<Option<&'a str>, String> {
    let Some(node) = child(parent, name)? else {
        return Ok(None);
    };
    allow_attribute_free(node)?;
    let mut text = node.children().filter(|child| !child.is_comment());
    if let Some(node) = text.next()
        && node.is_text()
        && text.next().is_none()
        && let Some(value) = node.text().map(str::trim).filter(|text| !text.is_empty())
    {
        return Ok(Some(value));
    }
    Err(format!("expected a literal POM <{name}> value"))
}

fn required<'a>(node: Element<'a, '_>, name: &str) -> Result<&'a str, String> {
    field(node, name)?.ok_or_else(|| format!("missing POM <{name}> element"))
}
