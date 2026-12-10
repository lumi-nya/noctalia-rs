use super::ast::{
    Expr, ExprKind, Script, StmtKind, TableField, TableFieldKind,
};
use super::{
    fold_constants, parse_script, print_script, prune_callbacks,
    remove_dead_code, specialize_tables,
};

fn script(source: &str) -> Script {
    parse_script(source, "generated.lua")
}

#[test]
fn constant_folding_rejects_inexact_values() {
    let source = concat!(
        "local overflow = 9223372036854775807 + 1\n",
        "local edge = -9223372036854775807 - 1\n",
        "local inexact = 9007199254740993 + 1\n",
        "local exact = 9007199254740992 + 0\n",
        "local text = \"a\" .. \"b\"\n",
    );
    let folded = fold_constants(&script(source));
    let printed = print_script(&folded);
    assert!(printed.contains("local overflow = 9223372036854775807 + 1"));
    assert!(printed.contains("local edge = -9223372036854775807 - 1"));
    assert!(printed.contains("local inexact = 9007199254740993 + 1"));
    assert!(printed.contains("local exact = 9007199254740992"));
    assert!(printed.contains("local text = \"ab\""));
    let again = print_script(&fold_constants(&folded));
    assert_eq!(again, printed);
}

#[test]
fn constant_if_keeps_binding_scope() {
    let source = concat!(
        "local x = 0\n",
        "if true then\n",
        "  local x = 1\n",
        "end\n",
        "local x = x + 1\n",
        "print(x)\n",
    );
    let printed = print_script(&fold_constants(&script(source)));
    assert!(printed.contains("do"), "{printed}");
    assert!(printed.contains("local x = 1"), "{printed}");
    assert!(printed.contains("local x = x + 1"), "{printed}");
}

#[test]
fn dead_code_removal_keeps_evaluation_order() {
    let source = concat!(
        "local used = 1\n",
        "local dead = 2\n",
        "host_call(used)\n",
        "return used\n",
        "host_call(\"never\")\n",
    );
    let cleaned = remove_dead_code(&script(source));
    let printed = print_script(&cleaned);
    assert!(printed.contains("local used = 1"));
    assert!(!printed.contains("local dead"));
    assert!(printed.contains("host_call(used)\nreturn used\n"));
    assert!(!printed.contains("never"));
    assert_eq!(print_script(&remove_dead_code(&cleaned)), printed);
}

#[test]
fn dead_code_removal_keeps_loop_and_condition_reads() {
    let source = concat!(
        "local settings = {}\n",
        "for key, value in pairs(settings) do\n",
        "  print(key, value)\n",
        "end\n",
        "local total = 0\n",
        "while total < 3 do\n",
        "  total = total + 1\n",
        "end\n",
        "for index = 1, total do\n",
        "  print(index)\n",
        "end\n",
    );
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(printed.contains("local settings = {}"), "{printed}");
    assert!(printed.contains("pairs(settings)"), "{printed}");
    assert!(printed.contains("while total < 3 do"), "{printed}");
    assert!(printed.contains("for index = 1, total do"), "{printed}");
}

#[test]
fn callback_pruning_keeps_official_callbacks() {
    let source = concat!(
        "local function body_x() end\n",
        "function onX() body_x() end\n",
        "function onY() body_x() end\n",
        "function __strict_callback(id, ...) body_x() end\n",
        "local callbacks = { cb = onX }\n",
    );
    let pruned = prune_callbacks(&script(source));
    let printed = print_script(&pruned);
    assert!(printed.contains("function onX() body_x() end"));
    assert!(printed.contains("function onY() body_x() end"));
    assert!(!printed.contains("function __strict_callback("));
    assert!(printed.contains("cb = onX"));
    assert_eq!(print_script(&prune_callbacks(&pruned)), printed);
}

#[test]
fn callback_pruning_keeps_multi_value_initializers() {
    let source =
        concat!("local cb, out = function() end, side()\n", "print(out)\n",);
    let printed = print_script(&prune_callbacks(&script(source)));
    assert!(printed.contains("side()"), "{printed}");
}

#[test]
fn empty_tables_keep_distinct_identities() {
    let source = concat!(
        "local first = {}\n",
        "local second = {}\n",
        "host_call(first, second)\n",
    );
    let printed = print_script(&specialize_tables(&script(source)));
    assert_eq!(printed, source);
}

#[test]
fn parses_realistic_generated_strict_script() {
    let source = concat!(
        "--!nonstrict\n",
        "-- Generated from Rust by noctalia-rs.\n",
        "\n",
        "local STATE_KEY = \"state\"\n",
        "local ENTRY = \"render\"\n",
        "local PAYLOAD_EMPTY = {}\n",
        "local CONFIG = {}\n",
        "\n",
        "local function body_render(...)\n",
        "  local args = { name = \"render\", args = { ... } }\n",
        "  local callback = function(value) return value end\n",
        "  if args.name == \"render\" then callback(args) end\n",
        "  return callback(args)\n",
        "end\n",
        "\n",
        "function onRender(...)\n",
        "  return body_render(...)\n",
        "end\n",
        "\n",
        "local url = \"https://example.test/a--b\"\n",
        "host_call(url)\n",
        "state.watch(STATE_KEY, function()\n",
        "  local payload = { source = \"state\", nested = { flag = true, count = 2 } }\n",
        "  body_render(payload)\n",
        "end)\n",
    );
    let parsed = script(source);
    assert_eq!(print_script(&parsed), source);
    assert!(parsed.statements.iter().any(|statement| matches!(
        statement.kind,
        StmtKind::LocalFunction { .. }
    )));
    assert!(
        parsed.statements.iter().any(|statement| matches!(
            statement.kind,
            StmtKind::Function { .. }
        ))
    );
    assert!(parsed.statements.iter().any(|statement| {
        let StmtKind::Call(expr) = &statement.kind else {
            return false;
        };
        matches!(expr.kind, ExprKind::Call { ref callee, .. }
            if matches!(callee.kind, ExprKind::Field { .. }))
    }));
    assert!(parsed.statements.iter().any(|statement| {
        let StmtKind::Local { values, .. } = &statement.kind else {
            return false;
        };
        values
            .first()
            .is_some_and(|value| matches!(value.kind, ExprKind::String(ref text) if text == "https://example.test/a--b"))
    }));
}

#[test]
fn printer_parenthesizes_by_precedence() {
    let source = "local value = (x + 1) * 2\nlocal other = x - (1 - 2)\n";
    let printed = print_script(&script(source));
    assert!(printed.contains("(x + 1) * 2"), "{printed}");
    assert!(printed.contains("x - (1 - 2)"), "{printed}");
}

#[test]
fn hex_escapes_fold_to_their_bytes() {
    let folded = fold_constants(&script("local text = \"\\x41\" .. \"!\"\n"));
    let printed = print_script(&folded);
    assert!(printed.contains("\"A!\""), "{printed}");
}

#[test]
fn field_function_declarations_keep_their_receiver() {
    let source =
        concat!("local handlers = {}\n", "function handlers.run() end\n",);
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(printed.contains("local handlers = {}"), "{printed}");
}

#[test]
fn opaque_statements_block_dead_local_removal() {
    let source = concat!(
        "local table_value = { x = 0 }\n",
        "table_value.x += 1\n",
        "host_call(table_value)\n",
    );
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(
        printed.contains("local table_value = { x = 0 }"),
        "{printed}"
    );
}

#[test]
fn effects_that_can_raise_are_not_dead() {
    let source = concat!("local unused = {} + 1\n", "host_call(1)\n",);
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(printed.contains("local unused = {} + 1"), "{printed}");
}

#[test]
fn unused_is_array_helper_is_removed() {
    let source = concat!(
        "local function is_array(value) return value ~= nil end\n",
        "host_call({ 1 })\n",
    );
    let printed = print_script(&specialize_tables(&script(source)));
    assert!(!printed.contains("function is_array("), "{printed}");
}

#[test]
fn used_is_array_helper_is_kept() {
    let source = concat!(
        "local function is_array(value) return value ~= nil end\n",
        "host_call(is_array(1))\n",
    );
    let printed = print_script(&specialize_tables(&script(source)));
    assert!(printed.contains("function is_array("), "{printed}");
}

#[test]
fn opaque_scripts_are_returned_unchanged() {
    let source = concat!(
        "local counter = 0\n",
        "register(function() counter += 1 end)\n",
        "host_call(counter)\n",
    );
    let parsed = script(source);
    assert!(parsed.opaque, "compound assignment is opaque");
    assert_eq!(print_script(&remove_dead_code(&parsed)), source);
    assert_eq!(print_script(&prune_callbacks(&parsed)), source);
    assert_eq!(print_script(&specialize_tables(&parsed)), source);
}

#[test]
fn radix_literals_stay_one_token() {
    let source = "local mask = 0xFF\nhost_call(mask)\n";
    let printed = print_script(&script(source));
    assert!(printed.contains("0xFF"), "{printed}");
    assert!(!printed.contains("\nFF"), "{printed}");
}

#[test]
fn keyed_nil_initializers_are_kept() {
    let source = "local unused = {[nil] = 1}\nhost_call(1)\n";
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(printed.contains("{[nil] = 1}"), "{printed}");
}

#[test]
fn false_if_without_else_is_removed() {
    let source =
        "if 1 == 2 then host_call(\"never\") end\nhost_call(\"live\")\n";
    let printed = print_script(&fold_constants(&script(source)));
    assert!(!printed.contains("never"), "{printed}");
    assert!(printed.contains("live"), "{printed}");
}

#[test]
fn keyword_table_keys_use_the_bracket_form() {
    let mut script = script("local value = {}\n");
    let span = script.statements[0].span.clone();
    let value_span = span.clone();
    script.statements[0].original = None;
    if let StmtKind::Local { values, .. } = &mut script.statements[0].kind
        && let Some(Expr {
            kind: ExprKind::Table(fields),
            original,
            ..
        }) = values.first_mut()
    {
        *original = None;
        fields.push(TableField {
            span,
            kind: TableFieldKind::Named(
                "end".to_owned(),
                Expr {
                    span: value_span,
                    kind: ExprKind::Integer(1),
                    original: None,
                },
            ),
            leading: String::new(),
            separator: String::new(),
            original: None,
        });
    }
    let printed = print_script(&script);
    assert!(printed.contains("[\"end\"] = 1"), "{printed}");
    assert!(!printed.contains(" end = 1"), "{printed}");
}

#[test]
fn rewritten_postfix_receivers_are_grouped() {
    let source = "local value = (\"a\" .. \"b\"):sub(1, 1)\n";
    let printed = print_script(&fold_constants(&script(source)));
    assert!(printed.contains("(\"ab\"):sub(1, 1)"), "{printed}");
}

#[test]
fn long_comments_do_not_swallow_code() {
    let source = concat!("local x = 7\n", "--[[ note ]] print(x)\n",);
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(printed.contains("local x = 7"), "{printed}");
}

#[test]
fn shadowed_setmetatable_is_never_invented() {
    let source = concat!(
        "local function setmetatable(value) return value end\n",
        "local values = { 1, 2 }\n",
        "host_call(setmetatable, values)\n",
    );
    let printed = print_script(&specialize_tables(&script(source)));
    assert!(!printed.contains("__noctalia_array"), "{printed}");
    assert!(!printed.contains("setmetatable({"), "{printed}");
}

#[test]
fn list_values_continue_across_newlines() {
    let source = concat!(
        "local function f()\n",
        "  return 1,\n",
        "  side()\n",
        "end\n",
    );
    let parsed = script(source);
    assert!(!parsed.opaque, "the list parses as one return");
    let printed = print_script(&parsed);
    assert!(printed.contains("return 1,"), "{printed}");
    assert!(printed.contains("side()"), "{printed}");
}

#[test]
fn negative_base_of_exponentiation_keeps_parentheses() {
    let source = "local value = (-2) ^ 2\n";
    let printed = print_script(&fold_constants(&script(source)));
    assert!(printed.contains("(-2) ^ 2"), "{printed}");
}

#[test]
fn declared_local_survives_a_function_assignment() {
    let source = concat!("local onClick\n", "function onClick() end\n",);
    let printed = print_script(&remove_dead_code(&script(source)));
    assert!(printed.contains("local onClick"), "{printed}");
}

#[test]
fn semicolon_separated_calls_stay_separate() {
    let source = concat!(
        "local function f()\n",
        "  g()\n",
        "  ;(h)()\n",
        "  return 1 + 2\n",
        "end\n",
    );
    let printed = print_script(&fold_constants(&script(source)));
    assert!(printed.contains(";"), "{printed}");
    assert!(printed.contains("(h)()"), "{printed}");
}

#[test]
fn negative_zero_survives_folding() {
    let source = "local value = 1 / -0\n";
    let printed = print_script(&fold_constants(&script(source)));
    assert!(printed.contains("-0"), "{printed}");
}

#[test]
fn literal_bases_do_not_take_call_suffixes() {
    let source = concat!("local value = 1\n", "(g)({2})\n",);
    let parsed = script(source);
    assert!(!parsed.opaque, "{parsed:?}");
    assert_eq!(parsed.statements.len(), 2);
}
