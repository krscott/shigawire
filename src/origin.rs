use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use shigawire::Source;

/// Optional provenance for a single session item.
#[derive(clap::Args, Default)]
#[command(next_help_heading = "Session source")]
pub struct Origin {
    /// Machine where the memory originated (defaults to the short hostname).
    #[arg(long)]
    machine: Option<String>,
    /// Agent runtime (auto-detected for Codex and Claude Code).
    #[arg(long)]
    harness: Option<String>,
    /// Model that produced the memory.
    #[arg(long)]
    model: Option<String>,
    /// Session ID assigned by the harness.
    #[arg(long)]
    native_session: Option<String>,
    /// T3 environment ID for the thread.
    #[arg(long)]
    t3_environment: Option<String>,
    /// T3 thread ID (defaults to T3CODE_THREAD_ID).
    #[arg(long)]
    t3_thread: Option<String>,
    /// Specific message or session item ID.
    #[arg(long)]
    item_id: Option<String>,
}

impl Origin {
    pub fn sources(self, references: Vec<String>) -> Vec<Source> {
        let origin = self.resolve(
            || hostname::get().ok()?.into_string().ok(),
            |name| std::env::var(name).ok(),
        );
        let mut sources = Vec::new();
        if origin != Source::default() {
            sources.push(origin);
        }
        sources.extend(references.into_iter().map(|reference| Source {
            reference: Some(reference),
            ..Source::default()
        }));
        sources
    }

    fn resolve(
        mut self,
        machine: impl FnOnce() -> Option<String>,
        var: impl Fn(&str) -> Option<String>,
    ) -> Source {
        self.infer(machine, var);
        Source {
            machine: self.machine,
            harness: self.harness,
            model: self.model,
            native_session: self.native_session,
            t3_environment: self.t3_environment,
            t3_thread: self.t3_thread,
            item_id: self.item_id,
            reference: None,
        }
    }

    fn infer(
        &mut self,
        machine: impl FnOnce() -> Option<String>,
        var: impl Fn(&str) -> Option<String>,
    ) {
        // A conflicting flag may describe a different conversation. Don't
        // combine it with the current machine, session or thread.
        let thread =
            var("T3CODE_THREAD_ID").filter(|id| id.len() <= 512 && identifier(id, b"-_.:%"));
        if let (Some(explicit), Some(current)) = (&self.t3_thread, &thread)
            && explicit != current
        {
            return;
        }

        // Nested harnesses may inherit more than one valid session.
        let mut sessions = [
            ("codex", "CODEX_THREAD_ID"),
            ("claude-code", "CLAUDE_CODE_SESSION_ID"),
        ]
        .into_iter()
        .filter_map(|(name, key)| {
            let id = var(key)?;
            uuid::NonNilUuid::new(id.parse().ok()?)?;
            (id.len() == 36).then_some((name, id))
        })
        .peekable();
        let has_session = sessions.peek().is_some();
        let mut matching = sessions.filter(|(name, id)| {
            self.harness
                .as_ref()
                .is_none_or(|h| h.eq_ignore_ascii_case(name))
                && self
                    .native_session
                    .as_ref()
                    .is_none_or(|s| s.eq_ignore_ascii_case(id))
        });
        match (matching.next(), matching.next()) {
            (None, _) if has_session => return,
            (Some((name, id)), None) => {
                self.harness.get_or_insert_with(|| name.into());
                self.native_session.get_or_insert(id);
            }
            _ => {}
        }
        if self.t3_thread.is_none() {
            self.t3_thread = thread;
        }
        if self.machine.is_none() {
            self.machine = machine().and_then(|host| {
                let short = host.split('.').next()?;
                identifier(short, b"-_").then(|| short.to_owned())
            });
        }
    }
}

fn identifier(value: &str, punctuation: &[u8]) -> bool {
    value.bytes().any(|b| b.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
}

pub fn t3_link(source: &Source) -> Option<String> {
    const ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    let environment = source.t3_environment.as_deref()?;
    let thread = source.t3_thread.as_deref()?;
    // URL parsers normalize whole dot segments even when percent encoded.
    if [environment, thread]
        .iter()
        .any(|s| matches!(*s, "." | ".."))
    {
        return None;
    }
    Some(format!(
        "https://app.t3.codes/threads/{}/{}",
        utf8_percent_encode(environment, ESCAPE),
        utf8_percent_encode(thread, ESCAPE)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "12345678-1234-4123-8123-123456789abc";

    #[test]
    fn missing_and_malformed_metadata_are_optional() {
        for value in [
            None,
            Some(""),
            Some(" "),
            Some("a\nb"),
            Some("https://example.org"),
            Some("/path"),
            Some(&"a".repeat(513)[..]),
        ] {
            let source = Origin::default().resolve(|| None, |_| value.map(String::from));
            assert_eq!(source, Source::default());
        }
        let source = Origin::default().resolve(
            || Some("example.test.invalid".into()),
            |key| matches!(key, "CODEX_SESSION_ID" | "CODEX_TOOL_CALL_ID").then(|| SESSION.into()),
        );
        assert_eq!(
            source,
            Source {
                machine: Some("example".into()),
                ..Source::default()
            }
        );
    }

    #[test]
    fn ignore_invalid_machine_names() {
        for name in ["", ".example", "bad name", "/path", "a\\b", "(none)"] {
            assert_eq!(
                Origin::default().resolve(|| Some(name.into()), |_| None),
                Source::default()
            );
        }
    }

    #[test]
    fn conflicting_ids_do_not_join_different_conversations() {
        let ambient = |key: &str| match key {
            "CODEX_THREAD_ID" => Some(SESSION.into()),
            "T3CODE_THREAD_ID" => Some("thread:example%3Achild".into()),
            _ => None,
        };
        let native = Origin {
            native_session: Some("other".into()),
            ..Origin::default()
        };
        assert_eq!(
            native.resolve(|| panic!(), ambient),
            Source {
                native_session: Some("other".into()),
                ..Source::default()
            }
        );
        let thread = Origin {
            t3_thread: Some("other".into()),
            ..Origin::default()
        };
        assert_eq!(
            thread.resolve(|| panic!(), ambient),
            Source {
                t3_thread: Some("other".into()),
                ..Source::default()
            }
        );
    }

    #[test]
    fn infer_only_unambiguous_native_sessions() {
        let both = |key: &str| match key {
            "CLAUDE_CODE_SESSION_ID" => Some(SESSION.into()),
            "CODEX_THREAD_ID" => Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into()),
            _ => None,
        };
        assert_eq!(Origin::default().resolve(|| None, both), Source::default());
        let claude = Origin::default().resolve(
            || None,
            |key| (key == "CLAUDE_CODE_SESSION_ID").then(|| SESSION.into()),
        );
        assert_eq!(claude.harness.as_deref(), Some("claude-code"));
        assert_eq!(claude.native_session.as_deref(), Some(SESSION));
        let explicit = Origin {
            harness: Some("claude-code".into()),
            ..Origin::default()
        };
        assert_eq!(explicit.resolve(|| None, both), claude);
    }

    #[test]
    fn explicit_metadata_wins_and_does_not_mix_harnesses() {
        let ambient = |key: &str| (key == "CODEX_THREAD_ID").then(|| SESSION.into());
        let origin = Origin {
            harness: Some("other".into()),
            machine: Some("example".into()),
            ..Origin::default()
        };
        let source = origin.resolve(|| panic!(), ambient);
        assert_eq!(source.machine.as_deref(), Some("example"));
        assert_eq!(source.harness.as_deref(), Some("other"));
        assert!(source.native_session.is_none());
    }

    #[test]
    fn percent_signs_in_delegated_thread_ids_are_literal() {
        let origin = Origin {
            t3_environment: Some("example".into()),
            ..Origin::default()
        };
        let source = origin.resolve(
            || None,
            |key| (key == "T3CODE_THREAD_ID").then(|| "thread:example%3Achild".into()),
        );
        assert_eq!(
            t3_link(&source).as_deref(),
            Some("https://app.t3.codes/threads/example/thread%3Aexample%253Achild")
        );
    }

    #[test]
    fn link_requires_two_segments_and_never_adds_an_item_anchor() {
        let mut source = Source {
            t3_thread: Some("thread:#?%/é".into()),
            item_id: Some("item".into()),
            ..Source::default()
        };
        assert_eq!(t3_link(&source), None);
        source.t3_environment = Some("a b/\\%".into());
        assert_eq!(
            t3_link(&source).as_deref(),
            Some("https://app.t3.codes/threads/a%20b%2F%5C%25/thread%3A%23%3F%25%2F%C3%A9")
        );
        source.t3_thread = Some("..".into());
        assert_eq!(t3_link(&source), None);
        source.t3_thread = None;
        assert_eq!(t3_link(&source), None);
    }
}
