//! Synchronous project edits for the editor connection. The caller owns consent.

use effectcraft_keyframe::Value as KeyValue;
use effectcraft_project::{ItemId, LayerId};
use serde::Deserialize;
use serde_json::Value;

use crate::{EngineError, Result, Session, cmd};

pub(super) fn spec() -> super::CommandSpec {
    cmd!("editor.applyLocalEdit", "Edit Project", [], None, "{action, comp, layer?, x?}", super::has_comp, run)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum Edit {
    MoveFinalKeyX { comp: u64, layer: u64, x: i32 },
    ShortenOneFrame { comp: u64 },
}

impl Session {
    /// Compare this value only within the same live editor session. It is not a grant.
    pub fn project_stamp(&self) -> String {
        format!("{}:{}", self.script_ui.project_epoch, self.revision)
    }

    /// Check the stamp and finish the edit under the same exclusive session borrow.
    /// Do not accept engine command names, output paths, or network destinations here.
    pub fn apply_scoped_edit(&mut self, expected: &str, edit: Value) -> Result<String> {
        if expected != self.project_stamp() {
            return Err(EngineError::Other("The project changed. Inspect it again before editing.".into()));
        }
        self.execute_checked("editor.applyLocalEdit", edit)?;
        Ok(self.project_stamp())
    }
}

// Journal the edit, not its freshness stamp. Replay operates on a different session.
fn run(s: &mut Session, params: &Value) -> Result<Value> {
    let edit: Edit = serde_json::from_value(params.clone()).map_err(|_| EngineError::Other("Unsupported scoped edit or parameters".into()))?;
    match edit {
        Edit::MoveFinalKeyX { comp, layer, x } => {
            // A generic property edit can also move selected keys. This edit changes only the final stored key.
            s.edit("Move final position key", None, |project, _| {
                let l = project.comp_mut(ItemId(comp)).and_then(|c| c.layer_mut(LayerId(layer))).ok_or(EngineError::NoComp)?;
                if l.switches.locked || l.transform().is_some_and(|t| t.get("positionX").is_some()) {
                    return Err(EngineError::Other("The layer is locked or uses separate position dimensions".into()));
                }
                let key = l
                    .props
                    .prop_mut("transform/position")
                    .filter(|p| p.expr.is_none() && !p.keys.iter().any(|k| k.roving))
                    .and_then(|p| p.keys.last_mut())
                    .filter(|k| !k.muted)
                    .ok_or_else(|| EngineError::Other("The layer has no editable final position key".into()))?;
                let current = match &mut key.value {
                    KeyValue::Vec2(v) => &mut v[0],
                    KeyValue::Vec3(v) => &mut v[0],
                    _ => return Err(EngineError::Other("Expected a position key".into())),
                };
                if *current == f64::from(x) {
                    return Err(EngineError::Other("The key already has that position".into()));
                }
                *current = f64::from(x);
                Ok(())
            })?;
        }
        Edit::ShortenOneFrame { comp } => {
            s.edit("Shorten composition by one frame", None, |project, _| {
                let c = project.comp_mut(ItemId(comp)).ok_or(EngineError::NoComp)?;
                let frames = c.frame_rate.frame_at(c.duration);
                if frames < 2 || c.frame_rate.tick_of(frames) != c.duration {
                    return Err(EngineError::Other("Expected at least two complete frames".into()));
                }
                let duration = c.frame_rate.tick_of(frames - 1);
                super::comp::set_duration(c, duration);
                Ok(())
            })?;
        }
    }
    Ok(Value::Null)
}
