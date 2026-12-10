//! Strict-mode guard for helper-era APIs.
//!
//! Strict entries run as one Luau script. Anything that needs the helper
//! process, a native thread, or a raw address has no Luau meaning, so the
//! compiler rejects it at the source position instead of emitting code that
//! only works with the bridge.

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{ItemExternCrate, ItemUse, UseTree};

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
    let mut checker = Checker {
        module,
        primary,
        aliases: collector.aliases,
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

struct Checker<'a> {
    module: &'a str,
    primary: bool,
    aliases: Aliases,
    errors: Vec<Error>,
}

impl Checker<'_> {
    fn normalize(&self, segments: &[String]) -> Vec<String> {
        let Some(first) = segments.first() else {
            return Vec::new();
        };
        if self.aliases.compat.iter().any(|alias| alias == first) {
            let mut out = vec!["noctalia_rs".to_owned(), "compat".to_owned()];
            out.extend(segments.iter().skip(1).cloned());
            return out;
        }
        if self.aliases.threads.iter().any(|alias| alias == first) {
            let mut out = vec!["std".to_owned(), "thread".to_owned()];
            out.extend(segments.iter().skip(1).cloned());
            return out;
        }
        segments
            .iter()
            .map(|segment| {
                if self.aliases.crates.iter().any(|alias| alias == segment) {
                    "noctalia_rs".to_owned()
                } else {
                    segment.clone()
                }
            })
            .collect()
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
        if thread_yield || legacy_api {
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
        self.check_segments(&segments, node.span());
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
