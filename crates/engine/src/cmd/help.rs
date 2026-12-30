//! Help menu commands (the frontend opens `Event::OpenUrl`).

use serde_json::{Value, json};

use super::{CommandSpec, always, help_pages};
use crate::links;
use crate::{EngineError, Event, Result, Session, cmd};

const REPOSITORY: &str = "https://github.com/Dauie/aha-effectcraft";
const NO_HELP: &str = "This build has no help pages.";
const PAGES: &[(&str, &str)] =
    &[("scripting", "docs/control-protocol.md"), ("expressions", "docs/scripting-parity.md"), ("effects", "docs/effects.md"), ("agents", "docs/agents.md")];

fn docs_at(s: &mut Session, p: &Value, commit: Option<&str>) -> Result<Value> {
    let commit = commit.ok_or_else(|| EngineError::Other(NO_HELP.into()))?;
    let name = p.get("page").and_then(Value::as_str).unwrap_or("help");
    let page =
        PAGES.iter().find_map(|(key, page)| (*key == name).then_some(*page)).ok_or_else(|| EngineError::Other("Choose a specific help reference.".into()))?;
    let url = help_pages::address(REPOSITORY, page, Some(commit)).ok_or_else(|| EngineError::Other(NO_HELP.into()))?;
    s.events.push(Event::OpenUrl(url.clone()));
    Ok(json!({"url": url}))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("help.docs", "Aha Parallax Help...", ["Help"], None, "{page: scripting|expressions|effects|agents}", always, |s, p| docs_at(
            s,
            p,
            help_pages::BUILT_FROM
        )),
        cmd!("help.originalSource", "Original EffectCraft Source", [], None, "{} → the source of the project this edition is made from", always, |s, _| {
            s.events.push(Event::OpenUrl(links::ORIGINAL_SOURCE.into()));
            Ok(json!({"url": links::ORIGINAL_SOURCE}))
        }),
        cmd!("help.inAppTutorials", "In-App Tutorials...", ["Help"], None, "{} → the Home screen's Learn tab", always, |s, p| super::frontend(
            s,
            "help.inAppTutorials",
            p
        )),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn every_help_page_exists_at_its_repository_path() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (key, page) in PAGES {
            assert!(root.join(page).is_file(), "{key}: {page}");
        }
    }

    #[test]
    fn help_requests_open_the_forks_exact_build_revision() {
        let mut s = Session::default();
        for (key, page) in PAGES {
            let expected = format!("https://github.com/Dauie/aha-effectcraft/blob/{REVISION}/{page}");
            let result = docs_at(&mut s, &json!({"page": key}), Some(REVISION)).unwrap();
            assert_eq!(result["url"], expected);
            assert!(s.drain_events().into_iter().any(|e| matches!(e, Event::OpenUrl(url) if url == expected)));
        }
    }

    #[test]
    fn registered_help_command_uses_the_build_commit() {
        let mut s = Session::default();
        let result = s.execute("help.docs", json!({"page": "agents"}));
        let opened = s.drain_events().into_iter().find_map(|e| if let Event::OpenUrl(url) = e { Some(url) } else { None });
        if let Some(url) = help_pages::address(REPOSITORY, "docs/agents.md", help_pages::BUILT_FROM) {
            assert_eq!(result.unwrap()["url"], url);
            assert_eq!(opened.as_deref(), Some(url.as_str()));
        } else {
            assert_eq!(result.unwrap_err().to_string(), "This build has no help pages.");
            assert_eq!(opened, None);
        }
    }

    #[test]
    fn help_without_a_commit_or_with_the_retired_page_opens_nothing() {
        let mut s = Session::default();
        for commit in [None, Some("main")] {
            let error = docs_at(&mut s, &json!({"page": "effects"}), commit).unwrap_err();
            assert_eq!(error.to_string(), "This build has no help pages.");
        }
        assert!(docs_at(&mut s, &json!({"page": "help"}), Some(REVISION)).is_err());
        assert!(!s.drain_events().into_iter().any(|e| matches!(e, Event::OpenUrl(_))));
    }
}
