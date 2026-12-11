//! Strict-mode guard for helper-era APIs.
//!
//! Strict entries run as one Luau script. Anything that needs the helper
//! process, a native thread, or a raw address has no Luau meaning, so the
//! compiler rejects it at the source position instead of emitting code that
//! only works with the bridge.

use std::collections::BTreeSet;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, ItemExternCrate, ItemUse, UseTree};

use crate::Error;

const TYPES: &[&str] = &[
    "compat",
    "Parts",
    "OpSink",
    "ClockBudget",
    "Coroutine",
    "CoroutinePoll",
];
const FUNCTIONS: &[&str] = &[
    "yield_now",
    "yield_value",
    "run_budgeted",
    "from_raw_parts",
    "from_raw_parts_mut",
];
const METHODS: &[&str] = &[
    "set_op_sink",
    "take_pending_ops",
    "as_ptr",
    "as_mut_ptr",
    "into_raw",
];

pub(crate) fn reject(
    source: &str,
    module: &str,
    primary: bool,
) -> Result<(), Error> {
    match reject_all(source, module, primary).into_iter().next() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Every strict-mode rejection in one file, in visit order.
pub(crate) fn reject_all(
    source: &str,
    module: &str,
    primary: bool,
) -> Vec<Error> {
    let file = match syn::parse_file(source) {
        Ok(file) => file,
        Err(error) => return vec![Error::from(error).with_file(module)],
    };
    let mut collector = AliasCollector::default();
    collector.visit_file(&file);
    let aliases = collector.aliases;
    let mut carve = CarveCollector::new(&aliases);
    carve.visit_file(&file);
    carve.reset_proven();
    carve.visit_file(&file);
    let parts_ok = carve.parts_literals > 0
        && !carve.parts_disallowed
        && !carve.parts_mutated;
    let budget_ok = carve.budget_calls > 0 && !carve.budget_disallowed;
    let mut allowed = BTreeSet::new();
    if parts_ok {
        allowed.extend(carve.allowed_parts);
    }
    if budget_ok {
        allowed.extend(carve.allowed_budget);
    }
    let mut checker = Checker {
        module,
        primary,
        aliases,
        allowed,
        parts_ok,
        budget_ok,
        errors: Vec::new(),
    };
    checker.visit_file(&file);
    checker.errors
}

#[derive(Default)]
struct Aliases {
    crates: Vec<String>,
    compat: Vec<String>,
    threads: Vec<String>,
}

#[derive(Default)]
struct AliasCollector {
    aliases: Aliases,
}

impl AliasCollector {
    fn walk(&mut self, tree: &UseTree, prefix: &[String]) {
        match tree {
            UseTree::Path(item) => {
                let mut path = prefix.to_vec();
                path.push(item.ident.to_string());
                self.walk(&item.tree, &path);
            }
            UseTree::Name(item) => self.record(&item.ident, None, prefix),
            UseTree::Rename(item) => {
                self.record(&item.ident, Some(&item.rename), prefix);
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.walk(item, prefix);
                }
            }
            UseTree::Glob(_) => {}
        }
    }

    fn record(
        &mut self,
        ident: &syn::Ident,
        rename: Option<&syn::Ident>,
        prefix: &[String],
    ) {
        let name = rename
            .map_or_else(|| ident.to_string(), |rename| rename.to_string());
        match prefix {
            [] if ident == "noctalia_rs" => self.aliases.crates.push(name),
            [root] if root == "noctalia_rs" && ident == "self" => {
                self.aliases.crates.push(name);
            }
            [root] if root == "noctalia_rs" && ident == "compat" => {
                self.aliases.compat.push(name);
            }
            [root] if root == "std" && ident == "thread" => {
                self.aliases.threads.push(name);
            }
            _ => {}
        }
    }
}

impl<'ast> Visit<'ast> for AliasCollector {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !cfg_test(attributes(node)) {
            visit::visit_item(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if !cfg_test(impl_attributes(node)) {
            visit::visit_impl_item(self, node);
        }
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        self.walk(&node.tree, &[]);
    }

    fn visit_item_extern_crate(&mut self, node: &'ast ItemExternCrate) {
        if node.ident == "noctalia_rs"
            && let Some((_, rename)) = &node.rename
        {
            self.aliases.crates.push(rename.to_string());
        }
    }
}

/// Span key of one path occurrence that a carve-out has proven.
type SpanKey = (usize, usize, usize, usize);

fn span_key(span: Span) -> SpanKey {
    let start = span.start();
    let end = span.end();
    (start.line, start.column, end.line, end.column)
}

fn normalize_segments(aliases: &Aliases, segments: &[String]) -> Vec<String> {
    let Some(first) = segments.first() else {
        return Vec::new();
    };
    if aliases.compat.iter().any(|alias| alias == first) {
        let mut out = vec!["noctalia_rs".to_owned(), "compat".to_owned()];
        out.extend(segments.iter().skip(1).cloned());
        return out;
    }
    if aliases.threads.iter().any(|alias| alias == first) {
        let mut out = vec!["std".to_owned(), "thread".to_owned()];
        out.extend(segments.iter().skip(1).cloned());
        return out;
    }
    segments
        .iter()
        .map(|segment| {
            if aliases.crates.iter().any(|alias| alias == segment) {
                "noctalia_rs".to_owned()
            } else {
                segment.clone()
            }
        })
        .collect()
}

fn path_segments(path: &syn::Path) -> Vec<String> {
    path.segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect()
}

fn strip_paren(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(paren) => strip_paren(&paren.expr),
        Expr::Group(group) => strip_paren(&group.expr),
        other => other,
    }
}

const PARTS_FIELDS: &[&str] = &[
    "entry", "event", "payload", "config", "state", "host", "data_dir",
];

/// Collects the exact read-only `Parts` and `ClockBudget` deadline shapes
/// strict mode can lower. Anything else keeps the hard rejection.
struct CarveCollector<'a> {
    aliases: &'a Aliases,
    allowed_parts: BTreeSet<SpanKey>,
    allowed_budget: BTreeSet<SpanKey>,
    parts_literals: usize,
    parts_disallowed: bool,
    parts_mutated: bool,
    budget_calls: usize,
    budget_disallowed: bool,
    local_parts: bool,
    local_budget: bool,
    local_context: bool,
    in_let: usize,
}

impl<'a> CarveCollector<'a> {
    fn new(aliases: &'a Aliases) -> Self {
        Self {
            aliases,
            allowed_parts: BTreeSet::new(),
            allowed_budget: BTreeSet::new(),
            parts_literals: 0,
            parts_disallowed: false,
            parts_mutated: false,
            budget_calls: 0,
            budget_disallowed: false,
            local_parts: false,
            local_budget: false,
            local_context: false,
            in_let: 0,
        }
    }
    /// Clears proven shapes between passes, keeping local type definitions
    /// found on the first pass so bare names stay order independent.
    fn reset_proven(&mut self) {
        self.allowed_parts.clear();
        self.allowed_budget.clear();
        self.parts_literals = 0;
        self.parts_disallowed = false;
        self.parts_mutated = false;
        self.budget_calls = 0;
        self.budget_disallowed = false;
    }
    fn normalized(&self, segments: &[String]) -> Vec<String> {
        normalize_segments(self.aliases, segments)
    }

    /// Whether segments name the lib `Parts`, qualified or bare.
    fn is_parts_ref(&self, segments: &[String]) -> bool {
        if segments.last().is_some_and(|last| last == "Parts")
            && !self.local_parts
        {
            let normalized = self.normalized(segments);
            return normalized
                .first()
                .is_some_and(|first| first == "noctalia_rs")
                || segments.len() == 1;
        }
        false
    }

    fn is_context_new(&self, segments: &[String]) -> bool {
        if segments.len() < 2
            || segments[segments.len() - 2] != "Context"
            || segments[segments.len() - 1] != "new"
        {
            return false;
        }
        if segments.len() == 2 {
            return segments[0] == "Context" && !self.local_context;
        }
        self.normalized(segments)
            .first()
            .is_some_and(|first| first == "noctalia_rs")
    }

    fn is_budget_call(&self, segments: &[String]) -> bool {
        if segments.len() < 2 || segments[segments.len() - 2] != "ClockBudget" {
            return false;
        }
        if !matches!(
            segments[segments.len() - 1].as_str(),
            "new" | "expired" | "remaining"
        ) {
            return false;
        }
        if segments.len() == 2 {
            return segments[0] == "ClockBudget" && !self.local_budget;
        }
        self.normalized(segments)
            .first()
            .is_some_and(|first| first == "noctalia_rs")
    }

    fn is_budget_ref(&self, segments: &[String]) -> bool {
        if self.local_budget
            || !segments.iter().any(|segment| segment == "ClockBudget")
        {
            return false;
        }
        let normalized = self.normalized(segments);
        normalized
            .first()
            .is_some_and(|first| first == "noctalia_rs")
            || (segments.len() == 1 && segments[0] == "ClockBudget")
    }

    fn parts_literal_into_context(&mut self, call: &syn::ExprCall) -> bool {
        let Expr::Path(func) = strip_paren(&call.func) else {
            return false;
        };
        if !self.is_context_new(&path_segments(&func.path))
            || call.args.len() != 2
        {
            return false;
        }
        let Expr::Struct(item) = strip_paren(&call.args[0]) else {
            return false;
        };
        if !self.is_parts_ref(&path_segments(&item.path)) || item.rest.is_some()
        {
            return false;
        }
        let mut fields = BTreeSet::new();
        for field in &item.fields {
            let syn::Member::Named(name) = &field.member else {
                return false;
            };
            if !fields.insert(name.to_string()) {
                return false;
            }
        }
        fields.len() == PARTS_FIELDS.len()
            && PARTS_FIELDS.iter().all(|field| fields.contains(*field))
    }
}

impl<'ast> Visit<'ast> for CarveCollector<'_> {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        match node {
            syn::Item::Struct(item) if item.ident == "Parts" => {
                self.local_parts = true
            }
            syn::Item::Struct(item) if item.ident == "ClockBudget" => {
                self.local_budget = true;
            }
            syn::Item::Struct(item) if item.ident == "Context" => {
                self.local_context = true
            }
            syn::Item::Enum(item) if item.ident == "Parts" => {
                self.local_parts = true
            }
            syn::Item::Enum(item) if item.ident == "ClockBudget" => {
                self.local_budget = true;
            }
            syn::Item::Enum(item) if item.ident == "Context" => {
                self.local_context = true
            }
            syn::Item::Type(item) if item.ident == "Parts" => {
                self.local_parts = true
            }
            syn::Item::Type(item) if item.ident == "ClockBudget" => {
                self.local_budget = true;
            }
            syn::Item::Type(item) if item.ident == "Context" => {
                self.local_context = true
            }
            _ => {}
        }
        if !cfg_test(attributes(node)) {
            visit::visit_item(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if !cfg_test(impl_attributes(node)) {
            visit::visit_impl_item(self, node);
        }
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if self.parts_literal_into_context(node) {
            self.parts_literals += 1;
            if let Expr::Struct(item) = strip_paren(&node.args[0]) {
                self.allowed_parts.insert(span_key(item.path.span()));
            }
        }
        if let Expr::Path(func) = strip_paren(&node.func)
            && self.is_budget_call(&path_segments(&func.path))
            && node.args.len() == 1
        {
            self.budget_calls += 1;
            self.allowed_budget.insert(span_key(func.path.span()));
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_pat_type(&mut self, node: &'ast syn::PatType) {
        if let syn::Type::Path(ty) = &*node.ty
            && self.in_let > 0
            && self.is_budget_ref(&path_segments(&ty.path))
        {
            self.allowed_budget.insert(span_key(ty.path.span()));
        }
        visit::visit_pat_type(self, node);
    }

    fn visit_local(&mut self, node: &'ast syn::Local) {
        self.in_let += 1;
        visit::visit_local(self, node);
        self.in_let -= 1;
    }

    fn visit_expr_closure(&mut self, node: &'ast syn::ExprClosure) {
        let saved_let = self.in_let;
        self.in_let = 0;
        visit::visit_expr_closure(self, node);
        self.in_let = saved_let;
    }

    fn visit_expr_assign(&mut self, node: &'ast syn::ExprAssign) {
        if let Expr::Field(field) = strip_paren(&node.left)
            && let syn::Member::Named(name) = &field.member
            && PARTS_FIELDS.contains(&name.to_string().as_str())
        {
            self.parts_mutated = true;
        }
        visit::visit_expr_assign(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        let compound = matches!(
            node.op,
            syn::BinOp::AddAssign(_)
                | syn::BinOp::SubAssign(_)
                | syn::BinOp::MulAssign(_)
                | syn::BinOp::DivAssign(_)
                | syn::BinOp::RemAssign(_)
                | syn::BinOp::BitXorAssign(_)
                | syn::BinOp::BitAndAssign(_)
                | syn::BinOp::BitOrAssign(_)
                | syn::BinOp::ShlAssign(_)
                | syn::BinOp::ShrAssign(_)
        );
        if compound
            && let Expr::Field(field) = strip_paren(&node.left)
            && let syn::Member::Named(name) = &field.member
            && PARTS_FIELDS.contains(&name.to_string().as_str())
        {
            self.parts_mutated = true;
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        let segments = path_segments(node);
        if !self.allowed_parts.contains(&span_key(node.span()))
            && !self.allowed_budget.contains(&span_key(node.span()))
        {
            if self.is_parts_ref(&segments) {
                self.parts_disallowed = true;
            }
            if self.is_budget_ref(&segments) {
                self.budget_disallowed = true;
            }
        }
        visit::visit_path(self, node);
    }

    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        let segments = path_segments(&node.path);
        if !self.allowed_parts.contains(&span_key(node.path.span()))
            && !self.allowed_budget.contains(&span_key(node.path.span()))
        {
            if self.is_parts_ref(&segments) {
                self.parts_disallowed = true;
            }
            if self.is_budget_ref(&segments) {
                self.budget_disallowed = true;
            }
        }
        visit::visit_type_path(self, node);
    }
}

struct Checker<'a> {
    module: &'a str,
    primary: bool,
    aliases: Aliases,
    allowed: BTreeSet<SpanKey>,
    parts_ok: bool,
    budget_ok: bool,
    errors: Vec<Error>,
}

impl Checker<'_> {
    fn normalize(&self, segments: &[String]) -> Vec<String> {
        normalize_segments(&self.aliases, segments)
    }

    fn rooted(segments: &[String], root: &str) -> bool {
        segments.first().is_some_and(|segment| segment == root)
    }

    fn from_compat(segments: &[String]) -> bool {
        segments
            .windows(2)
            .any(|pair| pair[0] == "noctalia_rs" && pair[1] == "compat")
    }

    fn fail(&mut self, span: Span, name: &str) {
        let message = format!(
            "`{name}` needs the helper runtime and cannot run in strict mode; use `noctalia_rs::compat` with `auto` or `off`"
        );
        let error = Error::at(span, message);
        let error = if self.primary {
            error
        } else {
            error.with_file(self.module)
        };
        self.errors.push(error);
    }

    fn check_segments(&mut self, segments: &[String], span: Span) {
        let segments = self.normalize(segments);
        if Self::from_compat(&segments) {
            self.fail(span, "noctalia_rs::compat");
            return;
        }
        if segments
            .windows(2)
            .any(|pair| pair[0] == "std" && pair[1] == "ptr")
        {
            self.fail(span, "std::ptr");
            return;
        }
        let Some(last) = segments.last() else {
            return;
        };
        let thread_yield = Self::rooted(&segments, "std")
            && segments.get(1).is_some_and(|part| part == "thread")
            && last == "yield_now";
        let legacy_api = Self::rooted(&segments, "noctalia_rs")
            && (TYPES.contains(&last.as_str())
                || FUNCTIONS.contains(&last.as_str()));
        if thread_yield || legacy_api || last == "NonNull" {
            self.fail(span, last);
        }
    }

    fn check_import(&mut self, ident: &syn::Ident, prefix: &[String]) {
        let prefix = self.normalize(prefix);
        let name = ident.to_string();
        let thread_yield = prefix.len() == 2
            && prefix[0] == "std"
            && prefix[1] == "thread"
            && name == "yield_now";
        let legacy_api = Self::rooted(&prefix, "noctalia_rs")
            && (Self::from_compat(&prefix)
                || TYPES.contains(&name.as_str())
                || FUNCTIONS.contains(&name.as_str()));
        let carved = (name == "Parts" && self.parts_ok)
            || (name == "ClockBudget" && self.budget_ok);
        if (thread_yield || legacy_api) && !carved {
            self.fail(ident.span(), &name);
        }
    }

    fn check_use(&mut self, tree: &UseTree, prefix: &[String]) {
        match tree {
            UseTree::Path(item) => {
                let mut path = prefix.to_vec();
                path.push(item.ident.to_string());
                self.check_use(&item.tree, &path);
            }
            UseTree::Name(item) => self.check_import(&item.ident, prefix),
            UseTree::Rename(item) => self.check_import(&item.ident, prefix),
            UseTree::Group(group) => {
                for item in &group.items {
                    self.check_use(item, prefix);
                }
            }
            UseTree::Glob(item) => {
                let prefix = self.normalize(prefix);
                if Self::from_compat(&prefix) {
                    self.fail(item.span(), "noctalia_rs::compat::*");
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for Checker<'_> {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !cfg_test(attributes(node)) {
            visit::visit_item(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if !cfg_test(impl_attributes(node)) {
            visit::visit_impl_item(self, node);
        }
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        self.check_use(&node.tree, &[]);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        let segments = node
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        if !self.allowed.contains(&span_key(node.span())) {
            self.check_segments(&segments, node.span());
        }
        visit::visit_path(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        let name = node.method.to_string();
        if METHODS.contains(&name.as_str()) {
            self.fail(node.method.span(), &name);
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_type(&mut self, node: &'ast syn::Type) {
        if let syn::Type::Ptr(pointer) = node {
            self.fail(pointer.span(), "raw pointer");
        }
        visit::visit_type(self, node);
    }

    fn visit_expr_raw_addr(&mut self, node: &'ast syn::ExprRawAddr) {
        self.fail(node.span(), "raw address");
        visit::visit_expr_raw_addr(self, node);
    }
}

fn attributes(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::ForeignMod(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::TraitAlias(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

fn impl_attributes(item: &syn::ImplItem) -> &[syn::Attribute] {
    match item {
        syn::ImplItem::Const(item) => &item.attrs,
        syn::ImplItem::Fn(item) => &item.attrs,
        syn::ImplItem::Type(item) => &item.attrs,
        syn::ImplItem::Macro(item) => &item.attrs,
        _ => &[],
    }
}

/// Whether the item is compiled only by `cargo test`.
fn cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        attr.parse_args::<syn::Meta>()
            .ok()
            .and_then(|meta| cfg_meta(&meta))
            .unwrap_or(false)
    })
}

/// Evaluates a `cfg` predicate for the `test` flag. `None` means unknown.
fn cfg_meta(meta: &syn::Meta) -> Option<bool> {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test").then_some(true),
        syn::Meta::List(list) => {
            let children = list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .ok()?;
            let values =
                children.iter().map(cfg_meta).collect::<Vec<Option<bool>>>();
            if list.path.is_ident("all") {
                return values.iter().copied().flatten().find(|value| *value);
            }
            if list.path.is_ident("any") {
                return values
                    .iter()
                    .copied()
                    .all(|value| value == Some(true))
                    .then_some(true);
            }
            if list.path.is_ident("not") {
                return values.first().copied().flatten().map(|value| !value);
            }
            None
        }
        syn::Meta::NameValue(_) => None,
    }
}
