use super::*;

impl Dispatch<'_> {
    pub(crate) fn rewrite_qualified_call(&mut self, node: &mut Expr) {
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

    pub(crate) fn rewrite_trait_fn_value(
        &mut self,
        call: &mut syn::ExprMethodCall,
    ) {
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

    pub(crate) fn element_class(
        &self,
        receiver: &Expr,
        fallback: Option<&Expr>,
    ) -> Option<String> {
        pub(crate) fn restricted(ty: &Ty) -> Option<String> {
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

    pub(crate) fn element_class_syn(&self, receiver: &Expr) -> Option<String> {
        pub(crate) fn element_of(ty: &Type, pick: &str) -> Option<Type> {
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

    pub(crate) fn dispatch(
        &mut self,
        call: &syn::ExprMethodCall,
    ) -> Option<Expr> {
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
