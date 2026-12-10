use crate::EntryKind;
use crate::compile;

use super::{compile_strict, options, source};

const RENDER_WITH_ACTIONS: &str = r#"
use noctalia_rs::{Action, Callback, Props};

struct Refresh;
struct Row;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let name = ctx.payload_str("action").unwrap_or_default();
        let id = format!("row-{name}");
        let props = Props::new()
            .text("text", "hello")
            .int("fontSize", 12)
            .num("progress", 0.5)
            .bool("focus", true)
            .action("onClick", &Action::<Refresh>::new())
            .json("onHover", ui::callback(&id))
            .callback("onDoubleClick", &Callback::<Row>::new());
        let tree = ui::row(props, Vec::new());
        return Ok(vec![Op::BarRender { tree }]);
    }
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;

#[test]
fn strict_typed_props_call_the_api57_node_constructor() {
    let output = compile_strict(RENDER_WITH_ACTIONS).expect("compile");

    assert!(
        output.contains("ui.row("),
        "strict emit did not call the API 57 constructor:\n{output}"
    );
    assert!(output.contains("text = \"hello\""), "{output}");
    assert!(output.contains("fontSize = 12"), "{output}");
    assert!(output.contains("progress = 0.5"), "{output}");
    assert!(output.contains("focus = true"), "{output}");
    assert!(!output.contains("kind = \"row\""), "{output}");
    assert!(!output.contains("__noctalia_rs"), "{output}");
}

#[test]
fn strict_typed_props_keep_assignment_order_and_binding_identity() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let props = Props::new()
            .text("first", format!("{}-1", ctx.event))
            .text("second", format!("{}-2", ctx.event));
        let tree = ui::column(props.clone(), vec![ui::label(props)]);
        return Ok(vec![Op::PanelRender { tree }]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict(handler).expect("compile");

    let first = output.find("first = ").expect("first prop");
    let second = output.find("second = ").expect("second prop");
    assert!(first < second, "{output}");
    assert!(
        output.contains("pairs("),
        "clone must copy the table:\n{output}"
    );
    assert!(output.contains("ui.column("), "{output}");
    assert!(output.contains("ui.label("), "{output}");
}

#[test]
fn strict_typed_handlers_use_action_and_callback_abi() {
    let output = compile_strict(RENDER_WITH_ACTIONS).expect("compile");

    assert!(
        output.contains(&format!(
            "onClick = \"{}\"",
            crate::strict::action_global("Refresh")
        )),
        "{output}"
    );
    assert!(
        output.contains("__strict_callback(__captured, ...)"),
        "{output}"
    );
    assert!(
        output.contains("function __strict_callback(id, ...)"),
        "{output}"
    );
    assert!(!output.contains("__call ="), "{output}");
    assert!(!output.contains("__host_callback ="), "{output}");
}

#[test]
fn strict_literal_json_prop_map_emits_the_api57_constructor() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(json!({ "text": "hi", "fontSize": 12, "focus": true }));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");
    assert!(
        output.contains("{ text = \"hi\", fontSize = 12, focus = true }"),
        "{output}"
    );
    assert!(output.contains("ui.label(__t"), "{output}");
    assert!(!output.contains("kind ="), "{output}");
}

#[test]
fn strict_literal_json_prop_map_works_through_ui_node() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::node("label", json!({ "text": "hi" }), Vec::new());
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");
    assert!(output.contains("{ text = \"hi\" }"), "{output}");
    assert!(output.contains("ui.label(__t"), "{output}");
    assert!(!output.contains("kind ="), "{output}");
}

#[test]
fn strict_held_literal_json_prop_map_emits_the_api57_constructor() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let props = json!({ "text": "hi", "fontSize": 12 });
    let tree = ui::label(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");
    assert!(
        output.contains("{ text = \"hi\", fontSize = 12 }"),
        "{output}"
    );
    assert!(output.contains("ui.label(__t"), "{output}");
    assert!(!output.contains("kind ="), "{output}");
}

#[test]
fn strict_rejects_a_mutated_held_literal_json_prop_map() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut props = json!({ "text": "hi" });
    props["text"] = json!("evil");
    let tree = ui::label(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error =
        compile_strict(handler).expect_err("mutated held map must fail");
    assert!(
        error.contains("strict UI props must come from Props::new()"),
        "{error}"
    );
}

#[test]
fn strict_rejects_an_index_write_to_a_held_literal_json_prop_map() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let props = json!({ "text": "hi" });
    props["text"] = json!("evil");
    let tree = ui::label(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error =
        compile_strict(handler).expect_err("index-written held map must fail");
    assert!(
        error.contains("strict UI props must come from Props::new()"),
        "{error}"
    );
}

#[test]
fn strict_rejects_a_value_object_binding_passed_as_props() {
    let handler = r#"
use serde_json::Value;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "text": "hi" });
    if let Value::Object(param) = value {
        let tree = ui::label(param);
        return Ok(vec![Op::BarRender { tree }]);
    }
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict(handler).expect_err("destructured map must fail");
    assert!(
        error.contains("strict UI props must come from Props::new()"),
        "{error}"
    );
}

#[test]
fn strict_rejects_an_alias_of_a_held_literal_json_prop_map() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let props = json!({ "text": "hi" });
    let q = props;
    let tree = ui::label(q);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("alias must fail");
    assert!(
        error.contains("strict UI props must come from Props::new()"),
        "{error}"
    );
}

#[test]
fn strict_keeps_branch_local_literal_props_inside_the_branch() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut props = json!({ "text": "outer" });
    if ctx.bar_vertical() {
        let props = json!({ "text": "inner" });
    }
    let tree = ui::label(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("branch mark must not leak");
    assert!(
        error.contains("strict UI props must come from Props::new()"),
        "{error}"
    );
}

#[test]
fn strict_keeps_ordinary_json_data_bindings_generic() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let data = json!({ "meta": { "__call": { "name": "keep" } } });
    Ok(vec![Op::state("k", data)])
}
"#;
    let output = compile_strict(handler).expect("ordinary data must compile");
    assert!(output.contains("\"keep\""), "{output}");
}

#[test]
fn strict_clears_an_action_identity_shadowed_by_a_literal_map() {
    let handler = r#"
use noctalia_rs::{Action, Props};
struct Save;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let action = Action::<Save>::new();
    let action = json!({ "text": "x" });
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("shadowed action must fail");
    assert!(
        error.contains("must resolve to one name at compile time"),
        "{error}"
    );
}

#[test]
fn strict_rejects_a_nested_oversized_integer_in_a_held_literal_map() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let props = json!({ "fontSize": json!(9007199254740993_i64) });
    let tree = ui::label(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error =
        compile_strict(handler).expect_err("nested oversized int must fail");
    assert!(
        error.contains("strict UI props must come from Props::new()"),
        "{error}"
    );
}

#[test]
fn strict_rejects_a_byte_payload_in_a_held_marker_object() {
    let handler = r#"
use noctalia_rs::Bytes;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let props = json!({ "onClick": { "__call": Bytes::new(vec![255u8]) } });
    let tree = ui::button(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error =
        compile_strict(handler).expect_err("byte marker payload must fail");
    assert!(error.contains("Bytes cannot be placed in json!"), "{error}");
}

#[test]
fn strict_json_prop_map_converts_ui_call_and_callback_markers() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let name = ctx.payload_str("action").unwrap_or_default();
    let id = format!("row-{name}");
    let tree = ui::button(json!({
        "text": "hi",
        "onClick": ui::call(&name),
        "onPress": ui::call("save"),
        "onHover": ui::callback(&id)
    }));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");
    assert!(output.contains("ui.button(__t"), "{output}");
    assert!(
        output.contains("__strict_action(__captured, ...)"),
        "a computed action name must use the action dispatch:\n{output}"
    );
    assert!(
        output.contains(&format!(
            "onPress = \"{}\"",
            crate::strict::action_global("save")
        )),
        "{output}"
    );
    assert!(
        output.contains("__strict_callback(__captured, ...)"),
        "{output}"
    );
    assert!(!output.contains("__call ="), "{output}");
    assert!(!output.contains("__host_callback ="), "{output}");
}

#[test]
fn strict_json_prop_map_converts_literal_marker_objects() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let tree = ui::button(json!({
        "text": "hi",
        "onClick": { "__call": "save" },
        "onHover": { "__host_callback": "row" }
    }));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");
    assert!(
        output.contains(&format!(
            "onClick = \"{}\"",
            crate::strict::action_global("save")
        )),
        "{output}"
    );
    assert!(
        output.contains(
            "(function(__captured) return function(...) __strict_callback(__captured, ...) end end)(\"row\")"
        ),
        "{output}"
    );
    assert!(!output.contains("__call ="), "{output}");
    assert!(!output.contains("__host_callback ="), "{output}");
}

#[test]
fn strict_json_prop_map_rejects_a_byte_value() {
    let handler = r#"
use noctalia_rs::Bytes;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(json!({ "text": Bytes::new(vec![255u8]) }));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("byte prop must fail");
    assert!(error.contains("Bytes cannot be placed in json!"), "{error}");
    assert!(error.starts_with("widget.rs:7:"), "{error}");
}

#[test]
fn strict_json_prop_map_rejects_an_integer_above_the_exact_range() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(json!({ "fontSize": 9007199254740993_i64 }));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("inexact int must fail");
    assert!(
        error.contains("integer props above 2^53 have no exact Luau number"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:6:"), "{error}");
}

#[test]
fn strict_rejects_an_untyped_json_prop_value() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(Props::new().json("extra", json!({ "a": 1 })));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("json prop must fail");

    assert!(
        error.contains("json values in props are not supported in strict mode"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:8:"), "{error}");
}

#[test]
fn strict_rejects_a_dynamic_node_kind() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let kind = ctx.payload_str("kind").unwrap_or_default();
    let tree = ui::node(&kind, Props::new(), Vec::new());
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("dynamic kind must fail");

    assert!(
        error.contains("strict UI node kinds must be a literal"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:9:"), "{error}");
}

#[test]
fn strict_rejects_children_on_a_leaf_node() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::node("label", Props::new(), vec![ui::label(Props::new())]);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("leaf children must fail");

    assert!(
        error.contains("strict UI node `label` cannot take children"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:8:"), "{error}");
}

#[test]
fn auto_mode_emits_bridge_markers_for_typed_props() {
    let handler = r#"
use noctalia_rs::{Action, Callback, Props};

struct Refresh;
struct Row;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let props = Props::new()
        .action("onClick", &Action::<Refresh>::new())
        .callback("onHover", &Callback::<Row>::new());
    let tree = ui::row(props, Vec::new());
    Ok(vec![Op::PanelRender { tree }])
}
"#;
    let output =
        compile(&source(handler), &options("handler", EntryKind::Widget))
            .expect("compile")
            .source;

    assert!(output.contains("__call = \"Refresh\""), "{output}");
    assert!(output.contains("__host_callback = \"Row\""), "{output}");
}

#[test]
fn auto_mode_keeps_generic_json_prop_maps() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(json!({ "text": "hi" }));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output =
        compile(&source(handler), &options("handler", EntryKind::Widget))
            .expect("compile")
            .source;

    assert!(
        output.contains("kind = \"label\", props = { text = \"hi\" }"),
        "{output}"
    );
}

#[test]
fn auto_mode_evaluates_the_node_kind_before_its_props() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::node(
        ctx.payload_str("kind").unwrap_or_default(),
        Props::new().text("text", ctx.payload_str("text").unwrap_or_default()),
        Vec::new(),
    );
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output =
        compile(&source(handler), &options("handler", EntryKind::Widget))
            .expect("compile")
            .source;

    let kind = output.find("payload[\"kind\"]").expect("kind read");
    let props = output.find("payload[\"text\"]").expect("prop read");
    assert!(kind < props, "{output}");
}

#[test]
fn strict_rejects_an_untyped_action_prop() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let tree = ui::label(Props::new().action("onClick", "refresh"));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("untyped action must fail");

    assert!(
        error.contains("a Props action needs a typed Action handle"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:11:"), "{error}");
}

#[test]
fn strict_rejects_an_unknown_node_kind() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::node("mystery", Props::new(), Vec::new());
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("unknown kind must fail");

    assert!(
        error.contains("unknown strict UI node kind `mystery`"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:8:"), "{error}");
}

#[test]
fn strict_brackets_a_keyword_prop_key() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(
        Props::new().text("end", "x").text("data-id", "row"),
    );
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(output.contains("[\"end\"] = \"x\""), "{output}");
    assert!(output.contains("[\"data-id\"] = \"row\""), "{output}");
    assert!(!output.contains(".["), "{output}");
}

/// A crate `Props` type does not shadow the qualified library constructor.
#[test]
fn strict_keeps_the_qualified_library_props_constructor() {
    let handler = r#"
mod local {
    pub struct Props;

    impl Props {
        pub fn new() -> i64 {
            9
        }
    }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let crate_value = local::Props::new();
    let props = noctalia_rs::Props::new().text("text", "x");
    let tree = ui::label(props);
    Ok(vec![Op::log(crate_value.to_string()), Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(output.contains(".text = \"x\""), "{output}");
    assert!(output.contains("= 9"), "{output}");
    assert!(output.contains("ui.label("), "{output}");
}

/// A crate type in another module does not shadow the imported library type.
#[test]
fn strict_resolves_the_visible_props_binding() {
    let handler = r#"
use noctalia_rs::Props;

mod local {
    pub struct Props;

    impl Props {
        pub fn new() -> i64 {
            9
        }
    }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let props = Props::new().text("text", "x");
    let tree = ui::label(props);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(output.contains(".text = \"x\""), "{output}");
    assert!(!output.contains("= 9"), "{output}");
}

/// A `use` that brings a crate `Props` into scope keeps its constructor.
#[test]
fn strict_keeps_an_imported_crate_props() {
    let handler = r#"
mod local {
    pub struct Props;

    impl Props {
        pub fn new() -> i64 {
            9
        }
    }
}

use crate::local::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Props::new();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(output.contains("= 9"), "{output}");
}

/// A function-valued constructor is the host constructor, not a bridge table.
#[test]
fn strict_function_valued_constructors_use_the_host_constructor() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let make_label = ui::label;
    let tree = make_label(Props::new().text("text", "x"));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(output.contains("local make_label = ui.label"), "{output}");
    assert!(!output.contains("kind = "), "{output}");
}

/// A container holds its props table before a child can replace the binding.
#[test]
fn strict_holds_container_props_before_its_children() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut props = Props::new().text("gap", "4");
    let tree = ui::row(props, {
        props = Props::new().text("gap", "8");
        Vec::new()
    });
    Ok(vec![Op::PanelRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    let held = output.find("local __t").expect("held table");
    let replaced = output.find("\"8\"").expect("replacement");
    assert!(held < replaced, "{output}");
    assert!(output.contains("ui.row(__t"), "{output}");
}

/// A literal map snapshots the values it reads before a child can replace
/// the binding they came from, the way typed Props build their table first.
#[test]
fn strict_holds_a_literal_json_prop_map_before_its_children() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = "original".to_owned();
    let tree = ui::row(json!({ "gap": text }), {
        text = "replacement".to_owned();
        Vec::new()
    });
    Ok(vec![Op::PanelRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");
    let held = output.find("local __t").expect("held table");
    let replaced = output.find("\"replacement\"").expect("replacement");
    assert!(held < replaced, "{output}");
    assert!(
        output.contains("ui.row(__t"),
        "the constructor must read the held table:\n{output}"
    );
}

/// The receiver is evaluated before the argument that could reassign it.
#[test]
fn strict_captures_the_props_receiver_before_its_argument() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut props = Props::new().text("text", "original");
    let next = props.text("text", {
        props = Props::new().text("text", "replacement");
        "new".to_owned()
    });
    let tree = ui::label(next);
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(
        !output.contains("props.text = \"new\""),
        "the write must target the captured table:\n{output}"
    );
    assert!(output.contains(".text = \"new\""), "{output}");
}

#[test]
fn strict_rejects_an_integer_prop_above_the_exact_range() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(Props::new().int("fontSize", 9007199254740993_i64));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("inexact int must fail");

    assert!(
        error.contains("integer props above 2^53 have no exact Luau number"),
        "{error}"
    );
    assert!(error.starts_with("widget.rs:8:"), "{error}");
}

#[test]
fn strict_allows_the_exact_integer_limit() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(
        Props::new().int("fontSize", -9007199254740992_i64),
    );
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("exact limit compiles");

    assert!(output.contains("-9007199254740992"), "{output}");
}

/// A local closure named `call` is not the UI marker.
#[test]
fn strict_rejects_a_local_closure_binding_in_place_of_the_marker() {
    let handler = r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let call = |name: &str| {
        let _ = name;
        false
    };
    let tree = ui::label(Props::new().json("onClick", call("save")));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("local closure must fail");

    assert!(
        error.contains("json values in props are not supported in strict mode"),
        "{error}"
    );
}

/// A callback handle held in a local still resolves its id.
#[test]
fn strict_resolves_a_callback_handle_from_a_local() {
    let handler = r#"
use noctalia_rs::{Callback, Props};

struct Row;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let cb = Callback::<Row>::new();
    let tree = ui::label(Props::new().callback("onHover", &cb));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(
        output.contains("__strict_callback(__captured, ...)"),
        "{output}"
    );
}

/// An action handle held in a local still resolves its id.
#[test]
fn strict_resolves_an_action_handle_from_a_local() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Refresh;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let action = Action::<Refresh>::new();
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(
        output.contains(&format!(
            "onClick = \"{}\"",
            crate::strict::action_global("Refresh")
        )),
        "{output}"
    );
}

/// An assignment whose id cannot be resolved keeps the binding unresolved, so
/// a later branch cannot establish one.
#[test]
fn strict_keeps_a_branch_assignment_without_an_id_unresolved() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Save;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let mut action = Action::<Save>::named("outer");
    if ctx.bar_vertical() {
        action = if ctx.bar_vertical() {
            Action::<Save>::named("left")
        } else {
            Action::<Save>::named("right")
        };
    } else {
        action = Action::<Save>::named("right");
    }
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("branch id must fail");

    assert!(
        error.contains("must resolve to one name at compile time"),
        "{error}"
    );
}

/// A nested block inside an outer block does not supply the outer binding.
#[test]
fn strict_rejects_a_nested_block_inside_an_outer_block() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Save;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let action = {
        (
            { Action::<Save>::named("ignored") },
            Action::<Save>::named("save"),
        )
            .1
    };
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("nested id must fail");

    assert!(
        error.contains("a Props action needs a typed Action handle"),
        "{error}"
    );
}

/// A module alias re-exported by another module resolves too.
#[test]
fn strict_rejects_a_reexported_module_alias() {
    let handler = r#"
pub mod local {
    pub struct Other;

    impl Other {
        pub fn new() -> i64 {
            9
        }
    }
}

mod facade {
    pub use crate::local as alias;
}

use crate::facade::alias::Other as Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Props::new();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("facade alias fails");

    assert!(error.contains("Props::new"), "{error}");
}

/// A crate type alias named `Props` shadows a library glob import.
#[test]
fn strict_rejects_a_type_alias_named_props() {
    let handler = r#"
use noctalia_rs::*;

struct LocalProps;

impl LocalProps {
    fn new() -> i64 {
        9
    }
}

type Props = LocalProps;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Props::new();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("alias must fail closed");

    assert!(error.contains("Props::new"), "{error}");
    assert!(!error.contains("value.to_string"), "{error}");
}

/// An alias to the library type keeps the builder, even beside a crate Props.
#[test]
fn strict_keeps_an_alias_to_the_library_props() {
    let handler = r#"
use noctalia_rs::*;

mod other {
    pub struct Props;

    impl Props {
        pub fn new() -> i64 {
            7
        }
    }
}

type Props = noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(Props::new().text("text", "x"));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("library alias compiles");

    assert!(output.contains("ui.label("), "{output}");
    assert!(!output.contains("= 7"), "{output}");
}

/// `Props::new` without the library import or a crate type fails closed.
#[test]
fn strict_rejects_an_unresolved_props_binding() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Props::new();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("unresolved binding fails");

    assert!(error.contains("Props::new needs"), "{error}");
}

/// A glob library import keeps the builder available.
#[test]
fn strict_keeps_props_new_through_a_library_glob() {
    let handler = r#"
use noctalia_rs::*;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let tree = ui::label(Props::new().text("text", "x"));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("glob import compiles");

    assert!(output.contains("ui.label("), "{output}");
}

/// A pending id from a tuple initializer does not leak into the next binding.
#[test]
fn strict_keeps_a_pending_action_id_with_its_initializer() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Save;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let (_, _) = ({ Action::<Save>::named("ignored") }, 0);
    let action = Action::<Save>::named("save");
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(
        output.contains(&format!(
            "onClick = \"{}\"",
            crate::strict::action_global("save")
        )),
        "{output}"
    );
}

/// A nested shadow does not rewrite the outer binding's id.
#[test]
fn strict_keeps_the_outer_action_after_a_nested_shadow() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Save;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let a = Action::<Save>::named("outer");
    let b = {
        let a = Action::<Save>::named("inner");
        a
    };
    let tree = ui::row(
        Props::new().action("onClick", &a),
        vec![ui::button(Props::new().action("onClick", &b))],
    );
    Ok(vec![Op::PanelRender { tree }])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(
        output.contains(&format!(
            "onClick = \"{}\"",
            crate::strict::action_global("outer")
        )),
        "{output}"
    );
    assert!(
        output.contains(&format!(
            "onClick = \"{}\"",
            crate::strict::action_global("inner")
        )),
        "{output}"
    );
}

/// A renamed crate import under `Props` is never mistaken for the library
/// builder. The alias is not resolved to its constructor, so the call fails
/// closed instead of building an empty table.
#[test]
fn strict_rejects_a_renamed_crate_props() {
    let handler = r#"
mod local {
    pub struct Other;

    impl Other {
        pub fn new() -> i64 {
            9
        }
    }
}

use crate::local::Other as Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Props::new();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("renamed alias fails");

    assert!(error.contains("Props::new"), "{error}");
}

/// A block or conditional handle argument is rejected rather than lowered
/// for its side effects and then ignored.
#[test]
fn strict_rejects_an_effectful_handle_argument() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Save;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let mut seen = 0;
    let tree = ui::button(Props::new().action(
        "onClick",
        &{
            seen = 1;
            Action::<Save>::new()
        },
    ));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("block handle must fail");

    assert!(
        error.contains("a typed handle argument cannot be a block"),
        "{error}"
    );
}

/// A shadowed action binding is not reused for the new value.
#[test]
fn strict_clears_a_shadowed_action_binding() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Save;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let action = Action::<Save>::named("outer");
    let action = if ctx.bar_vertical() {
        Action::<Save>::named("left")
    } else {
        Action::<Save>::named("right")
    };
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("branching handle fails");

    assert!(
        error.contains("must resolve to one name at compile time"),
        "{error}"
    );
}

/// A re-exported crate `Props` keeps its constructor.
#[test]
fn strict_follows_a_reexported_crate_props() {
    let handler = r#"
mod local {
    pub struct Props;

    impl Props {
        pub fn new() -> i64 {
            9
        }
    }
}

mod prelude {
    pub use crate::local::Props;
}

use crate::prelude::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Props::new();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output = compile_strict(handler).expect("compile");

    assert!(output.contains("= 9"), "{output}");
}

/// A reassigned action binding has no provable id.
#[test]
fn strict_rejects_a_reassigned_action_handle() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct First;
struct Second;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    let mut action = Action::<First>::new();
    action = Action::<Second>::new();
    let tree = ui::button(Props::new().action("onClick", &action));
    Ok(vec![Op::BarRender { tree }])
}
"#;
    let error = compile_strict(handler).expect_err("reassigned handle fails");

    assert!(
        error.contains("must resolve to one name at compile time"),
        "{error}"
    );
}

/// Auto mode keeps its own constructor list, so a crate helper with a node
/// name is not captured by the node table.
#[test]
fn auto_mode_keeps_a_crate_helper_that_shares_a_node_name() {
    let handler = r#"
mod ui {
    pub fn image() -> String {
        "helper".to_owned()
    }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ui::image();
    Ok(vec![Op::log(value)])
}
"#;
    let output =
        compile(&source(handler), &options("handler", EntryKind::Widget))
            .expect("compile")
            .source;

    assert!(!output.contains("kind = \"image\""), "{output}");
}
