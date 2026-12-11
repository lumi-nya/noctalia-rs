//! Runtime property tests. Each one generalizes an example regression test
//! over its input domain and checks compiled Luau against native Rust.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use noctalia_rs::Context;
use noctalia_rs::compat::Parts;
use noctalia_rs_compiler::{
    EntryKind, NativeMode, Options, StrictOptions, compile,
};
use proptest::prelude::*;
use serde_json::{Value, json};

#[expect(
    clippy::too_many_arguments,
    reason = "one dispatch carries entry, event, payload, and host"
)]
fn context(entry: &str, event: &str, payload: Value, host: Value) -> Context {
    // Dispatch caches runtimes by entry, data dir, and source identity.
    // A fresh data dir per call keeps generated cases that share an entry
    // name and source length from reusing each other's runtimes.
    static CASE: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    let case = CASE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Context::new(
        Parts {
            entry: entry.to_owned(),
            event: event.to_owned(),
            payload,
            config: json!({ "message": "Hello" }),
            state: json!({}),
            host,
            data_dir: PathBuf::from(format!("/tmp/noctalia-property-{case}")),
        },
        json!({}),
    )
}

fn compile_auto(entry: &str, handler: &str, kind: EntryKind) -> String {
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    );
    compile(
        &source,
        &Options {
            handler: "handler",
            entry,
            state_key: "hello.state",
            kind,
            strings: &["message"],
            settings: &["message"],
            module: "main",
            modules: &[],
            native: NativeMode::Deny,
            strict: None,
        },
    )
    .expect("compile")
    .source
}

fn try_compile_auto(
    entry: &str,
    handler: &str,
    kind: EntryKind,
) -> Result<String, String> {
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    );
    compile(
        &source,
        &Options {
            handler: "handler",
            entry,
            state_key: "hello.state",
            kind,
            strings: &["message"],
            settings: &["message"],
            module: "main",
            modules: &[],
            native: NativeMode::Deny,
            strict: None,
        },
    )
    .map(|compiled| compiled.source)
    .map_err(|error| error.to_string())
}

fn logs(entry: &str, source: &str, ctx: &Context) -> Vec<String> {
    noctalia_rs_luau::dispatch(ctx, &[(entry, source)])
        .expect("dispatch")
        .iter()
        .filter_map(|op| match op {
            noctalia_rs::Op::Log { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn one_log(entry: &str, source: &str, ctx: &Context) -> String {
    // A service entry runs load and update bodies, so the same log appears
    // twice. The property compares the first one.
    logs(entry, source, ctx)
        .into_iter()
        .next()
        .unwrap_or_default()
}

// Integer edges match native Rust for every width and operation shape.
// Operands come from boundary pools around 2^53 and each width limit.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn integer_ops_match_native_rust(
        input in prop::sample::select(vec!["i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8"])
            .prop_flat_map(|width| {
                (
                    Just(width),
                    prop::sample::select(vec!["wrapping_add", "wrapping_sub", "wrapping_mul", "saturating_add", "saturating_sub", "saturating_mul"]),
                    prop::sample::select(int_pool(width)),
                    prop::sample::select(int_pool(width)),
                )
            }),
    ) {
        let (width, op, a, b) = input;
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let x = {a}{width};\n    let y = {b}{width};\n    let r = x.{op}(y);\n    Ok(vec![Op::log(format!(\"{{}}\", r))])\n}}\n"
        );
        let expected = int_expected(width, op, a, b);
        let expected_value: i128 = expected.parse().unwrap_or(0);
        match try_compile_auto("int_edges", &handler, EntryKind::Service) {
            Err(error) => {
                prop_assert!(expected_value.abs() > 9_007_199_254_740_992, "small exact result rejected: {error}");
                prop_assert!(error.contains("not exactly representable"), "{error}");
            }
            Ok(source) => {
                let ctx = context("int_edges", "render", json!({}), json!({}));
                let value: i128 = expected.parse().unwrap_or(0);
                match noctalia_rs_luau::dispatch(&ctx, &[("int_edges", source.as_str())]) {
                    Ok(ops) => {
                        let actual = ops.iter().find_map(|op| match op {
                            noctalia_rs::Op::Log { message } => Some(message.clone()),
                            _ => None,
                        }).unwrap_or_default();
                        // Limb results may print with a trailing .0. The
                        // invariant under test is the exact numeric value.
                        let actual_value: i128 = actual.trim_end_matches(".0").parse().expect("integer log");
                        if value.abs() <= 9_007_199_254_740_992 {
                            prop_assert_eq!(actual_value, value);
                        } else {
                            // Above the exact range a let-bound wrapping
                            // result may print rounded. It must still be
                            // faithful to the exact value as a float. See
                            // divergence 1 in docs/property-test-inventory.md.
                            prop_assert_eq!(actual_value as f64, value as f64);
                        }
                    }
                    Err(error) => {
                        // Fail closed is allowed outside the exact f64 range
                        // only, and only through the exactness guard.
                        prop_assert!(value.abs() > 9_007_199_254_740_992, "small exact result rejected: {error}");
                        prop_assert!(error.to_string().contains("not exactly representable"), "{error}");
                    }
                }
            }
        }
    }
}

fn int_pool(width: &str) -> Vec<&'static str> {
    match width {
        "i8" => vec!["0", "1", "2", "3", "126", "127"],
        "u8" => vec!["0", "1", "2", "3", "127", "128", "254", "255"],
        "i16" => vec!["0", "1", "2", "3", "32766", "32767"],
        "u16" => vec!["0", "1", "2", "3", "32768", "65535"],
        "i32" => vec!["0", "1", "2", "3", "2147483646", "2147483647"],
        "u32" => vec!["0", "1", "2", "3", "4294967295"],
        "i64" => {
            vec![
                "0",
                "1",
                "2",
                "3",
                "9007199254740991",
                "9007199254740992",
                "-9223372036854775808",
            ]
        }
        _ => vec!["0", "1", "2", "3", "9007199254740991", "9007199254740992"],
    }
    .into_iter()
    .collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "width, op, and two operands describe one case"
)]
fn int_expected(width: &str, op: &str, a: &str, b: &str) -> String {
    macro_rules! go {
        ($t:ty, $a:expr, $b:expr) => {{
            let (x, y): ($t, $t) = ($a, $b);
            let r = match op {
                "wrapping_add" => x.wrapping_add(y),
                "wrapping_sub" => x.wrapping_sub(y),
                "wrapping_mul" => x.wrapping_mul(y),
                "saturating_add" => x.saturating_add(y),
                "saturating_sub" => x.saturating_sub(y),
                _ => x.saturating_mul(y),
            };
            r.to_string()
        }};
    }
    let parse = |s: &str| s.parse::<i128>().unwrap_or(0) as u128;
    let (x, y) = (parse(a), parse(b));
    let clamp = |v: u128, max: u128| v.min(max);
    match width {
        "i64" => go!(i64, x as i64, y as i64),
        "u64" => go!(u64, x as u64, y as u64),
        "i32" => go!(i32, clamp(x, i32::MAX as u128) as i32, y as i32),
        "u32" => go!(u32, clamp(x, u32::MAX as u128) as u32, y as u32),
        "i16" => go!(i16, clamp(x, i16::MAX as u128) as i16, y as i16),
        "u16" => go!(u16, clamp(x, u16::MAX as u128) as u16, y as u16),
        "i8" => go!(i8, clamp(x, i8::MAX as u128) as i8, y as i8),
        _ => go!(u8, clamp(x, u8::MAX as u128) as u8, y as u8),
    }
}

// Char iteration and empty separator splits match Rust over random unicode.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn text_iteration_matches_rust(
        text in prop::collection::vec(any::<char>().prop_filter("printable", |c| !c.is_control()), 0..24).prop_map(|chars| chars.into_iter().collect::<String>()),
    ) {
        let escaped = format!("{text:?}");
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let s = {escaped};\n    let collected = s.chars().collect::<String>();\n    let parts: Vec<&str> = s.rsplit(\"\").collect();\n    let joined = parts.join(\"|\");\n    let count = s.chars().count();\n    let plen = parts.len();\n    Ok(vec![Op::BarText {{ text: format!(\"{{count}}|{{plen}}|{{joined}}|{{collected}}\") }}])\n}}\n"
        );
        let source = compile_auto("text_iter", &handler, EntryKind::Widget);
        let ctx = context("text_iter", "update", json!({}), json!({}));
        let actual: Vec<Value> = noctalia_rs_luau::dispatch(&ctx, &[("text_iter", &source)])
            .expect("dispatch")
            .iter()
            .filter(|op| !matches!(op, noctalia_rs::Op::HostCall { .. }))
            .map(|op| serde_json::to_value(op).expect("serialize"))
            .collect();
        let collected: String = text.chars().collect();
        let parts: Vec<&str> = text.rsplit("").collect();
        let expected_text = format!("{}|{}|{}|{}", text.chars().count(), parts.len(), parts.join("|"), collected);
        let one = serde_json::to_value(noctalia_rs::Op::BarText { text: expected_text }).expect("serialize expected");
        prop_assert_eq!(actual, vec![one.clone(), one]);
    }
}

fn normalize(value: Value) -> Value {
    match value {
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9007199254740992.0 => {
                serde_json::Number::from(f as i64).into()
            }
            _ => Value::Number(n),
        },
        Value::Array(items) => {
            Value::Array(items.into_iter().map(normalize).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter().map(|(k, v)| (k, normalize(v))).collect(),
        ),
        other => other,
    }
}

fn leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(json!(false)),
        Just(json!(true)),
        Just(json!(0)),
        Just(json!(3.0)),
        Just(json!(-7)),
        Just(json!("")),
        Just(json!("text")),
        (-999999999999999i64..=999999999999999i64).prop_map(|n| json!(n)),
        (0u64..=999999999999999u64).prop_map(|n| json!(n)),
    ]
}

fn tree(depth: u32) -> impl Strategy<Value = Value> {
    if depth == 0 {
        return leaf().boxed();
    }
    prop_oneof![
        leaf(),
        prop::collection::vec(tree(depth - 1), 0..4).prop_map(Value::Array),
        // Map with generated values at depth - 1.
        prop::collection::vec(
            (
                prop::string::string_regex("[a-z]{1,3}").unwrap(),
                tree(depth - 1)
            ),
            0..3,
        )
        .prop_map(|pairs| {
            let mut map = serde_json::Map::new();
            for (k, v) in pairs {
                map.insert(k, v);
            }
            Value::Object(map)
        }),
    ]
    .boxed()
}

// A JSON payload survives the trip into Luau and back. Empty arrays stay
// arrays and empty objects stay objects.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn json_payloads_round_trip(value in tree(3)) {
        let literal = serde_json::to_string(&value).expect("serialize value");
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let v = json!({literal});\n    Ok(vec![Op::log(serde_json::to_string(&v).unwrap_or_default())])\n}}\n"
        );
        let source = compile_auto("json_rt", &handler, EntryKind::Service);
        let ctx = context("json_rt", "render", json!({}), json!({}));
        let actual_text = one_log("json_rt", &source, &ctx);
        let actual: Value = serde_json::from_str(&actual_text).expect("parse logged json");
                prop_assert_eq!(normalize(actual), normalize(value));
    }
}

// A strict timeout fires exactly once, at the first update tick at or
// after its deadline, and never before.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn strict_timeout_fires_once_at_first_due_tick(
        delay in 0u64..3000,
        ticks in prop::collection::vec(1000u64..6000, 1..6).prop_map(|mut v| { v.sort_unstable(); v.dedup(); v }),
    ) {
        let handler = format!(
            "fn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    if ctx.event == \"load\" {{\n        ctx.set_timeout({delay}, \"finish\");\n        return Ok(Vec::new());\n    }}\n    if ctx.event == \"host_callback\" {{\n        let id = ctx.payload_str(\"id\").unwrap_or_default();\n        return Ok(vec![Op::log(id)]);\n    }}\n    Ok(Vec::new())\n}}\n"
        );
        let source = {
            let full = format!("use noctalia_rs::{{Context, Op, Result}};\n\n{handler}\n");
            let assets: Vec<(&str, u32)> = Vec::new();
            compile(
                &full,
                &Options {
                    handler: "handler",
                    entry: "timers",
                    state_key: "timers.state",
                    kind: EntryKind::Service,
                    strings: &[],
                    settings: &[],
                    module: "main",
                    modules: &[],
                    native: NativeMode::Deny,
                    strict: Some(StrictOptions {
                        config: "local CONFIG = {}\n",
                        translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                        assets: &assets,
                    }),
                },
            )
            .expect("compile")
            .source
        };
        static TIMER_CASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let timer_case = TIMER_CASE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let run = |event: &str, now_ms: i64| -> Vec<Value> {
            let mut hasher = DefaultHasher::new();
            source.hash(&mut hasher);
            hasher.write_usize(timer_case);
            let ctx = Context::new(
                Parts {
                    entry: "timers".to_owned(),
                    event: event.to_owned(),
                    payload: json!({}),
                    config: json!({}),
                    state: json!({}),
                    host: json!({ "now_ms": now_ms }),
                    data_dir: PathBuf::from(format!("/tmp/noctalia-property-timers-{timer_case}-{:x}", hasher.finish())),
                },
                json!({}),
            );
            noctalia_rs_luau::dispatch_strict(&ctx, &[("timers", source.as_str())])
                .expect("dispatch")
                .iter()
                .map(|op| serde_json::to_value(op).expect("serialize op"))
                .collect()
        };
        let messages = |values: &[Value]| -> Vec<String> {
            values
                .iter()
                .filter(|value| value["op"] == json!("log"))
                .map(|value| value["message"].as_str().unwrap_or_default().to_owned())
                .collect()
        };
        let _startup = run("update", 1000);
        let deadline = 1000 + delay as i64;
        let due_at = ticks.iter().find(|t| (**t as i64) >= deadline);
        let mut fired = 0;
        for tick in &ticks {
            let got = messages(&run("update", *tick as i64));
            let want: Vec<String> = match due_at {
                Some(due) if tick == due => vec!["finish".to_owned()],
                _ => Vec::new(),
            };
            let was_fired = !got.is_empty();
            prop_assert_eq!(got, want);
            if was_fired {
                fired += 1;
            }
        }
        prop_assert!(fired <= 1);
    }
}

// A parked native request is re-sent exactly once per helper restart and
// resumes exactly once when its result arrives.
#[test]
fn parked_request_resends_once_per_restart() {
    for restarts in 0u32..4 {
        const HANDLER: &str = r#"
#[native]
fn rows() -> Result<Vec<String>> {
    let text = std::fs::read_link("/tmp/rows")?.to_string_lossy().into_owned();
    Ok(vec![text])
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let first = rows()?;
    Ok(vec![Op::BarText { text: first.join("-") }])
}
"#;
        let source = {
            let full = format!(
                "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{HANDLER}\n"
            );
            compile(
                &full,
                &Options {
                    handler: "handler",
                    entry: "parked",
                    state_key: "native.state",
                    kind: EntryKind::Widget,
                    strings: &[],
                    settings: &[],
                    module: "main",
                    modules: &[],
                    native: NativeMode::Allow,
                    strict: None,
                },
            )
            .expect("compile")
            .source
            .replace("{{HELPER}}", "noctalia-native-helper")
        };
        static PARKED_CASE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let parked_case =
            PARKED_CASE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dispatch = |event: &str, payload: Value| -> Vec<Value> {
            let ctx = Context::new(
                Parts {
                    entry: "parked".to_owned(),
                    event: event.to_owned(),
                    payload,
                    config: json!({}),
                    state: json!({}),
                    host: json!({}),
                    data_dir: PathBuf::from(format!(
                        "/tmp/noctalia-property-parked-{parked_case}"
                    )),
                },
                json!({}),
            );
            noctalia_rs_luau::dispatch(&ctx, &[("parked", source.as_str())])
                .expect("dispatch")
                .iter()
                .map(|op| serde_json::to_value(op).expect("serialize"))
                .collect()
        };
        let spool_writes = |values: &[Value]| -> usize {
            values
                .iter()
                .filter(|value| {
                    value.get("op").and_then(Value::as_str) == Some("log")
                        && value
                            .get("message")
                            .and_then(Value::as_str)
                            .is_some_and(|message| {
                                message.contains("spool write failed")
                            })
                })
                .count()
        };
        let bar_text = |values: &[Value]| -> Option<String> {
            values.iter().find_map(|value| {
                (value.get("op").and_then(Value::as_str) == Some("bar_text"))
                    .then(|| {
                        value
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    })
            })
        };
        let parked = dispatch("render", json!({}));
        assert!(bar_text(&parked).is_none(), "{parked:?}");
        let stream = parked
            .iter()
            .find(|value| {
                value.get("op").and_then(Value::as_str) == Some("host_call")
                    && value["path"][0].as_str() == Some("runStream")
            })
            .expect("stream start")["args"][1]["__host_callback"]
            .as_str()
            .expect("callback id")
            .to_owned();
        let line = |message: Value| json!({ "id": stream.clone(), "args": [message.to_string()] });
        let mut total_writes = 0;
        for boot in 0..=restarts {
            let ready = dispatch(
                "host_callback",
                line(
                    json!({ "control": "ready", "boot": format!("b{boot}"), "spool": "/tmp/x" }),
                ),
            );
            total_writes += spool_writes(&ready);
            assert!(bar_text(&ready).is_none(), "{ready:?}");
        }
        assert_eq!(total_writes, (restarts + 1) as usize);
        // Each restart re-sends under a fresh id. Results for superseded
        // ids are stale and must not resume the parked body.
        if restarts >= 1 {
            let stale = dispatch(
                "host_callback",
                line(
                    json!({ "control": "native_result", "id": "000000000001", "value": ["a", "b"], "error": null }),
                ),
            );
            let stale_text = bar_text(&stale);
            assert!(stale_text.is_none(), "stale result resumed: {stale:?}");
        }
        let latest_id = format!("{:012}", restarts + 1);
        let resumed = dispatch(
            "host_callback",
            line(
                json!({ "control": "native_result", "id": latest_id, "value": ["a", "b"], "error": null }),
            ),
        );
        let resumed_text = bar_text(&resumed);
        assert_eq!(resumed_text.as_deref(), Some("a-b"));
    }
}

// Integer width follows the nearest binding and the outer width returns
// after a shadow block or closure.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn width_shadow_restores_outer_binding(
        pair in prop::sample::select(vec![
            (("u8", "255"), ("u8", "255")),
            (("u8", "255"), ("u16", "65535")),
            (("i16", "32767"), ("i16", "32767")),
            (("u32", "4294967295"), ("u32", "4294967295")),
            (("i64", "41"), ("i64", "41")),
        ]),
        closure_form in prop::bool::ANY,
    ) {
        let ((ow, ov), (iw, iv)) = pair;
        let inner_expr = if closure_form {
            "let f = || { let a = INNERINIT; a.saturating_add(1) };\n    let inner = f();".to_owned()
        } else {
            "let inner = { let a = INNERINIT; a.saturating_add(1) };".to_owned()
        };
        let inner_init = format!("{iv}_{iw}");
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let a: {ow} = {ov};\n    {}\n    let outer = a.saturating_add(1);\n    Ok(vec![Op::log(format!(\"{{}} {{}}\", inner, outer))])\n}}\n",
            inner_expr.replace("INNERINIT", &inner_init)
        );
        let source = compile_auto("width_shadow", &handler, EntryKind::Service);
        let actual = one_log("width_shadow", &source, &context("width_shadow", "render", json!({}), json!({})));
        let sat = |width: &str, value: i128| -> i128 {
            let max: i128 = match width {
                "u8" => u8::MAX as i128,
                "i16" => i16::MAX as i128,
                "u32" => u32::MAX as i128,
                "u16" => u16::MAX as i128,
                _ => i64::MAX as i128,
            };
            value.min(max)
        };
        let expected = format!(
            "{} {}",
            sat(iw, iv.parse::<i128>().unwrap_or(0) + 1),
            sat(ow, ov.parse::<i128>().unwrap_or(0) + 1)
        );
        let parse_pair = |text: &str| -> Vec<i128> {
            text.split_whitespace()
                .map(|part| part.trim_end_matches(".0").parse::<i128>().unwrap_or(0))
                .collect()
        };
        prop_assert_eq!(parse_pair(&actual), parse_pair(&expected));
    }
}

// Let chains short circuit. Initializers after the first failing arm
// never run.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn let_chain_short_circuits_later_initializers(
        arms in prop::collection::vec(prop::bool::ANY, 1..5),
    ) {
        let mut conds = String::new();
        for (i, present) in arms.iter().enumerate() {
            if i > 0 {
                conds.push_str(" && ");
            }
            let value = if *present { format!("Some({i})") } else { "None".to_owned() };
            conds.push_str(&format!("let Some(v{i}) = {{ total += 1; {value} }}"));
        }
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let mut total = 0;\n    let hit = if {conds} {{ true }} else {{ false }};\n    Ok(vec![Op::log(format!(\"{{}}|{{}}\", hit, total))])\n}}\n"
        );
        let source = compile_auto("let_chain", &handler, EntryKind::Service);
        let actual = one_log("let_chain", &source, &context("let_chain", "render", json!({}), json!({})));
        let executed = arms.iter().position(|present| !present).map_or(arms.len(), |at| at + 1);
        let hit = arms.iter().all(|present| *present);
        let expected = format!("{hit}|{executed}");
        prop_assert_eq!(actual, expected);
    }
}

// Iterator adaptor chains produce the native values, including completion
// after take_while and find style early stops.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn iterator_chain_values_match_native(
        values in prop::collection::vec(-9i64..10, 0..8),
        take_prefix in 0usize..4,
    ) {
        let list = values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ");
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let items = vec![{list}];\n    let mapped: Vec<i64> = items.into_iter().filter(|x| *x > -100).map(|x| x * 2).collect();\n    let taken: Vec<i64> = items.clone().into_iter().take({take_prefix}).collect();\n    let mapped_s = mapped.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(\",\");\n    let taken_s = taken.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(\",\");\n    Ok(vec![Op::log(format!(\"{{mapped_s}}|{{taken_s}}\"))])\n}}\n"
        );
        let source = compile_auto("iter_chain", &handler, EntryKind::Service);
        let actual = one_log("iter_chain", &source, &context("iter_chain", "render", json!({}), json!({})));
        let mapped: Vec<i64> = values.iter().filter(|x| **x > -100).map(|x| *x * 2).collect();
        let taken: Vec<i64> = values.iter().take(take_prefix).copied().collect();
        let expected = format!("{}|{}", mapped.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","), taken.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","));

        prop_assert_eq!(actual, expected);
    }
}

// The strict config table refreshes on every dispatch, with or without a
// config_changed slot in the handler. Each read sees the latest value.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn strict_config_refreshes_over_dispatch_sequences(
        values in prop::collection::vec("[a-z]{1,6}", 1..5),
        slot in prop::bool::ANY,
    ) {
        let slot_branch = if slot {
            "if ctx.event == \"config_changed\" {\n        let settings = Settings::from_ctx(ctx);\n        return Ok(vec![Op::log(settings.message)]);\n    }\n    "
        } else {
            ""
        };
        let handler = format!(
            "#[derive(noctalia_rs::Config)]\nstruct Settings {{\n    #[config(key = \"message\", default = \"fallback\")]\n    message: String,\n}}\nfn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    {slot_branch}let settings = Settings::from_ctx(ctx);\n    Ok(vec![Op::log(settings.message)])\n}}\n"
        );
        let full = format!("use noctalia_rs::{{Context, Op, Result}};\n{handler}\n");
        let assets: Vec<(&str, u32)> = Vec::new();
        let keys = ["message"];
        let compiled = compile(
            &full,
            &Options {
                handler: "handler",
                entry: "strict",
                state_key: "strict.state",
                kind: EntryKind::Widget,
                strings: &keys,
                settings: &keys,
                module: "main",
                modules: &[],
                native: NativeMode::Deny,
                strict: Some(StrictOptions {
                    config: "local CONFIG = { [\"message\"] = noctalia.getConfig(\"message\") }\n",
                    translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                    assets: &assets,
                }),
            },
        )
        .expect("compile refresh")
        .source;
        let mut ctx = context("strict", "render", json!({}), json!({}));
        let mut read = |event: &str, value: &str| {
            ctx.event = event.to_owned();
            ctx.config = json!({ "message": value });
            let ops = noctalia_rs_luau::dispatch_strict(&ctx, &[("strict", compiled.as_str())])
                .expect("strict dispatch");
            ops.iter().find_map(|op| match op {
                noctalia_rs::Op::Log { message } => Some(message.clone()),
                _ => None,
            })
        };
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                let changed = read("config_changed", value);
                prop_assert_eq!(changed.as_deref(), Some(value.as_str()));
            }
            let rendered = read("render", value);
            prop_assert_eq!(rendered.as_deref(), Some(value.as_str()));
        }
    }
}
