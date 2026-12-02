//! Bounded, explicit HTTPS downloads of one Maven artifact pair.
use std::io::{self, Read};
use std::path::{Path, is_separator};
use std::time::{Duration, Instant};

use parenox_classpath::{MAX_SOURCE_JAR_BYTES, MAX_SOURCE_POM_BYTES};
use reqwest::{StatusCode, Url, blocking::Client, redirect};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
enum Artifact {
    Jar,
    Pom,
}

impl Artifact {
    fn limit(self) -> u64 {
        match self {
            Self::Jar => MAX_SOURCE_JAR_BYTES as u64,
            Self::Pom => MAX_SOURCE_POM_BYTES as u64,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Jar => "JAR",
            Self::Pom => "POM",
        }
    }
}

/// Download an unchanged JAR and its sibling POM from one repository.
pub(super) fn fetch(
    repositories: &[String],
    relative_jar: &Path,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let path = ArtifactPath::new(relative_jar)?;
    let bases = repositories
        .iter()
        .enumerate()
        .map(|(index, raw)| {
            repository(raw).map_err(|why| format!("Maven repository #{}: {why}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if bases.is_empty() {
        return Err("No HTTPS Maven repositories configured".into());
    }
    let client = Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|error| format!("Cannot set up Maven HTTPS client: {error}"))?;
    let started = Instant::now();
    fetch_pair(&bases, &path, |url, artifact| {
        let timeout = FETCH_TIMEOUT
            .saturating_sub(started.elapsed())
            .min(REQUEST_TIMEOUT);
        if timeout.is_zero() {
            return Err("Maven artifact fetch timed out".into());
        }
        let response = client
            .get(url.clone())
            .timeout(timeout)
            .send()
            .map_err(|error| {
                if error.is_timeout() {
                    format!("Maven {} request timed out: {url}", artifact.label())
                } else {
                    format!(
                        "Maven {} request failed for {url}: {error}",
                        artifact.label()
                    )
                }
            })?;
        if not_found(response.status()).map_err(|why| format!("{url}: {why}"))? {
            return Ok(None);
        }
        let length = response.content_length();
        read_body(response, length, artifact.limit())
            .map(Some)
            .map_err(|why| format!("Maven {} at {url}: {why}", artifact.label()))
    })
}

fn repository(raw: &str) -> Result<Url, &'static str> {
    const INVALID: &str = "expected an HTTPS URL without user info, query or fragment";
    let (scheme, address) = raw.split_once("://").ok_or(INVALID)?;
    // Url parsing can normalize empty credentials and malformed slashes away.
    // Reject them before parsing so the client never acquires credentials.
    let authority = address.split('/').next().unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || raw.contains(['\\', '?', '#'])
        || raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(INVALID);
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(INVALID);
    }
    Ok(url)
}

struct ArtifactPath<'a> {
    folders: Vec<&'a str>,
    jar: &'a str,
    pom: String,
}

impl<'a> ArtifactPath<'a> {
    fn new(path: &'a Path) -> Result<Self, String> {
        let invalid = || format!("Invalid Maven artifact path: {}", path.display());
        let Some(text) = path.to_str() else {
            return Err(invalid());
        };
        let mut folders: Vec<_> = text.split(is_separator).collect();
        let jar = folders.pop().expect("split yields at least one segment");
        let component = |value: &str| {
            !value.is_empty()
                && !matches!(value, "." | "..")
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
        };
        let Some(stem) = jar.strip_suffix(".jar").filter(|stem| component(stem)) else {
            return Err(invalid());
        };
        if folders.is_empty() || !folders.iter().all(|folder| component(folder)) {
            return Err(invalid());
        }
        Ok(Self {
            folders,
            jar,
            pom: format!("{stem}.pom"),
        })
    }

    fn url(&self, base: &Url, artifact: Artifact) -> Url {
        let file = match artifact {
            Artifact::Jar => self.jar,
            Artifact::Pom => &self.pom,
        };
        let mut url = base.clone();
        url.path_segments_mut()
            .expect("validated HTTPS base URL")
            .pop_if_empty()
            .extend(self.folders.iter().copied())
            .push(file);
        url
    }
}

fn fetch_pair(
    repositories: &[Url],
    path: &ArtifactPath<'_>,
    mut download: impl FnMut(Url, Artifact) -> Result<Option<Vec<u8>>, String>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    for base in repositories {
        // Start with the small file, and never keep half a pair across repos.
        let Some(pom) = download(path.url(base, Artifact::Pom), Artifact::Pom)? else {
            continue;
        };
        if let Some(jar) = download(path.url(base, Artifact::Jar), Artifact::Jar)? {
            return Ok((jar, pom));
        }
    }
    Err(format!(
        "{}: no configured Maven repository returned both JAR and POM (HTTP 404)",
        path.jar
    ))
}

fn not_found(status: StatusCode) -> Result<bool, String> {
    match status {
        StatusCode::NOT_FOUND => Ok(true),
        StatusCode::OK => Ok(false),
        code if code.is_redirection() => {
            Err(format!("Maven redirects are not supported (HTTP {code})"))
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(format!(
            "Maven repository refused anonymous access (HTTP {status})"
        )),
        code => Err(format!(
            "Expected HTTP 200 or 404 from Maven repository, got HTTP {code}"
        )),
    }
}

fn read_body(reader: impl Read, length: Option<u64>, limit: u64) -> Result<Vec<u8>, String> {
    let too_large = || format!("response exceeds {limit} bytes");
    if length.is_some_and(|length| length > limit) {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut
                || error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
                    .is_some_and(reqwest::Error::is_timeout)
            {
                "response body timed out".into()
            } else {
                format!("cannot read response body: {error}")
            }
        })?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JAR_PATH: &str = "dev/example/tool/1.2+3/tool-1.2+3.jar";

    #[test]
    fn rejects_credentials_and_non_https_repositories() {
        for raw in [
            "http://example.test/",
            "file:///tmp/packages",
            "https:/example.test/",
            "https:////example.test/",
            "https://@example.test/",
            "https://test:password@example.test/",
            "https://example.test/?",
            "https://example.test/#",
            "https://example.test\\other",
            "https://exam\nple.test/",
        ] {
            assert!(repository(raw).is_err(), "{raw:?}");
        }
        let error = fetch(
            &["https://test:password@example.test/".into()],
            Path::new(JAR_PATH),
        )
        .unwrap_err();
        assert!(error.contains("user info"), "{error}");
        assert!(!error.contains("password"), "{error}");
    }

    #[test]
    fn artifact_paths_cannot_change_url_fields_or_escape_the_base() {
        for path in [
            "/g/artifact.jar",
            "g/../artifact.jar",
            "g/./artifact.jar",
            "g//artifact.jar",
            "g/%2E%2E/artifact.jar",
            "g/artifact#fragment.jar",
            "g/artifact?query.jar",
            "g/artifact.pom",
            "g/.jar",
        ] {
            assert!(ArtifactPath::new(Path::new(path)).is_err(), "{path:?}");
        }
        let path = ArtifactPath::new(Path::new(JAR_PATH)).unwrap();
        for base in ["https://repo.test/maven", "https://repo.test/maven/"] {
            let base = repository(base).unwrap();
            assert_eq!(
                path.url(&base, Artifact::Jar).as_str(),
                "https://repo.test/maven/dev/example/tool/1.2+3/tool-1.2+3.jar"
            );
            assert_eq!(
                path.url(&base, Artifact::Pom).as_str(),
                "https://repo.test/maven/dev/example/tool/1.2+3/tool-1.2+3.pom"
            );
        }
    }

    #[test]
    fn a_missing_jar_does_not_mix_repositories() {
        let path = ArtifactPath::new(Path::new(JAR_PATH)).unwrap();
        let bases =
            ["https://first.test/", "https://second.test/"].map(|raw| repository(raw).unwrap());
        let mut requested = Vec::new();
        let result = fetch_pair(&bases, &path, |url, artifact| {
            let host = url.host_str().unwrap();
            requested.push((host.to_owned(), artifact.label()));
            Ok(match (host, artifact) {
                ("first.test", Artifact::Pom) => Some(b"first POM".to_vec()),
                ("first.test", Artifact::Jar) => None,
                ("second.test", Artifact::Pom) => Some(b"second POM".to_vec()),
                ("second.test", Artifact::Jar) => Some(b"second JAR".to_vec()),
                _ => unreachable!(),
            })
        })
        .unwrap();
        assert_eq!(result, (b"second JAR".to_vec(), b"second POM".to_vec()));
        assert_eq!(
            requested,
            [
                ("first.test".into(), "POM"),
                ("first.test".into(), "JAR"),
                ("second.test".into(), "POM"),
                ("second.test".into(), "JAR")
            ]
        );
    }

    #[test]
    fn only_a_404_advances_the_repository_search() {
        let path = ArtifactPath::new(Path::new(JAR_PATH)).unwrap();
        let bases = [
            "https://absent.test/",
            "https://denied.test/",
            "https://unused.test/",
        ]
        .map(|raw| repository(raw).unwrap());
        let error = fetch_pair(&bases, &path, |url, artifact| {
            assert!(matches!(artifact, Artifact::Pom), "{url}");
            match url.host_str().unwrap() {
                "absent.test" => {
                    assert!(not_found(StatusCode::NOT_FOUND)?);
                    Ok(None)
                }
                "denied.test" => not_found(StatusCode::FORBIDDEN).map(|_| None),
                _ => panic!("a hard error must not fall through to {url}"),
            }
        })
        .unwrap_err();
        assert!(error.contains("403"), "{error}");
        for status in [
            StatusCode::FOUND,
            StatusCode::PARTIAL_CONTENT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(not_found(status).is_err(), "{status}");
        }
        assert!(!not_found(StatusCode::OK).unwrap());
    }

    #[test]
    fn caps_bodies_with_and_without_content_length() {
        struct NeverRead;
        impl Read for NeverRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("oversized Content-Length should reject before reading");
            }
        }

        assert!(read_body(NeverRead, Some(5), 4).is_err());
        assert!(read_body(io::repeat(b'x'), None, 4).is_err());
        let complete = read_body(&b"data"[..], Some(4), 4).unwrap();
        assert_eq!(complete, b"data");
    }

    #[test]
    fn a_read_timeout_is_not_reported_as_an_absent_artifact() {
        struct TimedOut;
        impl Read for TimedOut {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        assert_eq!(
            read_body(TimedOut, None, 4).unwrap_err(),
            "response body timed out"
        );
    }
}
