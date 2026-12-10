use super::*;

#[test]
fn lazy_fallback_closures_stay_inside_the_nil_branch() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.state_value::<String>("value").map_or_else(
        || "fallback".to_owned(),
        |text| text,
    );
    let _ = ctx.state_value::<String>("other").ok_or_else(|| "missing");
    Ok(vec![Op::log(value)])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(
        &compiled.source,
        &[
            "local __t1 = plugin_state[\"value\"]",
            "if __t1 == nil then",
        ],
    );
    assert!(compiled.source.contains("if __t3 == nil then"));
    assert!(
        !compiled
            .source
            .contains("local __t4 = error(tostring(\"missing\"))")
    );
}

#[test]
fn rejects_duplicate_globs_of_different_functions() {
    let handler = r#"
use crate::a::*;
use crate::b::*;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = shared();
    Ok(vec![Op::log(text)])
}
"#;
    let modules = [
        Module {
            path: "a",
            source: "pub fn shared() -> String { \"a\".to_owned() }",
        },
        Module {
            path: "b",
            source: "pub fn shared() -> String { \"b\".to_owned() }",
        },
    ];
    let error = compile(
        &source(handler),
        &module_options("handler", EntryKind::Service, &modules),
    )
    .expect_err("ambiguous");
    assert!(
        error.message.contains("no function in the crate matches"),
        "{}",
        error.message
    );
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}
