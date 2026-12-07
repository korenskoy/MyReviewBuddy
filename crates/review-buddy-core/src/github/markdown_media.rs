//! Resolve untrusted Markdown image sources without using the local filesystem.

use std::io::Read;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::client::GitHubAPI;
use crate::models::PRDetail;

pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MEDIA_TIMEOUT: Duration = Duration::from_secs(8);

/// Authorized by a MarkdownImageScope. Only the GitHub client can turn it into a request.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RepositoryImage {
    revision: RepositoryRevision,
    path: String,
}

impl RepositoryImage {
    pub fn parts(&self) -> (&str, &str, &str, &str) {
        (
            &self.revision.owner,
            &self.revision.repo,
            &self.path,
            &self.revision.oid,
        )
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct RepositoryRevision {
    owner: String,
    repo: String,
    oid: String,
}

impl RepositoryRevision {
    fn new(owner: &str, repo: &str, oid: &str) -> Option<Self> {
        if owner.is_empty()
            || !owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || matches!(repo, "" | "." | "..")
            || !repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || oid.len() != 40
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self {
            owner: owner.to_ascii_lowercase(),
            repo: repo.to_ascii_lowercase(),
            oid: oid.to_ascii_lowercase(),
        })
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
pub struct ImageTarget(Target);

#[derive(Clone, Eq, Hash, PartialEq)]
enum Target {
    Repository(RepositoryImage),
    Public(String),
    Avatar(AvatarImage),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AvatarImage(String);

impl AvatarImage {
    pub fn url(&self) -> &str {
        &self.0
    }
}

impl ImageTarget {
    /// Accept GitHub user and app avatars from API metadata, not URLs in Markdown.
    pub fn avatar(src: &str) -> Option<Self> {
        if src.len() > 4096 {
            return None;
        }
        let (host, tail) = https_parts(src)?;
        let path = tail.split_once('?').map_or(tail, |(path, _)| path);
        let (kind, id) = path.split_once('/')?;
        if host != "avatars.githubusercontent.com"
            || !matches!(kind, "u" | "in")
            || id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        // Request a Retina-sized image and ignore query parameters from metadata.
        Some(Self(Target::Avatar(AvatarImage(format!(
            "https://avatars.githubusercontent.com/{kind}/{id}?s=64&v=4"
        )))))
    }

    /// Blocks on a worker thread and returns bytes without caching them.
    pub fn read(&self, github: &dyn GitHubAPI) -> Option<Vec<u8>> {
        let bytes = match &self.0 {
            Target::Repository(image) => github.markdown_image(image).ok()?,
            Target::Avatar(image) => github.avatar_image(image).ok()?,
            Target::Public(url) => {
                static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
                read_public(url, |url, timeout| {
                    AGENT
                        .get_or_init(media_agent)
                        .get(url)
                        .timeout(timeout)
                        .set("User-Agent", "ReviewBuddy")
                        .call()
                        .ok()
                })?
            }
        };
        (bytes.len() <= MAX_IMAGE_BYTES).then_some(bytes)
    }
}

/// Only a PR's base and head repositories can use the authenticated API.
/// Relative paths use the head revision. Explicit raster URLs may pin a different commit.
#[derive(Clone)]
pub struct MarkdownImageScope {
    base: Option<RepositoryRevision>,
    head: Option<RepositoryRevision>,
}

impl MarkdownImageScope {
    pub fn new(detail: &PRDetail) -> Self {
        let base =
            RepositoryRevision::new(&detail.pr_ref.owner, &detail.pr_ref.repo, &detail.base_oid);
        let head = detail
            .head_repo_name_with_owner
            .as_deref()
            .and_then(|name| name.split_once('/'))
            .and_then(|(owner, repo)| RepositoryRevision::new(owner, repo, &detail.head_oid));
        Self { base, head }
    }

    pub fn resolve(&self, src: &str) -> Option<ImageTarget> {
        if src.len() > 4096 || src.contains('#') {
            return None;
        }
        let (revision, path) = if let Some((host, tail)) = https_parts(src) {
            if public_url(src) {
                return Some(ImageTarget(Target::Public(src.into())));
            }
            if !host.eq_ignore_ascii_case("github.com") {
                return None;
            }
            let (path, pinned_raster) = match tail.split_once('?') {
                Some((path, "raw=true")) => (path, true),
                Some((path, "raw=1")) => (path, false),
                Some(_) => return None,
                None => (tail, false),
            };
            let mut segments = path.splitn(5, '/');
            let (owner, repo) = (segments.next()?, segments.next()?);
            if segments.next()? != "blob" {
                return None;
            }
            let candidate = RepositoryRevision::new(owner, repo, segments.next()?)?;
            let path = decode_path(segments.next()?)?;
            let mut revisions = [&self.base, &self.head].into_iter().flatten();
            if !revisions.any(|r| {
                r.owner == candidate.owner
                    && r.repo == candidate.repo
                    && (r.oid == candidate.oid || (pinned_raster && raster_suffix(&path)))
            }) {
                return None;
            }
            (candidate, path)
        } else {
            if src.contains('?') {
                return None;
            }
            (
                self.head.as_ref()?.clone(),
                decode_path(src.strip_prefix("./").unwrap_or(src))?,
            )
        };
        Some(ImageTarget(Target::Repository(RepositoryImage { revision, path })))
    }
}

fn raster_suffix(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["png", "jpg", "jpeg", "webp"].iter().any(|allowed| ext.eq_ignore_ascii_case(allowed))
    })
}

fn decode_path(path: &str) -> Option<String> {
    let mut decoded = String::new();
    for (index, segment) in path.split('/').enumerate() {
        if index != 0 {
            decoded.push('/');
        }
        let mut bytes = segment.bytes();
        let mut name = Vec::new();
        while let Some(b) = bytes.next() {
            let b = if b == b'%' {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                (high * 16 + low) as u8
            } else {
                b
            };
            if b.is_ascii_control() || b"/\\:%".contains(&b) {
                return None;
            }
            name.push(b);
        }
        let name = std::str::from_utf8(&name).ok()?;
        if matches!(name, "" | "." | "..") {
            return None;
        }
        decoded.push_str(name);
    }
    Some(decoded)
}

fn https_parts(url: &str) -> Option<(&str, &str)> {
    // Forbid syntax that a URL parser could normalize across the authority/path boundary.
    if !url
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"\\#".contains(&b))
    {
        return None;
    }
    url.strip_prefix("https://")?.split_once('/')
}

fn public_url(url: &str) -> bool {
    let Some((host, path)) = https_parts(url) else {
        return false;
    };
    match host {
        "github.com" => path
            .strip_prefix("user-attachments/assets/")
            .is_some_and(|id| {
                id.len() == 36
                    && id.bytes().enumerate().all(|(i, b)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            b == b'-'
                        } else {
                            b.is_ascii_hexdigit()
                        }
                    })
            }),
        "user-images.githubusercontent.com"
        | "private-user-images.githubusercontent.com"
        | "objects.githubusercontent.com" => !path.is_empty() && !path.starts_with('?'),
        _ => false,
    }
}

pub(super) fn media_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout_connect(MEDIA_TIMEOUT)
        .build()
}

pub(super) fn read_media_body(response: ureq::Response) -> Option<Vec<u8>> {
    if response
        .header("Content-Length")
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|n| n > MAX_IMAGE_BYTES)
    {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_IMAGE_BYTES).then_some(bytes)
}

fn read_public(
    url: &str,
    mut get: impl FnMut(&str, Duration) -> Option<ureq::Response>,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + MEDIA_TIMEOUT;
    let mut url = url.to_owned();
    for _ in 0..3 {
        if url.len() > 4096 || !public_url(&url) {
            return None;
        }
        let timeout = deadline.checked_duration_since(Instant::now())?;
        let response = get(&url, timeout)?;
        match response.status() {
            200 => return read_media_body(response),
            301 | 302 | 303 | 307 | 308 => url = response.header("Location")?.to_owned(),
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests;
