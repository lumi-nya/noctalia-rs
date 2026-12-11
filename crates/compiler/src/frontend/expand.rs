//! Macro expansion for the typed frontend.
//!
//! `macro_rules!` definitions in the crate are matched against their call
//! sites and substituted before name resolution. Built-in macros stay for the
//! emitter, which already lowers `format!`, `vec!`, `json!` and `matches!` to
//! Luau. Anything the matcher cannot prove is a positioned error.

use std::collections::BTreeMap;

use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, File, Item, Stmt};

use crate::Error;

#[derive(Clone, PartialEq)]
struct MacroDef {
    rules: Vec<Rule>,
}

#[derive(Clone, PartialEq)]
struct Rule {
    pattern: Vec<PatternToken>,
    template: Vec<PatternToken>,
}

#[derive(Clone, Debug)]
enum PatternToken {
    Token(TokenTree),
    Nested {
        delimiter: Delimiter,
        tokens: Vec<PatternToken>,
    },
    Meta {
        name: String,
        kind: MetaKind,
    },
    Repeat {
        pattern: Vec<PatternToken>,
        separator: Option<TokenTree>,
        once: bool,
        at_most_one: bool,
    },
}

impl PartialEq for PatternToken {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Token(left), Self::Token(right)) => same_token(left, right),
            (
                Self::Nested {
                    delimiter: left_delimiter,
                    tokens: left_tokens,
                },
                Self::Nested {
                    delimiter: right_delimiter,
                    tokens: right_tokens,
                },
            ) => {
                left_delimiter == right_delimiter && left_tokens == right_tokens
            }
            (
                Self::Meta {
                    name: left_name,
                    kind: left_kind,
                },
                Self::Meta {
                    name: right_name,
                    kind: right_kind,
                },
            ) => left_name == right_name && left_kind == right_kind,
            (
                Self::Repeat {
                    pattern: left_pattern,
                    separator: left_separator,
                    once: left_once,
                    at_most_one: left_at_most_one,
                },
                Self::Repeat {
                    pattern: right_pattern,
                    separator: right_separator,
                    once: right_once,
                    at_most_one: right_at_most_one,
                },
            ) => {
                left_pattern == right_pattern
                    && left_once == right_once
                    && left_at_most_one == right_at_most_one
                    && match (left_separator, right_separator) {
                        (None, None) => true,
                        (Some(left), Some(right)) => same_token(left, right),
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum MetaKind {
    Ident,
    Literal,
    Ty,
    Expr,
    Path,
    Tt,
}

#[derive(Clone)]
struct Capture {
    kind: MetaKind,
    tokens: TokenStream,
    /// Repetition indices enclosing this binding, outermost first.
    path: Vec<usize>,
}

#[derive(Default)]
struct Captures {
    map: BTreeMap<String, Vec<Capture>>,
    /// Iteration count per (metavariable, enclosing indices). Recorded even
    /// when an inner repetition captures nothing, so empty rows keep their
    /// outer count.
    counts: BTreeMap<(String, Vec<usize>), usize>,
}

type Defs = BTreeMap<(Vec<String>, String), MacroDef>;

type DirectDefs = Vec<(String, MacroDef)>;

/// Upper bound on the text one file may expand to, so a runaway macro stops.
const EXPANSION_TOKEN_BUDGET: usize = 4 * 1024 * 1024;

/// Removes `macro_rules!` definitions and expands their uses in one file.
pub(super) fn expand_file(file: &mut File) -> Result<(), Error> {
    let mut defs = Defs::new();
    collect(&mut file.items, &mut defs, &[])?;
    for _ in 0..16 {
        let mut expander = Expander {
            defs: &defs,
            error: None,
            changed: false,
            produced: 0,
            module_stack: Vec::new(),
        };
        expander.visit_file_mut(file);
        if let Some(error) = expander.error {
            return Err(error);
        }
        if expander.produced > EXPANSION_TOKEN_BUDGET {
            return Err(Error::at(
                Span::call_site(),
                format!(
                    "macro expansion produced more than {EXPANSION_TOKEN_BUDGET} tokens"
                ),
            ));
        }
        if !expander.changed {
            return Ok(());
        }
    }
    Err(Error::at(
        Span::call_site(),
        "macro expansion did not settle after 16 passes",
    ))
}

fn register(
    defs: &mut Defs,
    prefix: &[String],
    name: String,
    def: MacroDef,
    span: Span,
    direct: &mut DirectDefs,
    alias: bool,
) -> Result<(), Error> {
    let key = (prefix.to_vec(), name.clone());
    if let Some(existing) = defs.get(&key) {
        if alias && *existing == def {
            direct.push((name, def));
            return Ok(());
        }
        return Err(Error::at(
            span,
            format!(
                "`macro_rules! {name}` is defined more than once in this module; the typed frontend needs one definition per name per module"
            ),
        ));
    }
    defs.insert(key, def.clone());
    direct.push((name, def));
    Ok(())
}

/// Removes `macro_rules!` definitions at this level and inside inline
/// modules, keying each by its module path. Returns the definitions made
/// directly at this level so a caller can alias them for `macro_use` modules.
fn collect(
    items: &mut Vec<Item>,
    defs: &mut Defs,
    prefix: &[String],
) -> Result<DirectDefs, Error> {
    let mut kept = Vec::with_capacity(items.len());
    let mut direct = Vec::new();
    for item in std::mem::take(items) {
        if super::item_cfg_test_disabled(&item) {
            kept.push(item);
            continue;
        }
        match item {
            Item::Macro(item) if item.mac.path.is_ident("macro_rules") => {
                let (name, def) = parse_def(&item)?;
                let exported = item
                    .attrs
                    .iter()
                    .any(|attr| attr.path().is_ident("macro_export"));
                let span = item.span();
                register(
                    defs,
                    prefix,
                    name.clone(),
                    def.clone(),
                    span,
                    &mut direct,
                    false,
                )?;
                if exported && !prefix.is_empty() {
                    register(
                        defs,
                        &[],
                        name,
                        def,
                        span,
                        &mut Vec::new(),
                        true,
                    )?;
                }
            }
            Item::Mod(mut module) => {
                let macro_use = module
                    .attrs
                    .iter()
                    .any(|attr| attr.path().is_ident("macro_use"));
                if let Some((_, inner)) = &mut module.content {
                    let mut child = prefix.to_vec();
                    child.push(module.ident.to_string());
                    let inner_direct = collect(inner, defs, &child)?;
                    if macro_use {
                        let span = module.ident.span();
                        for (name, def) in inner_direct {
                            register(
                                defs,
                                prefix,
                                name,
                                def,
                                span,
                                &mut direct,
                                true,
                            )?;
                        }
                    }
                }
                kept.push(Item::Mod(module));
            }
            other => kept.push(other),
        }
    }
    *items = kept;
    Ok(direct)
}

fn parse_def(item: &syn::ItemMacro) -> Result<(String, MacroDef), Error> {
    let trees = item.mac.tokens.clone().into_iter().collect::<Vec<_>>();
    let name = item
        .ident
        .as_ref()
        .or_else(|| {
            trees.iter().find_map(|token| match token {
                TokenTree::Ident(ident) => Some(ident),
                _ => None,
            })
        })
        .map(ToString::to_string)
        .ok_or_else(|| Error::at(item.span(), "macro_rules! needs a name"))?;
    let body = if item.ident.is_some() {
        item.mac.tokens.clone()
    } else {
        trees
            .iter()
            .find_map(|token| match token {
                TokenTree::Group(group) => Some(group.stream()),
                _ => None,
            })
            .ok_or_else(|| {
                Error::at(item.span(), "macro_rules! needs a rule body")
            })?
    };
    let rules = parse_rules(&body, item.span())?;
    Ok((name, MacroDef { rules }))
}

fn parse_rules(tokens: &TokenStream, span: Span) -> Result<Vec<Rule>, Error> {
    let trees = tokens.clone().into_iter().collect::<Vec<_>>();
    let mut rules = Vec::new();
    let mut at = 0;
    while at < trees.len() {
        let Some((pattern, next)) = take_group(&trees, at) else {
            return Err(Error::at(span, "macro rule needs a pattern group"));
        };
        at = next;
        if !is_arrow(&trees, at) {
            return Err(Error::at(span, "macro rule needs `=>`"));
        }
        at = at.saturating_add(2);
        let Some((body, next)) = take_group(&trees, at) else {
            return Err(Error::at(span, "macro rule needs a body group"));
        };
        at = next;
        if at < trees.len() {
            if !is_punct(&trees[at], ';') {
                return Err(Error::at(span, "macro rules must end with `;`"));
            }
            at = at.saturating_add(1);
        }
        rules.push(Rule {
            pattern: parse_tokens(&pattern, span, true)?,
            template: parse_tokens(&body, span, false)?,
        });
    }
    Ok(rules)
}

fn take_group(trees: &[TokenTree], at: usize) -> Option<(TokenStream, usize)> {
    let TokenTree::Group(group) = trees.get(at)? else {
        return None;
    };
    Some((group.stream(), at.saturating_add(1)))
}

fn is_punct(token: &TokenTree, character: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == character)
}

fn is_arrow(trees: &[TokenTree], at: usize) -> bool {
    trees.get(at).is_some_and(|token| is_punct(token, '='))
        && trees
            .get(at.saturating_add(1))
            .is_some_and(|token| is_punct(token, '>'))
}

fn parse_tokens(
    tokens: &TokenStream,
    span: Span,
    require_kind: bool,
) -> Result<Vec<PatternToken>, Error> {
    let trees = tokens.clone().into_iter().collect::<Vec<_>>();
    let mut result = Vec::new();
    let mut at = 0;
    while at < trees.len() {
        if !is_punct(&trees[at], '$') {
            if let TokenTree::Group(group) = &trees[at] {
                result.push(PatternToken::Nested {
                    delimiter: group.delimiter(),
                    tokens: parse_tokens(&group.stream(), span, require_kind)?,
                });
            } else {
                result.push(PatternToken::Token(trees[at].clone()));
            }
            at = at.saturating_add(1);
            continue;
        }
        at = at.saturating_add(1);
        let Some(token) = trees.get(at) else {
            return Err(Error::at(span, "macro token ends after `$`"));
        };
        match token {
            TokenTree::Group(group)
                if group.delimiter() == Delimiter::Parenthesis =>
            {
                let inner = parse_tokens(&group.stream(), span, require_kind)?;
                at = at.saturating_add(1);
                if trees.get(at).is_some_and(|token| is_punct(token, '?')) {
                    at = at.saturating_add(1);
                    result.push(PatternToken::Repeat {
                        pattern: inner,
                        separator: None,
                        once: false,
                        at_most_one: true,
                    });
                    continue;
                }
                let separator = trees.get(at).filter(|token| {
                    !is_punct(token, '*')
                        && !is_punct(token, '+')
                        && !is_punct(token, '?')
                });
                if separator.is_some() {
                    at = at.saturating_add(1);
                }
                let (once, at_most_one) = match trees.get(at) {
                    Some(token) if is_punct(token, '+') => (true, false),
                    Some(token) if is_punct(token, '*') => (false, false),
                    Some(token) if is_punct(token, '?') => (false, true),
                    _ => {
                        return Err(Error::at(
                            span,
                            "macro repetition needs `*`, `+`, or `?`",
                        ));
                    }
                };
                at = at.saturating_add(1);
                result.push(PatternToken::Repeat {
                    pattern: inner,
                    separator: separator.cloned(),
                    once,
                    at_most_one,
                });
            }
            TokenTree::Ident(name) => {
                let name = name.to_string();
                at = at.saturating_add(1);
                let kind = if trees
                    .get(at)
                    .is_some_and(|token| is_punct(token, ':'))
                {
                    at = at.saturating_add(1);
                    let Some(TokenTree::Ident(kind)) = trees.get(at) else {
                        return Err(Error::at(
                            span,
                            "macro metavariable needs a kind",
                        ));
                    };
                    let kind = match kind.to_string().as_str() {
                        "ident" => MetaKind::Ident,
                        "literal" | "lit" => MetaKind::Literal,
                        "ty" => MetaKind::Ty,
                        "expr" => MetaKind::Expr,
                        "path" => MetaKind::Path,
                        "tt" => MetaKind::Tt,
                        other => {
                            return Err(Error::at(
                                span,
                                format!(
                                    "macro fragment `{other}` is not supported"
                                ),
                            ));
                        }
                    };
                    at = at.saturating_add(1);
                    kind
                } else if require_kind {
                    return Err(Error::at(
                        span,
                        "macro pattern metavariable needs a kind",
                    ));
                } else {
                    MetaKind::Expr
                };
                result.push(PatternToken::Meta { name, kind });
            }
            _ => {
                return Err(Error::at(span, "macro `$` must name a fragment"));
            }
        }
    }
    Ok(result)
}

fn same_token(left: &TokenTree, right: &TokenTree) -> bool {
    match (left, right) {
        (TokenTree::Ident(left), TokenTree::Ident(right)) => left == right,
        (TokenTree::Punct(left), TokenTree::Punct(right)) => {
            left.as_char() == right.as_char()
        }
        (TokenTree::Literal(left), TokenTree::Literal(right)) => {
            left.to_string() == right.to_string()
        }
        (TokenTree::Group(left), TokenTree::Group(right)) => {
            left.delimiter() == right.delimiter() && {
                let left_tokens = left.stream().into_iter().collect::<Vec<_>>();
                let right_tokens =
                    right.stream().into_iter().collect::<Vec<_>>();
                left_tokens.len() == right_tokens.len()
                    && left_tokens
                        .iter()
                        .zip(&right_tokens)
                        .all(|(left, right)| same_token(left, right))
            }
        }
        _ => false,
    }
}

/// The first separator position outside generic arguments.
fn separator_end(tokens: &[TokenTree], separator: &TokenTree) -> usize {
    let mut angles = 0_usize;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Punct(punct) if punct.as_char() == '<' => {
                angles = angles.saturating_add(1);
            }
            TokenTree::Punct(punct) if punct.as_char() == '>' => {
                angles = angles.saturating_sub(1);
            }
            _ => {}
        }
        if angles == 0 && same_token(separator, token) {
            return index;
        }
    }
    tokens.len()
}

/// Matches one arm against the call tokens. `None` means this arm does not
/// match; `Some(n)` means it matched and consumed `n` tokens.
#[expect(
    clippy::only_used_in_recursion,
    reason = "the span is forwarded so nested arms report at the call site"
)]
fn match_tokens(
    pattern: &[PatternToken],
    input: &[TokenTree],
    captures: &mut Captures,
    stack: &mut Vec<usize>,
    span: Span,
) -> Result<Option<usize>, Error> {
    let mut at = 0;
    for (index, token) in pattern.iter().enumerate() {
        match token {
            PatternToken::Token(expected) => {
                let Some(actual) = input.get(at) else {
                    return Ok(None);
                };
                if !same_token(expected, actual) {
                    return Ok(None);
                }
                at = at.saturating_add(1);
            }
            PatternToken::Nested {
                delimiter,
                tokens: inner_tokens,
            } => {
                let Some(TokenTree::Group(group)) = input.get(at) else {
                    return Ok(None);
                };
                if group.delimiter() != *delimiter {
                    return Ok(None);
                }
                let inner = group.stream().into_iter().collect::<Vec<_>>();
                let lengths = lengths(captures, inner_tokens);
                let consumed =
                    match_tokens(inner_tokens, &inner, captures, stack, span)?;
                if consumed != Some(inner.len()) {
                    restore(captures, &lengths);
                    return Ok(None);
                }
                at = at.saturating_add(1);
            }
            PatternToken::Meta { name, kind } => {
                let width = match kind {
                    MetaKind::Ident | MetaKind::Literal | MetaKind::Tt => {
                        let Some(token) = input.get(at) else {
                            return Ok(None);
                        };
                        let matches = match kind {
                            MetaKind::Ident => {
                                matches!(token, TokenTree::Ident(_))
                            }
                            MetaKind::Literal => {
                                matches!(token, TokenTree::Literal(_))
                            }
                            MetaKind::Tt => true,
                            _ => false,
                        };
                        if !matches {
                            return Ok(None);
                        }
                        1
                    }
                    MetaKind::Ty | MetaKind::Expr | MetaKind::Path => {
                        let boundary = pattern.get(index.saturating_add(1));
                        let mut end = at;
                        let mut angles = 0_usize;
                        while end < input.len() {
                            match &input[end] {
                                TokenTree::Punct(punct)
                                    if punct.as_char() == '<' =>
                                {
                                    angles = angles.saturating_add(1);
                                }
                                TokenTree::Punct(punct)
                                    if punct.as_char() == '>' =>
                                {
                                    angles = angles.saturating_sub(1);
                                }
                                _ => {}
                            }
                            if angles == 0
                                && let Some(PatternToken::Token(expected)) =
                                    boundary
                                && same_token(expected, &input[end])
                            {
                                break;
                            }
                            end = end.saturating_add(1);
                        }
                        end.saturating_sub(at)
                    }
                };
                if width == 0 || at.saturating_add(width) > input.len() {
                    return Ok(None);
                }
                let matched = input[at..at.saturating_add(width)]
                    .iter()
                    .cloned()
                    .collect::<TokenStream>();
                if !fragment_parses(&matched, *kind) {
                    return Ok(None);
                }
                captures.map.entry(name.clone()).or_default().push(Capture {
                    kind: *kind,
                    tokens: matched,
                    path: stack.clone(),
                });
                at = at.saturating_add(width);
            }
            PatternToken::Repeat {
                pattern: inner,
                separator,
                once,
                at_most_one,
            } => {
                let prefix = stack.clone();
                stack.push(0);
                let mut start = at;
                let mut count: usize = 0;
                loop {
                    stack[prefix.len()] = count;
                    let snapshot = lengths(captures, inner);
                    let remaining = &input[start..];
                    let limited =
                        separator.as_ref().map_or(remaining, |separator| {
                            &remaining[..separator_end(remaining, separator)]
                        });
                    let Some(consumed) =
                        match_tokens(inner, limited, captures, stack, span)?
                            .filter(|value| *value > 0)
                    else {
                        restore(captures, &snapshot);
                        break;
                    };
                    start = start.saturating_add(consumed);
                    count = count.saturating_add(1);
                    if *at_most_one {
                        break;
                    }
                    if let Some(separator) = separator {
                        if input
                            .get(start)
                            .is_some_and(|token| same_token(separator, token))
                        {
                            let after = start.saturating_add(1);
                            let probe = lengths(captures, inner);
                            stack[prefix.len()] = count;
                            let rest = &input[after..];
                            let next = separator_end(rest, separator);
                            let trailing = match_tokens(
                                inner,
                                &rest[..next],
                                captures,
                                stack,
                                span,
                            )?
                            .is_some_and(|value| value > 0);
                            restore(captures, &probe);
                            if trailing {
                                start = after;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                stack.pop();
                for name in names(inner) {
                    captures.counts.insert((name, prefix.clone()), count);
                }
                if *once && count == 0 {
                    return Ok(None);
                }
                at = start;
            }
        }
    }
    Ok(Some(at))
}

/// Whether a template feeds an expression capture into a nested macro call.
fn forwards_expression_capture(
    template: &[PatternToken],
    captures: &Captures,
    defs: &Defs,
) -> bool {
    let has_expr = captures
        .map
        .values()
        .flatten()
        .any(|value| matches!(value.kind, MetaKind::Expr));
    has_expr && calls_local_macro(template, defs)
}

fn calls_local_macro(template: &[PatternToken], defs: &Defs) -> bool {
    let mut previous: Option<String> = None;
    for token in template {
        match token {
            PatternToken::Token(proc_macro2::TokenTree::Ident(ident)) => {
                previous = Some(ident.to_string());
            }
            PatternToken::Token(proc_macro2::TokenTree::Punct(punct))
                if punct.as_char() == '!' =>
            {
                if previous.as_ref().is_some_and(|name| {
                    defs.keys().any(|(_, defined)| defined == name)
                }) {
                    return true;
                }
                previous = None;
            }
            PatternToken::Nested { tokens, .. } => {
                if calls_local_macro(tokens, defs) {
                    return true;
                }
                previous = None;
            }
            PatternToken::Repeat { pattern, .. } => {
                if calls_local_macro(pattern, defs) {
                    return true;
                }
                previous = None;
            }
            _ => previous = None,
        }
    }
    false
}

/// The first template binding that a captured fragment would capture.
fn template_binding_collision(
    template: &[PatternToken],
    captures: &Captures,
) -> Option<String> {
    let mut bound = Vec::new();
    collect_bindings(template, &mut bound, captures, false);
    for (ident, source_meta) in bound {
        for (meta_name, values) in &captures.map {
            if source_meta.as_deref() == Some(meta_name.as_str()) {
                continue;
            }
            for value in values {
                if token_stream_has_ident(&value.tokens, &ident) {
                    return Some(ident);
                }
            }
        }
    }
    None
}

fn collect_bindings(
    template: &[PatternToken],
    bound: &mut Vec<(String, Option<String>)>,
    captures: &Captures,
    after_let: bool,
) {
    let mut previous_was_let = after_let;
    for (index, token) in template.iter().enumerate() {
        match token {
            PatternToken::Nested { tokens, .. } => {
                collect_bindings(tokens, bound, captures, previous_was_let);
            }
            PatternToken::Repeat { pattern, .. } => {
                collect_bindings(pattern, bound, captures, previous_was_let);
            }
            PatternToken::Token(TokenTree::Ident(ident)) => {
                let name = ident.to_string();
                let next_is_group = matches!(
                    template.get(index + 1),
                    Some(PatternToken::Nested { .. })
                );
                if previous_was_let
                    && !next_is_group
                    && !bound.iter().any(|(bound, _)| bound == &name)
                {
                    bound.push((name.clone(), None));
                }
                previous_was_let =
                    previous_was_let || name == "let" || name == "mut";
            }
            PatternToken::Token(TokenTree::Punct(punct)) => {
                if punct.as_char() == '=' || punct.as_char() == ';' {
                    previous_was_let = false;
                }
            }
            PatternToken::Token(_) => {}
            PatternToken::Meta { name, .. } => {
                if previous_was_let && let Some(values) = captures.map.get(name)
                {
                    for value in values {
                        collect_stream_idents(&value.tokens, bound, Some(name));
                    }
                }
            }
        }
    }
}

fn collect_stream_idents(
    stream: &TokenStream,
    bound: &mut Vec<(String, Option<String>)>,
    source_meta: Option<&str>,
) {
    for token in stream.clone() {
        match token {
            TokenTree::Ident(ident) => {
                let name = ident.to_string();
                let entry = (name, source_meta.map(str::to_owned));
                if !bound.contains(&entry) {
                    bound.push(entry);
                }
            }
            TokenTree::Group(group) => {
                collect_stream_idents(&group.stream(), bound, source_meta);
            }
            _ => {}
        }
    }
}

fn token_stream_has_ident(stream: &TokenStream, needle: &str) -> bool {
    stream.clone().into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == needle,
        TokenTree::Group(group) => {
            token_stream_has_ident(&group.stream(), needle)
        }
        _ => false,
    })
}

/// Whether a captured fragment parses as the kind its matcher asked for.
fn fragment_parses(tokens: &TokenStream, kind: MetaKind) -> bool {
    match kind {
        MetaKind::Expr => syn::parse2::<Expr>(tokens.clone()).is_ok(),
        MetaKind::Ty => syn::parse2::<syn::Type>(tokens.clone()).is_ok(),
        MetaKind::Path => syn::parse2::<syn::Path>(tokens.clone()).is_ok(),
        MetaKind::Ident | MetaKind::Literal | MetaKind::Tt => true,
    }
}

fn names(pattern: &[PatternToken]) -> Vec<String> {
    let mut result = Vec::new();
    for token in pattern {
        match token {
            PatternToken::Meta { name, .. } => {
                if !result.contains(name) {
                    result.push(name.clone());
                }
            }
            PatternToken::Nested { tokens, .. } => {
                for name in names(tokens) {
                    if !result.contains(&name) {
                        result.push(name);
                    }
                }
            }
            PatternToken::Repeat { pattern, .. } => {
                for name in names(pattern) {
                    if !result.contains(&name) {
                        result.push(name);
                    }
                }
            }
            PatternToken::Token(_) => {}
        }
    }
    result
}

struct Snapshot {
    lengths: Vec<(String, usize)>,
    counts: BTreeMap<(String, Vec<usize>), usize>,
}

fn lengths(captures: &Captures, pattern: &[PatternToken]) -> Snapshot {
    Snapshot {
        lengths: names(pattern)
            .into_iter()
            .map(|name| {
                let length = captures.map.get(&name).map_or(0, Vec::len);
                (name, length)
            })
            .collect(),
        counts: captures.counts.clone(),
    }
}

fn restore(captures: &mut Captures, snapshot: &Snapshot) {
    for (name, length) in &snapshot.lengths {
        if let Some(values) = captures.map.get_mut(name) {
            values.truncate(*length);
        }
    }
    captures.counts.clone_from(&snapshot.counts);
}

fn expand_stream(
    template: &[PatternToken],
    captures: &Captures,
    indices: &[usize],
    span: Span,
) -> Result<TokenStream, Error> {
    let mut out = TokenStream::new();
    for token in template {
        match token {
            PatternToken::Token(token) => {
                let mut token = token.clone();
                respan(&mut token, span);
                out.extend(std::iter::once(token));
            }
            PatternToken::Nested {
                delimiter,
                tokens: inner_tokens,
            } => {
                let inner =
                    expand_stream(inner_tokens, captures, indices, span)?;
                let mut group = Group::new(*delimiter, inner);
                group.set_span(span);
                out.extend(std::iter::once(TokenTree::Group(group)));
            }
            PatternToken::Meta { name, .. } => {
                let mut found = captures
                    .map
                    .get(name)
                    .map_or(Vec::new(), |values| {
                        values
                            .iter()
                            .filter(|value| value.path.as_slice() == indices)
                            .collect::<Vec<_>>()
                    })
                    .into_iter();
                let value = found.next();
                let Some(value) = value else {
                    return Err(Error::at(
                        span,
                        format!("macro capture `{name}` is missing"),
                    ));
                };
                if found.next().is_some() {
                    return Err(Error::at(
                        span,
                        format!(
                            "macro capture `{name}` is bound more than once at this repetition depth"
                        ),
                    ));
                }
                let inner = respan_stream(value.tokens.clone(), span);
                if matches!(value.kind, MetaKind::Expr) {
                    let mut group = Group::new(Delimiter::Parenthesis, inner);
                    group.set_span(span);
                    out.extend(std::iter::once(TokenTree::Group(group)));
                } else {
                    out.extend(inner);
                }
            }
            PatternToken::Repeat {
                pattern, separator, ..
            } => {
                let mut count: Option<usize> = None;
                for name in names(pattern) {
                    if let Some(value) =
                        captures.counts.get(&(name.clone(), indices.to_vec()))
                    {
                        match count {
                            None => count = Some(*value),
                            Some(previous) if previous != *value => {
                                return Err(Error::at(
                                    span,
                                    "macro repetition captures disagree in length at this depth",
                                ));
                            }
                            _ => {}
                        }
                    }
                }
                let Some(count) = count else {
                    return Err(Error::at(
                        span,
                        "macro repetition contains no metavariable bound at this depth",
                    ));
                };
                for round in 0..count {
                    if round > 0
                        && let Some(separator) = separator
                    {
                        let mut separator = separator.clone();
                        respan(&mut separator, span);
                        out.extend(std::iter::once(separator));
                    }
                    let mut next = indices.to_vec();
                    next.push(round);
                    out.extend(expand_stream(pattern, captures, &next, span)?);
                }
            }
        }
    }
    Ok(out)
}

fn respan_stream(stream: TokenStream, span: Span) -> TokenStream {
    stream
        .into_iter()
        .map(|mut token| {
            respan(&mut token, span);
            token
        })
        .collect()
}

fn respan(token: &mut TokenTree, span: Span) {
    match token {
        TokenTree::Group(group) => {
            let inner = respan_stream(group.stream(), span);
            let mut next = Group::new(group.delimiter(), inner);
            next.set_span(span);
            *group = next;
        }
        TokenTree::Ident(ident) => ident.set_span(span),
        TokenTree::Punct(punct) => punct.set_span(span),
        TokenTree::Literal(literal) => literal.set_span(span),
    }
}

struct Expander<'a> {
    defs: &'a Defs,
    error: Option<Error>,
    changed: bool,
    produced: usize,
    module_stack: Vec<String>,
}

impl Expander<'_> {
    fn expand(&mut self, mac: &syn::Macro) -> Option<TokenStream> {
        let name = mac.path.get_ident().map(ToString::to_string)?;
        let def = (0..=self.module_stack.len()).rev().find_map(|depth| {
            self.defs
                .get(&(self.module_stack[..depth].to_vec(), name.clone()))
        })?;
        let span = mac.path.span();
        let arguments = mac.tokens.clone().into_iter().collect::<Vec<_>>();
        let mut first_error = None;
        for rule in &def.rules {
            let mut captures = Captures::default();
            let consumed = match match_tokens(
                &rule.pattern,
                &arguments,
                &mut captures,
                &mut Vec::new(),
                span,
            ) {
                Ok(consumed) => consumed,
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            if consumed != Some(arguments.len()) {
                continue;
            }
            if forwards_expression_capture(&rule.template, &captures, self.defs)
            {
                self.error.get_or_insert(Error::at(
                    span,
                    format!(
                        "`macro_rules! {name}` forwards an expression capture into another macro; the typed frontend cannot keep its fragment identity"
                    ),
                ));
                return None;
            }
            if let Some(ident) =
                template_binding_collision(&rule.template, &captures)
            {
                self.error.get_or_insert(Error::at(
                    span,
                    format!(
                        "`macro_rules! {name}` introduces the binding `{ident}` that the caller also passes; the typed frontend cannot keep macro hygiene"
                    ),
                ));
                return None;
            }
            match expand_stream(&rule.template, &captures, &[], span) {
                Ok(tokens) => {
                    self.changed = true;
                    self.produced =
                        self.produced.saturating_add(tokens.to_string().len());
                    return Some(respan_stream(tokens, span));
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                    continue;
                }
            }
        }
        let error = first_error.unwrap_or_else(|| {
            Error::at(
                span,
                format!("no `macro_rules! {name}` rule matches this call"),
            )
        });
        self.error.get_or_insert(error);
        None
    }
}

impl VisitMut for Expander<'_> {
    fn visit_item_mut(&mut self, node: &mut syn::Item) {
        if !super::item_cfg_test_disabled(node) {
            visit_mut::visit_item_mut(self, node);
        }
    }
    fn visit_item_mod_mut(&mut self, node: &mut syn::ItemMod) {
        self.module_stack.push(node.ident.to_string());
        visit_mut::visit_item_mod_mut(self, node);
        self.module_stack.pop();
    }
    fn visit_expr_mut(&mut self, node: &mut Expr) {
        visit_mut::visit_expr_mut(self, node);
        let Expr::Macro(mac) = node else {
            return;
        };
        let Some(tokens) = self.expand(&mac.mac) else {
            return;
        };
        match syn::parse2::<Expr>(tokens) {
            Ok(expr) => *node = expr,
            Err(error) => {
                let error = Error::from(error);
                self.error.get_or_insert(error);
            }
        }
    }
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if super::visit_vec_elements(self, mac) {
            return;
        }
        visit_mut::visit_macro_mut(self, mac);
    }

    fn visit_stmt_mut(&mut self, node: &mut Stmt) {
        visit_mut::visit_stmt_mut(self, node);
        let Stmt::Macro(statement) = node else {
            return;
        };
        let Some(tokens) = self.expand(&statement.mac) else {
            return;
        };
        match syn::parse2::<Expr>(tokens) {
            Ok(expr) => {
                let semi = statement.semi_token;
                *node = Stmt::Expr(expr, semi);
            }
            Err(error) => {
                let error = Error::from(error);
                self.error.get_or_insert(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    fn expand(source: &str) -> String {
        let mut file = syn::parse_file(source).expect("parse");
        expand_file(&mut file).expect("expand");
        quote!(#file).to_string()
    }

    #[test]
    fn expands_a_literal_macro_call() {
        let output = expand(
            "macro_rules! op { ($value:expr) => { Op::log($value) }; } fn main() { let _ = op!(\"hi\"); }",
        );
        assert!(output.contains("Op :: log"), "{output}");
        assert!(output.contains("\"hi\""), "{output}");
        assert!(!output.contains("macro_rules"), "{output}");
    }

    #[test]
    fn expands_a_repetition() {
        let output = expand(
            "macro_rules! ops { ($($value:expr),*) => { vec![$($value),*] }; } fn main() { let _ = ops!(\"a\", \"b\"); }",
        );
        assert!(output.contains("\"a\""), "{output}");
        assert!(output.contains("\"b\""), "{output}");
    }

    #[test]
    fn unmatched_rules_are_positioned_errors() {
        let mut file = syn::parse_file(
            "macro_rules! op { ($value:expr) => { $value }; } fn main() { let _ = op!(1, 2); }",
        )
        .expect("parse");
        let error =
            expand_file(&mut file).expect_err("two arguments do not match");
        assert_eq!(error.line, 1);
    }

    #[test]
    fn a_later_rule_can_match_after_an_earlier_repetition_error() {
        let output = expand(
            "macro_rules! one_or_two { ($($value:expr),+) => { $($value),* }; ($value:expr) => { $value }; } fn main() { let _ = one_or_two!(1); }",
        );
        assert!(output.contains("1"), "{output}");
    }

    #[test]
    fn expression_captures_keep_their_grouping() {
        let output = expand(
            "macro_rules! triple { ($e:expr) => { $e * 3 }; } fn main() { let _ = triple!(1 + 2); }",
        );
        assert!(output.contains("(1 + 2) * 3"), "{output}");
    }

    #[test]
    fn an_empty_call_matches_an_empty_arm_not_a_literal_arm() {
        let output = expand(
            "macro_rules! pick { (1) => { \"one\" }; () => { \"empty\" }; } fn main() { let _ = pick!(); }",
        );
        assert!(output.contains("empty"), "{output}");
        assert!(!output.contains("\"one"), "{output}");
    }

    #[test]
    fn a_trailing_separator_falls_through_to_a_later_arm() {
        let output = expand(
            "macro_rules! pick { ($($x:expr),*) => { vec![$($x),*] }; (1,) => { \"trailing\" }; } fn main() { let _ = pick!(1,); }",
        );
        assert!(output.contains("trailing"), "{output}");
    }

    #[test]
    fn expands_nested_repetitions() {
        let output = expand(
            "macro_rules! grid { ($( [$($x:literal),*] );*) => { vec![$([$($x),*]),*] }; } fn main() { let _ = grid!([1,2];[3]); }",
        );
        assert!(output.contains("[[1 , 2] , [3]]"), "{output}");
        assert!(!output.contains("macro_rules"), "{output}");
    }

    #[test]
    fn nested_repetitions_keep_empty_rows() {
        let output = expand(
            "macro_rules! grid { ($( [$($x:literal),*] );*) => { vec![$([$($x),*]),*] }; } fn main() { let _ = grid!([1];[];[3]); let _ = grid!([];[]); }",
        );
        assert!(output.contains("[[1] , [] , [3]]"), "{output}");
        assert!(output.contains("[[] , []]"), "{output}");
    }

    #[test]
    fn a_template_binding_that_would_capture_caller_tokens_fails_closed() {
        let mut file = syn::parse_file(
            "macro_rules! swap { ($e:expr) => {{ let tmp = 2; $e }}; } fn main() { let tmp = 7; let _ = swap!(tmp); }",
        )
        .expect("parse");
        let error = expand_file(&mut file).expect_err("hygiene");
        assert!(error.message.contains("hygiene"), "{error:?}");
    }

    #[test]
    fn expansion_settles_through_nested_local_macros() {
        let output = expand(
            "macro_rules! inner { () => { 3 }; } macro_rules! outer { () => { inner!() }; } fn main() { let _ = outer!(); }",
        );
        assert!(output.contains("let _ = 3"), "{output}");
    }

    #[test]
    fn a_generic_argument_comma_does_not_end_a_type_fragment() {
        let mut file = syn::parse_file(
            "macro_rules! types { ($($t:ty),*) => { 0 }; } fn main() { let _ = types!(Result<i32, u8>, u8); }",
        )
        .expect("parse");
        expand_file(&mut file).expect("two type fragments");
    }

    #[test]
    fn forwarding_an_expression_capture_into_a_local_macro_fails_closed() {
        let mut file = syn::parse_file(
            "macro_rules! inner { ((3)) => { 1 }; (3) => { 2 }; } macro_rules! outer { ($e:expr) => { inner!($e) }; } fn main() { let _ = outer!(3); }",
        )
        .expect("parse");
        let error = expand_file(&mut file).expect_err("fragment identity");
        assert!(error.message.contains("fragment identity"), "{error:?}");
    }

    #[test]
    fn expands_a_macro_defined_in_a_module() {
        let output = expand(
            "mod m { macro_rules! answer { () => { 42 }; } pub fn f() -> i32 { answer!() } }",
        );
        assert!(output.contains("42"), "{output}");
        assert!(!output.contains("macro_rules"), "{output}");
        assert!(!output.contains("answer !"), "{output}");
    }

    #[test]
    fn module_macros_are_scoped_to_their_module() {
        let output = expand(
            "mod a { macro_rules! pick { () => { 1 }; } pub fn f() -> i32 { pick!() } } mod b { macro_rules! pick { () => { 2 }; } pub fn g() -> i32 { pick!() } }",
        );
        assert!(output.contains("-> i32 { 1 }"), "{output}");
        assert!(output.contains("-> i32 { 2 }"), "{output}");
        assert!(!output.contains("pick !"), "{output}");
    }

    #[test]
    fn a_module_macro_is_not_expanded_outside_its_module() {
        let output = expand(
            "mod m { macro_rules! answer { () => { 42 }; } } fn main() { let _ = answer!(); }",
        );
        assert!(output.contains("answer !"), "{output}");
        assert!(!output.contains("42"), "{output}");
    }

    #[test]
    fn a_macro_use_module_exports_its_macro_to_the_parent() {
        let output = expand(
            "#[macro_use] mod m { macro_rules! answer { () => { 42 }; } } fn main() { let _ = answer!(); }",
        );
        assert!(output.contains("let _ = 42"), "{output}");
        assert!(!output.contains("answer !"), "{output}");
    }

    #[test]
    fn a_macro_export_macro_is_visible_at_the_crate_root() {
        let output = expand(
            "mod m { #[macro_export] macro_rules! answer { () => { 42 }; } } fn main() { let _ = answer!(); }",
        );
        assert!(output.contains("let _ = 42"), "{output}");
        assert!(!output.contains("answer !"), "{output}");
    }

    #[test]
    fn a_macro_both_exported_and_macro_use_at_the_root_registers_once() {
        let output = expand(
            "#[macro_use] mod m { #[macro_export] macro_rules! answer { () => { 42 }; } } fn main() { let _ = answer!(); }",
        );
        assert!(output.contains("let _ = 42"), "{output}");
        assert!(!output.contains("answer !"), "{output}");
    }

    #[test]
    fn a_template_repetition_without_a_metavariable_fails_closed() {
        let mut file = syn::parse_file(
            "macro_rules! m { ($($x:literal),*) => { stringify!($($x),* $(0),*) }; } fn main() { let _ = m!(1, 2); }",
        )
        .expect("parse");
        let error =
            expand_file(&mut file).expect_err("no-metavariable repetition");
        assert!(
            error
                .message
                .contains("no metavariable bound at this depth"),
            "{error:?}"
        );
    }
    #[test]
    fn an_optional_trailing_separator_repetition_expands() {
        let output = expand(
            "macro_rules! props { ($($key:literal : $value:expr),* $(,)?) => { vec![$($key),*] }; } fn main() { let _ = props!{ \"a\": 1, }; let _ = props!{ \"b\": 2 }; }",
        );
        assert!(output.contains("\"a\""), "{output}");
        assert!(output.contains("\"b\""), "{output}");
        assert!(!output.contains("macro_rules"), "{output}");
    }

    #[test]
    fn a_zero_or_one_repetition_matches_zero_and_one() {
        let output = expand(
            "macro_rules! maybe { ($($x:literal)?) => { vec![$($x),*] }; } fn main() { let _ = maybe!(); let _ = maybe!(7); }",
        );
        assert!(output.contains("vec ! [7]"), "{output}");
    }
    #[test]
    fn a_separated_zero_or_one_repetition_expands() {
        let output = expand(
            "macro_rules! maybe { ($($x:literal),?) => { vec![$($x),*] }; } fn main() { let _ = maybe!(); let _ = maybe!(7); }",
        );
        assert!(output.contains("vec ! [7]"), "{output}");
    }
}
