use noctalia_rs::entry;
use noctalia_rs::{Context, Op, Result, ui};
use serde_json::json;

#[entry(kind = "desktop_widget", id = "desktop")]
#[expect(clippy::unnecessary_wraps, reason = "plugin handler signature")]
pub fn update(_ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::column(
        json!({ "gap": 8, "align": "center" }),
        vec![ui::label(json!({
            "text": "Example desktop widget",
            "fontWeight": "bold"
        }))],
    );

    Ok(vec![Op::DesktopWidgetRender { tree }])
}
