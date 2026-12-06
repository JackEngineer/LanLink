use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    time::Duration,
};
use ureq::{
    Body,
    http::{Response, StatusCode, Uri, header},
};

const RELEASE_API: &str = "https://api.github.com/repos/JackEngineer/LanLink/releases/tags";
const RELEASE_DOWNLOAD: &str = "https://github.com/JackEngineer/LanLink/releases/download";
const MAX_MANIFEST: u64 = 8 * 1024;
const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
const WEBSITE: &str = "https://lanlink.heyyami.com";
pub const INSTALLED_VERSION: &str = match option_env!("LANLINK_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Deserialize)]
struct ReleaseIndex {
    tag: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Update {
    Current,
    Available { version: String },
    Unsupported,
}

#[derive(Debug)]
pub struct Release {
    pub version: Version,
    target: &'static str,
}

impl Release {
    fn filename(&self) -> String {
        let Version {
            major,
            minor,
            patch,
            ..
        } = self.version;
        format!("LANLink-{major}.{minor}.{patch}-{}.zip", self.target)
    }

    pub fn download(&self, file: &mut std::fs::File) -> Result<()> {
        self.download_from(file, RELEASE_API, RELEASE_DOWNLOAD, WEBSITE)?;
        file.sync_all()?;
        Ok(())
    }

    fn download_from(
        &self,
        file: &mut impl Write,
        release_api: &str,
        release_download: &str,
        website: &str,
    ) -> Result<()> {
        let tag = format!("v{}", self.version);
        let name = self.filename();
        let client = http(Duration::from_secs(15));
        let mut metadata = client
            .get(format!("{release_api}/{tag}"))
            .config()
            .http_status_as_error(false)
            .build()
            .header("User-Agent", "LANLink")
            .header("Accept", "application/vnd.github+json")
            .call()?;
        let (digest, size) = if github_rate_limited(&mut metadata) {
            tracing::debug!(status = %metadata.status(), "GitHub API rate limited; using release checksum manifest");
            let url = format!("{release_download}/{tag}/SHA256SUMS");
            (github_manifest_checksum(&client, &url, &name)?, None)
        } else {
            let release: GitHubRelease = read_json(metadata, 1024 * 1024)?;
            let (digest, size) = release.package_checksum(&tag, &name)?;
            (digest, Some(size))
        };
        let mut response = http(Duration::from_secs(300))
            .get(format!("{website}/downloads/{tag}/{name}"))
            .header("Accept-Encoding", "identity")
            .call()?;
        ensure!(
            response.status() == StatusCode::OK,
            "unexpected package status"
        );
        let mut body = response
            .body_mut()
            .with_config()
            .limit(size.unwrap_or(MAX_PACKAGE) + 1)
            .reader();
        copy_verified(&mut body, file, size, digest)
    }
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    published_at: Option<String>,
    assets: Vec<Asset>,
}

impl GitHubRelease {
    fn package_checksum(&self, tag: &str, name: &str) -> Result<([u8; 32], u64)> {
        ensure!(
            self.tag_name == tag && !self.draft && self.published_at.is_some(),
            "release is not published"
        );
        let mut assets = self.assets.iter().filter(|asset| asset.name == name);
        let asset = assets.next().context("release package is missing")?;
        ensure!(
            assets.next().is_none()
                && asset.state == "uploaded"
                && (1..=MAX_PACKAGE).contains(&asset.size),
            "invalid release package"
        );
        let digest = asset
            .digest
            .as_deref()
            .and_then(|value| value.strip_prefix("sha256:"))
            .context("release package digest is missing")?;
        Ok((decode_digest(digest)?, asset.size))
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Deserialize)]
struct GitHubError {
    message: String,
}

fn github_rate_limited(response: &mut Response<Body>) -> bool {
    match response.status() {
        StatusCode::TOO_MANY_REQUESTS => true,
        StatusCode::FORBIDDEN => {
            let headers = response.headers();
            headers
                .get("x-ratelimit-remaining")
                .is_some_and(|value| value == "0")
                || headers.contains_key(header::RETRY_AFTER)
                || response
                    .body_mut()
                    .with_config()
                    .limit(MAX_MANIFEST)
                    .read_to_vec()
                    .ok()
                    .and_then(|body| serde_json::from_slice::<GitHubError>(&body).ok())
                    .is_some_and(|error| {
                        error
                            .message
                            .to_ascii_lowercase()
                            .contains("secondary rate limit")
                    })
        }
        _ => false,
    }
}

fn github_manifest_checksum(client: &ureq::Agent, url: &str, name: &str) -> Result<[u8; 32]> {
    let mut response = client.get(url).call()?;
    if response.status().is_redirection() {
        let location = response
            .headers()
            .get(header::LOCATION)
            .context("missing GitHub checksum redirect")?
            .to_str()?;
        response = client.get(github_asset_redirect(location)?).call()?;
    }
    ensure!(
        response.status() == StatusCode::OK,
        "unexpected GitHub checksum status: {}",
        response.status()
    );
    let manifest = response
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST)
        .read_to_string()?;
    manifest_checksum(&manifest, name)
}

fn github_asset_redirect(location: &str) -> Result<Uri> {
    let uri: Uri = location.parse()?;
    ensure!(
        uri.scheme_str() == Some("https")
            && matches!(
                uri.authority().map(|authority| authority.as_str()),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            ),
        "unexpected GitHub checksum redirect"
    );
    Ok(uri)
}

fn manifest_checksum(manifest: &str, name: &str) -> Result<[u8; 32]> {
    let mut expected = None;
    for line in manifest.lines() {
        let (digest, filename) = line
            .split_once(' ')
            .context("invalid GitHub checksum entry")?;
        let filename = filename
            .strip_prefix([' ', '*'])
            .filter(|filename| {
                !filename.is_empty()
                    && filename.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                    })
            })
            .context("invalid GitHub checksum filename")?;
        let digest = decode_digest(digest)?;
        if filename == name {
            ensure!(expected.is_none(), "duplicate GitHub package checksum");
            expected = Some(digest);
        }
    }
    expected.context("GitHub package checksum is missing")
}

fn decode_digest(value: &str) -> Result<[u8; 32]> {
    let mut digest = [0; 32];
    hex::decode_to_slice(value, &mut digest).context("invalid package digest")?;
    Ok(digest)
}

fn copy_verified(
    mut source: impl Read,
    mut file: impl Write,
    size: Option<u64>,
    expected: [u8; 32],
) -> Result<()> {
    let limit = size.unwrap_or(MAX_PACKAGE);
    let mut count = 0;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let length = source.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        count += length as u64;
        ensure!(count <= limit, "unexpected package size");
        let chunk = &buffer[..length];
        digest.update(chunk);
        file.write_all(chunk)?;
    }
    ensure!(
        count > 0
            && size.is_none_or(|size| count == size)
            && digest.finalize().as_slice() == expected,
        "package checksum mismatch"
    );
    Ok(())
}

fn http(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .build()
        .into()
}

fn read_json<T: serde::de::DeserializeOwned>(
    mut response: Response<Body>,
    limit: u64,
) -> Result<T> {
    ensure!(
        response.status() == StatusCode::OK,
        "unexpected release status: {}",
        response.status()
    );
    let body = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()?;
    Ok(serde_json::from_slice(&body)?)
}

pub fn latest() -> Result<Option<Release>> {
    let target = package_target(std::env::consts::OS, std::env::consts::ARCH)
        .context("unsupported update platform")?;
    let response = http(Duration::from_secs(8))
        .get(format!("{WEBSITE}/release.json"))
        .header("Cache-Control", "no-cache")
        .call()?;
    let latest: ReleaseIndex = read_json(response, 1024)?;
    compare(INSTALLED_VERSION, &latest.tag, target)
}

fn package_target(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

fn compare(installed: &str, latest_tag: &str, target: &'static str) -> Result<Option<Release>> {
    let latest = parse_version(
        latest_tag
            .strip_prefix('v')
            .context("missing release tag prefix")?,
    )?;
    Ok((latest > parse_version(installed)?).then_some(Release {
        version: latest,
        target,
    }))
}

fn parse_version(value: &str) -> Result<Version> {
    let version = Version::parse(value)?;
    let pre = version.pre.as_str();
    ensure!(
        version.build.is_empty()
            && (pre.is_empty()
                || pre.strip_prefix("preview.").is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                })),
        "unsupported release version"
    );
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::HeaderMap, routing::get};

    const PACKAGE_NAME: &str = "LANLink-0.2.2-aarch64-apple-darwin.zip";
    const PACKAGE: &[u8] = b"LANLink package";

    async fn download_with_responses(
        api: (StatusCode, HeaderMap, String),
        manifest: String,
        package: &'static [u8],
    ) -> Result<Vec<u8>> {
        let router = Router::new()
            .route("/api/v0.2.2", get(move || async move { api }))
            .route(
                "/release/v0.2.2/SHA256SUMS",
                get(move || async move { manifest }),
            )
            .route(
                &format!("/downloads/v0.2.2/{PACKAGE_NAME}"),
                get(move || async move { package }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let result = tokio::task::spawn_blocking(move || {
            let release = compare("0.2.1", "v0.2.2", "aarch64-apple-darwin")?.unwrap();
            let mut file = Vec::new();
            release.download_from(
                &mut file,
                &format!("{base}/api"),
                &format!("{base}/release"),
                &base,
            )?;
            Ok(file)
        })
        .await;
        server.abort();
        result?
    }

    #[tokio::test]
    async fn downloads_a_verified_package_when_github_limits_the_api() {
        let mut exhausted = HeaderMap::new();
        exhausted.insert("x-ratelimit-remaining", "0".parse().unwrap());
        let mut retry = HeaderMap::new();
        retry.insert("retry-after", "60".parse().unwrap());
        for api in [
            (StatusCode::FORBIDDEN, exhausted, "{}".into()),
            (StatusCode::FORBIDDEN, retry, "{}".into()),
            (
                StatusCode::FORBIDDEN,
                HeaderMap::new(),
                r#"{"message":"You have exceeded a secondary rate limit."}"#.into(),
            ),
            (StatusCode::TOO_MANY_REQUESTS, HeaderMap::new(), "{}".into()),
        ] {
            let manifest = format!("{:x}  {PACKAGE_NAME}\n", Sha256::digest(PACKAGE));
            assert_eq!(
                download_with_responses(api, manifest, PACKAGE)
                    .await
                    .unwrap(),
                PACKAGE
            );
        }
    }

    #[tokio::test]
    async fn keeps_api_verification_for_normal_responses() {
        let metadata = serde_json::json!({
            "tag_name": "v0.2.2",
            "draft": false,
            "published_at": "2026-12-05T16:58:00Z",
            "assets": [{
                "name": PACKAGE_NAME,
                "state": "uploaded",
                "size": PACKAGE.len(),
                "digest": format!("sha256:{:x}", Sha256::digest(PACKAGE)),
            }],
        });
        assert_eq!(
            download_with_responses(
                (StatusCode::OK, HeaderMap::new(), metadata.to_string()),
                String::new(),
                PACKAGE,
            )
            .await
            .unwrap(),
            PACKAGE
        );
        let mut draft = metadata;
        draft["draft"] = true.into();
        for (status, body) in [
            (
                StatusCode::FORBIDDEN,
                r#"{"message":"Resource not accessible"}"#.into(),
            ),
            (StatusCode::OK, draft.to_string()),
        ] {
            let manifest = format!("{:x}  {PACKAGE_NAME}\n", Sha256::digest(PACKAGE));
            assert!(
                download_with_responses((status, HeaderMap::new(), body), manifest, PACKAGE)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn fallback_rejects_missing_duplicate_or_mismatched_checksums() {
        let digest = Sha256::digest(PACKAGE);
        for (manifest, package) in [
            (format!("{digest:x}  {PACKAGE_NAME}.old\n"), PACKAGE),
            (
                format!("{digest:x}  {PACKAGE_NAME}\n{digest:x} *{PACKAGE_NAME}\n"),
                PACKAGE,
            ),
            (format!("invalid  {PACKAGE_NAME}\n"), PACKAGE),
            (format!("{digest:x}  {PACKAGE_NAME}\n"), b"wrong package"),
        ] {
            assert!(
                download_with_responses(
                    (StatusCode::TOO_MANY_REQUESTS, HeaderMap::new(), "{}".into()),
                    manifest,
                    package,
                )
                .await
                .is_err()
            );
        }
    }

    #[test]
    fn accepts_only_https_github_asset_redirects() {
        for location in [
            "https://release-assets.githubusercontent.com/package?key=value",
            "https://objects.githubusercontent.com/package",
        ] {
            assert!(github_asset_redirect(location).is_ok());
        }
        for location in [
            "http://release-assets.githubusercontent.com/package",
            "https://release-assets.githubusercontent.com.example.org/package",
            "https://user@release-assets.githubusercontent.com/package",
            "https://release-assets.githubusercontent.com:8443/package",
            "/package",
        ] {
            assert!(github_asset_redirect(location).is_err());
        }
    }

    #[test]
    fn compares_release_tags_and_uses_the_matching_zip() {
        for (os, arch, target) in [
            ("macos", "aarch64", "aarch64-apple-darwin"),
            ("macos", "x86_64", "x86_64-apple-darwin"),
            ("windows", "x86_64", "x86_64-pc-windows-msvc"),
        ] {
            let release = compare(
                "0.2.0-preview.2",
                "v0.2.0-preview.10",
                package_target(os, arch).unwrap(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(release.version.to_string(), "0.2.0-preview.10");
            assert_eq!(release.filename(), format!("LANLink-0.2.0-{target}.zip"));
        }
        assert_eq!(package_target("linux", "x86_64"), None);
        let target = "aarch64-apple-darwin";
        assert!(
            compare("0.2.0-preview.10", "v0.2.0", target)
                .unwrap()
                .is_some()
        );
        for (installed, published) in [
            ("0.2.0-preview.10", "v0.2.0-preview.2"),
            ("0.2.0", "v0.2.0-preview.10"),
            ("0.2.0", "v0.2.0"),
            ("0.3.0-preview.1", "v0.2.0"),
        ] {
            assert!(compare(installed, published, target).unwrap().is_none());
        }
        for invalid in [
            "0.2.0",
            "v0.2.0-preview.01",
            "v0.2.0-preview.1.extra",
            "v0.2.0+other",
            "v0.2.0/../../package",
        ] {
            assert!(compare("0.1.0", invalid, target).is_err());
        }
    }

    #[test]
    fn rejects_truncated_modified_and_oversized_packages() {
        let official = b"LANLink package";
        let digest = Sha256::digest(official).into();
        for invalid in [&official[..4], b"LONLink package", b"LANLink package plus"] {
            assert!(
                copy_verified(invalid, Vec::new(), Some(official.len() as u64), digest).is_err()
            );
        }
        let mut file = Vec::new();
        copy_verified(
            official.as_slice(),
            &mut file,
            Some(official.len() as u64),
            digest,
        )
        .unwrap();
        assert_eq!(file, official);
    }
}
