use super::*;

#[test]
fn resolves_string_and_number_constants() {
    let handler = r#"
pub const STATE_KEY: &str = "example.state";
const RETRY_MS: u64 = 5000;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _ = ctx.now_ms;
    Ok(vec![
        Op::state(STATE_KEY, json!({ "retry": RETRY_MS })),
        Op::set_interval(RETRY_MS),
    ])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(
        &compiled.source,
        &[
            "state.set(\"example.state\", { retry = 5000 })",
            "noctalia.setUpdateInterval(5000)",
        ],
    );
}

#[test]
fn compiles_once_guards_and_once_locks() {
    let handler = r#"
use std::sync::{Once, OnceLock};
static VALUE: OnceLock<String> = OnceLock::new();
static ONCE: Once = Once::new();
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let value = VALUE.get_or_init(|| "ready".to_owned());
    ONCE.call_once(|| ops.push(Op::log("once")));
    VALUE.set("later".to_owned());
    ops.push(Op::log(value));
    ops.push(Op::log(format!("{}", ctx.event.as_str())));
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(
        &compiled.source,
        &[
            "local __static_main__VALUE",
            "if __static_main__VALUE == nil then",
        ],
    );
    assert_all(
        &compiled.source,
        &[
            "if not __static_main__ONCE then",
            "__static_main__ONCE = true",
        ],
    );
}

#[test]
fn static_initializers_do_not_carry_frame_markers() {
    let handler = r#"
fn make(n: &mut i64) -> Value {
    *n = 5;
    json!(*n)
}
static CONFIG: Value = match true {
    true => {
        let mut n = 0;
        make(&mut n)
    }
    false => json!(0),
};
fn helper(v: &mut Value) -> Value {
    *v = CONFIG;
    v.clone()
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut value = json!({});
    let out = helper(&mut value);
    Ok(vec![Op::log(out.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(
        !compiled.source.contains("__s6_frame"),
        "{}",
        compiled.source
    );
}

#[test]
fn static_names_do_not_collide_across_modules() {
    let modules = [
        crate::Module {
            path: "a::b",
            source: "pub static C: i64 = 1;",
        },
        crate::Module {
            path: "a",
            source: "pub static b__C: i64 = 2;",
        },
    ];
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let x = a::b::C;
    let y = a::b__C;
    Ok(vec![Op::log(format!("{x},{y}"))])
}
"#;
    let compiled = compile(
        &source(handler),
        &module_options("handler", EntryKind::Service, &modules),
    )
    .expect("compiles");
    assert!(
        compiled.source.contains("__static_a__b__C"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("__static_a__b____C"),
        "{}",
        compiled.source
    );
}
