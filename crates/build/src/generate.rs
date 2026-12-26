use super::*;

pub(crate) fn write_meta(
    out: &mut String,
    root: &toml::Table,
) -> Result<(), BoxError> {
    let id = text(root.get("id").ok_or("missing id")?, "id")?;
    let name = text(root.get("name").ok_or("missing name")?, "name")?;
    let _ = writeln!(out, "pub fn plugin() -> Plugin {{");
    let _ = writeln!(
        out,
        "    let meta = MetaBuilder::new().id({}).name({}).version(env!(\"CARGO_PKG_VERSION\"))",
        quote(id),
        quote(name)
    );

    if let Some(value) = root.get("author") {
        let _ =
            writeln!(out, "        .author({})", quote(text(value, "author")?));
    }
    if let Some(value) = root.get("plugin_api") {
        let _ =
            writeln!(out, "        .api({})", integer(value, "plugin_api")?);
    }
    if let Some(value) = root.get("description") {
        let _ = writeln!(
            out,
            "        .description({})",
            quote(text(value, "description")?)
        );
    }
    if let Some(value) = root.get("tags") {
        let tags = string_list(value, "tags")?;
        let _ = writeln!(out, "        .tags({})", rust_list(&tags));
    }
    if let Some(value) = root.get("icon") {
        let _ = writeln!(out, "        .icon({})", quote(text(value, "icon")?));
    }
    if let Some(value) = root.get("license") {
        let _ = writeln!(
            out,
            "        .license({})",
            quote(text(value, "license")?)
        );
    }
    if let Some(value) = root.get("dependencies") {
        let deps = string_list(value, "dependencies")?;
        let _ = writeln!(out, "        .dependencies({})", rust_list(&deps));
    }
    if let Some(value) = root.get("deprecated") {
        let _ = writeln!(
            out,
            "        .deprecated({})",
            bool_value(value, "deprecated")?
        );
    }
    let _ = writeln!(out, "        .build();");
    let _ = writeln!(out, "    let mut plugin = Plugin::new(meta);");
    Ok(())
}

pub(crate) fn write_settings(
    out: &mut String,
    root: &toml::Table,
    label: &str,
) -> Result<(), BoxError> {
    let Some(value) = root.get("setting") else {
        return Ok(());
    };
    let settings = array(value, label)?;
    for (index, value) in settings.iter().enumerate() {
        let item = table(value, &format!("{label}[{index}]"))?;
        let expression =
            setting_expression(item, &format!("{label}[{index}]"))?;
        let _ = writeln!(out, "    plugin = plugin.setting({expression});");
    }
    Ok(())
}

pub(crate) fn setting_expression(
    item: &toml::Table,
    label: &str,
) -> Result<String, BoxError> {
    let key = text(item.get("key").ok_or("missing setting key")?, "key")?;
    let label_key = text(
        item.get("label_key").ok_or("missing label_key")?,
        "label_key",
    )?;
    let ty = text(item.get("type").ok_or("missing type")?, "type")?;
    let default = item.get("default");
    let mut expression = match ty {
        "bool" => format!(
            "Setting::bool({}, {}, {})",
            quote(key),
            quote(label_key),
            default
                .map(|value| bool_value(value, "default"))
                .transpose()?
                .unwrap_or(false)
        ),
        "string" | "folder" | "glyph" | "color" => {
            let value = quote(
                default
                    .map(|value| text(value, "default"))
                    .transpose()?
                    .unwrap_or(""),
            );
            format!(
                "Setting::{ty}({}, {}, {value})",
                quote(key),
                quote(label_key)
            )
        }
        "string_list" => {
            let values = default
                .map(|value| string_list(value, "default"))
                .transpose()?
                .unwrap_or_default();
            format!(
                "Setting::string_list({}, {}, {})",
                quote(key),
                quote(label_key),
                rust_list(&values)
            )
        }
        "string_map" => {
            let pairs = match default {
                Some(value) => {
                    map_pairs(table(value, "default")?, "string_map value")?
                }
                None => String::new(),
            };
            format!(
                "Setting::string_map({}, {}, &[{pairs}])",
                quote(key),
                quote(label_key)
            )
        }
        "int" | "double" => {
            let value = default
                .map(|value| number(value, "default"))
                .transpose()?
                .unwrap_or(0.0);
            let minimum = optional_number(item, "min")?;
            let maximum = optional_number(item, "max")?;
            let config =
                format!("({}, {}, {})", f64_literal(value), minimum, maximum);
            let name = if ty == "int" { "int" } else { "double" };
            format!(
                "Setting::{name}({}, {}, {config})",
                quote(key),
                quote(label_key)
            )
        }
        "select" => {
            let value = quote(
                default
                    .map(|value| text(value, "default"))
                    .transpose()?
                    .unwrap_or(""),
            );
            let options = array(
                item.get("options").ok_or("missing options")?,
                "options",
            )?;
            let pairs = options
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let row = table(option, &format!("options[{index}]"))?;
                    let option_value = text(
                        row.get("value").ok_or("missing option value")?,
                        "option value",
                    )?;
                    let label = text(
                        row.get("label_key").ok_or("missing label_key")?,
                        "option label_key",
                    )?;
                    Ok(format!("({}, {})", quote(option_value), quote(label)))
                })
                .collect::<Result<Vec<_>, BoxError>>()?
                .join(", ");
            format!(
                "Setting::select({}, {}, ({value}, &[{pairs}]))",
                quote(key),
                quote(label_key)
            )
        }
        "file" => {
            let value = quote(
                default
                    .map(|value| text(value, "default"))
                    .transpose()?
                    .unwrap_or(""),
            );
            let extensions = item
                .get("extensions")
                .map(|value| string_list(value, "extensions"))
                .transpose()?
                .unwrap_or_default();
            format!(
                "Setting::file({}, {}, ({value}, {}))",
                quote(key),
                quote(label_key),
                rust_list(&extensions)
            )
        }
        other => {
            return Err(
                format!("{label}: unsupported setting type {other}").into()
            );
        }
    };

    if let Some(value) = item.get("description_key") {
        let value = quote(text(value, "description_key")?);
        let _ = write!(expression, ".description({value})");
    }
    if let Some(value) = item.get("visible_when") {
        let rule = table(value, "visible_when")?;
        let key = quote(text(rule.get("key").ok_or("missing key")?, "key")?);
        let values =
            string_list(rule.get("values").ok_or("missing values")?, "values")?;
        let _ =
            write!(expression, ".visible_when({key}, {})", rust_list(&values));
    }
    if let Some(value) = item.get("step") {
        let _ = write!(
            expression,
            ".step({})",
            f64_literal(number(value, "step")?)
        );
    }
    if let Some(value) = item.get("advanced") {
        let _ =
            write!(expression, ".advanced({})", bool_value(value, "advanced")?);
    }
    if let Some(value) = item.get("secret") {
        let _ = write!(expression, ".secret({})", bool_value(value, "secret")?);
    }
    Ok(expression)
}

pub(crate) fn optional_number(
    item: &toml::Table,
    key: &str,
) -> Result<String, BoxError> {
    let Some(value) = item.get(key) else {
        return Ok("None".to_owned());
    };
    Ok(format!("Some({})", f64_literal(number(value, key)?)))
}

pub(crate) fn write_entries(
    out: &mut String,
    root: &toml::Table,
    context: &mut CompileContext<'_>,
) -> Result<(), BoxError> {
    for (key, value) in root {
        let entries_shaped = value.as_array().is_some_and(|items| {
            !items.is_empty() && items.iter().all(Value::is_table)
        });
        if entries_shaped
            && !ENTRY_KINDS.contains(&key.as_str())
            && key != "setting"
        {
            return Err(format!(
                "unknown entry kind `{key}` in noctalia.toml; expected one of {}",
                ENTRY_KINDS.join(", ")
            )
            .into());
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    for &kind in ENTRY_KINDS {
        let Some(value) = root.get(kind) else {
            continue;
        };
        for (index, item) in array(value, kind)?.iter().enumerate() {
            let label = format!("{kind}[{index}]");
            let row = table(item, &label)?;
            if let Some(entry_id) = row.get("id") {
                let entry_id = text(entry_id, &format!("{label}.id"))?;
                if !ids.insert(entry_id.to_owned()) {
                    return Err(
                        format!("duplicate entry id `{entry_id}`").into()
                    );
                }
            }
            let expression = entry_expression(row, kind, &label, context)?;
            let _ = writeln!(out, "    plugin = plugin.entry({expression});");
        }
    }
    Ok(())
}

pub(crate) fn local_name(name: &str) -> String {
    format!("__p_{name}")
}

pub(crate) fn write_native(
    path: &Path,
    natives: &std::collections::BTreeMap<String, compiler::NativeFn>,
) -> Result<(), BoxError> {
    let needs_pathbuf = natives.values().any(|item| {
        item.params.iter().any(|param| {
            param
                .owned
                .as_deref()
                .is_some_and(|ty| ty.contains("PathBuf"))
        })
    });
    let needs_option_ref = natives.values().any(|item| {
        item.params
            .iter()
            .any(|param| param.pass == compiler::NativePass::AsRef)
    });
    let mut out = String::from(concat!(
        "// Native functions that run in the helper process.\n",
        "//\n",
        "// Every parameter type must implement `serde::de::DeserializeOwned` and\n",
        "// every success type must implement `serde::Serialize`. Error types must\n",
        "// implement `Display`.\n",
        "mod __noctalia_native {\n",
        "    use serde_json::Value;\n",
    ));
    if needs_pathbuf {
        out.push_str("    use std::path::PathBuf;\n");
    }
    if needs_option_ref {
        out.push_str(concat!(
            "\n",
            "    fn option_ref<T>(value: &Option<T>) -> Option<&T> {\n",
            "        value.as_ref()\n",
            "    }\n",
        ));
    }
    out.push_str(concat!(
        "\n",
        "    pub(crate) fn dispatch(\n",
        "        name: &str,\n",
        "        __args: Value,\n",
        "        __noctalia_context: Option<&noctalia_rs::Context>,\n",
        "    ) -> Result<Value, String> {\n",
        "        let _ = __noctalia_context;\n",
        "        match name {\n",
    ));
    for item in natives.values() {
        let mut rust_path = String::from("crate::");
        if item.module != "main" {
            rust_path.push_str(&item.module);
            rust_path.push_str("::");
        }
        if let Some(class) = &item.class {
            rust_path.push_str(class);
            rust_path.push_str("::");
        }
        rust_path.push_str(&item.function);
        let mut args = Vec::new();
        let mut needs_context = false;
        for param in &item.params {
            if param.kind == compiler::NativeParamKind::Context {
                needs_context = true;
                args.push("__handler_context".to_owned());
                continue;
            }
            let local = local_name(&param.name);
            args.push(match param.pass {
                compiler::NativePass::Value => local,
                compiler::NativePass::Ref => format!("&{local}"),
                compiler::NativePass::Slice => format!("&{local}[..]"),
                compiler::NativePass::AsRef => format!("option_ref(&{local})"),
                compiler::NativePass::AsDeref => format!("{local}.as_deref()"),
            });
        }
        let args = args.join(", ");
        let _ = writeln!(out, "            {} => {{", quote(&item.name));
        if needs_context {
            let _ = writeln!(
                out,
                "                let __handler_context = __noctalia_context.ok_or(\"native function `{}` needs the handler context\")?;",
                item.name
            );
        }
        for param in &item.params {
            if param.kind == compiler::NativeParamKind::Context {
                continue;
            }
            let name = &param.name;
            let local = local_name(name);
            let declared = param
                .owned
                .as_deref()
                .map_or_else(String::new, |ty| format!(": {ty} "));
            let _ = writeln!(
                out,
                "                let {local}{declared}= serde_json::from_value(__args.get({}).cloned().unwrap_or(Value::Null)).map_err(|error| format!(\"{}: {{error}}\"))?;",
                quote(name),
                name
            );
        }
        if item.result {
            let _ =
                writeln!(out, "                match {rust_path}({args}) {{");
            let _ = writeln!(
                out,
                "                    Ok(value) => serde_json::to_value(value).map_err(|error| error.to_string()),"
            );
            let _ = writeln!(
                out,
                "                    Err(error) => Err(error.to_string()),"
            );
            let _ = writeln!(out, "                }}");
        } else {
            let _ = writeln!(
                out,
                "                serde_json::to_value({rust_path}({args})).map_err(|error| error.to_string())"
            );
        }
        let _ = writeln!(out, "            }}");
    }
    out.push_str(concat!(
        "            _ => Err(format!(\"unknown native function `{name}`\")),\n",
        "        }\n",
        "    }\n",
        "}\n",
    ));
    write_if_changed(path, out.as_bytes())?;
    Ok(())
}

pub(crate) fn entry_expression(
    row: &toml::Table,
    kind: &str,
    label: &str,
    context: &mut CompileContext<'_>,
) -> Result<String, BoxError> {
    let id = text(row.get("id").ok_or("missing entry id")?, "id")?;
    let handler = row
        .get("handler")
        .map(|value| text(value, "handler"))
        .transpose()?
        .unwrap_or("dispatch");
    let handler_name = handler;
    let handler = identifier(handler);
    let script = row
        .get("entry")
        .map(|value| text(value, "entry"))
        .transpose()?
        .map(|value| value.strip_suffix(".luau").unwrap_or(value));
    let entry_kind = match kind {
        "service" => "EntryKind::Service".to_owned(),
        "widget" => "EntryKind::Widget".to_owned(),
        "shortcut" => "EntryKind::Shortcut".to_owned(),
        "desktop_widget" => "EntryKind::DesktopWidget".to_owned(),
        "launcher_provider" => {
            let prefix =
                text(row.get("prefix").ok_or("missing prefix")?, "prefix")?;
            let glyph = row
                .get("glyph")
                .map(|value| text(value, "glyph"))
                .transpose()?
                .unwrap_or("");
            format!(
                "EntryKind::LauncherProvider {{ prefix: {}.to_owned(), glyph: {}.to_owned() }}",
                quote(prefix),
                quote(glyph)
            )
        }
        "panel" => {
            let width = numeric_or_text(row.get("width"), "width", 320)?;
            let height = numeric_or_text(row.get("height"), "height", 240)?;
            format!("EntryKind::Panel {{ width: {width}, height: {height} }}")
        }
        "layer" => {
            let config = layer_config(row)?;
            format!("EntryKind::Layer {{ config: Box::new({config}) }}")
        }
        other => {
            return Err(
                format!("{label}: unsupported entry kind {other}").into()
            );
        }
    };

    let settings = row
        .get("setting")
        .map(|value| {
            array(value, "setting")?
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    setting_expression(
                        table(item, &format!("setting[{index}]"))?,
                        label,
                    )
                })
                .collect::<Result<Vec<_>, BoxError>>()
        })
        .transpose()?
        .unwrap_or_default();
    let settings = format!("vec![{}]", settings.join(", "));
    let config = entry_config(row, script)?;
    let mut expression = format!(
        "Entry::configured(({}.to_owned(), {entry_kind}, {settings}, {config}), {handler})",
        quote(id)
    );
    if let Some(constant) =
        compile_entry(row, id, script, kind, handler_name, context)?
    {
        let _ = write!(expression, ".with_luau({constant})");
    } else {
        if context.write_report {
            // The staging copy rejects a path outside the plugin tree, so the
            // report measures only a script the build would stage.
            let file = script_file(script.unwrap_or(id));
            let measured = safe_relative_path(&file, "entry")
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default();
            context
                .report
                .push_uncompiled(id, context.source, &measured)?;
        }
    }
    Ok(expression)
}

pub(crate) fn compiler_kind(
    kind: &str,
) -> Result<compiler::EntryKind, BoxError> {
    Ok(match kind {
        "service" => compiler::EntryKind::Service,
        "widget" => compiler::EntryKind::Widget,
        "shortcut" => compiler::EntryKind::Shortcut,
        "desktop_widget" => compiler::EntryKind::DesktopWidget,
        "launcher_provider" => compiler::EntryKind::Launcher,
        "panel" => compiler::EntryKind::Panel,
        "layer" => compiler::EntryKind::Layer,
        other => return Err(format!("unsupported entry kind {other}").into()),
    })
}

pub(crate) fn setting_tables(
    value: Option<&Value>,
) -> impl Iterator<Item = &toml::Table> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|items| items.iter().filter_map(Value::as_table))
}

/// Setting keys declared for one entry, plugin level plus entry level.
pub(crate) fn setting_keys(value: Option<&Value>) -> Vec<String> {
    let mut keys = Vec::new();
    collect_setting_keys(value, &mut keys);
    keys
}

pub(crate) fn collect_setting_keys(
    value: Option<&Value>,
    keys: &mut Vec<String>,
) {
    for table in setting_tables(value) {
        if let Some(key) = table.get("key").and_then(Value::as_str)
            && !keys.iter().any(|existing| existing == key)
        {
            keys.push(key.to_owned());
        }
    }
}

pub(crate) fn string_settings(root: &toml::Table) -> Vec<String> {
    let mut keys = Vec::new();
    collect_string_settings(root.get("setting"), &mut keys);
    for kind in ENTRY_KINDS {
        let Some(entries) = root.get(*kind).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            if let Some(table) = entry.as_table() {
                collect_string_settings(table.get("setting"), &mut keys);
            }
        }
    }
    keys
}

pub(crate) fn collect_string_settings(
    value: Option<&Value>,
    keys: &mut Vec<String>,
) {
    for table in setting_tables(value) {
        if table.get("type").and_then(Value::as_str) != Some("string") {
            continue;
        }
        if let Some(key) = table.get("key").and_then(Value::as_str) {
            keys.push(key.to_owned());
        }
    }
}

pub(crate) fn state_key(root: &toml::Table) -> Result<String, BoxError> {
    let id = text(root.get("id").ok_or("missing id")?, "id")?;
    let last = id.split('/').next_back().unwrap_or(id);
    Ok(format!("{last}.state"))
}
