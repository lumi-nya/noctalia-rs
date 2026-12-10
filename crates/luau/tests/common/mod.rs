use std::path::PathBuf;

use noctalia_rs::Context;
use noctalia_rs::Op;
use noctalia_rs::compat::Parts;
use noctalia_rs_compiler::{
    EntryKind, NativeMode, Options, StrictOptions, compile,
};
use serde_json::{Value, json};

pub const CONFIG: &str = "local CONFIG = {}\n";
pub const TRANSLATIONS: &str =
    "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n";

pub struct ContextBuilder<'a> {
    entry: &'a str,
    event: &'a str,
    payload: Value,
    config: Value,
    state: Value,
    host: Value,
    data_dir: PathBuf,
    translations: Value,
}

impl<'a> ContextBuilder<'a> {
    pub fn new(entry: &'a str, event: &'a str) -> Self {
        Self {
            entry,
            event,
            payload: json!({}),
            config: json!({}),
            state: json!({}),
            host: json!({}),
            data_dir: PathBuf::from("/tmp/noctalia-test"),
            translations: json!({}),
        }
    }

    pub fn payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }

    pub fn config(mut self, config: Value) -> Self {
        self.config = config;
        self
    }

    pub fn state(mut self, state: Value) -> Self {
        self.state = state;
        self
    }

    pub fn host(mut self, host: Value) -> Self {
        self.host = host;
        self
    }

    pub fn data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        self.data_dir = data_dir.into();
        self
    }

    pub fn translations(mut self, translations: Value) -> Self {
        self.translations = translations;
        self
    }

    pub fn build(self) -> Context {
        Context::new(
            Parts {
                entry: self.entry.to_owned(),
                event: self.event.to_owned(),
                payload: self.payload,
                config: self.config,
                state: self.state,
                host: self.host,
                data_dir: self.data_dir,
            },
            self.translations,
        )
    }
}

#[derive(Clone, Copy)]
pub struct OptionsBuilder<'a> {
    entry: &'a str,
    state_key: &'a str,
    kind: EntryKind,
    native: NativeMode,
    strings: &'a [&'a str],
    settings: &'a [&'a str],
    strict: Option<StrictOptions<'a>>,
    modules: &'a [noctalia_rs_compiler::Module<'a>],
}

impl<'a> OptionsBuilder<'a> {
    pub fn new(entry: &'a str) -> Self {
        Self {
            entry,
            state_key: "",
            kind: EntryKind::Widget,
            native: NativeMode::Deny,
            strings: &[],
            settings: &[],
            strict: None,
            modules: &[],
        }
    }

    pub fn state_key(mut self, state_key: &'a str) -> Self {
        self.state_key = state_key;
        self
    }

    pub fn kind(mut self, kind: EntryKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn native(mut self, native: NativeMode) -> Self {
        self.native = native;
        self
    }

    pub fn keys(mut self, keys: &'a [&'a str]) -> Self {
        self.strings = keys;
        self.settings = keys;
        self
    }

    pub fn modules(
        mut self,
        modules: &'a [noctalia_rs_compiler::Module<'a>],
    ) -> Self {
        self.modules = modules;
        self
    }
    pub fn strict(mut self, config: &'a str) -> Self {
        self.strict = Some(StrictOptions {
            config,
            translations: TRANSLATIONS,
            assets: &[],
        });
        self
    }

    pub fn strict_if(self, on: bool, config: &'a str) -> Self {
        if on { self.strict(config) } else { self }
    }

    pub fn build(self) -> Options<'a> {
        Options {
            handler: "handler",
            entry: self.entry,
            state_key: self.state_key,
            kind: self.kind,
            strings: self.strings,
            settings: self.settings,
            module: "main",
            modules: self.modules,
            native: self.native,
            strict: self.strict,
        }
    }

    pub fn compile(self, handler: &str) -> String {
        self.try_compile(handler).expect("compile").source
    }

    pub fn try_compile(
        self,
        handler: &str,
    ) -> Result<noctalia_rs_compiler::Compiled, noctalia_rs_compiler::Error>
    {
        let source = format!(
            "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::{{Value, json}};\n\n{handler}\n"
        );
        compile(&source, &self.build())
    }

    pub fn compile_typed(self, handler: &str) -> String {
        let source = format!(
            "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::{{Value, json}};\n\n{handler}\n"
        );
        noctalia_rs_compiler::frontend::compile_typed(&source, &self.build())
            .expect("compile")
            .source
    }
}

pub fn dispatch_ops(entry: &str, source: &str, ctx: &Context) -> Vec<Value> {
    noctalia_rs_luau::dispatch(ctx, &[(entry, source)])
        .expect("dispatch")
        .iter()
        .filter(|op| !matches!(op, Op::HostCall { .. }))
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect()
}

pub fn dispatch_strict_ops(
    entry: &str,
    source: &str,
    ctx: &Context,
) -> Vec<Value> {
    noctalia_rs_luau::dispatch_strict(ctx, &[(entry, source)])
        .expect("strict dispatch")
        .iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect()
}

pub fn rust_ops(ops: Vec<Op>) -> Vec<Value> {
    ops.iter()
        .filter(|op| !matches!(op, Op::HostCall { .. }))
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect()
}

pub fn log_messages(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect()
}
