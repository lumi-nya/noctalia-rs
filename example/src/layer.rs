use noctalia_rs::entry;
use noctalia_rs::{Context, LayerEvent, Op, Result, ui};
use serde_json::json;

#[entry(kind = "layer", id = "layer")]
#[expect(clippy::unnecessary_wraps, reason = "plugin handler signature")]
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.layer_event() == LayerEvent::Click {
        return Ok(vec![Op::LayerHide {
            id: "layer".to_owned(),
        }]);
    }

    let tree = ui::row(
        json!({ "gap": 8, "align": "center" }),
        vec![ui::label(json!({ "text": "Example layer" }))],
    );

    Ok(vec![
        Op::LayerShow {
            id: "layer".to_owned(),
        },
        Op::LayerRender { tree },
    ])
}
