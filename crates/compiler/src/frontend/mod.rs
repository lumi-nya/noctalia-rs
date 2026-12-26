//! Typed HIR frontend for strict compilation.
//!
//! This is a second frontend beside the source translator in `crate::compile`.
//! form before emitting Luau. `compile` stays on the original frontend for
//! direct callers. The build crate routes strict and auto through this
//! frontend, and off never reaches compilation.
//!
//! The frontend proves the parts of Rust that change Luau semantics. Macro
//! calls are expanded, shadowed bindings get separate identities, receiver
//! types select one trait impl, const arithmetic is checked at the declared
//! width, and generic calls are specialized before emission. A construct the
//! frontend cannot prove is a positioned error instead of an approximation.

mod consts;
mod expand;
mod mono;
mod names;
mod support;
mod types;

use quote::ToTokens;
use syn::File;

pub use mono::LoweringReport;
pub use names::{BindingInfo, NameReport};

use crate::{Compiled, Error, Module, Options};
#[cfg(test)]
use crate::{EntryKind, NativeMode, StrictOptions};

/// Which frontend compiles a handler.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Frontend {
    /// The existing source translator. This is what `compile` uses.
    Source,
    /// The expanded, resolved and monomorphized HIR frontend.
    Hir,
}

/// What the typed frontend resolved for one compilation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FrontendReport {
    pub names: NameReport,
    pub lowering: LoweringReport,
}

/// Whether a `cfg` attribute disables the item whenever `test` is off.
/// Unknown predicates stay enabled so validation fails closed on them.
pub(super) fn cfg_test_disabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .ok()
                .and_then(|meta| cfg_without_test(&meta))
                == Some(false)
    })
}

fn cfg_without_test(meta: &syn::Meta) -> Option<bool> {
    match meta {
        syn::Meta::Path(path) => {
            let name = path.get_ident()?.to_string();
            match name.as_str() {
                "test" | "false" => Some(false),
                "true" => Some(true),
                _ => None,
            }
        }
        syn::Meta::List(list) => {
            let children = list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )
                .ok()?;
            let values =
                children.iter().map(cfg_without_test).collect::<Vec<_>>();
            if list.path.is_ident("all") {
                if values.contains(&Some(false)) {
                    Some(false)
                } else if values.iter().any(|value| value.is_none()) {
                    None
                } else {
                    Some(true)
                }
            } else if list.path.is_ident("any") {
                if values.contains(&Some(true)) {
                    Some(true)
                } else if values.iter().any(|value| value.is_none()) {
                    None
                } else {
                    Some(false)
                }
            } else if list.path.is_ident("not") {
                values.first().copied().flatten().map(|value| !value)
            } else {
                None
            }
        }
        syn::Meta::NameValue(_) => None,
    }
}

/// Whether an item is compiled only under `cfg(test)` and its all/any/not
/// combinations that are already off with `test` off.
pub(super) fn item_cfg_test_disabled(item: &syn::Item) -> bool {
    cfg_test_disabled(match item {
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
    })
}

/// Compiles with the selected frontend. `Source` is byte for byte the original
/// `compile` path; `Hir` runs the typed passes before the same emitter.
pub fn compile_with_frontend(
    source: &str,
    options: &Options<'_>,
    frontend: Frontend,
) -> Result<Compiled, Error> {
    match frontend {
        Frontend::Source => crate::compile(source, options),
        Frontend::Hir => compile_typed(source, options),
    }
}

/// Compiles through macro expansion, name resolution, const evaluation, trait
/// resolution and monomorphization.
pub fn compile_typed(
    source: &str,
    options: &Options<'_>,
) -> Result<Compiled, Error> {
    compile_typed_with_report(source, options).map(|(compiled, _)| compiled)
}

/// As `compile_typed`, with the proof of each pass attached.
pub fn compile_typed_with_report(
    source: &str,
    options: &Options<'_>,
) -> Result<(Compiled, FrontendReport), Error> {
    let mut files = Vec::with_capacity(options.modules.len().saturating_add(1));
    files.push(parse(source, options.module)?);
    for module in options.modules {
        files.push(parse(module.source, module.path)?);
    }
    let file_names = std::iter::once(options.module.to_owned())
        .chain(options.modules.iter().map(|module| module.path.to_owned()))
        .collect::<Vec<_>>();
    let report = transform_named(&mut files, &file_names)?;
    let entry_source = print_tokens(&files[0].to_token_stream());
    let module_sources = files[1..]
        .iter()
        .map(|file| print_tokens(&file.to_token_stream()))
        .collect::<Vec<_>>();
    let modules = options
        .modules
        .iter()
        .zip(module_sources.iter())
        .map(|(module, source)| Module {
            path: module.path,
            source,
        })
        .collect::<Vec<_>>();
    let compiled = crate::compile(
        &entry_source,
        &Options {
            handler: options.handler,
            entry: options.entry,
            state_key: options.state_key,
            kind: options.kind,
            strings: options.strings,
            settings: options.settings,
            module: options.module,
            modules: &modules,
            native: options.native,
            strict: options.strict,
        },
    )?;
    Ok((compiled, report))
}

/// Prints a token stream with newlines at the spans' original lines, so the
/// emitter reports errors at the source line instead of line 1.
fn print_tokens(stream: &proc_macro2::TokenStream) -> String {
    let mut out = String::new();
    let mut line = 1usize;
    let mut need_space = false;
    print_stream(stream, &mut out, &mut line, &mut need_space);
    out
}

fn print_stream(
    stream: &proc_macro2::TokenStream,
    out: &mut String,
    line: &mut usize,
    need_space: &mut bool,
) {
    for tree in stream.clone() {
        let start = tree.span().start();
        if start.line > *line {
            for _ in *line..start.line {
                out.push('\n');
            }
            *line = start.line;
            out.push_str(&" ".repeat(start.column));
            *need_space = false;
        }
        match &tree {
            proc_macro2::TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    proc_macro2::Delimiter::Parenthesis => ('(', ')'),
                    proc_macro2::Delimiter::Brace => ('{', '}'),
                    proc_macro2::Delimiter::Bracket => ('[', ']'),
                    proc_macro2::Delimiter::None => ('\0', '\0'),
                };
                if *need_space && open != '\0' {
                    out.push(' ');
                }
                if open != '\0' {
                    out.push(open);
                }
                let mut inner_space = false;
                print_stream(&group.stream(), out, line, &mut inner_space);
                if close != '\0' {
                    out.push(close);
                }
                *need_space = true;
            }
            proc_macro2::TokenTree::Punct(punct) => {
                if *need_space {
                    out.push(' ');
                }
                out.push(punct.as_char());
                *need_space = punct.spacing() == proc_macro2::Spacing::Alone
                    && punct.as_char() != '\'';
            }
            proc_macro2::TokenTree::Ident(_)
            | proc_macro2::TokenTree::Literal(_) => {
                if *need_space {
                    out.push(' ');
                }
                out.push_str(&tree.to_string());
                *need_space = true;
            }
        }
    }
}

fn visit_vec_elements<V: syn::visit_mut::VisitMut>(
    visitor: &mut V,
    mac: &mut syn::Macro,
) -> bool {
    if !mac.path.is_ident("vec") {
        return false;
    }
    let Ok(mut elements) = syn::parse::Parser::parse2(
        syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        mac.tokens.clone(),
    )
    else {
        return false;
    };
    for element in &mut elements {
        visitor.visit_expr_mut(element);
    }
    mac.tokens = elements.to_token_stream();
    true
}
pub(crate) fn transform_named(
    files: &mut [File],
    file_names: &[String],
) -> Result<FrontendReport, Error> {
    for (file, name) in files.iter_mut().zip(file_names) {
        expand::expand_file(file).map_err(|error| error.with_file(name))?;
    }
    let index = names::ItemIndex::new(files);
    let mut name_report = NameReport::default();
    for (file, name) in files.iter_mut().zip(file_names) {
        names::resolve_file(file, &index, &mut name_report)
            .map_err(|error| error.with_file(name))?;
    }
    let env = consts::ConstEnv::new(files)?;
    for (file, name) in files.iter().zip(file_names) {
        consts::validate_file(file, &env)
            .map_err(|error| error.with_file(name))?;
    }
    for file in files.iter_mut() {
        consts::fold_file(file, &env)?;
    }
    let traits = types::Traits::new(files);
    let lowering = mono::lower(files, &env, &traits)?;
    Ok(FrontendReport {
        names: name_report,
        lowering,
    })
}

fn parse(source: &str, module: &str) -> Result<File, Error> {
    syn::parse_file(source)
        .map_err(crate::Error::from)
        .map_err(|error| error.with_file(module))
}

#[cfg(test)]
fn test_options<'a>(
    handler: &'a str,
    strict: Option<StrictOptions<'a>>,
    native: NativeMode,
) -> Options<'a> {
    Options {
        handler,
        entry: "widget",
        state_key: "hello.state",
        kind: EntryKind::Widget,
        strings: &["message", "name"],
        settings: &["message", "name"],
        module: "main",
        modules: &[],
        native,
        strict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(handler: &str) -> Options<'_> {
        test_options(handler, None, NativeMode::Deny)
    }

    fn source(handler: &str) -> String {
        format!(
            "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
        )
    }

    #[test]
    fn typed_frontend_resolves_trait_dispatch() {
        let text = source(
            "trait Label { fn label(&self) -> &'static str; }\nstruct A { text: &'static str } struct B { text: &'static str }\nimpl Label for A { fn label(&self) -> &'static str { \"a\" } }\nimpl Label for B { fn label(&self) -> &'static str { \"b\" } }\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let a = A { text: \"a\" }; let b = B { text: \"b\" }; Ok(vec![Op::log(a.label()), Op::log(b.label())]) }",
        );
        let (compiled, report) =
            compile_typed_with_report(&text, &options("handler"))
                .expect("typed compile");
        assert_eq!(report.lowering.dispatches.len(), 2, "{report:?}");
        assert!(
            compiled.source.contains("noctalia.log(\"a\")"),
            "{compiled:?}"
        );
        assert!(
            compiled.source.contains("noctalia.log(\"b\")"),
            "{compiled:?}"
        );
    }

    #[test]
    fn typed_frontend_rejects_const_overflow_with_a_position() {
        let text = source(
            "const COUNT: u8 = 255;\nconst NEXT: u8 = COUNT + 1;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let _ = NEXT; Ok(Vec::new()) }",
        );
        let error =
            compile_typed(&text, &options("handler")).expect_err("overflow");
        let rendered = error.render("main.rs");
        assert!(rendered.contains("main:5:18:"), "{rendered}");
        assert!(rendered.contains("overflows u8"), "{rendered}");
    }

    #[test]
    fn typed_frontend_rejects_unproven_receivers() {
        let text = source(
            "trait Label { fn label(&self) -> &'static str; }\nstruct A;\nfn handler(ctx: &Context) -> Result<Vec<Op>> { let a = ctx.payload_str(\"a\").unwrap_or_default(); Ok(vec![Op::log(a.label())]) }",
        );
        let error = compile_typed(&text, &options("handler"))
            .expect_err("unknown method");
        let rendered = error.render("widget.rs");
        assert!(rendered.contains("widget.rs:"), "{rendered}");
        assert!(rendered.contains("label"), "{rendered}");
    }

    #[test]
    fn typed_frontend_keeps_argument_evaluation_order() {
        let text = source(
            "macro_rules! logs { ($($value:expr),*) => { vec![$($value),*] }; }\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(logs![Op::log(\"first\"), Op::log(\"second\")]) }",
        );
        let compiled =
            compile_typed(&text, &options("handler")).expect("typed compile");
        let first = compiled.source.find("noctalia.log(\"first\")");
        let second = compiled.source.find("noctalia.log(\"second\")");
        assert!(first.is_some_and(|at| second.is_some_and(|other| at < other)));
    }

    #[test]
    fn typed_frontend_emits_strict_abi_without_bridge_markers() {
        let text = source(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(\"strict\")]) }",
        );
        let strict = StrictOptions {
            config: "local CONFIG = {}\n",
            translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
            assets: &[],
        };
        let mut opts = options("handler");
        opts.strict = Some(strict);
        let compiled = compile_typed(&text, &opts).expect("strict compile");
        assert!(compiled.source.contains("noctalia.log(\"strict\")"));
        assert!(!compiled.source.contains("onHostCallback"));
        assert!(!compiled.source.contains("__host_callback"));
        assert!(!compiled.source.contains("__strict_callback"));
    }
    #[test]
    fn typed_frontend_lowers_env_args_to_empty_vec() {
        for call in ["env::args()", "std::env::args()"] {
            let text = source(&format!(
                "use std::env;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let count = {call}.count(); Ok(vec![Op::log(format!(\"{{count}}\"))]) }}"
            ));
            let strict = StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            };
            let mut opts = options("handler");
            opts.strict = Some(strict);
            let compiled = compile_typed(&text, &opts).expect("strict compile");
            assert!(
                compiled
                    .source
                    .contains("setmetatable({}, { __noctalia_array = true })"),
                "{}",
                compiled.source
            );
            assert!(
                compiled.source.contains("#setmetatable"),
                "{}",
                compiled.source
            );
        }
    }

    #[test]
    fn typed_frontend_rejects_env_args_os() {
        for call in ["env::args_os()", "std::env::args_os()"] {
            let text = source(&format!(
                "use std::env;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let count = {call}.count(); Ok(vec![Op::log(format!(\"{{count}}\"))]) }}"
            ));
            let error = compile_typed(&text, &options("handler"))
                .expect_err("args_os must stay rejected");
            assert!(error.message.contains("args_os"), "{error:?}");
        }
    }
    #[test]
    fn typed_frontend_lowers_var_os_to_getenv() {
        let cases = [
            ("use std::env::var_os;\n", "var_os(\"HOME\")"),
            ("use std::env::var_os as get_env;\n", "get_env(\"HOME\")"),
            ("use std::env;\n", "env::var_os(\"HOME\")"),
            ("", "std::env::var_os(\"HOME\")"),
        ];
        for (import, call) in cases {
            let text = source(&format!(
                "{import}fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let present = {call}.is_some(); let home = {call}.unwrap_or_default(); Ok(vec![Op::log(format!(\"{{present}}:{{home}}\"))]) }}"
            ));
            let strict = StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            };
            let mut opts = options("handler");
            opts.strict = Some(strict);
            let compiled = compile_typed(&text, &opts).expect("strict compile");
            assert!(
                compiled.source.contains("noctalia.getenv(\"HOME\")"),
                "{call}: {}",
                compiled.source
            );
        }
    }

    #[test]
    fn typed_frontend_rejects_unimported_var_os() {
        let text = source(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let present = var_os(\"HOME\").is_some(); Ok(vec![Op::log(format!(\"{present}\"))]) }",
        );
        let error = compile_typed(&text, &options("handler"))
            .expect_err("unimported var_os");
        assert!(error.message.contains("var_os"), "{error:?}");
    }
    #[test]
    fn typed_frontend_lowers_memchr_byte_search() {
        let cases = [
            ("use memchr::memchr;\n", "memchr"),
            ("use memchr::memchr as find_byte;\n", "find_byte"),
            ("use memchr as mc;\n", "mc::memchr"),
            ("", "memchr::memchr"),
        ];
        for (import, call) in cases {
            let text = source(&format!(
                "{import}use noctalia_rs::bytes::ByteBuf;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let bytes = ByteBuf::new(vec![97u8, 10, 98]); let found = {call}(b'\\n', &bytes).unwrap_or(99); Ok(vec![Op::log(format!(\"{{found}}\"))]) }}"
            ));
            let strict = StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            };
            let mut opts = options("handler");
            opts.strict = Some(strict);
            let compiled = compile_typed(&text, &opts).expect("strict compile");
            assert!(
                compiled.source.contains("__pure_memchr"),
                "{call}: {}",
                compiled.source
            );
        }
    }
    #[test]
    fn typed_frontend_rejects_unproven_memchr_paths() {
        for (imports, call) in [
            ("", "memchr"),
            ("use memchr::memrchr;\n", "memrchr"),
            ("use memchr::memmem;\n", "memmem::find"),
            ("", "memchr::memrchr"),
            ("", "memchr::memmem::find"),
        ] {
            let args = if call.contains("memmem") {
                "(&bytes, &bytes)"
            } else {
                "(b'\\n', &bytes)"
            };
            let text = source(&format!(
                "{imports}use noctalia_rs::bytes::ByteBuf;\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let bytes = ByteBuf::new(vec![97u8, 10, 98]); let found = {call}{args}.unwrap_or(99); Ok(vec![Op::log(format!(\"{{found}}\"))]) }}"
            ));
            let error = compile_typed(&text, &options("handler"))
                .expect_err("unproven memchr path");
            assert!(
                error.message.contains("memchr")
                    || error.message.contains("memrchr")
                    || error.message.contains("memmem"),
                "{call}: {error:?}"
            );
        }
    }
    #[test]
    fn typed_frontend_ignores_cfg_test_module_contents() {
        let text = source(
            "#[cfg(test)]\nmod test_context;\n#[cfg(test)]\nmod tests {\n    use crate::test_context;\n    fn helper() { let _dir = test_context::temp_dir(); }\n}\n#[cfg(test)]\nfn test_only_fn() { mystery(); }\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(\"ok\")]) }",
        );
        let compiled = compile_typed(&text, &options("handler"))
            .expect("cfg(test) code is skipped");
        assert!(compiled.source.contains("ok"), "{}", compiled.source);
    }

    #[test]
    fn typed_frontend_rejects_production_references_to_cfg_test_items() {
        let text = source(
            "#[cfg(test)]\nfn test_only_fn() -> &'static str { \"test\" }\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(test_only_fn())]) }",
        );
        let error = compile_typed(&text, &options("handler"))
            .expect_err("production code cannot call a cfg(test) helper");
        assert!(
            error.message.contains("unresolved name `test_only_fn`"),
            "{error:?}"
        );
        let assoc = source(
            "struct Foo;\nimpl Foo { #[cfg(test)] fn test_only() -> &'static str { \"test\" } }\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(Foo::test_only())]) }",
        );
        let error = compile_typed(&assoc, &options("handler"))
            .expect_err("production code cannot call a cfg(test) assoc fn");
        assert!(
            error.message.contains("unresolved name `Foo::test_only`"),
            "{error:?}"
        );
    }

    #[test]
    fn typed_frontend_rejects_unproven_rposition_receivers() {
        let text = source(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let values = vec![1_i64, 2]; let at = values.iter().map(|value| value + 1).rposition(|value| *value == 2).unwrap_or(99); Ok(vec![Op::log(format!(\"{at}\"))]) }",
        );
        let error = compile_typed(&text, &options("handler"))
            .expect_err("map adaptor rposition stays rejected");
        assert!(error.message.contains("rposition"), "{error:?}");
    }
    #[test]
    fn typed_frontend_rejects_str_method_pointer_identity_and_unknown() {
        for body in [
            "let same = str::trim == str::trim; Ok(vec![Op::log(format!(\"{same}\"))])",
            "let text = format!(\"{:?}\", str::trim); Ok(vec![Op::log(text)])",
            "let name = Some(\"x\").map(str::bogus); Ok(vec![Op::log(name.unwrap_or(\"none\"))])",
        ] {
            let text = source(&format!(
                "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ {body} }}"
            ));
            let strict = StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            };
            let mut opts = options("handler");
            opts.strict = Some(strict);
            let error = compile_typed(&text, &opts)
                .expect_err("method pointer must stay rejected");
            assert!(
                error.message.contains("identity")
                    || error.message.contains("bogus"),
                "{body}: {error:?}"
            );
        }
    }
    #[test]
    fn typed_frontend_resolves_io_error_other_paths() {
        for (imports, call, ret) in [
            (
                "use std::io;\n",
                "io::Error::other(format!(\"boom {0}\", 1))",
                "io::Result<String>",
            ),
            (
                "",
                "std::io::Error::other(\"boom\")",
                "std::io::Result<String>",
            ),
            (
                "use std::io::Error;\n",
                "Error::other(\"boom\")",
                "std::io::Result<String>",
            ),
        ] {
            let text = source(&format!(
                "{imports}fn fail() -> {ret} {{ Err({call}) }}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{ Ok(vec![Op::log(\"ok\")]) }}"
            ));
            let compiled = compile_typed(&text, &options("handler"))
                .expect("io::Error::other resolves");
            assert!(compiled.source.contains("ok"), "{}", compiled.source);
        }
    }

    #[test]
    fn typed_frontend_rejects_unproven_io_error_paths() {
        for (imports, call) in [
            ("use std::io;\n", "io::Error::bogus(\"boom\")"),
            ("", "std::io::Error::bogus(\"boom\")"),
            (
                "use std::io;\n",
                "io::Error::new(io::ErrorKind::InvalidInput, \"boom\")",
            ),
        ] {
            let text = source(&format!(
                "{imports}fn fail() -> std::io::Result<String> {{ Err({call}) }}\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {{ Ok(vec![Op::log(\"ok\")]) }}"
            ));
            let error = compile_typed(&text, &options("handler"))
                .expect_err("unproven io path must stay rejected");
            assert!(error.message.contains("io::Error"), "{error:?}");
        }
    }

    #[test]
    fn typed_frontend_lowers_self_variant_paths() {
        let text = source(
            "#[derive(Clone, Copy, Debug, Eq, PartialEq)] enum Kind { Markdown, Typst, Plain } impl Kind { fn of(ext: Option<&str>) -> Self { match ext { Some(value) if value == \"md\" => Self::Markdown, Some(value) if value == \"typ\" => Self::Typst, _ => Self::Plain } } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let label = match Kind::of(Some(\"md\")) { Kind::Markdown => \"m\", _ => \"p\" }; Ok(vec![Op::log(label)]) }",
        );
        let compiled = compile_typed(&text, &options("handler"))
            .expect("Self variant paths compile");
        assert!(compiled.source.contains("Markdown"), "{}", compiled.source);
    }

    #[test]
    fn typed_frontend_lowers_self_assoc_fn_value() {
        let text = source(
            "struct Widget; impl Widget { fn label() -> &'static str { \"w\" } fn via() -> &'static str { let f = Self::label; f() } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(Widget::via())]) }",
        );
        let compiled = compile_typed(&text, &options("handler"))
            .expect("Self assoc fn value compiles");
        assert!(
            compiled.source.contains("noctalia.log"),
            "{}",
            compiled.source
        );
    }

    fn strip_binding_renames(luau: &str) -> String {
        let chars: Vec<char> = luau.chars().collect();
        let mut out = String::with_capacity(luau.len());
        let mut index = 0;
        while index < chars.len() {
            let previous_is_ident = out
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let starts_suffix = previous_is_ident
                && chars[index] == '_'
                && chars.get(index + 1) == Some(&'_')
                && chars.get(index + 2).is_some_and(|c| c.is_ascii_digit());
            if starts_suffix {
                let mut end = index + 2;
                while end < chars.len() && chars[end].is_ascii_digit() {
                    end += 1;
                }
                let bounded = chars
                    .get(end)
                    .is_none_or(|c| !(c.is_alphanumeric() || *c == '_'));
                if bounded {
                    index = end;
                    continue;
                }
            }
            out.push(chars[index]);
            index += 1;
        }
        out
    }

    fn native_shape(natives: &[crate::NativeFn]) -> Vec<crate::NativeFn> {
        natives
            .iter()
            .cloned()
            .map(|mut native| {
                for param in &mut native.params {
                    param.name = strip_binding_renames(&param.name);
                }
                native
            })
            .collect()
    }

    fn assert_source_hir_parity(
        name: &str,
        kind: EntryKind,
        handler: &str,
        body: &str,
    ) {
        let mut opts = options(handler);
        opts.kind = kind;
        let text = source(body);
        let source_compiled =
            crate::compile(&text, &opts).unwrap_or_else(|error| {
                panic!(
                    "{name}: Source compiles today: {}",
                    error.render("main")
                )
            });
        let hir_compiled =
            compile_typed(&text, &opts).unwrap_or_else(|error| {
                panic!("{name}: Hir compiles: {}", error.render("main"))
            });
        assert_eq!(
            strip_binding_renames(&hir_compiled.source),
            strip_binding_renames(&source_compiled.source),
            "{name}: Hir Luau differs from Source Luau beyond binding renames"
        );
        assert_eq!(
            hir_compiled.events, source_compiled.events,
            "{name}: Hir events differ from Source events"
        );
        assert_eq!(
            native_shape(&hir_compiled.native),
            native_shape(&source_compiled.native),
            "{name}: Hir native boundaries differ from Source native boundaries"
        );
    }

    #[test]
    fn source_and_hir_parity_over_fixture_set() {
        assert_source_hir_parity(
            "simple_log",
            EntryKind::Widget,
            "handler",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("ok")])
}
"#,
        );
        assert_source_hir_parity(
            "constants_state",
            EntryKind::Service,
            "handler",
            r#"
pub const STATE_KEY: &str = "example.state";
const RETRY_MS: u64 = 5000;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _ = ctx.now_ms;
    Ok(vec![
        Op::state(STATE_KEY, json!({ "retry": RETRY_MS })),
        Op::set_interval(RETRY_MS),
    ])
}
"#,
        );
        assert_source_hir_parity(
            "once_locks",
            EntryKind::Widget,
            "widget",
            r#"
use std::sync::{Once, OnceLock};
static VALUE: OnceLock<String> = OnceLock::new();
static ONCE: Once = Once::new();
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let value = VALUE.get_or_init(|| "ready".to_owned());
    ONCE.call_once(|| ops.push(Op::log("once")));
    VALUE.set("later".to_owned());
    ops.push(Op::log(value));
    ops.push(Op::log(format!("{}", ctx.event.as_str())));
    Ok(ops)
}
"#,
        );
        assert_source_hir_parity(
            "event_match",
            EntryKind::Widget,
            "handler",
            r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.widget_event() {
        WidgetEvent::Scroll(scroll) => {
            let _ = scroll;
            Ok(vec![Op::log("scroll")])
        }
        WidgetEvent::Click => Ok(vec![Op::log("click")]),
        _ => Ok(Vec::new()),
    }
}
"#,
        );
        assert_source_hir_parity(
            "unknown_arm",
            EntryKind::Widget,
            "handler",
            r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "mystery" {
        return match ctx.widget_event() {
            WidgetEvent::Unknown(name) => Ok(vec![Op::log(name)]),
        };
    }
    Ok(Vec::new())
}
"#,
        );
        assert_source_hir_parity(
            "lazy_state",
            EntryKind::Service,
            "handler",
            r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.state_value::<String>("value").map_or_else(
        || "fallback".to_owned(),
        |text| text,
    );
    let _ = ctx.state_value::<String>("other").ok_or_else(|| "missing");
    Ok(vec![Op::log(value)])
}
"#,
        );
        assert_source_hir_parity(
            "local_helper",
            EntryKind::Widget,
            "handler",
            r#"
fn yield_now(value: i64) -> i64 {
    value + 1
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = yield_now(1);
    Ok(vec![Op::log(value.to_string())])
}
"#,
        );
        assert_source_hir_parity(
            "nested_loops",
            EntryKind::Widget,
            "widget",
            r#"
fn helper(ops: &mut Vec<Op>) {
    for index in 0..3 {
        if index == 1 {
            return;
        }
        ops.push(Op::log(format!("{}", index)));
    }
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    helper(&mut ops);
    Ok(ops)
}
"#,
        );
        assert_source_hir_parity(
            "nested_table",
            EntryKind::Service,
            "handler",
            r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut state = ctx.state;
    state.inner.value = 1;
    state.rows[0] = json!({ "ok": true });
    Ok(Vec::new())
}
"#,
        );
        assert_source_hir_parity(
            "ref_pattern",
            EntryKind::Widget,
            "handler",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let x = 7i64;
    let ref y = x;
    Ok(vec![Op::log(format!("{}", y))])
}
"#,
        );
    }

    #[test]
    fn source_and_hir_parity_native_context_boundary() {
        let mut opts = options("handler");
        opts.native = NativeMode::Allow;
        let text = source(
            r#"
fn describe(ctx: &Context) -> Result<String> {
    let text = std::fs::read_link("/tmp/x")?.to_string_lossy().into_owned();
    Ok(format!("{}:{text}", ctx.event))
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(describe(ctx)?)])
}
"#,
        );
        let source_compiled =
            crate::compile(&text, &opts).unwrap_or_else(|error| {
                panic!("Source compiles: {}", error.render("main"))
            });
        let hir_compiled =
            compile_typed(&text, &opts).unwrap_or_else(|error| {
                panic!("Hir compiles: {}", error.render("main"))
            });
        assert_eq!(
            strip_binding_renames(&hir_compiled.source),
            strip_binding_renames(&source_compiled.source),
            "Hir Luau differs from Source Luau beyond binding renames"
        );
        assert_eq!(hir_compiled.events, source_compiled.events);
        assert_eq!(
            native_shape(&hir_compiled.native),
            native_shape(&source_compiled.native),
            "Hir native boundaries differ from Source native boundaries"
        );
        assert_eq!(hir_compiled.native.len(), 1, "one native boundary");
    }

    #[test]
    fn hir_parity_matches_macro_scrutinee() {
        assert_source_hir_parity(
            "matches_macro",
            EntryKind::Widget,
            "handler",
            r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if matches!(ctx.widget_event(), WidgetEvent::Unknown(_)) {
        Ok(vec![Op::log("unknown")])
    } else {
        Ok(Vec::new())
    }
}
"#,
        );
    }

    #[test]
    fn hir_parity_if_let_binding_in_matches() {
        assert_source_hir_parity(
            "if_let_tuples",
            EntryKind::Widget,
            "widget",
            r#"
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let (first, second) = ("a", "b");
    if let Some(value) = ctx.config_str("message") {
        if matches!(value.as_str(), Some(_)) {
            return Ok(vec![Op::log(format!("{}{}", first, second))]);
        }
    }
    let Some(fallback) = ctx.config_str("message") else {
        return Ok(vec![Op::log("fallback")]);
    };
    Ok(vec![Op::log(fallback)])
}
"#,
        );
    }

    #[test]
    fn hir_parity_binding_in_matches() {
        assert_source_hir_parity(
            "nested_matches",
            EntryKind::Service,
            "handler",
            r#"
enum Mode { Fast, Slow }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mode = Mode::Fast;
    let value = serde_json::from_str::<Value>("{}").ok();
    let fast = matches!(mode, Mode::Fast);
    let text = matches!(value, Some(Value::String(_)));
    let typed = matches!(value, Some(Value::Number(_)) | Some(Value::Bool(_)));
    let object = matches!(value, Some(Value::Object(_)));
    let none = matches!(value, None);
    Ok(vec![Op::log(format!("{}{}{}{}{}", fast, text, typed, object, none))])
}
"#,
        );
    }

    #[test]
    fn typed_frontend_compiles_generated_include_entry() {
        let mut opts = options("widget");
        opts.native = NativeMode::Allow;
        let text = source(
            r#"
use std::process::ExitCode;
use noctalia_rs::native;
include!(concat!(env!("OUT_DIR"), "/generated.rs"));
#[native]
fn bench_work(value: u64) -> u64 {
    value.wrapping_mul(6364136223846793005).wrapping_add(1)
}
#[native(cache_ms = 60_000)]
fn bench_cached(value: u64) -> u64 {
    let mut value = value;
    for _ in 0..200_000 {
        value = bench_work(value);
    }
    value
}
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    let first = bench_work(7);
    let second = bench_cached(7);
    Ok(vec![Op::log(format!("{first}:{second}"))])
}
fn service(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(Vec::new())
}
fn main() -> ExitCode {
    noctalia_rs::run(&plugin())
}
"#,
        );
        let compiled =
            compile_typed(&text, &opts).expect("Hir compiles bench fixture");
        let names: Vec<&str> = compiled
            .native
            .iter()
            .map(|native| native.name.as_str())
            .collect();
        assert!(
            names.contains(&"main::bench_work")
                && names.contains(&"main::bench_cached"),
            "{names:?}"
        );
    }
}
