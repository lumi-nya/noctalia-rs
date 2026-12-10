//! Lowering for `#[derive(Config)]` reads.
//!
//! The derive macro generates a native `from_ctx` for `off` builds. The
//! compiler sees the raw struct instead, so it lowers the same method here and
//! reads the build's `CONFIG` table directly in strict mode.

use super::*;
use crate::config::{ConfigField, ConfigKind, ConfigLiteral};

const UNSUPPORTED_ARG: &str =
    "Config::from_ctx takes the handler's &Context as its only argument";

/// The value of a string literal config key. Only a literal can be proved
/// at compile time to name a manifest-declared key, so only a literal takes
/// the strict `CONFIG` table path. Every other key expression routes to the
/// host `noctalia.getConfig` read, the same fallback undeclared literal
/// keys already use.
pub(super) fn literal_config_key(expr: &Expr) -> Option<String> {
    match strip_reference(expr) {
        Expr::Lit(ExprLit {
            lit: Lit::Str(lit), ..
        }) => Some(lit.value()),
        _ => None,
    }
}

impl<'a> Emitter<'a> {
    /// Whether the entry's generated table carries this key.
    pub(super) fn declares_config_key(&self, key: &str) -> bool {
        self.settings.iter().any(|item| item == key)
    }

    /// Whether this key expression is a string literal naming a declared key.
    /// A dynamic expression never qualifies, even when its emitted Lua text
    /// coincides with a declared key name.
    pub(super) fn is_declared_config_key(&self, expr: &Expr) -> bool {
        literal_config_key(expr)
            .is_some_and(|key| self.declares_config_key(&key))
    }

    pub(super) fn config_from_ctx(
        &mut self,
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
        let Some(fields) = self
            .program
            .config_fields(&self.module, &class)
            .map(<[ConfigField]>::to_vec)
        else {
            return Ok(None);
        };
        if segments.len() > 2
            && segments[..segments.len() - 2] != [self.module.clone()]
        {
            return Err(Error::at(
                call.span(),
                "a qualified config struct path is not supported: the field list comes from the calling module",
            ));
        }
        if args.len() != 1 || !self.is_ctx_expr(args[0]) {
            return Err(Error::at(call.span(), UNSUPPORTED_ARG));
        }

        let result = self.temp();
        self.line(&format!("local {result} = {{}}"));
        self.classes.insert(result.clone(), class.clone());
        self.pending_class = Some(class);
        for field in fields {
            self.config_field(&result, &field);
        }
        Ok(Some((result, Ty::VALUE)))
    }

    fn config_field(&mut self, result: &str, field: &ConfigField) {
        let raw = if self.strict() {
            self.uses_config_table = true;
            format!("CONFIG[{}]", quote(&field.key))
        } else {
            format!("noctalia.getConfig({})", quote(&field.key))
        };
        let target = lua_member(result, &field.name);
        let value = self.temp();
        self.line("do");
        self.indent = self.indent.saturating_add(1);
        self.line(&format!("local {value} = {raw}"));
        match field.kind {
            ConfigKind::Str => {
                let default = field.default.lua();
                let kind = self.temp();
                self.line(&format!("local {kind} = type({value})"));
                self.line(&format!(
                    "if {kind} == \"string\" or {kind} == \"number\" or {kind} == \"boolean\" then {target} = tostring({value}) else {target} = {default} end"
                ));
            }
            ConfigKind::Bool => {
                let default = field.default.lua();
                self.line(&format!(
                    "if type({value}) == \"boolean\" then {target} = {value} else {target} = {default} end"
                ));
            }
            ConfigKind::F64 => {
                let number = self.temp();
                let default = field.default.lua();
                self.line(&format!("local {number} = tonumber({value})"));
                self.line(&format!(
                    "if {number} == nil then {target} = {default} else {target} = {number} end"
                ));
            }
            ConfigKind::I32 | ConfigKind::U32 => {
                let number = self.temp();
                let text = self.temp();
                let default = field.default.lua();
                let (minimum, maximum) =
                    ConfigLiteral::integer_range(field.kind)
                        .expect("integer config fields have a range");
                self.line(&format!(
                    "local {text} = type({value}) == \"string\" and {value} or tostring({value})"
                ));
                self.line(&format!(
                    "local {number} = string.match({text}, \"^[+-]?%d+$\") and tonumber({text}) or nil"
                ));
                self.line(&format!(
                    "if {number} == nil or {number} < {minimum} or {number} > {maximum} then {target} = {default} else {target} = {number} end"
                ));
            }
        }
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
    }
}
