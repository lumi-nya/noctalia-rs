//! Lowering for `#[derive(Config)]` reads.
//!
//! The derive macro generates a native `from_ctx` for `off` builds. The
//! compiler sees the raw struct instead, so it lowers the same method here and
//! reads the build's `CONFIG` table directly in strict mode.

use super::*;
use crate::config::{ConfigField, ConfigKind, ConfigLiteral};

pub(crate) const UNSUPPORTED_ARG: &str =
    "Config::from_ctx takes the handler's &Context as its only argument";

/// The value of a string literal config key. Only a literal can be proved
/// at compile time to name a manifest-declared key, so only a literal takes
/// the strict `CONFIG` table path. Every other key expression routes to the
/// host `noctalia.getConfig` read, the same fallback undeclared literal
/// keys already use.
pub(crate) fn literal_config_key(expr: &Expr) -> Option<String> {
    match strip_reference(expr) {
        Expr::Lit(ExprLit {
            lit: Lit::Str(lit), ..
        }) => Some(lit.value()),
        _ => None,
    }
}
impl Runtime {
    pub(crate) fn config_field_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        result: &str,
        field: &ConfigField,
    ) {
        let raw = if Runtime::strict(emitter_ref) {
            emitter_ref.uses_config_table = true;
            format!("CONFIG[{}]", quote(&field.key))
        } else {
            format!("noctalia.getConfig({})", quote(&field.key))
        };
        let target = lua_member(result, &field.name);
        let value = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, "do");
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::line(emitter_ref, &format!("local {value} = {raw}"));
        match field.kind {
            ConfigKind::Str => {
                let default = field.default.lua();
                let kind = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {kind} = type({value})"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if {kind} == \"string\" or {kind} == \"number\" or {kind} == \"boolean\" then {target} = tostring({value}) else {target} = {default} end"
                    ),
                );
            }
            ConfigKind::Bool => {
                let default = field.default.lua();
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if type({value}) == \"boolean\" then {target} = {value} else {target} = {default} end"
                    ),
                );
            }
            ConfigKind::F64 => {
                let number = Runtime::temp(emitter_ref);
                let default = field.default.lua();
                Runtime::line(
                    emitter_ref,
                    &format!("local {number} = tonumber({value})"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if {number} == nil then {target} = {default} else {target} = {number} end"
                    ),
                );
            }
            ConfigKind::I32 | ConfigKind::U32 => {
                let number = Runtime::temp(emitter_ref);
                let text = Runtime::temp(emitter_ref);
                let default = field.default.lua();
                let (minimum, maximum) =
                    ConfigLiteral::integer_range(field.kind)
                        .expect("integer config fields have a range");
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {text} = type({value}) == \"string\" and {value} or tostring({value})"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {number} = string.match({text}, \"^[+-]?%d+$\") and tonumber({text}) or nil"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if {number} == nil or {number} < {minimum} or {number} > {maximum} then {target} = {default} else {target} = {number} end"
                    ),
                );
            }
        }
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
    }
}

impl Runtime {
    /// Whether the entry's generated table carries this key.
    pub(crate) fn declares_config_key_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        key: &str,
    ) -> bool {
        emitter_ref.settings.iter().any(|item| item == key)
    }

    /// Whether this key expression is a string literal naming a declared key.
    /// A dynamic expression never qualifies, even when its emitted Lua text
    /// coincides with a declared key name.
    pub(crate) fn is_declared_config_key_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        literal_config_key(expr)
            .is_some_and(|key| Runtime::declares_config_key(emitter_ref, &key))
    }

    pub(crate) fn config_from_ctx_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        let Expr::Path(path) = strip_reference(&call.func) else {
            return Ok(None);
        };
        let Some(segments) = path_segments(&path.path) else {
            return Ok(None);
        };
        if segments.last().is_none_or(|name| name != "from_ctx")
            || segments.len() < 2
        {
            return Ok(None);
        }
        let class = segments[segments.len() - 2].clone();
        let Some(fields) = emitter_ref
            .program
            .config_fields(&emitter_ref.module, &class)
            .map(<[ConfigField]>::to_vec)
        else {
            return Ok(None);
        };
        if segments.len() > 2
            && segments[..segments.len() - 2] != [emitter_ref.module.clone()]
        {
            return Err(Error::at(
                call.span(),
                "a qualified config struct path is not supported: the field list comes from the calling module",
            ));
        }
        if args.len() != 1 || !Runtime::is_ctx_expr(emitter_ref, args[0]) {
            return Err(Error::at(call.span(), UNSUPPORTED_ARG));
        }

        let result = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {result} = {{}}"));
        emitter_ref.classes.insert(result.clone(), class.clone());
        emitter_ref.pending_class = Some(class);
        for field in fields {
            Runtime::config_field_rt(emitter_ref, &result, &field);
        }
        Ok(Some((result, Ty::VALUE)))
    }
}
