//! Property tests for invariants that earlier fixes established case by case.
//!
//! Each property here generalizes one existing example test over its full
//! input domain. The example tests stay as readable anchors. The mapping
//! from fix subjects to these properties lives in
//! `docs/property-test-inventory.md`.

use proptest::prelude::*;

use crate::{EntryKind, NativeMode, Options, StrictOptions, compile};

use super::source;

fn compile_strict(handler: &str) -> Result<String, String> {
    let config = "local CONFIG = {}\n";
    let translations = "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n";
    compile(
        &source(handler),
        &Options {
            handler: "handler",
            entry: "widget",
            state_key: "hello.state",
            kind: EntryKind::Widget,
            strings: &["message", "name"],
            settings: &["message", "name"],
            module: "main",
            modules: &[],
            native: NativeMode::Deny,
            strict: Some(StrictOptions {
                config,
                translations,
                assets: &[],
            }),
        },
    )
    .map(|compiled| compiled.source)
    .map_err(|error| error.render("widget.rs"))
}

#[derive(Clone, Copy, Debug)]
enum Wrap {
    Vec,
    Array,
    TupleLeft,
    TupleRight,
    JsonObject,
}

impl Arbitrary for Wrap {
    type Parameters = ();
    type Strategy = BoxedStrategy<Self>;

    fn arbitrary_with(_: Self::Parameters) -> Self::Strategy {
        prop_oneof![
            Just(Self::Vec),
            Just(Self::Array),
            Just(Self::TupleLeft),
            Just(Self::TupleRight),
            Just(Self::JsonObject),
        ]
        .boxed()
    }
}

fn wrap(expr: &str, how: Wrap) -> String {
    match how {
        Wrap::Vec => format!("vec![{expr}]"),
        Wrap::Array => format!("[{expr}]"),
        Wrap::TupleLeft => format!("({expr}, 1)"),
        Wrap::TupleRight => format!("(1, {expr})"),
        Wrap::JsonObject => format!("json!({{\"k\": {expr}}})"),
    }
}

fn nested(wraps: &[Wrap], leaf: &str) -> String {
    wraps
        .iter()
        .fold(leaf.to_owned(), |expr, how| wrap(&expr, *how))
}

// A Bytes value nested at any depth and in any container shape is rejected
// from strict `json!`. Covers the byte containment fixes where examples
// used one fixed depth and shape per test.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn bytes_leaf_at_any_depth_is_rejected_from_strict_json(
        wraps in prop::collection::vec(any::<Wrap>(), 0..7)
    ) {
        let payload = nested(&wraps, "Bytes::new(vec![255u8])");
        let handler = format!(
            "use noctalia_rs::Bytes;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let payload = {payload};\n    let value = json!({{ \"payload\": payload }});\n    Ok(vec![Op::log(value.to_string())])\n}}\n"
        );
        let error = compile_strict(&handler).expect_err("bytes in strict json");
        prop_assert!(error.contains("cannot be placed in json!"), "{error}");
    }

    #[test]
    fn plain_byte_leaf_at_any_depth_is_accepted_in_strict_json(
        wraps in prop::collection::vec(any::<Wrap>(), 0..7)
    ) {
        let payload = nested(&wraps, "255u8");
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let payload = {payload};\n    let value = json!({{ \"payload\": payload }});\n    Ok(vec![Op::log(value.to_string())])\n}}\n"
        );
        compile_strict(&handler).expect("plain u8 in strict json");
    }
}

// Empty sibling lists neither clear nor invent byte depth. The read of a
// Bytes leaf stays a byte read wherever the empty list sits.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn byte_read_survives_empty_siblings_at_any_depth(
        depth in 0usize..7,
        empty_side in prop::bool::ANY,
        empty_at in 0usize..7,
    ) {
        fn build(depth: usize, empty_at: usize, bytes_first: bool, level: usize) -> (String, Vec<usize>) {
            if depth == 0 {
                return ("Bytes::new(vec![65u8])".to_owned(), vec![0, 0]);
            }
            let (inner, mut indexes) = build(depth - 1, empty_at, bytes_first, level + 1);
            let here = level == empty_at;
            let (expr, at) = match (here, bytes_first) {
                (true, true) => (format!("vec![{inner}, vec![]]"), 0),
                (true, false) => (format!("vec![vec![], {inner}]"), 1),
                (false, _) => (format!("vec![{inner}]"), 0),
            };
            indexes.insert(0, at);
            (expr, indexes)
        }
        let at = empty_at.min(depth);
        let (expr, indexes) = build(depth, at, empty_side, 0);
        let chain: String = indexes.iter().map(|index| format!("[{index}]")).collect();
        let handler = format!(
            "use noctalia_rs::Bytes;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let byte = {expr}{chain};\n    Ok(vec![Op::log(byte.to_string())])\n}}\n"
        );
        let output = compile_strict(&handler).expect("compile");
        prop_assert!(output.contains("string.byte("), "{output}");
    }
}

const LUAU_KEYWORDS: &[&str] = &[
    "and", "break", "continue", "do", "else", "elseif", "end", "false", "for",
    "function", "goto", "if", "in", "local", "nil", "not", "or", "repeat",
    "return", "then", "true", "until", "while",
];

// A Luau keyword used as a strict config key is always bracket accessed and
// never dotted. Plain keys stay dotted only where the emitter already does
// so, so this asserts the keyword half for every keyword.
#[test]
fn keyword_config_keys_always_use_bracket_access() {
    for key in LUAU_KEYWORDS {
        let handler = format!(
            "use noctalia_rs::Config;\n#[derive(Config)]\nstruct Settings {{\n    #[config(key = \"{key}\", default = \"x\")]\n    value: String,\n}}\nfn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    let settings = Settings::from_ctx(ctx);\n    Ok(vec![Op::log(settings.value)])\n}}\n"
        );
        let output = compile_strict(&handler).expect("compile");
        assert!(output.contains(&format!("[\"{key}\"]")), "{output}");
        assert!(!output.contains(&format!(".{key}")), "{output}");
    }
}

// Assignment targets that are not places fail closed with file, line, and
// column. The generator covers literal, call result, and temporary targets
// at statement start and after other statements.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn non_place_assignment_targets_fail_closed(
        target in prop::sample::select(vec!["1", "helper()", "make().field", "(1 + 2)"]),
        prefix in prop::bool::ANY,
    ) {
        let prelude = if prefix { "let _ = 1;\n    " } else { "" };
        let handler = format!(
            "fn helper() -> i64 {{ 1 }}\nstruct Holder {{ field: i64 }}\nfn make() -> Holder {{ Holder {{ field: 1 }} }}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    {prelude}{target} = 2;\n    Ok(Vec::new())\n}}\n"
        );
        let error = compile_strict(&handler).expect_err("non-place target");
        prop_assert!(error.starts_with("widget.rs:"), "{error}");
    }
}

// An escape (`?`) anywhere inside a match bound by a statement runs in
// the current function. Positions cover the scrutinee, arm bodies, macro
// arguments, and loop bounds. A match nested in a larger expression still
// fails closed, covered by the return test below.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn escapes_in_a_binding_match_stay_in_the_current_function(
        position in prop::sample::select(vec!["scrutinee", "receiver", "macro", "range", "arm"]),
    ) {
        let value_fn = match position {
            "scrutinee" => "fn value(ctx: &Context) -> Result<i64> {\n    let n = match read(ctx)? { _ => 7 };\n    Ok(n)\n}",
            "receiver" => "fn value(ctx: &Context) -> Result<String> {\n    let text = match true { true => ctx.read_file(\"x\")?.trim().to_owned(), false => String::new() };\n    Ok(text)\n}",
            "macro" => "fn value(ctx: &Context) -> Result<String> {\n    let text = match true { true => format!(\"{}\", read_str(ctx)?), false => String::new() };\n    Ok(text)\n}",
            "range" => "fn value(ctx: &Context) -> Result<i64> {\n    let v = match true { true => { let mut t = 0; for i in 0..bound(ctx)? { t = t + i; } t }, false => 0 };\n    Ok(v)\n}",
            _ => "fn value(ctx: &Context) -> Result<i64> {\n    let n = match true { true => read(ctx)?, false => 0 };\n    Ok(n)\n}",
        };
        let handler = format!(
            "fn read(_ctx: &Context) -> Result<i64> {{ return Ok(1); }}\nfn read_str(_ctx: &Context) -> Result<String> {{ return Ok(String::new()); }}\nfn bound(_ctx: &Context) -> Result<i64> {{ return Ok(2); }}\n{value_fn}\nfn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    let value = value(ctx);\n    Ok(vec![Op::log(format!(\"{{:?}}\", value.is_ok()))])\n}}\n"
        );
        let output = compile_strict(&handler).expect("escape in binding match");
        let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
        prop_assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    }

    #[test]
    fn return_anywhere_in_a_value_match_fails_closed(
        arm in prop::sample::select(vec!["true", "false"]),
    ) {
        let handler = format!(
            "fn choose(flag: bool) -> i64 {{\n    1 + (match flag {{ true => {a}, false => {b} }})\n}}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    Ok(vec![Op::log(choose(true).to_string())])\n}}\n",
            a = if arm == "true" { "return 7" } else { "0" },
            b = if arm == "true" { "0" } else { "return 7" },
        );
        let error = compile_strict(&handler).expect_err("return in value match");
        prop_assert!(error.contains("widget.rs:"), "{error}");
        prop_assert!(error.contains("used as a value"), "{error}");
    }
}

// Guard place resolution follows proven std lock storage only. The same
// write shape compiles for every proven storage form and fails closed for
// every lookalike form.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn guard_writes_compile_only_for_proven_std_lock_storage(
        form in prop::sample::select(vec!["module_static", "qualified", "lazy", "block_local", "crate_mutex", "user_method", "effect_msg"]),
    ) {
        let (decl, target) = match form {
            "module_static" => ("static LOCK: Mutex<i64> = Mutex::new(0);", "*LOCK.lock().unwrap() = 5;"),
            "qualified" => ("static LOCK: Mutex<i64> = Mutex::new(0);", "*crate::LOCK.lock().unwrap() = 5;"),
            "lazy" => ("static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));", "*STATE.lock().unwrap() = 5;"),
            "block_local" => ("", "static LOCK: Mutex<i64> = Mutex::new(0);\n    *LOCK.lock().unwrap() = 5;"),
            "crate_mutex" => ("struct Mutex<T> { value: T }\nimpl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }\nstatic STATUS: Mutex<i64> = Mutex { value: 0 };", "*STATUS.lock() = 5;"),
            "user_method" => ("struct S { v: i64 }\nimpl S { fn borrow_mut(&mut self) -> &mut i64 { &mut self.v } }\nstatic STATUS: S = S { v: 0 };", "*STATUS.borrow_mut() = 5;"),
            _ => ("static LOCK: Mutex<i64> = Mutex::new(0);", "*LOCK.lock().expect({ let _ = 1; \"x\" }) = 5;"),
        };
        let proven = matches!(form, "module_static" | "qualified" | "block_local");
        let handler = format!(
            "use std::sync::{{LazyLock, Mutex}};\n{decl}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    {target}\n    Ok(vec![Op::log(\"done\")])\n}}\n"
        );
        match compile_strict(&handler) {
            Ok(_) => prop_assert!(proven, "unproven storage compiled"),
            Err(error) => {
                prop_assert!(!proven, "proven storage rejected: {error}");
                prop_assert!(error.contains("assignment target"), "{error}");
            }
        }
    }
}

// A mutable helper parameter that is not a plain identifier fails closed.
// Tuple, struct, and slice pattern parameters are all rejected at the
// parameter span. This restores the deleted example-test case as a class.
#[test]
fn non_identifier_mut_parameters_fail_closed() {
    for pattern in ["tuple2", "tuple3", "slice", "struct"] {
        let (decl, call, extra) = match pattern {
            "tuple2" => (
                "fn bump((a0, a1): (&mut i64, &mut i64)) -> i64 { *a0 }",
                "bump((&mut n, &mut m))",
                "",
            ),
            "tuple3" => (
                "fn bump((a0, a1, a2): (&mut i64, &mut i64, &mut i64)) -> i64 { *a1 }",
                "bump((&mut n, &mut m, &mut n))",
                "",
            ),
            "slice" => (
                "fn bump([a0, ..]: [&mut i64; 2]) -> i64 { *a0 }",
                "bump([&mut n, &mut m])",
                "",
            ),
            _ => (
                "fn bump(Holder { field }: &mut Holder) -> i64 { *field }",
                "bump(&mut holder)",
                "struct Holder {\n    field: i64,\n}\n",
            ),
        };
        let handler = format!(
            "{extra}{decl}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let mut n = 0;\n    let mut m = 0;\n    let mut holder = Holder {{ field: 0 }};\n    let _ = {call};\n    Ok(vec![Op::log(n.to_string())])\n}}\n"
        );
        let compiled = compile(
            &source(&handler),
            &super::options("handler", EntryKind::Widget),
        );
        let error =
            compiled.expect_err("pattern parameter").render("widget.rs");
        assert!(error.contains("widget.rs:"), "{error}");
    }
}

// A crate Props reached through k repeated `super` segments keeps its
// constructor for every k, not only the tested k = 2.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn crate_props_survives_any_super_depth(k in 0usize..7) {
        let use_path = if k == 0 {
            "crate::local::Props".to_owned()
        } else {
            format!("{}::local::Props", std::iter::repeat_n("super", k).collect::<Vec<_>>().join("::"))
        };
        let mut nested = format!("use {use_path};\npub fn value() -> i64 {{ Props::new() }}");
        let mut call_path = "value()".to_owned();
        for level in (0..k).rev() {
            nested = format!("pub mod n{level} {{\n{nested}\n}}");
            call_path = format!("n{level}::{call_path}");
        }
        let handler = format!(
            "mod local {{\n    pub struct Props;\n    impl Props {{\n        pub fn new() -> i64 {{ 9 }}\n    }}\n}}\n{nested}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    let value = {call_path};\n    Ok(vec![Op::log(value.to_string())])\n}}\n"
        );
        let output = compile_strict(&handler).expect("compile");
        prop_assert!(output.contains("= 9"), "{output}");
    }
}

// A module alias renamed to Props and re-exported through any number of
// glob hops still resolves to the crate binding and is rejected.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn glob_reexported_module_alias_any_depth_is_rejected(hops in 0usize..6) {
        let mut mods = String::from("mod local {\n    pub struct Other;\n    impl Other {\n        pub fn new() -> i64 { 9 }\n    }\n}\nmod exports {\n    pub use crate::local as alias;\n}\n");
        let mut prev = "exports".to_owned();
        for i in 0..hops {
            let name = format!("hop{i}");
            mods.push_str(&format!("mod {name} {{\n    pub use crate::{prev}::*;\n}}\n"));
            prev = name;
        }
        let handler = format!(
            "{mods}use crate::{prev}::alias::Other as Props;\nfn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    let value = Props::new();\n    let _ = ctx;\n    Ok(vec![Op::log(value.to_string())])\n}}\n"
        );
        let error = compile_strict(&handler).expect_err("glob alias");
        prop_assert!(error.contains("Props::new"), "{error}");
    }
}

// An action handle copied through plain locals keeps the original action
// id. A reassignment at any copy step breaks resolution and fails closed.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn action_handle_copies_keep_id_and_reassignment_breaks_it(
        copies in 0usize..5,
        reassign_at in prop::option::of(0usize..5),
    ) {
        let mut body = String::from("let mut a0 = Action::<Refresh>::new();\n");
        let mut last = "a0".to_owned();
        if reassign_at == Some(0) {
            body.push_str("a0 = Action::<Other>::new();\n");
        }
        for i in 1..=copies {
            if reassign_at == Some(i) {
                body.push_str(&format!("{last} = Action::<Other>::new();\n"));
            }
            body.push_str(&format!("let a{i} = {last};\n"));
            last = format!("a{i}");
        }
        let broke = reassign_at.is_some_and(|at| at <= copies);
        let handler = format!(
            "use noctalia_rs::{{Action, Props}};\nstruct Refresh;\nstruct Other;\nfn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    if ctx.event == \"action\" {{\n        return Ok(vec![Op::log(\"action\")]);\n    }}\n    {body}    let tree = ui::button(Props::new().action(\"onClick\", &{last}));\n    Ok(vec![Op::BarRender {{ tree }}])\n}}\n"
        );
        match compile_strict(&handler) {
            Ok(output) => {
                prop_assert!(!broke, "reassigned handle compiled: {output}");
                prop_assert!(
                    output.contains(&format!("onClick = \"{}\"", crate::strict::action_global("Refresh"))),
                    "{output}"
                );
            }
            Err(error) => {
                prop_assert!(broke, "clean handle chain rejected: {error}");
                prop_assert!(error.contains("must resolve to one name at compile time"), "{error}");
            }
        }
    }
}

// A strict helper body that reads a declared setting sees the setting
// through the same live read as the handler body. The helper emitter must
// carry the declared settings, at any helper depth.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn strict_helpers_read_declared_settings_at_any_depth(
        depth in 1usize..5,
        declared in prop::bool::ANY,
    ) {
        let mut chain = "fn leaf(ctx: &Context) -> String {\n    ctx.config_str(\"message\").unwrap_or_default().into_owned()\n}\n".to_owned();
        for i in 0..depth {
            chain.push_str(&format!(
                "fn level{i}(ctx: &Context) -> String {{ {} }}\n",
                if i == 0 { "leaf(ctx)".to_owned() } else { format!("level{}(ctx)", i - 1) }
            ));
        }
        let entry_call = format!("level{}(ctx)", depth - 1);
        let handler = format!(
            "{chain}fn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    let value = {entry_call};\n    Ok(vec![Op::log(value)])\n}}\n"
        );
        let config = "local CONFIG = {}\n";
        let translations = "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n";
        let settings: &[&str] = if declared { &["message"] } else { &[] };
        let compiled = compile(
            &source(&handler),
            &Options {
                handler: "handler",
                entry: "widget",
                state_key: "hello.state",
                kind: EntryKind::Widget,
                strings: &[],
                settings,
                module: "main",
                modules: &[],
                native: NativeMode::Deny,
                strict: Some(StrictOptions {
                    config,
                    translations,
                    assets: &[],
                }),
            },
        );
        let output = compiled.expect("compile").source;
        if declared {
            prop_assert!(output.contains("= CONFIG[\"message\"]"), "{output}");
        } else {
            prop_assert!(output.contains("getConfig(\"message\")"), "{output}");
            prop_assert!(!output.contains("= CONFIG[\"message\"]"), "{output}");
        }
    }
}

// Report counting counts definitions, not text that mentions them.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn function_definitions_counts_only_real_definitions(
        defs in prop::collection::vec("[a-z_]{1,8}", 0..6),
        fakes in prop::collection::vec("[a-z_]{1,8}", 0..6),
        sprinkle in prop::collection::vec(0u8..4, 0..6),
    ) {
        let mut lines: Vec<String> = Vec::new();
        let mut expected = 0usize;
        for (index, name) in defs.iter().enumerate() {
            if sprinkle.get(index).copied().unwrap_or(2) == 0 {
                lines.push(format!("local s{index} = \"local function {name}()\""));
            }
            lines.push(format!("local function {name}()"));
            lines.push("end".to_owned());
            expected += 1;
            if sprinkle.get(index).copied().unwrap_or(2) == 1 {
                lines.push(format!("local function {name}() return 1 end"));
            }
        }
        for (index, name) in fakes.iter().enumerate() {
            lines.push(format!("-- local function {name}()"));
            lines.push(format!("{name} = function() return 1 end"));
            let _ = index;
        }
        let source = lines.join("\n");
        prop_assert_eq!(crate::report::function_definitions(&source), expected);
    }
}

fn expr(depth: u32) -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just("1".to_owned()),
        Just("42".to_owned()),
        Just("\"text\"".to_owned()),
        Just("true".to_owned()),
        Just("nil".to_owned()),
        Just("value".to_owned()),
        Just("value.field".to_owned()),
        Just("value[1]".to_owned()),
    ];
    if depth == 0 {
        return leaf.boxed();
    }
    prop_oneof![
        leaf,
        (expr(depth - 1), expr(depth - 1))
            .prop_map(|(a, b)| format!("{a} + {b}")),
        (expr(depth - 1), expr(depth - 1))
            .prop_map(|(a, b)| format!("call({a}, {b})")),
        expr(depth - 1).prop_map(|a| format!("{{ key = {a} }}")),
        expr(depth - 1).prop_map(|a| format!("({a})")),
    ]
    .boxed()
}

// Printed Luau parses again and printing is a fixed point. Every generated
// script the strict emitter could produce must survive the round trip.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn luau_print_parse_round_trip_is_idempotent(
        body in prop::collection::vec(expr(3), 1..5),
    ) {
        let source = body
            .iter()
            .enumerate()
            .map(|(index, value)| format!("local v{index} = {value}\n"))
            .collect::<String>();
        let printed_once = crate::luau_ast::print_script(&crate::luau_ast::parse_script(
            &source, "prop.rs",
        ));
        let printed_twice = crate::luau_ast::print_script(&crate::luau_ast::parse_script(
            &printed_once, "prop.rs",
        ));
        prop_assert_eq!(printed_once, printed_twice);
    }
}

// Nullness follows tuple slots through destructuring and helper
// parameters. A may-null slot reaching a map insert is rejected. A proven
// slot compiles.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn tuple_nullness_reaches_or_misses_the_sink(
        left_null in prop::bool::ANY,
        right_null in prop::bool::ANY,
        slot in prop::sample::select(vec!["left", "right"]),
        path in prop::sample::select(vec!["destructure", "helper", "local"]),
    ) {
        let leaf = |null: bool| if null { "Value::Null" } else { "json!(1)" };
        let pair = format!("({}, {})", leaf(left_null), leaf(right_null));
        let selected_null = if slot == "left" { left_null } else { right_null };
        let pick = if slot == "left" {
            "let (value, _) = pair;"
        } else {
            "let (_, value) = pair;"
        };
        let pick_held = pick.replace("pair", "held");
        let body = match path {
            "destructure" => format!("let pair = {pair};\n    {pick}"),
            "local" => format!("let pair = {pair};\n    let held = pair;\n    {pick_held}"),
            _ => format!(
                "let mut map = Map::new();\n    put(&mut map, {pair});\n    return Ok(vec![Op::log(\"done\")]);"
            ),
        };
        let handler = if path == "helper" {
            format!(
                "use serde_json::Map;\nfn put(map: &mut Map, pair: (Value, Value)) {{\n    let value = pair.{};\n    map.insert(\"k\".to_owned(), value);\n}}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    {body}\n}}\n",
                if slot == "left" { 0 } else { 1 }
            )
        } else {
            format!(
                "use serde_json::Map;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    {body}\n    let mut map = Map::new();\n    map.insert(\"k\".to_owned(), value);\n    Ok(vec![Op::log(\"done\")])\n}}\n"
            )
        };
        let compiled = compile(
            &source(&handler),
            &super::options("handler", EntryKind::Service),
        );
        match compiled {
            Ok(_) => prop_assert!(!selected_null, "null slot compiled on {path}"),
            Err(error) => {
                prop_assert!(selected_null, "proven slot rejected on {path}: {error}");
                prop_assert!(error.message.contains("json null"), "{error}");
            }
        }
    }
}

// The Luau AST parser rejects every Luau keyword as an identifier,
// including `continue` and `goto`. The parser shares the compiler's
// keyword predicate instead of keeping a second list.
#[test]
fn luau_parser_rejects_keywords_as_identifiers() {
    for keyword in LUAU_KEYWORDS {
        let parsed = crate::luau_ast::parse_script(
            &format!("local {keyword} = 1\n"),
            "prop.rs",
        );
        assert!(parsed.opaque, "{keyword} parsed as an identifier");
    }
    let plain = crate::luau_ast::parse_script("local value = 1\n", "prop.rs");
    assert!(!plain.opaque, "plain identifier became opaque");
}
