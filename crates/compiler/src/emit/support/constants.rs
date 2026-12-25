use super::*;
impl Runtime {
    pub(crate) fn static_init_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        kind: StaticKind,
    ) -> Result<String, Error> {
        if let Expr::Tuple(items) = expr {
            let saved_out = std::mem::take(&mut emitter_ref.out);
            let saved_indent = emitter_ref.indent;
            emitter_ref.indent = 0;
            let result = items
                .elems
                .iter()
                .map(|item| Runtime::expr(emitter_ref, item))
                .collect::<Result<Vec<_>, Error>>();
            let emitted = strip_frame_markers(&std::mem::replace(
                &mut emitter_ref.out,
                saved_out,
            ));
            emitter_ref.indent = saved_indent;
            let values = result?;
            let shapes = values
                .iter()
                .zip(items.elems.iter())
                .map(|((text, ty), _)| {
                    let mut ty = *ty;
                    if emitter_ref.null_texts.contains(text) {
                        ty.null = true;
                    }
                    TupleShape::Leaf(ty)
                })
                .collect::<Vec<_>>();
            let text = format!(
                "{{ {} }}",
                values
                    .iter()
                    .map(|(text, _)| strip_frame_markers(text))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let text = strip_frame_markers(&text);
            emitter_ref.tuple_expr_shapes.insert(text.clone(), shapes);
            emitter_ref.out.push_str(&emitted);
            return Ok(text);
        }
        if let Some((text, _)) = constant(expr) {
            return Ok(text);
        }
        if let Expr::Path(path) = expr
            && path_segments(&path.path).is_some_and(|parts| {
                parts.last().is_some_and(|name| name == "Null")
                    && parts.iter().any(|name| name == "Value")
            })
        {
            return Ok("nil".to_owned());
        }
        if let Expr::Call(call) = expr
            && let Some(name) = path_last_name(&call.func)
        {
            let variant = name.rsplit("::").next().unwrap_or(&name);
            match (variant, kind) {
                ("new", StaticKind::Once) => return Ok("false".to_owned()),
                ("new", StaticKind::OnceLock | StaticKind::Lazy) => {
                    return Ok("nil".to_owned());
                }
                ("new", StaticKind::Mutex | StaticKind::RwLock) => {
                    let inner =
                        arg(&call.args.iter().collect::<Vec<_>>(), 0, call)?;
                    return Runtime::static_value(emitter_ref, inner);
                }
                ("new", StaticKind::Atomic) => {
                    let inner =
                        arg(&call.args.iter().collect::<Vec<_>>(), 0, call)?;
                    return Runtime::static_value(emitter_ref, inner);
                }
                _ => {}
            }
        }
        if let Expr::Struct(item) = expr {
            let mut fields = Vec::new();
            for field in &item.fields {
                let syn::Member::Named(name) = &field.member else {
                    return Err(Error::at(
                        field.member.span(),
                        "tuple structs are not supported in static initializers",
                    ));
                };
                let value = Runtime::static_value(emitter_ref, &field.expr)?;
                fields
                    .push(format!("{} = {value}", lua_key(&name.to_string())));
            }
            return Ok(format!("{{ {} }}", fields.join(", ")));
        }
        Runtime::static_value(emitter_ref, expr)
    }
}

fn strip_frame_markers(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| line.trim() != FRAME_START && line.trim() != FRAME_END)
        .collect()
}

impl Runtime {
    pub(crate) fn constants_rt<'emitter>(emitter_ref: &mut Emitter<'emitter>) {
        for (name, value) in emitter_ref.program.constants(&emitter_ref.module)
        {
            if let Some(entry) = constant(value) {
                emitter_ref.constants.insert(name.to_owned(), entry);
            }
        }
    }

    pub(crate) fn register_static_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        module: &str,
        name: &str,
    ) -> Result<StaticDef, Error> {
        let key = format!("{module}::{name}");
        if let Some(def) = emitter_ref.statics.get(&key) {
            return Ok(def.clone());
        }
        let item = emitter_ref
            .program
            .resolve_static(module, &[name.to_owned()])
            .map(|(_, item)| item.clone())
            .ok_or_else(|| {
                Error::at(
                    proc_macro2::Span::call_site(),
                    format!("unknown static `{name}` in a compilable handler"),
                )
            })?;
        let kind = static_kind(&item.ty);
        let init = Runtime::static_init_rt(emitter_ref, &item.expr, kind)?;
        let lua_name = format!("__static_{}", sanitize(&key));
        if let Expr::Tuple(items) = item.expr.as_ref() {
            let shapes = Runtime::tuple_shapes(
                emitter_ref,
                &items.elems.iter().cloned().collect::<Vec<_>>(),
            )?;
            emitter_ref
                .tuple_expr_shapes
                .insert(lua_name.clone(), shapes);
        }
        let def = StaticDef {
            name: lua_name,
            kind,
            init,
        };
        emitter_ref.statics.insert(key, def.clone());
        Ok(def)
    }

    pub(crate) fn static_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<String, Error> {
        let saved_out = std::mem::take(&mut emitter_ref.out);
        let saved_indent = emitter_ref.indent;
        emitter_ref.indent = 0;
        let result = Runtime::expr(emitter_ref, expr);
        let emitted = strip_frame_markers(&std::mem::replace(
            &mut emitter_ref.out,
            saved_out,
        ));
        emitter_ref.indent = saved_indent;
        let (text, _) = result?;
        let text = strip_frame_markers(&text);
        if emitted.trim().is_empty() {
            Ok(text)
        } else {
            Ok(format!("(function()\n{emitted}  return {text}\nend)()"))
        }
    }

    pub(crate) fn constant_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<Constant> {
        for scope in emitter_ref.constant_scopes.iter().rev() {
            if let Some(value) = scope.get(name) {
                return Some(value.clone());
            }
        }
        if let Some(value) = emitter_ref.constants.get(name) {
            return Some(value.clone());
        }
        None
    }

    pub(crate) fn module_constants_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        module: &str,
    ) -> Constants {
        let mut scope = HashMap::new();
        for (name, value) in emitter_ref.program.constants(module) {
            if let Some(entry) = constant(value) {
                scope.insert(name.to_owned(), entry);
            }
        }
        scope
    }

    pub(crate) fn local_static_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ItemStatic,
    ) -> Result<(), Error> {
        let kind = static_kind(&item.ty);
        let init = Runtime::static_init_rt(emitter_ref, &item.expr, kind)?;
        let name = format!(
            "__local_{}",
            Runtime::temp(emitter_ref,).trim_start_matches("__t")
        );
        Runtime::line(emitter_ref, &format!("local {name} = {init}"));
        if let Some(shapes) = emitter_ref.tuple_expr_shapes.get(&init).cloned()
        {
            emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
        }
        let guard =
            Runtime::guard_storage(emitter_ref, &item.ty, &emitter_ref.module);
        if let Some(scope) = emitter_ref.local_statics.last_mut() {
            scope.insert(
                item.ident.to_string(),
                LocalStatic { name, kind, guard },
            );
        }
        Ok(())
    }
}
