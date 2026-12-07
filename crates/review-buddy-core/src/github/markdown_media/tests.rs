use super::*;
use crate::{
    github::client::{GitHubClient, HttpRequest, HttpResponse, HttpTransport, StaticTokenProvider},
    PRRef,
};
use std::sync::{Arc, Mutex};

const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn detail() -> PRDetail {
    let mut detail = PRDetail::new(
        PRRef::new("example", "product", 7),
        "pr",
        "title",
        "main",
        "topic",
        BASE,
        HEAD,
    );
    detail.head_repo_name_with_owner = Some("contributor/product".into());
    detail
}

#[derive(Default)]
struct Transport {
    requests: Mutex<Vec<HttpRequest>>,
    status: Option<u16>,
}

impl HttpTransport for Transport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, String> {
        self.requests.lock().unwrap().push(request);
        Ok(HttpResponse {
            status: self.status.unwrap_or(200),
            body: b"fixture".to_vec(),
        })
    }
}

#[test]
fn avatars_only_use_public_github_image_requests_without_a_token() {
    use crate::github::client::{GitHubError, TokenProvider};

    struct NoToken;
    impl TokenProvider for NoToken {
        fn token(&self) -> Result<String, GitHubError> {
            panic!("a public avatar must not ask for a token")
        }
    }

    let transport = Arc::new(Transport::default());
    let github = GitHubClient::with(
        transport.clone(),
        Arc::new(NoToken),
        "https://api.github.com",
    );
    let user = "https://avatars.githubusercontent.com/u/583231?v=4&s=200";
    let bot = "https://avatars.githubusercontent.com/in/12345?v=4";
    for url in [user, bot] {
        assert_eq!(ImageTarget::avatar(url).unwrap().read(&github).unwrap(), b"fixture");
        assert!(MarkdownImageScope::new(&detail()).resolve(url).is_none());
    }
    for invalid in [
        "http://avatars.githubusercontent.com/u/1",
        "https://avatars.githubusercontent.com.example.test/u/1",
        "https://avatars.githubusercontent.com@host.test/u/1",
        "https://avatars.githubusercontent.com:443/u/1",
        "https://avatars.githubusercontent.com/u/1/anything",
        "https://avatars.githubusercontent.com/in/%31",
        "file:///u/1",
    ] {
        assert!(ImageTarget::avatar(invalid).is_none(), "{invalid}");
    }
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for (request, path) in requests.iter().zip(["u/583231", "in/12345"]) {
        assert_eq!(request.url, format!("https://avatars.githubusercontent.com/{path}?s=64&v=4"));
        assert_eq!(request.method, "GET");
        assert!(request.bounded_media);
        assert_eq!(request.timeout, MEDIA_TIMEOUT);
        assert!(request.body.is_none() && request.header("Authorization").is_none());
    }
}

#[test]
fn scoped_screenshots_use_bounded_read_only_contents_requests() {
    let scope = MarkdownImageScope::new(&detail());
    let transport = Arc::new(Transport::default());
    let client = GitHubClient::with(
        transport.clone(),
        Arc::new(StaticTokenProvider::new("fake")),
        "https://api.github.com",
    );
    let base = scope
        .resolve(&format!(
            "https://github.com/ExAmPle/PRODUCT/blob/{BASE}/shots/before%2001.jpg?raw=true"
        ))
        .unwrap();
    let head = scope
        .resolve(&format!(
            "https://github.com/contributor/product/blob/{HEAD}/shots/after%2001.jpg?raw=true"
        ))
        .unwrap();
    let relative = scope.resolve("./shots/after%2001.jpg").unwrap();
    assert!(head == relative);
    for target in [base, relative] {
        assert_eq!(target.read(&client).unwrap(), b"fixture");
    }
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests[0].url, format!("https://api.github.com/repos/example/product/contents/shots/before%2001.jpg?ref={BASE}"));
    assert_eq!(requests[1].url, format!("https://api.github.com/repos/contributor/product/contents/shots/after%2001.jpg?ref={HEAD}"));
    for request in &*requests {
        assert!(request.bounded_media);
        assert_eq!(request.timeout, MEDIA_TIMEOUT);
        assert_eq!(request.method, "GET");
        assert_eq!(request.body, None);
        assert_eq!(request.header("Authorization"), Some("Bearer fake"));
        assert_eq!(
            request.header("Accept"),
            Some("application/vnd.github.raw+json")
        );
    }
}

#[test]
fn explicit_pinned_raster_uses_another_commit_only_in_a_pr_repository() {
    let scope = MarkdownImageScope::new(&detail());
    let transport = Arc::new(Transport::default());
    let client = GitHubClient::with(
        transport.clone(),
        Arc::new(StaticTokenProvider::new("fake")),
        "https://api.github.com",
    );
    let pinned = "c".repeat(40);
    for repo in ["example/product", "contributor/product"] {
        let path = format!("https://github.com/{repo}/blob/{pinned}/shots/sample.JPEG?raw=true");
        assert_eq!(scope.resolve(&path).unwrap().read(&client).unwrap(), b"fixture");
    }
    for (repo, path) in [
        ("other/product", "shots/sample.jpg?raw=true"),
        ("example/product", "shots/sample.svg?raw=true"),
        ("contributor/product", "shots/sample.png?raw=1"),
        ("contributor/product", "shots/sample.png"),
        ("example/product", "shots/%2e%2e/sample.jpg?raw=true"),
    ] {
        let path = format!("https://github.com/{repo}/blob/{pinned}/{path}");
        assert!(scope.resolve(&path).is_none(), "{path}");
    }
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for (request, repo) in requests.iter().zip(["example/product", "contributor/product"]) {
        assert_eq!(
            request.url,
            format!("https://api.github.com/repos/{repo}/contents/shots/sample.JPEG?ref={pinned}")
        );
        assert_eq!(request.header("Authorization"), Some("Bearer fake"));
        assert!(request.bounded_media);
    }
}

#[test]
fn rejects_unknown_repositories_revisions_and_ambiguous_paths() {
    let scope = MarkdownImageScope::new(&detail());
    for src in [
        format!("https://github.com/elsewhere/product/blob/{HEAD}/a.jpg"),
        format!("https://github.com/example/product/blob/{HEAD}/a.jpg"),
        format!("https://github.com/contributor/product/blob/{BASE}/a.jpg"),
        format!(
            "https://github.com/example/product/blob/{}/a.jpg",
            "c".repeat(40)
        ),
        format!("https://github.com/example/product/blob/{BASE}/%2e%2e/a.jpg"),
        format!("https://github.com/example/product/blob/{BASE}/a.jpg?not=raw"),
        format!("https://github.com:443/example/product/blob/{BASE}/a.jpg"),
        "https://github.com/example/product/blob/main/a.jpg".into(),
        "https://example.test/a.jpg".into(),
        "https://github.com@example.test/a.jpg".into(),
        "http://user-images.githubusercontent.com/a.jpg".into(),
        "https://user-images.githubusercontent.com.evil.test/a.jpg".into(),
        "https://user-images.githubusercontent.com?q=/a.jpg".into(),
        "file:///Users/example/image.jpg".into(),
        "data:image/jpeg;base64,abc".into(),
        "//example.test/a.jpg".into(),
        "/Users/example/image.jpg".into(),
        "C:/images/image.jpg".into(),
        "images\\a.jpg".into(),
        "../a.jpg".into(),
        "shots/a%2fb.jpg".into(),
        "shots/a%5cb.jpg".into(),
        "shots/a%252fb.jpg".into(),
        "shots/a%00b.jpg".into(),
        "shots/a.jpg?raw=true".into(),
        "shots/a.jpg#fragment".into(),
    ] {
        assert!(scope.resolve(&src).is_none(), "{src}");
    }
    let mut missing_head = detail();
    missing_head.head_repo_name_with_owner = None;
    assert!(MarkdownImageScope::new(&missing_head)
        .resolve("shot.jpg")
        .is_none());
}

#[test]
fn authenticated_redirect_and_non_github_api_base_are_unavailable() {
    let scope = MarkdownImageScope::new(&detail());
    let image = scope.resolve("shot.jpg").unwrap();
    let transport = Arc::new(Transport {
        status: Some(302),
        ..Transport::default()
    });
    for base in ["https://api.github.com", "https://example.test"] {
        let client = GitHubClient::with(
            transport.clone(),
            Arc::new(StaticTokenProvider::new("fake")),
            base,
        );
        assert!(image.read(&client).is_none());
    }
    assert_eq!(transport.requests.lock().unwrap().len(), 1);
}

#[test]
fn public_attachments_validate_each_redirect() {
    let input = "https://github.com/user-attachments/assets/00000000-0000-0000-0000-000000000001";
    let cdn = "https://private-user-images.githubusercontent.com/abc.jpg?sig=fake";
    let scope = MarkdownImageScope::new(&detail());
    assert!(matches!(scope.resolve(input).unwrap().0, Target::Public(_)));
    assert!(scope
        .resolve("https://github.com/user-attachments/assets/../login")
        .is_none());

    for (location, expected) in [
        (cdn, Some(b"fixture".to_vec())),
        ("https://example.test/abc.jpg", None),
    ] {
        let mut requests = Vec::new();
        let result = read_public(input, |url, timeout| {
            assert!(timeout <= MEDIA_TIMEOUT);
            requests.push(url.to_string());
            if url == input {
                format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\n\r\n")
                    .parse()
                    .ok()
            } else {
                assert_eq!(url, cdn);
                ureq::Response::new(200, "OK", "fixture").ok()
            }
        });
        assert_eq!(result, expected);
        assert_eq!(requests.len(), 1 + usize::from(result.is_some()));
    }
}

#[test]
fn bounds_even_a_body_without_a_content_length() {
    let declared: ureq::Response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
        MAX_IMAGE_BYTES + 1
    )
    .parse()
    .unwrap();
    assert!(read_media_body(declared).is_none());
    let body = "x".repeat(MAX_IMAGE_BYTES + 1);
    let oversized: ureq::Response = format!("HTTP/1.1 200 OK\r\n\r\n{body}").parse().unwrap();
    assert!(read_media_body(oversized).is_none());
}
