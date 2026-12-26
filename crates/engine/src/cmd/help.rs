//! Help menu commands (the frontend opens `Event::OpenUrl`).

use serde_json::json;

use super::{CommandSpec, always};
use crate::links;
use crate::{Event, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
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
