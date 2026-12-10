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

fn write_meta(out: &mut String, root: &toml::Table) -> Result<(), BoxError> {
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

fn write_settings(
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

fn setting_expression(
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

fn optional_number(item: &toml::Table, key: &str) -> Result<String, BoxError> {
    let Some(value) = item.get(key) else {
        return Ok("None".to_owned());
    };
    Ok(format!("Some({})", f64_literal(number(value, key)?)))
}

fn write_entries(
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

fn local_name(name: &str) -> String {
    format!("__p_{name}")
}

fn write_native(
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

fn entry_expression(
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

fn compiler_kind(kind: &str) -> Result<compiler::EntryKind, BoxError> {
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
fn setting_tables(value: Option<&Value>) -> impl Iterator<Item = &toml::Table> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|items| items.iter().filter_map(Value::as_table))
}

/// Setting keys declared for one entry, plugin level plus entry level.
fn setting_keys(value: Option<&Value>) -> Vec<String> {
    let mut keys = Vec::new();
    collect_setting_keys(value, &mut keys);
    keys
}

fn collect_setting_keys(value: Option<&Value>, keys: &mut Vec<String>) {
    for table in setting_tables(value) {
        if let Some(key) = table.get("key").and_then(Value::as_str)
            && !keys.iter().any(|existing| existing == key)
        {
            keys.push(key.to_owned());
        }
    }
}

fn string_settings(root: &toml::Table) -> Vec<String> {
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

fn collect_string_settings(value: Option<&Value>, keys: &mut Vec<String>) {
    for table in setting_tables(value) {
        if table.get("type").and_then(Value::as_str) != Some("string") {
            continue;
        }
        if let Some(key) = table.get("key").and_then(Value::as_str) {
            keys.push(key.to_owned());
        }
    }
}

fn state_key(root: &toml::Table) -> Result<String, BoxError> {
    let id = text(root.get("id").ok_or("missing id")?, "id")?;
    let last = id.split('/').next_back().unwrap_or(id);
    Ok(format!("{last}.state"))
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
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn generate_to_reads_noctalia_toml() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("noctalia-build-{nanos}"));
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\n\n[[service]]\nid = \"service\"\nentry = \"service.luau\"\nhandler = \"tick\"\n",
        )?;

        generate_to(&dir.join("noctalia.toml"), &dir)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(generated.contains("MetaBuilder::new()"));
        assert!(generated.contains("env!(\"CARGO_PKG_VERSION\")"));
        assert!(generated.contains("Entry::configured"));
        assert!(generated.contains("tick"));
        Ok(())
    }

    #[test]
    fn generate_to_copies_only_declared_files() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("noctalia-build-assets-{nanos}"));
        fs::create_dir_all(dir.join("icons"))?;
        fs::create_dir_all(dir.join("lib"))?;
        fs::create_dir_all(dir.join("src"))?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\nassets = [\"icons/clock.svg\"]\nluau_sources = [\"lib/util.luau\"]\n\n[[service]]\nid = \"service\"\nentry = \"service.luau\"\n",
        )?;
        fs::write(dir.join("icons/clock.svg"), "<svg />")?;
        fs::write(dir.join("lib/util.luau"), "return {}")?;
        fs::write(dir.join("service.luau"), "return {}")?;
        fs::write(dir.join("src/main.rs"), "fn main() {}")?;
        fs::write(dir.join("README.md"), "readme")?;

        generate_to(&dir.join("noctalia.toml"), &dir)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let has_asset = dir.join("assets/icons/clock.svg").exists();
        let has_service = dir.join("luau/service.luau").exists();
        let has_util = dir.join("luau/lib/util.luau").exists();
        let leaked_source = dir.join("assets/src/main.rs").exists();
        let leaked_readme = dir.join("assets/README.md").exists();
        fs::remove_dir_all(&dir)?;

        assert!(has_asset);
        assert!(has_service);
        assert!(has_util);
        assert!(!leaked_source);
        assert!(!leaked_readme);
        assert!(generated.contains("plugin.asset(\"icons/clock.svg\""));
        assert!(generated.contains("\"lib/util.luau\""));
        assert!(generated.contains("\"service.luau\""));
        assert!(!generated.contains("src/main.rs"));
        assert!(!generated.contains("README.md"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn generate_to_keeps_an_executable_asset_mode() -> Result<(), BoxError> {
        use std::os::unix::fs::PermissionsExt;

        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("noctalia-build-mode-{nanos}"));
        fs::create_dir_all(dir.join("tools"))?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\nassets = [\"tools/run.sh\"]\n",
        )?;
        fs::write(dir.join("tools/run.sh"), "#!/bin/sh\n")?;
        fs::set_permissions(
            dir.join("tools/run.sh"),
            fs::Permissions::from_mode(0o755),
        )?;

        generate_with_report(
            &dir.join("noctalia.toml"),
            &dir,
            Some("strict"),
            false,
        )?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(
            generated.contains(
                "plugin.asset_with_mode(\"tools/run.sh\", include_bytes!"
            ),
            "{generated}"
        );
        assert!(generated.contains(", 493);"), "{generated}");
        Ok(())
    }

    #[test]
    fn generate_to_rejects_reserved_assets() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        for (index, path) in ["plugin.toml", "lib", "translations"]
            .into_iter()
            .enumerate()
        {
            let dir = std::env::temp_dir()
                .join(format!("noctalia-build-reserved-{nanos}-{index}"));
            fs::create_dir_all(&dir)?;
            fs::write(
                dir.join("noctalia.toml"),
                format!(
                    "id = \"me/test\"\nname = \"Test\"\nassets = [\"{path}\"]\n"
                ),
            )?;

            let result = generate_to(&dir.join("noctalia.toml"), &dir);
            fs::remove_dir_all(&dir)?;

            assert!(result.is_err(), "{path} was accepted");
            assert!(
                result.err().is_some_and(|error| error
                    .to_string()
                    .contains("reserved asset")),
                "{path} was not rejected as reserved"
            );
        }
        Ok(())
    }

    #[test]
    fn generate_to_normalizes_declared_paths() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("noctalia-build-paths-{nanos}"));
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\nassets = [\"icons\\\\clock.svg\"]\nluau_sources = [\"lib\\\\util.luau\"]\n",
        )?;
        for (source, contents) in [
            (dir.join("icons/clock.svg"), "<svg />"),
            (dir.join("lib/util.luau"), "return {}"),
        ] {
            if let Some(parent) = source.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(source, contents)?;
        }

        generate_to(&dir.join("noctalia.toml"), &dir)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let asset_copied = dir.join("assets/icons/clock.svg").exists();
        let luau_copied = dir.join("luau/lib/util.luau").exists();
        fs::remove_dir_all(&dir)?;

        assert!(asset_copied);
        assert!(luau_copied);
        assert!(generated.contains("\"/assets/icons/clock.svg\""));
        assert!(generated.contains("plugin.asset(\"icons/clock.svg\""));
        assert!(generated.contains("\"/luau/lib/util.luau\""));
        assert!(!generated.contains("/luau/lib\\\\util.luau"));
        Ok(())
    }

    #[test]
    fn generate_to_rejects_traversal_paths() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let cases = [
            ("assets", "..\\escape.svg"),
            ("assets", "icons/../../escape.svg"),
            ("luau_sources", "../escape.luau"),
            ("luau_sources", "..\\escape.luau"),
        ];
        for (index, (key, path)) in cases.into_iter().enumerate() {
            let dir = std::env::temp_dir()
                .join(format!("noctalia-build-traversal-{nanos}-{index}"));
            fs::create_dir_all(&dir)?;
            let toml_path = path.replace('\\', "\\\\");
            fs::write(
                dir.join("noctalia.toml"),
                format!(
                    "id = \"me/test\"\nname = \"Test\"\n{key} = [\"{toml_path}\"]\n"
                ),
            )?;

            let result = generate_to(&dir.join("noctalia.toml"), &dir);
            fs::remove_dir_all(&dir)?;

            assert!(result.is_err(), "{key} {path} was accepted");
            assert!(
                result.err().is_some_and(|error| error
                    .to_string()
                    .contains("relative path")),
                "{key} {path} was not rejected as relative"
            );
        }
        Ok(())
    }

    const COMPILED_HANDLER: &str = "use noctalia_rs::{Context, Op, Result};\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    if ctx.event == \"render\" {\n        Ok(vec![Op::BarText { text: \"hi\".to_owned() }])\n    } else {\n        Ok(Vec::new())\n    }\n}\n";

    #[test]
    fn generate_to_compiles_luau_entries() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("noctalia-build-luau-{nanos}"));
        fs::create_dir_all(dir.join("src"))?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\nluau = \"src/handler.rs\"\n",
        )?;
        fs::write(dir.join("src/handler.rs"), COMPILED_HANDLER)?;

        generate_with_report(&dir.join("noctalia.toml"), &dir, None, false)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(generated.contains(
            "pub const LUAU_WIDGET: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/luau/widget.luau\"));"
        ));
        assert!(generated.contains(".with_luau(LUAU_WIDGET)"));
        assert!(!generated.contains("src/handler.rs"));
        Ok(())
    }

    #[test]
    fn generate_to_renders_luau_compile_errors() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir()
            .join(format!("noctalia-build-luau-error-{nanos}"));
        fs::create_dir_all(dir.join("src"))?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\ncompile = \"strict\"\n\n[[widget]]\nid = \"widget\"\nhandler = \"handler\"\nluau = \"src/handler.rs\"\n",
        )?;
        fs::write(
            dir.join("src/handler.rs"),
            "use noctalia_rs::{Context, Op, Result};\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    Ok(vec![Op::Nope])\n}\n",
        )?;

        let result =
            generate_with_report(&dir.join("noctalia.toml"), &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("compile error").to_string();
        assert!(message.contains("src/handler.rs:4:"), "{message}");
        assert!(message.contains("op `Nope` is not supported"), "{message}");
        Ok(())
    }

    #[test]
    fn generate_to_rejects_traversal_luau_paths() -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir()
            .join(format!("noctalia-build-luau-path-{nanos}"));
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("noctalia.toml"),
            "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nhandler = \"handler\"\nluau = \"../escape.rs\"\n",
        )?;

        let result = generate_to(&dir.join("noctalia.toml"), &dir);
        fs::remove_dir_all(&dir)?;

        assert!(
            result.err().is_some_and(|error| error
                .to_string()
                .contains("relative path")),
            "luau path was not rejected"
        );
        Ok(())
    }

    const UNTRANSLATABLE_HANDLER: &str = "use noctalia_rs::{Context, Op, Result};\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    Ok(vec![Op::Nope])\n}\n";

    const DISCOVERED_MANIFEST: &str = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";

    fn compile_fixture(
        label: &str,
        manifest: &str,
        source: &str,
    ) -> Result<(PathBuf, PathBuf), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir()
            .join(format!("noctalia-build-{label}-{nanos}"));
        fs::create_dir_all(dir.join("src"))?;
        fs::write(dir.join("noctalia.toml"), manifest)?;
        fs::write(dir.join("src/main.rs"), source)?;
        Ok((dir.join("noctalia.toml"), dir))
    }

    fn boundary_report(dir: &Path) -> Result<serde_json::Value, BoxError> {
        let path = dir.join("noctalia-boundary-report.json");
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }

    fn first_entry(report: &serde_json::Value) -> &serde_json::Value {
        report
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .and_then(|entries| entries.first())
            .expect("one entry")
    }
    #[test]
    fn a_staged_source_cannot_replace_a_compiled_script() -> Result<(), BoxError>
    {
        let manifest = "id = \"me/test\"\nname = \"Test\"\nluau_sources = [\"widget.luau\"]\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";
        let (manifest, dir) = compile_fixture(
            "staged-over-compiled",
            manifest,
            COMPILED_HANDLER,
        )?;
        fs::write(dir.join("widget.luau"), "return {}\n")?;
        let result = generate_with_report(&manifest, &dir, None, false);
        let generated = fs::read_to_string(dir.join("luau/widget.luau")).ok();
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("overlap").to_string();
        assert!(
            message.contains("luau_sources lists `widget.luau`"),
            "{message}"
        );
        assert!(
            generated.is_some_and(|text| text.contains("barWidget.setText"))
        );
        Ok(())
    }

    #[test]
    fn boundary_report_measures_the_file_staging_copies() -> Result<(), BoxError>
    {
        let manifest = "id = \"me/test\"\nname = \"Test\"\ncompile = \"off\"\n\n[[widget]]\nid = \"widget.luau\"\n";
        let (manifest, dir) =
            compile_fixture("report-slash-script", manifest, COMPILED_HANDLER)?;
        fs::write(dir.join("widget.luau"), "return {}\n")?;
        generate_with_report(&manifest, &dir, None, true)?;
        let report = boundary_report(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert_eq!(
            first_entry(&report).get("generated_bytes"),
            Some(&serde_json::json!(10))
        );
        Ok(())
    }

    #[test]
    fn a_build_without_reporting_removes_the_previous_report()
    -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "report-cleared",
            DISCOVERED_MANIFEST,
            COMPILED_HANDLER,
        )?;
        generate_with_report(&manifest, &dir, None, true)?;
        let written = dir.join("noctalia-boundary-report.json").exists();
        generate_with_report(&manifest, &dir, None, false)?;
        let cleared = dir.join("noctalia-boundary-report.json").exists();
        fs::remove_dir_all(&dir)?;

        assert!(written);
        assert!(!cleared);
        Ok(())
    }

    const DERIVED_CONFIG_WITHOUT_SETTING: &str = "use noctalia_rs::{Config, Context, Op, Result};\n\n#[derive(Config)]\nstruct Settings {\n    #[config(key = \"missing\", default = \"Hello\")]\n    message: String,\n}\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    let settings = Settings::from_ctx(ctx);\n    Ok(vec![Op::log(settings.message)])\n}\n";

    #[test]
    fn generate_without_a_handler_skips_derived_config_validation()
    -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\n";
        let (manifest, dir) = compile_fixture(
            "script-only-config",
            manifest,
            DERIVED_CONFIG_WITHOUT_SETTING,
        )?;
        fs::write(dir.join("widget.luau"), "function render() end\n")?;
        let warnings = generate_with_report(&manifest, &dir, None, false)?;
        let generated = dir.join("generated.rs").exists();
        fs::remove_dir_all(&dir)?;

        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(generated);
        Ok(())
    }

    #[test]
    fn generate_with_a_handler_still_validates_derived_config()
    -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "handler-config",
            DISCOVERED_MANIFEST,
            DERIVED_CONFIG_WITHOUT_SETTING,
        )?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("undeclared config key").to_string();
        assert!(message.contains("src/main.rs:"), "{message}");
        assert!(message.contains("is not declared"), "{message}");
        Ok(())
    }

    #[test]
    fn generate_with_auto_compiles_discovered_handler() -> Result<(), BoxError>
    {
        let (manifest, dir) =
            compile_fixture("auto", DISCOVERED_MANIFEST, COMPILED_HANDLER)?;
        let warnings = generate_with_report(&manifest, &dir, None, true)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        let report = boundary_report(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert!(generated.contains(".with_luau(LUAU_WIDGET)"));
        assert!(script.contains("barWidget.setText"));
        assert!(warnings.is_empty());
        assert!(!generated.contains("compile ="));
        assert!(!generated.contains("luau ="));
        assert_eq!(report.get("mode"), Some(&serde_json::json!("auto")));
        let entry = first_entry(&report);
        assert_eq!(entry.get("id"), Some(&serde_json::json!("widget")));
        assert_eq!(entry.get("compiled"), Some(&serde_json::json!(true)));
        assert!(
            entry
                .get("compiled_functions")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|value| value > 0)
        );
        assert_eq!(
            entry.get("generated_bytes"),
            Some(&serde_json::json!(script.len()))
        );
        Ok(())
    }

    #[test]
    fn generate_with_auto_routes_through_hir_frontend() -> Result<(), BoxError>
    {
        let handler = "use noctalia_rs::{Context, Op, Result};\n\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {\n    let x = 7i64;\n    let ref y = x;\n    Ok(vec![Op::log(format!(\"{}\", y))])\n}\n";
        let (manifest, dir) =
            compile_fixture("auto-hir", DISCOVERED_MANIFEST, handler)?;
        let warnings = generate_with_report(&manifest, &dir, None, false)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;

        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            script.contains("x__1"),
            "auto build must run the Hir names pass, which renames bindings: {script}"
        );
        Ok(())
    }

    #[test]
    fn generate_with_auto_falls_back_to_bridge() -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "auto-fallback",
            DISCOVERED_MANIFEST,
            UNTRANSLATABLE_HANDLER,
        )?;
        let warnings = generate_with_report(&manifest, &dir, None, true)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let report = boundary_report(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert!(generated.contains("Entry::configured"));
        assert!(!generated.contains(".with_luau("));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("widget"), "{}", warnings[0]);
        assert!(warnings[0].contains("src/main.rs:4:"), "{}", warnings[0]);
        assert!(
            warnings[0].contains("op `Nope` is not supported"),
            "{}",
            warnings[0]
        );
        assert_eq!(
            first_entry(&report).get("compiled"),
            Some(&serde_json::json!(false))
        );
        Ok(())
    }

    #[test]
    fn generate_with_strict_rejects_untranslatable_handler()
    -> Result<(), BoxError> {
        let manifest_text =
            format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
        let (manifest, dir) =
            compile_fixture("strict", &manifest_text, UNTRANSLATABLE_HANDLER)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        let generated = dir.join("generated.rs").exists();
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("compile error").to_string();
        assert!(message.contains("widget"), "{message}");
        assert!(message.contains("src/main.rs:4:"), "{message}");
        assert!(message.contains("op `Nope` is not supported"), "{message}");
        assert!(!generated);
        Ok(())
    }

    #[test]
    fn generate_with_strict_rejects_entries_without_handler()
    -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\ncompile = \"strict\"\n\n[[service]]\nid = \"service\"\nentry = \"service.luau\"\n";
        let (manifest, dir) =
            compile_fixture("strict-no-handler", manifest, COMPILED_HANDLER)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("strict error").to_string();
        assert!(message.contains("service"), "{message}");
        assert!(
            message.contains("noctalia.toml:1:1: no handler to compile"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn generate_with_strict_uses_the_config_table_for_derived_fields()
    -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"message\"\ntype = \"string\"\nlabel_key = \"settings.message.label\"\ndefault = \"Hello\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";
        let source = r#"
use noctalia_rs::{Config, Context, Op, Result};

#[derive(Config)]
struct Settings {
    #[config(key = "message", default = "Hello")]
    message: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.message)])
}
"#;
        let (manifest, dir) =
            compile_fixture("strict-derived-config", manifest, source)?;
        let _warnings =
            generate_with_report(&manifest, &dir, Some("strict"), false)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;

        assert!(script.contains("local CONFIG = {"), "{script}");
        assert!(script.contains("CONFIG[\"message\"]"), "{script}");
        assert!(script.contains("message = \"Hello\""), "{script}");
        Ok(())
    }

    #[test]
    fn generate_with_off_skips_compiler() -> Result<(), BoxError> {
        let manifest_text = format!("compile = \"off\"\n{DISCOVERED_MANIFEST}");
        let (manifest, dir) =
            compile_fixture("off", &manifest_text, COMPILED_HANDLER)?;
        let warnings = generate_with_report(&manifest, &dir, None, true)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let script = dir.join("luau/widget.luau").exists();
        let report = boundary_report(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert!(!generated.contains(".with_luau("));
        assert!(!script);
        assert!(warnings.is_empty());
        assert_eq!(report.get("mode"), Some(&serde_json::json!("off")));
        assert_eq!(
            first_entry(&report).get("compiled"),
            Some(&serde_json::json!(false))
        );
        Ok(())
    }

    #[test]
    fn generate_with_env_override_wins_over_manifest() -> Result<(), BoxError> {
        let manifest_text =
            format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
        let (manifest, dir) =
            compile_fixture("env-off", &manifest_text, UNTRANSLATABLE_HANDLER)?;
        let warnings =
            generate_with_report(&manifest, &dir, Some("off"), false)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(!generated.contains(".with_luau("));
        assert!(warnings.is_empty());
        Ok(())
    }

    #[test]
    fn crate_modules_resolves_children_of_a_path_loaded_module()
    -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("noctalia-path-child-{nanos}"));
        fs::create_dir_all(dir.join("src/custom"))?;
        fs::write(
            dir.join("src/main.rs"),
            "#[path = \"custom/thing.rs\"]\nmod handlers;\nfn main() {}\n",
        )?;
        fs::write(dir.join("src/custom/thing.rs"), "mod child;\n")?;
        fs::write(dir.join("src/custom/child.rs"), "pub const X: u32 = 1;\n")?;

        let modules = crate_modules(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert!(modules.iter().any(|item| item.module == "handlers"));
        assert!(modules.iter().any(|item| item.module == "handlers::child"
            && item.file.ends_with("child.rs")));
        Ok(())
    }

    #[test]
    fn crate_modules_resolves_path_relative_to_the_declaring_file()
    -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir =
            std::env::temp_dir().join(format!("noctalia-module-path-{nanos}"));
        fs::create_dir_all(dir.join("src"))?;
        fs::write(dir.join("src/main.rs"), "mod panel;\nfn main() {}\n")?;
        fs::write(
            dir.join("src/panel.rs"),
            "#[path = \"panel_config.rs\"]\nmod panel_config;\n",
        )?;
        fs::write(
            dir.join("src/panel_config.rs"),
            "pub const GAP: u32 = 4;\n",
        )?;

        let modules = crate_modules(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert!(modules.iter().any(|item| item.module == "panel"));
        assert!(
            modules
                .iter()
                .any(|item| item.module == "panel::panel_config"
                    && item.file.ends_with("panel_config.rs"))
        );
        Ok(())
    }

    #[test]
    fn generate_with_rejects_unknown_compile_modes() -> Result<(), BoxError> {
        let manifest_text =
            format!("compile = \"fast\"\n{DISCOVERED_MANIFEST}");
        let (manifest, dir) =
            compile_fixture("bad-mode", &manifest_text, COMPILED_HANDLER)?;
        let manifest_error = generate_with_report(&manifest, &dir, None, false)
            .expect_err("invalid manifest mode")
            .to_string();
        let env_error =
            generate_with_report(&manifest, &dir, Some("fast"), false)
                .expect_err("invalid env mode")
                .to_string();
        fs::remove_dir_all(&dir)?;

        assert!(
            manifest_error.contains("compile must be"),
            "{manifest_error}"
        );
        assert!(
            env_error.contains("NOCTALIA_RS_COMPILE must be"),
            "{env_error}"
        );
        Ok(())
    }

    const NATIVE_RESULT_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result};

fn fetch_prs(limit: usize) -> Result<Vec<String>> {
    let text = std::fs::read_link("/tmp/x")?.to_string_lossy().into_owned();
    Ok(vec![format!("{limit} {text}")])
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = fetch_prs(5)?;
    Ok(vec![Op::log(rows.join(","))])
}
"#;

    const LUAU_NATIVE_SOURCE: &str = "use noctalia_rs::{Context, Op, Result};\n\n#[luau]\nfn fetch_prs() -> Result<Vec<String>> {\n    let text = std::fs::read_link(\"/tmp/x\")?.to_string_lossy().into_owned();\n    Ok(vec![text])\n}\n\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {\n    let rows = fetch_prs()?;\n    Ok(vec![Op::log(rows.join(\",\"))])\n}\n";

    const NATIVE_CONTEXT_MANIFEST: &str = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"message\"\ntype = \"string\"\nlabel_key = \"settings.message.label\"\ndefault = \"hi\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";

    const NATIVE_CONTEXT_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result};

fn describe(ctx: &Context) -> Result<String> {
    let text = std::fs::read_link("/tmp/x")?.to_string_lossy().into_owned();
    Ok(format!("{}:{text}", ctx.event))
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(describe(ctx)?)])
}
"#;

    const PLAIN_NATIVE_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result};

#[native]
fn now() -> i64 {
    1
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = now();
    Ok(vec![Op::log(format!("{value}"))])
}
"#;

    #[test]
    fn generate_with_auto_emits_native_dispatch() -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "native-auto",
            DISCOVERED_MANIFEST,
            NATIVE_RESULT_SOURCE,
        )?;
        let warnings = generate_with_report(&manifest, &dir, None, true)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        let native = fs::read_to_string(dir.join("native.rs"))?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let report = boundary_report(&dir)?;
        fs::remove_dir_all(&dir)?;

        assert!(script.contains("__native.call("), "{script}");
        assert!(native.contains("\"main::fetch_prs\" => {"), "{native}");
        assert!(native.contains("serde::de::DeserializeOwned"), "{native}");
        assert!(
            native.contains("match crate::fetch_prs(__p_limit)"),
            "{native}"
        );
        assert!(
            generated.contains(
                "include!(concat!(env!(\"OUT_DIR\"), \"/native.rs\"));"
            ),
            "{generated}"
        );
        assert!(
            generated.contains(".with_native(__noctalia_native::dispatch)"),
            "{generated}"
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with(
                "entry widget: native `main::fetch_prs` (cache 0 ms): "
            ),
            "{}",
            warnings[0]
        );
        let entry = first_entry(&report);
        assert_eq!(entry.get("native_functions"), Some(&serde_json::json!(1)));
        assert_eq!(
            entry
                .get("helper_calls_per_event")
                .and_then(serde_json::Value::as_object)
                .and_then(|calls| calls.get("render")),
            Some(&serde_json::json!(1))
        );
        Ok(())
    }

    #[test]
    fn generate_with_strict_rejects_native_functions() -> Result<(), BoxError> {
        let manifest = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
        let (manifest, dir) =
            compile_fixture("native-strict", &manifest, NATIVE_RESULT_SOURCE)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        let native_exists = dir.join("native.rs").exists();
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("strict rejects native").to_string();
        assert!(message.contains("src/main.rs:"), "{message}");
        assert!(!native_exists);
        Ok(())
    }

    #[test]
    fn generate_with_fatal_luau_native_fails_auto() -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "native-luau",
            DISCOVERED_MANIFEST,
            LUAU_NATIVE_SOURCE,
        )?;
        let result = generate_with_report(&manifest, &dir, None, false);
        let native_exists = dir.join("native.rs").exists();
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("`#[luau]` is fatal").to_string();
        assert!(message.contains("#[luau]"), "{message}");
        assert!(message.contains("src/main.rs:"), "{message}");
        assert!(!native_exists);
        Ok(())
    }

    #[test]
    fn generate_with_fully_compiled_entry_stays_silent() -> Result<(), BoxError>
    {
        let (manifest, dir) = compile_fixture(
            "native-none",
            DISCOVERED_MANIFEST,
            COMPILED_HANDLER,
        )?;
        fs::write(dir.join("native.rs"), "stale")?;
        let warnings = generate_with_report(&manifest, &dir, None, false)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        let native_exists = dir.join("native.rs").exists();
        fs::remove_dir_all(&dir)?;

        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!native_exists);
        assert!(!generated.contains("native.rs"), "{generated}");
        assert!(!generated.contains(".with_native("), "{generated}");
        Ok(())
    }

    #[test]
    fn generate_with_plain_native_uses_direct_value() -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "native-plain",
            DISCOVERED_MANIFEST,
            PLAIN_NATIVE_SOURCE,
        )?;
        let warnings = generate_with_report(&manifest, &dir, None, false)?;
        let native = fs::read_to_string(dir.join("native.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(
            native.contains("serde_json::to_value(crate::now())"),
            "{native}"
        );
        assert!(!native.contains("match crate::now("), "{native}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        Ok(())
    }

    #[test]
    fn generate_with_native_context_builds_the_snapshot() -> Result<(), BoxError>
    {
        let (manifest, dir) = compile_fixture(
            "native-context",
            NATIVE_CONTEXT_MANIFEST,
            NATIVE_CONTEXT_SOURCE,
        )?;
        let warnings = generate_with_report(&manifest, &dir, None, false)?;
        let native = fs::read_to_string(dir.join("native.rs"))?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;

        assert!(
            native.contains("context: Option<&noctalia_rs::Context>,"),
            "{native}"
        );
        assert!(
            native
                .contains("let __handler_context = __noctalia_context.ok_or("),
            "{native}"
        );
        assert!(
            native.contains("crate::describe(__handler_context)"),
            "{native}"
        );
        assert!(script.contains("CONFIG_KEYS = { \"message\" }"), "{script}");
        assert!(
            script.contains(
                "__native.call(\"main::describe\", {}, 0, true, true)"
            ),
            "{script}"
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        Ok(())
    }

    const NATIVE_PATH_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result, native};

#[native]
fn inspect(path: Option<&Path>) -> bool {
    path.is_none()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let missing = inspect(None);
    Ok(vec![Op::log(format!("{missing}"))])
}
"#;

    const NATIVE_ENTRY_SETTINGS_MANIFEST: &str = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"shared\"\ntype = \"string\"\nlabel_key = \"settings.shared.label\"\ndefault = \"s\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n\n[[widget.setting]]\nkey = \"own\"\ntype = \"string\"\nlabel_key = \"settings.own.label\"\ndefault = \"o\"\n\n[[panel]]\nid = \"panel\"\nentry = \"panel.luau\"\nhandler = \"handler\"\n\n[[panel.setting]]\nkey = \"other\"\ntype = \"string\"\nlabel_key = \"settings.other.label\"\ndefault = \"x\"\n";

    const NATIVE_ENTRY_SETTINGS_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result, native};

#[native]
fn describe(ctx: &Context) -> String {
    ctx.entry.clone()
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(describe(ctx))])
}
"#;

    #[test]
    fn generate_with_native_path_parameters_import_pathbuf()
    -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "native-path",
            DISCOVERED_MANIFEST,
            NATIVE_PATH_SOURCE,
        )?;
        let _warnings = generate_with_report(&manifest, &dir, None, false)?;
        let native = fs::read_to_string(dir.join("native.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(
            native.contains("let __p_path: Option<PathBuf> ="),
            "{native}"
        );
        assert!(
            native.contains("crate::inspect(__p_path.as_deref())"),
            "{native}"
        );
        Ok(())
    }

    #[test]
    fn generate_with_native_context_uses_only_entry_settings()
    -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "native-entry-settings",
            NATIVE_ENTRY_SETTINGS_MANIFEST,
            NATIVE_ENTRY_SETTINGS_SOURCE,
        )?;
        let _warnings = generate_with_report(&manifest, &dir, None, false)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;

        assert!(
            script.contains("CONFIG_KEYS = { \"shared\", \"own\" }"),
            "{script}"
        );
        assert!(!script.contains("\"other\""), "{script}");
        Ok(())
    }

    #[test]
    fn write_if_changed_skips_equal_bytes_and_updates_changed_bytes()
    -> Result<(), BoxError> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("noctalia-write-{nanos}"));
        fs::create_dir_all(&dir)?;
        let path = dir.join("generated.rs");
        write_if_changed(&path, b"first")?;
        let older = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::open(&path)?.set_modified(older)?;
        write_if_changed(&path, b"first")?;
        let modified = fs::metadata(&path)?.modified()?;
        let same = fs::read(&path)?;
        write_if_changed(&path, b"second")?;
        let updated = fs::read(&path)?;
        fs::remove_dir_all(&dir)?;

        assert_eq!(modified, older);
        assert_eq!(same, b"first");
        assert_eq!(updated.as_slice(), b"second");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn copy_if_changed_preserves_source_permissions() -> Result<(), BoxError> {
        use std::os::unix::fs::PermissionsExt;

        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("noctalia-copy-{nanos}"));
        fs::create_dir_all(&dir)?;
        let source = dir.join("source.txt");
        let target = dir.join("target.txt");
        fs::write(&source, b"asset")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600))?;
        copy_if_changed(&source, &target)?;
        let first = fs::metadata(&target)?.permissions().mode() & 0o777;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o400))?;
        copy_if_changed(&source, &target)?;
        let second = fs::metadata(&target)?.permissions().mode() & 0o777;
        let bytes = fs::read(&target)?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600))?;
        fs::write(&source, b"changed")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o400))?;
        copy_if_changed(&source, &target)?;
        let third = fs::metadata(&target)?.permissions().mode() & 0o777;
        let changed = fs::read(&target)?;
        fs::remove_dir_all(&dir)?;

        assert_eq!(first, 0o600);
        assert_eq!(second, 0o400);
        assert_eq!(third, 0o400);
        assert_eq!(bytes.as_slice(), b"asset");
        assert_eq!(changed.as_slice(), b"changed");
        Ok(())
    }

    // The staged script name always ends in one .luau suffix and staging
    // the staged name again changes nothing.
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        #[test]
        fn script_file_is_idempotent_with_one_suffix(
            name in "[a-zA-Z0-9_.-]{0,20}",
        ) {
            let once = script_file(&name);
            prop_assert!(once.to_ascii_lowercase().ends_with(".luau"));
            prop_assert_eq!(script_file(&once), once);
        }

        #[test]
        fn safe_relative_path_never_escapes(
            path in "[a-zA-Z0-9_./\\\\-]{0,24}",
        ) {
            match safe_relative_path(&path, "test") {
                Ok(found) => {
                    prop_assert!(found.is_relative());
                    prop_assert!(found.components().all(|part| matches!(
                        part,
                        std::path::Component::Normal(_)
                    )));
                }
                Err(_) => {
                    // Rejection is always safe. Acceptance above is the
                    // containment half of the property.
                }
            }
        }
    }
    #[test]
    fn a_staged_source_cannot_replace_a_dot_slash_compiled_entry()
    -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\nluau_sources = [\"widget.luau\"]\n\n[[widget]]\nid = \"widget\"\nentry = \"./widget\"\nhandler = \"handler\"\n";
        let (manifest, dir) =
            compile_fixture("staged-dot-slash", manifest, COMPILED_HANDLER)?;
        fs::write(dir.join("widget.luau"), "return {}\n")?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("overlap").to_string();
        assert!(
            message.contains("luau_sources lists `widget.luau`"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn unknown_entry_kinds_are_rejected() -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[bogus]]\nid = \"x\"\nentry = \"x.luau\"\nhandler = \"handler\"\n";
        let (manifest, dir) =
            compile_fixture("unknown-kind", manifest, COMPILED_HANDLER)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("unknown kind").to_string();
        assert!(message.contains("unknown entry kind `bogus`"), "{message}");
        Ok(())
    }

    #[test]
    fn duplicate_entry_ids_are_rejected() -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"dup\"\nentry = \"a.luau\"\n\n[[widget]]\nid = \"dup\"\nentry = \"b.luau\"\n";
        let (manifest, dir) =
            compile_fixture("dup-ids", manifest, COMPILED_HANDLER)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("duplicate id").to_string();
        assert!(message.contains("duplicate entry id `dup`"), "{message}");
        Ok(())
    }

    #[test]
    fn non_finite_setting_defaults_are_rejected() -> Result<(), BoxError> {
        let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"level\"\ntype = \"double\"\nlabel_key = \"settings.level.label\"\ndefault = inf\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";
        let (manifest, dir) =
            compile_fixture("inf-default", manifest, COMPILED_HANDLER)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("inf default").to_string();
        assert!(message.contains("finite"), "{message}");
        Ok(())
    }

    #[test]
    fn a_cfg_disabled_handler_does_not_win_over_the_submodule_one()
    -> Result<(), BoxError> {
        let disabled = "use noctalia_rs::{Context, Op, Result};\n\n#[cfg(any())]\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    let _ = ctx;\n    Ok(vec![Op::BarText { text: \"CFG_DISABLED\".to_owned() }])\n}\n\nmod sub;\npub use sub::handler;\n";
        let (manifest, dir) =
            compile_fixture("cfg-handler", DISCOVERED_MANIFEST, disabled)?;
        fs::write(
            dir.join("src/sub.rs"),
            "use noctalia_rs::{Context, Op, Result};\n\npub fn handler(ctx: &Context) -> Result<Vec<Op>> {\n    if ctx.event == \"render\" {\n        Ok(vec![Op::BarText { text: \"REAL_SUB\".to_owned() }])\n    } else {\n        Ok(Vec::new())\n    }\n}\n",
        )?;
        let warnings = generate_with_report(&manifest, &dir, None, false)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;

        assert!(script.contains("REAL_SUB"), "{script}");
        assert!(!script.contains("CFG_DISABLED"), "{script}");
        assert!(warnings.is_empty(), "{warnings:?}");
        Ok(())
    }

    #[test]
    fn an_aliased_handler_in_lib_behind_a_main_shim_generates()
    -> Result<(), BoxError> {
        let manifest_text = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"service_handler\"\n";
        let (manifest, dir) =
            compile_fixture("alias-handler", manifest_text, "fn main() {}\n")?;
        fs::write(
            dir.join("src/lib.rs"),
            "mod service;\nuse service::handler as service_handler;\n",
        )?;
        fs::write(
            dir.join("src/service.rs"),
            "use noctalia_rs::{Context, Op, Result};\n\npub fn handler(ctx: &Context) -> Result<Vec<Op>> {\n    if ctx.event == \"render\" {\n        Ok(vec![Op::BarText { text: \"ALIAS_OK\".to_owned() }])\n    } else {\n        Ok(Vec::new())\n    }\n}\n",
        )?;
        generate_with_report(&manifest, &dir, None, false)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;
        assert!(script.contains("ALIAS_OK"), "{script}");
        Ok(())
    }

    #[test]
    fn a_cfg_test_module_file_does_not_block_generation() -> Result<(), BoxError>
    {
        let manifest = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
        let source = format!("{COMPILED_HANDLER}\n#[cfg(test)]\nmod tests;\n");
        let (manifest, dir) =
            compile_fixture("cfg-test-module", &manifest, &source)?;
        fs::write(
            dir.join("src/tests.rs"),
            "pub fn parts(_value: noctalia_rs::Parts) {}\n",
        )?;
        generate_with_report(&manifest, &dir, None, false)?;
        let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
        fs::remove_dir_all(&dir)?;
        assert!(script.contains("hi"), "{script}");
        Ok(())
    }

    #[test]
    fn two_handlers_binding_the_same_name_still_error() -> Result<(), BoxError>
    {
        let two_fns = format!("{COMPILED_HANDLER}\n{COMPILED_HANDLER}");
        let (manifest, dir) =
            compile_fixture("two-handlers", DISCOVERED_MANIFEST, &two_fns)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;
        let message = result.expect_err("two handlers").to_string();
        assert!(message.contains("multiple `handler` handlers"), "{message}");

        let aliased =
            format!("use sub::handler as handler;\n{COMPILED_HANDLER}");
        let (manifest, dir) = compile_fixture(
            "fn-and-alias-handler",
            DISCOVERED_MANIFEST,
            &aliased,
        )?;
        fs::write(dir.join("src/sub.rs"), COMPILED_HANDLER)?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;
        let message = result.expect_err("fn plus alias").to_string();
        assert!(message.contains("multiple `handler` handlers"), "{message}");
        Ok(())
    }

    #[test]
    fn inline_module_in_a_submodule_keeps_its_full_path() {
        let file = ModuleFile {
            module: "panel".to_owned(),
            file: PathBuf::from("src/panel.rs"),
            source: "pub mod inner {\n    pub fn handler() {}\n}\n".to_owned(),
        };
        let found = handler_module(&file, "handler").expect("lookup");
        assert_eq!(found.as_deref(), Some("panel::inner"));
    }

    #[test]
    fn lib_handler_is_found_when_main_also_exists() -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "main-and-lib",
            DISCOVERED_MANIFEST,
            "fn main() {}\n",
        )?;
        fs::write(dir.join("src/lib.rs"), COMPILED_HANDLER)?;
        generate_with_report(&manifest, &dir, None, false)?;
        let generated = fs::read_to_string(dir.join("generated.rs"))?;
        fs::remove_dir_all(&dir)?;

        assert!(generated.contains(".with_luau(LUAU_WIDGET)"), "{generated}");
        Ok(())
    }

    #[test]
    fn strict_translations_reject_case_colliding_files() -> Result<(), BoxError>
    {
        let manifest_text =
            format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
        let (manifest, dir) = compile_fixture(
            "translation-case",
            &manifest_text,
            COMPILED_HANDLER,
        )?;
        fs::create_dir_all(dir.join("translations"))?;
        fs::write(dir.join("translations/en.json"), "{\"a\":\"lower\"}")?;
        fs::write(dir.join("translations/en.JSON"), "{\"a\":\"upper\"}")?;
        let result = generate_with_report(&manifest, &dir, None, false);
        fs::remove_dir_all(&dir)?;

        let message = result.expect_err("duplicate language").to_string();
        assert!(
            message.contains("duplicate translation language `en`"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn qualify_types_ignores_quotes_inside_comments() {
        let qualified = qualify_types("let x = 1; /* \" */\nSetting::double()");
        assert!(qualified.contains("/* \" */"), "{qualified}");
        assert!(qualified.contains("noctalia_rs::Setting::"), "{qualified}");
    }

    #[test]
    fn resolve_includes_skips_comments_and_tolerates_spacing()
    -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "include-scan",
            DISCOVERED_MANIFEST,
            COMPILED_HANDLER,
        )?;
        let file = dir.join("src/main.rs");
        fs::write(dir.join("src/data.txt"), "DATA")?;
        let source = "// include_str!(\"nope.txt\")\nfn f() { include_str! (\"data.txt\") }\n";
        let resolved = resolve_includes(source, &file)?;
        fs::remove_dir_all(&dir)?;

        assert!(resolved.contains("DATA"), "{resolved}");
        assert!(
            resolved.contains("include_str!(\"nope.txt\")"),
            "{resolved}"
        );
        let _ = manifest;
        Ok(())
    }

    #[test]
    fn staging_trees_are_pruned_on_regenerate() -> Result<(), BoxError> {
        let (manifest, dir) = compile_fixture(
            "prune-staging",
            DISCOVERED_MANIFEST,
            COMPILED_HANDLER,
        )?;
        let out_dir = dir.join("out");
        fs::create_dir_all(out_dir.join("luau"))?;
        fs::create_dir_all(out_dir.join("assets"))?;
        fs::write(out_dir.join("luau/stale.luau"), "stale")?;
        fs::write(out_dir.join("assets/stale.svg"), "stale")?;
        generate_with_report(&manifest, &out_dir, None, false)?;
        let stale_script = out_dir.join("luau/stale.luau").exists();
        let stale_asset = out_dir.join("assets/stale.svg").exists();
        fs::remove_dir_all(&dir)?;

        assert!(!stale_script);
        assert!(!stale_asset);
        Ok(())
    }
}
