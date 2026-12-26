use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use noctalia_rs_compiler as compiler;
use toml::Value;

pub mod config;
mod report;
pub mod strict;

type BoxError = Box<dyn Error>;
type EntryScripts = Vec<(String, String)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CompileMode {
    Auto,
    Strict,
    Off,
}

fn compile_mode(
    root: &toml::Table,
    env_override: Option<&str>,
) -> Result<CompileMode, BoxError> {
    let (value, label) = match env_override {
        Some(value) => (value, "NOCTALIA_RS_COMPILE"),
        None => match root.get("compile") {
            Some(value) => (text(value, "compile")?, "compile"),
            None => ("auto", "compile"),
        },
    };
    match value {
        "auto" => Ok(CompileMode::Auto),
        "strict" => Ok(CompileMode::Strict),
        "off" => Ok(CompileMode::Off),
        other => Err(format!(
            "{label} must be `auto`, `strict`, or `off`: {other}"
        )
        .into()),
    }
}

const ENTRY_KINDS: &[&str] = &[
    "service",
    "widget",
    "shortcut",
    "launcher_provider",
    "desktop_widget",
    "panel",
    "layer",
];

#[derive(Default)]
struct Generated {
    prefix: String,
    body: String,
}

struct FileContext<'a> {
    generated: &'a mut Generated,
    source: &'a Path,
    out_dir: &'a Path,
    root: &'a toml::Table,
    mode: CompileMode,
    compiled_scripts: &'a std::collections::BTreeSet<String>,
}

struct CompileContext<'a> {
    source: &'a Path,
    out_dir: &'a Path,
    root: &'a toml::Table,
    mode: CompileMode,
    state_key: &'a str,
    strings: &'a [&'a str],
    plugin_settings: &'a [String],
    constants: &'a mut String,
    warnings: &'a mut Vec<String>,
    report: &'a mut report::BuildReport,
    write_report: bool,
    compiled_scripts: &'a mut std::collections::BTreeSet<String>,
    natives: &'a mut std::collections::BTreeMap<String, compiler::NativeFn>,
}

fn identifier(value: &str) -> String {
    let mut out = String::new();
    for (index, item) in value.chars().enumerate() {
        if item.is_ascii_alphanumeric() || item == '_' {
            out.push(item);
        } else {
            out.push('_');
        }
        if index == 0 && item.is_ascii_digit() {
            out.insert(0, '_');
        }
    }
    out
}

fn is_excluded_name(name: &str) -> bool {
    matches!(name, "target" | ".git" | ".tmp")
}
fn watch_tree(dir: &Path) -> Result<(), BoxError> {
    if !dir.is_dir() {
        return Ok(());
    }
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        if is_excluded_name(name) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            watch_tree(&path)?;
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    Ok(())
}

/// The file staging copies for an entry script, with one `.luau` suffix.
fn script_file(name: &str) -> String {
    if name.to_ascii_lowercase().ends_with(".luau") {
        name.to_owned()
    } else {
        format!("{name}.luau")
    }
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if fs::read(path).is_ok_and(|existing| existing.as_slice() == bytes) {
        return Ok(());
    }
    fs::write(path, bytes)
}

fn copy_if_changed(source: &Path, target: &Path) -> std::io::Result<()> {
    let source_meta = fs::metadata(source)?;
    let same = match fs::metadata(target) {
        Ok(target_meta) if target_meta.len() == source_meta.len() => {
            let mut source_file = fs::File::open(source)?;
            let mut target_file = fs::File::open(target)?;
            let mut source_chunk = [0u8; 8192];
            let mut target_chunk = [0u8; 8192];
            loop {
                let source_read = source_file.read(&mut source_chunk)?;
                let target_read = target_file.read(&mut target_chunk)?;
                if source_read != target_read
                    || !source_chunk
                        .iter()
                        .zip(target_chunk.iter())
                        .take(source_read)
                        .all(|(left, right)| left == right)
                {
                    break false;
                }
                if source_read == 0 {
                    break true;
                }
            }
        }
        _ => false,
    };
    if !same {
        if fs::symlink_metadata(target).is_ok() {
            fs::remove_file(target)?;
        }
        let _ = fs::copy(source, target)?;
    }
    fs::set_permissions(target, source_meta.permissions())
}

pub fn generate() -> Result<(), BoxError> {
    let manifest = Path::new("noctalia.toml");
    let out = std::env::var("OUT_DIR")?;
    println!("cargo:rerun-if-changed=noctalia.toml");
    println!("cargo:rerun-if-env-changed=NOCTALIA_RS_COMPILE");
    println!("cargo:rerun-if-env-changed=NOCTALIA_RS_BOUNDARY_REPORT");
    watch_tree(Path::new("."))?;
    generate_to(manifest, Path::new(&out))
}

pub fn generate_to(manifest: &Path, out_dir: &Path) -> Result<(), BoxError> {
    let env_override = match std::env::var_os("NOCTALIA_RS_COMPILE") {
        Some(value) => Some(
            value
                .to_str()
                .ok_or("NOCTALIA_RS_COMPILE must be valid UTF-8")?
                .to_owned(),
        ),
        None => None,
    };
    let report = std::env::var_os("NOCTALIA_RS_BOUNDARY_REPORT").is_some();
    let warnings = generate_with_report(
        manifest,
        out_dir,
        env_override.as_deref(),
        report,
    )?;
    for warning in warnings {
        println!("cargo:warning={warning}");
    }
    Ok(())
}

/// Deletes staged files this build did not write, so a removed entry,
/// asset, or translation cannot linger in OUT_DIR. Runs after writing and
/// only removes files outside the expected set, so unchanged outputs keep
/// their copy-if-changed fast path.
fn prune_stale(
    out_dir: &Path,
    source: &Path,
    root: &toml::Table,
    compiled_scripts: &std::collections::BTreeSet<String>,
) {
    let same_tree = match (out_dir.canonicalize(), source.canonicalize()) {
        (Ok(out), Ok(src)) => out == src,
        _ => out_dir == source,
    };
    if same_tree {
        return;
    }
    let mut luau: std::collections::BTreeSet<String> =
        compiled_scripts.iter().cloned().collect();
    if let Ok(sources) = declared_luau_sources(root) {
        for name in sources {
            if let Ok(relative) = safe_relative_path(&name, "luau source") {
                luau.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut assets = std::collections::BTreeSet::new();
    if let Ok(names) = optional_string_list(root, "assets") {
        for name in names {
            if let Ok(relative) = safe_relative_path(&name, "asset") {
                assets.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut translations = std::collections::BTreeSet::new();
    if let Ok(entries) = fs::read_dir(source.join("translations")) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && valid_translation(name)
            {
                translations.insert(name.to_owned());
            }
        }
    }
    prune_tree(&out_dir.join("luau"), &luau);
    prune_tree(&out_dir.join("assets"), &assets);
    prune_tree(&out_dir.join("translations"), &translations);
}

fn prune_tree(dir: &Path, expected: &std::collections::BTreeSet<String>) {
    prune_tree_at(dir, dir, expected);
}

fn prune_tree_at(
    root: &Path,
    dir: &Path,
    expected: &std::collections::BTreeSet<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_tree_at(root, &path, expected);
            let _ = fs::remove_dir(&path);
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !expected.contains(&relative) {
            let _ = fs::remove_file(&path);
        }
    }
}

fn generate_with_report(
    manifest: &Path,
    out_dir: &Path,
    env_override: Option<&str>,
    write_report: bool,
) -> Result<Vec<String>, BoxError> {
    let text = fs::read_to_string(manifest)?;
    let value: Value = toml::from_str(&text)?;
    let root = value.as_table().ok_or("manifest is not a table")?;
    let source = manifest
        .parent()
        .filter(|value| !value.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mode = compile_mode(root, env_override)?;
    // Only generated code reads a derived `Config`, so a manifest whose
    // entries all run a hand-written script never needs the source tree.
    if declares_handler(root) {
        config::validate(root, source)
            .map_err(|error| format!("config: {error}"))?;
    }
    let mut warnings = Vec::new();
    let mut boundary = report::BuildReport::new(match mode {
        CompileMode::Auto => "auto",
        CompileMode::Strict => "strict",
        CompileMode::Off => "off",
    });

    let mut generated = Generated::default();
    write_meta(&mut generated.body, root)
        .map_err(|error| format!("meta: {error}"))?;
    write_settings(&mut generated.body, root, "plugin")
        .map_err(|error| format!("settings: {error}"))?;
    let state_key = state_key(root)?;
    let string_keys = string_settings(root);
    let strings = string_keys.iter().map(String::as_str).collect::<Vec<_>>();
    let plugin_settings = setting_keys(root.get("setting"));
    let mut constants = String::new();
    let mut natives = std::collections::BTreeMap::new();
    let mut compiled_scripts = std::collections::BTreeSet::new();
    write_entries(
        &mut generated.body,
        root,
        &mut CompileContext {
            source,
            out_dir,
            root,
            mode,
            state_key: &state_key,
            strings: &strings,
            plugin_settings: &plugin_settings,
            constants: &mut constants,
            warnings: &mut warnings,
            natives: &mut natives,
            report: &mut boundary,
            write_report,
            compiled_scripts: &mut compiled_scripts,
        },
    )
    .map_err(|error| format!("entries: {error}"))?;
    let native_file = out_dir.join("native.rs");
    if natives.is_empty() {
        if native_file.exists() {
            fs::remove_file(native_file)?;
        }
    } else {
        write_native(&native_file, &natives)?;
        generated.prefix.push_str(
            "include!(concat!(env!(\"OUT_DIR\"), \"/native.rs\"));\n\n",
        );
    }
    generated.prefix.push_str(&constants);
    {
        let mut context = FileContext {
            generated: &mut generated,
            source,
            out_dir,
            root,
            mode,
            compiled_scripts: &compiled_scripts,
        };
        write_files(&mut context).map_err(|error| format!("files: {error}"))?;
    }
    prune_stale(out_dir, source, root, &compiled_scripts);
    let plugin = if natives.is_empty() {
        "    plugin\n}\n"
    } else {
        "    plugin.with_native(__noctalia_native::dispatch)\n}\n"
    };
    let _ = write!(generated.body, "{plugin}");
    let defaults = default_entry_scripts(root)?;
    if !defaults.is_empty() {
        let _ = writeln!(
            generated.prefix,
            "pub fn dispatch(ctx: &Context) -> Result<Vec<Op>> {{"
        );
        if generated.prefix.contains("pub const LUAU_SOURCES") {
            let _ = writeln!(
                generated.prefix,
                "    let script = match ctx.entry.as_str() {{"
            );
            for (id, script) in &defaults {
                let _ = writeln!(
                    generated.prefix,
                    "        {} => {},",
                    quote(id),
                    quote(script)
                );
            }
            let _ = writeln!(
                generated.prefix,
                "        _ => return Err(format!(\"unknown entry {{}}\", ctx.entry).into()),"
            );
            let _ = writeln!(generated.prefix, "    }};");
            let _ = writeln!(
                generated.prefix,
                "    noctalia_rs_luau::dispatch_entry(ctx, LUAU_SOURCES, script)"
            );
        } else {
            let _ = writeln!(
                generated.prefix,
                "    let _ = ctx;\n    let _ = serde_json::from_str::<serde_json::Value>(\"null\")?;"
            );
        }
        let _ = writeln!(generated.prefix, "}}\n");
    }
    generated.prefix.push_str(&generated.body);
    let out = generated.prefix;
    let out = qualify_types(&out);
    let target = out_dir.join("generated.rs");
    write_if_changed(&target, out.as_bytes())?;
    if write_report {
        boundary.write(out_dir)?;
    } else {
        report::BuildReport::clear(out_dir)?;
    }
    Ok(warnings)
}

fn declares_handler(root: &toml::Table) -> bool {
    ENTRY_KINDS.iter().any(|kind| {
        root.get(*kind)
            .and_then(Value::as_array)
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry
                        .as_table()
                        .is_some_and(|row| row.contains_key("handler"))
                })
            })
    })
}

fn default_entry_scripts(root: &toml::Table) -> Result<EntryScripts, BoxError> {
    let mut result = Vec::new();
    for &kind in ENTRY_KINDS {
        let Some(value) = root.get(kind) else {
            continue;
        };
        for item in array(value, kind)? {
            let row = table(item, kind)?;
            if row.contains_key("handler") {
                continue;
            }
            let id = text(row.get("id").ok_or("missing entry id")?, "id")?;
            let script = row
                .get("entry")
                .map(|value| text(value, "entry"))
                .transpose()?
                .unwrap_or(id);
            let script = script.strip_suffix(".luau").unwrap_or(script);
            result.push((id.to_owned(), script.to_owned()));
        }
    }
    Ok(result)
}

fn quote(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t")
    )
}

fn qualify_types(source: &str) -> String {
    let replacements = [
        ("MetaBuilder::", "noctalia_rs::MetaBuilder::"),
        ("Plugin::", "noctalia_rs::Plugin::"),
        ("-> Plugin", "-> noctalia_rs::Plugin"),
        ("Setting::", "noctalia_rs::Setting::"),
        ("Entry::configured", "noctalia_rs::Entry::configured"),
        ("EntryKind::", "noctalia_rs::EntryKind::"),
        ("EntryConfig::", "noctalia_rs::EntryConfig::"),
        ("LauncherCategory::", "noctalia_rs::LauncherCategory::"),
        ("LayerConfig::", "noctalia_rs::LayerConfig::"),
        ("ctx: &Context", "ctx: &noctalia_rs::Context"),
        (
            "Result<Vec<Op>>",
            "noctalia_rs::Result<Vec<noctalia_rs::Op>>",
        ),
    ];
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    loop {
        let quote_at = rest.find('"');
        let limit = quote_at.unwrap_or(rest.len());
        let comment_at = [rest[..limit].find("//"), rest[..limit].find("/*")]
            .into_iter()
            .flatten()
            .min();
        let index = match (quote_at, comment_at) {
            (Some(quote), Some(comment)) => Some(quote.min(comment)),
            (quote, comment) => quote.or(comment),
        };
        let Some(index) = index else {
            out.push_str(&qualify_code(rest, &replacements));
            break;
        };
        let (code, tail) = rest.split_at(index);
        out.push_str(&qualify_code(code, &replacements));
        if let Some(line) = tail.strip_prefix("//") {
            let end = line.find('\n').map_or(tail.len(), |at| at + 2);
            out.push_str(&tail[..end]);
            rest = &tail[end..];
            continue;
        }
        if tail.starts_with("/*") {
            let mut depth = 0_usize;
            let mut end = 0_usize;
            let mut chars = tail.char_indices().peekable();
            while let Some((at, character)) = chars.next() {
                if character == '/'
                    && chars.peek().is_some_and(|(_, next)| *next == '*')
                {
                    depth += 1;
                    chars.next();
                } else if character == '*'
                    && chars.peek().is_some_and(|(_, next)| *next == '/')
                {
                    depth -= 1;
                    chars.next();
                    end = at + 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    end = at + character.len_utf8();
                }
            }
            if depth > 0 {
                end = tail.len();
            }
            out.push_str(&tail[..end]);
            rest = &tail[end..];
            continue;
        }
        let mut quoted = String::from("\"");
        let mut chars = tail[1..].chars();
        let mut consumed = 1usize;
        let mut escaped = false;
        for character in chars.by_ref() {
            consumed += character.len_utf8();
            quoted.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                break;
            }
        }
        out.push_str(&quoted);
        rest = &tail[consumed..];
    }
    out
}

fn qualify_code(code: &str, replacements: &[(&str, &str)]) -> String {
    let mut result = code.to_owned();
    for (from, to) in replacements {
        result = result.replace(from, to);
    }
    result
}

fn map_pairs(map: &toml::Table, label: &str) -> Result<String, BoxError> {
    let mut pairs = Vec::new();
    for (key, value) in map {
        let value = text(value, label)?;
        pairs.push(format!("({}, {})", quote(key), quote(value)));
    }
    Ok(pairs.join(", "))
}

fn integer_map_pairs(
    map: &toml::Table,
    label: &str,
) -> Result<String, BoxError> {
    let mut pairs = Vec::new();
    for (key, value) in map {
        let value = integer(value, label)?;
        pairs.push(format!("({}, {})", quote(key), value));
    }
    Ok(pairs.join(", "))
}

fn valid_translation(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".json")
        && !name.contains('/')
        && !name.contains("..")
}

fn optional_string_list(
    root: &toml::Table,
    key: &str,
) -> Result<Vec<String>, BoxError> {
    match root.get(key) {
        Some(value) => string_list(value, key),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn safe_relative_path(
    value: &str,
    label: &str,
) -> Result<PathBuf, BoxError> {
    let normalized = value.replace('\\', "/");
    let path = Path::new(&normalized);
    let safe = !normalized.is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    if safe {
        Ok(path.to_path_buf())
    } else {
        Err(format!("{label} must be a relative path: {value}").into())
    }
}

/// Inlines literal `include_str!` files into the source handed to the compiler.
///
/// The compiler only sees source strings, so it cannot resolve those paths itself.
#[doc(hidden)]
pub fn resolve_includes(source: &str, file: &Path) -> Result<String, BoxError> {
    const NEEDLE: &str = "include_str!";
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut copied = 0_usize;
    let mut index = 0_usize;
    while index < bytes.len() {
        match bytes.get(index) {
            Some(b'/') if bytes.get(index + 1) == Some(&b'/') => {
                while bytes.get(index).is_some_and(|byte| *byte != b'\n') {
                    index += 1;
                }
            }
            Some(b'/') if bytes.get(index + 1) == Some(&b'*') => {
                let mut depth = 0_usize;
                while index < bytes.len() {
                    if bytes.get(index..index.saturating_add(2)) == Some(b"/*")
                    {
                        depth += 1;
                        index += 2;
                    } else if bytes.get(index..index.saturating_add(2))
                        == Some(b"*/")
                    {
                        depth -= 1;
                        index += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            Some(b'"') => {
                index += 1;
                while let Some(byte) = bytes.get(index) {
                    match byte {
                        b'\\' => index = index.saturating_add(2),
                        b'"' => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            Some(b'\'') => {
                let mut end = index + 1;
                if bytes.get(end) == Some(&b'\\') {
                    end += 2;
                } else {
                    end += 1;
                }
                if bytes.get(end) == Some(&b'\'') {
                    index = end + 1;
                } else {
                    index += 1;
                }
            }
            Some(&byte) if byte.is_ascii_alphabetic() || byte == b'_' => {
                let boundary = index == 0
                    || bytes.get(index - 1).is_none_or(|previous| {
                        !(previous.is_ascii_alphanumeric() || *previous == b'_')
                    });
                if boundary && source[index..].starts_with(NEEDLE) {
                    let mut cursor = index + NEEDLE.len();
                    while bytes
                        .get(cursor)
                        .is_some_and(|byte| byte.is_ascii_whitespace())
                    {
                        cursor += 1;
                    }
                    if bytes.get(cursor) == Some(&b'(') {
                        cursor += 1;
                        while bytes
                            .get(cursor)
                            .is_some_and(|byte| byte.is_ascii_whitespace())
                        {
                            cursor += 1;
                        }
                        if bytes.get(cursor) == Some(&b'"') {
                            cursor += 1;
                            let mut path: Vec<u8> = Vec::new();
                            let mut closed = false;
                            while let Some(&byte) = bytes.get(cursor) {
                                match byte {
                                    b'\\' => {
                                        if let Some(&next) =
                                            bytes.get(cursor + 1)
                                        {
                                            path.push(next);
                                            cursor += 2;
                                        } else {
                                            cursor += 1;
                                        }
                                    }
                                    b'"' => {
                                        closed = true;
                                        cursor += 1;
                                        break;
                                    }
                                    _ => {
                                        path.push(byte);
                                        cursor += 1;
                                    }
                                }
                            }
                            if !closed {
                                let before = &source[..index];
                                let line = before
                                    .bytes()
                                    .filter(|byte| *byte == b'\n')
                                    .count()
                                    + 1;
                                let column = before
                                    .rfind('\n')
                                    .map_or(before.len() + 1, |at| {
                                        before.len() - at
                                    });
                                return Err(format!(
                                    "{}:{line}:{column}: unterminated include_str! path",
                                    file.display()
                                )
                                .into());
                            }
                            let path =
                                String::from_utf8_lossy(&path).into_owned();
                            while bytes
                                .get(cursor)
                                .is_some_and(|byte| byte.is_ascii_whitespace())
                            {
                                cursor += 1;
                            }
                            if bytes.get(cursor) == Some(&b')') {
                                let target = file
                                    .parent()
                                    .unwrap_or_else(|| Path::new("."))
                                    .join(&path);
                                let text = fs::read_to_string(&target)
                                    .map_err(|error| {
                                        format!(
                                            "{}: include_str!({path}): {error}",
                                            file.display()
                                        )
                                    })?;
                                out.push_str(&source[copied..index]);
                                out.push_str(&format!("{text:?}"));
                                copied = cursor + 1;
                                index = copied;
                                continue;
                            }
                        }
                    }
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    out.push_str(&source[copied..]);
    Ok(out)
}

fn reserved_asset_path(value: &str) -> bool {
    value == "plugin.toml"
        || value == "lib"
        || value == "translations"
        || value.starts_with("lib/")
        || value.starts_with("translations/")
        || value.to_ascii_lowercase().ends_with(".luau")
}
fn text<'a>(value: &'a Value, label: &str) -> Result<&'a str, BoxError> {
    value
        .as_str()
        .ok_or_else(|| format!("{label} must be a string").into())
}

fn bool_value(value: &Value, label: &str) -> Result<bool, BoxError> {
    value
        .as_bool()
        .ok_or_else(|| format!("{label} must be a boolean").into())
}

fn integer(value: &Value, label: &str) -> Result<i64, BoxError> {
    value
        .as_integer()
        .ok_or_else(|| format!("{label} must be an integer").into())
}

fn number(value: &Value, label: &str) -> Result<f64, BoxError> {
    if let Some(inner) = value.as_integer() {
        if inner.unsigned_abs() > (1_u64 << 53) {
            return Err(format!(
                "{label} integer {inner} is not exactly representable as a double"
            )
            .into());
        }
        return Ok(inner as f64);
    }
    let number = value
        .as_float()
        .ok_or_else(|| format!("{label} must be a number"))?;
    if !number.is_finite() {
        return Err(format!("{label} must be finite").into());
    }
    Ok(number)
}

fn table<'a>(
    value: &'a Value,
    label: &str,
) -> Result<&'a toml::Table, BoxError> {
    value
        .as_table()
        .ok_or_else(|| format!("{label} must be a table").into())
}

fn array<'a>(value: &'a Value, label: &str) -> Result<&'a [Value], BoxError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{label} must be an array").into())
}

fn string_list(value: &Value, label: &str) -> Result<Vec<String>, BoxError> {
    array(value, label)?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            text(item, &format!("{label}[{index}]")).map(str::to_owned)
        })
        .collect()
}

fn rust_list(values: &[String]) -> String {
    let items = values.iter().map(|value| quote(value)).collect::<Vec<_>>();
    format!("&[{}]", items.join(", "))
}

fn f64_literal(value: f64) -> String {
    let formatted = format!("{value:?}");
    let Some((whole, fraction)) = formatted.split_once('.') else {
        return formatted;
    };
    let negative = whole.starts_with('-');
    let digits = if negative { &whole[1..] } else { whole };
    let mut reversed = String::new();
    for (index, digit) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            reversed.push('_');
        }
        reversed.push(digit);
    }
    let grouped = reversed.chars().rev().collect::<String>();
    if negative {
        format!("-{grouped}.{fraction}")
    } else {
        format!("{grouped}.{fraction}")
    }
}

#[doc(hidden)]
pub struct ModuleFile {
    pub module: String,
    pub file: PathBuf,
    pub source: String,
}

/// Module path from a file path, used when the file is not reachable from
/// `src/main.rs` (a standalone `luau` file, for example).
pub(crate) fn module_path(relative: &Path) -> Option<String> {
    let relative = relative.strip_prefix("src").ok()?;
    let mut parts = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let file = parts.pop()?;
    let stem = file.strip_suffix(".rs")?;
    if stem == "main" || stem == "lib" {
        if parts.is_empty() {
            return Some("main".to_owned());
        }
        return Some(parts.join("::"));
    }
    if stem != "mod" {
        parts.push(stem.to_owned());
    }
    Some(parts.join("::"))
}

fn walk_sources(
    root: &Path,
    dir: &Path,
    out: &mut Vec<ModuleFile>,
) -> Result<(), BoxError> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut entries = entries.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            walk_sources(root, &path, out)?;
            continue;
        }
        if path.extension().and_then(|value| value.to_str()) != Some("rs") {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let Some(module) = module_path(relative) else {
            continue;
        };
        let source = fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        out.push(ModuleFile {
            module,
            file: path,
            source,
        });
    }
    Ok(())
}

/// Reads the crate's module tree from `src/main.rs` or `src/lib.rs`, following
/// `mod` declarations and `#[path]` attributes.
pub(crate) fn crate_modules(root: &Path) -> Result<Vec<ModuleFile>, BoxError> {
    let main = root.join("src/main.rs");
    let lib = root.join("src/lib.rs");
    let mut modules = Vec::new();
    if main.is_file() {
        module_files(&main, "main", true, false, &mut modules)?;
    } else if lib.is_file() {
        module_files(&lib, "main", true, false, &mut modules)?;
    }
    Ok(modules)
}

fn module_files(
    file: &Path,
    module: &str,
    is_root: bool,
    explicit_path: bool,
    out: &mut Vec<ModuleFile>,
) -> Result<(), BoxError> {
    let source = fs::read_to_string(file)
        .map_err(|error| format!("read {}: {error}", file.display()))?;
    let parsed = syn::parse_file(&source)
        .map_err(|error| format!("parse {}: {error}", file.display()))?;
    out.push(ModuleFile {
        module: module.to_owned(),
        file: file.to_path_buf(),
        source,
    });
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    let stem = file.file_stem().and_then(|value| value.to_str());
    let directory = match stem {
        Some("main" | "lib" | "mod") | None => parent.to_path_buf(),
        Some(_) if explicit_path => parent.to_path_buf(),
        Some(name) => parent.join(name),
    };
    module_tree(&directory, parent, module, is_root, &parsed.items, out)
}

fn module_tree(
    directory: &Path,
    declaring: &Path,
    module: &str,
    is_root: bool,
    items: &[syn::Item],
    out: &mut Vec<ModuleFile>,
) -> Result<(), BoxError> {
    for item in items {
        let syn::Item::Mod(item_mod) = item else {
            continue;
        };
        if !cfg_attrs_enabled(&item_mod.attrs) {
            continue;
        }
        let name = item_mod.ident.to_string();
        let child = if is_root {
            name.clone()
        } else {
            format!("{module}::{name}")
        };
        if let Some((_, inner)) = &item_mod.content {
            let nested = directory.join(&name);
            module_tree(&nested, &nested, &child, false, inner, out)?;
            continue;
        }
        let attribute = item_mod.attrs.iter().find_map(|attr| {
            if !attr.path().is_ident("path") {
                return None;
            }
            let syn::Meta::NameValue(value) = &attr.meta else {
                return None;
            };
            let syn::Expr::Lit(literal) = &value.value else {
                return None;
            };
            let syn::Lit::Str(path) = &literal.lit else {
                return None;
            };
            Some(path.value())
        });
        let explicit = attribute.is_some();
        let candidate = match attribute {
            Some(path) => declaring.join(path),
            None => {
                let file = directory.join(format!("{name}.rs"));
                let mod_file = directory.join(&name).join("mod.rs");
                if file.is_file() {
                    file
                } else if mod_file.is_file() {
                    mod_file
                } else {
                    continue;
                }
            }
        };
        module_files(&candidate, &child, false, explicit, out)?;
    }
    Ok(())
}

#[doc(hidden)]
pub struct HandlerSite {
    pub file: PathBuf,
    pub source: String,
    pub module: String,
    pub modules: Vec<ModuleFile>,
}

impl HandlerSite {
    fn new(
        file: PathBuf,
        source: String,
        module: String,
        modules: Vec<ModuleFile>,
    ) -> Self {
        let modules = modules
            .into_iter()
            .filter(|item| item.module != module)
            .collect();
        Self {
            file,
            source,
            module,
            modules,
        }
    }
}

fn source_relative(file: &Path, root: &Path) -> PathBuf {
    file.strip_prefix(root).unwrap_or(file).to_path_buf()
}

pub(crate) fn walk_all(root: &Path) -> Result<Vec<ModuleFile>, BoxError> {
    let mut files = Vec::new();
    walk_sources(root, &root.join("src"), &mut files)?;
    Ok(files)
}

fn cfg_attrs_enabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().all(|attr| {
        if !attr.path().is_ident("cfg") {
            return true;
        }
        let syn::Meta::List(list) = &attr.meta else {
            return true;
        };
        let tokens: String = list
            .tokens
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        eval_cfg(&tokens) != Some(false)
    })
}

fn eval_cfg(tokens: &str) -> Option<bool> {
    match tokens {
        "unix" => Some(cfg!(unix)),
        "windows" => Some(cfg!(windows)),
        "false" | "any()" | "test" => Some(false),
        "true" | "all()" => Some(true),
        _ => {
            if let Some(inner) = tokens
                .strip_prefix("any(")
                .and_then(|text| text.strip_suffix(')'))
            {
                let mut unknown = false;
                for part in split_cfg(inner) {
                    match eval_cfg(&part) {
                        Some(true) => return Some(true),
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                if unknown { None } else { Some(false) }
            } else if let Some(inner) = tokens
                .strip_prefix("all(")
                .and_then(|text| text.strip_suffix(')'))
            {
                let mut unknown = false;
                for part in split_cfg(inner) {
                    match eval_cfg(&part) {
                        Some(false) => return Some(false),
                        None => unknown = true,
                        Some(true) => {}
                    }
                }
                if unknown { None } else { Some(true) }
            } else if let Some(inner) = tokens
                .strip_prefix("not(")
                .and_then(|text| text.strip_suffix(')'))
            {
                eval_cfg(inner).map(|value| !value)
            } else if let Some(value) = tokens.strip_prefix("target_os=") {
                Some(std::env::consts::OS == value.trim_matches('"'))
            } else if let Some(value) = tokens.strip_prefix("target_arch=") {
                Some(std::env::consts::ARCH == value.trim_matches('"'))
            } else if tokens == "target_family=\"unix\"" {
                Some(cfg!(unix))
            } else if tokens == "target_family=\"windows\"" {
                Some(cfg!(windows))
            } else {
                None
            }
        }
    }
}

fn split_cfg(inner: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut current = String::new();
    for character in inner.chars() {
        match character {
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth -= 1;
                current.push(character);
            }
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(character),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn use_binds_handler(tree: &syn::UseTree, handler: &str) -> bool {
    match tree {
        syn::UseTree::Path(path) => use_binds_handler(&path.tree, handler),
        syn::UseTree::Name(name) => name.ident == handler,
        syn::UseTree::Rename(rename) => rename.rename == handler,
        syn::UseTree::Group(group) => group
            .items
            .iter()
            .any(|item| use_binds_handler(item, handler)),
        syn::UseTree::Glob(_) => false,
    }
}

fn item_binds_handler(item: &syn::Item, handler: &str) -> bool {
    match item {
        syn::Item::Fn(function) => {
            function.sig.ident == handler && cfg_attrs_enabled(&function.attrs)
        }
        syn::Item::Use(item_use) => {
            cfg_attrs_enabled(&item_use.attrs)
                && use_binds_handler(&item_use.tree, handler)
        }
        _ => false,
    }
}

fn find_handler(
    items: &[syn::Item],
    module: &str,
    is_root: bool,
    handler: &str,
) -> Result<Option<String>, BoxError> {
    let direct = items
        .iter()
        .filter(|item| item_binds_handler(item, handler))
        .count();
    if direct > 1 {
        return Err(format!(
            "multiple `{handler}` handlers in module `{module}`; cfg-gate all but the active one or rename them"
        )
        .into());
    }
    for item in items {
        if item_binds_handler(item, handler) {
            return Ok(Some(module.to_owned()));
        }
        if let syn::Item::Mod(item_mod) = item
            && cfg_attrs_enabled(&item_mod.attrs)
            && let Some((_, inner)) = &item_mod.content
        {
            let name = item_mod.ident.to_string();
            let child = if is_root {
                name
            } else {
                format!("{module}::{name}")
            };
            if let Some(found) = find_handler(inner, &child, false, handler)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

fn handler_module(
    file: &ModuleFile,
    handler: &str,
) -> Result<Option<String>, BoxError> {
    let parsed = syn::parse_file(&file.source)
        .map_err(|error| format!("parse {}: {error}", file.file.display()))?;
    let is_root = file.module == "main";
    find_handler(&parsed.items, &file.module, is_root, handler)
}

#[doc(hidden)]
pub fn handler_site(
    source_root: &Path,
    row: &toml::Table,
    handler: &str,
) -> Result<Option<HandlerSite>, BoxError> {
    let mut files = crate_modules(source_root)?;
    if let Some(value) = row.get("luau") {
        let relative = safe_relative_path(text(value, "luau")?, "luau")?;
        let target = source_root.join(&relative);
        let source = fs::read_to_string(&target)
            .map_err(|error| format!("read {}: {error}", relative.display()))?;
        let module = if let Some(found) =
            files.iter().find(|file| file.file == target)
        {
            found.module.clone()
        } else {
            files = walk_all(source_root)?;
            module_path(&relative).ok_or_else(|| {
                format!("luau file must live in src/: {}", relative.display())
            })?
        };
        return Ok(Some(HandlerSite::new(relative, source, module, files)));
    }

    let mut found = None;
    for (index, file) in files.iter().enumerate() {
        if let Some(module) = handler_module(file, handler)? {
            found = Some((index, module));
            break;
        }
    }
    if found.is_none() {
        let main = source_root.join("src/main.rs");
        let lib = source_root.join("src/lib.rs");
        if main.is_file() && lib.is_file() {
            let mut lib_files = Vec::new();
            module_files(&lib, "main", true, false, &mut lib_files)?;
            let mut lib_found = None;
            for (index, file) in lib_files.iter().enumerate() {
                if let Some(module) = handler_module(file, handler)? {
                    lib_found = Some((index, module));
                    break;
                }
            }
            if let Some((index, module)) = lib_found {
                files = lib_files;
                found = Some((index, module));
            }
        }
    }
    let Some((index, module)) = found else {
        return Ok(None);
    };
    let file = files.remove(index);
    let relative = source_relative(&file.file, source_root);
    Ok(Some(HandlerSite::new(relative, file.source, module, files)))
}

fn compile_failure(
    mode: CompileMode,
    warnings: &mut Vec<String>,
    id: &str,
    rendered: String,
    fatal: bool,
) -> Result<Option<String>, BoxError> {
    let message = format!("entry {id}: {rendered}");
    if fatal || mode == CompileMode::Strict {
        return Err(message.into());
    }
    warnings.push(message);
    Ok(None)
}

/// The registry key for a compiled script: path components without `.`
/// segments, so `./widget` and `widget` name the same file.
fn normalize_script_key(key: &str) -> String {
    let mut parts = Vec::new();
    for part in Path::new(key).components() {
        match part {
            Component::Normal(part) => {
                parts.push(part.to_string_lossy().into_owned())
            }
            Component::CurDir => {}
            Component::ParentDir => parts.push("..".to_owned()),
            Component::RootDir => parts.push("/".to_owned()),
            Component::Prefix(_) => {}
        }
    }
    let joined = parts.join("/");
    if joined.is_empty() {
        key.to_owned()
    } else {
        joined
    }
}

/// Compiles the entry handler, writing the script next to `generated.rs` and
/// returning the constant that holds it.
fn compile_entry(
    row: &toml::Table,
    id: &str,
    script: Option<&str>,
    kind: &str,
    handler: &str,
    context: &mut CompileContext<'_>,
) -> Result<Option<String>, BoxError> {
    if context.mode == CompileMode::Strict && !row.contains_key("handler") {
        return Err(format!(
            "entry {id}: noctalia.toml:1:1: no handler to compile in strict mode"
        )
        .into());
    }
    if context.mode == CompileMode::Off || !row.contains_key("handler") {
        return Ok(None);
    }
    let Some(site) = handler_site(context.source, row, handler)? else {
        let file = if context.source.join("src/main.rs").is_file() {
            "src/main.rs"
        } else if context.source.join("src/lib.rs").is_file() {
            "src/lib.rs"
        } else {
            "noctalia.toml"
        };
        let rendered = format!(
            "{file}:1:1: handler `{handler}` not found in crate source"
        );
        return compile_failure(
            context.mode,
            context.warnings,
            id,
            rendered,
            false,
        );
    };
    let module_sources = site
        .modules
        .iter()
        .map(|file| {
            resolve_includes(&file.source, &context.source.join(&file.file))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let owned = site
        .modules
        .iter()
        .zip(&module_sources)
        .map(|(file, source)| compiler::Module {
            path: &file.module,
            source,
        })
        .collect::<Vec<_>>();
    let source =
        resolve_includes(&site.source, &context.source.join(&site.file))?;
    let display = site.file.to_string_lossy();
    let mut entry_settings_owned = context.plugin_settings.to_vec();
    collect_setting_keys(row.get("setting"), &mut entry_settings_owned);
    let entry_settings = entry_settings_owned
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let strict_context = if context.mode == CompileMode::Strict {
        Some(strict::StrictContext::build(
            context.root,
            context.source,
            &entry_settings_owned,
        )?)
    } else {
        None
    };
    let strict_config = strict_context
        .as_ref()
        .map(strict::StrictContext::config_source)
        .unwrap_or_default();
    let strict_translations = strict_context
        .as_ref()
        .map(strict::StrictContext::translations_source)
        .unwrap_or_default();
    let strict_assets = strict_context
        .as_ref()
        .map(|data| {
            data.assets
                .iter()
                .map(|asset| {
                    (asset.path.as_str(), asset.mode.unwrap_or(0o644) & 0o777)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let strict_options = (context.mode == CompileMode::Strict).then_some(
        compiler::StrictOptions {
            config: &strict_config,
            translations: &strict_translations,
            assets: &strict_assets,
        },
    );
    let options = compiler::Options {
        handler,
        entry: id,
        state_key: context.state_key,
        kind: compiler_kind(kind)?,
        strings: context.strings,
        settings: &entry_settings,
        module: &site.module,
        modules: &owned,
        native: match context.mode {
            CompileMode::Strict => compiler::NativeMode::Deny,
            _ => compiler::NativeMode::Allow,
        },
        strict: strict_options,
    };
    let result = match context.mode {
        CompileMode::Strict | CompileMode::Auto => {
            compiler::compile_typed(&source, &options)
        }
        CompileMode::Off => compiler::compile(&source, &options),
    };
    let compiled = match result {
        Ok(compiled) => compiled,
        Err(error) => {
            let rendered = error.render(&display);
            let fatal = error.fatal;
            return compile_failure(
                context.mode,
                context.warnings,
                id,
                rendered,
                fatal,
            );
        }
    };

    let key = script.unwrap_or(id);
    let key = normalize_script_key(key);
    let name = format!("{key}.luau");
    if context.compiled_scripts.contains(&name) {
        return Err(format!(
            "entries `{}` and `{}` both write the compiled script `{name}`; give one a distinct script path",
            id, key
        )
        .into());
    }
    let target = context.out_dir.join("luau").join(&name);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    write_if_changed(&target, compiled.source.as_bytes())?;
    context.compiled_scripts.insert(name.clone());

    if context.write_report {
        context.report.push_compiled(id, &compiled.report);
    }
    for item in compiled.native {
        let line = format!(
            "entry {id}: native `{}` (cache {} ms): {}",
            item.name, item.cache_ms, item.reason
        );
        if let std::collections::btree_map::Entry::Vacant(slot) =
            context.natives.entry(item.name.clone())
        {
            slot.insert(item);
        }
        context.warnings.push(line);
    }

    let constant = format!("LUAU_{}", identifier(&key).to_uppercase());
    let _ = writeln!(
        context.constants,
        "pub const {constant}: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/luau/{name}\"));"
    );
    Ok(Some(constant))
}

fn numeric_or_text(
    value: Option<&Value>,
    label: &str,
    fallback: u32,
) -> Result<String, BoxError> {
    let Some(value) = value else {
        return Ok(fallback.to_string());
    };
    if let Some(inner) = value.as_integer() {
        return Ok(inner.to_string());
    }
    Ok(format!(
        "0u32 /* {} */",
        text(value, label)?.replace("*/", "* /")
    ))
}

fn entry_config(
    row: &toml::Table,
    script: Option<&str>,
) -> Result<String, BoxError> {
    let mut chain = String::from("EntryConfig::new()");
    if let Some(name) = script {
        let _ = write!(chain, ".script({})", quote(name));
    }
    if let Some(value) = row.get("actions") {
        if value.as_array().is_some() {
            let actions = string_list(value, "actions")?;
            let _ = write!(chain, ".actions({})", rust_list(&actions));
        } else {
            let map = table(value, "actions")?;
            let pairs = map_pairs(map, "action value")?;
            let _ = write!(chain, ".action_map(&[{pairs}])");
        }
    } else if let Some(value) = row.get("action_map") {
        let map = table(value, "action_map")?;
        let pairs = map_pairs(map, "action_map value")?;
        let _ = write!(chain, ".action_map(&[{pairs}])");
    }
    let bool_fields = [
        "hover_highlight",
        "open_near_click",
        "dismiss_on_outside_click",
        "persistent",
        "include_in_global_search",
    ];
    for field in bool_fields {
        if let Some(value) = row.get(field) {
            let _ = write!(chain, ".{field}({})", bool_value(value, field)?);
        }
    }
    if let Some(value) = row.get("keyboard_focus") {
        if let Some(inner) = value.as_str() {
            let _ = write!(chain, ".keyboard_focus_text({})", quote(inner));
        } else {
            let _ = write!(
                chain,
                ".keyboard_focus({})",
                bool_value(value, "keyboard_focus")?
            );
        }
    }
    let text_fields = ["placement", "position", "category", "layer"];
    for field in text_fields {
        if let Some(inner) = row.get(field).and_then(Value::as_str) {
            let method = if field == "layer" {
                "panel_layer"
            } else {
                field
            };
            let _ = write!(chain, ".{method}({})", quote(inner));
        }
    }
    let number_fields = ["max_height", "debounce_ms"];
    for field in number_fields {
        if let Some(value) = row.get(field) {
            let _ = write!(chain, ".{field}({})", integer(value, field)?);
        }
    }
    for field in ["width", "height"] {
        if let Some(inner) = row.get(field).and_then(Value::as_str) {
            let method = if field == "width" {
                "width_text"
            } else {
                "height_text"
            };
            let _ = write!(chain, ".{method}({})", quote(inner));
        }
    }
    if let Some(items) = row.get("capture_keys").and_then(Value::as_array) {
        let keys = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                text(item, &format!("capture_keys[{index}]")).map(str::to_owned)
            })
            .collect::<Result<Vec<_>, BoxError>>()?;
        let _ = write!(chain, ".capture_keys_list({})", rust_list(&keys));
    }
    if let Some(items) = row.get("category").and_then(Value::as_array) {
        let categories = items
            .iter()
            .map(|item| {
                let row = table(item, "category item")?;
                let label =
                    text(row.get("label").ok_or("missing label")?, "label")?;
                let glyph = row
                    .get("glyph")
                    .map(|value| text(value, "glyph"))
                    .transpose()?
                    .unwrap_or("");
                Ok(format!(
                    "LauncherCategory::new({}, {})",
                    quote(label),
                    quote(glyph)
                ))
            })
            .collect::<Result<Vec<_>, BoxError>>()?
            .join(", ");
        let _ = write!(chain, ".categories(vec![{categories}])");
    }
    Ok(chain)
}

fn layer_config(row: &toml::Table) -> Result<String, BoxError> {
    let mut chain = String::from("LayerConfig::new()");
    for field in ["layer", "keyboard", "output"] {
        if let Some(value) = row.get(field) {
            let _ = write!(chain, ".{field}({})", quote(text(value, field)?));
        }
    }
    if let Some(value) = row.get("anchors") {
        let anchors = string_list(value, "anchors")?;
        let _ = write!(chain, ".anchors({})", rust_list(&anchors));
    }
    for field in ["visible", "click_through"] {
        if let Some(value) = row.get(field) {
            let _ = write!(chain, ".{field}({})", bool_value(value, field)?);
        }
    }
    if let Some(value) = row.get("exclusive_zone") {
        if let Some(text) = value.as_str() {
            if text != "auto" {
                return Err(
                    "exclusive_zone must be \"auto\" or an integer".into()
                );
            }
            let _ = write!(chain, ".exclusive_zone_auto()");
        } else {
            let _ = write!(
                chain,
                ".exclusive_zone({})",
                integer(value, "exclusive_zone")?
            );
        }
    }
    if let Some(value) = row.get("margins") {
        let map = table(value, "margins")?;
        let pairs = integer_map_pairs(map, "margin")?;
        let _ = write!(chain, ".margins(&[{pairs}])");
    }
    for field in ["width", "height"] {
        if let Some(value) = row.get(field) {
            let _ = write!(chain, ".{field}({})", integer(value, field)?);
        }
    }
    Ok(chain)
}

fn write_files(context: &mut FileContext<'_>) -> Result<(), BoxError> {
    write_translations(context)?;
    write_assets(context)?;
    let sources = declared_luau_sources(context.root)?;
    write_luau_sources(context, &sources)
}

fn write_translations(context: &mut FileContext<'_>) -> Result<(), BoxError> {
    let translations = context.source.join("translations");
    if !translations.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&translations)
        .map_err(|error| format!("read translations: {error}"))?
    {
        let path = entry
            .map_err(|error| format!("read translation entry: {error}"))?
            .path();
        let Some(name) = path.file_name().and_then(|value| value.to_str())
        else {
            continue;
        };
        if !valid_translation(name) {
            continue;
        }
        let language = name.trim_end_matches(".json");
        let target_dir = context.out_dir.join("translations");
        fs::create_dir_all(&target_dir)
            .map_err(|error| format!("create translations dir: {error}"))?;
        let target = target_dir.join(name);
        copy_if_changed(&path, &target)
            .map_err(|error| format!("copy translation {name}: {error}"))?;
        let _ = writeln!(
            context.generated.body,
            "    plugin = plugin.translation_file({}, include_str!(concat!(env!(\"OUT_DIR\"), \"/translations/{name}\")));",
            quote(language)
        );
    }
    Ok(())
}

fn declared_luau_sources(root: &toml::Table) -> Result<Vec<String>, BoxError> {
    let mut sources = Vec::new();

    for &kind in ENTRY_KINDS {
        let Some(value) = root.get(kind) else {
            continue;
        };
        for item in array(value, kind)? {
            let row = table(item, kind)?;
            if row.contains_key("handler") {
                continue;
            }
            let id = text(row.get("id").ok_or("missing entry id")?, "id")?;
            let name = row
                .get("entry")
                .map(|value| text(value, "entry"))
                .transpose()?
                .unwrap_or(id);
            let name = script_file(name);
            if !sources.contains(&name) {
                sources.push(name);
            }
        }
    }

    for name in optional_string_list(root, "luau_sources")? {
        if !name.to_ascii_lowercase().ends_with(".luau") {
            return Err(format!(
                "luau_sources entry must end in .luau: {name}"
            )
            .into());
        }
        if !sources.contains(&name) {
            sources.push(name);
        }
    }

    Ok(sources)
}

fn write_assets(context: &mut FileContext<'_>) -> Result<(), BoxError> {
    let modes = if context.mode == CompileMode::Strict {
        strict::asset_modes(context.root, context.source)?
    } else {
        Vec::new()
    };
    for name in optional_string_list(context.root, "assets")? {
        let relative = safe_relative_path(&name, "asset")?;
        let key = relative.to_string_lossy().replace('\\', "/");
        if reserved_asset_path(&key) {
            return Err(format!("reserved asset path: {name}").into());
        }
        let target = context.out_dir.join("assets").join(Path::new(&key));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let source = context.source.join(&relative);
        copy_if_changed(&source, &target)
            .map_err(|error| format!("copy asset {key}: {error}"))?;
        let mode = modes
            .iter()
            .find(|item| item.path == key)
            .and_then(|item| strict::mode_differs(item.mode));
        match mode {
            Some(mode) => {
                let _ = writeln!(
                    context.generated.body,
                    "    plugin = plugin.asset_with_mode({}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/assets/{key}\")), {mode});",
                    quote(&key)
                );
            }
            None => {
                let _ = writeln!(
                    context.generated.body,
                    "    plugin = plugin.asset({}, include_bytes!(concat!(env!(\"OUT_DIR\"), \"/assets/{key}\")));",
                    quote(&key)
                );
            }
        }
    }
    Ok(())
}

fn write_luau_sources(
    context: &mut FileContext<'_>,
    names: &[String],
) -> Result<(), BoxError> {
    if names.is_empty() {
        return Ok(());
    }

    let mut keys = Vec::new();
    for name in names {
        let relative = safe_relative_path(name, "luau source")?;
        let key = relative.to_string_lossy().replace('\\', "/");
        if context.compiled_scripts.contains(&key) {
            return Err(format!(
                "luau_sources lists `{key}`, which a compiled entry writes; drop it or the handler"
            )
            .into());
        }
        keys.push(key.clone());
        let target = context.out_dir.join("luau").join(Path::new(&key));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let source = context.source.join(&relative);
        copy_if_changed(&source, &target)
            .map_err(|error| format!("copy luau {key}: {error}"))?;
    }

    let _ = writeln!(
        context.generated.prefix,
        "pub const LUAU_SOURCES: &[(&str, &str)] = &["
    );
    for key in &keys {
        let _ = writeln!(
            context.generated.prefix,
            "    ({}, include_str!(concat!(env!(\"OUT_DIR\"), \"/luau/{key}\"))),",
            quote(key)
        );
    }
    let _ = writeln!(context.generated.prefix, "];");
    let _ = writeln!(context.generated.prefix);

    Ok(())
}

#[cfg(test)]
mod tests;

mod generate;
#[allow(unused_imports)]
pub(crate) use generate::*;
