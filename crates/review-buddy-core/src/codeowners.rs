//! Declared GitHub CODEOWNERS at a pull request's base revision.

use std::collections::HashMap;
use std::iter::once;

use crate::github::client::{GitHubAPI, GitHubError, GitHubResult};
use crate::PRDetail;

const LOCATIONS: [&str; 3] = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];
const SIZE_LIMIT: usize = 3_000_000;

#[derive(Clone, Debug)]
pub struct CodeOwners {
    rules_by_prefix: HashMap<String, Vec<Rule>>,
}

impl CodeOwners {
    /// Parses rules in declaration order, skipping invalid lines.
    pub fn parse(source: &str) -> Self {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut rules_by_prefix: HashMap<String, Vec<Rule>> = HashMap::new();
        for rule in source.lines().enumerate().filter_map(Rule::parse) {
            rules_by_prefix
                .entry(rule.pattern.fixed_prefix())
                .or_default()
                .push(rule);
        }
        Self { rules_by_prefix }
    }

    /// Returns the last matching declaration for a repository-relative file path.
    /// An ownerless declaration overrides earlier rules.
    pub fn owners_for(&self, path: &str) -> &[String] {
        let components: Vec<_> = path.split('/').collect();
        if components.iter().any(|component| component.is_empty()) {
            return &[];
        }
        // Literal prefixes let us skip rules for unrelated directories.
        // A more specific prefix doesn't outrank a declaration on a later line.
        let prefixes = once(path)
            .chain(path.rmatch_indices('/').map(|(i, _)| &path[..i]))
            .chain(once(""));
        let mut latest: Option<&Rule> = None;
        for rules in prefixes.filter_map(|prefix| self.rules_by_prefix.get(prefix)) {
            if let Some(rule) = rules
                .iter()
                .rev()
                .take_while(|rule| latest.is_none_or(|matched| rule.line > matched.line))
                .find(|rule| rule.pattern.matches(&components))
            {
                latest = Some(rule);
            }
        }
        latest.map_or(&[], |rule| rule.owners.as_slice())
    }

    /// Fetches the first existing CODEOWNERS file at the PR's base commit.
    /// Returns None only when all paths are absent and the base commit is readable.
    pub fn fetch(api: &dyn GitHubAPI, pr: &PRDetail) -> GitHubResult<Option<Self>> {
        if pr.base_oid.is_empty() {
            return Err(GitHubError::InvalidResponse);
        }
        for path in LOCATIONS {
            let bytes =
                match api.file_contents(&pr.pr_ref.owner, &pr.pr_ref.repo, path, &pr.base_oid) {
                    Err(GitHubError::NotFound) => continue,
                    result => result?,
                };
            if bytes.len() >= SIZE_LIMIT {
                return Err(GitHubError::Decoding(format!("{path} must be under 3 MB")));
            }
            let source = std::str::from_utf8(&bytes).map_err(|err| {
                GitHubError::Decoding(format!("{path} is not valid UTF-8: {err}"))
            })?;
            if source.contains('\0') {
                return Err(GitHubError::Decoding(format!("{path} contains NUL bytes")));
            }
            return Ok(Some(Self::parse(source)));
        }
        // GitHub can hide a Contents Read denial behind the same 404 as a missing file.
        api.confirm_contents_access(&pr.pr_ref.owner, &pr.pr_ref.repo, &pr.base_oid)
            .map_err(|err| match err {
                GitHubError::NotFound => GitHubError::Http(
                    404,
                    "Could not read the PR base commit to confirm CODEOWNERS is absent. Check the GitHub token's Contents Read permission and retry.".into(),
                ),
                other => other,
            })?;
        Ok(None)
    }
}

#[derive(Clone, Debug)]
struct Rule {
    line: usize,
    pattern: Pattern,
    owners: Vec<String>,
}

impl Rule {
    fn parse((number, line): (usize, &str)) -> Option<Self> {
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with(['#', '!']) || line.starts_with(r"\#") {
            return None;
        }
        // A backslash can keep whitespace inside the pattern.
        let mut escaped = false;
        let end = line.find(|c| {
            let quoted = escaped;
            escaped = !quoted && c == '\\';
            !quoted && matches!(c, ' ' | '\t')
        });
        let (pattern, rest) = line.split_at(end.unwrap_or(line.len()));
        let owners = rest
            .split('#')
            .next()?
            .split_ascii_whitespace()
            .map(|owner| valid_owner(owner).then(|| owner.to_owned()))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            line: number,
            pattern: Pattern::parse(pattern)?,
            owners,
        })
    }
}

fn valid_owner(owner: &str) -> bool {
    if let Some(handle) = owner.strip_prefix('@') {
        // Validate the declaration's shape, not whether the account or team exists.
        let name = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        };
        return handle
            .split_once('/')
            .map_or_else(|| name(handle), |(org, team)| name(org) && name(team));
    }
    let Some((local, domain)) = owner.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b))
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Any,
    File,
    Directory,
}

#[derive(Clone, Debug)]
struct Pattern {
    anchored: bool,
    components: Vec<Component>,
    end: End,
}

impl Pattern {
    fn parse(pattern: &str) -> Option<Self> {
        let rooted = pattern.starts_with('/');
        let directory = pattern.ends_with('/');
        let body = pattern.strip_prefix('/').unwrap_or(pattern);
        let body = body.strip_suffix('/').unwrap_or(body);
        let mut anchored = rooted || body.contains('/');
        let mut components = body
            .split('/')
            .map(Component::parse)
            .collect::<Option<Vec<_>>>()?;

        let end = if components
            .last()
            .is_some_and(|c| matches!(c, Component::Recursive))
        {
            // A trailing /** requires a descendant, not the file named by its prefix.
            while components
                .last()
                .is_some_and(|c| matches!(c, Component::Recursive))
            {
                components.pop();
            }
            if components.is_empty() {
                anchored = true;
                if directory {
                    components.push(Component::Star);
                    End::Directory
                } else {
                    End::Any
                }
            } else {
                End::Directory
            }
        } else if directory {
            End::Directory
        } else if matches!(components.last(), Some(Component::Star)) {
            // A bare final * matches immediate files, unlike a directory match.
            End::File
        } else {
            End::Any
        };
        Some(Self {
            anchored,
            components,
            end,
        })
    }

    fn fixed_prefix(&self) -> String {
        let mut prefix = String::new();
        if self.anchored {
            for component in &self.components {
                let Component::Literal(literal) = component else {
                    break;
                };
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(literal);
            }
        }
        prefix
    }

    fn matches(&self, path: &[&str]) -> bool {
        let path = if self.end == End::Directory {
            &path[..path.len() - 1]
        } else {
            path
        };
        if !self.anchored {
            let part = &self.components[0];
            return if self.end == End::File {
                part.matches(path[path.len() - 1])
            } else {
                path.iter().any(|name| part.matches(name))
            };
        }

        // Only the most recent ** needs a retry. It can absorb any additional
        // components without reconsidering the earlier stars.
        let mut pattern = self.components.as_slice();
        let mut i = 0;
        let mut retry = None;
        loop {
            match pattern.split_first() {
                None if self.end != End::File || i == path.len() => return true,
                Some((Component::Recursive, rest)) => {
                    pattern = rest;
                    retry = Some((rest, i));
                    continue;
                }
                Some((part, rest)) if path.get(i).is_some_and(|name| part.matches(name)) => {
                    pattern = rest;
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let Some((rest, start)) = &mut retry else {
                return false;
            };
            if *start == path.len() {
                return false;
            }
            *start += 1;
            i = *start;
            pattern = rest;
        }
    }
}

#[derive(Clone, Debug)]
enum Component {
    Literal(Box<str>),
    Glob(Box<[Atom]>),
    Star,
    Recursive,
}

#[derive(Clone, Debug)]
enum Atom {
    Literal(char),
    One,
    Many,
}

impl Component {
    fn parse(text: &str) -> Option<Self> {
        if text.is_empty() || matches!(text, "." | "..") || text.contains('\0') {
            return None;
        }
        if text == "**" {
            return Some(Self::Recursive);
        }
        if text == "*" {
            return Some(Self::Star);
        }
        if !text.contains(['*', '?', '\\']) {
            return Some(Self::Literal(text.into()));
        }
        let mut atoms = Vec::new();
        let mut chars = text.chars();
        let mut stars = 0;
        while let Some(c) = chars.next() {
            if c == '*' {
                stars += 1;
                if stars > 2 {
                    return None;
                }
                if stars == 1 {
                    atoms.push(Atom::Many);
                }
            } else {
                stars = 0;
                atoms.push(match c {
                    '\\' => Atom::Literal(chars.next()?),
                    '?' => Atom::One,
                    c => Atom::Literal(c), // Brackets are literal, not character classes.
                });
            }
        }
        Some(Self::Glob(atoms.into_boxed_slice()))
    }

    fn matches(&self, name: &str) -> bool {
        let mut pattern = match self {
            Self::Literal(literal) => return name == literal.as_ref(),
            Self::Glob(atoms) => atoms.as_ref(),
            Self::Star => return true,
            Self::Recursive => unreachable!(),
        };
        // Like ** at the path level, * only retries from its latest position.
        let mut chars = name.chars();
        let mut retry = None;
        loop {
            match (pattern.split_first(), chars.clone().next()) {
                (None, None) => return true,
                (Some((Atom::Many, rest)), _) => {
                    pattern = rest;
                    retry = Some((rest, chars.clone()));
                    continue;
                }
                (Some((Atom::One, rest)), Some(_)) => pattern = rest,
                (Some((Atom::Literal(want), rest)), Some(got)) if *want == got => pattern = rest,
                _ => {
                    let Some((rest, start)) = &mut retry else {
                        return false;
                    };
                    if start.next().is_none() {
                        return false;
                    }
                    pattern = rest;
                    chars = start.clone();
                    continue;
                }
            }
            chars.next();
        }
    }
}

#[cfg(test)]
mod tests;
