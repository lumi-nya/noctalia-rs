//! Monomorphization and trait dispatch for the typed frontend.
//!
//! Generic calls are specialized from their arguments. A method that belongs
//! to a user trait is dispatched from the proven receiver type by inlining the
//! one impl that matches it. Unproven receivers and missing impls are errors
//! with a source position.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use proc_macro2::Span;
use quote::ToTokens;
use syn::spanned::Spanned;
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, File, GenericArgument, Item, Pat, Stmt, Type};

use super::consts::ConstEnv;
use super::types::{self, FnSig, MethodDef, Signatures, Traits, Ty};
use crate::Error;

/// What the typed frontend resolved and generated.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LoweringReport {
    pub specializations: Vec<String>,
    pub dispatches: Vec<String>,
}

/// Lowers generics and trait calls in every file.
/// Whether a `#[cfg(...)]` attribute disables the item in every build:
/// `cfg(any())` is an empty disjunction and `cfg(false)` is literal false.
fn cfg_disabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        match &attr.meta {
            syn::Meta::List(list) => {
                let tokens: String = list
                    .tokens
                    .to_string()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                tokens == "any()" || tokens == "false"
            }
            syn::Meta::Path(path) => path.is_ident("false"),
            syn::Meta::NameValue(_) => false,
        }
    })
}

pub(super) fn lower(
    files: &mut [File],
    env: &ConstEnv,
    traits: &Traits,
) -> Result<LoweringReport, Error> {
    let mut report = LoweringReport::default();
    let mut duplicate_error = None;
    for file in files.iter_mut() {
        let mut seen_in_file: BTreeSet<String> = BTreeSet::new();
        let mut kept = Vec::with_capacity(file.items.len());
        for item in std::mem::take(&mut file.items) {
            let Item::Fn(function) = &item else {
                kept.push(item);
                continue;
            };
            if cfg_disabled(&function.attrs) {
                continue;
            }
            let name = function.sig.ident.to_string();
            if !seen_in_file.insert(name) {
                duplicate_error.get_or_insert(Error::at(
                    function.sig.ident.span(),
                    format!(
                        "function `{}` is defined more than once in one module; the typed frontend needs one definition per name per module",
                        function.sig.ident
                    ),
                ));
            }
            kept.push(item);
        }
        file.items = kept;
    }
    if let Some(error) = duplicate_error.take() {
        return Err(error);
    }
    let mut global_originals: BTreeMap<String, syn::ItemFn> = BTreeMap::new();
    for file in files.iter() {
        for item in &file.items {
            if let Item::Fn(function) = item {
                global_originals
                    .entry(function.sig.ident.to_string())
                    .or_insert_with(|| function.clone());
            }
        }
    }
    let all_signatures = Signatures::new(files);
    for file in files.iter_mut() {
        let mut originals = global_originals.clone();
        for item in &file.items {
            if let Item::Fn(function) = item {
                originals
                    .insert(function.sig.ident.to_string(), function.clone());
            }
        }
        specialize_file(
            file,
            env,
            &originals,
            &all_signatures,
            traits,
            &mut report,
        )?;
    }
    let method_defs = types::methods(files)?;
    for file in files.iter_mut() {
        let mut signatures = Signatures::new(std::slice::from_ref(file));
        signatures.overlay_missing(&all_signatures);
        dispatch_file(file, &method_defs, &signatures, traits, &mut report)?;
    }
    Ok(report)
}

fn specialize_file(
    file: &mut File,
    env: &ConstEnv,
    originals: &BTreeMap<String, syn::ItemFn>,
    all_signatures: &Signatures,
    traits: &Traits,
    report: &mut LoweringReport,
) -> Result<(), Error> {
    let mut instances: BTreeMap<String, String> = BTreeMap::new();
    let reserved = originals.keys().cloned().collect::<BTreeSet<_>>();
    for round in 0..32 {
        let mut signatures = Signatures::new(std::slice::from_ref(file));
        signatures.overlay_missing(all_signatures);
        let mut current_defs = file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(function) => {
                    Some((function.sig.ident.to_string(), function.clone()))
                }
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();
        let mut generated = Vec::new();
        let mut error = None;
        for item in &mut file.items {
            let Item::Fn(function) = item else {
                continue;
            };
            if function
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("luau"))
            {
                continue;
            }
            if !function.sig.generics.params.is_empty() {
                continue;
            }
            let scope =
                types::locals(&function.sig, &function.block, &signatures);
            let mut syn_scope = syn_locals(&function.sig);
            let mut specializer = Specializer {
                signatures: &signatures,
                env,
                scope: &scope,
                syn_scope: &mut syn_scope,
                originals,
                traits,
                current_defs: &mut current_defs,
                instances: &mut instances,
                reserved: &reserved,
                generated: &mut generated,
                report,
                error: &mut error,
                blocked: BTreeSet::new(),
            };
            specializer.visit_block_mut(&mut function.block);
            if let Some(error) = error.take() {
                return Err(error);
            }
        }
        if generated.is_empty() {
            return Ok(());
        }
        if round == 31 {
            return Err(Error::at(
                Span::call_site(),
                "generic specialization did not converge",
            ));
        }
        for function in generated {
            file.items.push(Item::Fn(function));
        }
    }
    Ok(())
}

struct Specializer<'a> {
    signatures: &'a Signatures,
    traits: &'a Traits,
    env: &'a ConstEnv,
    scope: &'a HashMap<String, Ty>,
    syn_scope: &'a mut BTreeMap<String, Type>,
    originals: &'a BTreeMap<String, syn::ItemFn>,
    current_defs: &'a mut BTreeMap<String, syn::ItemFn>,
    blocked: BTreeSet<String>,
    instances: &'a mut BTreeMap<String, String>,
    reserved: &'a BTreeSet<String>,
    generated: &'a mut Vec<syn::ItemFn>,
    report: &'a mut LoweringReport,
    error: &'a mut Option<Error>,
}
impl Specializer<'_> {
    fn specialize(&mut self, call: &mut syn::ExprCall) {
        let callee = match call.func.as_ref() {
            Expr::Path(path) => path.clone(),
            _ => return,
        };
        if callee.path.segments.len() != 1 {
            return;
        }
        let Some(segment) = callee.path.segments.first() else {
            return;
        };
        let name = segment.ident.to_string();
        let Some(sig) = self.signatures.get(&name) else {
            return;
        };
        if !sig.generic() {
            return;
        }
        if let Err(error) = self.specialize_call(&name, sig, call, &callee) {
            *self.error = Some(error);
        }
    }

    fn specialize_call(
        &mut self,
        name: &str,
        sig: &FnSig,
        call: &mut syn::ExprCall,
        callee: &syn::ExprPath,
    ) -> Result<(), Error> {
        let mut types = BTreeMap::new();
        let mut consts = BTreeMap::new();
        if let Some(segment) = callee.path.segments.last()
            && let syn::PathArguments::AngleBracketed(args) = &segment.arguments
        {
            let mut type_names = sig.types.iter();
            let mut const_names = sig.consts.iter();
            for argument in &args.args {
                match argument {
                    GenericArgument::Type(ty) => {
                        let Some(param) = type_names.next() else {
                            return Err(Error::at(
                                call.span(),
                                format!(
                                    "`{name}` has no type parameter for this argument"
                                ),
                            ));
                        };
                        types.insert(param.clone(), ty.clone());
                    }
                    GenericArgument::Const(expr) => {
                        let Some((param, declared)) = const_names.next() else {
                            return Err(Error::at(
                                call.span(),
                                format!(
                                    "`{name}` has no const parameter for this argument"
                                ),
                            ));
                        };
                        let value = self.env.eval(expr, &BTreeMap::new())?;
                        self.env.coerce_declared(
                            value,
                            *declared,
                            expr.span(),
                        )?;
                        consts.insert(param.clone(), expr.clone());
                    }
                    _ => {
                        return Err(Error::at(
                            call.span(),
                            "only type and const generic arguments are supported",
                        ));
                    }
                }
            }
        }
        if let Some(original) = self.originals.get(name) {
            let explicit_types = types.keys().cloned().collect::<BTreeSet<_>>();
            let explicit_consts =
                consts.keys().cloned().collect::<BTreeSet<_>>();
            let param_types = original
                .sig
                .inputs
                .iter()
                .filter_map(|input| match input {
                    syn::FnArg::Typed(arg) => Some((*arg.ty).clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            for (pattern, argument) in param_types.iter().zip(call.args.iter())
            {
                let mut arg_idents = BTreeSet::new();
                collect_idents(&argument.to_token_stream(), &mut arg_idents);
                if arg_idents.iter().any(|ident| self.blocked.contains(ident)) {
                    continue;
                }
                if let Some(concrete) = infer_syn_type(
                    argument,
                    self.syn_scope,
                    self.signatures,
                    self.originals,
                    self.current_defs,
                ) {
                    let mut unifier = Unifier {
                        sig,
                        types: &mut types,
                        consts: &mut consts,
                        env: self.env,
                        span: argument.span(),
                        explicit_types: &explicit_types,
                        explicit_consts: &explicit_consts,
                    };
                    unifier.unify_type(pattern, &concrete, name)?;
                }
            }
        }
        for (param, argument) in sig.params.iter().zip(call.args.iter()) {
            let wanted = match param {
                Ty::Generic(name) => Some((name.clone(), false)),
                Ty::Ref(inner) => match inner.as_ref() {
                    Ty::Generic(name) => Some((name.clone(), true)),
                    _ => None,
                },
                _ => None,
            };
            let Some((param_name, borrowed)) = wanted else {
                continue;
            };
            if types.contains_key(&param_name) {
                continue;
            }
            {
                let mut idents = BTreeSet::new();
                collect_idents(&argument.to_token_stream(), &mut idents);
                if idents.iter().any(|ident| self.blocked.contains(ident)) {
                    continue;
                }
            }
            let inferred = types::infer(argument, self.scope, self.signatures);
            let inferred = if borrowed {
                match inferred {
                    Ty::Ref(inner) => *inner,
                    other => other,
                }
            } else {
                inferred
            };
            let ty = type_from_ty(&inferred).ok_or_else(|| {
                Error::at(
                    argument.span(),
                    format!("cannot prove `{param_name}` for `{name}`"),
                )
            })?;
            types.insert(param_name, ty);
        }
        if let Some(original) = self.originals.get(name) {
            let patterns = original
                .sig
                .inputs
                .iter()
                .filter_map(|input| match input {
                    syn::FnArg::Typed(arg) => Some((*arg.ty).clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let mentions = |param: &str| {
                patterns.iter().any(|ty| {
                    let mut idents = BTreeSet::new();
                    collect_idents(&ty.to_token_stream(), &mut idents);
                    idents.contains(param)
                })
            };
            for param in &original.sig.generics.params {
                match param {
                    syn::GenericParam::Type(param)
                        if param.default.is_some()
                            && !types
                                .contains_key(&param.ident.to_string())
                            && !mentions(&param.ident.to_string()) =>
                    {
                        let mut default = param
                            .default
                            .as_ref()
                            .map(|(_, ty)| ty.clone())
                            .expect("default checked above");
                        let mut substitution = Substitute {
                            types: &types,
                            consts: &consts,
                        };
                        substitution.visit_type_mut(&mut default);
                        types.insert(param.ident.to_string(), default);
                    }
                    syn::GenericParam::Const(param)
                        if param.default.is_some()
                            && !consts
                                .contains_key(&param.ident.to_string())
                            && !mentions(&param.ident.to_string()) =>
                    {
                        let expr = param
                            .default
                            .as_ref()
                            .map(|(_, expr)| expr.clone())
                            .expect("default checked above");
                        let declared = sig
                            .consts
                            .iter()
                            .find(|(param_name, _)| {
                                param.ident == param_name.as_str()
                            })
                            .and_then(|(_, declared)| *declared);
                        let value = self.env.eval(&expr, &BTreeMap::new())?;
                        self.env.coerce_declared(
                            value,
                            declared,
                            expr.span(),
                        )?;
                        consts.insert(param.ident.to_string(), expr);
                    }
                    _ => {}
                }
            }
        }
        for param in &sig.types {
            if !types.contains_key(param) {
                return Err(Error::at(
                    call.span(),
                    format!(
                        "cannot prove type parameter `{param}` of `{name}`"
                    ),
                ));
            }
        }
        for (param, _) in &sig.consts {
            if !consts.contains_key(param) {
                return Err(Error::at(
                    call.span(),
                    format!(
                        "const parameter `{param}` of `{name}` must be explicit"
                    ),
                ));
            }
        }
        let key = format!(
            "{name}<{}>({})",
            types
                .iter()
                .map(|(param, ty)| format!("{param}={}", ty.to_token_stream()))
                .collect::<Vec<_>>()
                .join(","),
            consts
                .iter()
                .map(|(param, value)| {
                    format!("{param}={}", value.to_token_stream())
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut rewritten = call.clone();
        if let Some(existing) = self.instances.get(&key) {
            if let Expr::Path(path) = rewritten.func.as_mut()
                && let Some(segment) = path.path.segments.last_mut()
            {
                segment.ident = syn::Ident::new(existing, segment.ident.span());
                segment.arguments = syn::PathArguments::None;
            }
            *call = rewritten;
            return Ok(());
        }
        let original = self.originals.get(name).ok_or_else(|| {
            Error::at(call.span(), format!("no definition for `{name}`"))
        })?;
        {
            let mut uses = QualifiedUses {
                pairs: BTreeSet::new(),
            };
            uses.visit_block_mut(&mut original.block.clone());
            for (param, assoc) in &uses.pairs {
                let trait_name = match assoc.as_str() {
                    "default" => "Default",
                    "clone" => "Clone",
                    "to_owned" => "ToOwned",
                    "to_string" => "ToString",
                    _ => continue,
                };
                let Some(concrete) = types.get(param) else {
                    continue;
                };
                let class = type_class_name(concrete);
                match &class {
                    Some(class) if self.traits.proven(class, trait_name) => {}
                    _ => {
                        return Err(Error::at(
                            call.span(),
                            format!(
                                "no proven `{trait_name}` impl for `{}` used as `{param}::{assoc}`",
                                class.as_deref().unwrap_or("?")
                            ),
                        ));
                    }
                }
            }
        }
        let mut specialized = original.clone();
        let mut ordinal = self.report.specializations.len().saturating_add(1);
        let generated_name = loop {
            let candidate = format!("__mono_{name}_{ordinal}");
            if !self.reserved.contains(&candidate) {
                break candidate;
            }
            ordinal = ordinal.saturating_add(1);
        };
        self.instances.insert(key, generated_name.clone());
        specialized.sig.ident =
            syn::Ident::new(&generated_name, original.sig.ident.span());
        specialized.sig.generics.params.clear();
        specialized.sig.generics.where_clause = None;
        let mut substitution = Substitute {
            types: &types,
            consts: &consts,
        };
        substitution.visit_signature_mut(&mut specialized.sig);
        substitution.visit_block_mut(&mut specialized.block);
        if let Expr::Path(path) = rewritten.func.as_mut()
            && let Some(segment) = path.path.segments.last_mut()
        {
            segment.ident =
                syn::Ident::new(&generated_name, segment.ident.span());
            segment.arguments = syn::PathArguments::None;
        }
        *call = rewritten;
        self.current_defs
            .insert(generated_name.clone(), specialized.clone());
        self.generated.push(specialized);
        self.report.specializations.push(generated_name);
        Ok(())
    }
}

impl VisitMut for Specializer<'_> {
    fn visit_block_mut(&mut self, node: &mut syn::Block) {
        let saved_scope = self.syn_scope.clone();
        let saved_blocked = self.blocked.clone();
        visit_mut::visit_block_mut(self, node);
        *self.syn_scope = saved_scope;
        self.blocked = saved_blocked;
    }
    fn visit_local_mut(&mut self, node: &mut syn::Local) {
        for attr in &mut node.attrs {
            self.visit_attribute_mut(attr);
        }
        if let Some(init) = &mut node.init {
            self.visit_expr_mut(&mut init.expr);
            if let Some((_, diverge)) = &mut init.diverge {
                self.visit_expr_mut(diverge);
            }
        }
        self.visit_pat_mut(&mut node.pat);
        let (pattern, annotation) = match &node.pat {
            Pat::Type(typed) => (typed.pat.as_ref(), Some(typed.ty.as_ref())),
            other => (other, None),
        };
        if let Pat::Ident(ident) = pattern {
            let name = ident.ident.to_string();
            let ty = annotation.cloned().or_else(|| {
                node.init.as_ref().and_then(|init| {
                    let mut idents = BTreeSet::new();
                    collect_idents(&init.expr.to_token_stream(), &mut idents);
                    if idents.iter().any(|ident| self.blocked.contains(ident)) {
                        return None;
                    }
                    infer_syn_type(
                        &init.expr,
                        self.syn_scope,
                        self.signatures,
                        self.originals,
                        self.current_defs,
                    )
                })
            });
            match ty {
                Some(ty) => {
                    self.syn_scope.insert(name.clone(), ty);
                    self.blocked.remove(&name);
                }
                None => {
                    self.syn_scope.remove(&name);
                    self.blocked.insert(name);
                }
            }
        } else {
            let mut names = Vec::new();
            pattern_names(pattern, &mut names);
            for name in names {
                self.syn_scope.remove(&name);
                self.blocked.insert(name);
            }
        }
    }
    fn visit_pat_mut(&mut self, node: &mut Pat) {
        visit_mut::visit_pat_mut(self, node);
        let mut names = Vec::new();
        pattern_names(node, &mut names);
        for name in names {
            self.syn_scope.remove(&name);
            self.blocked.insert(name);
        }
    }
    fn visit_arm_mut(&mut self, node: &mut syn::Arm) {
        let saved_scope = self.syn_scope.clone();
        let saved_blocked = self.blocked.clone();
        visit_mut::visit_arm_mut(self, node);
        *self.syn_scope = saved_scope;
        self.blocked = saved_blocked;
    }
    fn visit_expr_for_loop_mut(&mut self, node: &mut syn::ExprForLoop) {
        let saved_scope = self.syn_scope.clone();
        let saved_blocked = self.blocked.clone();
        visit_mut::visit_expr_for_loop_mut(self, node);
        *self.syn_scope = saved_scope;
        self.blocked = saved_blocked;
    }
    fn visit_expr_closure_mut(&mut self, node: &mut syn::ExprClosure) {
        let saved_scope = self.syn_scope.clone();
        let saved_blocked = self.blocked.clone();
        visit_mut::visit_expr_closure_mut(self, node);
        *self.syn_scope = saved_scope;
        self.blocked = saved_blocked;
    }
    fn visit_expr_if_mut(&mut self, node: &mut syn::ExprIf) {
        let saved_scope = self.syn_scope.clone();
        let saved_blocked = self.blocked.clone();
        visit_mut::visit_expr_if_mut(self, node);
        *self.syn_scope = saved_scope;
        self.blocked = saved_blocked;
    }
    fn visit_expr_while_mut(&mut self, node: &mut syn::ExprWhile) {
        let saved_scope = self.syn_scope.clone();
        let saved_blocked = self.blocked.clone();
        visit_mut::visit_expr_while_mut(self, node);
        *self.syn_scope = saved_scope;
        self.blocked = saved_blocked;
    }
    fn visit_expr_mut(&mut self, node: &mut Expr) {
        visit_mut::visit_expr_mut(self, node);
        if let Expr::Call(call) = node {
            self.specialize(call);
        }
    }
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if super::visit_vec_elements(self, mac) {
            return;
        }
        visit_mut::visit_macro_mut(self, mac);
    }
}

fn same_tokens<T: ToTokens>(left: &T, right: &T) -> bool {
    left.to_token_stream().to_string() == right.to_token_stream().to_string()
}

fn mentions_type_params(ty: &Type, sig: &FnSig) -> bool {
    let mut idents = BTreeSet::new();
    collect_idents(&ty.to_token_stream(), &mut idents);
    sig.types.iter().any(|param| idents.contains(param))
        || sig.consts.iter().any(|(param, _)| idents.contains(param))
}

struct Unifier<'a> {
    sig: &'a FnSig,
    types: &'a mut BTreeMap<String, Type>,
    consts: &'a mut BTreeMap<String, Expr>,
    env: &'a ConstEnv,
    span: Span,
    explicit_types: &'a BTreeSet<String>,
    explicit_consts: &'a BTreeSet<String>,
}

impl Unifier<'_> {
    fn bind_const(
        &mut self,
        pattern: &Expr,
        concrete: &Expr,
        name: &str,
    ) -> Result<(), Error> {
        let param = match pattern {
            Expr::Path(path) => {
                path.path.get_ident().map(|ident| ident.to_string()).filter(
                    |param| {
                        self.sig.consts.iter().any(|(known, _)| known == param)
                    },
                )
            }
            _ => None,
        };
        let Some(param) = param else {
            let mut idents = BTreeSet::new();
            collect_idents(&pattern.to_token_stream(), &mut idents);
            let mentions_unproven = self.sig.consts.iter().any(|(known, _)| {
                idents.contains(known) && !self.explicit_consts.contains(known)
            });
            if !same_tokens(pattern, concrete) && mentions_unproven {
                return Err(Error::at(
                    self.span,
                    format!("cannot prove a const parameter for `{name}`"),
                ));
            }
            return Ok(());
        };
        if self.explicit_consts.contains(&param) {
            return Ok(());
        }
        if let Some(existing) = self.consts.get(&param) {
            if same_tokens(existing, concrete) {
                return Ok(());
            }
            if let (Ok(left), Ok(right)) = (
                self.env.eval(existing, &BTreeMap::new()),
                self.env.eval(concrete, &BTreeMap::new()),
            ) && left == right
            {
                return Ok(());
            }
            return Err(Error::at(
                self.span,
                format!("cannot prove const parameter `{param}` for `{name}`"),
            ));
        }
        let declared = self
            .sig
            .consts
            .iter()
            .find(|(known, _)| *known == param)
            .and_then(|(_, declared)| *declared);
        let value = self.env.eval(concrete, &BTreeMap::new())?;
        self.env.coerce_declared(value, declared, concrete.span())?;
        self.consts.insert(param, concrete.clone());
        Ok(())
    }

    fn unify_generic_arg(
        &mut self,
        pattern: &GenericArgument,
        concrete: &GenericArgument,
        name: &str,
    ) -> Result<(), Error> {
        match (pattern, concrete) {
            (
                GenericArgument::Type(pattern),
                GenericArgument::Type(concrete),
            ) => self.unify_type(pattern, concrete, name),
            (
                GenericArgument::Const(pattern),
                GenericArgument::Const(concrete),
            ) => self.bind_const(pattern, concrete, name),
            _ => Ok(()),
        }
    }

    fn unify_type(
        &mut self,
        pattern: &Type,
        concrete: &Type,
        name: &str,
    ) -> Result<(), Error> {
        if let Type::Path(path) = pattern
            && let Some(ident) = path.path.get_ident()
            && self
                .sig
                .types
                .iter()
                .any(|param| param == &ident.to_string())
        {
            let param = ident.to_string();
            if self.explicit_types.contains(&param) {
                return Ok(());
            }
            if let Some(existing) = self.types.get(&param) {
                if !same_tokens(existing, concrete) {
                    return Err(Error::at(
                        self.span,
                        format!("cannot prove `{param}` for `{name}`"),
                    ));
                }
            } else {
                self.types.insert(param, concrete.clone());
            }
            return Ok(());
        }
        let generic = mentions_type_params(pattern, self.sig);
        let mismatch = |span: Span| {
            Err(Error::at(
                span,
                format!("cannot prove a type parameter for `{name}`"),
            ))
        };
        match (pattern, concrete) {
            (Type::Paren(pattern), concrete) => {
                self.unify_type(&pattern.elem, concrete, name)
            }
            (pattern, Type::Paren(concrete)) => {
                self.unify_type(pattern, &concrete.elem, name)
            }
            (Type::Group(pattern), concrete) => {
                self.unify_type(&pattern.elem, concrete, name)
            }
            (pattern, Type::Group(concrete)) => {
                self.unify_type(pattern, &concrete.elem, name)
            }
            (Type::Reference(pattern), Type::Reference(concrete)) => {
                self.unify_type(&pattern.elem, &concrete.elem, name)
            }
            (Type::Reference(_), _) if generic => mismatch(self.span),
            (Type::Array(pattern), Type::Array(concrete)) => {
                self.unify_type(&pattern.elem, &concrete.elem, name)?;
                self.bind_const(&pattern.len, &concrete.len, name)
            }
            (Type::Array(pattern), Type::Slice(concrete)) => {
                self.unify_type(&pattern.elem, &concrete.elem, name)
            }
            (Type::Slice(pattern), Type::Array(concrete)) => {
                self.unify_type(&pattern.elem, &concrete.elem, name)
            }
            (Type::Slice(pattern), Type::Slice(concrete)) => {
                self.unify_type(&pattern.elem, &concrete.elem, name)
            }
            (Type::Tuple(pattern), Type::Tuple(concrete)) => {
                if pattern.elems.len() != concrete.elems.len() {
                    return if generic { mismatch(self.span) } else { Ok(()) };
                }
                for (pattern_elem, concrete_elem) in
                    pattern.elems.iter().zip(concrete.elems.iter())
                {
                    self.unify_type(pattern_elem, concrete_elem, name)?;
                }
                Ok(())
            }
            (Type::Ptr(pattern), Type::Ptr(concrete)) => {
                self.unify_type(&pattern.elem, &concrete.elem, name)
            }
            (Type::Path(pattern), Type::Path(concrete)) => {
                let heads_match = pattern.path.segments.len()
                    == concrete.path.segments.len()
                    && pattern
                        .path
                        .segments
                        .iter()
                        .zip(concrete.path.segments.iter())
                        .all(|(left, right)| left.ident == right.ident);
                if !heads_match {
                    return if generic { mismatch(self.span) } else { Ok(()) };
                }
                match (
                    &pattern
                        .path
                        .segments
                        .last()
                        .map(|segment| &segment.arguments),
                    &concrete
                        .path
                        .segments
                        .last()
                        .map(|segment| &segment.arguments),
                ) {
                    (
                        Some(syn::PathArguments::AngleBracketed(pattern_args)),
                        Some(syn::PathArguments::AngleBracketed(concrete_args)),
                    ) => {
                        if pattern_args.args.len() != concrete_args.args.len() {
                            return if generic {
                                mismatch(self.span)
                            } else {
                                Ok(())
                            };
                        }
                        for (pattern_arg, concrete_arg) in pattern_args
                            .args
                            .iter()
                            .zip(concrete_args.args.iter())
                        {
                            self.unify_generic_arg(
                                pattern_arg,
                                concrete_arg,
                                name,
                            )?;
                        }
                        Ok(())
                    }
                    (
                        Some(syn::PathArguments::None),
                        Some(syn::PathArguments::None),
                    ) => Ok(()),
                    _ if generic => mismatch(self.span),
                    _ => Ok(()),
                }
            }
            _ if generic => mismatch(self.span),
            _ => Ok(()),
        }
    }
}

fn strip_ref_type(ty: &Type) -> Type {
    match ty {
        Type::Reference(reference) => strip_ref_type(&reference.elem),
        Type::Paren(paren) => strip_ref_type(&paren.elem),
        Type::Group(group) => strip_ref_type(&group.elem),
        other => other.clone(),
    }
}

fn pattern_names(pattern: &Pat, out: &mut Vec<String>) {
    match pattern {
        Pat::Ident(ident) => {
            out.push(ident.ident.to_string());
            if let Some((_, subpat)) = &ident.subpat {
                pattern_names(subpat, out);
            }
        }
        Pat::Type(typed) => pattern_names(&typed.pat, out),
        Pat::Tuple(tuple) => {
            for elem in &tuple.elems {
                pattern_names(elem, out);
            }
        }
        Pat::Struct(struct_pat) => {
            for field in &struct_pat.fields {
                pattern_names(&field.pat, out);
            }
        }
        Pat::TupleStruct(tuple_struct) => {
            for elem in &tuple_struct.elems {
                pattern_names(elem, out);
            }
        }
        Pat::Reference(reference) => pattern_names(&reference.pat, out),
        Pat::Paren(paren) => pattern_names(&paren.pat, out),
        Pat::Slice(slice) => {
            for elem in &slice.elems {
                pattern_names(elem, out);
            }
        }
        Pat::Or(or_pat) => {
            for case in &or_pat.cases {
                pattern_names(case, out);
            }
        }
        _ => {}
    }
}

fn syn_locals(sig: &syn::Signature) -> BTreeMap<String, Type> {
    let mut scope = BTreeMap::new();
    for input in &sig.inputs {
        if let syn::FnArg::Typed(arg) = input
            && let Pat::Ident(ident) = arg.pat.as_ref()
        {
            scope.insert(ident.ident.to_string(), (*arg.ty).clone());
        }
    }
    scope
}

fn block_tail_type(
    block: &syn::Block,
    scope: &BTreeMap<String, Type>,
    signatures: &Signatures,
    originals: &BTreeMap<String, syn::ItemFn>,
    current: &BTreeMap<String, syn::ItemFn>,
) -> Option<Type> {
    match block.stmts.last() {
        Some(Stmt::Expr(expr, None)) => {
            infer_syn_type(expr, scope, signatures, originals, current)
        }
        _ => None,
    }
}

fn call_return_type(
    name: &str,
    _call: &syn::ExprCall,
    signatures: &Signatures,
    originals: &BTreeMap<String, syn::ItemFn>,
    current: &BTreeMap<String, syn::ItemFn>,
) -> Option<Type> {
    let non_generic = |def: &syn::ItemFn| def.sig.generics.params.is_empty();
    let def = current
        .get(name)
        .filter(|def| non_generic(def))
        .or_else(|| originals.get(name).filter(|def| non_generic(def)));
    let Some(def) = def else {
        return signatures
            .get(name)
            .filter(|sig| !sig.generic())
            .and_then(|sig| type_from_ty(&sig.ret));
    };
    match &def.sig.output {
        syn::ReturnType::Default => syn::parse_str::<Type>("()").ok(),
        syn::ReturnType::Type(_, ty) => Some((**ty).clone()),
    }
}

fn vec_element_type(
    tokens: proc_macro2::TokenStream,
    scope: &BTreeMap<String, Type>,
    signatures: &Signatures,
    originals: &BTreeMap<String, syn::ItemFn>,
    current: &BTreeMap<String, syn::ItemFn>,
) -> Option<Type> {
    if let Ok(repeat) = syn::parse2::<syn::ExprRepeat>(tokens.clone()) {
        let elem = infer_syn_type(
            &repeat.expr,
            scope,
            signatures,
            originals,
            current,
        )?;
        return Some(syn::parse_quote!(Vec<#elem>));
    }
    let elements = syn::parse::Parser::parse2(
        syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
        tokens,
    )
    .ok()?;
    let mut found: Option<Type> = None;
    for element in &elements {
        let elem =
            infer_syn_type(element, scope, signatures, originals, current)?;
        match &found {
            None => found = Some(elem),
            Some(existing) if same_tokens(existing, &elem) => {}
            Some(_) => return None,
        }
    }
    let elem = found?;
    Some(syn::parse_quote!(Vec<#elem>))
}

fn infer_syn_type(
    expr: &Expr,
    scope: &BTreeMap<String, Type>,
    signatures: &Signatures,
    originals: &BTreeMap<String, syn::ItemFn>,
    current: &BTreeMap<String, syn::ItemFn>,
) -> Option<Type> {
    match expr {
        Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Str(_) => syn::parse_str::<Type>("&str").ok(),
            syn::Lit::ByteStr(_) => syn::parse_str::<Type>("&[u8]").ok(),
            syn::Lit::Bool(_) => syn::parse_str::<Type>("bool").ok(),
            syn::Lit::Char(_) => syn::parse_str::<Type>("char").ok(),
            syn::Lit::Byte(_) => syn::parse_str::<Type>("u8").ok(),
            syn::Lit::Int(int) => {
                if int.suffix().is_empty() {
                    syn::parse_str::<Type>("i32").ok()
                } else {
                    syn::parse_str::<Type>(int.suffix()).ok()
                }
            }
            syn::Lit::Float(float) => {
                if float.suffix() == "f32" {
                    syn::parse_str::<Type>("f32").ok()
                } else {
                    syn::parse_str::<Type>("f64").ok()
                }
            }
            _ => None,
        },
        Expr::Path(path) => {
            let ident = path.path.get_ident()?;
            if let Some(ty) = scope.get(&ident.to_string()) {
                return Some(ty.clone());
            }
            let name = ident.to_string();
            if let Some(ty) = signatures.statics.get(&name) {
                return Some(ty.clone());
            }
            let screaming = name.len() > 1
                && name.chars().all(|ch| {
                    ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'
                })
                && name.chars().any(|ch| ch.is_ascii_alphabetic());
            if !screaming
                && name
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase())
            {
                syn::parse_str::<Type>(&name).ok()
            } else {
                None
            }
        }
        Expr::Reference(reference) => {
            let elem = infer_syn_type(
                &reference.expr,
                scope,
                signatures,
                originals,
                current,
            )?;
            Some(Type::Reference(syn::TypeReference {
                attrs: Vec::new(),
                and_token: Default::default(),
                lifetime: None,
                mutability: reference.mutability,
                elem: Box::new(elem),
            }))
        }
        Expr::Paren(paren) => {
            infer_syn_type(&paren.expr, scope, signatures, originals, current)
        }
        Expr::Group(group) => {
            infer_syn_type(&group.expr, scope, signatures, originals, current)
        }
        Expr::Tuple(tuple) => {
            let mut elems = Vec::with_capacity(tuple.elems.len());
            for elem in &tuple.elems {
                elems.push(infer_syn_type(
                    elem, scope, signatures, originals, current,
                )?);
            }
            Some(syn::parse_quote!((#(#elems),*)))
        }
        Expr::Array(array) => {
            let mut found: Option<Type> = None;
            for element in &array.elems {
                let elem = infer_syn_type(
                    element, scope, signatures, originals, current,
                )?;
                match &found {
                    None => found = Some(elem),
                    Some(existing) if same_tokens(existing, &elem) => {}
                    Some(_) => return None,
                }
            }
            let elem = found?;
            let len = syn::LitInt::new(
                &array.elems.len().to_string(),
                Span::call_site(),
            );
            Some(syn::parse_quote!([#elem; #len]))
        }
        Expr::Repeat(repeat) => {
            let elem = infer_syn_type(
                &repeat.expr,
                scope,
                signatures,
                originals,
                current,
            )?;
            let len = (*repeat.len).clone();
            Some(syn::parse_quote!([#elem; #len]))
        }
        Expr::Struct(value) => Some(Type::Path(syn::TypePath {
            attrs: Vec::new(),
            qself: None,
            path: value.path.clone(),
        })),
        Expr::Call(call) => {
            let Expr::Path(path) = call.func.as_ref() else {
                return None;
            };
            let name = path.path.segments.last()?.ident.to_string();
            call_return_type(&name, call, signatures, originals, current)
        }
        Expr::MethodCall(call) => {
            let receiver = infer_syn_type(
                &call.receiver,
                scope,
                signatures,
                originals,
                current,
            )?;
            match call.method.to_string().as_str() {
                "clone" => Some(receiver.clone()),
                "to_owned" => {
                    let stripped = strip_ref_type(&receiver);
                    match &stripped {
                        Type::Slice(slice) => {
                            let elem = (*slice.elem).clone();
                            Some(syn::parse_quote!(Vec<#elem>))
                        }
                        Type::Path(path)
                            if path.path.segments.last().is_some_and(
                                |segment| segment.ident == "str",
                            ) =>
                        {
                            syn::parse_str::<Type>("String").ok()
                        }
                        _ => Some(stripped),
                    }
                }
                "to_string" | "to_lowercase" | "to_uppercase" => {
                    syn::parse_str::<Type>("String").ok()
                }
                "as_str" | "trim" => syn::parse_str::<Type>("&str").ok(),
                "get_or_init" | "get_or_insert_with" | "get_or_insert" => {
                    let stripped = strip_ref_type(&receiver);
                    let Type::Path(path) = &stripped else {
                        return None;
                    };
                    let segment = path.path.segments.last()?;
                    if !matches!(
                        segment.ident.to_string().as_str(),
                        "OnceLock" | "OnceCell"
                    ) {
                        return None;
                    }
                    match &segment.arguments {
                        syn::PathArguments::AngleBracketed(args) => args
                            .args
                            .iter()
                            .find_map(|arg| match arg {
                                GenericArgument::Type(ty) => Some(ty.clone()),
                                _ => None,
                            })
                            .map(|elem| syn::parse_quote!(&#elem)),
                        _ => None,
                    }
                }
                "unwrap_or" | "unwrap_or_default" | "unwrap" => {
                    let stripped = strip_ref_type(&receiver);
                    match &stripped {
                        Type::Path(path) => {
                            path.path.segments.last().and_then(|segment| {
                                match &segment.arguments {
                                    syn::PathArguments::AngleBracketed(
                                        args,
                                    ) => args.args.iter().find_map(|arg| {
                                        match arg {
                                            GenericArgument::Type(ty) => {
                                                Some(ty.clone())
                                            }
                                            _ => None,
                                        }
                                    }),
                                    _ => None,
                                }
                            })
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        Expr::Cast(cast) => Some((*cast.ty).clone()),
        Expr::Binary(binary) => {
            if matches!(
                binary.op,
                syn::BinOp::Eq(_)
                    | syn::BinOp::Ne(_)
                    | syn::BinOp::Lt(_)
                    | syn::BinOp::Le(_)
                    | syn::BinOp::Gt(_)
                    | syn::BinOp::Ge(_)
                    | syn::BinOp::And(_)
                    | syn::BinOp::Or(_)
            ) {
                return syn::parse_str::<Type>("bool").ok();
            }
            let left = infer_syn_type(
                &binary.left,
                scope,
                signatures,
                originals,
                current,
            )?;
            let right = infer_syn_type(
                &binary.right,
                scope,
                signatures,
                originals,
                current,
            )?;
            same_tokens(&left, &right).then_some(left)
        }
        Expr::Unary(unary) => {
            let inner = infer_syn_type(
                &unary.expr,
                scope,
                signatures,
                originals,
                current,
            )?;
            match unary.op {
                syn::UnOp::Deref(_) => Some(match &inner {
                    Type::Reference(reference) => (*reference.elem).clone(),
                    _ => inner,
                }),
                _ => Some(inner),
            }
        }
        Expr::Macro(mac) => {
            if !mac.mac.path.is_ident("vec") {
                return None;
            }
            vec_element_type(
                mac.mac.tokens.clone(),
                scope,
                signatures,
                originals,
                current,
            )
        }
        Expr::Field(field) => {
            let receiver = infer_syn_type(
                &field.base,
                scope,
                signatures,
                originals,
                current,
            )?;
            match &field.member {
                syn::Member::Named(name) => {
                    let stripped = strip_ref_type(&receiver);
                    let Type::Path(path) = &stripped else {
                        return None;
                    };
                    let class = path.path.segments.last()?.ident.to_string();
                    let mut field_ty = signatures
                        .fields
                        .get(&class)
                        .and_then(|fields| fields.get(&name.to_string()))
                        .cloned()?;
                    if let syn::PathArguments::AngleBracketed(args) =
                        &path.path.segments.last()?.arguments
                        && let Some(params) = signatures.type_params.get(&class)
                    {
                        let types: BTreeMap<String, Type> = params
                            .iter()
                            .zip(args.args.iter().filter_map(|arg| match arg {
                                GenericArgument::Type(ty) => Some(ty.clone()),
                                _ => None,
                            }))
                            .map(|(param, ty)| (param.clone(), ty))
                            .collect();
                        if !types.is_empty() {
                            let mut substitute = Substitute {
                                types: &types,
                                consts: &BTreeMap::new(),
                            };
                            substitute.visit_type_mut(&mut field_ty);
                        }
                    }
                    Some(field_ty)
                }
                syn::Member::Unnamed(index) => {
                    match strip_ref_type(&receiver) {
                        Type::Tuple(tuple) => {
                            tuple.elems.into_iter().nth(index.index as usize)
                        }
                        _ => None,
                    }
                }
            }
        }
        Expr::Index(index) => {
            let receiver = infer_syn_type(
                &index.expr,
                scope,
                signatures,
                originals,
                current,
            )?;
            match strip_ref_type(&receiver) {
                Type::Array(array) => Some((*array.elem).clone()),
                Type::Slice(slice) => Some((*slice.elem).clone()),
                Type::Path(path) => {
                    let segment = path.path.segments.last()?;
                    if segment.ident != "Vec" {
                        return None;
                    }
                    match &segment.arguments {
                        syn::PathArguments::AngleBracketed(args) => {
                            args.args.iter().find_map(|arg| match arg {
                                GenericArgument::Type(ty) => Some(ty.clone()),
                                _ => None,
                            })
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        Expr::Block(block) => {
            let block_label = block.label.is_some();
            if block_label {
                None
            } else {
                block_tail_type(
                    &block.block,
                    scope,
                    signatures,
                    originals,
                    current,
                )
            }
        }
        Expr::If(value) => {
            let then_ty = block_tail_type(
                &value.then_branch,
                scope,
                signatures,
                originals,
                current,
            )?;
            let Some((_, else_branch)) = &value.else_branch else {
                return None;
            };
            let else_ty = match else_branch.as_ref() {
                Expr::Block(block) => block_tail_type(
                    &block.block,
                    scope,
                    signatures,
                    originals,
                    current,
                )?,
                other => infer_syn_type(
                    other, scope, signatures, originals, current,
                )?,
            };
            same_tokens(&then_ty, &else_ty).then_some(then_ty)
        }
        _ => None,
    }
}

fn type_from_ty(ty: &Ty) -> Option<Type> {
    match ty {
        Ty::Named(name) => syn::parse_str::<Type>(name).ok(),
        Ty::Str => syn::parse_str::<Type>("&str").ok(),
        Ty::Float => syn::parse_str::<Type>("f64").ok(),
        Ty::Char => syn::parse_str::<Type>("char").ok(),
        Ty::Bool => syn::parse_str::<Type>("bool").ok(),
        Ty::Int => syn::parse_str::<Type>("i32").ok(),
        Ty::Void => syn::parse_str::<Type>("()").ok(),
        Ty::Ref(inner) => {
            let inner = type_from_ty(inner)?;
            Some(syn::parse_quote!(&#inner))
        }
        Ty::Tuple(items) => {
            let items =
                items.iter().map(type_from_ty).collect::<Option<Vec<_>>>()?;
            Some(syn::parse_quote!((#(#items),*)))
        }
        _ => None,
    }
}

struct Substitute<'a> {
    types: &'a BTreeMap<String, Type>,
    consts: &'a BTreeMap<String, Expr>,
}

impl VisitMut for Substitute<'_> {
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if self.consts.is_empty() {
            visit_mut::visit_macro_mut(self, mac);
            return;
        }
        mac.tokens = replace_idents(mac.tokens.clone(), self.consts);
    }

    fn visit_type_mut(&mut self, node: &mut Type) {
        visit_mut::visit_type_mut(self, node);
        if let Type::Path(path) = node
            && let Some(ident) = path.path.get_ident()
            && let Some(replacement) = self.types.get(&ident.to_string())
        {
            *node = replacement.clone();
        }
    }

    fn visit_expr_mut(&mut self, node: &mut Expr) {
        if let Expr::Path(path) = node
            && path.qself.is_none()
            && path.path.segments.len() == 2
            && matches!(
                path.path.segments[1].ident.to_string().as_str(),
                "default" | "clone" | "to_owned" | "to_string"
            )
            && let Some(replacement) =
                self.types.get(&path.path.segments[0].ident.to_string())
            && let Type::Path(replacement_path) = replacement
            && let Some(last) = replacement_path.path.segments.last()
        {
            let name = last.ident.to_string();
            let span = path.path.segments[0].ident.span();
            path.path.segments[0].ident = syn::Ident::new(&name, span);
        }
        if let Expr::Path(path) = node
            && let Some(ident) = path.path.get_ident()
            && let Some(replacement) = self.consts.get(&ident.to_string())
        {
            *node = replacement.clone();
            return;
        }
        visit_mut::visit_expr_mut(self, node);
    }
}

fn ty_class_name_from_ty(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Str => Some("str".to_owned()),
        Ty::Int => Some("i32".to_owned()),
        Ty::Float => Some("f64".to_owned()),
        Ty::Bool => Some("bool".to_owned()),
        Ty::Char => Some("char".to_owned()),
        Ty::Named(name) => Some(name.clone()),
        Ty::Ref(inner) => ty_class_name_from_ty(inner),
        _ => None,
    }
}

fn type_class_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Reference(reference) => type_class_name(&reference.elem),
        Type::Paren(paren) => type_class_name(&paren.elem),
        Type::Group(group) => type_class_name(&group.elem),
        Type::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        _ => None,
    }
}

struct QualifiedUses {
    pairs: BTreeSet<(String, String)>,
}

impl VisitMut for QualifiedUses {
    fn visit_expr_path_mut(&mut self, node: &mut syn::ExprPath) {
        if node.qself.is_none() && node.path.segments.len() == 2 {
            self.pairs.insert((
                node.path.segments[0].ident.to_string(),
                node.path.segments[1].ident.to_string(),
            ));
        }
        visit_mut::visit_expr_path_mut(self, node);
    }
}

fn dispatch_file(
    file: &mut File,
    method_defs: &BTreeMap<(String, String), MethodDef>,
    signatures: &Signatures,
    traits: &Traits,
    report: &mut LoweringReport,
) -> Result<(), Error> {
    for item in &mut file.items {
        let Item::Fn(function) = item else {
            continue;
        };
        if !function.sig.generics.params.is_empty() {
            continue;
        }
        let scope = types::locals(&function.sig, &function.block, signatures);
        let syn_scope = syn_locals(&function.sig);
        let mut dispatcher = Dispatch {
            scope: &scope,
            syn_scope,
            signatures,
            method_defs,
            traits,
            report,
            error: None,
        };
        dispatcher.visit_block_mut(&mut function.block);
        if let Some(error) = dispatcher.error.take() {
            return Err(error);
        }
    }
    Ok(())
}

struct Dispatch<'a> {
    scope: &'a HashMap<String, Ty>,
    syn_scope: BTreeMap<String, Type>,
    signatures: &'a Signatures,
    method_defs: &'a BTreeMap<(String, String), MethodDef>,
    traits: &'a Traits,
    report: &'a mut LoweringReport,
    error: Option<Error>,
}

impl Dispatch<'_> {
    fn rewrite_qualified_call(&mut self, node: &mut Expr) {
        let Expr::Call(call) = node else {
            return;
        };
        let Expr::Path(path) = call.func.as_ref() else {
            return;
        };
        if path.qself.is_some() || path.path.segments.len() != 2 {
            return;
        }
        let head = path.path.segments[0].ident.to_string();
        let assoc = path.path.segments[1].ident.to_string();
        let (trait_name, method) = match (head.as_str(), assoc.as_str()) {
            ("Clone", "clone") => ("Clone", "clone"),
            ("ToOwned", "to_owned") => ("ToOwned", "to_owned"),
            ("ToString", "to_string") => ("ToString", "to_string"),
            _ => return,
        };
        let span = path.path.segments[1].ident.span();
        if call.args.len() != 1 {
            self.error.get_or_insert(Error::at(
                span,
                format!("unresolved name `{head}::{assoc}` in typed frontend"),
            ));
            return;
        }
        let receiver = call.args[0].clone();
        let inferred = types::infer(&receiver, self.scope, self.signatures);
        let class = ty_class_name_from_ty(&inferred);
        if !class
            .as_deref()
            .is_some_and(|class| self.traits.proven(class, trait_name))
        {
            self.error.get_or_insert(Error::at(
                span,
                format!(
                    "unresolved name `{head}::{assoc}` in typed frontend: no proven `{trait_name}` impl for `{}`",
                    class.as_deref().unwrap_or("?")
                ),
            ));
            return;
        }
        let method_ident = syn::Ident::new(method, span);
        *node = syn::parse_quote!(#receiver.#method_ident());
    }

    fn rewrite_trait_fn_value(&mut self, call: &mut syn::ExprMethodCall) {
        let index = match call.method.to_string().as_str() {
            "map" | "and_then" | "filter_map" => 0,
            "map_or_else" => 1,
            _ => return,
        };
        let Some(argument) = call.args.get(index) else {
            return;
        };
        let Expr::Path(path) = argument else {
            return;
        };
        if path.qself.is_some() || path.path.segments.len() != 2 {
            return;
        }
        let head = path.path.segments[0].ident.to_string();
        let assoc = path.path.segments[1].ident.to_string();
        let (trait_name, method) = match (head.as_str(), assoc.as_str()) {
            ("Clone", "clone") => ("Clone", "clone"),
            ("ToOwned", "to_owned") => ("ToOwned", "to_owned"),
            ("ToString", "to_string") => ("ToString", "to_string"),
            _ => return,
        };
        let span = path.path.segments[1].ident.span();
        let fallback = if index == 1 { call.args.first() } else { None };
        let element = self.element_class(&call.receiver, fallback);
        if !element
            .as_deref()
            .is_some_and(|class| self.traits.proven(class, trait_name))
        {
            self.error.get_or_insert(Error::at(
                span,
                format!(
                    "unresolved name `{head}::{assoc}` in typed frontend: no proven `{trait_name}` impl for the element type"
                ),
            ));
            return;
        }
        let mut taken = BTreeSet::new();
        collect_idents(&call.to_token_stream(), &mut taken);
        let param = {
            let mut candidate = "__trait_value".to_owned();
            let mut ordinal: usize = 0;
            while taken.contains(&candidate) {
                ordinal = ordinal.saturating_add(1);
                candidate = format!("__trait_value_{ordinal}");
            }
            candidate
        };
        let param_ident = syn::Ident::new(&param, span);
        let method_ident = syn::Ident::new(method, span);
        let closure: Expr =
            syn::parse_quote!(|#param_ident| #param_ident.#method_ident());
        call.args[index] = closure;
    }

    fn element_class(
        &self,
        receiver: &Expr,
        fallback: Option<&Expr>,
    ) -> Option<String> {
        fn restricted(ty: &Ty) -> Option<String> {
            match ty {
                Ty::Str => Some("str".to_owned()),
                Ty::Named(name) if name == "String" => Some(name.clone()),
                Ty::Ref(inner) => restricted(inner),
                _ => None,
            }
        }
        let stripped = strip_reference(receiver);
        if let Expr::MethodCall(call) = &stripped
            && matches!(
                call.method.to_string().as_str(),
                "as_str" | "split_whitespace" | "split" | "lines"
            )
        {
            return Some("str".to_owned());
        }
        if let Some(class) =
            restricted(&types::infer(receiver, self.scope, self.signatures))
        {
            return Some(class);
        }
        if let Some(Expr::Closure(closure)) = fallback
            && let Some(class) = restricted(&types::infer(
                &closure.body,
                self.scope,
                self.signatures,
            ))
        {
            return Some(class);
        }
        self.element_class_syn(receiver)
    }

    fn element_class_syn(&self, receiver: &Expr) -> Option<String> {
        fn element_of(ty: &Type, pick: &str) -> Option<Type> {
            match strip_ref_type(ty) {
                Type::Path(path) => {
                    let segment = path.path.segments.last()?;
                    let syn::PathArguments::AngleBracketed(args) =
                        &segment.arguments
                    else {
                        return None;
                    };
                    let types: Vec<Type> = args
                        .args
                        .iter()
                        .filter_map(|arg| match arg {
                            GenericArgument::Type(ty) => Some(ty.clone()),
                            _ => None,
                        })
                        .collect();
                    match pick {
                        "values" => types.get(1).cloned(),
                        "get" => {
                            types.get(usize::from(types.len() >= 2)).cloned()
                        }
                        "iter" if types.len() == 1 => types.into_iter().next(),
                        "iter" => None,
                        _ => types.into_iter().next(),
                    }
                }
                Type::Slice(slice) if !pick.is_empty() => {
                    Some((*slice.elem).clone())
                }
                Type::Array(array) if !pick.is_empty() => {
                    Some((*array.elem).clone())
                }
                _ => None,
            }
        }
        let empty: BTreeMap<String, syn::ItemFn> = BTreeMap::new();
        let mut current = strip_reference(receiver);
        let mut pick = "";
        loop {
            match &current {
                Expr::MethodCall(call)
                    if matches!(
                        call.method.to_string().as_str(),
                        "iter" | "cloned" | "values" | "keys" | "get"
                    ) =>
                {
                    pick = match call.method.to_string().as_str() {
                        "values" => "values",
                        "get" => "get",
                        "keys" => "keys",
                        _ => "iter",
                    };
                    current = strip_reference(&call.receiver);
                    if pick != "iter" {
                        break;
                    }
                }
                _ => break,
            }
        }
        let base_ty = infer_syn_type(
            &current,
            &self.syn_scope,
            self.signatures,
            &empty,
            &empty,
        )?;
        let element = element_of(&base_ty, pick)?;
        type_class_name(&element)
    }

    fn dispatch(&mut self, call: &syn::ExprMethodCall) -> Option<Expr> {
        let name = call.method.to_string();
        if !self.traits.is_method(&name) {
            return None;
        }
        let receiver =
            types::infer(&call.receiver, self.scope, self.signatures);
        let class = receiver.base().map(ToOwned::to_owned)?;
        let Some(def) = self.method_defs.get(&(class.clone(), name.clone()))
        else {
            self.error.get_or_insert(Error::at(
                call.method.span(),
                format!("no impl of `{name}` for `{class}`"),
            ));
            return None;
        };
        if def.params.len() != call.args.len() {
            self.error.get_or_insert(Error::at(
                call.method.span(),
                format!(
                    "`{name}` takes {} arguments, got {}",
                    def.params.len(),
                    call.args.len()
                ),
            ));
            return None;
        }
        let mut finder = ReturnFinder { found: false };
        let mut body = def.body.clone();
        finder.visit_block_mut(&mut body);
        if finder.found {
            self.error.get_or_insert(Error::at(
                call.method.span(),
                "trait methods with `return` are not inlined by the typed frontend",
            ));
            return None;
        }
        let mut taken = BTreeSet::new();
        collect_idents(&call.receiver.to_token_stream(), &mut taken);
        for argument in &call.args {
            collect_idents(&argument.to_token_stream(), &mut taken);
        }
        collect_idents(&def.body.to_token_stream(), &mut taken);
        let mut ordinal = self.report.dispatches.len();
        let self_name = loop {
            let candidate = format!("__self_{ordinal}");
            if !taken.contains(&candidate) {
                break candidate;
            }
            ordinal = ordinal.saturating_add(1);
        };
        let mut body = def.body.clone();
        let mut replace = ReplaceSelf {
            from: "self".to_owned(),
            to: self_name.clone(),
        };
        replace.visit_block_mut(&mut body);
        let receiver = strip_reference(&call.receiver);
        let mut statements = Vec::with_capacity(
            body.stmts
                .len()
                .saturating_add(def.params.len().saturating_add(1)),
        );
        statements.push(local(&self_name, receiver, call.method.span()));
        let mut staged = Vec::with_capacity(def.params.len());
        for (param, argument) in def.params.iter().zip(&call.args) {
            let mut ordinal = staged.len();
            let slot = loop {
                let candidate = format!("{self_name}_arg_{ordinal}");
                if !taken.contains(&candidate) {
                    break candidate;
                }
                ordinal = ordinal.saturating_add(1);
            };
            taken.insert(slot.clone());
            statements.push(local(&slot, argument.clone(), call.method.span()));
            staged.push((param.clone(), slot));
        }
        for (param, slot) in staged {
            let ident = syn::Ident::new(&slot, call.method.span());
            statements.push(local(
                &param,
                syn::parse_quote!(#ident),
                call.method.span(),
            ));
        }
        statements.extend(body.stmts);
        self.report.dispatches.push(format!("{class}::{name}"));
        Some(Expr::Block(syn::ExprBlock {
            attrs: Vec::new(),
            label: None,
            block: syn::Block {
                brace_token: Default::default(),
                stmts: statements,
            },
        }))
    }
}

fn replace_ident(
    stream: proc_macro2::TokenStream,
    from: &str,
    to: &str,
) -> proc_macro2::TokenStream {
    stream
        .into_iter()
        .map(|token| match token {
            proc_macro2::TokenTree::Ident(ident) if ident == from => {
                proc_macro2::TokenTree::Ident(proc_macro2::Ident::new(
                    to,
                    ident.span(),
                ))
            }
            proc_macro2::TokenTree::Group(group) => {
                let inner = replace_ident(group.stream(), from, to);
                let mut next =
                    proc_macro2::Group::new(group.delimiter(), inner);
                next.set_span(group.span());
                proc_macro2::TokenTree::Group(next)
            }
            other => other,
        })
        .collect()
}

fn replace_idents(
    stream: proc_macro2::TokenStream,
    values: &BTreeMap<String, Expr>,
) -> proc_macro2::TokenStream {
    stream
        .into_iter()
        .map(|token| match token {
            proc_macro2::TokenTree::Ident(ident) => {
                match values.get(&ident.to_string()) {
                    Some(value) => {
                        proc_macro2::TokenTree::Group(proc_macro2::Group::new(
                            proc_macro2::Delimiter::None,
                            value.to_token_stream(),
                        ))
                    }
                    None => proc_macro2::TokenTree::Ident(ident),
                }
            }
            proc_macro2::TokenTree::Group(group) => {
                let inner = replace_idents(group.stream(), values);
                let mut next =
                    proc_macro2::Group::new(group.delimiter(), inner);
                next.set_span(group.span());
                proc_macro2::TokenTree::Group(next)
            }
            other => other,
        })
        .collect()
}

fn collect_idents(
    stream: &proc_macro2::TokenStream,
    out: &mut BTreeSet<String>,
) {
    for token in stream.clone() {
        match token {
            proc_macro2::TokenTree::Ident(ident) => {
                out.insert(ident.to_string());
            }
            proc_macro2::TokenTree::Group(group) => {
                collect_idents(&group.stream(), out);
            }
            _ => {}
        }
    }
}

fn local(name: &str, expression: Expr, span: proc_macro2::Span) -> Stmt {
    Stmt::Local(syn::Local {
        attrs: Vec::new(),
        let_token: Default::default(),
        modifiers: Default::default(),
        pat: Pat::Ident(syn::PatIdent {
            attrs: Vec::new(),
            by_ref: None,
            mutability: None,
            ident: syn::Ident::new(name, span),
            subpat: None,
        }),
        init: Some(syn::LocalInit {
            eq_token: Default::default(),
            expr: Box::new(expression),
            diverge: None,
        }),
        semi_token: Default::default(),
    })
}

impl VisitMut for Dispatch<'_> {
    fn visit_expr_mut(&mut self, node: &mut Expr) {
        visit_mut::visit_expr_mut(self, node);
        self.rewrite_qualified_call(node);
        let Expr::MethodCall(call) = node else {
            return;
        };
        self.rewrite_trait_fn_value(call);
        if let Some(replacement) = self.dispatch(call) {
            *node = replacement;
        }
    }

    fn visit_block_mut(&mut self, node: &mut syn::Block) {
        let saved_scope = self.syn_scope.clone();
        visit_mut::visit_block_mut(self, node);
        self.syn_scope = saved_scope;
    }

    fn visit_local_mut(&mut self, node: &mut syn::Local) {
        for attr in &mut node.attrs {
            self.visit_attribute_mut(attr);
        }
        if let Some(init) = &mut node.init {
            self.visit_expr_mut(&mut init.expr);
            if let Some((_, diverge)) = &mut init.diverge {
                self.visit_expr_mut(diverge);
            }
        }
        self.visit_pat_mut(&mut node.pat);
        let (pattern, annotation) = match &node.pat {
            Pat::Type(typed) => (typed.pat.as_ref(), Some(typed.ty.as_ref())),
            other => (other, None),
        };
        if let Pat::Ident(ident) = pattern {
            let name = ident.ident.to_string();
            let ty = annotation.cloned().or_else(|| {
                node.init.as_ref().and_then(|init| {
                    let empty: BTreeMap<String, syn::ItemFn> = BTreeMap::new();
                    infer_syn_type(
                        &init.expr,
                        &self.syn_scope,
                        self.signatures,
                        &empty,
                        &empty,
                    )
                })
            });
            match ty {
                Some(ty) => {
                    self.syn_scope.insert(name, ty);
                }
                None => {
                    self.syn_scope.remove(&name);
                }
            }
        } else {
            let mut names = Vec::new();
            pattern_names(pattern, &mut names);
            for name in names {
                self.syn_scope.remove(&name);
            }
        }
    }

    fn visit_pat_mut(&mut self, node: &mut Pat) {
        visit_mut::visit_pat_mut(self, node);
        let mut names = Vec::new();
        pattern_names(node, &mut names);
        for name in names {
            self.syn_scope.remove(&name);
        }
    }

    fn visit_arm_mut(&mut self, node: &mut syn::Arm) {
        let saved_scope = self.syn_scope.clone();
        visit_mut::visit_arm_mut(self, node);
        self.syn_scope = saved_scope;
    }

    fn visit_expr_for_loop_mut(&mut self, node: &mut syn::ExprForLoop) {
        let saved_scope = self.syn_scope.clone();
        visit_mut::visit_expr_for_loop_mut(self, node);
        self.syn_scope = saved_scope;
    }

    fn visit_expr_closure_mut(&mut self, node: &mut syn::ExprClosure) {
        let saved_scope = self.syn_scope.clone();
        visit_mut::visit_expr_closure_mut(self, node);
        self.syn_scope = saved_scope;
    }

    fn visit_expr_if_mut(&mut self, node: &mut syn::ExprIf) {
        let saved_scope = self.syn_scope.clone();
        visit_mut::visit_expr_if_mut(self, node);
        self.syn_scope = saved_scope;
    }

    fn visit_expr_while_mut(&mut self, node: &mut syn::ExprWhile) {
        let saved_scope = self.syn_scope.clone();
        visit_mut::visit_expr_while_mut(self, node);
        self.syn_scope = saved_scope;
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if super::visit_vec_elements(self, mac) {
            return;
        }
        visit_mut::visit_macro_mut(self, mac);
    }
}

struct ReturnFinder {
    found: bool,
}

impl VisitMut for ReturnFinder {
    fn visit_expr_return_mut(&mut self, _node: &mut syn::ExprReturn) {
        self.found = true;
    }
}

struct ReplaceSelf {
    from: String,
    to: String,
}

impl VisitMut for ReplaceSelf {
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        mac.tokens = replace_ident(mac.tokens.clone(), &self.from, &self.to);
    }

    fn visit_expr_path_mut(&mut self, node: &mut syn::ExprPath) {
        if node
            .path
            .get_ident()
            .is_some_and(|ident| ident == self.from.as_str())
        {
            let span = node.path.span();
            node.path = syn::Path::from(syn::Ident::new(&self.to, span));
            return;
        }
        visit_mut::visit_expr_path_mut(self, node);
    }
}

fn strip_reference(expr: &Expr) -> Expr {
    match expr {
        Expr::Reference(reference) => (*reference.expr).clone(),
        Expr::Paren(paren) => strip_reference(&paren.expr),
        Expr::Group(group) => strip_reference(&group.expr),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lowered(text: &str) -> (LoweringReport, String) {
        let mut file = syn::parse_file(text).expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let traits = Traits::new(std::slice::from_ref(&file));
        let report = lower(std::slice::from_mut(&mut file), &env, &traits)
            .expect("lower");
        (report, quote::quote!(#file).to_string())
    }

    fn lowered_err(text: &str) -> crate::Error {
        let mut file = syn::parse_file(text).expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let traits = Traits::new(std::slice::from_ref(&file));
        lower(std::slice::from_mut(&mut file), &env, &traits)
            .expect_err("lower fails")
    }
    #[test]
    fn specializes_a_generic_call_from_its_argument() {
        let (report, source) = lowered(
            "fn twice<T: Clone>(value: T) -> (T, T) { (value.clone(), value) } fn main() { let a = twice(1i32); let _ = a; }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("__mono_twice_1"), "{source}");
    }

    #[test]
    fn dispatches_a_trait_method_by_receiver_type() {
        let (report, source) = lowered(
            "trait Label { fn label(&self) -> &'static str; } struct A; struct B; impl Label for A { fn label(&self) -> &'static str { \"a\" } } impl Label for B { fn label(&self) -> &'static str { \"b\" } } fn main() { let a = A; let b = B; let _ = a.label(); let _ = b.label(); }",
        );
        assert_eq!(report.dispatches.len(), 2, "{report:?}");
        assert!(source.contains("let __self_0 = a ; \"a\""), "{source}");
        assert!(source.contains("let __self_1 = b ; \"b\""), "{source}");
    }
    #[test]
    fn binds_trait_method_arguments_in_the_inlined_body() {
        let (_, source) = lowered(
            "trait Add { fn add(&self, b: i32) -> i32; } struct A; impl Add for A { fn add(&self, b: i32) -> i32 { b + 1 } } fn main() { let a = A; let _ = a.add(2); }",
        );
        assert!(source.contains("__self_0_arg_0 = 2"), "{source}");
        assert!(source.contains("let b = __self_0_arg_0"), "{source}");
        assert!(source.contains("b + 1"), "{source}");
    }

    #[test]
    fn rejects_differing_duplicate_generic_function_names_in_one_file() {
        let mut files = vec![syn::parse_file(
            "fn wrap<T>(value: T) -> T { value } fn wrap<T>(value: T) -> T { let _ = value; value }",
        )
        .expect("one file")];
        let env = ConstEnv::new(&files).expect("env");
        let traits = Traits::new(&files);
        let error = lower(&mut files, &env, &traits).expect_err("duplicate");
        assert!(error.message.contains("more than once"), "{error:?}");
    }

    #[test]
    fn specializes_a_call_with_an_explicit_const_argument() {
        let (report, source) = lowered(
            "fn size<const N: usize>() -> usize { N } fn main() { let _ = size::<3>(); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("__mono_size_1 ()"), "{source}");
    }

    #[test]
    fn keeps_an_ordinary_method_when_a_trait_shares_its_name() {
        let (report, _source) = lowered(
            "trait Trim { fn trim(&self) -> &str; } fn main() { let _ = \" x \".trim(); }",
        );
        assert!(report.dispatches.is_empty(), "{report:?}");
    }

    #[test]
    fn receiver_bindings_do_not_capture_caller_locals() {
        let (_, source) = lowered(
            "trait Add { fn add(&self, b: i32) -> i32; } struct A; impl Add for A { fn add(&self, b: i32) -> i32 { b } } fn main() { let __self_0 = 2; let a = A; let _ = a.add(__self_0); }",
        );
        assert!(source.contains("__self_1"), "{source}");
    }

    #[test]
    fn a_recursive_instance_is_generated_once() {
        let (report, _source) = lowered(
            "fn step<T>(value: T) -> i32 { if true { 0 } else { step(1i32) } } fn main() { let _ = step(2i32); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
    }

    #[test]
    fn a_trait_name_on_an_unimplemented_type_fails_closed() {
        let error = lowered_err(
            "trait Len { fn len(&self) -> usize; } struct A; fn main() { let a = A; let _ = a.len(); }",
        );
        assert!(error.message.contains("no impl of `len`"), "{error:?}");
    }

    #[test]
    fn const_parameters_substitute_inside_macro_arguments() {
        let (_, source) = lowered(
            "fn pick<const N: usize>() -> Vec<usize> { vec![N] } fn main() { let _ = pick::<3>(); }",
        );
        assert!(source.contains("vec ! [3]"), "{source}");
    }

    #[test]
    fn self_is_replaced_inside_macro_arguments() {
        let (_, source) = lowered(
            "trait Show { fn show(&self) -> String; } struct A { name: String } impl Show for A { fn show(&self) -> String { format!(\"{}\", self.name) } } fn main() { let a = A { name: String::new() }; let _ = a.show(); }",
        );
        assert!(
            source.contains(
                "let __self_0 = a ; format ! (\"{}\" , __self_0 . name)"
            ),
            "{source}"
        );
    }

    #[test]
    fn infers_a_generic_parameter_through_a_reference() {
        let (report, source) = lowered(
            "fn id<T>(value: &T) -> &T { value } fn main() { let a = 1i32; let _ = id(&a); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("__mono_id_1"), "{source}");
    }
    #[test]
    fn keeps_identical_generic_definitions_per_file() {
        let mut files = vec![
            syn::parse_file(
                "fn wrap<T>(value: T) -> T { value } fn main() { let _ = wrap(1i32); }",
            )
            .expect("first"),
            syn::parse_file("fn wrap<T>(value: T) -> T { value }").expect("second"),
        ];
        let env = ConstEnv::new(&files).expect("env");
        let traits = Traits::new(&files);
        let report = lower(&mut files, &env, &traits).expect("lower");
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        let source = files
            .iter()
            .map(|file| quote::quote!(#file).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(source.matches("fn wrap < T >").count(), 2, "{source}");
        assert!(source.contains("__mono_wrap_1"), "{source}");
    }
    #[test]
    fn specializes_a_type_parameter_nested_in_a_container() {
        let (report, source) = lowered(
            "fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let a: Vec<i32> = Vec::new(); let _ = head(a); let b: Vec<String> = Vec::new(); let _ = head(b); }",
        );
        assert_eq!(report.specializations.len(), 2, "{report:?}");
        assert!(source.contains("__mono_head_1"), "{source}");
        assert!(source.contains("__mono_head_2"), "{source}");
        assert!(source.contains("Vec < i32 >"), "{source}");
        assert!(source.contains("Vec < String >"), "{source}");
    }
    #[test]
    fn infers_a_const_parameter_from_an_array_argument() {
        let (report, source) = lowered(
            "fn total<const N: usize>(values: &[i32; N]) -> usize { N } fn main() { let _ = total(&[1i32, 2, 3]); let b: [i32; 2] = [1, 2]; let _ = total(&b); }",
        );
        assert_eq!(report.specializations.len(), 2, "{report:?}");
        assert!(source.contains("[i32 ; 3]"), "{source}");
        assert!(source.contains("[i32 ; 2]"), "{source}");
        assert!(source.contains("-> usize { 3 }"), "{source}");
        assert!(source.contains("-> usize { 2 }"), "{source}");
    }
    #[test]
    fn uses_a_declared_default_for_an_omitted_parameter() {
        let (report, source) = lowered(
            "fn make<T = i32>() -> usize { 1 } fn size<const N: usize = 4>() -> usize { N } fn main() { let _ = make(); let _ = size(); }",
        );
        assert_eq!(report.specializations.len(), 2, "{report:?}");
        assert!(source.contains("__mono_make_1"), "{source}");
        assert!(source.contains("-> usize { 4 }"), "{source}");
    }
    #[test]
    fn still_rejects_a_type_parameter_no_call_site_proves() {
        let error = lowered_err(
            "fn make<T>() -> usize { 1 } fn main() { let _ = make(); }",
        );
        assert!(
            error.message.contains("cannot prove type parameter `T`"),
            "{error:?}"
        );
        assert!(error.line > 0, "{error:?}");
    }
    #[test]
    fn still_rejects_a_const_parameter_no_call_site_proves() {
        let error = lowered_err(
            "fn size<const N: usize>() -> usize { N } fn main() { let _ = size(); }",
        );
        assert!(error.message.contains("const parameter `N`"), "{error:?}");
        assert!(error.line > 0, "{error:?}");
    }
    #[test]
    fn shadowed_locals_specialize_by_their_current_binding() {
        let (report, source) = lowered(
            "fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let v: Vec<i32> = Vec::new(); let _ = head(v); let v: Vec<String> = Vec::new(); let _ = head(v); }",
        );
        assert_eq!(report.specializations.len(), 2, "{report:?}");
        assert!(source.contains("Vec < i32 >"), "{source}");
        assert!(source.contains("Vec < String >"), "{source}");
    }
    #[test]
    fn a_generic_clone_call_lowers_through_its_specialization() {
        let (report, source) = lowered(
            "fn dup<T: Clone>(v: &T) -> usize { let _ = Clone::clone(v); 1 } fn main() { let _ = dup(&1i32); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("__mono_dup_1"), "{source}");
        assert!(source.contains("v . clone ()"), "{source}");
    }

    #[test]
    fn a_generic_clone_call_without_a_proven_impl_fails_closed() {
        let error = lowered_err(
            "struct W; fn dup<T: Clone>(v: &T) -> usize { let _ = Clone::clone(v); 1 } fn main() { let w = W; let _ = dup(&w); }",
        );
        assert!(error.message.contains("Clone"), "{error:?}");
        assert!(error.line > 0, "{error:?}");
    }

    #[test]
    fn a_generic_fn_value_clone_lowers_through_its_specialization() {
        let (report, source) = lowered(
            "fn first<T>(values: &Vec<T>) -> usize { values.iter().map(Clone::clone).count() } fn main() { let _ = first(&vec![1i32]); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("__trait_value"), "{source}");
    }

    #[test]
    fn a_derived_clone_element_map_lowers_from_an_annotation() {
        let (_, source) = lowered(
            "#[derive(Clone)] struct Widget { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; let _ = widgets.iter().map(Clone::clone).count(); }",
        );
        assert!(source.contains("__trait_value"), "{source}");
    }

    #[test]
    fn a_display_impl_proves_to_string() {
        let (_, source) = lowered(
            "struct W; impl core::fmt::Display for W { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { Ok(()) } } fn main() { let w = W; let _ = ToString::to_string(&w); }",
        );
        assert!(source.contains("to_string"), "{source}");
    }
    #[test]
    fn a_map_or_else_fallback_does_not_hide_a_custom_element() {
        let (_, source) = lowered(
            "#[derive(Clone)] struct Widget { label: String } fn main() { let maybe: Option<Widget> = Some(Widget { label: String::new() }); let _ = maybe.map_or_else(|| Widget { label: \"d\".to_string() }, Clone::clone); }",
        );
        assert!(source.contains("__trait_value"), "{source}");
    }

    #[test]
    fn a_vec_get_element_map_lowers() {
        let (_, source) = lowered(
            "#[derive(Clone)] struct Widget { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; let _ = widgets.get(0).map(Clone::clone); }",
        );
        assert!(source.contains("__trait_value"), "{source}");
    }

    #[test]
    fn an_iter_cloned_element_map_lowers() {
        let (_, source) = lowered(
            "#[derive(Clone)] struct Widget { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; let _ = widgets.iter().cloned().map(Clone::clone).count(); }",
        );
        assert!(source.contains("__trait_value"), "{source}");
    }

    #[test]
    fn a_shadowed_annotation_does_not_prove_the_outer_element() {
        let error = lowered_err(
            "#[derive(Clone)] struct Widget { label: String } struct NoClone { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; { let widgets: Vec<NoClone> = vec![NoClone { label: String::new() }]; let _ = widgets.iter().map(Clone::clone).count(); } }",
        );
        assert!(error.message.contains("Clone::clone"), "{error:?}");
        assert!(error.line > 0, "{error:?}");
    }
    #[test]
    fn a_default_does_not_cover_an_unproven_argument() {
        let error = lowered_err(
            "struct Wrapper<T> { value: T } fn pick<T = i32>(wrapper: Wrapper<T>) -> usize { 1 } fn main() { let w: Wrapper<String> = Wrapper { value: String::new() }; let _ = pick(w.value); }",
        );
        assert!(error.message.contains("cannot prove"), "{error:?}");
    }
    #[test]
    fn to_owned_proves_string_not_str() {
        let (report, source) = lowered(
            "fn take<T>(value: T) -> usize { 1 } fn main() { let _ = take(\"x\".to_owned()); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("(value : String)"), "{source}");
    }
    #[test]
    fn an_explicit_type_wins_over_conflicting_inferred_arguments() {
        let (report, source) = lowered(
            "fn pick<T>(a: T, b: T) -> usize { 1 } fn main() { let _ = pick::<i64>(1, 2i64); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("(a : i64 , b : i64)"), "{source}");
    }
    #[test]
    fn a_chained_generic_call_proves_the_outer_specialization() {
        let (report, source) = lowered(
            "fn wrap<T>(value: T) -> T { value } fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let _ = head(vec![wrap(1i32)]); }",
        );
        assert_eq!(report.specializations.len(), 2, "{report:?}");
        assert!(source.contains("__mono_wrap_1"), "{source}");
        assert!(source.contains("Vec < i32 >"), "{source}");
    }
    #[test]
    fn a_shadowed_unproven_binding_stays_fail_closed() {
        let error = lowered_err(
            "fn take<T>(value: T) -> usize { 1 } fn main() { let x: i32 = 1; let x = unknown_call(); let _ = take(x); let x: String = String::new(); let _ = x; }",
        );
        assert!(
            error.message.contains("cannot prove type parameter `T`"),
            "{error:?}"
        );
    }
    #[test]
    fn a_match_binder_does_not_inherit_the_outer_binding() {
        let error = lowered_err(
            "fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let v: Vec<String> = Vec::new(); let _ = match Some(1i32) { Some(v) => head(v), None => 0 }; }",
        );
        assert!(error.message.contains("cannot prove"), "{error:?}");
    }
    #[test]
    fn an_uppercase_binder_does_not_prove_its_name_as_a_type() {
        let error = lowered_err(
            "fn take<T>(value: T) -> usize { 1 } fn main() { let Value: String = String::new(); let _ = match Some(1i32) { Some(Value) => take(Value), None => 0 }; let _ = Value; }",
        );
        assert!(error.message.contains("cannot prove"), "{error:?}");
    }
    #[test]
    fn an_intermediate_let_does_not_launder_a_blocked_binder() {
        let error = lowered_err(
            "fn take<T>(value: T) -> usize { 1 } fn main() { let Value: String = String::new(); let _ = match Some(1i32) { Some(Value) => { let z = Value; take(z) }, None => 0 }; let _ = Value; }",
        );
        assert!(error.message.contains("cannot prove"), "{error:?}");
    }
    #[test]
    fn specializes_a_lock_from_a_static_mutex_type() {
        let (report, source) = lowered(
            "struct State; static STATE: Mutex<State> = Mutex::new(State); fn lock<T>(mutex: &Mutex<T>) -> usize { 1 } fn main() { let _ = lock(&STATE); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("__mono_lock_1"), "{source}");
        assert!(source.contains("Mutex < State >"), "{source}");
    }

    #[test]
    fn specializes_a_lock_from_a_get_or_init_argument() {
        let (report, source) = lowered(
            "struct State; static SLOT: OnceLock<Mutex<State>> = OnceLock::new(); fn lock<T>(mutex: &Mutex<T>) -> usize { 1 } fn main() { let _ = lock(SLOT.get_or_init(|| Mutex::new(State))); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("Mutex < State >"), "{source}");
    }

    #[test]
    fn specializes_a_lock_from_a_struct_field() {
        let (report, source) = lowered(
            "struct Holder { history: Mutex<i32> } fn lock<T>(mutex: &Mutex<T>) -> usize { 1 } fn main() { let holder = Holder { history: Mutex::new(1) }; let _ = lock(&holder.history); }",
        );
        assert_eq!(report.specializations.len(), 1, "{report:?}");
        assert!(source.contains("(mutex : & Mutex < i32 >)"), "{source}");
    }

    #[test]
    fn differing_duplicates_in_different_files_each_specialize_in_their_file() {
        let mut files = vec![
            syn::parse_file(
                "fn wrap<T>(value: T) -> T { value } fn main() { let _ = wrap(1i32); }",
            )
            .expect("first"),
            syn::parse_file(
                "fn wrap<T>(value: T) -> T { let _ = value; value } fn other() { let _ = wrap(\"x\"); }",
            )
            .expect("second"),
        ];
        let env = ConstEnv::new(&files).expect("env");
        let traits = Traits::new(&files);
        let report = lower(&mut files, &env, &traits).expect("lower");
        assert_eq!(report.specializations.len(), 2, "{report:?}");
    }

    #[test]
    fn differing_duplicates_in_one_file_stay_rejected() {
        let error = lowered_err(
            "fn state() -> i32 { 1 } fn state() -> i32 { 2 } fn main() { let _ = state(); }",
        );
        assert!(error.message.contains("more than once"), "{error:?}");
    }
    #[test]
    fn a_map_iter_element_map_fails_closed() {
        let error = lowered_err(
            "struct NoClone { label: String } fn main() { let entries: HashMap<String, NoClone> = HashMap::new(); let _ = entries.iter().map(Clone::clone).count(); }",
        );
        assert!(error.message.contains("Clone::clone"), "{error:?}");
        assert!(error.line > 0, "{error:?}");
    }
}
