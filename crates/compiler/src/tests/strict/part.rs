use super::*;

/// A lock guard is a copy, so `*LOCK.lock().unwrap() = value` must write the
/// static rather than the guard. The guard wrappers resolve to the storage.
#[test]
fn strict_writes_through_a_static_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = Status { ready: true };
    *LOCK.lock().unwrap_or_else(|error| error.into_inner()) = Status { ready: false };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK = { ready = true }"),
        "{output}"
    );
    assert!(
        output.contains("__static_main__LOCK = { ready = false }"),
        "{output}"
    );
}

/// A field or index on a guard writes the static's table, not the guard copy.
#[test]
fn strict_writes_a_guarded_field_and_index() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool, items: Vec<bool> }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false, items: Vec::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    LOCK.lock().unwrap().ready = true;
    LOCK.lock().unwrap().items.push(true);
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK.ready = true"),
        "{output}"
    );
}

/// A static declared inside the handler is stored in a block local.
#[test]
fn strict_writes_a_block_local_static_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
    *LOCK.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__local_"), "{output}");
    assert!(output.contains("= { ready = true }"), "{output}");
}

/// A crate method named like a guard does not alias a static, so its result is
/// not a place the emitter can name.
#[test]
fn strict_rejects_a_custom_method_shaped_like_a_guard() {
    let handler = r#"
struct Status { ready: bool }
impl Status {
    fn borrow_mut(&mut self) -> &mut bool { &mut self.ready }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut status = Status { ready: false };
    *status.borrow_mut() = true;
    Ok(vec![Op::log("done")])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("custom guard");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

/// A lazy or once static emits `nil` for its slot and its initializer is
/// not proven to have run, so a guard-backed write to it fails closed.
#[test]
fn strict_rejects_writes_through_a_lazy_lock_guard() {
    let cases = [
        // Whole-value write through a module-level LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#,
        // Field write through a module-level LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    STATE.lock().unwrap().ready = true;
    Ok(vec![Op::log("done")])
}
"#,
        // Index write through a module-level LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
static STATE: LazyLock<Mutex<Vec<i64>>> = LazyLock::new(|| Mutex::new(vec![0]));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    STATE.lock().unwrap()[0] = 5;
    Ok(vec![Op::log("done")])
}
"#,
        // Whole-value write through a module-level OnceLock guard.
        r#"
use std::sync::{Mutex, OnceLock};
struct Status { ready: bool }
static STATE: OnceLock<Mutex<Status>> = OnceLock::new();
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#,
        // Whole-value write through a block-local LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#,
        // Field write through a block-local LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
    STATE.lock().unwrap().ready = true;
    Ok(vec![Op::log("done")])
}
"#,
        // Index write through a block-local OnceLock guard.
        r#"
use std::sync::{Mutex, OnceLock};
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: OnceLock<Mutex<Vec<i64>>> = OnceLock::new();
    STATE.lock().unwrap()[0] = 5;
    Ok(vec![Op::log("done")])
}
"#,
    ];
    for handler in cases {
        let error = compile_strict_assets(handler, &[])
            .expect_err("guard write to a lazy static");
        assert!(error.contains("assignment target"), "{error}");
        assert!(
            error.contains("initializer is not proven to have run"),
            "{error}"
        );
        assert!(error.contains("widget.rs:"), "{error}");
    }
}

/// A message with an effect would have to run before the right side, which the
/// assignment lowering cannot order yet, so the target fails closed. A literal
/// message is accepted.
#[test]
fn strict_expect_message_effects_fail_closed() {
    let effect = r#"
use std::sync::Mutex;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    *LOCK.lock().expect({ n += 1; "poisoned" }) = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict_assets(effect, &[]).expect_err("effect message");
    assert!(error.contains("assignment target"), "{error}");

    let literal = r#"
use std::sync::Mutex;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().expect("poisoned") = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(literal, &[]).expect("literal message");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");
}

/// A block-local static is guard storage only when its declared type is.
#[test]
fn strict_rejects_block_local_guards_without_proven_storage() {
    let crate_mutex = r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> {
    fn lock(&self) -> &T { &self.value }
}
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATUS: Mutex<Status> = Mutex { value: Status { ready: false } };
    *STATUS.lock() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(crate_mutex, &[]).expect_err("crate mutex");
    assert!(error.contains("assignment target"), "{error}");

    let lazy_user = r#"
use std::sync::LazyLock;
struct Status { ready: bool }
impl Status {
    fn borrow_mut(&mut self) -> &mut bool { &mut self.ready }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Status> = LazyLock::new(|| Status { ready: false });
    *STATE.borrow_mut() = true;
    Ok(vec![Op::log("done")])
}
"#;
    let error = compile_strict_assets(lazy_user, &[]).expect_err("lazy user");
    assert!(error.contains("assignment target"), "{error}");
}

/// A read guard yields `&T`, so assigning through `RwLock::read`, `borrow`,
/// or `deref` must fail closed instead of writing the backing static. This
/// covers dereference, field, and index targets, including the
/// `unwrap_or_else` poison recovery shape.
#[test]
fn strict_rejects_writes_through_an_rwlock_read_guard() {
    let targets = [
        "*RW.read().unwrap() = Status { ready: true, items: Vec::new() };",
        "RW.read().unwrap().ready = true;",
        "RW.read().unwrap().items[0] = true;",
        "*RW.read().unwrap_or_else(|error| error.into_inner()) = \
         Status { ready: true, items: Vec::new() };",
        "*RW.borrow() = Status { ready: true, items: Vec::new() };",
        "*RW.write().unwrap().deref() = Status { ready: true, items: Vec::new() };",
    ];
    for target in targets {
        let handler = format!(
            "use std::sync::RwLock;\n\
             struct Status {{ ready: bool, items: Vec<bool> }}\n\
             static RW: RwLock<Status> = \
             RwLock::new(Status {{ ready: false, items: Vec::new() }});\n\
             fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    {target}\n    \
             Ok(vec![Op::log(\"done\")])\n}}\n"
        );
        let error = compile_strict_assets(&handler, &[])
            .expect_err("write through a read guard");
        assert!(error.contains("widget.rs:"), "{target}: {error}");
        assert!(error.contains("assignment target"), "{target}: {error}");
    }
}

/// Write guards still write the backing static, and a read guard or
/// `borrow()` in a read expression still compiles.
#[test]
fn strict_writes_through_an_rwlock_write_guard_and_reads_through_a_read_guard()
{
    let handler = r#"
use std::sync::RwLock;
struct Status { ready: bool, items: Vec<bool> }
static RW: RwLock<Status> = RwLock::new(Status { ready: false, items: Vec::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *RW.write().unwrap() = Status { ready: true, items: vec![false] };
    RW.write().unwrap().ready = false;
    let ready = RW.read().unwrap().ready;
    let borrowed = RW.borrow().ready;
    Ok(vec![Op::log(format!("{ready} {borrowed}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains(
            "__static_main__RW = { items = { false }, ready = true }"
        ),
        "{output}"
    );
    assert!(
        output.contains("__static_main__RW.ready = false"),
        "{output}"
    );
}

/// `borrow_mut` on proven lock storage is a write chain and still writes
/// the backing static.
#[test]
fn strict_writes_through_a_proven_static_borrow_mut_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.borrow_mut() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK = { ready = true }"),
        "{output}"
    );
}

/// A later argument that lowers statements can change an earlier place, so
/// the earlier argument is snapshotted before that happens.
#[test]
fn strict_snapshots_a_place_before_a_later_writeback() {
    let handler = r#"
fn reset(n: &mut i64) -> i64 { *n = 1; 0 }
fn pick(a: i64, b: i64) -> i64 { a * 10 + b }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let out = pick(n, reset(&mut n));
    Ok(vec![Op::log(out.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    let call = output
        .lines()
        .find(|line| line.contains("= __noctalia_helper_main__pick_"))
        .expect("pick call");
    assert!(!call.contains("(n,"), "{output}");
}

/// Registering a later tuple static emits its initializer statements, so a
/// byte-index check in an earlier argument must be captured before them.
#[test]
fn strict_snapshots_a_byte_index_before_a_later_static_initializer() {
    let handler = r#"
fn seed() -> Value { json!(1) }
static PAIR: (Value, Value) = (seed(), json!(2));
fn pick(first: i64, second: Value) -> i64 { first }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = noctalia_rs::bytes::decode_hex("4142");
    let out = pick(bytes[1], PAIR);
    Ok(vec![Op::log(out.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    let body = output
        .split("local function body_render()")
        .nth(1)
        .expect("render body");
    let byte_check = body.find("byte index out of bounds").expect("byte check");
    let static_init = body
        .find("= 1\nend")
        .expect("static initializer statements");
    assert!(byte_check < static_init, "{body}");
    let call = body
        .lines()
        .find(|line| line.contains("= __noctalia_helper_main__pick_"))
        .expect("pick call");
    assert!(!call.contains("byte index out of bounds"), "{body}");
}

/// An imported static resolves through the declaration's own name.
#[test]
fn strict_writes_a_static_through_an_alias() {
    let modules = [crate::Module {
        path: "state",
        source: "use std::sync::Mutex;\npub static LOCK: Mutex<i64> = Mutex::new(0);",
    }];
    let handler = r#"
use crate::state::LOCK as ALIAS;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *ALIAS.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\nmod state;\n\n{handler}\n"
    );
    let compiled = crate::compile(
        &source,
        &super::super::module_strict_options(
            "handler",
            EntryKind::Widget,
            &modules,
        ),
    )
    .expect("compile");
    assert!(
        compiled.source.contains("__static_state__LOCK = 5"),
        "{}",
        compiled.source
    );
}

/// A helper result and a block are values, not places. Assigning through them
/// fails closed instead of emitting `helper() = value` or writing a temporary.
#[test]
fn strict_rejects_an_assignment_through_a_call_result() {
    let handler = r#"
fn status() -> Value {
    json!({ "ready": true })
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *status() = json!({ "ready": false });
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("call result target");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

/// An unqualified lock type is proven storage only when the declaring module
/// imports it from `std`, `core`, or `alloc`. A non-std import, no import, and
/// an unproven `LazyLock` or `OnceLock` wrapper all fail closed. A qualified
/// `crate::` or non-std inner lock already failed closed before this test.
#[test]
fn strict_rejects_guard_writes_without_proven_std_storage() {
    let cases: &[(&str, &str)] = &[
        (
            "module some_crate Mutex",
            r#"
use some_crate::Mutex;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module some_crate RwLock",
            r#"
use some_crate::RwLock;
static LOCK: RwLock<i64> = RwLock::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.write().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module no import Mutex",
            r#"
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module no import RwLock",
            r#"
static LOCK: RwLock<i64> = RwLock::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.write().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
static LOCK: crate::Mutex<i64> = crate::Mutex { value: 0 };
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module LazyLock some_crate Mutex",
            r#"
use some_crate::Mutex;
use std::sync::LazyLock;
static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module LazyLock no import Mutex",
            r#"
use std::sync::LazyLock;
static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module LazyLock crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
use std::sync::LazyLock;
static STATE: LazyLock<crate::Mutex<i64>> = LazyLock::new(|| crate::Mutex { value: 0 });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module OnceLock crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
use std::sync::OnceLock;
static STATE: OnceLock<crate::Mutex<i64>> = OnceLock::new();
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module some_crate LazyLock std Mutex",
            r#"
use some_crate::LazyLock;
static STATE: LazyLock<std::sync::Mutex<i64>> = LazyLock::new(|| std::sync::Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module crate LazyLock std Mutex",
            r#"
struct LazyLock<T> { value: T }
use std::sync::Mutex;
static STATE: crate::LazyLock<Mutex<i64>> = crate::LazyLock { value: Mutex::new(0) };
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module no import LazyLock std Mutex",
            r#"
static STATE: LazyLock<std::sync::Mutex<i64>> = LazyLock::new(|| std::sync::Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module qualified some_crate LazyLock std Mutex",
            r#"
static STATE: some_crate::LazyLock<std::sync::Mutex<i64>> = some_crate::LazyLock::new(|| std::sync::Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block some_crate Mutex",
            r#"
use some_crate::Mutex;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static LOCK: Mutex<i64> = Mutex::new(0);
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block no import Mutex",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static LOCK: Mutex<i64> = Mutex::new(0);
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block LazyLock some_crate Mutex",
            r#"
use some_crate::Mutex;
use std::sync::LazyLock;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block LazyLock crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
use std::sync::LazyLock;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<crate::Mutex<i64>> = LazyLock::new(|| crate::Mutex { value: 0 });
    *STATE.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block some_crate OnceLock std Mutex",
            r#"
use some_crate::OnceLock;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: OnceLock<std::sync::Mutex<i64>> = OnceLock::new();
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
    ];
    for (label, handler) in cases {
        let error = compile_strict_assets(handler, &[])
            .expect_err(&format!("{label} must fail closed"));
        assert!(error.contains("assignment target"), "{label}: {error}");
        assert!(error.contains("widget.rs:"), "{label}: {error}");
    }
}

/// Proven std storage keeps working through a qualified path, a std glob,
/// and a grouped std import. Writes through a lazy wrapper fail closed
/// regardless of provenance, covered by the lazy static rejection test.
#[test]
fn strict_writes_through_proven_std_guard_storage_forms() {
    let qualified = r#"
static LOCK: std::sync::Mutex<i64> = std::sync::Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output =
        compile_strict_assets(qualified, &[]).expect("qualified std Mutex");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");

    let glob = r#"
use std::sync::*;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(glob, &[]).expect("std glob Mutex");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");

    let grouped_rwlock = r#"
use std::sync::{Mutex, RwLock};
static LOCK: RwLock<i64> = RwLock::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.write().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output =
        compile_strict_assets(grouped_rwlock, &[]).expect("grouped std RwLock");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");
}

#[test]
fn strict_range_index_materialises_literal_and_method_list_receivers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let middle = vec!["a", "b", "c", "d"][1..3].join(",");
    let head = ["a", "b", "c"][..=1].join(",");
    let collected = "x,y,z".split(",").collect::<Vec<&str>>()[2..].join(",");
    let text = "abcd"[..=1].to_owned();
    let inside = (1..=3).contains(&3);
    Ok(vec![Op::log(format!("{middle}|{head}|{collected}|{text}|{inside}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("range indexes");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(
        output.contains("string.sub(\"abcd\", 1, (1) + 1)"),
        "{output}"
    );

    let named = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec!["a", "b"];
    let part = values[..1].join(",");
    Ok(vec![Op::log(part)])
}
"#;
    let error =
        compile_strict_assets(named, &[]).expect_err("named local slice");
    assert!(error.contains("range indexes"), "{error}");
}

#[test]
fn strict_match_escape_in_a_binding_runs_in_the_current_function() {
    let handler = r#"
fn pick(value: Option<i64>) -> Result<i64, String> {
    let n = match value {
        Some(v) => v,
        None => return Err("missing".to_owned()),
    };
    Ok(n * 2)
}

fn deref(value: Option<Option<i64>>) -> Option<i64> {
    let n = match value {
        Some(inner) => inner?,
        None => return None,
    };
    Some(n)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mode = ctx.payload_str("mode").unwrap_or_default();
    let mut out = "unset".to_owned();
    if mode == "ok" {
        out = pick(Some(3))?.to_string();
    } else {
        match pick(None) {
            Ok(v) => out = v.to_string(),
            Err(e) => out = e,
        }
    }
    let inner: Option<i64> = match deref(Some(Some(7))) {
        Some(v) => Some(v),
        None => Some(0),
    };
    let inner_text = inner.map_or("none".to_owned(), |v| v.to_string());
    Ok(vec![Op::log(format!("{out}:{inner_text}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("match escapes");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("return nil,"), "{output}");
    assert!(output.contains("if __t"), "{output}");

    let assigned = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mode = ctx.payload_str("mode").unwrap_or_default();
    let mut text = "unset".to_owned();
    text = match mode.as_str() {
        "ok" => "yes".to_owned(),
        _ => return Ok(vec![Op::log("fallback")]),
    };
    Ok(vec![Op::log(text)])
}
"#;
    let output =
        compile_strict_assets(assigned, &[]).expect("match assignment");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("text = __t"), "{output}");
    assert!(output.contains("noctalia.log(\"fallback\")"), "{output}");

    let nested = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let flag = true;
    let text = if flag {
        match flag {
            true => "yes".to_owned(),
            false => return Ok(vec![Op::log("no")]),
        }
    } else {
        "no".to_owned()
    };
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile_strict_assets(nested, &[]).expect_err("nested match escape");
    assert!(error.contains("inside a match used as a value"), "{error}");

    let block_pair = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match true {
        true => {
            Ok("x".to_owned())
        }
        false => return Ok(vec![Op::log("no")]),
    };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(block_pair, &[]).expect_err("block Ok arm");
    assert!(error.contains("inside a match used as a value"), "{error}");

    let result_tail = r#"
fn fallible() -> Result<String> {
    Ok("x".to_owned())
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match true {
        true => fallible(),
        false => return Ok(vec![Op::log("no")]),
    };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(result_tail, &[]).expect_err("Result call arm");
    assert!(error.contains("a Result value cannot be bound"), "{error}");

    let void_tail = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match true {
        true => std::fs::write("/tmp/x.txt", "hi"),
        false => return Ok(vec![Op::log("no")]),
    };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(void_tail, &[]).expect_err("Void result arm");
    assert!(error.contains("a Result value cannot be bound"), "{error}");
}

#[test]
fn strict_path_values_resolve_std_tables_and_local_helpers() {
    let handler = r#"
mod helpers {
    pub fn shout(value: &str) -> String {
        format!("{value}!")
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = vec![49u8, 50, 51];
    let digits = bytes.iter().all(u8::is_ascii_digit);
    let words = vec!["a", "b"].iter().map(helpers::shout).collect::<Vec<String>>();
    let label = Ordering::Less.to_string();
    Ok(vec![Op::log(format!(
        "{}:{}:{}",
        digits,
        words.join(","),
        label
    ))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("path values");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("48"), "{output}");

    let array_mut = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut value = json!({ "a": 1 });
    let arr = Some(&mut value).and_then(Value::as_array_mut);
    Ok(vec![Op::log(arr.is_some().to_string())])
}
"#;
    let output =
        compile_strict_assets(array_mut, &[]).expect("as_array_mut fn value");
    assert!(output.contains("is_array(__value)"), "{output}");

    let generic = r#"
mod helpers {
    pub fn ident<T>(value: T) -> T {
        value
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = helpers::ident;
    Ok(vec![Op::log("x")])
}
"#;
    let error =
        compile_strict_assets(generic, &[]).expect_err("generic fn pointer");
    assert!(error.contains("unsupported path expression"), "{error}");

    let _context = r#"
mod helpers {
    pub fn with_ctx(ctx: &Context, value: &str) -> String {
        value.to_owned()
    }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let called = helpers::with_ctx(ctx, "x");
    let value = helpers::with_ctx;
    Ok(vec![Op::log(called)])
}
"#;
    let error =
        compile_strict_assets(_context, &[]).expect_err("context fn pointer");
    assert!(error.contains("unsupported path expression"), "{error}");
}

#[test]
fn strict_self_assoc_paths_lower_in_the_source_frontend() {
    let handler = r#"
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Markdown,
    Typst,
    Plain,
}

impl Kind {
    fn of(markdown: bool) -> Self {
        if markdown {
            Self::Markdown
        } else {
            Self::Plain
        }
    }
}

struct Widget;

impl Widget {
    const LIMIT: i64 = 3;
    fn label() -> &'static str {
        "w"
    }
    fn limit() -> i64 {
        Self::LIMIT
    }
    fn via() -> &'static str {
        let f = Self::label;
        f()
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let label = match Kind::of(true) {
        Kind::Markdown => "m",
        _ => "p",
    };
    Ok(vec![Op::log(format!(
        "{}:{}:{}",
        label,
        Widget::limit(),
        Widget::via()
    ))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("Self assoc paths");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("Markdown"), "{output}");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_self_assoc_path_outside_an_impl_stays_rejected() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let _value = Self::Markdown;
    Ok(vec![Op::log("x")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("Self outside impl");
    assert!(error.contains("unsupported path expression"), "{error}");
}

#[test]
fn strict_self_assoc_result_fn_value_lowers() {
    let handler = r#"
struct Widget;

impl Widget {
    fn make() -> Result<i64, String> {
        Ok(3)
    }
    fn via() -> i64 {
        let f = Self::make;
        match f() {
            Ok(value) => value,
            Err(_) => 0,
        }
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(format!("{}", Widget::via()))])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("Result assoc fn value");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_qualified_tuple_variant_constructors_lower() {
    let handler = r#"
use std::path::PathBuf;

enum Target {
    None,
    Path(PathBuf),
    NotAbsolute(String),
}

fn resolve(raw: &str) -> Target {
    if raw.is_empty() {
        Target::None
    } else if raw.starts_with('/') {
        Target::Path(PathBuf::from(raw))
    } else {
        Target::NotAbsolute(raw.to_owned())
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let label = match resolve("/tmp/note.md") {
        Target::Path(path) => format!("path:{path}"),
        Target::NotAbsolute(value) => format!("relative:{value}"),
        Target::None => "none".to_owned(),
    };
    Ok(vec![Op::log(label)])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("tuple variant constructors");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("{ \"Path\","), "{output}");
    assert!(output.contains("\"Path\""), "{output}");
}

#[test]
fn strict_unknown_enum_variant_constructor_stays_rejected() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Nope::Path("x".to_owned());
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error = compile_strict_assets(handler, &[])
        .expect_err("unknown enum constructor");
    assert!(error.contains("Path"), "{error}");
}

#[test]
fn strict_tuple_variant_constructor_arity_mismatch_stays_rejected() {
    let handler = r#"
enum Target {
    Path(String, String),
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Target::Path("x".to_owned());
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("arity mismatch");
    assert!(error.contains("Path"), "{error}");
}

#[test]
fn strict_bare_from_utf8_import_lowers_both_arms() {
    let handler = r#"
use std::str::from_utf8;

fn check(bytes: &[u8]) -> String {
    match from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => "bad".to_owned(),
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(check(&[104u8, 105u8]))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__check_utf8("), "{output}");
    assert!(
        output.contains("local function __check_utf8(value)"),
        "{output}"
    );
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
}

#[test]
fn strict_qualified_from_utf8_ok_opt_chain_lowers() {
    let handler = r#"
fn title(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.to_owned())
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(title(&[104u8, 105u8]).unwrap_or_default())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__check_utf8("), "{output}");
}

#[test]
fn strict_from_utf8_error_detail_access_stays_rejected() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let size = match std::str::from_utf8(&[104u8, 105u8]) {
        Ok(_) => 0,
        Err(error) => error.valid_up_to(),
    };
    Ok(vec![Op::log(size.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("utf8 detail");
    assert!(error.contains("valid_up_to"), "{error}");
}

#[test]
fn strict_string_from_utf8_lowers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = String::from_utf8(vec![104u8]).unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("string from_utf8 lowers through the utf8 check");
    assert!(output.contains("__check_utf8("), "{output}");
}

#[test]
fn strict_forwarded_mut_string_stays_rejected() {
    let handler = r#"
fn inner(word: &mut String) {
    word.push_str("x");
}

fn outer(word: &mut String) {
    inner(word);
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut word = String::new();
    outer(&mut word);
    Ok(vec![Op::log(word)])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("forwarded mut string");
    assert!(error.contains("cannot preserve `&mut` aliasing"), "{error}");
}
#[test]
fn strict_guarded_option_stores_into_pure_tables() {
    let cases = [
        (
            "list literal",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "json array",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = String::new();
    if maybe.is_some() {
        out = serde_json::to_string(&json!([maybe]))?;
    }
    Ok(vec![Op::log(out)])
}
"#,
        ),
        (
            "push",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        out.push(json!(maybe));
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "insert",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = serde_json::Map::new();
    if maybe.is_some() {
        map.insert("k".to_owned(), json!(maybe));
    }
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "index assignment",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = json!({});
    if maybe.is_some() {
        map["k"] = json!(maybe);
    }
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "early is_none exit",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    if maybe.is_none() {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "if let scrutinee",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if let Some(_x) = &maybe {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "let else scrutinee",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let Some(_x) = &maybe else {
        return Ok(Vec::new());
    };
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "field place",
            r#"
struct S { pub name: Option<String> }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let state = S { name: Some("a".to_owned()) };
    let mut out = Vec::new();
    if state.name.is_some() {
        out = vec![json!(state.name.clone())];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
    ];
    for (shape, handler) in cases {
        let output =
            compile_strict_assets(handler, &[]).unwrap_or_else(|error| {
                panic!("{shape} guarded store compiles: {error}")
            });
        crate::luau_ast::parse_script(&output, "generated.luau");
    }
}

#[test]
fn strict_lock_guard_field_types_reach_pure_table_stores() {
    let cases = [
        (
            "guard local list literal",
            r#"
use std::sync::Mutex;
struct S { name: String, ready: bool }
static LOCK: Mutex<S> = Mutex::new(S { name: String::new(), ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let out = vec![json!(guard.name.clone())];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "guard local push",
            r#"
use std::sync::Mutex;
struct S { name: String }
static LOCK: Mutex<S> = Mutex::new(S { name: String::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let mut out = Vec::new();
    out.push(guard.name.clone());
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "rwlock read guard insert",
            r#"
use std::sync::RwLock;
struct S { count: i64 }
static LOCK: RwLock<S> = RwLock::new(S { count: 0 });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.read().unwrap();
    let mut map = serde_json::Map::new();
    map.insert("count".to_owned(), json!(guard.count));
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "typed param from guard deref",
            r#"
use std::sync::Mutex;
struct S { glyph: String }
static LOCK: Mutex<S> = Mutex::new(S { glyph: String::new() });
fn render(state: &S, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("barWidget", &["setGlyph"], vec![json!(state.glyph.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    render(&LOCK.lock().unwrap(), &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "field local from typed param",
            r#"
struct Inner { active: bool }
struct Outer { inner: Inner }
fn render(state: &Outer, ops: &mut Vec<Op>) {
    let inner = &state.inner;
    ops.push(Op::host_call("shortcut", &["setActive"], vec![json!(inner.active)]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = Outer { inner: Inner { active: true } };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "nested field on typed param",
            r#"
struct Inner { name: String }
struct Outer { inner: Inner }
fn render(state: &Outer, ops: &mut Vec<Op>) {
    let mut argv = Vec::new();
    argv.push(state.inner.name.clone());
    ops.push(Op::host_call("noctalia", &["run"], vec![json!(argv)]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = Outer { inner: Inner { name: String::new() } };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "inline lock chain index assignment",
            r#"
use std::sync::Mutex;
struct S { label: String }
static LOCK: Mutex<S> = Mutex::new(S { label: String::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = json!({});
    map["label"] = json!(LOCK.lock().unwrap().label.clone());
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "caller class restored after inline",
            r#"
struct S { name: String }
struct Outer { label: String }
fn render(a: &mut S, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("x", &["y"], vec![json!(a.name.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let a = Outer { label: "x".to_owned() };
    let mut b = S { name: String::new() };
    render(&mut b, &mut ops);
    ops.push(Op::host_call("x", &["z"], vec![json!(a.label.clone())]));
    Ok(ops)
}
"#,
        ),
    ];
    let mut failures = Vec::new();
    for (shape, handler) in cases {
        match compile_strict_assets(handler, &[]) {
            Ok(output) => {
                crate::luau_ast::parse_script(&output, "generated.luau");
            }
            Err(error) => failures.push(format!("{shape}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn strict_unproven_lock_guard_field_types_stay_rejected() {
    let cases = [
        (
            "option field through guard",
            r#"
use std::sync::Mutex;
struct S { name: Option<String> }
static LOCK: Mutex<S> = Mutex::new(S { name: None });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let out = vec![json!(guard.name.clone())];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unknown field through guard",
            r#"
use std::sync::Mutex;
struct S { name: String }
static LOCK: Mutex<S> = Mutex::new(S { name: String::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let out = vec![json!(guard.nope.clone())];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unknown field on typed param",
            r#"
struct S { name: String }
fn render(state: &S, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("x", &["y"], vec![json!(state.nope.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = S { name: String::new() };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "missing field binding does not seed the receiver class",
            r#"
struct Inner { active: bool }
struct Outer { inner: Inner }
fn render(state: &Outer, ops: &mut Vec<Op>) {
    let bad = state.inner.nope.clone();
    ops.push(Op::host_call("x", &["y"], vec![json!(bad.active)]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = Outer { inner: Inner { active: true } };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "stale local helper classes do not seed a later method call",
            r#"
struct S { name: String }
struct S2 { code: String }
struct Outer { label: String }
impl Outer {
    fn bad(&self, x: &Outer) -> String {
        let out = vec![json!(x.code.clone())];
        serde_json::to_string(&out).unwrap_or_default()
    }
}
fn render(state: &S, other: &S2, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("x", &["y"], vec![json!(state.name.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let s = S { name: String::new() };
    let s2 = S2 { code: String::new() };
    render(&s, &s2, &mut ops);
    let outer = Outer { label: String::new() };
    let _made = outer.bad(&outer);
    Ok(ops)
}
"#,
        ),
    ];
    for (shape, handler) in cases {
        let error = compile_strict_assets(handler, &[]).expect_err(shape);
        assert!(error.contains("widget.rs:"), "{shape}: {error}");
        assert!(error.contains("cannot be stored"), "{shape}: {error}");
    }
}

#[test]
fn strict_unguarded_and_invalidated_option_stores_stay_rejected() {
    let cases = [
        (
            "unguarded list literal",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unguarded json array",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let value = json!([maybe]);
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#,
        ),
        (
            "unguarded push",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    out.push(json!(maybe));
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unguarded insert",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = serde_json::Map::new();
    map.insert("k".to_owned(), json!(maybe));
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "unguarded index assignment",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = json!({});
    map["k"] = json!(maybe);
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "reassigned after guard",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        maybe = None;
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated by a call after guard",
            r#"
struct S { pub name: Option<String> }
impl S {
    fn reset(&mut self) {
        self.name = None;
    }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut state = S { name: Some("a".to_owned()) };
    let mut out = Vec::new();
    if state.name.is_some() {
        state.reset();
        out = vec![json!(state.name.clone())];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "proof does not leak past the branch",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    if maybe.is_some() {
        let _ = 1;
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated later in a loop body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        for _i in 0..2 {
            out = vec![json!(maybe)];
            maybe = None;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated by a condition sibling",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() && clear(&mut maybe) {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated later in a while body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            maybe = None;
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "diverging else with a mutating then block",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    if maybe.is_some() {
        maybe = None;
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "guarded matches in the else branch",
            r#"
fn check() -> bool {
    false
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = None;
    let mut out = Vec::new();
    if matches!(maybe, None if check()) {
        let _ = 1;
    } else {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation in a diverging else then block",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    if maybe.is_some() {
        let alias = &mut maybe;
        *alias = None;
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation later in a while body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            let alias = &mut maybe;
            *alias = None;
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation later in a for body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        for _i in 0..2 {
            out = vec![json!(maybe)];
            let alias = &mut maybe;
            *alias = None;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation later in a loop body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        loop {
            out = vec![json!(maybe)];
            let alias = &mut maybe;
            *alias = None;
            break;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "plain alias argument in a condition sibling",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let alias = &mut maybe;
    let mut out = Vec::new();
    if maybe.is_some() && clear(alias) {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "plain alias argument later in a loop body",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let alias = &mut maybe;
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            let _ = clear(alias);
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "plain alias argument in a diverging else then block",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let alias = &mut maybe;
    if maybe.is_some() {
        let _ = clear(alias);
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "shadowed alias later in a loop body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            if i == 0 {
                let alias = &mut dummy;
                *alias = None;
            }
            *alias = None;
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "shadowed alias in a diverging else then block",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    if maybe.is_some() {
        if dummy.is_some() {
            let alias = &mut dummy;
            *alias = None;
        }
        *alias = None;
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias shadowed in an earlier branch, plain alias in a condition",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    if dummy.is_some() {
        let alias = &mut dummy;
        let _ = alias;
    }
    let mut out = Vec::new();
    if maybe.is_some() && clear(alias) {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias shadowed in an earlier branch, plain alias in a loop body",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    if dummy.is_some() {
        let alias = &mut dummy;
        let _ = alias;
    }
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            let _ = clear(alias);
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
    ];
    for (shape, handler) in cases {
        let error = compile_strict_assets(handler, &[])
            .expect_err(&format!("{shape} stays rejected"));
        assert!(error.contains("cannot be stored"), "{shape}: {error}");
        assert!(error.contains("widget.rs:"), "{shape}: {error}");
    }
}
