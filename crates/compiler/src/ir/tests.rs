use super::*;
use crate::{EntryKind, NativeMode};

fn options() -> Options<'static> {
    Options {
        handler: "handler",
        entry: "widget",
        state_key: "hello.state",
        kind: EntryKind::Widget,
        strings: &[],
        settings: &[],
        module: "main",
        modules: &[],
        native: NativeMode::Deny,
        strict: None,
    }
}

fn source(handler: &str) -> String {
    format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    )
}

fn lower_handler(handler: &str) -> IrProgram {
    let source = source(handler);
    lower(&source, &options()).expect("lower")
}

fn has_effect(program: &IrProgram, effect: &Effect) -> bool {
    program.effects.iter().any(|found| found == effect)
}

#[test]
fn host_effects_keep_the_api57_marker_and_return_type() {
    let program = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = noctalia::getSetting("key");
    let (text, error) = noctalia::writeFile("/a", "x");
    Ok(vec![Op::log(text)])
}"#,
    );
    assert!(has_effect(
        &program,
        &Effect::Host {
            path: "noctalia.getSetting".to_owned(),
            kind: HostKind::Handler,
        }
    ));
    assert!(has_effect(
        &program,
        &Effect::Host {
            path: "noctalia.writeFile".to_owned(),
            kind: HostKind::Pair,
        }
    ));
    let StmtKind::Let { value, .. } = &program.functions[0].body.stmts[1].kind
    else {
        panic!("expected a let");
    };
    assert_eq!(
        value.ty,
        Ty::Tuple(vec![Ty::Value, Ty::Value]),
        "the ABI pair must stay typed"
    );
}

#[test]
fn native_effects_fail_closed_in_strict() {
    let source = source(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let _ = std::fs::read_link("/a");
    Ok(vec![])
}"#,
    );
    let error = lower_strict(&source, &options()).expect_err("native effect");
    assert!(error.message.contains("native effect"), "{error}");
    assert_eq!(
        error.render("widget.rs"),
        "main:5:13: native effect in strict mode: call to `std::fs::read_link` needs native code"
    );
}

#[test]
fn integers_keep_width_and_signedness() {
    let program = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let small = 7u8;
    let signed = -3i16;
    Ok(vec![Op::log(small), Op::log(signed)])
}"#,
    );
    let small = &program.functions[0].body.stmts[0];
    let StmtKind::Let { value, .. } = &small.kind else {
        panic!("expected a let");
    };
    assert_eq!(
        value.ty,
        Ty::Int(IntType {
            signed: false,
            width: 8,
        })
    );
    let signed = &program.functions[0].body.stmts[1];
    let StmtKind::Let { value, .. } = &signed.kind else {
        panic!("expected a let");
    };
    assert_eq!(
        value.ty,
        Ty::Int(IntType {
            signed: true,
            width: 16,
        })
    );
}

#[test]
fn mixed_integer_widths_fail_closed() {
    let source = source(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = 1u8 + 2i16;
    Ok(vec![Op::log(value)])
}"#,
    );
    let error = lower(&source, &options()).expect_err("mixed widths");
    assert!(error.message.contains("width or signedness"), "{error}");
    assert!(error.render("widget.rs").starts_with("main:5:"), "{error}");
}

#[test]
fn shadowed_bindings_get_distinct_ids() {
    let program = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let x = 1u8;
    let x = "text";
    Ok(vec![Op::log(x)])
}"#,
    );
    let first = &program.functions[0].body.stmts[0];
    let second = &program.functions[0].body.stmts[1];
    let (StmtKind::Let { binding: a, .. }, StmtKind::Let { binding: b, .. }) =
        (&first.kind, &second.kind)
    else {
        panic!("expected two lets");
    };
    assert_ne!(a.id, b.id, "a shadowing let is a new binding");
    assert_eq!(
        a.ty,
        Ty::Int(IntType {
            signed: false,
            width: 8
        })
    );
    assert_eq!(b.ty, Ty::Str);
}

#[test]
fn operands_keep_source_evaluation_order() {
    let program = lower_handler(
        r#"fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.now_ms() + ctx.now_ms();
    Ok(vec![Op::log(value)])
}"#,
    );
    let StmtKind::Let { value, .. } = &program.functions[0].body.stmts[0].kind
    else {
        panic!("expected a let");
    };
    let ExprKind::Binary { left, right, .. } = &value.kind else {
        panic!("expected a binary");
    };
    let (
        ExprKind::Call {
            target: left_target,
            ..
        },
        ExprKind::Call {
            target: right_target,
            ..
        },
    ) = (&left.kind, &right.kind)
    else {
        panic!("expected two calls");
    };
    assert_eq!(left_target, &CallTarget::Method("now_ms".to_owned()));
    assert_eq!(right_target, &CallTarget::Method("now_ms".to_owned()));
    assert!(
        left.span.line < right.span.line
            || left.span.column < right.span.column
    );
}

#[test]
fn unknown_api_members_fail_closed() {
    let source = source(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let _ = noctalia::notAnApiMember();
    Ok(vec![])
}"#,
    );
    let error = lower(&source, &options()).expect_err("unknown member");
    assert!(error.message.contains("unknown API member"), "{error}");
    assert!(error.render("widget.rs").starts_with("main:5:"), "{error}");
}

#[test]
fn nested_json_null_fails_closed() {
    for body in [
        r#"let _ = json!({"a": null});"#,
        r#"let _ = json!([null]);"#,
        r#"let _ = Op::query("q", "n", &["a"], Vec::new(), json!(null));"#,
        r#"let mut value = json!({}); value = json!(null);"#,
        r#"let _ = (json!(null), 1u8);"#,
    ] {
        let source = source(&format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ {body} Ok(vec![]) }}"
        ));
        let error = lower(&source, &options()).expect_err(body);
        assert!(error.message.contains("JSON null"), "{body}: {error}");
        assert!(error.line > 0 && error.column > 0, "{body}: {error}");
    }
}

#[test]
fn unresolved_calls_and_methods_fail_closed() {
    for (body, message) in [
        ("let _ = unknown_function();", "no proven Luau semantics"),
        (
            "let _ = values.unknownMethod();",
            "no proven Luau semantics",
        ),
        ("let _ = ctx.noSuchMethod();", "no proven API 57 member"),
    ] {
        let source = source(&format!(
            "fn handler(ctx: &Context) -> Result<Vec<Op>> {{ let values = Vec::new(); {body} Ok(vec![]) }}"
        ));
        let error = lower(&source, &options()).expect_err(body);
        assert!(error.message.contains(message), "{body}: {error}");
        assert!(error.line > 0 && error.column > 0, "{body}: {error}");
    }
}

#[test]
fn integer_boundaries_keep_exact_width() {
    let program = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let low = -128i8;
    let high = 340282366920938463463374607431768211455u128;
    Ok(vec![Op::log(low), Op::log(high)])
}"#,
    );
    assert!(program.functions[0].body.stmts.len() >= 2);
    for (body, message) in [
        ("let value = 128i8;", "does not fit"),
        ("let value = -1u8;", "negating an unsigned"),
        ("let value = b\"bytes\";", "byte string"),
    ] {
        let source = source(&format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ {body} Ok(vec![]) }}"
        ));
        let error = lower(&source, &options()).expect_err(body);
        assert!(error.message.contains(message), "{body}: {error}");
    }
    assert!(IntType::I64.fits("9223372036854775807"));
    assert!(!IntType::I64.fits("9223372036854775808"));
    assert!(
        IntType {
            signed: false,
            width: 128
        }
        .fits("340282366920938463463374607431768211455")
    );
}

#[test]
fn early_return_and_bytes_fail_closed() {
    for (body, message) in [
        ("let value = read_value()?;", "early return path"),
        ("let value = b\"abc\";", "byte string"),
        ("loop {}", "not proven"),
        ("while true {}", "not proven"),
        ("match 1 { _ => 2 }", "not proven"),
        ("struct Bad {}", "item statement"),
        ("unknown_macro!();", "no proven Luau semantics"),
    ] {
        let source = source(&format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ {body} Ok(vec![]) }}"
        ));
        let error = lower(&source, &options()).expect_err(body);
        assert!(error.message.contains(message), "{body}: {error}");
        assert!(error.line > 0 && error.column > 0, "{body}: {error}");
    }
}

#[test]
fn helper_return_type_is_exact() {
    let program = lower_handler(
        r#"fn helper() -> u8 { 1u8 }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = helper() + 2u8;
    Ok(vec![Op::log(value)])
}"#,
    );
    let StmtKind::Let { value, .. } = &program.functions[1].body.stmts[0].kind
    else {
        panic!("expected a let");
    };
    assert_eq!(
        value.ty,
        Ty::Int(IntType {
            signed: false,
            width: 8,
        })
    );
}

#[test]
fn every_api_marker_kind_has_a_typed_result() {
    use crate::strict::MemberKind;
    for (member, kind, ty) in [
        ("noctalia::setWallpaperEnabled", MemberKind::Void, Ty::Unit),
        ("noctalia::runInTerminal", MemberKind::Bool, Ty::Bool),
        (
            "noctalia::writeFile",
            MemberKind::Pair,
            Ty::Tuple(vec![Ty::Value, Ty::Value]),
        ),
        ("noctalia::getSetting", MemberKind::Handler, Ty::Dynamic),
        ("ui::column", MemberKind::Node, Ty::Node),
    ] {
        let source = source(&format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let _ = {member}(); Ok(vec![]) }}"
        ));
        let program = lower(&source, &options()).expect(member);
        assert!(has_effect(
            &program,
            &Effect::Host {
                path: member.replace("::", "."),
                kind: HostKind::from(kind),
            }
        ));
        let StmtKind::Let { value, .. } =
            &program.functions[0].body.stmts[0].kind
        else {
            panic!("expected a let");
        };
        assert_eq!(value.ty, ty, "{member}");
    }
}

#[test]
fn range_endpoints_keep_inclusivity() {
    let inclusive = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let r = 1..=5;
    let _ = r;
    Ok(vec![])
}"#,
    );
    let StmtKind::Let { value, .. } =
        &inclusive.functions[0].body.stmts[0].kind
    else {
        panic!("expected a let");
    };
    assert!(
        matches!(
            &value.kind,
            ExprKind::Range {
                inclusive: true,
                ..
            }
        ),
        "{value:?}"
    );
    let exclusive = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let r = 1..5;
    let _ = r;
    Ok(vec![])
}"#,
    );
    let StmtKind::Let { value, .. } =
        &exclusive.functions[0].body.stmts[0].kind
    else {
        panic!("expected a let");
    };
    assert!(
        matches!(
            &value.kind,
            ExprKind::Range {
                inclusive: false,
                ..
            }
        ),
        "{value:?}"
    );
}

#[test]
fn assignment_to_a_non_place_fails_closed() {
    let source = source(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    1 = 2;
    Ok(vec![])
}"#,
    );
    let error = lower_strict(&source, &options()).expect_err("non-place");
    assert!(
        error.message.contains("assignment target must be a local"),
        "{error:?}"
    );
}

#[test]
fn bitwise_not_on_an_integer_keeps_the_integer_type() {
    let program = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let b = !0u8;
    let c = b + 1u8;
    let _ = c;
    Ok(vec![])
}"#,
    );
    let StmtKind::Let { value, .. } = &program.functions[0].body.stmts[0].kind
    else {
        panic!("expected a let");
    };
    assert_eq!(
        value.ty,
        Ty::Int(IntType {
            signed: false,
            width: 8
        })
    );
}

#[test]
fn usize_suffix_lowers_as_a_64_bit_unsigned() {
    let program = lower_handler(
        r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let x = 5usize;
    let _ = x;
    Ok(vec![])
}"#,
    );
    let StmtKind::Let { value, .. } = &program.functions[0].body.stmts[0].kind
    else {
        panic!("expected a let");
    };
    assert_eq!(
        value.ty,
        Ty::Int(IntType {
            signed: false,
            width: 64
        })
    );
}
