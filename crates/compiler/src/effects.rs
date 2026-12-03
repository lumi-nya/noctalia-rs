//! Effect classification for strict emission and auto boundaries.
//!
//! Every call that can leave the generated Luau script is classified here.
//! Effects with an API 57 member stay in Luau and are emitted as a direct
//! call. Effects the frozen host cannot express become a function-level native
//! boundary in `auto`, and a positioned error in `strict`.

use std::collections::BTreeSet;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::{Expr, Item, ItemFn, Stmt, Type};

use crate::program::Program;
use crate::strict;

/// Where an effect runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    /// Pure Luau data and control flow. No host boundary is needed.
    Pure,
    /// An API 57 member the strict emitter calls directly.
    Api57(&'static str, &'static str),
    /// An effect the frozen API cannot express. `auto` crosses a native
    /// boundary, `strict` fails at the source position.
    Native(&'static str),
}

/// One effect the compiler cannot lower to API 57.
#[derive(Clone, Debug)]
pub(crate) struct Finding {
    pub(crate) span: Span,
    pub(crate) reason: String,
}

/// A reachable function that must run in the helper.
#[derive(Clone)]
pub(crate) struct Boundary {
    pub(crate) module: String,
    pub(crate) function: ItemFn,
    pub(crate) reason: String,
}

pub(crate) type Classified = (Vec<(String, Finding)>, Vec<Boundary>);

/// Classifies one call path against the frozen API. Callers resolve local
/// helper paths before lowering, so the table only decides host and native
/// effects.
pub(crate) fn classify_call(segments: &[String]) -> Effect {
    let path = segments.join("::");
    match path.as_str() {
        "std::fs::read_to_string" | "std::fs::read" => {
            return Effect::Api57("noctalia", "readFile");
        }
        "std::fs::write" => return Effect::Api57("noctalia", "writeFile"),
        "std::fs::create_dir_all" => {
            return Effect::Api57("noctalia", "mkdirAll");
        }
        "std::fs::remove_file" => {
            return Effect::Api57("noctalia", "removeFile");
        }
        "std::fs::rename" => return Effect::Api57("noctalia", "renameFile"),
        "std::fs::read_dir" => return Effect::Api57("noctalia", "listDir"),
        "std::fs::metadata" => return Effect::Api57("noctalia", "fileInfo"),
        "std::env::var" | "std::env::var_os" => {
            return Effect::Api57("noctalia", "getenv");
        }
        "std::time::SystemTime::now" => {
            return Effect::Api57("noctalia", "nowMs");
        }
        "serde_json::from_str" => {
            return Effect::Api57("noctalia.json", "decode");
        }
        "serde_json::to_string" => {
            return Effect::Api57("noctalia.json", "encode");
        }
        "serde_json::to_string_pretty" => {
            return Effect::Native("API 57 has no pretty JSON encoder");
        }
        "std::env::temp_dir" => {
            return Effect::Native(
                "scratch space belongs in pluginDataDir, not temp_dir",
            );
        }
        "std::env::split_paths" => {
            return Effect::Native(
                "command lookup has the commandExists member, not split_paths",
            );
        }
        _ => {}
    }
    let short = segments
        .iter()
        .skip_while(|part| matches!(part.as_str(), "std" | "core"))
        .cloned()
        .collect::<Vec<_>>();
    match short.join("::").as_str() {
        "fs::read_to_string" | "fs::read" => {
            return Effect::Api57("noctalia", "readFile");
        }
        "fs::write" => return Effect::Api57("noctalia", "writeFile"),
        "fs::create_dir_all" => return Effect::Api57("noctalia", "mkdirAll"),
        "fs::remove_file" => return Effect::Api57("noctalia", "removeFile"),
        "fs::rename" => return Effect::Api57("noctalia", "renameFile"),
        "fs::read_dir" => return Effect::Api57("noctalia", "listDir"),
        "fs::metadata" => return Effect::Api57("noctalia", "fileInfo"),
        "env::var" | "env::var_os" => {
            return Effect::Api57("noctalia", "getenv");
        }
        "time::SystemTime::now" => return Effect::Api57("noctalia", "nowMs"),
        "env::temp_dir" => {
            return Effect::Native(
                "scratch space belongs in pluginDataDir, not temp_dir",
            );
        }
        "env::split_paths" => {
            return Effect::Native(
                "command lookup has the commandExists member, not split_paths",
            );
        }
        _ => {}
    }
    match short.first().map(String::as_str) {
        Some("thread") => {
            return Effect::Native("threads have no API 57 member");
        }
        Some("net") => return Effect::Native("sockets have no API 57 member"),
        Some("process") => {
            return Effect::Native("process control has no API 57 member");
        }
        Some("io") => {
            return Effect::Native("blocking IO has no API 57 member");
        }
        Some("ptr") => {
            return Effect::Native("raw pointers have no Luau value");
        }
        _ => {}
    }
    if matches!(
        segments.last().map(String::as_str),
        Some(
            "localtime_r"
                | "strftime"
                | "setenv"
                | "system"
                | "popen"
                | "dlopen"
        )
    ) {
        return Effect::Native("FFI calls have no API 57 member");
    }
    let root = segments.first().map(String::as_str).unwrap_or_default();
    match root {
        "std" | "core" => match segments.get(1).map(String::as_str) {
            Some("thread") => {
                return Effect::Native("threads have no API 57 member");
            }
            Some("net") => {
                return Effect::Native("sockets have no API 57 member");
            }
            Some("process") => {
                return Effect::Native("process control has no API 57 member");
            }
            Some("io") => {
                return Effect::Native("blocking IO has no API 57 member");
            }
            Some("ptr") => {
                return Effect::Native("raw pointers have no Luau value");
            }
            Some("fs") => {
                return Effect::Native(
                    "the host exposes readFile, writeFile, mkdirAll, removeFile, renameFile, fileExists, fileInfo and listDir",
                );
            }
            Some("env") => {
                return Effect::Native(
                    "the host exposes getenv and the plugin directory members",
                );
            }
            _ => {}
        },
        "tokio" | "async_std" => {
            return Effect::Native("the async runtime has no API 57 member");
        }
        "reqwest" | "hyper" | "curl" | "ureq" | "socket" => {
            return Effect::Native("network clients have no API 57 member");
        }
        "libc" | "openssl" | "sqlite" | "rusqlite" | "mysql" | "postgres" => {
            return Effect::Native("native libraries have no API 57 member");
        }
        "noctalia_rs"
            if path.contains("coroutine") || path.contains("yield") =>
        {
            return Effect::Native(
                "coroutines are replaced by API 57 callbacks",
            );
        }
        _ => {}
    }
    Effect::Pure
}

fn classify_method(name: &str) -> Option<&'static str> {
    match name {
        "set_op_sink" | "take_pending_ops" => {
            Some("the helper op sink has no API 57 member")
        }
        _ => None,
    }
}

fn classify_macro(name: &str) -> Option<&'static str> {
    match name {
        "println" | "eprintln" | "print" => {
            Some("stdout and stderr have no API 57 member")
        }
        "panic" | "todo" | "unimplemented" | "unreachable" | "assert"
        | "assert_eq" | "assert_ne" | "dbg" => {
            Some("native panics have no Luau equivalent")
        }
        "thread_local" => Some("thread-local state has no API 57 member"),
        _ => None,
    }
}

/// A bound name and the source position where the binding appears.
type Bindings = Vec<(String, (usize, usize))>;

struct Scanner<'p, 'm> {
    program: &'p Program,
    module: &'m str,
    findings: Vec<Finding>,
    callees: Vec<(String, &'p ItemFn)>,
    /// Values bound by parameters or `let`, with their source position. A call
    /// to a bare name that is already bound is a local value, never the crate
    /// function of the same name. A qualified path such as `work::tick` is a
    /// module path even when `work` is also a local value.
    bound: Bindings,
}

impl<'p, 'm> Scanner<'p, 'm> {
    fn call_path(func: &Expr) -> Option<Vec<String>> {
        let Expr::Path(path) = func else {
            return None;
        };
        if path.path.leading_colon.is_some()
            || path.path.segments.iter().any(|segment| {
                !matches!(segment.arguments, syn::PathArguments::None)
            })
        {
            return None;
        }
        Some(
            path.path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect(),
        )
    }

    fn call(&mut self, call: &syn::ExprCall) {
        if let Some(segments) = Self::call_path(&call.func) {
            let start = call.span().start();
            let locally_bound = segments.len() == 1
                && segments.first().is_some_and(|name| {
                    self.bound.iter().any(|(bound, position)| {
                        bound == name && position < &(start.line, start.column)
                    })
                });
            if !locally_bound
                && let Some(resolved) =
                    self.program.resolve(self.module, &segments)
            {
                self.callees
                    .push((resolved.module.clone(), resolved.function));
            } else if !locally_bound {
                match classify_call(&segments) {
                    Effect::Native(reason) => self.findings.push(Finding {
                        span: call.span(),
                        reason: format!(
                            "effect `{}` has no API 57 mapping: {reason}",
                            segments.join("::")
                        ),
                    }),
                    Effect::Api57(root, member) => {
                        let path = [member.to_owned()];
                        if strict::member(root, &path).is_none() {
                            self.findings.push(Finding {
                                span: call.span(),
                                reason: format!(
                                    "effect `{}` maps to missing API 57 member `{root}.{member}`",
                                    segments.join("::")
                                ),
                            });
                        }
                    }
                    Effect::Pure => {}
                }
            }
        }
        self.expr(&call.func);
        for argument in &call.args {
            self.expr(argument);
        }
    }

    fn method(&mut self, call: &syn::ExprMethodCall) {
        if let Some(reason) = classify_method(&call.method.to_string()) {
            self.findings.push(Finding {
                span: call.method.span(),
                reason: format!(
                    "effect `.{}()` has no API 57 mapping: {reason}",
                    call.method
                ),
            });
        }
        self.expr(&call.receiver);
        for argument in &call.args {
            self.expr(argument);
        }
    }

    fn macro_expr(&mut self, mac: &syn::ExprMacro) {
        let name = mac
            .mac
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
            .unwrap_or_default();
        if let Some(reason) = classify_macro(&name) {
            self.findings.push(Finding {
                span: mac.span(),
                reason: format!(
                    "effect `{name}!` has no API 57 mapping: {reason}"
                ),
            });
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Call(call) => self.call(call),
            Expr::MethodCall(call) => self.method(call),
            Expr::Macro(mac) => self.macro_expr(mac),
            Expr::Unsafe(unsafe_block) => {
                self.findings.push(Finding {
                    span: unsafe_block.span(),
                    reason: "unsafe blocks have no Luau equivalent".to_owned(),
                });
                self.block(&unsafe_block.block);
            }
            Expr::Array(array) => {
                for element in &array.elems {
                    self.expr(element);
                }
            }
            Expr::Assign(assign) => {
                self.expr(&assign.left);
                self.expr(&assign.right);
            }
            Expr::Async(run) => {
                self.findings.push(Finding {
                    span: run.span(),
                    reason: "native async blocks have no API 57 member"
                        .to_owned(),
                });
                self.block(&run.block);
            }
            Expr::Await(await_expr) => {
                self.findings.push(Finding {
                    span: await_expr.span(),
                    reason: "native futures have no API 57 member".to_owned(),
                });
                self.expr(&await_expr.base);
            }
            Expr::Binary(binary) => {
                self.expr(&binary.left);
                self.expr(&binary.right);
            }
            Expr::Block(block) => self.block(&block.block),
            Expr::Break(run) => {
                if let Some(value) = &run.expr {
                    self.expr(value);
                }
            }
            Expr::Cast(cast) => self.expr(&cast.expr),
            Expr::Closure(closure) => self.expr(&closure.body),
            Expr::Continue(_)
            | Expr::Lit(_)
            | Expr::Path(_)
            | Expr::Verbatim(_) => {}
            Expr::Field(field) => self.expr(&field.base),
            Expr::ForLoop(run) => {
                self.expr(&run.expr);
                self.block(&run.body);
            }
            Expr::Group(group) => self.expr(&group.expr),
            Expr::If(run) => {
                self.expr(&run.cond);
                self.block(&run.then_branch);
                if let Some((_, other)) = &run.else_branch {
                    self.expr(other);
                }
            }
            Expr::Index(index) => {
                self.expr(&index.expr);
                self.expr(&index.index);
            }
            Expr::Let(let_expr) => self.expr(&let_expr.expr),
            Expr::Loop(run) => self.block(&run.body),
            Expr::Match(run) => {
                self.expr(&run.expr);
                for arm in &run.arms {
                    self.expr(&arm.body);
                }
            }
            Expr::Paren(paren) => self.expr(&paren.expr),
            Expr::Range(range) => {
                if let Some(start) = &range.start {
                    self.expr(start);
                }
                if let Some(end) = &range.end {
                    self.expr(end);
                }
            }
            Expr::Reference(reference) => self.expr(&reference.expr),
            Expr::Repeat(repeat) => self.expr(&repeat.expr),
            Expr::Return(run) => {
                if let Some(value) = &run.expr {
                    self.expr(value);
                }
            }
            Expr::Struct(value) => {
                for field in &value.fields {
                    self.expr(&field.expr);
                }
            }
            Expr::Try(run) => self.expr(&run.expr),
            Expr::TryBlock(run) => {
                self.findings.push(Finding {
                    span: run.span(),
                    reason: "native try blocks have no Luau equivalent"
                        .to_owned(),
                });
                self.block(&run.block);
            }
            Expr::Tuple(tuple) => {
                for element in &tuple.elems {
                    self.expr(element);
                }
            }
            Expr::Unary(unary) => self.expr(&unary.expr),
            Expr::While(run) => {
                self.expr(&run.cond);
                self.block(&run.body);
            }
            _ => {}
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Local(local) => {
                if let Some(init) = &local.init {
                    self.expr(&init.expr);
                }
            }
            Stmt::Item(item) => {
                if let Item::Fn(function) = item
                    && matches!(function.sig.safety, syn::Safety::Unsafe(_))
                {
                    self.findings.push(Finding {
                        span: function.sig.ident.span(),
                        reason: "unsafe functions have no Luau equivalent"
                            .to_owned(),
                    });
                }
            }
            Stmt::Expr(expr, _) => self.expr(expr),
            Stmt::Macro(stmt) => {
                let name = stmt
                    .mac
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                if let Some(reason) = classify_macro(&name) {
                    self.findings.push(Finding {
                        span: stmt.span(),
                        reason: format!(
                            "effect `{name}!` has no API 57 mapping: {reason}"
                        ),
                    });
                }
            }
        }
    }

    fn block(&mut self, block: &syn::Block) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
    }

    fn signature(&mut self, function: &ItemFn) {
        if matches!(function.sig.safety, syn::Safety::Unsafe(_)) {
            self.findings.push(Finding {
                span: function.sig.ident.span(),
                reason: "unsafe functions have no Luau equivalent".to_owned(),
            });
        }
        if function.sig.inputs.iter().any(|input| {
            matches!(input, syn::FnArg::Typed(typed) if has_raw_pointer(&typed.ty))
        })
            || matches!(&function.sig.output, syn::ReturnType::Type(_, ty) if has_raw_pointer(ty))
        {
            self.findings.push(Finding {
                span: function.sig.ident.span(),
                reason: "raw pointers have no Luau value".to_owned(),
            });
        }
        for attribute in &function.attrs {
            if attribute.path().is_ident("extern") {
                self.findings.push(Finding {
                    span: attribute.span(),
                    reason: "extern functions have no Luau equivalent"
                        .to_owned(),
                });
            }
        }
    }
}

fn has_raw_pointer(ty: &Type) -> bool {
    match ty {
        Type::Ptr(_) => true,
        Type::Reference(reference) => has_raw_pointer(&reference.elem),
        Type::Path(path) => path.path.segments.iter().any(|segment| {
            if let syn::PathArguments::AngleBracketed(arguments) =
                &segment.arguments
            {
                arguments.args.iter().any(|argument| {
                    matches!(argument, syn::GenericArgument::Type(inner) if has_raw_pointer(inner))
                })
            } else {
                false
            }
        }),
        Type::Tuple(tuple) => tuple.elems.iter().any(has_raw_pointer),
        Type::Array(array) => has_raw_pointer(&array.elem),
        Type::Slice(slice) => has_raw_pointer(&slice.elem),
        Type::Group(group) => has_raw_pointer(&group.elem),
        Type::Paren(paren) => has_raw_pointer(&paren.elem),
        _ => false,
    }
}

fn local_bindings(function: &ItemFn) -> Bindings {
    use syn::spanned::Spanned as _;

    fn pattern(pat: &syn::Pat, out: &mut Bindings) {
        match pat {
            syn::Pat::Ident(ident) => {
                let start = ident.span().start();
                out.push((ident.ident.to_string(), (start.line, start.column)));
            }
            syn::Pat::Tuple(tuple) => {
                for element in &tuple.elems {
                    pattern(element, out);
                }
            }
            syn::Pat::TupleStruct(tuple) => {
                for element in &tuple.elems {
                    pattern(element, out);
                }
            }
            syn::Pat::Struct(item) => {
                for field in &item.fields {
                    pattern(&field.pat, out);
                }
            }
            syn::Pat::Reference(reference) => pattern(&reference.pat, out),
            syn::Pat::Slice(slice) => {
                for element in &slice.elems {
                    pattern(element, out);
                }
            }
            syn::Pat::Type(typed) => pattern(&typed.pat, out),
            syn::Pat::Or(item) => {
                for case in &item.cases {
                    pattern(case, out);
                }
            }
            _ => {}
        }
    }

    fn block(block: &syn::Block, out: &mut Bindings) {
        for statement in &block.stmts {
            match statement {
                syn::Stmt::Local(local) => {
                    pattern(&local.pat, out);
                    if let Some(init) = &local.init {
                        block_of(&init.expr, out);
                    }
                }
                syn::Stmt::Expr(expr, _) => block_of(expr, out),
                _ => {}
            }
        }
    }

    fn block_of(expr: &syn::Expr, out: &mut Bindings) {
        match expr {
            syn::Expr::Block(inner) => block(&inner.block, out),
            syn::Expr::If(item) => {
                block(&item.then_branch, out);
                if let Some((_, other)) = &item.else_branch {
                    block_of(other, out);
                }
            }
            syn::Expr::Match(item) => {
                for arm in &item.arms {
                    block_of(&arm.body, out);
                }
            }
            syn::Expr::ForLoop(item) => {
                pattern(&item.pat, out);
                block(&item.body, out);
            }
            syn::Expr::While(item) => block(&item.body, out),
            syn::Expr::Loop(item) => block(&item.body, out),
            syn::Expr::Closure(closure) => {
                for input in &closure.inputs {
                    pattern(input, out);
                }
                block_of(&closure.body, out);
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    for input in &function.sig.inputs {
        if let syn::FnArg::Typed(typed) = input {
            pattern(&typed.pat, &mut out);
        }
    }
    block(&function.block, &mut out);
    out
}

struct Analysis<'a> {
    findings: Vec<Finding>,
    callees: Vec<(String, &'a ItemFn)>,
}

fn analyze<'p>(
    program: &'p Program,
    module: &str,
    function: &ItemFn,
) -> Analysis<'p> {
    let mut scanner = Scanner {
        program,
        module,
        findings: Vec::new(),
        callees: Vec::new(),
        bound: local_bindings(function),
    };
    scanner.signature(function);
    scanner.block(&function.block);
    Analysis {
        findings: scanner.findings,
        callees: scanner.callees,
    }
}

/// Whether the function already crosses into the helper because the author
/// marked it `#[native]`.
fn forced_native_function(function: &ItemFn) -> bool {
    function
        .attrs
        .iter()
        .any(|attr| attr.path().is_ident("native"))
}

/// Walks the functions reachable from the handler.
///
/// A native effect in the handler itself cannot be isolated behind a function
/// boundary, so it is returned as a finding for both modes. A native effect in
/// a reachable helper becomes a boundary in `auto` and a finding in `strict`.
pub(crate) fn classify_program<'a>(
    program: &'a Program,
    handler_module: &'a str,
    handler: &'a ItemFn,
    strict_mode: bool,
) -> Classified {
    let mut findings = Vec::new();
    let mut boundaries = Vec::new();
    let mut seen = BTreeSet::new();
    let mut work: Vec<(String, &ItemFn)> =
        vec![(handler_module.to_owned(), handler)];
    let mut first = true;
    while let Some((module, function)) = work.pop() {
        let key = format!("{module}::{}", function.sig.ident);
        if !seen.insert(key) {
            continue;
        }
        let analysis = analyze(program, &module, function);
        if let Some(finding) = analysis.findings.into_iter().next() {
            if strict_mode || first {
                findings.push((module.to_owned(), finding));
                continue;
            }
            let start = finding.span.start();
            let reason = format!(
                "{module}:{}:{}: {}",
                start.line,
                start.column.saturating_add(1),
                finding.reason
            );
            boundaries.push(Boundary {
                module: module.to_owned(),
                function: function.clone(),
                reason,
            });
            continue;
        }
        first = false;
        if forced_native_function(function) {
            continue;
        }
        work.extend(analysis.callees);
    }
    (findings, boundaries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> Vec<String> {
        value.split("::").map(str::to_owned).collect()
    }

    #[test]
    fn maps_file_effects_to_api_57_members() {
        assert_eq!(
            classify_call(&path("std::fs::read_to_string")),
            Effect::Api57("noctalia", "readFile")
        );
        assert_eq!(
            classify_call(&path("std::env::var")),
            Effect::Api57("noctalia", "getenv")
        );
        assert_eq!(
            classify_call(&path("serde_json::to_string")),
            Effect::Api57("noctalia.json", "encode")
        );
    }

    #[test]
    fn rejects_effects_outside_the_frozen_api() {
        assert!(matches!(
            classify_call(&path("std::thread::spawn")),
            Effect::Native(_)
        ));
        assert!(matches!(
            classify_call(&path("reqwest::blocking::get")),
            Effect::Native(_)
        ));
        assert!(matches!(
            classify_call(&path("std::env::temp_dir")),
            Effect::Native(_)
        ));
        assert_eq!(
            classify_call(&path("std::fs::metadata")),
            Effect::Api57("noctalia", "fileInfo")
        );
    }
}
