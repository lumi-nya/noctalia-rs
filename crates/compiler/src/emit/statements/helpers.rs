use super::*;

/// Places a loop body can write, so a presence proof from before the loop
/// cannot ride into later iterations.
pub(crate) struct MutationVisit {
    places: Vec<String>,
    aliases: HashMap<String, String>,
}

impl MutationVisit {
    pub(crate) fn resolve(&self, place: String) -> String {
        let mut place = place;
        for _ in 0..8 {
            let root = place.split('.').next().unwrap_or(&place).to_owned();
            let Some(backing) = self.aliases.get(&root) else {
                break;
            };
            place = format!("{}{}", backing, &place[root.len()..]);
        }
        place
    }

    pub(crate) fn record(&mut self, place: &Expr) {
        let place = target_place(place)
            .or_else(|| place_root(place))
            .map(|place| self.resolve(place));
        if let Some(place) = place
            && !self.places.contains(&place)
        {
            self.places.push(place);
        }
    }

    pub(crate) fn record_arg(&mut self, arg: &Expr) {
        match arg {
            Expr::Reference(reference) if reference.mutability.is_some() => {
                self.record(&reference.expr);
            }
            Expr::Reference(_) => {}
            Expr::Paren(paren) => self.record_arg(&paren.expr),
            Expr::Group(group) => self.record_arg(&group.expr),
            _ => {
                if let Some(place) = place_key(arg)
                    && let Some(root) = place.split('.').next()
                    && self.aliases.contains_key(root)
                {
                    self.record(arg);
                }
            }
        }
    }
}

impl syn::visit::Visit<'_> for MutationVisit {
    fn visit_block(&mut self, block: &syn::Block) {
        let saved = self.aliases.clone();
        syn::visit::visit_block(self, block);
        self.aliases = saved;
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        syn::visit::visit_stmt(self, stmt);
        if let Stmt::Local(local) = stmt
            && let Pat::Ident(pat) = &local.pat
        {
            let name = pat.ident.to_string();
            self.aliases.remove(&name);
            // The frontend strips `&` from a reference binding, so a plain
            // place initializer is an alias candidate here.
            if let Some(init) = &local.init
                && let Some(place) = place_key(&init.expr)
            {
                let place = self.resolve(place);
                self.aliases.insert(name, place);
            }
        }
    }
    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Assign(assign) => self.record(&assign.left),
            Expr::MethodCall(call) => {
                let method = call.method.to_string();
                if !NON_MUTATING_METHODS.contains(&method.as_str())
                    && !matches!(
                        method.as_str(),
                        "is_some" | "is_none" | "is_ok" | "is_err"
                    )
                {
                    self.record(&call.receiver);
                }
                for arg in &call.args {
                    self.record_arg(arg);
                }
            }
            Expr::Call(call) => {
                for arg in &call.args {
                    self.record_arg(arg);
                }
            }
            Expr::Binary(binary)
                if matches!(
                    binary.op,
                    BinOp::AddAssign(_)
                        | BinOp::SubAssign(_)
                        | BinOp::MulAssign(_)
                        | BinOp::DivAssign(_)
                        | BinOp::RemAssign(_)
                        | BinOp::BitXorAssign(_)
                        | BinOp::BitAndAssign(_)
                        | BinOp::BitOrAssign(_)
                        | BinOp::ShlAssign(_)
                        | BinOp::ShrAssign(_)
                ) =>
            {
                self.record(&binary.left);
            }
            _ => {}
        }
        syn::visit::visit_expr(self, expr);
    }
}

pub(crate) fn loop_mutation_places(
    expr: &Expr,
    aliases: HashMap<String, String>,
) -> Vec<String> {
    let mut visitor = MutationVisit {
        places: Vec::new(),
        aliases,
    };
    visitor.visit_expr(expr);
    visitor.places
}

pub(crate) fn loop_mutation_places_block(
    block: &syn::Block,
    aliases: HashMap<String, String>,
) -> Vec<String> {
    let mut visitor = MutationVisit {
        places: Vec::new(),
        aliases,
    };
    visitor.visit_block(block);
    visitor.places
}

pub(crate) struct EscapeVisit {
    pub(crate) names: BTreeSet<String>,
    pub(crate) escaped: BTreeSet<String>,
    pub(crate) through: bool,
}

impl syn::visit::Visit<'_> for EscapeVisit {
    fn visit_block(&mut self, _block: &syn::Block) {}

    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Path(path) => {
                if let Some(ident) = path.path.get_ident() {
                    let name = ident.to_string();
                    if self.names.contains(&name) && !self.through {
                        self.escaped.insert(name);
                    }
                }
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&unary.expr);
                self.through = saved;
            }
            Expr::Field(field) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&field.base);
                self.through = saved;
            }
            Expr::Index(index) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&index.expr);
                self.through = saved;
                self.through = false;
                self.visit_expr(&index.index);
                self.through = saved;
            }
            Expr::MethodCall(call) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&call.receiver);
                self.through = saved;
                for argument in &call.args {
                    self.through = false;
                    self.visit_expr(argument);
                }
                self.through = saved;
            }
            Expr::Assign(assign) => {
                let saved = self.through;
                self.through = false;
                self.visit_expr(&assign.left);
                self.visit_expr(&assign.right);
                self.through = saved;
            }
            Expr::Block(_) | Expr::Loop(_) => {}
            Expr::ForLoop(item) => {
                self.visit_expr(&item.expr);
            }
            Expr::While(item) => {
                self.visit_expr(&item.cond);
            }
            _ => {
                let saved = self.through;
                self.through = false;
                syn::visit::visit_expr(self, expr);
                self.through = saved;
            }
        }
    }
}

pub(crate) struct BreakVisit {
    pub(crate) found: bool,
}

impl syn::visit::Visit<'_> for BreakVisit {
    fn visit_expr_break(&mut self, _node: &syn::ExprBreak) {
        self.found = true;
    }

    fn visit_expr_continue(&mut self, _node: &syn::ExprContinue) {
        self.found = true;
    }
}

pub(crate) fn condition_contains_let(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Let(_) => true,
        Expr::Binary(binary) => {
            condition_contains_let(&binary.left)
                || condition_contains_let(&binary.right)
        }
        Expr::Unary(unary) => condition_contains_let(&unary.expr),
        _ => false,
    }
}

pub(crate) struct TypedPattern {
    pub(crate) label: Option<String>,
    pub(crate) bindings: Vec<String>,
    pub(crate) wild: bool,
    pub(crate) unknown: bool,
    pub(crate) unknown_binding: Option<String>,
}

impl TypedPattern {
    pub(crate) fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }
}

pub(crate) fn typed_patterns(
    pattern: &Pat,
) -> Result<Vec<TypedPattern>, Error> {
    match pattern {
        Pat::Paren(paren) => typed_patterns(&paren.pat),
        Pat::Or(or) => {
            let mut result = Vec::new();
            for case in &or.cases {
                result.extend(typed_patterns(case)?);
            }
            Ok(result)
        }
        Pat::Wild(_) => Ok(vec![TypedPattern {
            label: None,
            bindings: Vec::new(),
            wild: true,
            unknown: false,
            unknown_binding: None,
        }]),
        Pat::Path(path) => {
            let name = path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default();
            if name == "Unknown" {
                return Ok(vec![TypedPattern {
                    label: None,
                    bindings: Vec::new(),
                    wild: false,
                    unknown: true,
                    unknown_binding: None,
                }]);
            }
            let label = events::variant_label(&name).ok_or_else(|| {
                Error::at(
                    path.span(),
                    format!("typed event variant `{name}` is not recognized"),
                )
            })?;
            Ok(vec![TypedPattern {
                label: Some(label.to_owned()),
                bindings: Vec::new(),
                wild: false,
                unknown: false,
                unknown_binding: None,
            }])
        }
        Pat::TupleStruct(item) => {
            let name = item
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default();
            if name == "Unknown" {
                let unknown_binding =
                    item.elems.first().and_then(|element| match element {
                        Pat::Ident(ident) => Some(ident.ident.to_string()),
                        _ => None,
                    });
                return Ok(vec![TypedPattern {
                    label: None,
                    bindings: Vec::new(),
                    wild: false,
                    unknown: true,
                    unknown_binding,
                }]);
            }
            let label = events::variant_label(&name).ok_or_else(|| {
                Error::at(
                    item.span(),
                    format!("typed event variant `{name}` is not recognized"),
                )
            })?;
            let mut bindings = Vec::new();
            for element in &item.elems {
                match element {
                    Pat::Ident(ident) => {
                        bindings.push(ident.ident.to_string());
                    }
                    Pat::Wild(_) => {}
                    other => {
                        return Err(Error::at(
                            other.span(),
                            "typed event payload must bind a plain name",
                        ));
                    }
                }
            }
            Ok(vec![TypedPattern {
                label: Some(label.to_owned()),
                bindings,
                wild: false,
                unknown: false,
                unknown_binding: None,
            }])
        }
        other => Err(Error::at(
            other.span(),
            "typed event match only supports enum variants and wildcards",
        )),
    }
}
