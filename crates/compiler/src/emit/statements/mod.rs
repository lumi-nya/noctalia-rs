use super::*;
use syn::visit::Visit as _;
impl Runtime {
    pub(crate) fn let_else_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        pattern: &Pat,
        init: &Expr,
        diverge: &Expr,
    ) -> Result<(), Error> {
        let (text, ty) = Runtime::expr(emitter_ref, init)?;
        let value = Runtime::temp(emitter_ref);
        let error = if ty.result {
            let error = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {value}, {error} = {text}"),
            );
            Some(error)
        } else {
            Runtime::line(emitter_ref, &format!("local {value} = {text}"));
            None
        };
        let (condition, bindings) = Runtime::pattern_match(
            emitter_ref,
            &value,
            pattern,
            error.as_deref(),
        )?;
        Runtime::line(emitter_ref, &format!("if not ({condition}) then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::expr_stmt(emitter_ref, diverge)?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        for (name, text) in bindings {
            let binding = Runtime::binding_ty(emitter_ref, pattern, &name, ty);
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
            Runtime::push(emitter_ref, &name, binding);
            Runtime::clear_place_alias(emitter_ref, &name);
        }
        if pattern_is_some(pattern) {
            Runtime::mark_present_expr(emitter_ref, init);
        }
        Ok(())
    }

    pub(crate) fn contains_err_call_rt(expr: &Expr) -> bool {
        struct Finder {
            found: bool,
        }
        impl<'emitterst> syn::visit::Visit<'emitterst> for Finder {
            fn visit_expr_call(&mut self, call: &'emitterst syn::ExprCall) {
                if is_err_call(call) {
                    self.found = true;
                }
                syn::visit::visit_expr_call(self, call);
            }
        }
        let mut finder = Finder { found: false };
        finder.visit_expr(expr);
        finder.found
    }

    pub(crate) fn ok_tail_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &Punctuated<Expr, Token![,]>,
    ) -> Result<(), Error> {
        Runtime::ok_impl_rt(emitter_ref, args, false)
    }

    pub(crate) fn ok_impl_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &Punctuated<Expr, Token![,]>,
        emit_return: bool,
    ) -> Result<(), Error> {
        let value = args.first().ok_or_else(|| {
            Error::at(proc_macro2::Span::call_site(), "Ok() needs a value")
        })?;
        if matches!(value, Expr::Tuple(tuple) if tuple.elems.is_empty()) {
            if emit_return {
                Runtime::helper_return_rt(emitter_ref);
            }
            return Ok(());
        }
        if emitter_ref.value_helper || emitter_ref.helper_pair {
            let (text, ty) = Runtime::expr(emitter_ref, value)?;
            if let Some(target) = emitter_ref.tail_target.clone()
                && !emitter_ref.tail_return_exits
            {
                Runtime::line(emitter_ref, &format!("{target} = {text}"));
            } else {
                Runtime::line(
                    emitter_ref,
                    &Runtime::pair_return_rt(emitter_ref, &text, ty),
                );
            }
            return Ok(());
        }
        if let Expr::Call(call) = value
            && let Some(helper) = Runtime::helper(emitter_ref, call)
            && matches!(return_kind(&helper.function)?, Returns::VecOps)
        {
            if Runtime::local_invoke(emitter_ref, &helper, call, Inline::Ops)?
                .is_none()
            {
                let bindings = Runtime::bindings(emitter_ref, &helper, call)?;
                Runtime::inline_resolved(
                    emitter_ref,
                    helper,
                    Inline::Ops,
                    call.span(),
                    bindings,
                )?;
            }
            if emit_return {
                Runtime::helper_return_rt(emitter_ref);
            }
            return Ok(());
        }
        if let Expr::Call(call) = value
            && is_vec_new(call)
        {
            if emit_return {
                Runtime::helper_return_rt(emitter_ref);
            }
            return Ok(());
        }
        if let Expr::Macro(mac) = value
            && macro_name(mac) == "vec"
        {
            for item in parse_vec(mac)? {
                Runtime::op_expr(emitter_ref, &item)?;
            }
            if emit_return {
                Runtime::helper_return_rt(emitter_ref);
            }
            return Ok(());
        }
        if let Expr::Path(path) = value
            && let Some(segment) = path.path.get_ident()
            && Runtime::lookup(emitter_ref, &segment.to_string())
                .is_some_and(|ty| matches!(ty.base, Base::Ops | Base::List))
        {
            if emit_return {
                Runtime::helper_return_rt(emitter_ref);
            }
            return Ok(());
        }
        Err(Error::at(
            value.span(),
            "Ok(...) must wrap Vec::new(), vec![...] or a local built from them",
        ))
    }

    pub(crate) fn if_stmt_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprIf,
        tail: bool,
    ) -> Result<(), Error> {
        let (chain, else_branch) = if_chain(item);
        if chain.iter().all(|(condition, _)| {
            Runtime::const_bool(emitter_ref, condition).is_some()
        }) {
            for (condition, block) in &chain {
                if Runtime::const_bool(emitter_ref, condition) == Some(true) {
                    return Runtime::inline_block(emitter_ref, block, tail);
                }
            }
            return Runtime::emit_else_rt(emitter_ref, else_branch, tail);
        }
        let after_places = if_chain_after_places(&chain, else_branch);
        let then_mutated: Vec<String> = if chain.len() == 1
            && !after_places.is_empty()
            && else_branch.is_some_and(expr_diverges)
        {
            loop_mutation_places_block(
                chain[0].1,
                Runtime::seeded_aliases(emitter_ref),
            )
        } else {
            Vec::new()
        };
        let saved_clears =
            std::mem::take(&mut emitter_ref.condition_mutated_roots);
        let result = Runtime::write_if_chain_rt(
            emitter_ref,
            &chain,
            else_branch,
            tail,
            false,
        );
        let clears = std::mem::take(&mut emitter_ref.condition_mutated_roots);
        emitter_ref.condition_mutated_roots = saved_clears;
        emitter_ref
            .condition_mutated_roots
            .extend(clears.iter().cloned());
        result?;
        for place in &after_places {
            let root = place.split('.').next().unwrap_or(place);
            let mutated = then_mutated.iter().any(|m| {
                place.as_str() == m
                    || place.starts_with(&format!("{m}."))
                    || m.starts_with(&format!("{place}."))
            });
            if !clears.contains(root) && !mutated {
                Runtime::mark_present(emitter_ref, place);
            }
        }
        Ok(())
    }

    pub(crate) fn emit_else_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        else_branch: Option<&Expr>,
        tail: bool,
    ) -> Result<(), Error> {
        match else_branch {
            None => Ok(()),
            Some(Expr::Block(block)) => {
                Runtime::inline_block(emitter_ref, &block.block, tail)
            }
            Some(other) => Err(Error::at(
                other.span(),
                "only `else` and `else if` are supported",
            )),
        }
    }

    pub(crate) fn shadow_bind_name_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) -> String {
        if Runtime::lookup(emitter_ref, name).is_none() {
            return Runtime::bind_name(emitter_ref, name);
        }
        let mut candidate = format!("{name}__let");
        let mut suffix = 1;
        while Runtime::declared(emitter_ref, &candidate) {
            suffix += 1;
            candidate = format!("{name}__let{suffix}");
        }
        if let Some(scope) = emitter_ref.kw_scopes.last_mut() {
            scope.insert(name.to_owned(), candidate.clone());
        }
        candidate
    }

    pub(crate) fn write_if_chain_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        chain: &[(&Expr, &syn::Block)],
        else_branch: Option<&Expr>,
        tail: bool,
        elseif: bool,
    ) -> Result<(), Error> {
        let Some((condition, block)) = chain.first().copied() else {
            return Runtime::emit_else_rt(emitter_ref, else_branch, tail);
        };
        let let_condition_frame = condition_contains_let(condition);
        if let_condition_frame {
            Runtime::push_let_frame(emitter_ref);
        }
        Runtime::push_literal_json_scope(emitter_ref);
        emitter_ref.condition_depth += 1;
        let condition_result = match condition {
            Expr::Let(item) => Runtime::let_condition(emitter_ref, item)
                .map(|text| (text, Ty::BOOL)),
            other => Runtime::expr(emitter_ref, other),
        };
        emitter_ref.condition_depth -= 1;
        let then_places = positive_present_places(condition);
        let else_places = negative_present_places(condition);
        let (condition, _) = match condition_result {
            Ok(pair) => pair,
            Err(error) => {
                Runtime::pop_literal_json_scope(emitter_ref);
                if let_condition_frame {
                    Runtime::pop_let_frame(emitter_ref);
                }
                return Err(error);
            }
        };
        let keyword = if elseif { "elseif" } else { "if" };
        Runtime::line(emitter_ref, &format!("{keyword} {condition} then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::push_present_frame(emitter_ref);
        for place in &then_places {
            Runtime::mark_present_cond(emitter_ref, place);
        }
        let block_result = Runtime::block_inner(emitter_ref, block, tail);
        Runtime::pop_present_frame(emitter_ref);
        Runtime::pop_literal_json_scope(emitter_ref);
        if let_condition_frame {
            Runtime::pop_let_frame(emitter_ref);
        }
        block_result?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        if chain.len() > 1 {
            if !simple_condition(chain[1].0) {
                Runtime::line(emitter_ref, "else");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::write_if_chain_rt(
                    emitter_ref,
                    &chain[1..],
                    else_branch,
                    tail,
                    false,
                )?;
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(());
            }
            return Runtime::write_if_chain_rt(
                emitter_ref,
                &chain[1..],
                else_branch,
                tail,
                true,
            );
        }
        match else_branch {
            Some(Expr::Block(block)) => {
                Runtime::line(emitter_ref, "else");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::push_literal_json_scope(emitter_ref);
                Runtime::push_present_frame(emitter_ref);
                for place in &else_places {
                    Runtime::mark_present_cond(emitter_ref, place);
                }
                let branch =
                    Runtime::block_inner(emitter_ref, &block.block, tail);
                Runtime::pop_present_frame(emitter_ref);
                Runtime::pop_literal_json_scope(emitter_ref);
                branch?;
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok(())
            }
            None => {
                Runtime::line(emitter_ref, "end");
                Ok(())
            }
            Some(other) => Err(Error::at(
                other.span(),
                "only `else` and `else if` are supported",
            )),
        }
    }

    pub(crate) fn const_literal_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        match expr {
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Some(value.value()),
            Expr::Lit(ExprLit {
                lit: Lit::Int(value),
                ..
            }) => Some(value.base10_digits().to_owned()),
            Expr::Lit(ExprLit {
                lit: Lit::Bool(value),
                ..
            }) => Some(if value.value { "true" } else { "false" }.to_owned()),
            Expr::Paren(paren) => {
                Runtime::const_literal_rt(_emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::const_literal_rt(_emitter_ref, &group.expr)
            }
            _ => None,
        }
    }

    pub(crate) fn match_arms_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        arms: &[&syn::Arm],
        scrutinee: &str,
        scrutinee_ty: Ty,
        error: Option<&str>,
        tail: bool,
    ) -> Result<(), Error> {
        let Some((arm, rest)) = arms.split_first() else {
            return Ok(());
        };
        let (pattern, guard) = split_guard(&arm.pat);
        let (condition, bindings) =
            Runtime::pattern_match(emitter_ref, scrutinee, pattern, error)?;
        if guard.is_none() {
            Runtime::line(emitter_ref, &format!("if {condition} then"));
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            Runtime::push_scope(emitter_ref);
            for (name, text) in bindings {
                let lua = Runtime::bind_name(emitter_ref, &name);
                Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
                Runtime::push(
                    emitter_ref,
                    &name,
                    Runtime::binding_ty(
                        emitter_ref,
                        pattern,
                        &name,
                        scrutinee_ty,
                    ),
                );
                Runtime::clear_place_alias(emitter_ref, &name);
            }
            let body = Runtime::arm_body(emitter_ref, &arm.body, tail);
            Runtime::pop_scope(emitter_ref);
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            if !rest.is_empty() {
                Runtime::line(emitter_ref, "else");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let rest_result = Runtime::match_arms_rt(
                    emitter_ref,
                    rest,
                    scrutinee,
                    scrutinee_ty,
                    error,
                    tail,
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                body?;
                return rest_result;
            }
            Runtime::line(emitter_ref, "end");
            return body;
        }
        let matched = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {matched} = false"));
        Runtime::line(emitter_ref, &format!("if {condition} then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::push_scope(emitter_ref);
        for (name, text) in bindings {
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
            Runtime::push(
                emitter_ref,
                &name,
                Runtime::binding_ty(emitter_ref, pattern, &name, scrutinee_ty),
            );
            Runtime::clear_place_alias(emitter_ref, &name);
        }
        let Some(guard) = guard else { unreachable!() };
        let saved_out = std::mem::take(&mut emitter_ref.out);
        let saved_indent = emitter_ref.indent;
        emitter_ref.indent = 0;
        let guard_result = Runtime::expr(emitter_ref, guard);
        let guard_lines = std::mem::replace(&mut emitter_ref.out, saved_out);
        emitter_ref.indent = saved_indent;
        let (guard_text, _) = guard_result?;
        if !guard_lines.trim().is_empty() {
            emitter_ref.out.push_str(&guard_lines);
        }
        Runtime::line(emitter_ref, &format!("if {guard_text} then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::line(emitter_ref, &format!("{matched} = true"));
        let body = Runtime::arm_body(emitter_ref, &arm.body, tail);
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Runtime::pop_scope(emitter_ref);
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        let rest_result = if !rest.is_empty() {
            Runtime::line(emitter_ref, &format!("if not {matched} then"));
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            let result = Runtime::match_arms_rt(
                emitter_ref,
                rest,
                scrutinee,
                scrutinee_ty,
                error,
                tail,
            );
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            result
        } else {
            Ok(())
        };
        body?;
        rest_result
    }
}
impl Runtime {
    pub(crate) fn typed_event_match_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprMatch,
        method: &str,
        tail: bool,
    ) -> Result<(), Error> {
        let patterns = item
            .arms
            .iter()
            .map(|arm| {
                let (pattern, guard) = split_guard(&arm.pat);
                if guard.is_some() {
                    return Err(Error::at(
                        arm.pat.span(),
                        "guards are not supported in typed event matches",
                    ));
                }
                Ok((arm, typed_patterns(pattern)?))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        if emitter_ref.bound_event.is_none() {
            let unknown = patterns
                .iter()
                .flat_map(|(_, cases)| cases)
                .any(|case| case.unknown);
            for (_, cases) in &patterns {
                for case in cases {
                    if let Some(label) = &case.label {
                        emitter_ref.events.insert(label.clone());
                    }
                }
            }
            if unknown {
                for label in events::known_labels(method) {
                    emitter_ref.events.insert((*label).to_owned());
                }
            }
            return Ok(());
        }
        let bound = emitter_ref.bound_event.clone().unwrap_or_default();
        for (arm, cases) in patterns {
            for case in cases {
                let unknown = case.unknown
                    && !events::known_labels(method).contains(&bound.as_str());
                if case.label.as_deref() == Some(bound.as_str())
                    || (case.wild && case.label.is_none())
                    || unknown
                {
                    return Runtime::inline_typed_arm_rt(
                        emitter_ref,
                        arm,
                        case.label.as_deref(),
                        case.bindings,
                        case.unknown_binding.as_deref(),
                        &bound,
                        tail,
                    );
                }
            }
        }
        Err(Error::at(
            item.span(),
            format!("typed event match has no arm for `{bound}`"),
        ))
    }

    pub(crate) fn inline_typed_arm_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        arm: &syn::Arm,
        label: Option<&str>,
        bindings: Vec<String>,
        unknown_binding: Option<&str>,
        event: &str,
        tail: bool,
    ) -> Result<(), Error> {
        if bindings.is_empty() && unknown_binding.is_none() {
            return Runtime::inline_arm(emitter_ref, &arm.body, tail);
        }
        Runtime::push_scope(emitter_ref);
        if let Some(name) = unknown_binding {
            let lua = Runtime::bind_name(emitter_ref, name);
            Runtime::line(
                emitter_ref,
                &format!("local {lua} = {}", quote(event)),
            );
            Runtime::push(emitter_ref, name, Ty::STR);
            Runtime::clear_place_alias(emitter_ref, name);
        }
        let class = label.and_then(events::payload_struct);
        for name in bindings {
            emitter_ref.uses_payload = true;
            emitter_ref.payload_escapes = true;
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = payload"));
            if matches!(class, Some("ActionPayload" | "HostCallbackPayload")) {
                Runtime::line(
                    emitter_ref,
                    &format!("{lua}.args = payload.args or {}", empty_array()),
                );
            }
            if let Some(class) = class {
                emitter_ref.classes.insert(lua.clone(), class.to_owned());
            }
            Runtime::push(emitter_ref, &name, Ty::VALUE);
            Runtime::clear_place_alias(emitter_ref, &name);
        }
        let result = Runtime::inline_arm(emitter_ref, &arm.body, tail);
        Runtime::pop_scope(emitter_ref);
        result
    }
}
impl Runtime {
    pub(crate) fn binding_name_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        pattern: &syn::PatIdent,
    ) -> Result<String, Error> {
        let name = pattern.ident.to_string();
        Ok(name)
    }

    pub(crate) fn pattern_bound_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<(String, Ty)> {
        constant(expr).or_else(|| {
            if let Expr::Path(path) = expr {
                path.path.get_ident().and_then(|ident| {
                    Runtime::pattern_constant_rt(
                        emitter_ref,
                        &ident.to_string(),
                    )
                })
            } else {
                None
            }
        })
    }

    pub(crate) fn loop_producer_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        iterable: &Expr,
    ) -> Result<Option<LoopProducer>, Error> {
        let Expr::MethodCall(call) = strip_reference(iterable) else {
            return Ok(None);
        };
        let method = call.method.to_string();
        match method.as_str() {
            "as_bytes" | "into_bytes" | "bytes" | "chars" => {
                let (receiver_text, receiver_ty) =
                    Runtime::expr(emitter_ref, &call.receiver)?;
                if matches!(method.as_str(), "as_bytes" | "into_bytes")
                    && !receiver_ty.is_string()
                {
                    return Err(Error::at(
                        call.method.span(),
                        format!(
                            "`{method}()` in a loop needs a proven string receiver"
                        ),
                    ));
                }
                let (text, elem) = if method == "chars" {
                    (
                        super::methods::string::char_table(&receiver_text),
                        Ty::STR,
                    )
                } else {
                    (
                        super::methods::string::byte_table(&receiver_text),
                        Ty::INT,
                    )
                };
                Ok(Some((text, Ty::LIST, elem)))
            }
            "iter" | "into_iter" => {
                Runtime::loop_producer_rt(emitter_ref, &call.receiver)
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn for_stmt_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprForLoop,
    ) -> Result<(), Error> {
        if emitter_ref.present_marked {
            for place in loop_mutation_places_block(
                &item.body,
                Runtime::seeded_aliases(emitter_ref),
            ) {
                Runtime::clear_present_place(emitter_ref, &place);
            }
        }
        let mut bindings: Vec<Option<String>> = Vec::new();
        match &*item.pat {
            Pat::Ident(pattern) => bindings
                .push(Some(Runtime::binding_name_rt(emitter_ref, pattern)?)),
            Pat::Tuple(tuple) => {
                for element in &tuple.elems {
                    match element {
                        Pat::Ident(pattern) => bindings.push(Some(
                            Runtime::binding_name_rt(emitter_ref, pattern)?,
                        )),
                        Pat::Wild(_) => bindings.push(None),
                        other => {
                            return Err(Error::at(
                                other.span(),
                                "tuple loop bindings must be plain identifiers",
                            ));
                        }
                    }
                }
            }
            other => {
                return Err(Error::at(
                    other.span(),
                    "only plain and tuple loop variables are supported",
                ));
            }
        }
        let mut iterable = strip_reference(&item.expr);
        let enumerate = if let Expr::MethodCall(call) = iterable
            && call.method == "enumerate"
        {
            iterable = strip_reference(&call.receiver);
            true
        } else {
            false
        };
        if let Expr::Range(range) = iterable
            && (bindings.len() == 1 || (enumerate && bindings.len() == 2))
        {
            let start = match range.start.as_deref() {
                Some(start) => Runtime::expr(emitter_ref, start)?.0,
                None => "0".to_owned(),
            };
            let inclusive = matches!(range.limits, syn::RangeLimits::Closed(_));
            let Some(end) = range.end.as_deref() else {
                return Err(Error::at(
                    range.span(),
                    "open-ended ranges are not supported",
                ));
            };
            let end = Runtime::expr(emitter_ref, end)?.0;
            let end = if inclusive {
                end
            } else {
                format!("({end}) - 1")
            };
            let first_name = bindings.first().cloned().flatten();
            let lua_name = match &first_name {
                Some(name) => {
                    Runtime::push(emitter_ref, name, Ty::INT);
                    Runtime::clear_place_alias(emitter_ref, name);
                    Runtime::bind_name(emitter_ref, name)
                }
                None => Runtime::temp(emitter_ref),
            };
            Runtime::line(
                emitter_ref,
                &format!("for {lua_name} = {start}, {end} do"),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            if enumerate && bindings.len() == 2 {
                if let Some(second) = bindings[1].as_deref() {
                    Runtime::push(emitter_ref, second, Ty::INT);
                    Runtime::clear_place_alias(emitter_ref, second);
                    let second_lua = Runtime::bind_name(emitter_ref, second);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {second_lua} = {lua_name}"),
                    );
                }
            }
            Runtime::statement_block(emitter_ref, &item.body)?;
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            return Ok(());
        }
        if enumerate && bindings.len() != 2 {
            return Err(Error::at(
                item.pat.span(),
                "`enumerate()` needs a two-element tuple binding",
            ));
        }
        let is_iterator = false;
        let mut producer_elem: Option<Ty> = None;
        let (text, ty) = match Runtime::loop_producer_rt(emitter_ref, iterable)?
        {
            Some((text, ty, elem)) => {
                producer_elem = Some(elem);
                (text, ty)
            }
            None => Runtime::expr(emitter_ref, iterable)?,
        };
        let lua_bindings = bindings
            .iter()
            .map(|binding| match binding.as_deref() {
                Some(name) => Runtime::bind_name(emitter_ref, name),
                None => "_".to_owned(),
            })
            .collect::<Vec<_>>();
        if is_iterator {
            let values = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!(
                    "local {values} = (function() local __cursor = ({text}); local __meta = getmetatable(__cursor); local __out = {{}}; while true do local __position = (__meta and __meta.{CURSOR_MARKER} or (__cursor.__next or 0)) + 1; local __value = __cursor[__position]; if __value == nil then break end; __out[#__out + 1] = __value; if __meta and __meta.{CURSOR_MARKER} ~= nil then __meta.{CURSOR_MARKER} = __position end end; return __out end)()"
                ),
            );
            let source = Runtime::temp(emitter_ref);
            Runtime::line(emitter_ref, &format!("local {source} = {values}"));
            let name = bindings[0].clone().unwrap_or_default();
            Runtime::push(emitter_ref, &name, Ty::STR);
            Runtime::clear_place_alias(emitter_ref, &name);
            Runtime::line(
                emitter_ref,
                &format!("for _, {name} in ipairs({source}) do"),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            Runtime::statement_block(emitter_ref, &item.body)?;
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            return Ok(());
        }
        if ty.base != Base::List
            && ty.base != Base::Value
            && ty.base != Base::Table
        {
            return Err(Error::at(
                item.expr.span(),
                "only ranges, list and map values can be looped over",
            ));
        }
        let source = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {source} = {text}"));
        if ty.base == Base::Table {
            if enumerate {
                return Err(Error::at(
                    item.pat.span(),
                    "`enumerate()` needs a list, not a map",
                ));
            }
            let sorted = matches!(
                iterable,
                Expr::MethodCall(call)
                    if matches!(
                        call.method.to_string().as_str(),
                        "iter" | "into_iter"
                    )
            );
            let names = lua_bindings.clone();
            let keys = Runtime::temp(emitter_ref);
            let position = Runtime::temp(emitter_ref);
            Runtime::line(emitter_ref, &format!("local {keys} = {{}}"));
            Runtime::line(
                emitter_ref,
                &format!(
                    "for __key in pairs({source}) do {keys}[#({keys}) + 1] = __key end"
                ),
            );
            Runtime::line(
                emitter_ref,
                &format!(
                    "table.sort({keys}, function(a, b) return tostring(a) < tostring(b) end)"
                ),
            );
            Runtime::line(
                emitter_ref,
                &format!("for {position} = 1, #{keys} do"),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            match names.as_slice() {
                [name] => {
                    if let Some(raw) = bindings.iter().flatten().next() {
                        Runtime::push(
                            emitter_ref,
                            raw,
                            if sorted { Ty::VALUE } else { Ty::STR },
                        );
                        Runtime::clear_place_alias(emitter_ref, raw);
                    }
                    if sorted {
                        Runtime::line(
                            emitter_ref,
                            &format!(
                                "local {name} = {source}[{keys}[{position}]]"
                            ),
                        );
                    } else {
                        Runtime::line(
                            emitter_ref,
                            &format!("local {name} = {keys}[{position}]"),
                        );
                    }
                }
                [first, second] => {
                    for (position, raw) in bindings.iter().flatten().enumerate()
                    {
                        Runtime::push(
                            emitter_ref,
                            raw,
                            Runtime::key_ty_rt(emitter_ref, position),
                        );
                        Runtime::clear_place_alias(emitter_ref, raw);
                    }
                    Runtime::line(
                        emitter_ref,
                        &format!("local {first} = {keys}[{position}]"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!("local {second} = {source}[{first}]"),
                    );
                }
                _ => {
                    return Err(Error::at(
                        item.pat.span(),
                        "map loops take one or two bindings",
                    ));
                }
            }
            Runtime::statement_block(emitter_ref, &item.body)?;
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            return Ok(());
        }
        if bindings.len() > 1 && ty.base == Base::Value && !enumerate {
            if bindings.len() != 2 {
                return Err(Error::at(
                    item.pat.span(),
                    "tuple loop bindings over a JSON object need two names",
                ));
            }
            Runtime::line(
                emitter_ref,
                &format!(
                    "if type({source}) == \"table\" and type({source}[1]) == \"table\" then"
                ),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            let index = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {index} = {source}.__next or 1"),
            );
            Runtime::line(
                emitter_ref,
                &format!("for {index} = {index}, #{source} do"),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            for (position, name) in bindings.iter().enumerate() {
                let Some(name) = name else { continue };
                Runtime::push(emitter_ref, name, Ty::VALUE);
                Runtime::clear_place_alias(emitter_ref, name);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {} = {source}[{index}][{}]",
                        lua_bindings[position],
                        position + 1
                    ),
                );
            }
            Runtime::line(
                emitter_ref,
                &format!(
                    "if {source}.__next ~= nil then {source}.__next = {index} + 1 end"
                ),
            );
            Runtime::statement_block(emitter_ref, &item.body)?;
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "else");
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            let first = lua_bindings[0].clone();
            let second = lua_bindings[1].clone();
            for (position, name) in bindings.iter().flatten().enumerate() {
                Runtime::push(
                    emitter_ref,
                    name,
                    Runtime::key_ty_rt(emitter_ref, position),
                );
                Runtime::clear_place_alias(emitter_ref, name);
            }
            Runtime::line(
                emitter_ref,
                &format!(
                    "for {first}, {second} in pairs(type({source}) == \"table\" and {source} or {{}}) do"
                ),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            Runtime::statement_block(emitter_ref, &item.body)?;
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            return Ok(());
        }
        let index = Runtime::temp(emitter_ref);
        Runtime::line(
            emitter_ref,
            &format!("local {index} = {source}.__next or 1"),
        );
        Runtime::line(
            emitter_ref,
            &format!("for {index} = {index}, #{source} do"),
        );
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        for (position, name) in bindings.iter().enumerate() {
            let Some(name) = name else {
                continue;
            };
            // A tuple binding unpacks one element of a list of tuples. Under
            // `enumerate` the second binding is the element itself.
            let unpack = !enumerate && matches!(&*item.pat, Pat::Tuple(_));
            let value = if enumerate && position == 0 {
                format!("({index} - 1)")
            } else if unpack {
                format!("{source}[{index}][{}]", position + 1)
            } else {
                format!("{source}[{index}]")
            };
            let binding_ty = if enumerate && position == 0 {
                Ty::INT
            } else {
                producer_elem.unwrap_or(Ty::VALUE)
            };
            Runtime::push(emitter_ref, name, binding_ty);
            Runtime::clear_place_alias(emitter_ref, name);
            Runtime::line(
                emitter_ref,
                &format!("local {} = {value}", lua_bindings[position]),
            );
        }
        Runtime::line(
            emitter_ref,
            &format!(
                "if {source}.__next ~= nil then {source}.__next = {index} + 1 end"
            ),
        );
        Runtime::statement_block(emitter_ref, &item.body)?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Ok(())
    }

    /// A map loop's first binding is the key, a string in every JSON object.
    pub(crate) fn key_ty_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        position: usize,
    ) -> Ty {
        if position == 0 { Ty::STR } else { Ty::VALUE }
    }

    pub(crate) fn target_has_index_rt(expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Index(_) => true,
            Expr::Field(field) => Runtime::target_has_index_rt(&field.base),
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Runtime::target_has_index_rt(&unary.expr)
            }
            _ => false,
        }
    }

    pub(crate) fn lock_type_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
        module: &str,
    ) -> bool {
        let Type::Path(path) = ty else {
            return false;
        };
        let Some(last) = path.path.segments.last() else {
            return false;
        };
        let name = last.ident.to_string();
        match path
            .path
            .segments
            .first()
            .map(|segment| segment.ident.to_string())
            .as_deref()
        {
            Some("std") | Some("core") | Some("alloc") => true,
            _ => {
                path.path.segments.len() == 1
                    && !emitter_ref.program.has_type(module, &name)
                    && emitter_ref.program.imports_std_type(module, &name)
            }
        }
    }

    pub(crate) fn clear_place_alias_everywhere_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        for scope in &mut emitter_ref.deref_places {
            scope.insert(name.to_owned(), None);
        }
    }

    pub(crate) fn set_place_alias_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        place: DerefPlace,
    ) {
        if let Some(scope) = emitter_ref.deref_places.last_mut() {
            scope.insert(name.to_owned(), Some(place));
        }
    }

    pub(crate) fn is_stable_mut_place_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::Path(_) => true,
            Expr::Field(field) => {
                Runtime::is_stable_mut_place_rt(emitter_ref, &field.base)
            }
            Expr::Index(index) => {
                matches!(strip_reference(&index.index), Expr::Lit(_))
                    && Runtime::is_stable_mut_place_rt(emitter_ref, &index.expr)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                path_ident(strip_reference(&unary.expr)).is_some_and(|name| {
                    Runtime::place_alias(emitter_ref, &name).is_some()
                })
            }
            _ => false,
        }
    }

    pub(crate) fn record_place_alias_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        init: &Expr,
        text: &str,
    ) {
        Runtime::clear_place_alias(emitter_ref, name);
        if let Some(place) = place_key(init) {
            let place =
                Runtime::alias_resolved(emitter_ref, &place).unwrap_or(place);
            if let Some(scope) = emitter_ref.present_aliases.last_mut() {
                scope.insert(name.to_owned(), place);
            }
        }
        let mut peeled = init;
        loop {
            match peeled {
                Expr::Paren(paren) => peeled = &paren.expr,
                Expr::Group(group) => peeled = &group.expr,
                _ => break,
            }
        }
        if let Expr::Reference(reference) = peeled
            && reference.mutability.is_some()
        {
            let inner = strip_reference(&reference.expr);
            if Runtime::is_stable_mut_place_rt(emitter_ref, inner) {
                let kind =
                    Runtime::place_root_static_kind_rt(emitter_ref, inner);
                let recorded = match strip_reference(inner) {
                    Expr::Unary(unary)
                        if matches!(unary.op, UnOp::Deref(_)) =>
                    {
                        path_ident(strip_reference(&unary.expr))
                            .and_then(|root| {
                                Runtime::place_alias(emitter_ref, &root)
                            })
                            .map(|place| place.text)
                            .unwrap_or_else(|| text.to_owned())
                    }
                    _ => text.to_owned(),
                };
                Runtime::set_place_alias_rt(
                    emitter_ref,
                    name,
                    DerefPlace {
                        text: recorded,
                        kind,
                    },
                );
            }
        }
        if matches!(strip_reference(init), Expr::Reference(_)) {
            return;
        }
        let Some(root) = Runtime::guard_place_bound_rt(emitter_ref, init)
        else {
            return;
        };
        let Some((place_text, kind)) =
            Runtime::guard_root_place_rt(emitter_ref, root)
        else {
            return;
        };
        Runtime::set_place_alias_rt(
            emitter_ref,
            name,
            DerefPlace {
                text: place_text,
                kind: Some(kind),
            },
        );
    }

    pub(crate) fn guard_root_place_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        root: &Expr,
    ) -> Option<(String, StaticKind)> {
        let Expr::Path(path) = root else {
            return None;
        };
        if let Some(ident) = path.path.get_ident() {
            let name = ident.to_string();
            if let Some(local) = emitter_ref
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name))
            {
                return Some((local.name.clone(), local.kind));
            }
            let (module, item) = emitter_ref.program.resolve_static(
                &emitter_ref.module,
                std::slice::from_ref(&name),
            )?;
            let def = Runtime::register_static(
                emitter_ref,
                &module,
                &item.ident.to_string(),
            )
            .ok()?;
            return Some((def.name, def.kind));
        }
        let segments = path_segments(&path.path)?;
        let (module, item) = emitter_ref
            .program
            .resolve_static(&emitter_ref.module, &segments)?;
        let def = Runtime::register_static(
            emitter_ref,
            &module,
            &item.ident.to_string(),
        )
        .ok()?;
        Some((def.name, def.kind))
    }

    pub(crate) fn place_root_static_kind_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<StaticKind> {
        let mut current = strip_reference(expr);
        loop {
            match current {
                Expr::Field(field) => current = strip_reference(&field.base),
                Expr::Index(index) => current = strip_reference(&index.expr),
                Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                    current = strip_reference(&unary.expr);
                }
                _ => break,
            }
        }
        let Expr::Path(path) = current else {
            return None;
        };
        if let Some(ident) = path.path.get_ident() {
            let name = ident.to_string();
            if let Some(local) = emitter_ref
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name))
            {
                return Some(local.kind);
            }
            let (_, item) = emitter_ref.program.resolve_static(
                &emitter_ref.module,
                std::slice::from_ref(&name),
            )?;
            return Some(static_kind(&item.ty));
        }
        let segments = path_segments(&path.path)?;
        let (_, item) = emitter_ref
            .program
            .resolve_static(&emitter_ref.module, &segments)?;
        Some(static_kind(&item.ty))
    }

    pub(crate) fn alias_target_text_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
        span: proc_macro2::Span,
    ) -> Result<Option<String>, Error> {
        let Some(name) = path_ident(expr) else {
            return Ok(None);
        };
        let Some(place) = Runtime::place_alias(emitter_ref, &name) else {
            return Ok(None);
        };
        if let Some(kind) = place.kind {
            Runtime::reject_lazy_static_write_rt(kind, span)?;
        }
        Ok(Some(place.text))
    }

    pub(crate) fn invalidate_escaped_places_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmt: &Stmt,
    ) {
        let mut keys = BTreeSet::new();
        for scope in &emitter_ref.deref_places {
            keys.extend(scope.keys().cloned());
        }
        let names: Vec<String> = keys
            .into_iter()
            .filter(|key| Runtime::place_alias(emitter_ref, key).is_some())
            .collect();
        if names.is_empty() {
            return;
        }
        let mut visitor = EscapeVisit {
            names: names.iter().cloned().collect(),
            escaped: BTreeSet::new(),
            through: false,
        };
        visitor.visit_stmt(stmt);
        for name in visitor.escaped {
            Runtime::clear_place_alias_everywhere_rt(emitter_ref, &name);
        }
    }

    pub(crate) fn assign_base_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        base_expr: &Expr,
        is_local: &mut bool,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        if let Some(text) =
            Runtime::alias_target_text_rt(emitter_ref, base_expr, span)?
        {
            return Ok(text);
        }
        if let Some(place) = Runtime::guard_place_rt(emitter_ref, base_expr) {
            return Runtime::assign_target(emitter_ref, place, is_local);
        }
        if unproven_guard_chain(base_expr) {
            return Err(Error::at(
                span,
                "an assignment target must be a local, a field, an index, or a dereferenced static; a read guard or unproven guard chain cannot be written through",
            ));
        }
        match strip_reference(base_expr) {
            Expr::Path(_) | Expr::Field(_) | Expr::Index(_) => {
                Runtime::assign_target(emitter_ref, base_expr, is_local)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Runtime::assign_target(emitter_ref, base_expr, is_local)
            }
            _ => {
                let (text, _) = Runtime::expr(emitter_ref, base_expr)?;
                if text.is_empty() {
                    return Err(Error::at(
                        base_expr.span(),
                        "an assignment target must be a local, a field, an index, or a dereferenced static; the base has no value to write through",
                    ));
                }
                let temp = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {temp} = {text}"));
                Ok(temp)
            }
        }
    }

    pub(crate) fn guard_place_rt<'emitter, 'e>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &'e Expr,
    ) -> Option<&'e Expr> {
        Runtime::guard_place_inner_rt(emitter_ref, expr, false)
    }

    pub(crate) fn guard_place_bound_rt<'emitter, 'e>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &'e Expr,
    ) -> Option<&'e Expr> {
        Runtime::guard_place_inner_rt(emitter_ref, expr, true)
    }

    pub(crate) fn guard_place_inner_rt<'emitter, 'e>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &'e Expr,
        bound: bool,
    ) -> Option<&'e Expr> {
        let mut current = strip_reference(expr);
        loop {
            match current {
                Expr::Try(item) if bound => {
                    current = strip_reference(&item.expr);
                }
                Expr::Try(_) => break,
                Expr::MethodCall(call) => {
                    match call.method.to_string().as_str() {
                        "unwrap" => {
                            current = strip_reference(&call.receiver);
                        }
                        "map_err" if bound => {
                            current = strip_reference(&call.receiver);
                        }
                        "map_err" => break,
                        "expect" => {
                            let argument = call.args.first()?;
                            if !matches!(
                                strip_reference(argument),
                                Expr::Lit(ExprLit {
                                    lit: Lit::Str(_),
                                    ..
                                })
                            ) {
                                return None;
                            }
                            current = strip_reference(&call.receiver);
                        }
                        "unwrap_or_else" => {
                            let argument = call.args.first()?;
                            if !poison_recovery(argument) {
                                return None;
                            }
                            current = strip_reference(&call.receiver);
                        }
                        _ => break,
                    }
                }
                _ => break,
            }
        }
        let mut locked = false;
        while let Expr::MethodCall(call) = current {
            match call.method.to_string().as_str() {
                "lock" | "write" | "borrow_mut" => {
                    locked = true;
                    current = strip_reference(&call.receiver);
                }
                _ => return None,
            }
        }
        if !locked {
            return None;
        }
        let Expr::Path(path) = current else {
            return None;
        };
        if let Some(ident) = path.path.get_ident() {
            let name = ident.to_string();
            if let Some(local) = emitter_ref
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name))
            {
                return local.guard.then_some(current);
            }
            return emitter_ref
                .program
                .resolve_static(
                    &emitter_ref.module,
                    std::slice::from_ref(&name),
                )
                .is_some_and(|(decl, item)| {
                    Runtime::guard_storage(emitter_ref, &item.ty, &decl)
                })
                .then_some(current);
        }
        let segments = path_segments(&path.path)?;
        emitter_ref
            .program
            .resolve_static(&emitter_ref.module, &segments)
            .is_some_and(|(decl, item)| {
                Runtime::guard_storage(emitter_ref, &item.ty, &decl)
            })
            .then_some(current)
    }

    /// A lazy or once static emits `nil` for its slot, so writing that slot
    /// directly would skip its initializer on first access.
    pub(crate) fn reject_lazy_static_write_rt(
        kind: StaticKind,
        span: proc_macro2::Span,
    ) -> Result<(), Error> {
        if matches!(kind, StaticKind::Lazy | StaticKind::OnceLock) {
            return Err(Error::at(
                span,
                "assignment target is a `LazyLock` or `OnceLock` static whose initializer is not proven to have run",
            ));
        }
        Ok(())
    }
}

fn condition_has_break(expr: &Expr) -> bool {
    let mut visitor = BreakVisit { found: false };
    visitor.visit_expr(expr);
    visitor.found
}
fn unproven_guard_chain(expr: &Expr) -> bool {
    let mut current = strip_reference(expr);
    while let Expr::MethodCall(call) = current {
        if matches!(
            call.method.to_string().as_str(),
            "lock" | "read" | "write" | "borrow" | "borrow_mut"
        ) {
            return true;
        }
        current = strip_reference(&call.receiver);
    }
    false
}

fn chunk_has_top_level_break(chunk: &str) -> bool {
    let mut depth: i64 = 0;
    for line in chunk.lines() {
        let trimmed = line.trim();
        if depth == 0
            && (trimmed == "break"
                || trimmed == "continue"
                || trimmed.starts_with("break ")
                || trimmed.starts_with("continue "))
        {
            return true;
        }
        if trimmed == "end" {
            depth = depth.saturating_sub(1);
        } else if trimmed.ends_with(" do")
            || trimmed.ends_with(" then")
            || trimmed.starts_with("local function")
            || trimmed.starts_with("function(")
        {
            depth += 1;
        }
    }
    false
}
pub(crate) type LoopProducer = (String, Ty, Ty);
pub(crate) type IfChain<'a> =
    (Vec<(&'a Expr, &'a syn::Block)>, Option<&'a Expr>);

fn diverges(expr: &Expr) -> bool {
    match expr {
        Expr::Return(_) => true,
        Expr::Call(call) => is_ok_call(call),
        Expr::Paren(paren) => diverges(&paren.expr),
        Expr::Group(group) => diverges(&group.expr),
        _ => false,
    }
}

/// A condition that never emits statements, so `else if` can become `elseif`.
fn simple_condition(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Lit(_) | Expr::Path(_) => true,
        Expr::Paren(paren) => simple_condition(&paren.expr),
        Expr::Group(group) => simple_condition(&group.expr),
        Expr::Unary(unary) => simple_condition(&unary.expr),
        Expr::Binary(binary) => {
            simple_condition(&binary.left) && simple_condition(&binary.right)
        }
        Expr::Field(field) => simple_condition(&field.base),
        _ => false,
    }
}
fn pattern_is_none(pattern: &Pat) -> bool {
    match strip_reference_pattern(pattern) {
        Pat::Ident(ident) => ident.ident == "None" || ident.ident == "Null",
        Pat::Path(path) => path.path.segments.last().is_some_and(|segment| {
            segment.ident == "None" || segment.ident == "Null"
        }),
        Pat::TupleStruct(item) => {
            item.path.segments.last().is_some_and(|segment| {
                segment.ident == "None" || segment.ident == "Null"
            })
        }
        Pat::Struct(item) => item.path.segments.last().is_some_and(|segment| {
            segment.ident == "None" || segment.ident == "Null"
        }),
        Pat::Paren(paren) => pattern_is_none(&paren.pat),
        _ => false,
    }
}

/// A closure or path that only recovers the guarded value from a poisoned
/// lock. Anything with another effect cannot be dropped.
fn poison_recovery(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Closure(closure) => match &*closure.body {
            Expr::MethodCall(call) => {
                call.method == "into_inner"
                    && matches!(strip_reference(&call.receiver), Expr::Path(_))
            }
            _ => false,
        },
        Expr::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "into_inner"),
        _ => false,
    }
}

fn strip_reference_pattern(pattern: &Pat) -> &Pat {
    match pattern {
        Pat::Reference(reference) => strip_reference_pattern(&reference.pat),
        other => other,
    }
}

fn pattern_field(value: &str, name: &str) -> String {
    if is_luau_keyword(name) {
        format!("{value}[{}]", quote(name))
    } else {
        format!("{value}.{name}")
    }
}

fn condition_text(conditions: &[String]) -> String {
    if conditions.is_empty() {
        "true".to_owned()
    } else {
        format!("({})", conditions.join(" and "))
    }
}

pub(super) fn if_chain(item: &syn::ExprIf) -> IfChain<'_> {
    let mut chain = Vec::new();
    let mut current = item;
    loop {
        chain.push((&*current.cond, &current.then_branch));
        let next = current.else_branch.as_ref().map(|(_, expr)| &**expr);
        match next {
            Some(Expr::If(nested)) => current = nested,
            other => return (chain, other),
        }
    }
}

fn split_guard(pattern: &Pat) -> (&Pat, Option<&Expr>) {
    match pattern {
        Pat::Guard(guard) => (&guard.pat, Some(&guard.guard)),
        other => (other, None),
    }
}

fn is_wild(pattern: &Pat) -> bool {
    matches!(pattern, Pat::Wild(_))
}

fn pattern_strings(pattern: &Pat) -> Result<Option<Vec<String>>, Error> {
    let pattern = match pattern {
        Pat::Guard(guard) => &*guard.pat,
        other => other,
    };
    match pattern {
        Pat::Lit(literal) => {
            let Lit::Str(value) = &literal.lit else {
                return Ok(None);
            };
            Ok(Some(vec![value.value()]))
        }
        Pat::Or(or) => {
            let mut values = Vec::new();
            for case in &or.cases {
                let Some(mut item) = pattern_strings(case)? else {
                    return Ok(None);
                };
                values.append(&mut item);
            }
            Ok(Some(values))
        }
        Pat::Paren(paren) => pattern_strings(&paren.pat),
        _ => Ok(None),
    }
}
impl Runtime {
    /// Folds a strict `#[cfg(unix)]` chmod block on a declared asset.
    ///
    /// The build already gives the asset the mode the handler asks for, so the
    /// chmod is a no-op. A path that is not a declared asset fails the build.
    pub(crate) fn strict_mode_block_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::ExprBlock,
    ) -> Result<bool, Error> {
        let unix = block.attrs.iter().any(|attr| {
            let mut unix = false;
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("unix") {
                    unix = true;
                }
                Ok(())
            });
            unix
        });
        if !unix {
            return Ok(false);
        }
        let mut permissions_use = false;
        let Some(strict) = emitter_ref.strict else {
            return Ok(false);
        };
        let mut condition = None;
        for stmt in &block.block.stmts {
            match stmt {
                Stmt::Item(syn::Item::Use(item)) => {
                    if use_last_ident(&item.tree).as_deref()
                        == Some("PermissionsExt")
                    {
                        permissions_use = true;
                    } else {
                        return Ok(false);
                    }
                }
                Stmt::Expr(Expr::If(item), _) => {
                    if condition.is_some() {
                        return Ok(false);
                    }
                    condition = Some(item);
                }
                _ => return Ok(false),
            }
        }
        if !permissions_use {
            return Err(Error::at(
                block.span(),
                "the strict chmod fold needs `use std::os::unix::fs::PermissionsExt`",
            ));
        }
        let Some(item) = condition else {
            return Ok(false);
        };
        let Expr::Let(binding) = &*item.cond else {
            return Ok(false);
        };
        let Pat::TupleStruct(pattern) = &*binding.pat else {
            return Ok(false);
        };
        if !pattern
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Ok")
        {
            return Ok(false);
        }
        let Expr::Call(call) = strip_reference(&binding.expr) else {
            return Ok(false);
        };
        if !path_last_name(&call.func)
            .is_some_and(|name| name.ends_with("metadata"))
        {
            return Ok(false);
        }
        let arguments = call.args.iter().collect::<Vec<_>>();
        let Some(path) = arguments.first().and_then(|argument| {
            Runtime::strict_asset_text_rt(emitter_ref, argument)
        }) else {
            return Ok(false);
        };
        let Some(requested) = block_mode(&item.then_branch) else {
            return Ok(false);
        };
        let mut matched = false;
        for (asset, mode) in strict.assets {
            if asset_at_boundary(&path, asset) {
                matched = true;
                if mode & requested != requested {
                    return Err(Error::at(
                        block.span(),
                        format!(
                            "declared asset `{asset}` has mode {mode:o}, which does not include the requested {requested:o}"
                        ),
                    ));
                }
            }
        }
        if !matched {
            return Err(Error::at(
                block.span(),
                "strict emit cannot change the mode of a path that is not a declared asset",
            ));
        }
        Ok(true)
    }

    pub(crate) fn strict_asset_text_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        argument: &Expr,
    ) -> Option<String> {
        match strip_reference(argument) {
            Expr::Path(path) => {
                let name = path.path.get_ident()?.to_string();
                emitter_ref.values.get(&name).cloned()
            }
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Some(value.value()),
            _ => None,
        }
    }
}

fn block_mode(block: &syn::Block) -> Option<u32> {
    block.stmts.iter().find_map(statement_mode)
}

fn statement_mode(stmt: &Stmt) -> Option<u32> {
    let Stmt::Expr(expr, _) = stmt else {
        return None;
    };
    expression_mode(expr)
}

fn expression_mode(expr: &Expr) -> Option<u32> {
    match expr {
        Expr::MethodCall(call) => {
            if call.method == "set_mode"
                && let Some(Expr::Lit(ExprLit {
                    lit: Lit::Int(value),
                    ..
                })) = call.args.first()
            {
                return value.base10_parse().ok();
            }
            None
        }
        Expr::If(item) => block_mode(&item.then_branch).or_else(|| {
            item.else_branch
                .as_ref()
                .and_then(|(_, branch)| expression_mode(branch))
        }),
        Expr::Block(item) => block_mode(&item.block),
        Expr::Paren(paren) => expression_mode(&paren.expr),
        Expr::Group(group) => expression_mode(&group.expr),
        _ => None,
    }
}

fn use_last_ident(tree: &syn::UseTree) -> Option<String> {
    match tree {
        syn::UseTree::Path(path) => use_last_ident(&path.tree),
        syn::UseTree::Name(name) => Some(name.ident.to_string()),
        syn::UseTree::Rename(rename) => Some(rename.rename.to_string()),
        syn::UseTree::Glob(_) | syn::UseTree::Group(_) => None,
    }
}

/// Whether `asset` appears in `text` as a whole path, not as a prefix.
fn asset_at_boundary(text: &str, asset: &str) -> bool {
    text.match_indices(asset).any(|(index, _)| {
        let before =
            index.checked_sub(1).and_then(|at| text.as_bytes().get(at));
        let after = text.as_bytes().get(index.saturating_add(asset.len()));
        let before_ok =
            before.is_none_or(|byte| *byte == b'/' || *byte == b'"');
        let after_ok = after.is_none_or(|byte| *byte == b'"' || *byte == b'/');
        before_ok && after_ok
    })
}

/// Whether an expression mentions a typed action handle constructor.
///
/// A binding whose id cannot be resolved records an unresolved marker only when
/// the initializer could carry a handle, so ordinary locals stay untracked.
fn mentions_action_handle(expr: &Expr) -> bool {
    let expr = strip_reference(expr);
    if let Expr::Call(call) = expr
        && let Some(name) = path_last_name(&call.func)
        && name.contains("Action")
    {
        return true;
    }
    match expr {
        Expr::Block(block) => child_exprs(&block.block).is_some_and(|exprs| {
            exprs.iter().any(|expr| mentions_action_handle(expr))
        }),
        Expr::If(item) => {
            item.then_branch.stmts.iter().any(stmt_mentions_action)
                || item
                    .else_branch
                    .as_ref()
                    .is_some_and(|(_, branch)| mentions_action_handle(branch))
        }
        Expr::Tuple(tuple) => tuple.elems.iter().any(mentions_action_handle),
        Expr::Paren(paren) => mentions_action_handle(&paren.expr),
        Expr::Group(group) => mentions_action_handle(&group.expr),
        _ => false,
    }
}

fn stmt_mentions_action(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(expr, _) => mentions_action_handle(expr),
        Stmt::Local(local) => local
            .init
            .as_ref()
            .is_some_and(|init| mentions_action_handle(&init.expr)),
        _ => false,
    }
}

fn child_exprs(block: &syn::Block) -> Option<Vec<&Expr>> {
    let mut exprs = Vec::new();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Expr(expr, _) => exprs.push(expr),
            Stmt::Local(local) => {
                if let Some(init) = &local.init {
                    exprs.push(&init.expr);
                }
            }
            _ => {}
        }
    }
    (!exprs.is_empty()).then_some(exprs)
}

mod helpers;
#[allow(unused_imports)]
pub(crate) use helpers::*;
mod runtime;
