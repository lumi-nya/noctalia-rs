use noctalia_rs::entry;
use noctalia_rs::{Context, Op, Result, ShortcutEvent};
use serde_json::json;

#[entry(kind = "shortcut", id = "shortcut")]
#[expect(clippy::unnecessary_wraps, reason = "plugin handler signature")]
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.shortcut_event() != ShortcutEvent::Click {
        return Ok(Vec::new());
    }

    let enabled = ctx
        .state
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or_default();

    Ok(vec![Op::state(
        "example.enabled",
        json!({ "enabled": !enabled }),
    )])
}
