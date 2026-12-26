use super::*;

#[test]
fn split_with_empty_separator_keeps_the_edge_parts() {
    let messages = log_messages(
        "split_empty",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parts: Vec<&str> = "ab".split("").collect();
    Ok(vec![Op::log(format!("{}", parts.len()))])
}
"#,
    );
    assert_eq!(messages, ["4"], "{messages:?}");
}

#[test]
fn value_match_return_runs_in_the_current_function() {
    let messages = log_messages(
        "match_return",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 1i64;
    let y = match n {
        _ => {
            return Ok(vec![Op::log("early")]);
        }
    };
    Ok(vec![Op::log(format!("{y}"))])
}
"#,
    );
    assert_eq!(messages, ["early"], "{messages:?}");
}

#[test]
fn while_condition_emitting_statements_fails_closed() {
    let error = compile_err(
        "while_cond",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0i64;
    while if n < 3 { true } else { false } {
        n += 1;
    }
    Ok(vec![Op::log(format!("{n}"))])
}
"#,
    );
    assert!(error.contains("loop condition"), "{error}");
}

#[test]
fn deref_assignment_through_a_plain_local_writes_the_place() {
    let messages = log_messages(
        "deref_assign",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 1i64;
    let p = &mut n;
    *p = 42;
    Ok(vec![Op::log(format!("{n}"))])
}
"#,
    );
    assert_eq!(messages, ["42"], "{messages:?}");
}

#[test]
fn while_let_binding_shadows_the_outer_local() {
    let messages = log_messages(
        "while_let_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 100i64;
    let mut current = Some(3i64);
    while let Some(n) = current {
        if n <= 1 {
            current = None;
        } else {
            current = Some(n - 1);
        }
    }
    Ok(vec![Op::log(n.to_string())])
}
"#,
    );
    assert_eq!(messages, ["100"], "{messages:?}");
}

#[test]
fn if_let_binding_shadows_without_clobbering_the_outer_local() {
    let messages = log_messages(
        "if_let_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 100i64;
    let mut seen = 0i64;
    if let Some(n) = Some(3i64) {
        seen = n;
    } else {
        seen = n;
    }
    let mut other = 0i64;
    if let Some(n) = None::<i64> {
        other = n;
    } else {
        other = n;
    }
    Ok(vec![Op::log(format!("{seen} {other}"))])
}
"#,
    );
    assert_eq!(messages, ["3 100"], "{messages:?}");
}

#[test]
fn value_if_let_binding_shadows_without_clobbering_the_outer_local() {
    let messages = log_messages(
        "value_if_let_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 100i64;
    let seen = if let Some(n) = Some(3i64) { n } else { n };
    let other = if let Some(n) = None::<i64> { n } else { n };
    Ok(vec![Op::log(format!("{seen} {other}"))])
}
"#,
    );
    assert_eq!(messages, ["3 100"], "{messages:?}");
}

#[test]
fn let_chain_binding_shadows_without_clobbering_the_outer_local() {
    let messages = log_messages(
        "let_chain_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 100i64;
    let seen = if let Some(n) = Some(3i64) && n > 0 { n } else { n };
    let other = if let Some(n) = None::<i64> && n > 0 { n } else { n };
    Ok(vec![Op::log(format!("{seen} {other}"))])
}
"#,
    );
    assert_eq!(messages, ["3 100"], "{messages:?}");
}

#[test]
fn sequential_multi_let_chains_reuse_binding_names() {
    let messages = log_messages(
        "multi_let_reuse",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut seen = 0i64;
    if let Some(n) = Some(3i64) && let Some(m) = Some(4i64) {
        seen = n + m;
    }
    if let Some(n) = Some(5i64) && let Some(m) = Some(6i64) {
        seen += n + m;
    }
    Ok(vec![Op::log(seen.to_string())])
}
"#,
    );
    assert_eq!(messages, ["18"], "{messages:?}");
}

#[test]
fn rfind_evaluates_its_needle_once() {
    let messages = log_messages(
        "rfind_once",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut c = 0i64;
    let needle = || { c += 1; "b" };
    let at = "abcb".rfind(&needle());
    Ok(vec![Op::log(format!("{},{}", at.unwrap_or(99), c))])
}
"#,
    );
    assert_eq!(messages, ["3,1"], "{messages:?}");
}

#[test]
fn uppercase_of_a_non_ascii_literal_fails_closed() {
    let error = compile_err(
        "upper_non_ascii",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let up = "é".to_uppercase();
    Ok(vec![Op::log(up)])
}
"#,
    );
    assert!(error.contains("to_uppercase"), "{error}");
}
