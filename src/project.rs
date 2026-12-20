//! Filter visible memories by project before ranking. Matching project
//! exceptions and global memories coexist. Neither overrides the other.
//! Capture uses [`Scope::default`] (global) unless given an explicit scope.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use crate::Scope;

pub(crate) fn validate_identity(id: &str) -> Result<(), &'static str> {
    if id.is_empty() || id.trim() != id || id.contains(char::is_control) {
        return Err("project identities cannot be empty, padded or contain control characters");
    }
    Ok(())
}

/// The projects to include alongside global memories.
#[derive(Debug, PartialEq, Eq)]
pub enum Recall {
    Projects(BTreeSet<String>),
    All,
}

impl Recall {
    /// Use an explicit identity (e.g. a monorepo component) in place of Git
    /// discovery. Supply a project key, never a remote URL or credentials.
    /// An unrecognized directory selects global memories alone.
    pub fn current(directory: &Path, override_id: Option<&str>) -> Result<Self, &'static str> {
        let current = match override_id {
            Some(id) => {
                validate_identity(id)?;
                Some(id.to_owned())
            }
            None => git_project(directory),
        };
        Ok(Self::Projects(current.into_iter().collect()))
    }

    /// Opt into an additional project by its exact identity.
    pub fn include(&mut self, id: &str) -> Result<(), &'static str> {
        validate_identity(id)?;
        if let Self::Projects(projects) = self {
            projects.insert(id.to_owned());
        }
        Ok(())
    }

    pub fn matches(&self, scope: &Scope) -> bool {
        match (self, scope) {
            (_, Scope::Global) | (Self::All, _) => true,
            (Self::Projects(selected), Scope::Projects(projects)) => {
                !selected.is_disjoint(projects)
            }
        }
    }
}

/// Read the repository's own fetch URLs locally, without includes, push URLs,
/// user-specific rewrites or network access. Prefer origin (the fork) over
/// upstream. Otherwise require a single URL. Missing Git, unreadable config,
/// ambiguous or unsupported remotes all leave the project unknown.
///
/// Keys are lowercase host plus case-preserved namespace and repository.
/// Use an explicit identity for aliases, custom ports or local repositories.
pub fn git_project(directory: &Path) -> Option<String> {
    // Keep ambient Git overrides and tracing out of discovery. Capture both
    // streams: even Git diagnostics can contain credentials.
    let output = Command::new("git")
        .current_dir(directory)
        .env_clear()
        .env("PATH", std::env::var_os("PATH")?)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "config",
            "--local",
            "--no-includes",
            "--null",
            "--get-regexp",
            r"^remote\..+\.url$",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let config = std::str::from_utf8(&output.stdout).ok()?;
    let mut urls = config
        .split_terminator('\0')
        .map(|entry| entry.split_once('\n'));
    let mut origins = urls
        .clone()
        .flatten()
        .filter(|(key, _)| *key == "remote.origin.url");
    let url = match origins.next() {
        Some((_, url)) if origins.next().is_none() => url,
        None => {
            let (_, url) = urls.next()??;
            if urls.next().is_some() {
                return None;
            }
            url
        }
        _ => return None,
    };
    remote_key(url)
}

fn remote_key(url: &str) -> Option<String> {
    if url.contains(['?', '#', '\\']) || url.contains(char::is_control) {
        return None;
    }
    let (host, path) = if let Some((scheme, rest)) = url.split_once("://") {
        let port = match scheme {
            "https" => ":443",
            "ssh" => ":22",
            _ => return None,
        };
        let (authority, path) = rest.split_once('/')?;
        let host = without_user(authority)?;
        (host.strip_suffix(port).unwrap_or(host), path)
    } else {
        // scp syntax. Require a qualified host to avoid drive letters and
        // ambiguous scheme or local path prefixes.
        let (authority, path) = url.split_once(':')?;
        let host = without_user(authority)?;
        if !host.contains('.') {
            return None;
        }
        (host, path)
    };

    if !host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return None;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    if !path.contains('/')
        || !path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    {
        return None;
    }
    Some(format!("{}/{path}", host.to_ascii_lowercase()))
}

fn without_user(authority: &str) -> Option<&str> {
    match authority.split_once('@') {
        Some((user, _)) if user.contains('/') || user.is_empty() => None,
        Some((_, host)) => Some(host),
        None => Some(authority),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_transports_share_a_key_without_userinfo() {
        for remote in [
            "git@EXAMPLE.org:Team/sub/repo.git",
            "example.org:Team/sub/repo",
            "ssh://git@example.org:22/Team/sub/repo.git",
            "https://example.org/Team/sub/repo.git/",
            "https://user:synthetic%40secret@Example.org:443/Team/sub/repo",
        ] {
            assert_eq!(
                remote_key(remote).as_deref(),
                Some("example.org/Team/sub/repo")
            );
        }
    }

    #[test]
    fn reject_local_unsupported_and_ambiguous_remotes() {
        for remote in [
            "/tmp/team/repo",
            "../git@example.org:team/repo",
            "C:/team/repo",
            "file:///team/repo",
            "ext::helper example.org/team/repo",
            "ssh://example.org:2222/team/repo",
            "https://example.org/repo",
            "https://example.org/team/.git",
            "https://example.org/team/../repo",
            "https://example.org//team/repo",
            "https://example.org/team/repo?token=synthetic",
            "https://example.org/team/repo#fragment",
            "https://user@secret@example.org/team/repo",
            "https://example.org/team%2Frepo/name",
            "git@example.org:team/repo\nother",
        ] {
            assert_eq!(remote_key(remote), None, "{remote}");
        }
    }
}
