use super::*;
use crate::github::client::{
    GitHubClient, HttpRequest, HttpResponse, HttpTransport, StaticTokenProvider,
};
use crate::PRRef;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[test]
fn github_documented_patterns() {
    let rules = CodeOwners::parse(
        r#"
        # Default owners for every file.
        * @alice @bob
        *.js @javascript # JS owner, not the default owners
        *.go owners@example.com
        *.txt @org/writers
        /build/logs/ @build
        docs/* docs@example.com
        apps/ @apps
        /scripts/ @tools @dev
        **/logs @logs
        /build/logs/ @build
        /apps/github
        "#,
    );
    for (path, expected) in [
        ("main.rs", &["@alice", "@bob"][..]),
        ("src/main.js", &["@javascript"]),
        ("src/nested/main.go", &["owners@example.com"]),
        ("a/b/readme.txt", &["@org/writers"]),
        ("build/logs/nested/file", &["@build"]),
        ("nested/build/logs/file", &["@logs"]),
        ("docs/start.md", &["docs@example.com"]),
        ("docs/build/troubleshooting.md", &["@alice", "@bob"]),
        ("src/docs/start.md", &["@alice", "@bob"]),
        ("nested/apps/example/main.swift", &["@apps"]),
        ("scripts/ops/health.sh", &["@tools", "@dev"]),
        ("logs/file", &["@logs"]),
        ("logs", &["@logs"]),
        ("apps/github/examples/file", &[]),
        ("apps/github-old/file", &["@apps"]),
        ("nested/apps/github/file", &["@apps"]),
    ] {
        assert_eq!(rules.owners_for(path), expected, "{path}");
    }

    let rules = CodeOwners::parse("/docs/ @docs\n/apps/ @apps\n/apps/github @site");
    assert_eq!(rules.owners_for("docs/nested/start.md"), ["@docs"]);
    assert!(rules.owners_for("src/docs/start.md").is_empty());
    assert_eq!(rules.owners_for("apps/github/examples/file"), ["@site"]);
}

#[test]
fn matches_path_components_and_wildcards() {
    for (pattern, yes, no) in [
        (
            "README",
            &["README", "dir/README", "dir/README/file"][..],
            &["XREADME", "Readme"][..],
        ),
        (
            "/README",
            &["README", "README/file"],
            &["dir/README", "Readme"],
        ),
        (
            "src/mod",
            &["src/mod", "src/mod/file"],
            &["src/module", "x/src/mod"],
        ),
        ("docs/", &["docs/a", "a/docs/b/c"], &["docs", "a/docs"]),
        ("/docs/", &["docs/a", "docs/b/c"], &["docs", "a/docs/b"]),
        ("/*", &["one"], &["one/two"]),
        (
            "docs/*/",
            &["docs/a/b", "docs/a/b/c"],
            &["docs/a", "a/docs/b/c"],
        ),
        (
            "docs/*.md",
            &["docs/a.md", "docs/a.md/b"],
            &["docs/sub/a.md"],
        ),
        (
            "src/*/test",
            &["src/a/test", "src/a/test/b"],
            &["src/test", "src/a/b/test"],
        ),
        ("src/**", &["src/a", "src/a/b"], &["src", "dir/src/b"]),
        (
            "src/**/test",
            &["src/test", "src/a/b/test/c"],
            &["src/a/tests", "dir/src/a/test"],
        ),
        (
            "**/a/**/b/*",
            &["a/b/c", "x/a/y/b/z", "a/b/a/b/c"],
            &["a/b", "a/b/c/d"],
        ),
        ("**", &["a", "a/b/c"], &[]),
        ("**/", &["a/b", "a/b/c"], &["a"]),
        ("f?o", &["foo", "a/féo", "foo/bar"], &["fo", "f/oo", "fxxo"]),
        ("a**z", &["a333z"], &["a/z"]),
    ] {
        let rules = CodeOwners::parse(&format!("{pattern} @matched"));
        for path in yes {
            assert_eq!(
                rules.owners_for(path),
                ["@matched"],
                "{pattern} should match {path}"
            );
        }
        for path in no {
            assert!(
                rules.owners_for(path).is_empty(),
                "{pattern} should not match {path}"
            );
        }
    }
}

#[test]
fn last_line_wins_across_literal_prefixes_and_global_rules() {
    let rules = CodeOwners::parse(
        "/src/file.c @exact\n*.c @global\n/src/ @src\n/src/file.c\n/src/file.c @last @same-line",
    );
    assert_eq!(rules.owners_for("src/file.c"), ["@last", "@same-line"]);
    assert_eq!(rules.owners_for("src/other.c"), ["@src"]);
    assert_eq!(rules.owners_for("other.c"), ["@global"]);

    let rules = CodeOwners::parse("/src/file.c @exact\n*.c @global\n/src/ @src\n*.c");
    assert!(rules.owners_for("src/file.c").is_empty());
}

#[test]
fn parses_escapes_owners_comments_and_bad_rules() {
    let rules = CodeOwners::parse(concat!(
        "\u{feff}  * @default\r\n",
        "  /docs/ @docs\r\n",
        "\t/docs/no-owner\t # intentional override\r\n",
        "/docs/other @correct @org/team-name named+tag@example.technology\r\n",
        "/docs/other invalid-owner @invalid\r\n",
        "/docs/other @valid @org/\r\n",
        "/docs/other name@@example.org\r\n",
        "/docs/other @/team\r\n",
        "!/docs/other @negation\r\n",
        r"\#file @escaped-comment",
        "\r\n",
        r"/docs/with\ space @space",
        "\r\n",
        r"/docs/a\*b @star",
        "\r\n",
        r"/docs/a\?b @question",
        "\r\n",
        r"/docs/back\\slash @backslash",
        "\r\n",
        "/docs/report#1 @hash\r\n",
        "/docs/[a-z] @brackets\r\n",
        "/docs/*** @invalid\r\n",
        "/docs//other @invalid\r\n",
        "/docs/other\\\r\n",
    ));
    for (path, expected) in [
        ("new", &["@default"][..]),
        ("#file", &["@default"]),
        ("docs/no-owner/file", &[]),
        (
            "docs/other",
            &["@correct", "@org/team-name", "named+tag@example.technology"],
        ),
        ("docs/with space", &["@space"]),
        ("docs/a*b", &["@star"]),
        ("docs/a?b", &["@question"]),
        (r"docs/back\slash", &["@backslash"]),
        ("docs/report#1", &["@hash"]),
        ("docs/[a-z]", &["@brackets"]),
        ("docs/a", &["@docs"]),
        ("", &[]),
        ("docs/", &[]),
    ] {
        assert_eq!(rules.owners_for(path), expected, "{path}");
    }
}

#[test]
fn repeated_wildcards_do_not_retry_exponentially() {
    let path = "a/".repeat(80) + "file";
    let source = format!("* @default\n{}missing @no-match", "**/a/".repeat(40));
    assert_eq!(CodeOwners::parse(&source).owners_for(&path), ["@default"]);
    let path = "a".repeat(220) + ".txt";
    let source = format!("* @default\n{}missing @no-match", "*a".repeat(110));
    assert_eq!(CodeOwners::parse(&source).owners_for(&path), ["@default"]);
}

type Reply = Result<HttpResponse, String>;

const COMMIT_ENDPOINT: &str = "git/commits/aabb";

struct FakeTransport(Mutex<VecDeque<(&'static str, Reply)>>);

impl HttpTransport for FakeTransport {
    fn send(&self, request: HttpRequest) -> Reply {
        let (path, reply) = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected REST call");
        assert_eq!(request.method, "GET");
        let (endpoint, media_type) = if path == COMMIT_ENDPOINT {
            (path.to_owned(), "application/vnd.github+json")
        } else {
            (
                format!("contents/{path}?ref=aabb"),
                "application/vnd.github.raw+json",
            )
        };
        assert_eq!(
            request.url,
            format!("https://api.github.com/repos/upstream/project/{endpoint}")
        );
        assert_eq!(request.header("Accept"), Some(media_type));
        reply
    }
}

fn fetch_with(
    replies: impl IntoIterator<Item = (&'static str, Reply)>,
) -> GitHubResult<Option<CodeOwners>> {
    let transport = Arc::new(FakeTransport(Mutex::new(replies.into_iter().collect())));
    let client = GitHubClient::with(
        transport.clone(),
        Arc::new(StaticTokenProvider::new("test-token")),
        "https://api.github.com",
    );
    let mut pr = PRDetail::new(
        PRRef::new("upstream", "project", 1),
        "PR",
        "title",
        "main",
        "changes",
        "aabb",
        "ccdd",
    );
    pr.head_repo_name_with_owner = Some("contributor/fork".into());
    let result = CodeOwners::fetch(&client, &pr);
    assert!(
        transport.0.lock().unwrap().is_empty(),
        "expected missing REST calls"
    );
    result
}

fn response(status: u16, body: impl Into<Vec<u8>>) -> Reply {
    Ok(HttpResponse {
        status,
        body: body.into(),
    })
}

fn absent(path: &'static str) -> (&'static str, Reply) {
    (path, response(404, "Not Found"))
}

#[test]
fn first_existing_location_wins_at_the_fork_pr_base_commit() {
    for (index, path) in LOCATIONS.iter().enumerate() {
        let replies = LOCATIONS[..index]
            .iter()
            .copied()
            .map(absent)
            .chain([(*path, response(200, "* @base-owner"))]);
        let owners = fetch_with(replies).unwrap().unwrap();
        assert_eq!(owners.owners_for("src/main.rs"), ["@base-owner"]);
    }
    let owners = fetch_with([(LOCATIONS[0], response(200, ""))])
        .unwrap()
        .unwrap();
    assert!(owners.owners_for("src/main.rs").is_empty());
    let owners = fetch_with([(LOCATIONS[0], response(200, "* not-an-owner"))])
        .unwrap()
        .unwrap();
    assert!(owners.owners_for("src/main.rs").is_empty());
}

fn fetch_after_three_404s(probe: Reply) -> GitHubResult<Option<CodeOwners>> {
    fetch_with(
        LOCATIONS
            .map(absent)
            .into_iter()
            .chain([(COMMIT_ENDPOINT, probe)]),
    )
}

#[test]
fn only_a_readable_base_commit_confirms_missing_codeowners() {
    assert!(fetch_after_three_404s(response(200, r#"{"sha":"aabb"}"#))
        .unwrap()
        .is_none());
    assert!(matches!(
        fetch_after_three_404s(response(404, "Not Found")),
        Err(GitHubError::Http(404, message)) if message.contains("Contents Read")
    ));
    for body in ["", "{}", r#"{"sha":"ccdd"}"#] {
        assert!(matches!(
            fetch_after_three_404s(response(200, body)),
            Err(GitHubError::Decoding(_))
        ));
    }
}

#[test]
fn base_commit_probe_preserves_other_api_errors() {
    for (reply, error) in [
        (response(401, ""), GitHubError::NotAuthenticated),
        (
            response(403, "Denied"),
            GitHubError::Http(403, "Denied".into()),
        ),
        (
            response(429, "Rate limited"),
            GitHubError::Http(429, "Rate limited".into()),
        ),
        (
            response(502, "Unavailable"),
            GitHubError::Http(502, "Unavailable".into()),
        ),
        (
            Err("timeout".into()),
            GitHubError::Transport("timeout".into()),
        ),
    ] {
        assert_eq!(fetch_after_three_404s(reply).unwrap_err(), error);
    }
}

#[test]
fn an_api_error_never_falls_through_to_another_location() {
    for (status, error) in [
        (401, GitHubError::Http(401, String::new())),
        (403, GitHubError::Http(403, String::new())),
        (500, GitHubError::Http(500, String::new())),
    ] {
        assert_eq!(
            fetch_with([absent(LOCATIONS[0]), (LOCATIONS[1], response(status, ""))]).unwrap_err(),
            error,
        );
    }
    assert_eq!(
        fetch_with([(LOCATIONS[0], Err("disconnected".into()))]).unwrap_err(),
        GitHubError::Transport("disconnected".into()),
    );
}

#[test]
fn malformed_and_oversized_files_are_not_absence() {
    for (body, reason) in [
        (vec![0xff], "UTF-8"),
        (vec![0], "NUL"),
        (vec![b'#'; SIZE_LIMIT], "under 3 MB"),
    ] {
        assert!(matches!(
            fetch_with([(LOCATIONS[0], response(200, body))]),
            Err(GitHubError::Decoding(message)) if message.contains(reason)
        ));
    }
}

#[test]
fn accepts_a_large_file_below_the_limit() {
    use std::fmt::Write as _;
    let mut source = String::new();
    let mut rule_count = 0;
    while source.len() + 50 < SIZE_LIMIT {
        writeln!(source, "/project/module-{rule_count}/ @org/developers").unwrap();
        rule_count += 1;
    }
    source.push('#');
    source.extend(std::iter::repeat_n(' ', SIZE_LIMIT - 1 - source.len()));
    let owners = fetch_with([(LOCATIONS[0], response(200, source))])
        .unwrap()
        .unwrap();
    assert_eq!(
        owners.owners_for("project/module-0/src/first.rs"),
        ["@org/developers"]
    );
    assert_eq!(
        owners.owners_for(&format!("project/module-{}/last.txt", rule_count - 1)),
        ["@org/developers"],
    );
    assert!(owners.owners_for("project/not-owned/src/lib.rs").is_empty());
    for module in (0..rule_count).step_by(23) {
        assert_eq!(
            owners.owners_for(&format!("project/module-{module}/src/lib.rs")),
            ["@org/developers"],
        );
    }
}
