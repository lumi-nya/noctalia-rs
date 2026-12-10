use mlua::{Lua, Result as LuaResult, Table, Value as LuaValue};
use noctalia_rs::ui::{UiNode, node};
use serde_json::{Map, Value as JsonValue, json};

use crate::host::Collector;

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy)]
pub enum FunctionRole {
    Call,
    HostCallback,
}

pub struct Convert<'a> {
    lua: &'a Lua,
    role: FunctionRole,
    collector: &'a Collector,
}

impl<'a> Convert<'a> {
    pub fn new(
        lua: &'a Lua,
        role: FunctionRole,
        collector: &'a Collector,
    ) -> Self {
        Self {
            lua,
            role,
            collector,
        }
    }

    pub fn to_json(&self, value: LuaValue) -> LuaResult<JsonValue> {
        self.json_inner(value, 0)
    }

    fn json_inner(
        &self,
        value: LuaValue,
        depth: usize,
    ) -> LuaResult<JsonValue> {
        if depth > MAX_DEPTH {
            return Ok(JsonValue::Null);
        }
        match value {
            LuaValue::Nil => Ok(JsonValue::Null),
            LuaValue::Boolean(value) => Ok(JsonValue::Bool(value)),
            LuaValue::Integer(value) => Ok(json!(value)),
            LuaValue::Number(value) => Ok(json!(value)),
            LuaValue::String(value) => {
                let bytes = value.as_bytes();
                match std::str::from_utf8(&bytes) {
                    Ok(text) => Ok(JsonValue::String(text.to_owned())),
                    Err(_) => Ok(json!({
                        noctalia_rs::bytes::BYTES_KEY:
                            noctalia_rs::bytes::encode_hex(&bytes),
                    })),
                }
            }
            LuaValue::Function(function) => Ok(self.marker(&function)?),
            LuaValue::Table(table) => {
                if let Some(marker) = table_marker(&table)? {
                    return Ok(marker);
                }
                if is_array(&table) {
                    let length = table.raw_len();
                    let mut values = Vec::with_capacity(length);
                    for index in 1..=length {
                        let item = table.raw_get::<LuaValue>(index)?;
                        values.push(self.json_inner(item, depth + 1)?);
                    }
                    return Ok(JsonValue::Array(values));
                }
                let length = table.raw_len();
                let mut pairs: Vec<(LuaValue, LuaValue)> = Vec::new();
                for pair in table.pairs::<LuaValue, LuaValue>() {
                    pairs.push(pair?);
                }
                let sequential = length > 0
                    && pairs.len() == length
                    && pairs.iter().all(|(key, _)| {
                        matches!(key, LuaValue::Integer(index) if *index >= 1 && *index <= length as mlua::Integer)
                    });
                if sequential {
                    let mut slots: Vec<Option<JsonValue>> = Vec::new();
                    slots.resize_with(length, || None);
                    for (key, item) in pairs {
                        if let LuaValue::Integer(index) = key {
                            let converted = self.json_inner(item, depth + 1)?;
                            let slot = usize::try_from(index - 1)
                                .unwrap_or(usize::MAX);
                            if let Some(target) = slots.get_mut(slot) {
                                *target = Some(converted);
                            }
                        }
                    }
                    let mut values = Vec::with_capacity(length);
                    for slot in slots {
                        values.push(slot.unwrap_or(JsonValue::Null));
                    }
                    return Ok(JsonValue::Array(values));
                }
                let mut object = Map::new();
                for (key, item) in pairs {
                    let key = display_key(self.lua, key);
                    let item = self.json_inner(item, depth + 1)?;
                    object.insert(key, item);
                }
                Ok(JsonValue::Object(object))
            }
            _ => Ok(JsonValue::Null),
        }
    }

    fn marker(&self, function: &mlua::Function) -> LuaResult<JsonValue> {
        let id = self.collector.register(function);
        match self.role {
            FunctionRole::Call => Ok(json!({ "__call": id })),
            FunctionRole::HostCallback => Ok(json!({ "__host_callback": id })),
        }
    }

    pub fn ui_node(&self, value: LuaValue) -> LuaResult<UiNode> {
        self.ui_inner(value, 0)
    }

    fn ui_inner(&self, value: LuaValue, depth: usize) -> LuaResult<UiNode> {
        if depth > MAX_DEPTH {
            return Ok(node("label", json!({ "text": "..." }), Vec::new()));
        }
        let LuaValue::Table(table) = value else {
            let text = display(self.lua, value);
            return Ok(node("label", json!({ "text": text }), Vec::new()));
        };
        let kind = match table.raw_get::<LuaValue>("kind")? {
            LuaValue::String(value) => value.to_string_lossy().to_string(),
            other => display(self.lua, other),
        };
        let props = match table.raw_get::<LuaValue>("props")? {
            LuaValue::Nil => json!({}),
            props => self.json_inner(props, depth + 1)?,
        };
        let mut children = Vec::new();
        let LuaValue::Table(children_table) =
            table.raw_get::<LuaValue>("children")?
        else {
            return Ok(node(&kind, props, children));
        };
        for index in 1..=children_table.raw_len() {
            let child = children_table.raw_get::<LuaValue>(index)?;
            children.push(self.ui_inner(child, depth + 1)?);
        }
        Ok(node(&kind, props, children))
    }
}

pub fn display(lua: &Lua, value: LuaValue) -> String {
    match lua.coerce_string(value.clone()) {
        Ok(Some(text)) => text.to_string_lossy().to_string(),
        _ => match value {
            LuaValue::Nil => "nil".to_owned(),
            other => format!("{other:?}"),
        },
    }
}

pub fn string_arg(lua: &Lua, args: &[LuaValue], index: usize) -> String {
    match args.get(index) {
        Some(LuaValue::String(value)) => value.to_string_lossy(),
        Some(LuaValue::Integer(value)) => value.to_string(),
        Some(LuaValue::Nil) => "nil".to_owned(),
        Some(value) => display(lua, value.clone()),
        None => String::new(),
    }
}

fn display_key(lua: &Lua, key: LuaValue) -> String {
    match &key {
        LuaValue::String(value) => value.to_string_lossy(),
        LuaValue::Integer(value) => value.to_string(),
        _ => display(lua, key),
    }
}

fn table_marker(table: &Table) -> LuaResult<Option<JsonValue>> {
    // Only a sole-key table is a generated marker. A table that merely
    // carries a `__call` field among others is ordinary data and must
    // encode with every field intact.
    let mut entries = 0_usize;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let _ = pair?;
        entries = entries.saturating_add(1);
        if entries > 1 {
            return Ok(None);
        }
    }
    for (key, field) in
        [("__call", "__call"), ("__host_callback", "__host_callback")]
    {
        let value = table.raw_get::<LuaValue>(key)?;
        if let LuaValue::String(name) = value {
            return Ok(Some(
                json!({ field: name.to_string_lossy().to_string() }),
            ));
        }
    }
    Ok(None)
}

pub use noctalia_rs::ARRAY_MARKER;

pub fn array_marker(lua: &Lua) -> LuaResult<Table> {
    if let Ok(table) = lua.named_registry_value::<Table>(ARRAY_MARKER) {
        return Ok(table);
    }
    let table = lua.create_table()?;
    table.raw_set(ARRAY_MARKER, true)?;
    lua.set_named_registry_value(ARRAY_MARKER, &table)?;
    Ok(table)
}

pub fn mark_array(lua: &Lua, table: &Table) -> LuaResult<()> {
    table.set_metatable(Some(array_marker(lua)?));
    Ok(())
}

pub fn is_array(table: &Table) -> bool {
    table
        .metatable()
        .and_then(|meta| meta.raw_get::<bool>(ARRAY_MARKER).ok())
        .unwrap_or(false)
}

pub fn from_json(lua: &Lua, value: &JsonValue) -> LuaResult<LuaValue> {
    from_json_inner(lua, value, false)
}

/// Converts a host query value into Lua, decoding bridge byte markers.
pub fn from_json_with_bytes(
    lua: &Lua,
    value: &JsonValue,
) -> LuaResult<LuaValue> {
    from_json_inner(lua, value, true)
}

fn from_json_inner(
    lua: &Lua,
    value: &JsonValue,
    decode_bytes: bool,
) -> LuaResult<LuaValue> {
    if decode_bytes && let Some(bytes) = noctalia_rs::bytes::marker_bytes(value)
    {
        return Ok(LuaValue::String(lua.create_string(bytes)?));
    }
    match value {
        JsonValue::Null => Ok(LuaValue::Nil),
        JsonValue::Bool(value) => Ok(LuaValue::Boolean(*value)),
        JsonValue::Number(value) => {
            if let Some(integer) = value.as_i64() {
                match mlua::Integer::try_from(integer) {
                    Ok(value) => Ok(LuaValue::Integer(value)),
                    Err(_) => Ok(LuaValue::Number(integer as f64)),
                }
            } else {
                Ok(LuaValue::Number(value.as_f64().unwrap_or_default()))
            }
        }
        JsonValue::String(value) => {
            Ok(LuaValue::String(lua.create_string(value)?))
        }
        JsonValue::Array(values) => {
            let table = lua.create_table()?;
            for (index, item) in values.iter().enumerate() {
                let item = from_json_inner(lua, item, decode_bytes)?;
                table.raw_set(index + 1, item)?;
            }
            mark_array(lua, &table)?;
            Ok(LuaValue::Table(table))
        }
        JsonValue::Object(values) => {
            let table = lua.create_table()?;
            for (key, item) in values {
                let item = from_json_inner(lua, item, decode_bytes)?;
                table.set(key.as_str(), item)?;
            }
            Ok(LuaValue::Table(table))
        }
    }
}

pub fn params(value: &JsonValue) -> Vec<(String, String)> {
    let Some(object) = value.as_object() else {
        return Vec::new();
    };
    object
        .iter()
        .map(|(key, item)| {
            let value = match item {
                JsonValue::String(value) => value.clone(),
                JsonValue::Null => String::new(),
                other => other.to_string(),
            };
            (key.clone(), value)
        })
        .collect()
}
