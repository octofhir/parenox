use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use parenox_classpath::cached_source_jar;

const LIBRARY: &str = "dev.example/ready";
const VERSION: &str = "1.2.3-RC1";

struct Cache {
    root: PathBuf,
    jar: PathBuf,
    pom: PathBuf,
}

impl Cache {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "parenox cached maven {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let directory = root.join("dev/example/ready").join(VERSION);
        fs::create_dir_all(&directory).unwrap();
        let jar = directory.join(format!("ready-{VERSION}.jar"));
        let pom = jar.with_extension("pom");
        Self { root, jar, pom }
    }

    fn put_jar(&self) {
        let file = fs::File::create(&self.jar).unwrap();
        zip::ZipWriter::new(file).finish().unwrap();
    }

    fn put_pom(&self, extra: &str) {
        fs::write(&self.pom, pom(extra)).unwrap();
    }

    fn error(&self) -> String {
        cached_source_jar(&self.root, LIBRARY, VERSION).unwrap_err()
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn pom(extra: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
      <project xmlns="http://maven.apache.org/POM/4.0.0"
               xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
               xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 http://maven.apache.org/xsd/maven-4.0.0.xsd">
        <modelVersion>4.0.0</modelVersion>
        <groupId>dev.example</groupId>
        <artifactId>ready</artifactId>
        <version>{VERSION}</version>
        {extra}
      </project>"#
    )
}

fn dependency(version: &str, extra: &str) -> String {
    format!(
        "<dependency><groupId>dev.other</groupId><artifactId>dep</artifactId><version>{version}</version>{extra}</dependency>"
    )
}

#[test]
fn reads_only_literal_compile_and_runtime_dependencies_in_a_published_pom_shape() {
    let cache = Cache::new();
    cache.put_jar();
    cache.put_pom(
        r#"<packaging>jar</packaging>
        <build><sourceDirectory>src</sourceDirectory></build>
        <repositories><repository><id>unused</id><url>https://example.invalid</url></repository></repositories>
        <dependencyManagement><dependencies/></dependencyManagement>
        <dependencies>
          <dependency><groupId>org.clojure</groupId><artifactId>clojure</artifactId><version>1.11.1</version></dependency>
          <dependency><groupId>dev.app</groupId><artifactId>common</artifactId><version>2.0</version><scope>runtime</scope></dependency>
          <dependency><groupId>org.clojure</groupId><artifactId>clojurescript</artifactId><version>1.10.439</version><scope>provided</scope></dependency>
          <dependency><groupId>dev.app</groupId><artifactId>test-lib</artifactId><version>${test.lib}</version><scope>test</scope></dependency>
        </dependencies>"#,
    );
    let found = cached_source_jar(&cache.root, LIBRARY, VERSION).unwrap();
    assert_eq!(found.jar, cache.jar.canonicalize().unwrap());
    assert_eq!(
        found.dependencies,
        [
            ("org.clojure/clojure".into(), "1.11.1".into()),
            ("dev.app/common".into(), "2.0".into())
        ]
    );
}

#[test]
fn needs_both_regular_files_and_reports_each_missing_artifact() {
    let cache = Cache::new();
    let error = cache.error();
    assert!(
        error.contains("missing cached Maven JAR") && error.contains(LIBRARY),
        "{error}"
    );
    cache.put_jar();
    let error = cache.error();
    assert!(
        error.contains("missing cached Maven POM") && error.contains(LIBRARY),
        "{error}"
    );

    fs::create_dir(&cache.pom).unwrap();
    assert!(cache.error().contains("is not a regular file"));
}

#[test]
fn rejects_nonliteral_versions_classifiers_and_invalid_coordinate_paths() {
    let cache = Cache::new();
    for version in [
        "LATEST",
        "RELEASE",
        "[1,2)",
        "1.0-SNAPSHOT",
        "1.0-20251117.120001-1",
        "${ver}",
    ] {
        let error = cached_source_jar(&cache.root, LIBRARY, version).unwrap_err();
        assert!(
            error.contains("fixed release") && error.contains(version),
            "{error}"
        );
    }
    for library in [
        "dev.example/ready$classifier",
        "dev.example/../ready",
        "dev..example/ready",
        "unqualified",
    ] {
        let error = cached_source_jar(&cache.root, library, VERSION).unwrap_err();
        assert!(
            error.contains("plain Maven library") && error.contains(library),
            "{error}"
        );
    }
}

#[test]
fn rejects_bad_identity_and_inherited_or_ambiguous_pom_models() {
    let cache = Cache::new();
    cache.put_jar();
    fs::write(
        &cache.pom,
        pom("").replace(
            "<artifactId>ready</artifactId>",
            "<artifactId>other</artifactId>",
        ),
    )
    .unwrap();
    assert!(cache.error().contains("POM coordinates do not match"));

    for element in ["parent", "profiles", "distributionManagement", "properties"] {
        cache.put_pom(&format!("<{element}/>"));
        let error = cache.error();
        assert!(
            error.contains(&format!("unsupported POM project element <{element}>")),
            "{error}"
        );
    }
    cache.put_pom("<packaging>pom</packaging>");
    assert!(cache.error().contains("only JAR POM packaging"));
    cache.put_pom("<version>2.0</version>");
    assert!(cache.error().contains("duplicate POM <version>"));
}

#[test]
fn rejects_nonempty_or_malformed_dependency_management() {
    let cache = Cache::new();
    cache.put_jar();
    for (contents, expected) in [
        (
            "<dependencies><dependency/></dependencies>",
            "unsupported POM project element <dependencyManagement>",
        ),
        (
            "<dependencies/><dependencies/>",
            "unsupported POM project element <dependencyManagement>",
        ),
        (
            "<dependencies>oops</dependencies>",
            "unexpected POM text inside <dependencies>",
        ),
    ] {
        cache.put_pom(&format!(
            "<dependencyManagement>{contents}</dependencyManagement>"
        ));
        let error = cache.error();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn rejects_unsupported_effective_dependency_scopes_modifiers_and_versions() {
    let cache = Cache::new();
    cache.put_jar();
    for (fields, expected) in [
        (
            "<scope>system</scope>",
            "unsupported Maven dependency scope system",
        ),
        (
            "<scope>import</scope>",
            "unsupported Maven dependency scope import",
        ),
        (
            "<classifieR>tests</classifieR>",
            "unsupported Maven dependency modifier",
        ),
        (
            "<classifier>tests</classifier>",
            "unsupported Maven dependency modifier <classifier>",
        ),
        (
            "<optional>true</optional>",
            "unsupported Maven dependency modifier <optional>",
        ),
        (
            "<exclusions/>",
            "unsupported Maven dependency modifier <exclusions>",
        ),
        ("<type>pom</type>", "only JAR Maven dependency types"),
    ] {
        cache.put_pom(&format!(
            "<dependencies>{}</dependencies>",
            dependency("2.0", fields)
        ));
        let error = cache.error();
        assert!(error.contains(expected), "{error}");
    }
    cache.put_pom(&format!(
        "<dependencies>{}</dependencies>",
        dependency("${shared.version}", "")
    ));
    assert!(cache.error().contains("fixed release version"));
    cache.put_pom(&format!(
        "<dependencies>{}{}</dependencies>",
        dependency("1.0", ""),
        dependency("2.0", "")
    ));
    assert!(
        cache
            .error()
            .contains("duplicate Maven dependency dev.other/dep")
    );
}

#[test]
fn rejects_xml_entities_non_utf8_oversize_and_excessive_nodes() {
    let cache = Cache::new();
    cache.put_jar();
    let with_entity = pom("<name>&injected;</name>").replace(
        "<project ",
        "<!DOCTYPE project [<!ENTITY injected 'replacement'>]><project ",
    );
    fs::write(&cache.pom, with_entity).unwrap();
    assert!(cache.error().contains("invalid POM XML"));

    fs::write(&cache.pom, [0xff]).unwrap();
    assert!(cache.error().contains("POM is not UTF-8"));

    fs::write(&cache.pom, vec![b' '; 256 * 1024 + 1]).unwrap();
    assert!(cache.error().contains("POM exceeds 262144 bytes"));

    cache.put_pom(&format!(
        "<description>{}</description>",
        "<node/>".repeat(8192)
    ));
    let error = cache.error();
    assert!(error.to_lowercase().contains("nodes limit"), "{error}");
}

#[cfg(unix)]
#[test]
fn rejects_a_cache_symlink_that_resolves_outside_the_repository() {
    let cache = Cache::new();
    let outside = Cache::new();
    outside.put_jar();
    cache.put_pom("");
    std::os::unix::fs::symlink(&outside.jar, &cache.jar).unwrap();
    assert!(cache.error().contains("resolves outside the repository"));
}
