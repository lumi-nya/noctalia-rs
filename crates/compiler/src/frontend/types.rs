//! Types, signatures and trait tables for the typed frontend.
//!
//! The inference here is deliberately partial. It proves the receiver of a
//! user method call and the arguments of a generic call. Anything it cannot
//! prove stays unknown and the caller fails closed instead of guessing.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use syn::{Expr, File, Item, Pat, ReturnType, Type};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Ty {
    Named(String),
    Generic(String),
    Ref(Box<Ty>),
    Tuple(Vec<Ty>),
    Bool,
    Int,
    Float,
    Char,
    Str,
    Void,
    Unknown,
}

impl Ty {
    pub(super) fn from_type(ty: &Type) -> Self {
        match ty {
            Type::Reference(reference) => {
                Self::Ref(Box::new(Self::from_type(&reference.elem)))
            }
            Type::Tuple(tuple) => {
                Self::Tuple(tuple.elems.iter().map(Self::from_type).collect())
            }
            Type::Path(path) => {
                let Some(segment) = path.path.segments.last() else {
                    return Self::Unknown;
                };
                let name = segment.ident.to_string();
                if matches!(
                    name.as_str(),
                    "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
                ) && let syn::PathArguments::AngleBracketed(arguments) =
                    &segment.arguments
                    && let Some(syn::GenericArgument::Type(inner)) =
                        arguments.args.iter().find(|arg| {
                            matches!(arg, syn::GenericArgument::Type(_))
                        })
                {
                    return Self::from_type(inner);
                }
                match name.as_str() {
                    "bool" => Self::Bool,
                    "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8"
                    | "u16" | "u32" | "u64" | "u128" | "usize" => {
                        Self::Named(name)
                    }
                    "f32" | "f64" => Self::Float,
                    "char" => Self::Char,
                    "str" | "String" => Self::Str,
                    "()" => Self::Void,
                    _ => Self::Named(name),
                }
            }
            _ => Self::Unknown,
        }
    }

    pub(super) fn base(&self) -> Option<&str> {
        match self {
            Self::Ref(inner) => inner.base(),
            Self::Named(name) => Some(name),
            _ => None,
        }
    }
    /// Reads a type where generic parameter names are known.
    pub(super) fn from_param_type(
        ty: &Type,
        params: &BTreeSet<String>,
    ) -> Self {
        match ty {
            Type::Path(path) => {
                if let Some(ident) = path.path.get_ident()
                    && params.contains(&ident.to_string())
                {
                    return Self::Generic(ident.to_string());
                }
                Self::from_type(ty)
            }
            Type::Reference(reference) => Self::Ref(Box::new(
                Self::from_param_type(&reference.elem, params),
            )),
            Type::Tuple(tuple) => Self::Tuple(
                tuple
                    .elems
                    .iter()
                    .map(|item| Self::from_param_type(item, params))
                    .collect(),
            ),
            _ => Self::from_type(ty),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct FnSig {
    pub(super) params: Vec<Ty>,
    pub(super) ret: Ty,
    pub(super) types: Vec<String>,
    pub(super) consts: Vec<(String, Option<super::consts::IntType>)>,
}

impl FnSig {
    fn new(sig: &syn::Signature) -> Self {
        let mut types = Vec::new();
        let mut consts = Vec::new();
        for param in &sig.generics.params {
            match param {
                syn::GenericParam::Type(param) => {
                    types.push(param.ident.to_string())
                }
                syn::GenericParam::Const(param) => consts.push((
                    param.ident.to_string(),
                    super::consts::int_type(&param.ty),
                )),
                syn::GenericParam::Lifetime(_) => {}
            }
        }
        let names = types.iter().cloned().collect::<BTreeSet<_>>();
        let params = sig
            .inputs
            .iter()
            .filter_map(|input| match input {
                syn::FnArg::Typed(arg) => {
                    Some(Ty::from_param_type(&arg.ty, &names))
                }
                syn::FnArg::Receiver(_) => None,
            })
            .collect();
        let ret = match &sig.output {
            ReturnType::Default => Ty::Void,
            ReturnType::Type(_, ty) => Ty::from_param_type(ty, &names),
        };
        Self {
            params,
            ret,
            types,
            consts,
        }
    }

    pub(super) fn generic(&self) -> bool {
        !self.types.is_empty() || !self.consts.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Signatures {
    pub(super) functions: BTreeMap<String, FnSig>,
    pub(super) statics: BTreeMap<String, Type>,
    pub(super) fields: BTreeMap<String, BTreeMap<String, Type>>,
    pub(super) type_params: BTreeMap<String, Vec<String>>,
}

impl Signatures {
    pub(super) fn new(files: &[File]) -> Self {
        let mut result = Self::default();
        for file in files {
            for item in &file.items {
                if super::item_cfg_test_disabled(item) {
                    continue;
                }
                match item {
                    Item::Fn(item) => {
                        result
                            .functions
                            .entry(item.sig.ident.to_string())
                            .or_insert_with(|| FnSig::new(&item.sig));
                    }
                    Item::Static(item) => {
                        result
                            .statics
                            .entry(item.ident.to_string())
                            .or_insert_with(|| (*item.ty).clone());
                    }
                    Item::Struct(item)
                        if matches!(item.fields, syn::Fields::Named(_)) =>
                    {
                        let named = match &item.fields {
                            syn::Fields::Named(named) => Some(
                                named
                                    .named
                                    .iter()
                                    .map(|field| {
                                        (
                                            field
                                                .ident
                                                .clone()
                                                .map(|ident| ident.to_string()),
                                            field.ty.clone(),
                                        )
                                    })
                                    .collect::<Vec<_>>(),
                            ),
                            _ => None,
                        };
                        if let Some(fields) = named {
                            result
                                .fields
                                .entry(item.ident.to_string())
                                .or_insert_with(|| {
                                    fields
                                        .into_iter()
                                        .filter_map(|(name, ty)| {
                                            name.map(|name| (name, ty))
                                        })
                                        .collect()
                                });
                        }
                        result
                            .type_params
                            .entry(item.ident.to_string())
                            .or_insert_with(|| {
                                item.generics
                                    .params
                                    .iter()
                                    .filter_map(|param| match param {
                                        syn::GenericParam::Type(param) => {
                                            Some(param.ident.to_string())
                                        }
                                        _ => None,
                                    })
                                    .collect()
                            });
                    }
                    _ => {}
                }
            }
        }
        result
    }

    pub(super) fn get(&self, name: &str) -> Option<&FnSig> {
        self.functions.get(name)
    }

    /// Adds entries this table does not have yet. Building a table for one
    /// file first and overlaying the rest keeps module-local definitions
    /// ahead of same-name definitions in sibling files.
    pub(super) fn overlay_missing(&mut self, other: &Signatures) {
        for (name, sig) in &other.functions {
            self.functions
                .entry(name.clone())
                .or_insert_with(|| sig.clone());
        }
        for (name, ty) in &other.statics {
            self.statics
                .entry(name.clone())
                .or_insert_with(|| ty.clone());
        }
        for (name, fields) in &other.fields {
            self.type_params.entry(name.clone()).or_insert_with(|| {
                other.type_params.get(name).cloned().unwrap_or_default()
            });
            self.fields
                .entry(name.clone())
                .or_insert_with(|| fields.clone());
        }
    }
}

#[derive(Clone)]
pub(super) struct MethodDef {
    pub(super) body: syn::Block,
    pub(super) params: Vec<String>,
}

#[derive(Default)]
pub(super) struct Traits {
    pub(super) methods: BTreeMap<String, String>,
    pub(super) bounds: BTreeMap<String, String>,
    pub(super) defined: BTreeSet<String>,
    pub(super) impls: BTreeSet<(String, String)>,
    pub(super) derived: BTreeMap<String, BTreeSet<String>>,
}

impl Traits {
    pub(super) fn new(files: &[File]) -> Self {
        let mut result = Self::default();
        for file in files {
            for item in &file.items {
                if super::item_cfg_test_disabled(item) {
                    continue;
                }
                if let Item::Trait(item) = item {
                    let name = item.ident.to_string();
                    result.defined.insert(name.clone());
                    for member in &item.items {
                        if let syn::TraitItem::Fn(function) = member {
                            result.methods.insert(
                                function.sig.ident.to_string(),
                                name.clone(),
                            );
                        }
                    }
                }
                if let Item::Fn(item) = item {
                    for param in &item.sig.generics.params {
                        if let syn::GenericParam::Type(param) = param {
                            for bound in &param.bounds {
                                if let syn::TypeParamBound::Trait(bound) = bound
                                    && let Some(last) =
                                        bound.path.segments.last()
                                {
                                    result.bounds.insert(
                                        param.ident.to_string(),
                                        last.ident.to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
                if let Item::Impl(item) = item
                    && item.trait_.is_some()
                    && let Some(trait_path) = &item.trait_
                    && let Some(trait_name) = trait_path.0.segments.last()
                    && let Some(class) =
                        super::consts::class_name(&item.self_ty)
                {
                    result.impls.insert((class, trait_name.ident.to_string()));
                }
                let derived_owner = match item {
                    Item::Struct(item) => Some((
                        item.ident.to_string(),
                        super::names::derive_traits(&item.attrs),
                    )),
                    Item::Enum(item) => Some((
                        item.ident.to_string(),
                        super::names::derive_traits(&item.attrs),
                    )),
                    _ => None,
                };
                if let Some((owner, traits)) = derived_owner {
                    result.derived.entry(owner).or_default().extend(traits);
                }
            }
        }
        result
    }

    pub(super) fn is_method(&self, name: &str) -> bool {
        self.methods.contains_key(name)
    }

    /// True only when an explicit trait impl, a derive, or a known std impl
    /// proves `trait_name` for `class`. Nothing is guessed from a bound.
    pub(super) fn proven(&self, class: &str, trait_name: &str) -> bool {
        self.impls
            .contains(&(class.to_owned(), trait_name.to_owned()))
            || self
                .derived
                .get(class)
                .is_some_and(|traits| traits.contains(trait_name))
            || std_proven(class, trait_name)
            || (trait_name == "ToString" && self.proven_one(class, "Display"))
    }

    fn proven_one(&self, class: &str, trait_name: &str) -> bool {
        self.impls
            .contains(&(class.to_owned(), trait_name.to_owned()))
            || self
                .derived
                .get(class)
                .is_some_and(|traits| traits.contains(trait_name))
            || std_proven(class, trait_name)
    }
}

const INT_TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64",
    "u128", "usize",
];

/// Std trait impls the frontend can name without guessing. A class outside
/// this table needs an explicit impl or a derive in the crate.
pub(super) fn std_proven(class: &str, trait_name: &str) -> bool {
    let primitive = INT_TYPES.contains(&class)
        || matches!(class, "bool" | "char" | "f32" | "f64");
    match trait_name {
        "Default" => {
            primitive
                || matches!(
                    class,
                    "String"
                        | "Vec"
                        | "VecDeque"
                        | "Option"
                        | "Box"
                        | "HashMap"
                        | "HashSet"
                        | "BTreeMap"
                        | "BTreeSet"
                        | "PathBuf"
                        | "OsString"
                        | "CString"
                        | "Cow"
                        | "Rc"
                        | "Arc"
                        | "Value"
                        | "Ordering"
                        | "SystemTime"
                        | "Duration"
                )
        }
        "Clone" => {
            primitive
                || matches!(
                    class,
                    "str"
                        | "String"
                        | "Vec"
                        | "VecDeque"
                        | "Option"
                        | "Box"
                        | "HashMap"
                        | "HashSet"
                        | "BTreeMap"
                        | "BTreeSet"
                        | "PathBuf"
                        | "Path"
                        | "OsString"
                        | "OsStr"
                        | "CString"
                        | "Cow"
                        | "Rc"
                        | "Arc"
                        | "Value"
                        | "Ordering"
                        | "Duration"
                        | "SystemTime"
                )
        }
        "ToOwned" => {
            primitive
                || matches!(
                    class,
                    "str"
                        | "String"
                        | "Vec"
                        | "VecDeque"
                        | "Option"
                        | "Box"
                        | "Path"
                        | "PathBuf"
                        | "OsStr"
                        | "OsString"
                        | "Value"
                )
        }
        "ToString" | "Display" => {
            primitive
                || matches!(
                    class,
                    "str"
                        | "String"
                        | "Path"
                        | "PathBuf"
                        | "OsString"
                        | "Value"
                        | "Ordering"
                )
        }
        _ => false,
    }
}

/// All inherent and trait impl methods, keyed by `(receiver, method)`.
pub(super) type MethodTable = BTreeMap<(String, String), MethodDef>;

pub(super) fn methods(files: &[File]) -> Result<MethodTable, crate::Error> {
    let mut result = BTreeMap::new();
    for file in files {
        for item in &file.items {
            if super::item_cfg_test_disabled(item) {
                continue;
            }
            let Item::Impl(item) = item else {
                continue;
            };
            let Some(class) = super::consts::class_name(&item.self_ty) else {
                continue;
            };
            for member in &item.items {
                if let syn::ImplItem::Fn(function) = member {
                    if super::cfg_test_disabled(&function.attrs) {
                        continue;
                    }
                    let key = (class.clone(), function.sig.ident.to_string());
                    if result.contains_key(&key) {
                        return Err(crate::Error::at(
                            function.sig.ident.span(),
                            format!(
                                "more than one impl defines `{}` for `{class}`; the typed frontend needs one impl per method name",
                                function.sig.ident
                            ),
                        ));
                    }
                    result.insert(
                        (class.clone(), function.sig.ident.to_string()),
                        MethodDef {
                            body: function.block.clone(),
                            params: function
                                .sig
                                .inputs
                                .iter()
                                .filter_map(|input| match input {
                                    syn::FnArg::Typed(arg) => {
                                        super::names::pattern_name(&arg.pat)
                                    }
                                    syn::FnArg::Receiver(_) => None,
                                })
                                .collect(),
                        },
                    );
                }
            }
        }
    }
    Ok(result)
}

/// The head name and type arguments of a path type, looking through
/// references and parentheses.
fn type_head(ty: &Type) -> Option<(String, Vec<Type>)> {
    match ty {
        Type::Reference(reference) => type_head(&reference.elem),
        Type::Paren(paren) => type_head(&paren.elem),
        Type::Group(group) => type_head(&group.elem),
        Type::Path(path) => {
            let segment = path.path.segments.last()?;
            let args = match &segment.arguments {
                syn::PathArguments::AngleBracketed(arguments) => arguments
                    .args
                    .iter()
                    .filter_map(|arg| match arg {
                        syn::GenericArgument::Type(inner) => {
                            Some(inner.clone())
                        }
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some((segment.ident.to_string(), args))
        }
        _ => None,
    }
}

/// The declared type behind a static, a struct field, or a once lock
/// initializer the signatures prove. Anything else stays unproven.
fn syn_place_type(
    expr: &Expr,
    locals: &HashMap<String, Ty>,
    signatures: &Signatures,
) -> Option<Type> {
    match expr {
        Expr::Reference(reference) => {
            syn_place_type(&reference.expr, locals, signatures)
        }
        Expr::Paren(paren) => syn_place_type(&paren.expr, locals, signatures),
        Expr::Group(group) => syn_place_type(&group.expr, locals, signatures),
        Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Deref(_)) => {
            syn_place_type(&unary.expr, locals, signatures)
        }
        Expr::Path(path) => {
            let ident = path.path.get_ident()?;
            if locals.contains_key(&ident.to_string()) {
                return None;
            }
            signatures.statics.get(&ident.to_string()).cloned()
        }
        Expr::Field(field) => {
            let syn::Member::Named(member) = &field.member else {
                return None;
            };
            let class =
                infer(&field.base, locals, signatures).base()?.to_owned();
            signatures
                .fields
                .get(&class)?
                .get(&member.to_string())
                .cloned()
        }
        Expr::MethodCall(call)
            if matches!(call.method.to_string().as_str(), "get_or_init") =>
        {
            let ty = syn_place_type(&call.receiver, locals, signatures)?;
            let (head, args) = type_head(&ty)?;
            if matches!(head.as_str(), "OnceLock" | "LazyLock") {
                args.into_iter().next()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The type a lock guard dereferences to, proven from the lock place type.
/// A guard is represented as a reference to the wrapped type, matching how
/// references already infer.
fn lock_inner_ty(
    place: &Expr,
    locals: &HashMap<String, Ty>,
    signatures: &Signatures,
) -> Option<Ty> {
    fn inner_of(ty: &Type) -> Option<Ty> {
        let (head, args) = type_head(ty)?;
        match head.as_str() {
            "Mutex" | "RwLock" => args.first().map(|arg| Ty::from_type(arg)),
            "OnceLock" | "LazyLock" => args.first().and_then(inner_of),
            _ => None,
        }
    }
    let ty = syn_place_type(place, locals, signatures)?;
    inner_of(&ty)
}
/// Infers the type of an expression from locals and known signatures.
pub(super) fn infer(
    expr: &Expr,
    locals: &HashMap<String, Ty>,
    signatures: &Signatures,
) -> Ty {
    match expr {
        Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Str(_) => Ty::Str,
            syn::Lit::Bool(_) => Ty::Bool,
            syn::Lit::Int(int) => {
                if int.suffix().is_empty() {
                    Ty::Int
                } else {
                    Ty::Named(int.suffix().to_owned())
                }
            }
            syn::Lit::Float(_) => Ty::Float,
            syn::Lit::Char(_) => Ty::Char,
            _ => Ty::Unknown,
        },
        Expr::Path(path) => path
            .path
            .get_ident()
            .and_then(|ident| {
                locals.get(&ident.to_string()).cloned().or_else(|| {
                    signatures
                        .statics
                        .get(&ident.to_string())
                        .map(|ty| Ty::from_type(ty))
                })
            })
            .unwrap_or_else(|| {
                path.path
                    .segments
                    .last()
                    .map(|segment| Ty::Named(segment.ident.to_string()))
                    .unwrap_or(Ty::Unknown)
            }),
        Expr::Reference(reference) => {
            Ty::Ref(Box::new(infer(&reference.expr, locals, signatures)))
        }
        Expr::Struct(value) => Ty::Named(
            value
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default(),
        ),
        Expr::Call(call) => match call.func.as_ref() {
            Expr::Path(path) => path
                .path
                .get_ident()
                .and_then(|ident| signatures.get(&ident.to_string()))
                .map(|sig| sig.ret.clone())
                .unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        },
        Expr::MethodCall(call) => {
            let receiver = infer(&call.receiver, locals, signatures);
            if receiver == Ty::Unknown {
                return Ty::Unknown;
            }
            match call.method.to_string().as_str() {
                "to_string" | "as_str" | "trim" | "to_lowercase"
                | "to_uppercase" => Ty::Str,
                "clone" | "to_owned" | "unwrap_or_default" | "unwrap_or"
                | "get" => receiver,
                "push" | "insert" | "remove" | "clear" => Ty::Void,
                "lock" | "read" | "write" => {
                    lock_inner_ty(&call.receiver, locals, signatures)
                        .map(|inner| Ty::Ref(Box::new(inner)))
                        .unwrap_or(Ty::Unknown)
                }
                "unwrap" | "expect" => {
                    match infer(&call.receiver, locals, signatures) {
                        Ty::Ref(inner) => Ty::Ref(inner),
                        _ => Ty::Unknown,
                    }
                }
                "as_ref" | "as_deref" => {
                    match syn_place_type(&call.receiver, locals, signatures) {
                        Some(ty) => match type_head(&ty) {
                            Some((head, args))
                                if matches!(
                                    head.as_str(),
                                    "Option" | "Result"
                                ) =>
                            {
                                match args.first() {
                                    Some(inner) => {
                                        Ty::Ref(Box::new(Ty::from_type(inner)))
                                    }
                                    None => Ty::Unknown,
                                }
                            }
                            _ => Ty::Ref(Box::new(Ty::from_type(&ty))),
                        },
                        None => Ty::Unknown,
                    }
                }
                _ => Ty::Unknown,
            }
        }
        Expr::Macro(mac) => mac
            .mac
            .path
            .get_ident()
            .map(|ident| match ident.to_string().as_str() {
                "vec" => Ty::Named("Vec".to_owned()),
                "json" => Ty::Named("Value".to_owned()),
                _ => Ty::Unknown,
            })
            .unwrap_or(Ty::Unknown),
        Expr::Tuple(tuple) => Ty::Tuple(
            tuple
                .elems
                .iter()
                .map(|expr| infer(expr, locals, signatures))
                .collect(),
        ),
        Expr::Binary(binary) => match binary.op {
            syn::BinOp::Eq(_)
            | syn::BinOp::Ne(_)
            | syn::BinOp::Lt(_)
            | syn::BinOp::Le(_)
            | syn::BinOp::Gt(_)
            | syn::BinOp::Ge(_)
            | syn::BinOp::And(_)
            | syn::BinOp::Or(_) => Ty::Bool,
            _ => Ty::Int,
        },
        Expr::If(value) if value.else_branch.is_none() => Ty::Void,
        Expr::If(value) => value
            .then_branch
            .stmts
            .last()
            .and_then(|statement| match statement {
                syn::Stmt::Expr(expr, _) => {
                    Some(infer(expr, locals, signatures))
                }
                _ => None,
            })
            .unwrap_or(Ty::Unknown),
        Expr::Block(block) => block
            .block
            .stmts
            .last()
            .and_then(|statement| match statement {
                syn::Stmt::Expr(expr, _) => {
                    Some(infer(expr, locals, signatures))
                }
                _ => None,
            })
            .unwrap_or(Ty::Unknown),
        Expr::Paren(paren) => infer(&paren.expr, locals, signatures),
        Expr::Group(group) => infer(&group.expr, locals, signatures),
        Expr::Field(field) => {
            let receiver = infer(&field.base, locals, signatures);
            match (&field.member, receiver.base()) {
                (syn::Member::Named(name), Some(class)) => signatures
                    .fields
                    .get(class)
                    .and_then(|fields| fields.get(&name.to_string()))
                    .and_then(|ty| {
                        let bare_param = match ty {
                            Type::Path(path) => path
                                .path
                                .get_ident()
                                .map(|ident| ident.to_string())
                                .is_some_and(|name| {
                                    signatures
                                        .type_params
                                        .get(class)
                                        .is_some_and(|params| {
                                            params.contains(&name)
                                        })
                                }),
                            _ => false,
                        };
                        if bare_param {
                            None
                        } else {
                            Some(Ty::from_type(ty))
                        }
                    })
                    .unwrap_or(Ty::Unknown),
                _ => Ty::Unknown,
            }
        }
        _ => Ty::Unknown,
    }
}

/// Collects the types of locals visible in a function body.
pub(super) fn locals(
    sig: &syn::Signature,
    block: &syn::Block,
    signatures: &Signatures,
) -> HashMap<String, Ty> {
    let mut result = HashMap::new();
    let generic_names = sig
        .generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Type(param) => Some(param.ident.to_string()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    for input in &sig.inputs {
        if let syn::FnArg::Typed(arg) = input
            && let syn::Pat::Ident(ident) = arg.pat.as_ref()
        {
            result.insert(
                ident.ident.to_string(),
                Ty::from_param_type(&arg.ty, &generic_names),
            );
        }
    }
    for statement in &block.stmts {
        let syn::Stmt::Local(local) = statement else {
            continue;
        };
        let (pattern, annotation) = match &local.pat {
            Pat::Type(typed) => (typed.pat.as_ref(), Some(typed.ty.as_ref())),
            other => (other, None),
        };
        if let Pat::Ident(ident) = pattern {
            let ty = annotation
                .map(|ty| Ty::from_param_type(ty, &generic_names))
                .or_else(|| {
                    local
                        .init
                        .as_ref()
                        .map(|init| infer(&init.expr, &result, signatures))
                })
                .unwrap_or(Ty::Unknown);
            result.insert(ident.ident.to_string(), ty);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_struct_receivers_from_local_declarations() {
        let file = syn::parse_file(
            "struct A; fn main() { let a = A; let b = &a; let flag = true; }",
        )
        .expect("parse");
        let signatures = Signatures::new(std::slice::from_ref(&file));
        let Some(function) = file.items.iter().find_map(|item| match item {
            Item::Fn(item) if item.sig.ident == "main" => Some(item),
            _ => None,
        }) else {
            panic!("no main");
        };
        assert!(function.block.stmts.len() >= 3);
        let _ = function;
        let scope = locals(&function.sig, &function.block, &signatures);
        assert_eq!(scope.get("a"), Some(&Ty::Named("A".to_owned())));
        assert_eq!(
            scope.get("b"),
            Some(&Ty::Ref(Box::new(Ty::Named("A".to_owned()))))
        );
        assert_eq!(scope.get("flag"), Some(&Ty::Bool));
    }

    #[test]
    fn duplicate_impl_methods_fail_closed() {
        let file = syn::parse_file(
            "struct A; trait One { fn go(&self); } trait Two { fn go(&self); } impl One for A { fn go(&self) {} } impl Two for A { fn go(&self) {} }",
        )
        .expect("parse");
        let error = match methods(std::slice::from_ref(&file)) {
            Ok(_) => panic!("two impls define the same method"),
            Err(error) => error,
        };
        assert!(error.message.contains("more than one impl"), "{error:?}");
        assert!(error.line > 0);
    }

    #[test]
    fn generic_parameters_inside_references_are_recognised() {
        let file = syn::parse_file("fn show<T>(value: &T) -> &T { value }")
            .expect("parse");
        let signatures = Signatures::new(std::slice::from_ref(&file));
        let signature = signatures.get("show").expect("signature");
        assert!(
            matches!(signature.params.first(), Some(Ty::Ref(inner)) if matches!(**inner, Ty::Generic(_))),
            "{:?}",
            signature.params
        );
    }

    #[test]
    fn an_integer_literal_keeps_its_suffix() {
        let file =
            syn::parse_file("fn f() { let _ = id(1u8); }").expect("parse");
        let signatures = Signatures::new(std::slice::from_ref(&file));
        let Some(function) = file.items.iter().find_map(|item| match item {
            Item::Fn(item) => Some(item),
            _ => None,
        }) else {
            panic!("no function");
        };
        let scope = locals(&function.sig, &function.block, &signatures);
        let argument = match &function.block.stmts[0] {
            syn::Stmt::Local(local) => {
                local.init.as_ref().and_then(|init| match &*init.expr {
                    Expr::Call(call) => call
                        .args
                        .first()
                        .map(|arg| infer(arg, &scope, &signatures)),
                    _ => None,
                })
            }
            _ => None,
        };
        assert_eq!(argument, Some(Ty::Named("u8".to_owned())));
    }

    #[test]
    fn infers_fields_through_lock_guards() {
        let file = syn::parse_file(
            "use std::sync::{Mutex, MutexGuard}; struct S { name: String } static LOCK: Mutex<S> = Mutex::new(S { name: String::new() }); fn main(guard: MutexGuard<S>) { let a = guard.name.clone(); let b = LOCK.lock().unwrap().name.clone(); }",
        )
        .expect("parse");
        let signatures = Signatures::new(std::slice::from_ref(&file));
        let Some(function) = file.items.iter().find_map(|item| match item {
            Item::Fn(item) if item.sig.ident == "main" => Some(item),
            _ => None,
        }) else {
            panic!("no main");
        };
        let scope = locals(&function.sig, &function.block, &signatures);
        assert_eq!(scope.get("a"), Some(&Ty::Str), "{scope:?}");
        assert_eq!(scope.get("b"), Some(&Ty::Str), "{scope:?}");
    }

    #[test]
    fn unknown_field_through_lock_stays_unknown() {
        let file = syn::parse_file(
            "use std::sync::Mutex; struct S { name: String } static LOCK: Mutex<S> = Mutex::new(S { name: String::new() }); fn main() { let b = LOCK.lock().unwrap().nope.clone(); }",
        )
        .expect("parse");
        let signatures = Signatures::new(std::slice::from_ref(&file));
        let Some(function) = file.items.iter().find_map(|item| match item {
            Item::Fn(item) if item.sig.ident == "main" => Some(item),
            _ => None,
        }) else {
            panic!("no main");
        };
        let scope = locals(&function.sig, &function.block, &signatures);
        assert_eq!(scope.get("b"), Some(&Ty::Unknown), "{scope:?}");
    }
}
