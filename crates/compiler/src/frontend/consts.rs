//! Const evaluation for the typed frontend.
//!
//! A const is lowered only when its integer width, signedness and value are
//! known. Overflow, division by zero, unknown paths and unsupported forms are
//! positioned errors instead of silently wrapping.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::Span;
use quote::ToTokens;
use syn::spanned::Spanned;
use syn::visit_mut::{self, VisitMut};
use syn::{BinOp, Expr, File, Item, Lit, Type, UnOp};

use crate::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IntType {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    U128,
    I128,
}

impl IntType {
    fn min(self) -> i128 {
        match self {
            Self::I8 => i8::MIN.into(),
            Self::I16 => i16::MIN.into(),
            Self::I32 => i32::MIN.into(),
            Self::I64 => i64::MIN.into(),
            Self::Isize => i64::MIN.into(),
            Self::I128 => i128::MIN,
            _ => 0,
        }
    }

    fn max(self) -> i128 {
        match self {
            Self::I8 => i8::MAX.into(),
            Self::I16 => i16::MAX.into(),
            Self::I32 => i32::MAX.into(),
            Self::I64 | Self::Isize => i64::MAX.into(),
            Self::U8 => u8::MAX.into(),
            Self::U16 => u16::MAX.into(),
            Self::U32 => u32::MAX.into(),
            Self::U64 | Self::Usize => u64::MAX.into(),
            Self::U128 | Self::I128 => i128::MAX,
        }
    }

    fn signed(self) -> bool {
        matches!(
            self,
            Self::I8
                | Self::I16
                | Self::I32
                | Self::I64
                | Self::Isize
                | Self::I128
        )
    }

    fn bits(self) -> u32 {
        match self {
            Self::I8 | Self::U8 => 8,
            Self::I16 | Self::U16 => 16,
            Self::I32 | Self::U32 => 32,
            Self::I64 | Self::Isize | Self::U64 | Self::Usize => 64,
            Self::U128 | Self::I128 => 128,
        }
    }
}

/// A declared const type with its width, element type, and length proven.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DeclaredType {
    Int(IntType),
    Float,
    Bool,
    Str,
    Array(Box<DeclaredType>, usize),
    Slice(Box<DeclaredType>),
    Tuple(Vec<DeclaredType>),
    Ref(Box<DeclaredType>),
    Invalid,
}

impl DeclaredType {
    fn deref(&self) -> &Self {
        match self {
            Self::Ref(inner) => inner.deref(),
            _ => self,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ConstValue {
    Int(i128, IntType, bool),
    Bool(bool),
    Str(String),
    Float(String),
    Array(Vec<ConstValue>),
    Tuple(Vec<ConstValue>),
}

impl ConstValue {
    fn int(&self) -> Option<(i128, IntType, bool)> {
        match self {
            Self::Int(value, ty, explicit) => Some((*value, *ty, *explicit)),
            _ => None,
        }
    }
    fn int_value(&self) -> i128 {
        match self {
            Self::Int(value, _, _) => *value,
            _ => 0,
        }
    }

    fn boolean(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The value rendered as a Luau literal.
    pub(super) fn literal(&self) -> String {
        match self {
            Self::Int(value, _, _) => value.to_string(),
            Self::Bool(true) => "true".to_owned(),
            Self::Bool(false) => "false".to_owned(),
            Self::Str(text) => crate::quote(text),
            Self::Float(digits) => digits.clone(),
            Self::Array(items) => format!(
                "[{}]",
                items
                    .iter()
                    .map(ConstValue::literal)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Tuple(items) => {
                let parts = items
                    .iter()
                    .map(ConstValue::literal)
                    .collect::<Vec<_>>()
                    .join(", ");
                if items.len() == 1 {
                    format!("({parts},)")
                } else {
                    format!("({parts})")
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct ConstEnv {
    values: BTreeMap<String, Expr>,
    associated: BTreeMap<(String, String), Expr>,
    types: BTreeMap<String, Type>,
    associated_types: BTreeMap<(String, String), Type>,
    duplicates: BTreeMap<String, Span>,
}

impl ConstEnv {
    pub(super) fn new(files: &[File]) -> Result<Self, Error> {
        let mut env = Self::default();
        for file in files {
            for item in &file.items {
                if super::item_cfg_test_disabled(item) {
                    continue;
                }
                match item {
                    Item::Const(item) => {
                        let name = item.ident.to_string();
                        env.types.insert(name.clone(), (*item.ty).clone());
                        if env
                            .values
                            .insert(name.clone(), (*item.expr).clone())
                            .is_some()
                        {
                            env.duplicates
                                .entry(name)
                                .or_insert(item.ident.span());
                        }
                    }
                    Item::Impl(item) => {
                        let Some(class) = class_name(&item.self_ty) else {
                            continue;
                        };
                        for member in &item.items {
                            if let syn::ImplItem::Const(value) = member {
                                if super::cfg_test_disabled(&value.attrs) {
                                    continue;
                                }
                                let key =
                                    (class.clone(), value.ident.to_string());
                                if item.trait_.is_some()
                                    && env.associated.contains_key(&key)
                                {
                                    return Err(Error::at(
                                        value.ident.span(),
                                        format!(
                                            "two impls define the constant `{class}::{}`; the typed frontend needs one definition per name",
                                            value.ident
                                        ),
                                    ));
                                }
                                env.associated.insert(key, value.expr.clone());
                                env.associated_types.insert(
                                    (class.clone(), value.ident.to_string()),
                                    value.ty.clone(),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(env)
    }

    pub(super) fn coerce_declared(
        &self,
        value: ConstValue,
        ty: Option<IntType>,
        span: Span,
    ) -> Result<ConstValue, Error> {
        self.coerce_typed(value, ty.map(DeclaredType::Int), span)
    }

    fn coerce_typed(
        &self,
        value: ConstValue,
        ty: Option<DeclaredType>,
        span: Span,
    ) -> Result<ConstValue, Error> {
        let Some(ty) = ty else {
            return Ok(value);
        };
        match ty {
            DeclaredType::Int(ty) => match value {
                ConstValue::Int(number, _, _) => {
                    checked(number, ty, true, span)
                }
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared integer type",
                )),
            },
            DeclaredType::Float => match value {
                ConstValue::Float(_) => Ok(value),
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared f64 type",
                )),
            },
            DeclaredType::Bool => match value {
                ConstValue::Bool(_) => Ok(value),
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared bool type",
                )),
            },
            DeclaredType::Str => match value {
                ConstValue::Str(_) => Ok(value),
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared str type",
                )),
            },
            DeclaredType::Invalid => Err(Error::at(
                span,
                "const declared type is not supported by the typed frontend",
            )),
            DeclaredType::Ref(inner) => {
                self.coerce_typed(value, Some(*inner), span)
            }
            DeclaredType::Array(elem, len) => match value {
                ConstValue::Array(items) => {
                    if items.len() != len {
                        return Err(Error::at(
                            span,
                            format!(
                                "const array has {} elements but the declared length is {len}",
                                items.len()
                            ),
                        ));
                    }
                    items
                        .into_iter()
                        .map(|item| {
                            self.coerce_typed(item, Some((*elem).clone()), span)
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(ConstValue::Array)
                }
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared array type",
                )),
            },
            DeclaredType::Slice(elem) => match value {
                ConstValue::Array(items) => items
                    .into_iter()
                    .map(|item| {
                        self.coerce_typed(item, Some((*elem).clone()), span)
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(ConstValue::Array),
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared slice type",
                )),
            },
            DeclaredType::Tuple(elems) => match value {
                ConstValue::Tuple(items) => {
                    if items.len() != elems.len() {
                        return Err(Error::at(
                            span,
                            format!(
                                "const tuple has {} elements but the declared type has {}",
                                items.len(),
                                elems.len()
                            ),
                        ));
                    }
                    items
                        .into_iter()
                        .zip(elems)
                        .map(|(item, elem)| {
                            self.coerce_typed(item, Some(elem), span)
                        })
                        .collect::<Result<Vec<_>, _>>()
                        .map(ConstValue::Tuple)
                }
                _ => Err(Error::at(
                    span,
                    "const value does not match the declared tuple type",
                )),
            },
        }
    }

    fn declared_type(&self, ty: &Type, depth: usize) -> Option<DeclaredType> {
        if depth > 32 {
            return None;
        }
        match ty {
            Type::Reference(reference) => self
                .declared_type(&reference.elem, depth + 1)
                .map(|inner| DeclaredType::Ref(Box::new(inner))),
            Type::Slice(slice) => {
                let elem = self.declared_type(&slice.elem, depth + 1);
                match elem.as_ref().map(|ty| ty.deref()) {
                    Some(DeclaredType::Invalid) => Some(DeclaredType::Invalid),
                    Some(_) => Some(DeclaredType::Slice(Box::new(
                        elem.expect("element type checked above"),
                    ))),
                    None => None,
                }
            }
            Type::Array(array) => {
                let elem = self.declared_type(&array.elem, depth + 1);
                match elem.as_ref().map(|ty| ty.deref()) {
                    Some(DeclaredType::Invalid) | None => {
                        return Some(DeclaredType::Invalid);
                    }
                    Some(_) => {}
                }
                let elem = elem.expect("element type checked above");
                let len = match self.eval_inner(
                    &array.len,
                    &BTreeMap::new(),
                    None,
                    depth + 1,
                ) {
                    Ok(ConstValue::Int(number, _, _)) => number,
                    _ => return Some(DeclaredType::Invalid),
                };
                let Ok(len) = usize::try_from(len) else {
                    return Some(DeclaredType::Invalid);
                };
                Some(DeclaredType::Array(Box::new(elem), len))
            }
            Type::Tuple(tuple) => {
                let mut elems = Vec::with_capacity(tuple.elems.len());
                for elem in &tuple.elems {
                    match self.declared_type(elem, depth + 1) {
                        Some(declared)
                            if declared.deref() != &DeclaredType::Invalid =>
                        {
                            elems.push(declared);
                        }
                        Some(_) => return Some(DeclaredType::Invalid),
                        None => return None,
                    }
                }
                Some(DeclaredType::Tuple(elems))
            }
            Type::Paren(paren) => self.declared_type(&paren.elem, depth + 1),
            Type::Group(group) => self.declared_type(&group.elem, depth + 1),
            Type::Path(path) => {
                let name = path.path.segments.last()?.ident.to_string();
                match name.as_str() {
                    "f64" => Some(DeclaredType::Float),
                    "bool" => Some(DeclaredType::Bool),
                    "f32" => Some(DeclaredType::Invalid),
                    "str" => Some(DeclaredType::Str),
                    _ => int_type(ty).map(DeclaredType::Int),
                }
            }
            _ => None,
        }
    }

    pub(super) fn eval(
        &self,
        expr: &Expr,
        substitutions: &BTreeMap<String, ConstValue>,
    ) -> Result<ConstValue, Error> {
        self.eval_typed(expr, substitutions, None)
    }

    /// Evaluates with the declared width applied to unsuffixed literals.
    pub(super) fn eval_typed(
        &self,
        expr: &Expr,
        substitutions: &BTreeMap<String, ConstValue>,
        expected: Option<DeclaredType>,
    ) -> Result<ConstValue, Error> {
        self.eval_inner(expr, substitutions, expected, 0)
    }

    fn eval_inner(
        &self,
        expr: &Expr,
        substitutions: &BTreeMap<String, ConstValue>,
        expected: Option<DeclaredType>,
        depth: usize,
    ) -> Result<ConstValue, Error> {
        if depth > 32 {
            return Err(Error::at(expr.span(), "const evaluation is too deep"));
        }
        match expr {
            Expr::Lit(literal) => {
                if let Lit::Float(float) = &literal.lit {
                    return eval_float(float, expected.as_ref());
                }
                let value = eval_literal(&literal.lit)?;
                match (expected.as_ref().map(|ty| ty.deref()), &value) {
                    (
                        Some(DeclaredType::Int(ty)),
                        ConstValue::Int(number, _, false),
                    ) => checked(*number, *ty, true, literal),
                    _ => Ok(value),
                }
            }
            Expr::Group(group) => {
                self.eval_inner(&group.expr, substitutions, expected, depth + 1)
            }
            Expr::Paren(paren) => {
                self.eval_inner(&paren.expr, substitutions, expected, depth + 1)
            }
            Expr::Block(block) => {
                let [syn::Stmt::Expr(tail, None)] =
                    block.block.stmts.as_slice()
                else {
                    return Err(Error::at(
                        expr.span(),
                        "const block with statements is not proven constant",
                    ));
                };
                self.eval_inner(tail, substitutions, expected, depth + 1)
            }
            Expr::Path(path) => {
                let segments = path
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                let name = segments.last().ok_or_else(|| {
                    Error::at(expr.span(), "const path has no name")
                })?;
                if let Some(value) = substitutions.get(name) {
                    return Ok(value.clone());
                }
                let (evaluated, declared) = if segments.len() >= 2 {
                    let class = &segments[segments.len().saturating_sub(2)];
                    let key = (class.clone(), name.clone());
                    match self.associated.get(&key) {
                        Some(value) => {
                            let declared =
                                self.associated_types.get(&key).and_then(
                                    |ty| self.declared_type(ty, depth + 1),
                                );
                            (
                                self.eval_inner(
                                    value,
                                    substitutions,
                                    declared.clone(),
                                    depth + 1,
                                )?,
                                declared,
                            )
                        }
                        None => {
                            return Err(Error::at(
                                expr.span(),
                                format!(
                                    "unknown associated const `{class}::{name}`"
                                ),
                            ));
                        }
                    }
                } else {
                    if let Some(span) = self.duplicates.get(name) {
                        return Err(Error::at(
                            *span,
                            format!(
                                "const `{name}` is declared more than once; the typed frontend needs one definition per name"
                            ),
                        ));
                    }
                    let value = self.values.get(name).ok_or_else(|| {
                        Error::at(
                            expr.span(),
                            format!("unknown const `{name}`"),
                        )
                    })?;
                    let declared = self
                        .types
                        .get(name)
                        .and_then(|ty| self.declared_type(ty, depth + 1));
                    (
                        self.eval_inner(
                            value,
                            substitutions,
                            declared.clone(),
                            depth + 1,
                        )?,
                        declared,
                    )
                };
                self.coerce_typed(evaluated, declared, expr.span())
            }
            Expr::Unary(unary) => {
                let value = self.eval_inner(
                    &unary.expr,
                    substitutions,
                    expected,
                    depth + 1,
                )?;
                match unary.op {
                    UnOp::Neg(_) => match value {
                        ConstValue::Float(digits) => Ok(ConstValue::Float(
                            digits.strip_prefix('-').map_or_else(
                                || format!("-{digits}"),
                                |rest| rest.to_owned(),
                            ),
                        )),
                        _ => {
                            let (number, ty, explicit) =
                                value.int().ok_or_else(|| {
                                    Error::at(
                                        expr.span(),
                                        "`-` needs an integer const",
                                    )
                                })?;
                            checked(number.saturating_neg(), ty, explicit, expr)
                        }
                    },
                    UnOp::Not(_) => match value {
                        ConstValue::Bool(value) => Ok(ConstValue::Bool(!value)),
                        ConstValue::Int(number, ty, explicit) => {
                            let mask = ty.max();
                            checked(
                                if ty.signed() {
                                    !number
                                } else {
                                    !number & mask
                                },
                                ty,
                                explicit,
                                expr,
                            )
                        }
                        ConstValue::Str(_)
                        | ConstValue::Float(_)
                        | ConstValue::Array(_)
                        | ConstValue::Tuple(_) => Err(Error::at(
                            expr.span(),
                            "`!` needs an integer or boolean const",
                        )),
                    },
                    _ => Err(Error::at(
                        expr.span(),
                        "unary const operator is not supported",
                    )),
                }
            }
            Expr::Binary(binary) => {
                self.eval_binary(binary, substitutions, expected, depth)
            }
            Expr::Cast(cast) => {
                let value = self.eval_inner(
                    &cast.expr,
                    substitutions,
                    expected,
                    depth + 1,
                )?;
                let ty = int_type(&cast.ty).ok_or_else(|| {
                    Error::at(
                        cast.ty.span(),
                        "const cast needs an integer type",
                    )
                })?;
                let number = value.int().ok_or_else(|| {
                    Error::at(expr.span(), "const cast needs an integer value")
                })?;
                wrap_cast(number.0, ty, expr)
            }
            Expr::Array(array) => {
                let (elem_ty, len) = match expected
                    .as_ref()
                    .map(|ty| ty.deref())
                {
                    Some(DeclaredType::Array(elem, len)) => {
                        (Some((**elem).clone()), Some(*len))
                    }
                    Some(DeclaredType::Slice(elem)) => {
                        (Some((**elem).clone()), None)
                    }
                    Some(_) => {
                        return Err(Error::at(
                            expr.span(),
                            "const array needs an array or slice declared type",
                        ));
                    }
                    None => (None, None),
                };
                if let Some(len) = len
                    && array.elems.len() != len
                {
                    return Err(Error::at(
                        expr.span(),
                        format!(
                            "const array has {} elements but the declared length is {len}",
                            array.elems.len()
                        ),
                    ));
                }
                let mut items = Vec::with_capacity(array.elems.len());
                for elem in &array.elems {
                    let value = self.eval_inner(
                        elem,
                        substitutions,
                        elem_ty.clone(),
                        depth + 1,
                    )?;
                    items.push(self.coerce_typed(
                        value,
                        elem_ty.clone(),
                        elem.span(),
                    )?);
                }
                Ok(ConstValue::Array(items))
            }
            Expr::Tuple(tuple) => {
                let elems_ty = match expected.as_ref().map(|ty| ty.deref()) {
                    Some(DeclaredType::Tuple(elems)) => Some(elems.clone()),
                    Some(_) => {
                        return Err(Error::at(
                            expr.span(),
                            "const tuple needs a tuple declared type",
                        ));
                    }
                    None => None,
                };
                if let Some(elems) = &elems_ty
                    && tuple.elems.len() != elems.len()
                {
                    return Err(Error::at(
                        expr.span(),
                        format!(
                            "const tuple has {} elements but the declared type has {}",
                            tuple.elems.len(),
                            elems.len()
                        ),
                    ));
                }
                let mut items = Vec::with_capacity(tuple.elems.len());
                for (index, elem) in tuple.elems.iter().enumerate() {
                    let elem_ty = elems_ty
                        .as_ref()
                        .and_then(|elems| elems.get(index).cloned());
                    let value = self.eval_inner(
                        elem,
                        substitutions,
                        elem_ty.clone(),
                        depth + 1,
                    )?;
                    items.push(self.coerce_typed(
                        value,
                        elem_ty,
                        elem.span(),
                    )?);
                }
                Ok(ConstValue::Tuple(items))
            }
            Expr::Reference(reference) => self.eval_inner(
                &reference.expr,
                substitutions,
                expected,
                depth + 1,
            ),
            Expr::Macro(mac) => eval_concat(mac, expr.span()),
            Expr::MethodCall(call)
                if call.method == "div_ceil"
                    && call.args.len() == 1
                    && call.turbofish.is_none() =>
            {
                self.eval_div_ceil(call, substitutions, expected, depth)
            }
            _ => Err(Error::at(
                expr.span(),
                "expression is not a proven constant",
            )),
        }
    }

    fn eval_div_ceil(
        &self,
        call: &syn::ExprMethodCall,
        substitutions: &BTreeMap<String, ConstValue>,
        expected: Option<DeclaredType>,
        depth: usize,
    ) -> Result<ConstValue, Error> {
        let receiver = self.eval_inner(
            &call.receiver,
            substitutions,
            expected,
            depth + 1,
        )?;
        let (a, ty, receiver_explicit) = receiver.int().ok_or_else(|| {
            Error::at(
                call.receiver.span(),
                "`div_ceil` needs an integer receiver",
            )
        })?;
        let argument = self.eval_inner(
            &call.args[0],
            substitutions,
            Some(DeclaredType::Int(ty)),
            depth + 1,
        )?;
        let (b, other, argument_explicit) =
            argument.int().ok_or_else(|| {
                Error::at(
                    call.args[0].span(),
                    "`div_ceil` argument must be an integer",
                )
            })?;
        let (a, b, ty) = if ty == other {
            (a, b, ty)
        } else if !receiver_explicit && ty == IntType::I32 {
            let a = checked(a, other, true, call.receiver.span())?.int_value();
            (a, b, other)
        } else if !argument_explicit && other == IntType::I32 {
            (
                a,
                checked(b, ty, true, call.args[0].span())?.int_value(),
                ty,
            )
        } else {
            return Err(Error::at(
                call.span(),
                "const div_ceil operands have different integer types",
            ));
        };
        if b == 0 {
            return Err(Error::at(
                call.span(),
                "const div_ceil division by zero",
            ));
        }
        let quotient = a.checked_div(b).ok_or_else(|| {
            Error::at(call.span(), "const arithmetic overflow")
        })?;
        let remainder = a.checked_rem(b).ok_or_else(|| {
            Error::at(call.span(), "const arithmetic overflow")
        })?;
        let value = if remainder != 0 && (remainder > 0) == (b > 0) {
            quotient.checked_add(1).ok_or_else(|| {
                Error::at(call.span(), "const arithmetic overflow")
            })?
        } else {
            quotient
        };
        checked(value, ty, receiver_explicit || argument_explicit, call)
    }

    fn eval_binary(
        &self,
        binary: &syn::ExprBinary,
        substitutions: &BTreeMap<String, ConstValue>,
        expected: Option<DeclaredType>,
        depth: usize,
    ) -> Result<ConstValue, Error> {
        if matches!(binary.op, BinOp::And(_) | BinOp::Or(_)) {
            let left = self.eval_inner(
                &binary.left,
                substitutions,
                expected.clone(),
                depth + 1,
            )?;
            let short_circuit = match binary.op {
                BinOp::And(_) => left.boolean() == Some(false),
                BinOp::Or(_) => left.boolean() == Some(true),
                _ => false,
            };
            if short_circuit {
                return Ok(ConstValue::Bool(left.boolean().unwrap_or(false)));
            }
            let right = self.eval_inner(
                &binary.right,
                substitutions,
                expected,
                depth + 1,
            )?;
            return Ok(ConstValue::Bool(right.boolean().ok_or_else(|| {
                Error::at(binary.right.span(), "logical const needs booleans")
            })?));
        }
        if matches!(binary.op, BinOp::Shl(_) | BinOp::Shr(_)) {
            let left = self.eval_inner(
                &binary.left,
                substitutions,
                expected,
                depth + 1,
            )?;
            let right =
                self.eval_inner(&binary.right, substitutions, None, depth + 1)?;
            let (value, ty, explicit) = left.int().ok_or_else(|| {
                Error::at(binary.left.span(), "shift needs an integer operand")
            })?;
            let (count, _, _) = right.int().ok_or_else(|| {
                Error::at(binary.right.span(), "shift count must be an integer")
            })?;
            return eval_int_binary(
                &binary.op,
                value,
                count,
                ty,
                explicit,
                binary.span(),
            );
        }
        let left = self.eval_inner(
            &binary.left,
            substitutions,
            expected.clone(),
            depth + 1,
        )?;
        let right =
            self.eval_inner(&binary.right, substitutions, expected, depth + 1)?;
        if let (
            Some((a, ty, left_explicit)),
            Some((b, other, right_explicit)),
        ) = (left.int(), right.int())
        {
            let (a, b, ty) = if ty == other {
                (a, b, ty)
            } else if !left_explicit && ty == IntType::I32 {
                let a =
                    checked(a, other, true, binary.left.span())?.int_value();
                (a, b, other)
            } else if !right_explicit && other == IntType::I32 {
                (
                    a,
                    checked(b, ty, true, binary.right.span())?.int_value(),
                    ty,
                )
            } else {
                return Err(Error::at(
                    binary.span(),
                    "const operands have different integer types",
                ));
            };
            let explicit = left_explicit || right_explicit;
            return eval_int_binary(
                &binary.op,
                a,
                b,
                ty,
                explicit,
                binary.span(),
            );
        }
        match (&binary.op, left, right) {
            (BinOp::Eq(_), ConstValue::Str(left), ConstValue::Str(right)) => {
                Ok(ConstValue::Bool(left == right))
            }
            (BinOp::Ne(_), ConstValue::Str(left), ConstValue::Str(right)) => {
                Ok(ConstValue::Bool(left != right))
            }
            _ => Err(Error::at(
                binary.span(),
                "const comparison has unproven operands",
            )),
        }
    }
}

/// Evaluates each const declaration before it can be folded. A const whose
/// value is not proven stops the build at its own position.
pub(super) fn validate_file(file: &File, env: &ConstEnv) -> Result<(), Error> {
    for item in &file.items {
        if super::item_cfg_test_disabled(item) {
            continue;
        }
        if let Item::Const(item) = item {
            let declared = env.declared_type(&item.ty, 0);
            let value =
                env.eval_typed(&item.expr, &BTreeMap::new(), declared.clone())?;
            env.coerce_typed(value, declared, item.expr.span())?;
        }
    }
    Ok(())
}

fn eval_float(
    literal: &syn::LitFloat,
    expected: Option<&DeclaredType>,
) -> Result<ConstValue, Error> {
    let declared_f64 =
        matches!(expected.map(|ty| ty.deref()), Some(DeclaredType::Float));
    if literal.suffix() == "f32" || !(declared_f64 || literal.suffix() == "f64")
    {
        return Err(Error::at(
            literal.span(),
            "float const needs a declared f64 type",
        ));
    }
    let finite = literal
        .base10_digits()
        .replace('_', "")
        .parse::<f64>()
        .is_ok_and(|value| value.is_finite());
    if !finite {
        return Err(Error::at(literal.span(), "float const is not finite"));
    }
    let mut digits = literal.base10_digits().replace('_', "");
    if digits.ends_with('.') {
        digits.push('0');
    }
    let digits = digits.replace(".e", ".0e").replace(".E", ".0E");
    Ok(ConstValue::Float(digits))
}

fn eval_concat(mac: &syn::ExprMacro, span: Span) -> Result<ConstValue, Error> {
    if !mac.mac.path.is_ident("concat") {
        return Err(Error::at(span, "macro is not a proven constant"));
    }
    let args = syn::parse::Parser::parse2(
        syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
        mac.mac.tokens.clone(),
    )
    .map_err(|_| {
        Error::at(span, "concat! arguments are not proven constant")
    })?;
    let mut out = String::new();
    for arg in &args {
        match arg {
            Expr::Lit(lit) => match &lit.lit {
                Lit::Str(value) => out.push_str(&value.value()),
                Lit::Char(value) => out.push(value.value()),
                _ => {
                    return Err(Error::at(
                        arg.span(),
                        "concat! const needs string or char literals",
                    ));
                }
            },
            _ => {
                return Err(Error::at(
                    arg.span(),
                    "concat! const needs string or char literals",
                ));
            }
        }
    }
    Ok(ConstValue::Str(out))
}

fn eval_literal(literal: &Lit) -> Result<ConstValue, Error> {
    match literal {
        Lit::Int(value) => {
            let text = value.base10_digits().replace('_', "");
            let (number, ty, explicit) = parse_int(&text, value.suffix())
                .ok_or_else(|| {
                    Error::at(value.span(), "integer const is out of range")
                })?;
            if explicit {
                checked(number, ty, true, value)
            } else {
                Ok(ConstValue::Int(number, ty, false))
            }
        }
        Lit::Bool(value) => Ok(ConstValue::Bool(value.value)),
        Lit::Str(value) => Ok(ConstValue::Str(value.value())),
        _ => Err(Error::at(
            literal.span(),
            "literal is not a proven constant",
        )),
    }
}

fn parse_int(text: &str, suffix: &str) -> Option<(i128, IntType, bool)> {
    let ty = match suffix {
        "" => IntType::I32,
        "i8" => IntType::I8,
        "i16" => IntType::I16,
        "i32" => IntType::I32,
        "i64" => IntType::I64,
        "isize" => IntType::Isize,
        "u8" => IntType::U8,
        "u16" => IntType::U16,
        "u32" => IntType::U32,
        "u64" => IntType::U64,
        "usize" => IntType::Usize,
        "u128" => IntType::U128,
        "i128" => IntType::I128,
        _ => return None,
    };
    let number = if let Some(hex) = text.strip_prefix("0x") {
        i128::from_str_radix(hex, 16).ok()?
    } else if let Some(binary) = text.strip_prefix("0b") {
        i128::from_str_radix(binary, 2).ok()?
    } else if let Some(octal) = text.strip_prefix("0o") {
        i128::from_str_radix(octal, 8).ok()?
    } else {
        text.parse().ok()?
    };
    Some((number, ty, !suffix.is_empty()))
}

fn checked(
    value: i128,
    ty: IntType,
    explicit: bool,
    node: impl Spanned,
) -> Result<ConstValue, Error> {
    if value < ty.min() || value > ty.max() {
        return Err(Error::at(
            node.span(),
            format!("const `{value}` overflows {}", type_name(ty)),
        ));
    }
    if value.unsigned_abs() > (1_u128 << 53) {
        return Err(Error::at(
            node.span(),
            format!(
                "const `{value}` exceeds the exact Luau number range; the typed frontend cannot fold it exactly"
            ),
        ));
    }
    Ok(ConstValue::Int(value, ty, explicit))
}

/// Rust `as` casts truncate modulo the target width instead of overflowing.
fn wrap_cast(
    value: i128,
    ty: IntType,
    node: impl Spanned,
) -> Result<ConstValue, Error> {
    if ty == IntType::U128 && value < 0 {
        return Err(Error::at(
            node.span(),
            "const cast to u128 of a negative value is not supported by the typed frontend",
        ));
    }
    let bits = ty.bits();
    let wrapped = if bits >= 128 {
        value
    } else {
        let modulus = 1_i128 << bits;
        let mut remainder = value.rem_euclid(modulus);
        if ty.signed() && remainder >= (1_i128 << (bits - 1)) {
            remainder -= modulus;
        }
        remainder
    };
    checked(wrapped, ty, true, node)
}

fn type_name(ty: IntType) -> &'static str {
    match ty {
        IntType::I8 => "i8",
        IntType::I16 => "i16",
        IntType::I32 => "i32",
        IntType::I64 => "i64",
        IntType::Isize => "isize",
        IntType::U8 => "u8",
        IntType::U16 => "u16",
        IntType::U32 => "u32",
        IntType::U64 => "u64",
        IntType::Usize => "usize",
        IntType::U128 => "u128",
        IntType::I128 => "i128",
    }
}

fn eval_int_binary(
    op: &BinOp,
    left: i128,
    right: i128,
    ty: IntType,
    explicit: bool,
    span: Span,
) -> Result<ConstValue, Error> {
    let value = match op {
        BinOp::Add(_) => left.checked_add(right),
        BinOp::Sub(_) => left.checked_sub(right),
        BinOp::Mul(_) => left.checked_mul(right),
        BinOp::Div(_) | BinOp::Rem(_) if right == 0 => {
            return Err(Error::at(span, "const division by zero"));
        }
        BinOp::Div(_) => left.checked_div(right),
        BinOp::Rem(_) if ty.signed() && left == ty.min() && right == -1 => {
            return Err(Error::at(span, "const remainder overflow"));
        }
        BinOp::Rem(_) => left.checked_rem(right),
        BinOp::BitAnd(_) => Some(left & right),
        BinOp::BitOr(_) => Some(left | right),
        BinOp::BitXor(_) => Some(left ^ right),
        BinOp::Shl(_) | BinOp::Shr(_) => {
            let shift = u32::try_from(right)
                .map_err(|_| Error::at(span, "const shift is out of range"))?;
            if shift >= ty.bits() {
                return Err(Error::at(
                    span,
                    format!(
                        "const shift count {shift} is not below the {} bit width",
                        type_name(ty)
                    ),
                ));
            }
            if matches!(op, BinOp::Shl(_)) {
                left.checked_shl(shift)
            } else {
                left.checked_shr(shift)
            }
        }
        BinOp::Eq(_) => return Ok(ConstValue::Bool(left == right)),
        BinOp::Ne(_) => return Ok(ConstValue::Bool(left != right)),
        BinOp::Lt(_) => return Ok(ConstValue::Bool(left < right)),
        BinOp::Le(_) => return Ok(ConstValue::Bool(left <= right)),
        BinOp::Gt(_) => return Ok(ConstValue::Bool(left > right)),
        BinOp::Ge(_) => return Ok(ConstValue::Bool(left >= right)),
        _ => {
            return Err(Error::at(span, "const operator is not supported"));
        }
    };
    let value =
        value.ok_or_else(|| Error::at(span, "const arithmetic overflow"))?;
    checked(value, ty, explicit, span)
}

pub(super) fn int_type(ty: &Type) -> Option<IntType> {
    let Type::Path(path) = ty else {
        return None;
    };
    let name = path.path.segments.last()?.ident.to_string();
    match name.as_str() {
        "i8" => Some(IntType::I8),
        "i16" => Some(IntType::I16),
        "i32" => Some(IntType::I32),
        "i64" => Some(IntType::I64),
        "isize" => Some(IntType::Isize),
        "u8" => Some(IntType::U8),
        "u16" => Some(IntType::U16),
        "u32" => Some(IntType::U32),
        "u64" => Some(IntType::U64),
        "usize" => Some(IntType::Usize),
        "u128" => Some(IntType::U128),
        "i128" => Some(IntType::I128),
        _ => None,
    }
}

pub(super) fn class_name(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else {
        return None;
    };
    path.path
        .segments
        .last()
        .map(|segment| segment.ident.to_string())
}

/// Folds proven const paths and expressions into literals.
pub(super) fn fold_file(file: &mut File, env: &ConstEnv) -> Result<(), Error> {
    let mut folder = Folder {
        env,
        error: None,
        const_params: Vec::new(),
        local_consts: vec![BTreeSet::new()],
    };
    folder.visit_file_mut(file);
    match folder.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

struct Folder<'a> {
    env: &'a ConstEnv,
    error: Option<Error>,
    const_params: Vec<String>,
    local_consts: Vec<BTreeSet<String>>,
}

/// Whether an expression carries a suffixed integer literal.
///
/// Folding drops the suffix, so an expression that names a width stays as
/// written and is lowered as ordinary arithmetic.
fn has_suffixed_int(expr: &Expr) -> bool {
    let mut stack = vec![expr.to_token_stream()];
    while let Some(stream) = stack.pop() {
        for token in stream {
            match token {
                proc_macro2::TokenTree::Literal(literal) => {
                    let text = literal.to_string();
                    if let Ok(int) = syn::parse_str::<syn::LitInt>(&text)
                        && !int.suffix().is_empty()
                    {
                        return true;
                    }
                }
                proc_macro2::TokenTree::Group(group) => {
                    stack.push(group.stream());
                }
                _ => {}
            }
        }
    }
    false
}

impl Folder<'_> {
    /// A compound expression that mentions a shadowed local const or a
    /// const parameter must not fold through the global environment.
    fn mentions_shadowed_const(&self, expr: &Expr) -> bool {
        let mut stack = vec![expr.to_token_stream()];
        while let Some(stream) = stack.pop() {
            for token in stream {
                match token {
                    proc_macro2::TokenTree::Ident(ident) => {
                        let name = ident.to_string();
                        if self.const_params.contains(&name)
                            || self
                                .local_consts
                                .iter()
                                .any(|scope| scope.contains(&name))
                        {
                            return true;
                        }
                    }
                    proc_macro2::TokenTree::Group(group) => {
                        stack.push(group.stream());
                    }
                    _ => {}
                }
            }
        }
        false
    }

    fn fold(&mut self, expr: &Expr) -> Option<Expr> {
        if has_suffixed_int(expr) {
            return None;
        }
        if self.mentions_shadowed_const(expr) {
            return None;
        }
        let substitutions = BTreeMap::new();
        let value = match self.env.eval(expr, &substitutions) {
            Ok(value) => value,
            Err(_) => return None,
        };
        syn::parse_str::<Expr>(&value.literal()).ok()
    }
}

impl VisitMut for Folder<'_> {
    fn visit_item_mut(&mut self, node: &mut syn::Item) {
        if !super::item_cfg_test_disabled(node) {
            visit_mut::visit_item_mut(self, node);
        }
    }
    fn visit_block_mut(&mut self, node: &mut syn::Block) {
        let mut scope = BTreeSet::new();
        for statement in &node.stmts {
            if let syn::Stmt::Item(syn::Item::Const(item)) = statement {
                scope.insert(item.ident.to_string());
            }
        }
        let carries = !scope.is_empty();
        if carries {
            self.local_consts.push(scope);
        }
        visit_mut::visit_block_mut(self, node);
        if carries {
            self.local_consts.pop();
        }
    }

    fn visit_item_fn_mut(&mut self, node: &mut syn::ItemFn) {
        let saved = std::mem::take(&mut self.const_params);
        self.const_params = node
            .sig
            .generics
            .params
            .iter()
            .filter_map(|param| match param {
                syn::GenericParam::Const(param) => {
                    Some(param.ident.to_string())
                }
                _ => None,
            })
            .collect();
        visit_mut::visit_item_fn_mut(self, node);
        self.const_params = saved;
    }

    fn visit_expr_mut(&mut self, node: &mut Expr) {
        visit_mut::visit_expr_mut(self, node);
        if let Some(folded) = self.fold(node) {
            *node = folded;
        }
    }

    fn visit_type_mut(&mut self, node: &mut Type) {
        visit_mut::visit_type_mut(self, node);
        if let Type::Array(array) = node
            && let Some(value) = self.fold(&array.len)
        {
            array.len = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evaluate(source: &str, expression: &str) -> Result<ConstValue, Error> {
        let file = syn::parse_file(source).expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let expr = syn::parse_str::<Expr>(expression).expect("expr");
        env.eval(&expr, &BTreeMap::new())
    }

    #[test]
    fn evaluates_checked_arithmetic() {
        let source = "const N: u8 = 200 + 55; const HALF: u8 = N / 51;";
        assert_eq!(
            evaluate(source, "N").expect("value"),
            ConstValue::Int(255, IntType::U8, true)
        );
        assert_eq!(
            evaluate(source, "HALF").expect("value"),
            ConstValue::Int(5, IntType::U8, true)
        );
    }

    #[test]
    fn rejects_u8_overflow_at_a_position() {
        let error = evaluate("const N: u8 = 255; const M: u8 = N + 1;", "M")
            .expect_err("overflow");
        assert!(error.message.contains("overflows u8"), "{error:?}");
        assert!(error.line > 0);
    }

    #[test]
    fn evaluates_i128_consts() {
        let source = "const N: i128 = 2147483647 + 1;";
        assert_eq!(
            evaluate(source, "N").expect("value"),
            ConstValue::Int(2147483648, IntType::I128, true)
        );
    }

    #[test]
    fn const_casts_wrap_like_rust_as() {
        let source = "const N: u8 = 300i32 as u8;";
        assert_eq!(
            evaluate(source, "N").expect("value"),
            ConstValue::Int(44, IntType::U8, true)
        );
    }
    #[test]
    fn validates_the_declared_width_of_an_initializer() {
        let file = syn::parse_file("const X: u8 = 255 + 1;").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error = validate_file(&file, &env).expect_err("direct overflow");
        assert!(error.message.contains("overflows u8"), "{error:?}");
        assert_eq!(error.line, 1);
    }

    #[test]
    fn folds_a_const_into_the_source() {
        let mut file =
            syn::parse_file("const N: usize = 3; fn f() { let _ = N; }")
                .expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        fold_file(&mut file, &env).expect("fold");
        let output = quote::quote!(#file).to_string();
        assert!(output.contains("let _ = 3"), "{output}");
    }

    #[test]
    fn short_circuits_return_the_deciding_value() {
        assert_eq!(
            evaluate("const A: bool = false && (1u8 / 0 == 0);", "A")
                .expect("and"),
            ConstValue::Bool(false)
        );
        assert_eq!(
            evaluate("const B: bool = true || (1u8 / 0 == 0);", "B")
                .expect("or"),
            ConstValue::Bool(true)
        );
    }

    #[test]
    fn rejects_signed_remainder_overflow() {
        let error = evaluate("const A: i8 = (-127i8 - 1i8) % -1i8;", "A")
            .expect_err("remainder overflow");
        assert!(error.message.contains("remainder overflow"), "{error:?}");
        assert!(evaluate("const B: i8 = -127i8 % -1i8;", "B").is_ok());
    }

    #[test]
    fn rejects_a_const_block_with_statements() {
        let error = evaluate("const A: i32 = { let n = 1; 0 };", "A")
            .expect_err("block statements are not proven");
        assert!(error.message.contains("const block"), "{error:?}");
    }

    #[test]
    fn keeps_associated_const_types_apart() {
        let file = syn::parse_file(
            "struct A; struct B; impl A { const N: u8 = 200; } impl B { const N: i8 = 1; } const X: u8 = A::N;",
        )
        .expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        validate_file(&file, &env).expect("A::N keeps its u8 type");
        let expr = syn::parse_str::<Expr>("A::N").expect("expr");
        assert_eq!(
            env.eval(&expr, &BTreeMap::new()).expect("value"),
            ConstValue::Int(200, IntType::U8, true)
        );
    }

    #[test]
    fn unsigned_complement_uses_the_operand_width() {
        assert_eq!(
            evaluate("const N: u8 = !0u8;", "N").expect("complement"),
            ConstValue::Int(255, IntType::U8, true)
        );
    }

    #[test]
    fn the_declared_width_types_unsuffixed_operands() {
        let file = syn::parse_file("const N: u8 = 1 >> 8;").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error = validate_file(&file, &env)
            .expect_err("shift count equals the u8 width");
        assert!(error.message.contains("bit width"), "{error:?}");

        let fits = syn::parse_file("const M: u8 = 255 + 0;").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&fits)).expect("env");
        validate_file(&fits, &env).expect("fits in u8");
    }

    #[test]
    fn a_const_generic_parameter_is_not_folded_as_a_crate_const() {
        let mut file = syn::parse_file(
            "const N: usize = 3; fn pick<const N: usize>() -> usize { N } fn use_it() -> usize { pick::<7>() }",
        )
        .expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        fold_file(&mut file, &env).expect("fold");
        let output = quote::quote!(#file).to_string();
        assert!(
            output.contains("fn pick < const N : usize > () -> usize { N }"),
            "{output}"
        );
    }

    #[test]
    fn overflow_inside_a_body_expression_is_not_folded_away() {
        let mut file =
            syn::parse_file("fn f() { let _ = 255u8 + 1u8; }").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        fold_file(&mut file, &env).expect("fold");
        let output = quote::quote!(#file).to_string();
        assert!(output.contains("255u8 + 1u8"), "{output}");
    }

    #[test]
    fn intermediate_operands_respect_the_declared_width() {
        let file =
            syn::parse_file("const N: u8 = (200 + 100) - 50;").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error =
            validate_file(&file, &env).expect_err("200 + 100 overflows u8");
        assert!(error.message.contains("overflows u8"), "{error:?}");
    }
    #[test]
    fn float_consts_need_declared_f64_and_stay_finite() {
        assert_eq!(
            evaluate("const TAU: f64 = 6.283185307179586;", "TAU")
                .expect("f64 const"),
            ConstValue::Float("6.283185307179586".to_owned())
        );
        assert_eq!(
            evaluate("const NEG: f64 = -1.5;", "NEG")
                .expect("negated f64 const"),
            ConstValue::Float("-1.5".to_owned())
        );
        for source in [
            "const X: f32 = 1.5;",
            "const X: f32 = 1.5f64;",
            "const XS: [f32; 1] = [1.5f64];",
            "const XS: &[f32] = &[1.5f64];",
            "const XS: [f32; 0] = [];",
            "const XS: &[&f32] = &[&1.5f64];",
            "const XS: [&f32; 0] = [];",
        ] {
            let file = syn::parse_file(source).expect("parse");
            let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
            assert!(
                validate_file(&file, &env).is_err(),
                "f32 const must fail closed: {source}"
            );
        }
        let error = evaluate("const X: f64 = 1.5;", "1.5")
            .expect_err("undeclared float literal");
        assert!(error.line > 0, "{error:?}");
    }

    #[test]
    fn float_arithmetic_and_casts_stay_fail_closed() {
        for source in [
            "const X: f64 = 1.5 + 1.5;",
            "const X: f64 = 1e400;",
            "const X: f64 = 1.5f64 as f64;",
        ] {
            let file = syn::parse_file(source).expect("parse");
            let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
            assert!(
                validate_file(&file, &env).is_err(),
                "{source} must fail closed"
            );
        }
    }

    #[test]
    fn array_consts_check_the_declared_length_and_element_width() {
        assert_eq!(
            evaluate("const XS: &[u8; 2] = &[1, 2];", "XS")
                .expect("ref array const"),
            ConstValue::Array(vec![
                ConstValue::Int(1, IntType::U8, true),
                ConstValue::Int(2, IntType::U8, true),
            ])
        );
        let file =
            syn::parse_file("const XS: [u8; 2] = [1, 2, 3];").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error = validate_file(&file, &env).expect_err("length mismatch");
        assert!(error.message.contains("elements"), "{error:?}");
        let file =
            syn::parse_file("const XS: [u8; 1] = [300];").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error = validate_file(&file, &env).expect_err("element overflow");
        assert!(error.message.contains("overflows u8"), "{error:?}");
        for source in [
            "const XS: [u8; true] = [];",
            "const N: f64 = 1.5; const XS: [u8; N] = [];",
        ] {
            let file = syn::parse_file(source).expect("parse");
            let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
            assert!(
                validate_file(&file, &env).is_err(),
                "unproven array length must fail closed: {source}"
            );
        }
    }

    #[test]
    fn float_arrays_use_the_declared_element_type() {
        assert_eq!(
            evaluate("const XS: [f64; 2] = [0.5, -1.5];", "XS")
                .expect("float array"),
            ConstValue::Array(vec![
                ConstValue::Float("0.5".to_owned()),
                ConstValue::Float("-1.5".to_owned()),
            ])
        );
    }

    #[test]
    fn struct_literal_array_elements_stay_fail_closed() {
        let file = syn::parse_file(
            "struct Point { x: u8 } const XS: [Point; 1] = [Point { x: 1 }];",
        )
        .expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        assert!(validate_file(&file, &env).is_err());
        let file = syn::parse_file(
            "struct Point { x: u8 } const XS: [Point; 1] = [300];",
        )
        .expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        assert!(validate_file(&file, &env).is_err());
    }

    #[test]
    fn concat_folds_string_and_char_literals_only() {
        assert_eq!(
            evaluate("const S: &str = concat!(\"a\", 'b', \"cd\");", "S")
                .expect("concat"),
            ConstValue::Str("abcd".to_owned())
        );
        for source in [
            "const S: &str = concat!(b\"a\");",
            "const A: &str = \"a\"; const S: &str = concat!(A);",
        ] {
            let file = syn::parse_file(source).expect("parse");
            let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
            assert!(
                validate_file(&file, &env).is_err(),
                "{source} must fail closed"
            );
        }
    }
    #[test]
    fn slice_ref_array_consts_use_the_declared_element_type() {
        let file = syn::parse_file(
            "pub const TRANSLATIONS: &[(&str, &str)] = &[(\"settings.a\", \"A\"), (\"settings.b\", \"B\")];",
        )
        .expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        validate_file(&file, &env).expect("slice of tuple pairs validates");
        let expr = syn::parse_str::<Expr>("TRANSLATIONS").expect("expr");
        let value = env.eval(&expr, &BTreeMap::new()).expect("value");
        assert_eq!(
            value.literal(),
            "[(\"settings.a\", \"A\"), (\"settings.b\", \"B\")]",
            "{value:?}"
        );
        assert_eq!(
            evaluate("const XS: &[u8] = &[1, 2];", "XS")
                .expect("u8 slice")
                .literal(),
            "[1, 2]"
        );
        let file = syn::parse_file("const XS: &[u8] = &[300];").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error = validate_file(&file, &env).expect_err("element width");
        assert!(error.message.contains("overflows u8"), "{error:?}");
    }
    #[test]
    fn div_ceil_consts_match_rust_rounding() {
        let source = "const SETTLE_CAP_MS: u64 = 250; const POLL_MS: u64 = 125; const SETTLE_CAP_POLLS: u64 = SETTLE_CAP_MS.div_ceil(POLL_MS); const EXACT: u64 = 500.div_ceil(POLL_MS); const ROUNDED: u64 = 251.div_ceil(POLL_MS); const LITERAL: u8 = 7u8.div_ceil(3u8);";
        assert_eq!(
            evaluate(source, "SETTLE_CAP_POLLS").expect("settle cap polls"),
            ConstValue::Int(2, IntType::U64, true)
        );
        assert_eq!(
            evaluate(source, "EXACT").expect("exact division"),
            ConstValue::Int(4, IntType::U64, true)
        );
        assert_eq!(
            evaluate(source, "ROUNDED").expect("rounded up"),
            ConstValue::Int(3, IntType::U64, true)
        );
        assert_eq!(
            evaluate(source, "LITERAL").expect("suffixed literals"),
            ConstValue::Int(3, IntType::U8, true)
        );
        let signed = "const A: i8 = (-5i8).div_ceil(2i8); const B: i8 = 5i8.div_ceil(-2i8); const C: i8 = (-5i8).div_ceil(-2i8); const D: i8 = (-4i8).div_ceil(2i8); const E: u64 = (250 + 1).div_ceil(125);";
        assert_eq!(
            evaluate(signed, "A").expect("negative over positive"),
            ConstValue::Int(-2, IntType::I8, true)
        );
        assert_eq!(
            evaluate(signed, "B").expect("positive over negative"),
            ConstValue::Int(-2, IntType::I8, true)
        );
        assert_eq!(
            evaluate(signed, "C").expect("negative over negative"),
            ConstValue::Int(3, IntType::I8, true)
        );
        assert_eq!(
            evaluate(signed, "D").expect("exact negative"),
            ConstValue::Int(-2, IntType::I8, true)
        );
        assert_eq!(
            evaluate(signed, "E").expect("compound receiver"),
            ConstValue::Int(3, IntType::U64, true)
        );
        let file =
            syn::parse_file("const N: u64 = 250.div_ceil(0);").expect("parse");
        let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
        let error = validate_file(&file, &env).expect_err("zero divisor");
        assert!(error.message.contains("div_ceil"), "{error:?}");
        assert!(error.message.contains("by zero"), "{error:?}");
        assert!(error.line > 0, "{error:?}");
        for source in [
            "const N: u64 = 1.5f64.div_ceil(2);",
            "const N: i8 = (-128i8).div_ceil(-1i8);",
        ] {
            let file = syn::parse_file(source).expect("parse");
            let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
            assert!(
                validate_file(&file, &env).is_err(),
                "div_ceil must fail closed: {source}"
            );
        }
        let error = evaluate("const N: u64 = 1;", "UNKNOWN.div_ceil(2)")
            .expect_err("unknown receiver");
        assert!(error.line > 0, "{error:?}");
        let mismatch = evaluate(
            "const A: u64 = 250; const B: i8 = 2; const N: u64 = A.div_ceil(B);",
            "N",
        )
        .expect_err("mismatched operand types");
        assert!(
            mismatch.message.contains("different integer types"),
            "{mismatch:?}"
        );
    }
}
