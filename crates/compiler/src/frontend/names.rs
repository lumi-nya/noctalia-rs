//! Name resolution for the typed frontend.
//!
//! Every binding gets an identity. When a name is declared twice in one
//! function, both declarations and every use get distinct generated names, so
//! the emitted Luau cannot conflate them. Item paths are resolved against the
//! crate's item index; unknown lowercase roots fail closed with a position.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use syn::spanned::Spanned;
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, File, Item};

use crate::Error;

/// A local binding and the identity the resolver gave it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BindingInfo {
    pub name: String,
    pub id: usize,
    pub line: usize,
    pub column: usize,
}

/// What name resolution proved about one crate.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NameReport {
    pub bindings: Vec<BindingInfo>,
    pub functions: Vec<String>,
}

const MAX_DEPTH: usize = 16;

const EXTERNAL_ROOTS: &[&str] =
    &["std", "core", "alloc", "noctalia_rs", "serde_json", "serde"];

const PRELUDE_TYPES: &[&str] = &[
    "Vec",
    "String",
    "Option",
    "Result",
    "Box",
    "Cow",
    "VecDeque",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "PathBuf",
    "Path",
    "Duration",
    "Instant",
    "SystemTime",
    "Ordering",
    "Value",
    "CString",
    "OsString",
    "OsStr",
    "ServiceEvent",
    "WidgetEvent",
    "ShortcutEvent",
    "DesktopWidgetEvent",
    "LauncherEvent",
    "PanelEvent",
    "LayerEvent",
];

const PRIMITIVE_TYPES: &[&str] = &[
    "bool", "char", "str", "i8", "i16", "i32", "i64", "i128", "isize", "u8",
    "u16", "u32", "u64", "u128", "usize", "f32", "f64",
];

#[derive(Clone, Debug, Eq, PartialEq)]
enum TypeDecl {
    Plain,
    Enum(Vec<String>),
    Alias(Vec<String>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AssocKind {
    Fn,
    Const,
    Type,
}

#[derive(Default)]
struct Unit {
    parent: Option<usize>,
    fingerprint: Option<String>,
    children: BTreeMap<String, usize>,
    functions: BTreeSet<String>,
    constants: BTreeSet<String>,
    statics: BTreeSet<String>,
    types: BTreeMap<String, TypeDecl>,
    imports: BTreeMap<String, Vec<String>>,
    globs: Vec<Vec<String>>,
    assoc: BTreeMap<String, BTreeMap<String, AssocKind>>,
    derived: BTreeMap<String, BTreeSet<String>>,
    trait_impls: BTreeSet<(String, String)>,
    mods: Vec<(String, Option<usize>)>,
    module_refs: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default)]
struct PathHeads {
    refs: BTreeMap<String, BTreeSet<String>>,
}

impl<'ast> syn::visit::Visit<'ast> for PathHeads {
    fn visit_path(&mut self, node: &'ast syn::Path) {
        if node.segments.len() > 1 {
            let head = node.segments[0].ident.to_string();
            let item = node.segments[1].ident.to_string();
            self.refs.entry(head).or_default().insert(item);
        }
        syn::visit::visit_path(self, node);
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if node.content.is_none() {
            syn::visit::visit_item_mod(self, node);
        }
    }

    fn visit_attribute(&mut self, _node: &'ast syn::Attribute) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TargetKind {
    Function,
    Constant,
    Static,
    Type,
    Variant,
    AssocFn,
    AssocConst,
    AssocType,
    Module,
    External,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Target {
    kind: TargetKind,
    unit: usize,
    declared: String,
    assoc: String,
}

impl Target {
    fn new(kind: TargetKind, unit: usize, declared: &str) -> Self {
        Self {
            kind,
            unit,
            declared: declared.to_owned(),
            assoc: String::new(),
        }
    }

    fn assoc(
        kind: TargetKind,
        unit: usize,
        declared: &str,
        assoc: &str,
    ) -> Self {
        Self {
            kind,
            unit,
            declared: declared.to_owned(),
            assoc: assoc.to_owned(),
        }
    }

    fn external() -> Self {
        Self::new(TargetKind::External, usize::MAX, "")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TypeTarget {
    Declared { unit: usize, declared: String },
    External,
}

#[derive(Default)]
pub(super) struct ItemIndex {
    units: Vec<Unit>,
    root: Option<usize>,
    file_units: Vec<usize>,
    file_ptrs: Vec<usize>,
}

impl ItemIndex {
    pub(super) fn new(files: &[File]) -> Self {
        let mut index = Self::default();
        let mut tops = Vec::new();
        for file in files {
            let unit = index.build_unit(&file.items, None);
            let tokens = quote::quote!(#file).to_string();
            index.units[unit].fingerprint = Some(tokens);
            tops.push(unit);
        }
        index.root = tops.first().copied();
        index.file_units = tops.clone();
        let mut pool: Vec<usize> = tops.iter().skip(1).copied().collect();
        index.file_ptrs = files
            .iter()
            .map(|file| file as *const File as usize)
            .collect();
        if let Some(root) = index.root {
            index.assign(root, &mut pool);
        }
        index
    }

    fn build_unit(&mut self, items: &[Item], parent: Option<usize>) -> usize {
        let id = self.units.len();
        self.units.push(Unit {
            parent,
            ..Unit::default()
        });
        for item in items {
            if super::item_cfg_test_disabled(item) {
                continue;
            }
            match item {
                Item::Fn(item) => {
                    self.units[id].functions.insert(item.sig.ident.to_string());
                }
                Item::Const(item) => {
                    self.units[id].constants.insert(item.ident.to_string());
                }
                Item::Static(item) => {
                    self.units[id].statics.insert(item.ident.to_string());
                }
                Item::Struct(item) => {
                    let name = item.ident.to_string();
                    self.units[id].types.insert(name.clone(), TypeDecl::Plain);
                    let traits = derive_traits(&item.attrs);
                    self.units[id]
                        .derived
                        .entry(name.clone())
                        .or_default()
                        .extend(traits.iter().cloned());
                    if traits.iter().any(|name| name == "Default")
                        && matches!(item.fields, syn::Fields::Named(_))
                    {
                        self.units[id]
                            .assoc
                            .entry(name)
                            .or_default()
                            .insert("default".to_owned(), AssocKind::Fn);
                    }
                }
                Item::Enum(item) => {
                    let variants = item
                        .variants
                        .iter()
                        .map(|variant| variant.ident.to_string())
                        .collect();
                    let name = item.ident.to_string();
                    self.units[id]
                        .types
                        .insert(name.clone(), TypeDecl::Enum(variants));
                    self.units[id]
                        .derived
                        .entry(name)
                        .or_default()
                        .extend(derive_traits(&item.attrs));
                }
                Item::Union(item) => {
                    self.units[id]
                        .types
                        .insert(item.ident.to_string(), TypeDecl::Plain);
                }
                Item::Trait(item) => {
                    self.units[id]
                        .types
                        .insert(item.ident.to_string(), TypeDecl::Plain);
                }
                Item::Type(item) => {
                    let syn::Type::Path(path) = item.ty.as_ref() else {
                        self.units[id]
                            .types
                            .insert(item.ident.to_string(), TypeDecl::Plain);
                        continue;
                    };
                    let target = path
                        .path
                        .segments
                        .iter()
                        .map(|segment| segment.ident.to_string())
                        .collect();
                    self.units[id].types.insert(
                        item.ident.to_string(),
                        TypeDecl::Alias(target),
                    );
                }
                Item::Use(item) => {
                    let mut prefix = Vec::new();
                    self.collect_use(id, &item.tree, &mut prefix);
                }
                Item::Mod(item) => {
                    let name = item.ident.to_string();
                    match &item.content {
                        Some((_, inner)) => {
                            let child = self.build_unit(inner, Some(id));
                            self.units[id].children.insert(name.clone(), child);
                            self.units[id].mods.push((name, Some(child)));
                        }
                        None => {
                            self.units[id].mods.push((name, None));
                        }
                    }
                }
                Item::Impl(item) => {
                    let Some(class) = impl_type_name(&item.self_ty) else {
                        continue;
                    };
                    if let Some((trait_path, _)) = &item.trait_
                        && let Some(last) = trait_path.segments.last()
                    {
                        self.units[id]
                            .trait_impls
                            .insert((class.clone(), last.ident.to_string()));
                    }
                    for impl_item in &item.items {
                        let attrs: &[syn::Attribute] = match impl_item {
                            syn::ImplItem::Fn(method) => &method.attrs,
                            syn::ImplItem::Const(value) => &value.attrs,
                            syn::ImplItem::Type(value) => &value.attrs,
                            syn::ImplItem::Macro(item) => &item.attrs,
                            _ => &[],
                        };
                        if super::cfg_test_disabled(attrs) {
                            continue;
                        }
                        let (name, kind) = match impl_item {
                            syn::ImplItem::Fn(method) => {
                                (method.sig.ident.to_string(), AssocKind::Fn)
                            }
                            syn::ImplItem::Const(value) => {
                                (value.ident.to_string(), AssocKind::Const)
                            }
                            syn::ImplItem::Type(value) => {
                                (value.ident.to_string(), AssocKind::Type)
                            }
                            _ => continue,
                        };
                        self.units[id]
                            .assoc
                            .entry(class.clone())
                            .or_default()
                            .insert(name, kind);
                    }
                }
                _ => {}
            }
        }
        {
            use syn::visit::Visit;
            let mut heads = PathHeads::default();
            for item in items {
                if !super::item_cfg_test_disabled(item) {
                    heads.visit_item(item);
                }
            }
            self.units[id].module_refs = heads.refs;
        }
        id
    }

    fn collect_use(
        &mut self,
        unit: usize,
        tree: &syn::UseTree,
        prefix: &mut Vec<String>,
    ) {
        use syn::UseTree;
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.collect_use(unit, &path.tree, prefix);
                prefix.pop();
            }
            UseTree::Name(name) => {
                let name = name.ident.to_string();
                if name == "self" {
                    if let Some(binding) = prefix.last().cloned() {
                        let target = prefix.clone();
                        self.units[unit].imports.insert(binding, target);
                    }
                    return;
                }
                let mut target = prefix.clone();
                target.push(name.clone());
                self.units[unit].imports.insert(name, target);
            }
            UseTree::Rename(rename) => {
                let mut target = prefix.clone();
                target.push(rename.ident.to_string());
                self.units[unit]
                    .imports
                    .insert(rename.rename.to_string(), target);
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.collect_use(unit, item, prefix);
                }
            }
            UseTree::Glob(_) => {
                if !prefix.is_empty() {
                    self.units[unit].globs.push(prefix.clone());
                }
            }
        }
    }

    fn assign(&mut self, unit: usize, pool: &mut Vec<usize>) {
        let mods = self.units[unit].mods.clone();
        for (name, inline) in mods {
            match inline {
                Some(child) => self.assign(child, pool),
                None => {
                    if pool.is_empty()
                        || self.units[unit].children.contains_key(&name)
                    {
                        continue;
                    }
                    let mut best = 0usize;
                    let mut best_score =
                        self.assign_score(unit, &name, pool[0]);
                    for (index, candidate) in pool.iter().enumerate().skip(1) {
                        let score = self.assign_score(unit, &name, *candidate);
                        if score > best_score {
                            best = index;
                            best_score = score;
                        }
                    }
                    let child = pool.remove(best);
                    self.units[child].parent = Some(unit);
                    self.units[unit].children.insert(name, child);
                    self.assign(child, pool);
                }
            }
        }
    }

    fn assign_score(&self, unit: usize, name: &str, candidate: usize) -> usize {
        let mut score = 0usize;
        for target in self.units[unit].imports.values() {
            for window in target.windows(2) {
                if window[0] == name {
                    let item = &window[1];
                    let holder = &self.units[candidate];
                    if holder.functions.contains(item)
                        || holder.constants.contains(item)
                        || holder.statics.contains(item)
                        || holder.types.contains_key(item)
                    {
                        score = score.saturating_add(10);
                    }
                }
            }
        }
        if let Some(items) = self.units[unit].module_refs.get(name) {
            let holder = &self.units[candidate];
            for item in items {
                if holder.functions.contains(item)
                    || holder.constants.contains(item)
                    || holder.statics.contains(item)
                    || holder.types.contains_key(item)
                {
                    score = score.saturating_add(10);
                }
            }
        }
        score
    }

    fn valid(&self, unit: usize) -> bool {
        unit < self.units.len()
    }

    fn file_unit_for(&self, file: &File) -> Option<usize> {
        let pointer = file as *const File as usize;
        if let Some(position) = self
            .file_ptrs
            .iter()
            .position(|candidate| *candidate == pointer)
            && let Some(unit) = self.file_units.get(position)
        {
            return Some(*unit);
        }
        let tokens = quote::quote!(#file).to_string();
        self.file_units.iter().copied().find(|unit| {
            self.units[*unit].fingerprint.as_deref() == Some(tokens.as_str())
        })
    }

    fn child_of(&self, unit: usize, name: &str) -> Option<usize> {
        self.valid(unit)
            .then(|| self.units[unit].children.get(name).copied())
            .flatten()
    }

    fn declares_type(&self, name: &str) -> bool {
        self.units.iter().any(|unit| unit.types.contains_key(name))
    }

    /// True only when a derive, an explicit trait impl, or a known std impl
    /// proves `trait_name` for the type `type_name` names from `from`.
    fn proven_trait(
        &self,
        from: usize,
        type_name: &str,
        trait_name: &str,
    ) -> bool {
        let declared = match self.type_binding(from, type_name, 0) {
            Ok(Some(TypeTarget::Declared { declared, .. })) => declared,
            Ok(Some(TypeTarget::External)) | Ok(None) => type_name.to_owned(),
            Err(()) => return false,
        };
        super::types::std_proven(&declared, trait_name)
            || super::types::std_proven(type_name, trait_name)
            || self.units.iter().any(|unit| {
                unit.derived
                    .get(&declared)
                    .is_some_and(|traits| traits.contains(trait_name))
                    || unit
                        .trait_impls
                        .contains(&(declared.clone(), trait_name.to_owned()))
            })
            || (trait_name == "ToString"
                && self.proven_trait(from, type_name, "Display"))
    }

    fn imports_name(&self, unit: usize, name: &str) -> bool {
        self.valid(unit) && self.units[unit].imports.contains_key(name)
    }
    fn imports_std_env(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["std", "env"])
    }
    fn imports_std_env_var_os(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["std", "env", "var_os"])
    }
    fn imports_std_str_from_utf8(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["std", "str", "from_utf8"])
            || self.imports_std_path(unit, name, &["core", "str", "from_utf8"])
    }
    fn imports_memchr(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["memchr", "memchr"])
    }
    fn imports_memchr_crate(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["memchr"])
    }
    /// Proven `memchr` byte-search shapes. `Some(true)` is the one
    /// function the corpus uses, `Some(false)` is a `memchr` crate shape
    /// with no proof, and `None` is not a `memchr` path at all. Consulted
    /// only after local resolution fails, so a crate module named
    /// `memchr` keeps winning over the extern crate.
    fn memchr_path(&self, unit: usize, segments: &[String]) -> Option<bool> {
        let first = segments.first()?;
        if first != "memchr" && !self.imports_memchr_crate(unit, first) {
            return None;
        }
        Some(segments.len() == 2 && segments[1] == "memchr")
    }
    fn imports_std_path(
        &self,
        unit: usize,
        name: &str,
        expected: &[&str],
    ) -> bool {
        self.valid(unit)
            && self.units[unit].imports.get(name).is_some_and(|target| {
                target.len() == expected.len()
                    && target
                        .iter()
                        .zip(expected)
                        .all(|(part, want)| part == want)
            })
    }

    /// True only when `name` reaches this unit through a glob import alone.
    /// A direct item or a named import wins and reports false.
    fn glob_only(&self, unit: usize, name: &str) -> bool {
        if !self.valid(unit) {
            return false;
        }
        let current = &self.units[unit];
        if current.functions.contains(name)
            || current.constants.contains(name)
            || current.statics.contains(name)
            || current.types.contains_key(name)
            || current.imports.contains_key(name)
        {
            return false;
        }
        for glob in current.globs.clone() {
            if glob
                .first()
                .is_some_and(|part| EXTERNAL_ROOTS.contains(&part.as_str()))
            {
                continue;
            }
            let Some(owner) = self.resolve_module_path(unit, &glob, 1) else {
                continue;
            };
            if matches!(self.resolve_name(owner, name, 1), Ok(Some(_))) {
                return true;
            }
        }
        false
    }

    /// Proven `io::Error` constructor shapes. `Some(true)` is the one
    /// constructor the corpus uses, `Some(false)` is an `io::Error` shape
    /// with no proof, and `None` is not an `io::Error` path at all.
    fn io_error_ctor(&self, unit: usize, segments: &[String]) -> Option<bool> {
        let shape = match segments {
            [head, error, _] if error == "Error" => {
                self.imports_std_path(unit, head, &["std", "io"])
            }
            [std, io, error, _]
                if std == "std" && io == "io" && error == "Error" =>
            {
                true
            }
            [head, _] => {
                self.imports_std_path(unit, head, &["std", "io", "Error"])
            }
            _ => false,
        };
        shape.then(|| segments.last().is_some_and(|last| last == "other"))
    }

    fn resolve_path(
        &self,
        from: usize,
        segments: &[String],
        depth: usize,
    ) -> Result<Option<Target>, ()> {
        if depth > MAX_DEPTH || !self.valid(from) {
            return Ok(None);
        }
        let Some((first, _)) = segments.split_first() else {
            return Ok(Some(Target::new(TargetKind::Module, from, "")));
        };
        match first.as_str() {
            "crate" => {
                let Some(root) = self.root else {
                    return Ok(None);
                };
                self.resolve_from(root, &segments[1..], depth)
            }
            "self" => self.resolve_from(from, &segments[1..], depth),
            "super" => {
                let mut base = from;
                let mut rest = segments;
                while rest.first().is_some_and(|part| part == "super") {
                    let Some(parent) = self.units[base].parent else {
                        return Ok(None);
                    };
                    base = parent;
                    rest = &rest[1..];
                }
                self.resolve_from(base, rest, depth.saturating_add(1))
            }
            _ => {
                if let Some(found) = self.resolve_from(from, segments, depth)? {
                    return Ok(Some(found));
                }
                match self.root {
                    Some(root) if root != from => {
                        self.resolve_from(root, segments, depth)
                    }
                    _ => Ok(None),
                }
            }
        }
    }

    fn resolve_from(
        &self,
        base: usize,
        segments: &[String],
        depth: usize,
    ) -> Result<Option<Target>, ()> {
        if depth > MAX_DEPTH || !self.valid(base) {
            return Ok(None);
        }
        let Some((first, rest)) = segments.split_first() else {
            return Ok(Some(Target::new(TargetKind::Module, base, "")));
        };
        if rest.is_empty() {
            return self.resolve_name(base, first, depth);
        }
        if let Some(child) = self.units[base].children.get(first).copied()
            && let Some(found) =
                self.resolve_from(child, rest, depth.saturating_add(1))?
        {
            return Ok(Some(found));
        }
        if let Some(target) = self.units[base].imports.get(first).cloned() {
            let mut expanded = target;
            expanded.extend(rest.iter().cloned());
            if let Some(found) =
                self.resolve_path(base, &expanded, depth.saturating_add(1))?
            {
                return Ok(Some(found));
            }
        }
        if segments.len() == 2
            && let Some(found) =
                self.assoc_target(base, first, &segments[1], depth)?
        {
            return Ok(Some(found));
        }
        if let Some(owner) =
            self.find_module_alias(base, first, depth.saturating_add(1))
            && let Some(found) =
                self.resolve_from(owner, rest, depth.saturating_add(1))?
        {
            return Ok(Some(found));
        }
        Ok(None)
    }

    fn resolve_name(
        &self,
        unit: usize,
        name: &str,
        depth: usize,
    ) -> Result<Option<Target>, ()> {
        if depth > MAX_DEPTH || !self.valid(unit) {
            return Ok(None);
        }
        let current = &self.units[unit];
        if current.functions.contains(name) {
            return Ok(Some(Target::new(TargetKind::Function, unit, name)));
        }
        if current.constants.contains(name) {
            return Ok(Some(Target::new(TargetKind::Constant, unit, name)));
        }
        if current.statics.contains(name) {
            return Ok(Some(Target::new(TargetKind::Static, unit, name)));
        }
        if current.types.contains_key(name) {
            return Ok(Some(
                match self.type_binding(unit, name, depth.saturating_add(1))? {
                    Some(TypeTarget::Declared {
                        unit: owner,
                        declared,
                    }) => Target::new(TargetKind::Type, owner, &declared),
                    Some(TypeTarget::External) | None => {
                        Target::new(TargetKind::Type, unit, name)
                    }
                },
            ));
        }
        if let Some(target) = current.imports.get(name).cloned()
            && let Some(found) =
                self.resolve_path(unit, &target, depth.saturating_add(1))?
        {
            return Ok(Some(found));
        }
        let mut found = Vec::new();
        for glob in current.globs.clone() {
            if glob
                .first()
                .is_some_and(|part| EXTERNAL_ROOTS.contains(&part.as_str()))
            {
                continue;
            }
            let Some(owner) =
                self.resolve_module_path(unit, &glob, depth.saturating_add(1))
            else {
                continue;
            };
            if let Some(target) =
                self.resolve_name(owner, name, depth.saturating_add(1))?
                && !found.contains(&target)
            {
                found.push(target);
            }
        }
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            _ => Err(()),
        }
    }

    fn resolve_module_path(
        &self,
        from: usize,
        segments: &[String],
        depth: usize,
    ) -> Option<usize> {
        if depth > MAX_DEPTH || !self.valid(from) {
            return None;
        }
        let (base, rest) = match segments.first().map(String::as_str) {
            Some("crate") => (self.root?, &segments[1..]),
            Some("self") => (from, &segments[1..]),
            Some("super") => {
                let mut base = from;
                let mut index = 0;
                while segments.get(index).is_some_and(|part| part == "super") {
                    base = self.units[base].parent?;
                    index = index.saturating_add(1);
                }
                (base, &segments[index..])
            }
            _ => (from, segments),
        };
        self.resolve_module_from(base, rest, depth)
    }

    fn resolve_module_from(
        &self,
        base: usize,
        segments: &[String],
        depth: usize,
    ) -> Option<usize> {
        if depth > MAX_DEPTH || !self.valid(base) {
            return None;
        }
        let Some((first, rest)) = segments.split_first() else {
            return Some(base);
        };
        if let Some(child) = self.units[base].children.get(first).copied() {
            return self.resolve_module_from(
                child,
                rest,
                depth.saturating_add(1),
            );
        }
        let alias =
            self.find_module_alias(base, first, depth.saturating_add(1))?;
        self.resolve_module_from(alias, rest, depth.saturating_add(1))
    }

    fn find_module_alias(
        &self,
        unit: usize,
        name: &str,
        depth: usize,
    ) -> Option<usize> {
        if depth > MAX_DEPTH || !self.valid(unit) {
            return None;
        }
        if let Some(target) = self.units[unit].imports.get(name).cloned() {
            return self.resolve_module_path(
                unit,
                &target,
                depth.saturating_add(1),
            );
        }
        let mut found = Vec::new();
        for glob in self.units[unit].globs.clone() {
            if glob
                .first()
                .is_some_and(|part| EXTERNAL_ROOTS.contains(&part.as_str()))
            {
                continue;
            }
            let Some(owner) =
                self.resolve_module_path(unit, &glob, depth.saturating_add(1))
            else {
                continue;
            };
            if let Some(target) =
                self.find_module_alias(owner, name, depth.saturating_add(1))
                && !found.contains(&target)
            {
                found.push(target);
            }
        }
        match found.len() {
            1 => found.into_iter().next(),
            _ => None,
        }
    }

    fn type_binding(
        &self,
        unit: usize,
        name: &str,
        depth: usize,
    ) -> Result<Option<TypeTarget>, ()> {
        if depth > MAX_DEPTH || !self.valid(unit) {
            return Ok(None);
        }
        if let Some(TypeDecl::Alias(target)) =
            self.units[unit].types.get(name).cloned()
        {
            if target.first().is_some_and(|part| part == "noctalia_rs") {
                return Ok(Some(TypeTarget::External));
            }
            let Some((tail, owner)) = target.split_last() else {
                return Ok(Some(TypeTarget::Declared {
                    unit,
                    declared: name.to_owned(),
                }));
            };
            if owner.is_empty() {
                let found =
                    self.type_binding(unit, tail, depth.saturating_add(1))?;
                return Ok(Some(found.unwrap_or(TypeTarget::Declared {
                    unit,
                    declared: tail.clone(),
                })));
            }
            if let Some(owner_unit) =
                self.resolve_module_path(unit, owner, depth.saturating_add(1))
            {
                let found = self.type_binding(
                    owner_unit,
                    tail,
                    depth.saturating_add(1),
                )?;
                return Ok(Some(found.unwrap_or(TypeTarget::Declared {
                    unit: owner_unit,
                    declared: tail.clone(),
                })));
            }
            return Ok(Some(TypeTarget::Declared {
                unit,
                declared: tail.clone(),
            }));
        }
        if self.units[unit].types.contains_key(name) {
            return Ok(Some(TypeTarget::Declared {
                unit,
                declared: name.to_owned(),
            }));
        }
        if let Some(target) = self.units[unit].imports.get(name).cloned() {
            if target.first().is_some_and(|part| part == "noctalia_rs") {
                return Ok(Some(TypeTarget::External));
            }
            let Some((tail, owner)) = target.split_last() else {
                return Ok(None);
            };
            if owner.is_empty() {
                return self.type_binding(unit, tail, depth.saturating_add(1));
            }
            let Some(owner_unit) =
                self.resolve_module_path(unit, owner, depth.saturating_add(1))
            else {
                return Ok(Some(TypeTarget::Declared {
                    unit,
                    declared: tail.clone(),
                }));
            };
            return self.type_binding(
                owner_unit,
                tail,
                depth.saturating_add(1),
            );
        }
        let mut found = Vec::new();
        for glob in self.units[unit].globs.clone() {
            if glob.len() == 1
                && glob.first().is_some_and(|part| part == "noctalia_rs")
            {
                return Ok(Some(TypeTarget::External));
            }
            if glob
                .first()
                .is_some_and(|part| EXTERNAL_ROOTS.contains(&part.as_str()))
            {
                continue;
            }
            let Some(owner) =
                self.resolve_module_path(unit, &glob, depth.saturating_add(1))
            else {
                continue;
            };
            if let Some(target) =
                self.type_binding(owner, name, depth.saturating_add(1))?
                && !found.contains(&target)
            {
                found.push(target);
            }
        }
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            _ => Err(()),
        }
    }

    fn assoc_target(
        &self,
        base: usize,
        type_name: &str,
        assoc: &str,
        depth: usize,
    ) -> Result<Option<Target>, ()> {
        if depth > MAX_DEPTH || !self.valid(base) {
            return Ok(None);
        }
        let Some(binding) =
            self.type_binding(base, type_name, depth.saturating_add(1))?
        else {
            return Ok(None);
        };
        let TypeTarget::Declared { unit, declared } = binding else {
            return Ok(Some(Target::external()));
        };
        if self.valid(unit)
            && let Some(TypeDecl::Enum(variants)) =
                self.units[unit].types.get(&declared)
            && variants.iter().any(|variant| variant == assoc)
        {
            return Ok(Some(Target::assoc(
                TargetKind::Variant,
                unit,
                &declared,
                assoc,
            )));
        }
        let mut hits = Vec::new();
        for (index, candidate) in self.units.iter().enumerate() {
            if let Some(kind) = candidate
                .assoc
                .get(&declared)
                .and_then(|items| items.get(assoc))
            {
                hits.push((index, *kind));
            }
        }
        let in_base = hits.iter().any(|(index, _)| *index == base);
        let in_declaring = hits.iter().any(|(index, _)| *index == unit);
        if in_base && in_declaring && base != unit {
            return Err(());
        }
        let picked = if in_declaring {
            hits.iter().find(|(index, _)| *index == unit)
        } else if in_base {
            hits.iter().find(|(index, _)| *index == base)
        } else if hits.len() == 1 {
            hits.first()
        } else {
            None
        };
        if let Some((owner, kind)) = picked {
            let target_kind = match kind {
                AssocKind::Fn => TargetKind::AssocFn,
                AssocKind::Const => TargetKind::AssocConst,
                AssocKind::Type => TargetKind::AssocType,
            };
            return Ok(Some(Target::assoc(
                target_kind,
                *owner,
                &declared,
                assoc,
            )));
        }
        if hits.len() > 1 {
            return Err(());
        }
        Ok(None)
    }

    fn global_unique(&self, name: &str) -> Result<Option<Target>, ()> {
        let mut found = Vec::new();
        for (index, unit) in self.units.iter().enumerate() {
            let target = if unit.functions.contains(name) {
                Some(Target::new(TargetKind::Function, index, name))
            } else if unit.constants.contains(name) {
                Some(Target::new(TargetKind::Constant, index, name))
            } else if unit.statics.contains(name) {
                Some(Target::new(TargetKind::Static, index, name))
            } else if unit.types.contains_key(name) {
                match self.type_binding(index, name, 0) {
                    Ok(Some(TypeTarget::Declared {
                        unit: owner,
                        declared,
                    })) => {
                        Some(Target::new(TargetKind::Type, owner, &declared))
                    }
                    _ => Some(Target::new(TargetKind::Type, index, name)),
                }
            } else {
                None
            };
            if let Some(target) = target
                && !found.contains(&target)
            {
                found.push(target);
            }
        }
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            _ => Err(()),
        }
    }
}

pub(super) fn derive_traits(attrs: &[syn::Attribute]) -> Vec<String> {
    let mut found = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if let Some(last) = meta.path.segments.last() {
                found.push(last.ident.to_string());
            }
            Ok(())
        });
    }
    found
}
fn impl_type_path(ty: &syn::Type) -> Option<Vec<String>> {
    match ty {
        syn::Type::Path(path) => {
            let segments: Vec<String> = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            if segments.is_empty() {
                None
            } else {
                Some(segments)
            }
        }
        syn::Type::Reference(reference) => impl_type_path(&reference.elem),
        syn::Type::Paren(paren) => impl_type_path(&paren.elem),
        syn::Type::Group(group) => impl_type_path(&group.elem),
        _ => None,
    }
}
fn impl_type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        syn::Type::Reference(reference) => impl_type_name(&reference.elem),
        syn::Type::Paren(paren) => impl_type_name(&paren.elem),
        syn::Type::Group(group) => impl_type_name(&group.elem),
        _ => None,
    }
}

pub(super) fn resolve_file(
    file: &mut File,
    index: &ItemIndex,
    report: &mut NameReport,
) -> Result<(), Error> {
    let mut counts = HashMap::new();
    {
        let mut counter = Counter {
            counts: &mut counts,
        };
        counter.visit_file_mut(file);
    }
    let unit = index
        .file_unit_for(file)
        .or(index.root)
        .unwrap_or(usize::MAX);
    let mut resolver = Resolver {
        index,
        counts,
        scopes: Vec::new(),
        next: 0,
        names: BTreeMap::new(),
        reserved: BTreeSet::new(),
        report,
        error: None,
        unit,
        plain_params: false,
        self_types: Vec::new(),
        drop_allowed: false,
        generic_bounds: Vec::new(),
    };
    resolver.visit_file_mut(file);
    match resolver.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

struct Counter<'a> {
    counts: &'a mut HashMap<String, usize>,
}

impl Counter<'_> {
    fn count(&mut self, name: &str) {
        let entry: &mut usize = self.counts.entry(name.to_owned()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
}

impl VisitMut for Counter<'_> {
    fn visit_item_mut(&mut self, node: &mut syn::Item) {
        if !super::item_cfg_test_disabled(node) {
            visit_mut::visit_item_mut(self, node);
        }
    }
    fn visit_pat_ident_mut(&mut self, node: &mut syn::PatIdent) {
        self.count(&node.ident.to_string());
        visit_mut::visit_pat_ident_mut(self, node);
    }

    fn visit_ident_mut(&mut self, node: &mut syn::Ident) {
        self.count(&node.to_string());
    }
}

#[derive(Clone)]
struct Binding {
    id: usize,
    name: String,
}

struct Resolver<'a> {
    index: &'a ItemIndex,
    counts: HashMap<String, usize>,
    scopes: Vec<BTreeMap<String, Binding>>,
    next: usize,
    names: BTreeMap<usize, String>,
    reserved: BTreeSet<String>,
    report: &'a mut NameReport,
    error: Option<Error>,
    unit: usize,
    plain_params: bool,
    self_types: Vec<Option<Vec<String>>>,
    drop_allowed: bool,
    generic_bounds: Vec<(String, String)>,
}

impl Resolver<'_> {
    fn push(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn declare(&mut self, ident: &mut syn::Ident) {
        let name = ident.to_string();
        if name == "self" || name == "_" {
            return;
        }
        let id = self.next;
        self.next = self.next.saturating_add(1);
        let generated = if self.plain_params {
            name.clone()
        } else if self.counts.get(&name).copied().unwrap_or(0) > 1 {
            let base = name.strip_prefix("r#").unwrap_or(&name);
            let mut candidate = format!("{base}__{id}");
            let mut salt = id;
            while self.reserved.contains(&candidate)
                || self.counts.contains_key(&candidate)
                || candidate == name
            {
                salt = salt.saturating_add(1);
                candidate = format!("{base}__{salt}");
            }
            candidate
        } else {
            name.clone()
        };
        let start = ident.span().start();
        self.report.bindings.push(BindingInfo {
            name: generated.clone(),
            id,
            line: start.line,
            column: start.column.saturating_add(1),
        });
        self.reserved.insert(generated.clone());
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name.clone(),
                Binding {
                    id,
                    name: generated.clone(),
                },
            );
        }
        self.names.insert(id, generated.clone());
        if generated != name {
            *ident = syn::Ident::new(&generated, ident.span());
        }
    }

    fn lookup(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    // "plugin" is generated by the build crate and pulled in with
    // include!(generated.rs), which syn never expands.
    fn known_external(&self, name: &str) -> bool {
        name.starts_with(|character: char| character.is_ascii_uppercase())
            || matches!(
                name,
                "std"
                    | "core"
                    | "alloc"
                    | "noctalia_rs"
                    | "serde_json"
                    | "serde"
                    | "fs"
                    | "json"
                    | "format"
                    | "vec"
                    | "matches"
                    | "write"
                    | "writeln"
                    | "plugin"
                    | "drop"
            )
    }

    fn fail(&mut self, span: proc_macro2::Span, message: String) {
        self.error.get_or_insert(Error::at(span, message));
    }

    fn note(&mut self, target: &Target) {
        if target.kind == TargetKind::Function {
            self.report.functions.push(target.declared.clone());
        }
    }

    fn segments_of(path: &syn::Path) -> Vec<String> {
        path.segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect()
    }

    fn rename_segment(path: &mut syn::Path, index: usize, declared: &str) {
        if let Some(segment) = path.segments.get_mut(index)
            && segment.ident != declared
        {
            let span = segment.ident.span();
            segment.ident = syn::Ident::new(declared, span);
        }
    }

    fn resolve_self(&mut self, path: &mut syn::Path, span: proc_macro2::Span) {
        let segments = Self::segments_of(path);
        let display = segments.join("::");
        let type_path = match self.self_types.last().cloned() {
            Some(Some(path)) => path,
            _ => {
                self.fail(
                    span,
                    format!("unresolved name `{display}` in typed frontend"),
                );
                return;
            }
        };
        if segments.len() != 2 {
            self.fail(
                span,
                format!("unresolved name `{display}` in typed frontend"),
            );
            return;
        }
        let last_name = type_path.last().cloned().unwrap_or_default();
        let mut resolved =
            self.index
                .assoc_target(self.unit, &last_name, &segments[1], 0);
        if type_path.len() > 1 {
            match self.index.resolve_path(self.unit, &type_path, 0) {
                Ok(Some(target))
                    if target.kind == TargetKind::Type
                        && !target.declared.is_empty() =>
                {
                    let qualified = self.index.assoc_target(
                        target.unit,
                        &target.declared,
                        &segments[1],
                        0,
                    );
                    resolved = match (qualified, resolved) {
                        (Ok(Some(qualified_hit)), Ok(Some(last_hit))) => {
                            if qualified_hit == last_hit {
                                Ok(Some(qualified_hit))
                            } else {
                                Err(())
                            }
                        }
                        (Ok(Some(qualified_hit)), Ok(None)) => {
                            Ok(Some(qualified_hit))
                        }
                        (Ok(Some(_)), Err(())) => Err(()),
                        (Ok(None), Ok(Some(_))) => Err(()),
                        (Ok(None), other) => other,
                        (Err(()), _) => Err(()),
                    };
                }
                Err(()) => {
                    resolved = Err(());
                }
                _ => {}
            }
        }
        match resolved {
            Ok(Some(target)) => {
                self.note(&target);
                if matches!(
                    target.kind,
                    TargetKind::AssocFn
                        | TargetKind::AssocConst
                        | TargetKind::AssocType
                        | TargetKind::Variant
                ) && !target.declared.is_empty()
                {
                    let declared = target.declared.clone();
                    Self::rename_segment(path, 0, &declared);
                }
            }
            Ok(None) => {
                if (match segments[1].as_str() {
                    "default" => Some("Default"),
                    "clone" => Some("Clone"),
                    "to_owned" => Some("ToOwned"),
                    "to_string" => Some("ToString"),
                    _ => None,
                })
                .is_some_and(|trait_name| {
                    self.index.proven_trait(self.unit, &last_name, trait_name)
                }) {
                    let declared =
                        match self.index.type_binding(self.unit, &last_name, 0)
                        {
                            Ok(Some(TypeTarget::Declared {
                                declared, ..
                            })) => declared,
                            _ => last_name.clone(),
                        };
                    Self::rename_segment(path, 0, &declared);
                } else {
                    self.fail(
                        span,
                        format!(
                            "unresolved name `{display}` in typed frontend"
                        ),
                    );
                }
            }
            Err(()) => {
                self.fail(
                    span,
                    format!("ambiguous name `{display}` in typed frontend"),
                );
            }
        }
    }
    fn resolve_struct_path(&mut self, path: &mut syn::Path) {
        let segments = Self::segments_of(path);
        let Some(first) = segments.first().cloned() else {
            return;
        };
        if EXTERNAL_ROOTS.contains(&first.as_str()) {
            return;
        }
        if first == "Self" {
            if segments.len() > 1 {
                let span = path
                    .segments
                    .first()
                    .map(|segment| segment.ident.span())
                    .unwrap_or_else(proc_macro2::Span::call_site);
                self.resolve_self(path, span);
            }
            return;
        }
        let Some(last) = path.segments.last().cloned() else {
            return;
        };
        let last_index = segments.len().saturating_sub(1);
        let last_span = last.ident.span();
        match self.index.resolve_path(self.unit, &segments, 0) {
            Ok(Some(target)) => {
                if target.kind == TargetKind::Type
                    && !target.declared.is_empty()
                {
                    let declared = target.declared.clone();
                    Self::rename_segment(path, last_index, &declared);
                }
            }
            Err(()) => {
                self.fail(
                    last_span,
                    format!(
                        "ambiguous name `{}` in typed frontend",
                        segments.join("::")
                    ),
                );
            }
            Ok(None) => {
                if segments.len() == 1 {
                    let name = last.ident.to_string();
                    match self.index.global_unique(&name) {
                        Ok(Some(target))
                            if target.kind == TargetKind::Type
                                && !target.declared.is_empty() =>
                        {
                            let declared = target.declared.clone();
                            Self::rename_segment(path, last_index, &declared);
                        }
                        Err(()) => {
                            self.fail(
                                last_span,
                                format!(
                                    "ambiguous name `{name}` in typed frontend"
                                ),
                            );
                        }
                        _ => {}
                    }
                } else if !(PRELUDE_TYPES.contains(&first.as_str())
                    || PRIMITIVE_TYPES.contains(&first.as_str())
                    || self.index.imports_name(self.unit, &first))
                {
                    let span = path
                        .segments
                        .first()
                        .map(|segment| segment.ident.span())
                        .unwrap_or(last_span);
                    self.fail(
                        span,
                        format!(
                            "unresolved name `{}` in typed frontend",
                            segments.join("::")
                        ),
                    );
                }
            }
        }
    }
    fn push_generic_bounds(&mut self, generics: &syn::Generics) -> usize {
        let saved = self.generic_bounds.len();
        let mut add = |param: &str,
                       bounds: &syn::punctuated::Punctuated<
            syn::TypeParamBound,
            syn::token::Plus,
        >| {
            for bound in bounds {
                if let syn::TypeParamBound::Trait(bound) = bound
                    && let Some(last) = bound.path.segments.last()
                {
                    self.generic_bounds
                        .push((param.to_owned(), last.ident.to_string()));
                }
            }
        };
        for param in &generics.params {
            if let syn::GenericParam::Type(param) = param {
                let name = param.ident.to_string();
                add(&name, &param.bounds);
            }
        }
        if let Some(where_clause) = &generics.where_clause {
            for predicate in &where_clause.predicates {
                if let syn::WherePredicate::Type(predicate) = predicate
                    && let syn::Type::Path(path) = &predicate.bounded_ty
                    && let Some(ident) = path.path.get_ident()
                {
                    let name = ident.to_string();
                    add(&name, &predicate.bounds);
                }
            }
        }
        saved
    }

    fn function(
        &mut self,
        attrs: &[syn::Attribute],
        sig: &mut syn::Signature,
        block: &mut syn::Block,
    ) {
        if attrs.iter().any(|attr| attr.path().is_ident("luau")) {
            return;
        }
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_names = std::mem::take(&mut self.names);
        let saved_next = self.next;
        self.push();
        let saved_bounds = self.push_generic_bounds(&sig.generics);
        self.plain_params = true;
        for input in &mut sig.inputs {
            if let syn::FnArg::Typed(arg) = input {
                self.visit_pat_mut(&mut arg.pat);
            }
        }
        self.plain_params = false;
        self.visit_block_mut(block);
        self.pop();
        self.generic_bounds.truncate(saved_bounds);
        self.scopes = saved_scopes;
        self.names = saved_names;
        self.next = saved_next;
    }
}

impl VisitMut for Resolver<'_> {
    fn visit_item_mut(&mut self, node: &mut syn::Item) {
        if !super::item_cfg_test_disabled(node) {
            visit_mut::visit_item_mut(self, node);
        }
    }

    fn visit_impl_item_mut(&mut self, node: &mut syn::ImplItem) {
        let attrs: &[syn::Attribute] = match node {
            syn::ImplItem::Const(item) => &item.attrs,
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            _ => &[],
        };
        if !super::cfg_test_disabled(attrs) {
            visit_mut::visit_impl_item_mut(self, node);
        }
    }
    fn visit_item_impl_mut(&mut self, node: &mut syn::ItemImpl) {
        self.self_types.push(impl_type_path(&node.self_ty));
        let saved_bounds = self.push_generic_bounds(&node.generics);
        visit_mut::visit_item_impl_mut(self, node);
        self.self_types.pop();
        self.generic_bounds.truncate(saved_bounds);
    }
    fn visit_item_fn_mut(&mut self, node: &mut syn::ItemFn) {
        let saved_self_types = std::mem::take(&mut self.self_types);
        self.function(&node.attrs, &mut node.sig, &mut node.block);
        self.self_types = saved_self_types;
    }

    fn visit_impl_item_fn_mut(&mut self, node: &mut syn::ImplItemFn) {
        self.function(&node.attrs, &mut node.sig, &mut node.block);
    }

    fn visit_block_mut(&mut self, node: &mut syn::Block) {
        self.push();
        visit_mut::visit_block_mut(self, node);
        self.pop();
    }

    fn visit_pat_ident_mut(&mut self, node: &mut syn::PatIdent) {
        self.declare(&mut node.ident);
        visit_mut::visit_pat_ident_mut(self, node);
    }

    fn visit_item_mod_mut(&mut self, node: &mut syn::ItemMod) {
        let Some(child) =
            self.index.child_of(self.unit, &node.ident.to_string())
        else {
            visit_mut::visit_item_mod_mut(self, node);
            return;
        };
        let saved = self.unit;
        self.unit = child;
        visit_mut::visit_item_mod_mut(self, node);
        self.unit = saved;
    }

    fn visit_expr_path_mut(&mut self, node: &mut syn::ExprPath) {
        if node.qself.is_some() {
            visit_mut::visit_expr_path_mut(self, node);
            return;
        }
        let segments = Self::segments_of(&node.path);
        let Some(first) = segments.first().cloned() else {
            return;
        };
        let first_span = node
            .path
            .segments
            .first()
            .map(|segment| segment.ident.span());
        if segments.len() == 1 {
            let Some(ident) = node.path.get_ident().cloned() else {
                visit_mut::visit_expr_path_mut(self, node);
                return;
            };
            let name = ident.to_string();
            if let Some(binding) = self.lookup(&name).cloned() {
                let generated = binding.name.clone();
                let id = binding.id;
                let mut path = node.path.clone();
                if let Some(segment) = path.segments.last_mut() {
                    segment.ident =
                        syn::Ident::new(&generated, segment.ident.span());
                }
                node.path = path;
                self.report.bindings.push(BindingInfo {
                    name: generated,
                    id,
                    line: ident.span().start().line,
                    column: ident.span().start().column.saturating_add(1),
                });
                return;
            }
            match self.index.resolve_path(self.unit, &segments, 0) {
                Err(()) => {
                    self.fail(
                        ident.span(),
                        format!("ambiguous name `{name}` in typed frontend"),
                    );
                }
                Ok(Some(target)) => {
                    if name == "drop" && self.index.glob_only(self.unit, &name)
                    {
                        self.fail(
                            ident.span(),
                            format!(
                                "unresolved name `{name}` in typed frontend"
                            ),
                        );
                    } else {
                        self.note(&target);
                        if target.kind == TargetKind::Type
                            && !target.declared.is_empty()
                        {
                            let declared = target.declared.clone();
                            Self::rename_segment(&mut node.path, 0, &declared);
                        }
                    }
                }
                Ok(None) => {
                    let known = (self.known_external(&name)
                        && (name != "drop" || self.drop_allowed))
                        || self.index.imports_std_env_var_os(self.unit, &name)
                        || self.index.imports_memchr(self.unit, &name)
                        || self
                            .index
                            .imports_std_str_from_utf8(self.unit, &name);
                    if name != "var_os"
                        && self.index.imports_std_env_var_os(self.unit, &name)
                    {
                        Self::rename_segment(&mut node.path, 0, "var_os");
                    }
                    if name != "memchr"
                        && self.index.imports_memchr(self.unit, &name)
                    {
                        Self::rename_segment(&mut node.path, 0, "memchr");
                    }
                    if name != "from_utf8"
                        && self
                            .index
                            .imports_std_str_from_utf8(self.unit, &name)
                    {
                        Self::rename_segment(&mut node.path, 0, "from_utf8");
                    }
                    if name == "drop" && !self.drop_allowed {
                        self.fail(
                            ident.span(),
                            format!(
                                "unresolved name `{name}` in typed frontend"
                            ),
                        );
                    } else if !known {
                        match self.index.global_unique(&name) {
                            Ok(Some(target)) => {
                                self.note(&target);
                                if target.kind == TargetKind::Type
                                    && !target.declared.is_empty()
                                {
                                    let declared = target.declared.clone();
                                    Self::rename_segment(
                                        &mut node.path,
                                        0,
                                        &declared,
                                    );
                                }
                            }
                            Ok(None) => {
                                self.fail(
                                    ident.span(),
                                    format!("unresolved name `{name}` in typed frontend"),
                                );
                            }
                            Err(()) => {
                                self.fail(
                                    ident.span(),
                                    format!("ambiguous name `{name}` in typed frontend"),
                                );
                            }
                        }
                    }
                }
            }
            visit_mut::visit_expr_path_mut(self, node);
            return;
        }
        if self.lookup(&first).is_some() {
            visit_mut::visit_expr_path_mut(self, node);
            return;
        }
        if let Some(proven) = self.index.io_error_ctor(self.unit, &segments) {
            if !proven && let Some(span) = first_span {
                self.fail(
                    span,
                    format!(
                        "unresolved name `{}` in typed frontend",
                        segments.join("::")
                    ),
                );
            }
            visit_mut::visit_expr_path_mut(self, node);
            return;
        }
        if EXTERNAL_ROOTS.contains(&first.as_str())
            || self.index.imports_std_env(self.unit, &first)
        {
            visit_mut::visit_expr_path_mut(self, node);
            return;
        }
        let Some(span) = first_span else {
            return;
        };
        if first == "Self" {
            self.resolve_self(&mut node.path, span);
            visit_mut::visit_expr_path_mut(self, node);
            return;
        }
        let last_index = segments.len().saturating_sub(1);
        match self.index.resolve_path(self.unit, &segments, 0) {
            Err(()) => {
                self.fail(
                    span,
                    format!(
                        "ambiguous name `{}` in typed frontend",
                        segments.join("::")
                    ),
                );
            }
            Ok(Some(target)) => {
                self.note(&target);
                match target.kind {
                    TargetKind::AssocFn
                    | TargetKind::AssocConst
                    | TargetKind::AssocType
                    | TargetKind::Variant => {
                        let declared = target.declared.clone();
                        if last_index > 0 {
                            Self::rename_segment(
                                &mut node.path,
                                last_index - 1,
                                &declared,
                            );
                        }
                    }
                    TargetKind::Type if !target.declared.is_empty() => {
                        let declared = target.declared.clone();
                        Self::rename_segment(
                            &mut node.path,
                            last_index,
                            &declared,
                        );
                    }
                    _ => {}
                }
            }
            Ok(None) => {
                let last = segments.last().cloned().unwrap_or_default();
                let first_upper = first
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_ascii_uppercase());
                if let Some(proven) =
                    self.index.memchr_path(self.unit, &segments)
                {
                    if proven {
                        if first != "memchr" {
                            Self::rename_segment(&mut node.path, 0, "memchr");
                        }
                    } else {
                        self.fail(
                            span,
                            format!(
                                "unresolved name `{}` in typed frontend",
                                segments.join("::")
                            ),
                        );
                    }
                } else if PRIMITIVE_TYPES.contains(&first.as_str())
                    || matches!(first.as_str(), "fs" | "json")
                {
                    // Primitive and external roots keep the old behavior.
                } else if first_upper {
                    if PRELUDE_TYPES.contains(&first.as_str())
                        || self.index.imports_name(self.unit, &first)
                    {
                        // Prelude and imported library types are gated downstream.
                    } else if (match last.as_str() {
                        "default" => Some("Default"),
                        "clone" => Some("Clone"),
                        "to_owned" => Some("ToOwned"),
                        "to_string" => Some("ToString"),
                        _ => None,
                    })
                    .is_some_and(|trait_name| {
                        self.generic_bounds
                            .contains(&(first.clone(), trait_name.to_owned()))
                    }) {
                        // Proven at specialization time in mono, where the
                        // concrete type and its Default impl are both known.
                    } else if matches!(
                        (first.as_str(), last.as_str()),
                        ("Clone", "clone")
                            | ("ToOwned", "to_owned")
                            | ("ToString", "to_string")
                    ) {
                        // Proven and rewritten in mono dispatch, where the
                        // receiver type is known.
                    } else if self.index.declares_type(&first) {
                        if (match last.as_str() {
                            "default" => Some("Default"),
                            "clone" => Some("Clone"),
                            "to_owned" => Some("ToOwned"),
                            "to_string" => Some("ToString"),
                            _ => None,
                        })
                        .map(|trait_name| {
                            !self
                                .index
                                .proven_trait(self.unit, &first, trait_name)
                        })
                        .unwrap_or(last != "from_ctx")
                        {
                            self.fail(
                                span,
                                format!(
                                    "unresolved name `{}` in typed frontend",
                                    segments.join("::")
                                ),
                            );
                        }
                    } else {
                        self.fail(
                            span,
                            format!(
                                "unresolved name `{}` in typed frontend",
                                segments.join("::")
                            ),
                        );
                    }
                } else {
                    self.fail(
                        span,
                        format!(
                            "unresolved name `{}` in typed frontend",
                            segments.join("::")
                        ),
                    );
                }
            }
        }
        visit_mut::visit_expr_path_mut(self, node);
    }

    fn visit_pat_mut(&mut self, node: &mut syn::Pat) {
        if let syn::Pat::Path(path_pat) = node
            && path_pat.qself.is_none()
        {
            let segments = Self::segments_of(&path_pat.path);
            if segments.first().is_some_and(|part| part == "Self")
                && segments.len() > 1
            {
                let span = path_pat
                    .path
                    .segments
                    .first()
                    .map(|segment| segment.ident.span())
                    .unwrap_or_else(proc_macro2::Span::call_site);
                self.resolve_self(&mut path_pat.path, span);
            }
        }
        visit_mut::visit_pat_mut(self, node);
    }

    fn visit_pat_tuple_struct_mut(&mut self, node: &mut syn::PatTupleStruct) {
        if node.qself.is_none() {
            let segments = Self::segments_of(&node.path);
            if segments.first().is_some_and(|part| part == "Self")
                && segments.len() > 1
            {
                let span = node
                    .path
                    .segments
                    .first()
                    .map(|segment| segment.ident.span())
                    .unwrap_or_else(proc_macro2::Span::call_site);
                self.resolve_self(&mut node.path, span);
            }
        }
        visit_mut::visit_pat_tuple_struct_mut(self, node);
    }
    fn visit_expr_struct_mut(&mut self, node: &mut syn::ExprStruct) {
        if node.qself.is_none() {
            self.resolve_struct_path(&mut node.path);
            if let Some(rest) = &mut node.rest
                && let Some(declared) = node
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                && self.index.proven_trait(self.unit, &declared, "Default")
            {
                rewrite_default_head(rest, &declared);
            }
        }
        visit_mut::visit_expr_struct_mut(self, node);
    }

    fn visit_pat_struct_mut(&mut self, node: &mut syn::PatStruct) {
        if node.qself.is_none() {
            self.resolve_struct_path(&mut node.path);
        }
        visit_mut::visit_pat_struct_mut(self, node);
    }
    fn visit_expr_call_mut(&mut self, node: &mut syn::ExprCall) {
        let mut func = &*node.func;
        while let Expr::Paren(paren) = func {
            func = &paren.expr;
        }
        let drop_call = matches!(
            func,
            Expr::Path(path)
                if path.qself.is_none()
                    && path.path.segments.len() == 1
                    && path.path.segments[0].ident == "drop"
        );
        if !drop_call {
            visit_mut::visit_expr_call_mut(self, node);
            return;
        }
        let saved = self.drop_allowed;
        self.drop_allowed = true;
        self.visit_expr_mut(&mut node.func);
        self.drop_allowed = saved;
        for attr in &mut node.attrs {
            self.visit_attribute_mut(attr);
        }
        for arg in &mut node.args {
            self.visit_expr_mut(arg);
        }
    }

    fn visit_expr_mut(&mut self, node: &mut Expr) {
        if let Expr::Closure(closure) = node {
            self.push();
            self.plain_params = true;
            for input in &mut closure.inputs {
                self.visit_pat_mut(input);
            }
            self.plain_params = false;
            self.visit_expr_mut(&mut closure.body);
            self.pop();
            return;
        }
        visit_mut::visit_expr_mut(self, node);
    }

    fn visit_local_mut(&mut self, node: &mut syn::Local) {
        if let syn::Pat::Type(typed) = &node.pat
            && let Some(init) = &mut node.init
            && let syn::Type::Path(path) = &*typed.ty
            && let Some(declared) = path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
            && self.index.proven_trait(self.unit, &declared, "Default")
        {
            rewrite_default_head(&mut init.expr, &declared);
        }
        if let Some(init) = &mut node.init {
            self.visit_expr_mut(&mut init.expr);
            if let Some((_, diverge)) = &mut init.diverge {
                self.visit_expr_mut(diverge);
            }
        }
        self.visit_pat_mut(&mut node.pat);
    }

    fn visit_field_value_mut(&mut self, node: &mut syn::FieldValue) {
        if node.colon_token.is_none()
            && let syn::Member::Named(member) = &node.member
            && let Some(binding) = self.lookup(&member.to_string()).cloned()
        {
            let span = member.span();
            node.colon_token = Some(Default::default());
            if let Expr::Path(path) = &mut node.expr
                && let Some(segment) = path.path.segments.last_mut()
            {
                segment.ident = syn::Ident::new(&binding.name, span);
            }
            return;
        }
        visit_mut::visit_field_value_mut(self, node);
    }

    fn visit_field_pat_mut(&mut self, node: &mut syn::FieldPat) {
        if node.colon_token.is_none()
            && matches!(node.pat.as_ref(), syn::Pat::Ident(_))
            && matches!(&node.member, syn::Member::Named(_))
        {
            node.colon_token = Some(Default::default());
            if let syn::Pat::Ident(pattern) = &mut *node.pat {
                let mut ident = pattern.ident.clone();
                self.declare(&mut ident);
                pattern.ident = ident;
            }
            return;
        }
        visit_mut::visit_field_pat_mut(self, node);
    }

    fn visit_expr_if_mut(&mut self, node: &mut syn::ExprIf) {
        self.push();
        self.visit_expr_mut(&mut node.cond);
        self.visit_block_mut(&mut node.then_branch);
        self.pop();
        if let Some((_, branch)) = &mut node.else_branch {
            self.visit_expr_mut(branch);
        }
    }

    fn visit_expr_while_mut(&mut self, node: &mut syn::ExprWhile) {
        self.push();
        self.visit_expr_mut(&mut node.cond);
        self.visit_block_mut(&mut node.body);
        self.pop();
    }

    fn visit_expr_for_loop_mut(&mut self, node: &mut syn::ExprForLoop) {
        self.visit_expr_mut(&mut node.expr);
        self.push();
        self.visit_pat_mut(&mut node.pat);
        self.visit_block_mut(&mut node.body);
        self.pop();
    }

    fn visit_expr_let_mut(&mut self, node: &mut syn::ExprLet) {
        self.visit_expr_mut(&mut node.expr);
        self.visit_pat_mut(&mut node.pat);
    }

    fn visit_expr_match_mut(&mut self, node: &mut syn::ExprMatch) {
        self.visit_expr_mut(&mut node.expr);
        for arm in &mut node.arms {
            self.visit_arm_mut(arm);
        }
    }

    fn visit_arm_mut(&mut self, node: &mut syn::Arm) {
        self.push();
        self.visit_pat_mut(&mut node.pat);
        self.visit_expr_mut(&mut node.body);
        self.pop();
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        let name = mac.path.get_ident().map(ToString::to_string);
        match name.as_deref() {
            Some("vec") => {
                if !super::visit_vec_elements(self, mac) {
                    visit_mut::visit_macro_mut(self, mac);
                }
            }
            Some("format" | "write" | "writeln") => {
                rewrite_macro_arguments(self, mac);
            }
            Some("matches") => {
                rewrite_matches_arguments(self, mac);
            }
            _ => visit_mut::visit_macro_mut(self, mac),
        }
    }
}

/// Rewrites a bare `Default::default` path or call head to the proven
/// concrete type, so the emitter can pick the impl it found in the index.
fn rewrite_default_head(expr: &mut Expr, declared: &str) {
    let path = match expr {
        Expr::Path(path) if path.qself.is_none() => &mut path.path,
        Expr::Call(call) => match call.func.as_mut() {
            Expr::Path(path) if path.qself.is_none() => &mut path.path,
            _ => return,
        },
        _ => return,
    };
    if path.segments.len() == 2
        && path.segments[0].ident == "Default"
        && path.segments[1].ident == "default"
    {
        let span = path.segments[0].ident.span();
        path.segments[0].ident = syn::Ident::new(declared, span);
    }
}

/// Name of a plain identifier pattern, used for method parameters.
pub(super) fn pattern_name(pattern: &syn::Pat) -> Option<String> {
    match pattern {
        syn::Pat::Ident(ident) => Some(ident.ident.to_string()),
        _ => None,
    }
}

/// Visits the argument expressions of a format-style macro.
fn rewrite_macro_arguments(resolver: &mut Resolver<'_>, mac: &mut syn::Macro) {
    let tokens = mac.tokens.clone().into_iter().collect::<Vec<_>>();
    let mut segments: Vec<Vec<proc_macro2::TokenTree>> = Vec::new();
    let mut current = Vec::new();
    for token in tokens {
        match token {
            proc_macro2::TokenTree::Punct(punct) if punct.as_char() == ',' => {
                segments.push(std::mem::take(&mut current));
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        segments.push(current);
    }
    let explicit_names: Vec<String> = segments
        .iter()
        .skip(1)
        .filter_map(|segment| match segment.as_slice() {
            [
                proc_macro2::TokenTree::Ident(name),
                proc_macro2::TokenTree::Punct(punct),
                ..,
            ] if punct.as_char() == '=' => Some(name.to_string()),
            _ => None,
        })
        .collect();
    let mut out = proc_macro2::TokenStream::new();
    for (index, segment) in segments.into_iter().enumerate() {
        if index > 0 {
            out.extend(std::iter::once(proc_macro2::TokenTree::Punct(
                proc_macro2::Punct::new(',', proc_macro2::Spacing::Alone),
            )));
        }
        if index == 0 {
            out.extend(rewrite_format_placeholders(
                resolver,
                &segment,
                &explicit_names,
            ));
            continue;
        }
        let mut start = 0;
        if segment.len() >= 2
            && matches!(segment[0], proc_macro2::TokenTree::Ident(_))
            && matches!(&segment[1], proc_macro2::TokenTree::Punct(punct) if punct.as_char() == '=')
        {
            start = 2;
        }
        out.extend(segment[..start].iter().cloned());
        let rest: proc_macro2::TokenStream =
            segment[start..].iter().cloned().collect();
        match syn::parse2::<Expr>(rest) {
            Ok(mut expression) => {
                resolver.visit_expr_mut(&mut expression);
                out.extend(quote::ToTokens::to_token_stream(&expression));
            }
            Err(_) => {
                out.extend(segment[start..].iter().cloned());
            }
        }
    }
    mac.tokens = out;
}

/// Rewrites implicit `{name}` placeholders in a format string to the generated
/// binding names the resolver assigned. Explicit named arguments keep their
/// written name on both sides, so they need no rewrite.
fn rewrite_format_placeholders(
    resolver: &mut Resolver<'_>,
    segment: &[proc_macro2::TokenTree],
    explicit_names: &[String],
) -> proc_macro2::TokenStream {
    let mut out = Vec::with_capacity(segment.len());
    for token in segment {
        match token {
            proc_macro2::TokenTree::Literal(literal) => {
                let stream: proc_macro2::TokenStream =
                    std::iter::once(token.clone()).collect();
                match syn::parse2::<syn::LitStr>(stream) {
                    Ok(lit) => {
                        let rewritten = rewrite_implicit_placeholders(
                            resolver,
                            &lit.value(),
                            explicit_names,
                        );
                        if rewritten == lit.value() {
                            out.push(token.clone());
                        } else {
                            let mut fresh =
                                proc_macro2::Literal::string(&rewritten);
                            fresh.set_span(literal.span());
                            out.push(proc_macro2::TokenTree::Literal(fresh));
                        }
                    }
                    Err(_) => out.push(token.clone()),
                }
            }
            other => out.push(other.clone()),
        }
    }
    out.into_iter().collect()
}

fn rewrite_implicit_placeholders(
    resolver: &Resolver<'_>,
    text: &str,
    explicit_names: &[String],
) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '{' && chars.get(index + 1) == Some(&'{') {
            out.push('{');
            out.push('{');
            index += 2;
            continue;
        }
        if chars[index] != '{' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let Some(close) = chars[index + 1..]
            .iter()
            .position(|character| *character == '}')
            .map(|at| at + index + 1)
        else {
            out.push(chars[index]);
            index += 1;
            continue;
        };
        let head: String = chars[index + 1..close]
            .iter()
            .take_while(|character| **character != ':')
            .collect();
        let name = head.trim();
        let renamed = if name.is_empty()
            || explicit_names.iter().any(|explicit| explicit == name)
            || !name
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
            || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            None
        } else {
            resolver
                .lookup(name)
                .map(|binding| binding.name.clone())
                .filter(|generated| generated != name)
        };
        match renamed {
            Some(generated) => {
                out.push('{');
                out.push_str(&generated);
                out.extend(&chars[index + 1 + name.len()..=close]);
            }
            None => out.extend(&chars[index..=close]),
        }
        index = close + 1;
    }
    out
}

/// Visits the scrutinee and pattern of a `matches!` call so bindings inside
/// the macro body get the same generated names as bindings outside it.
fn rewrite_matches_arguments(
    resolver: &mut Resolver<'_>,
    mac: &mut syn::Macro,
) {
    let tokens: Vec<proc_macro2::TokenTree> =
        mac.tokens.clone().into_iter().collect();
    let Some(split) = tokens.iter().position(|token| {
        matches!(token, proc_macro2::TokenTree::Punct(punct) if punct.as_char() == ',')
    }) else {
        return;
    };
    let scrutinee: proc_macro2::TokenStream =
        tokens[..split].iter().cloned().collect();
    let pattern: proc_macro2::TokenStream =
        tokens[split + 1..].iter().cloned().collect();
    let (Ok(mut expression), Ok(mut pattern)) = (
        syn::parse2::<Expr>(scrutinee),
        syn::parse::Parser::parse2(syn::Pat::parse_multi, pattern),
    ) else {
        return;
    };
    resolver.visit_expr_mut(&mut expression);
    resolver.push();
    resolver.visit_pat_mut(&mut pattern);
    resolver.pop();
    let mut out = proc_macro2::TokenStream::new();
    out.extend(quote::ToTokens::to_token_stream(&expression));
    out.extend(std::iter::once(proc_macro2::TokenTree::Punct(
        proc_macro2::Punct::new(',', proc_macro2::Spacing::Alone),
    )));
    out.extend(quote::ToTokens::to_token_stream(&pattern));
    mac.tokens = out;
}
#[cfg(test)]
mod tests {
    use super::*;

    fn report(source: &str) -> NameReport {
        let mut file = syn::parse_file(source).expect("parse");
        crate::frontend::expand::expand_file(&mut file).expect("expand");
        let index = ItemIndex::new(std::slice::from_ref(&file));
        let mut report = NameReport::default();
        resolve_file(&mut file, &index, &mut report).expect("resolve");
        report
    }

    fn resolved_source(source: &str) -> String {
        let mut file = syn::parse_file(source).expect("parse");
        crate::frontend::expand::expand_file(&mut file).expect("expand");
        let index = ItemIndex::new(std::slice::from_ref(&file));
        let mut report = NameReport::default();
        resolve_file(&mut file, &index, &mut report).expect("resolve");
        quote::quote!(#file).to_string()
    }

    #[test]
    fn shadowed_bindings_get_different_identities() {
        let found = report(
            "fn helper(value: &str) -> &str { value } fn main() { let label = \"a\"; { let label = helper(label); let _ = label; } let _ = label; }",
        );
        let labels = found
            .bindings
            .iter()
            .filter(|binding| binding.name.starts_with("label"))
            .collect::<Vec<_>>();
        assert_eq!(labels.len(), 5, "{found:?}");
        let ids = labels
            .iter()
            .map(|binding| binding.id)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(ids.len(), 2, "{found:?}");
        assert!(found.functions.contains(&"helper".to_owned()));
    }

    #[test]
    fn unknown_lowercase_roots_fail_closed() {
        let mut file =
            syn::parse_file("fn main() { mystery(); }").expect("parse");
        let index = ItemIndex::new(std::slice::from_ref(&file));
        let mut report = NameReport::default();
        let error = resolve_file(&mut file, &index, &mut report)
            .expect_err("unknown function");
        assert!(error.message.contains("unresolved name `mystery`"));
        assert!(error.line > 0);
    }
    #[test]
    fn std_env_module_paths_resolve_in_unreachable_code() {
        report(
            "use std::env; fn run() { let _ = env::args().count(); let _ = env::args_os().count(); let _ = std::env::args().count(); } fn main() {}",
        );
    }
    #[test]
    fn std_io_error_other_paths_resolve_in_unreachable_code() {
        report(
            "use std::io; fn run() -> io::Result<String> { Err(io::Error::other(\"boom\")) } fn main() {}",
        );
        report(
            "fn run() -> std::io::Result<String> { Err(std::io::Error::other(\"boom\")) } fn main() {}",
        );
        report(
            "use std::io::Error; fn run() -> std::io::Result<String> { Err(Error::other(\"boom\")) } fn main() {}",
        );
    }

    #[test]
    fn unproven_io_error_paths_fail_closed() {
        for source in [
            "use std::io; fn main() { let _ = io::Error::bogus(\"boom\"); }",
            "fn main() { let _ = std::io::Error::bogus(\"boom\"); }",
            "use std::io; fn main() { let _ = io::Error::new(io::ErrorKind::InvalidInput, \"boom\"); }",
            "use std::io::Error; fn main() { let _ = Error::bogus(\"boom\"); }",
        ] {
            let error = resolve_error(source);
            assert!(error.message.contains("Error::"), "{source}: {error:?}");
        }
    }
    #[test]
    fn closures_keep_captured_and_parameter_bindings() {
        let found = report(
            "fn main() { let x = 1; let capture = || x; let call = |v| v + x; let _ = capture(); let _ = call(2); }",
        );
        let captured = found
            .bindings
            .iter()
            .filter(|binding| binding.name.starts_with('x'))
            .collect::<Vec<_>>();
        assert_eq!(captured.len(), 3, "{found:?}");
        assert!(
            captured.iter().all(|binding| binding.id == captured[0].id),
            "{found:?}"
        );
        let parameters = found
            .bindings
            .iter()
            .filter(|binding| binding.name.starts_with('v'))
            .collect::<Vec<_>>();
        assert_eq!(parameters.len(), 2, "{found:?}");
        assert!(
            parameters
                .iter()
                .all(|binding| binding.id == parameters[0].id),
            "{found:?}"
        );
    }

    #[test]
    fn shadowed_initializers_read_the_outer_binding() {
        let output = resolved_source(
            "fn helper(value: &str) -> &str { value } fn main() { let label = \"a\"; let label = helper(label); let _ = label; }",
        );
        assert!(output.contains("label__1 = helper (label__0)"), "{output}");
    }

    #[test]
    fn let_else_pattern_shadowing_uses_the_outer_binding_in_else() {
        let output = resolved_source(
            "fn main() { let label = \"outer\"; let Some(label) = Some(\"inner\") else { let _ = label; return; }; let _ = label; }",
        );
        assert!(output.contains("else { let _ = label__0"), "{output}");
        assert!(output.contains("let _ = label__1"), "{output}");
    }

    #[test]
    fn if_let_scopes_the_binding_to_the_then_branch() {
        let output = resolved_source(
            "fn main() { let x = Some(7); if let Some(x) = x { let _ = x; } let _ = x; }",
        );
        assert!(output.contains("if let Some (x__1) = x__0"), "{output}");
        assert!(output.contains("let _ = x__0"), "{output}");
    }

    #[test]
    fn shorthand_field_patterns_declare_a_fresh_binding() {
        let output = resolved_source(
            "struct Point { x: i32 } fn main() { let x = 1; let Point { x } = Point { x: 2 }; let _ = x; }",
        );
        assert!(output.contains("x : x__"), "{output}");
    }

    #[test]
    fn loop_bindings_stay_inside_the_loop() {
        let output = resolved_source(
            "fn main() { let x = 1; while let Some(x) = Some(2) { let _ = x; } for x in [1, 2] { let _ = x; } let _ = x; }",
        );
        assert!(output.contains("let _ = x__0 ;"), "{output}");
        assert!(output.contains("while let Some (x__"), "{output}");
        assert!(output.contains("for x__"), "{output}");
    }

    #[test]
    fn format_arguments_resolve_renamed_locals() {
        let output = resolved_source(
            "fn main() { let label = \"a\"; let label = \"b\"; let text = format!(\"{}\", label); let _ = text; }",
        );
        assert!(output.contains("format ! (\"{}\" , label__1)"), "{output}");
    }

    #[test]
    fn a_match_guard_resolves_the_arm_binding() {
        let output = resolved_source(
            "fn main() { let value = 1; match value { other if other > 0 => { let _ = other; } _ => {} } let _ = value; }",
        );
        assert!(output.contains("other__1 if other__1 > 0"), "{output}");
    }

    #[test]
    fn shadowing_bindings_never_reuse_a_reserved_generated_name() {
        let output = resolved_source(
            "fn main() { let x = 1; let x__0 = 9; let _ = x__0; let x = 2; let _ = x; }",
        );
        assert!(output.contains("let x__1 = 1"), "{output}");
        assert!(output.contains("let x__2 = 2"), "{output}");
        assert!(!output.contains("let x__1 = 2"), "{output}");
    }

    fn resolve_error(source: &str) -> Error {
        let mut file = syn::parse_file(source).expect("parse");
        crate::frontend::expand::expand_file(&mut file).expect("expand");
        let index = ItemIndex::new(std::slice::from_ref(&file));
        let mut report = NameReport::default();
        resolve_file(&mut file, &index, &mut report)
            .expect_err("resolve must fail")
    }

    fn typed(
        entry: &str,
        modules: &[crate::Module<'_>],
    ) -> Result<String, Error> {
        let text = format!(
            "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{entry}\n"
        );
        let options = crate::Options {
            handler: "handler",
            entry: "widget",
            state_key: "hello.state",
            kind: crate::EntryKind::Widget,
            strings: &["message", "name"],
            settings: &["message", "name"],
            module: "main",
            modules,
            native: crate::NativeMode::Deny,
            strict: None,
        };
        crate::frontend::compile_typed(&text, &options)
            .map(|compiled| compiled.source)
    }

    fn typed_ok(entry: &str, modules: &[crate::Module<'_>]) -> String {
        typed(entry, modules).expect("typed compile")
    }

    #[test]
    fn plain_import_from_a_deep_module_inlines_the_target() {
        let source = typed_ok(
            "mod outer { pub mod inner { pub fn label() -> &'static str { \"plain\" } } } use outer::inner::label; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(label())]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"plain\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
    }

    #[test]
    fn renamed_import_inlines_the_original_target() {
        let source = typed_ok(
            "mod other { pub fn label() -> &'static str { \"renamed\" } } use other::label as renamed_label; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(renamed_label())]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"renamed\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
    }

    #[test]
    fn glob_import_inlines_the_target() {
        let source = typed_ok(
            "mod outer { pub mod inner { pub fn label() -> &'static str { \"glob\" } } } use outer::inner::*; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(label())]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"glob\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
    }

    #[test]
    fn cyclic_glob_imports_terminate_and_resolve() {
        let source = typed_ok(
            "mod outer { pub mod a { pub use super::b::*; pub use super::home::*; } pub mod b { pub use super::a::*; } pub mod home { pub fn label() -> &'static str { \"cycle\" } } } use outer::a::*; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(label())]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"cycle\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
    }

    #[test]
    fn reexport_chain_inlines_the_original_target() {
        let source = typed_ok(
            "mod inner { pub fn label() -> &'static str { \"reexport\" } } mod mid { pub use crate::inner::label; } mod outer { pub use super::mid::label as exported; } use outer::exported; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(exported())]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"reexport\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
    }

    #[test]
    fn crate_self_and_super_paths_resolve_and_emit_the_target() {
        let body = "mod outer { pub fn suffix() -> &'static str { \"!\" } pub mod inner { pub fn other() -> &'static str { \"self-path\" } pub fn label() -> &'static str { super::suffix() } pub fn via_crate() -> &'static str { crate::outer::suffix() } pub fn via_self() -> &'static str { self::other() } } }";
        let found = report(&format!(
            "{body} fn main() {{ let _ = crate::outer::inner::label(); let _ = super_path_marker(); }} fn super_path_marker() {{}}"
        ));
        assert!(found.functions.contains(&"suffix".to_owned()), "{found:?}");
        assert!(found.functions.contains(&"label".to_owned()), "{found:?}");
        let source = typed_ok(
            &format!(
                "{body} fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ Ok(vec![Op::log(outer::inner::label()), Op::log(outer::inner::via_crate()), Op::log(outer::inner::via_self())]) }}"
            ),
            &[],
        );
        assert!(source.contains("return \"!\""), "{source}");
        assert!(source.contains("return \"self-path\""), "{source}");
        assert!(source.contains("noctalia.log(__t"), "{source}");
    }

    #[test]
    fn associated_items_on_an_aliased_type_call_the_declared_impl() {
        let source = typed_ok(
            "mod other { pub struct Widget; impl Widget { pub fn make_label() -> &'static str { \"assoc\" } pub const LABEL: &'static str = \"assoc-const\"; } } use other::Widget as W; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(W::make_label()), Op::log(W::LABEL)]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"assoc\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
        assert!(source.contains("noctalia.log(\"assoc-const\")"), "{source}");
    }

    #[test]
    fn imported_constant_expression_is_emitted_as_its_value() {
        let source = typed_ok(
            "mod outer { pub mod inner { pub const ANSWER: u32 = 40 + 2; } } use outer::inner::ANSWER as renamed_answer; fn handler(_ctx: &Context) -> Result<Vec<Op>> { let value = renamed_answer; Ok(vec![Op::log(format!(\"{}\", value))]) }",
            &[],
        );
        assert!(source.contains("noctalia.log"), "{source}");
        assert!(source.contains("42"), "{source}");
    }

    #[test]
    fn renamed_import_from_an_external_module_inlines_the_target() {
        let modules = [crate::Module {
            path: "helpers",
            source: "pub fn label() -> &'static str { \"external\" }",
        }];
        let source = typed_ok(
            "mod helpers; use crate::helpers::label as renamed_label; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(renamed_label())]) }",
            &modules,
        );
        assert!(source.contains("__t1 = \"external\""), "{source}");
        assert!(source.contains("noctalia.log(__t1)"), "{source}");
    }

    #[test]
    fn ambiguous_glob_imports_fail_closed_with_a_position() {
        let error = resolve_error(
            "mod a { pub fn shared() -> &'static str { \"a\" } } mod b { pub fn shared() -> &'static str { \"b\" } } use a::*; use b::*; fn main() { let _ = shared(); }",
        );
        assert!(error.message.contains("ambiguous"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn unknown_qualified_paths_fail_closed_with_a_position() {
        let error = resolve_error(
            "mod a { pub fn present() -> &'static str { \"a\" } } fn main() { let _ = crate::a::missing(); }",
        );
        assert!(error.message.contains("unresolved"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn prelude_vec_new_is_not_rewritten_to_a_crate_new() {
        let source = typed_ok(
            "struct Foo; impl Foo { pub fn new() -> &'static str { \"foo-new\" } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let _items: Vec<String> = Vec::new(); Ok(vec![Op::log(Foo::new())]) }",
            &[],
        );
        assert!(source.contains("__t1 = \"foo-new\""), "{source}");
        assert!(source.contains("setmetatable({},"), "{source}");
    }

    #[test]
    fn unknown_associated_item_on_a_crate_type_fails_closed() {
        let error = resolve_error(
            "struct Widget; impl Widget { pub fn present() -> &'static str { \"a\" } } fn main() { let _ = Widget::missing(); }",
        );
        assert!(error.message.contains("unresolved"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn unknown_qualified_struct_path_fails_closed() {
        let error =
            resolve_error("fn main() { let _ = foo::Widget { x: 1 }; }");
        assert!(error.message.contains("unresolved"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn nested_external_module_super_path_uses_its_parent() {
        let mut files = vec![
            syn::parse_file(
                "mod util; pub fn suffix() -> &'static str { \"nested\" } pub fn label() -> &'static str { util::value() }",
            )
            .expect("parse common"),
            syn::parse_file("pub fn suffix() -> &'static str { \"wrong\" }")
                .expect("parse other"),
            syn::parse_file("pub fn value() -> &'static str { super::suffix() }")
                .expect("parse util"),
        ];
        for file in &mut files {
            crate::frontend::expand::expand_file(file).expect("expand");
        }
        let index = ItemIndex::new(&files);
        let mut report = NameReport::default();
        resolve_file(&mut files[2], &index, &mut report)
            .expect("super resolves through the parent module");
        assert!(
            report.functions.contains(&"suffix".to_owned()),
            "{report:?}"
        );
    }

    #[test]
    fn type_alias_assoc_conflicting_with_a_local_impl_fails_closed() {
        let error = resolve_error(
            "mod other { pub struct Widget; impl Widget { pub fn make() -> &'static str { \"other\" } } } struct Widget; impl Widget { pub fn make() -> &'static str { \"local\" } } type W = other::Widget; fn main() { let _ = W::make(); }",
        );
        assert!(error.message.contains("ambiguous"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
    #[test]
    fn self_assoc_call_in_an_impl_in_another_module_emits_the_impl_function() {
        let source = typed_ok(
            "mod duration { pub struct Duration; impl Duration { pub const DAY: i64 = 86400; pub fn format(total: i64) -> &'static str { Self::days(total) } fn days(total: i64) -> &'static str { if total >= Self::DAY { \"days\" } else { \"short\" } } } } mod widget { pub fn label() -> &'static str { crate::duration::Duration::format(90000) } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(widget::label())]) }",
            &[],
        );
        assert!(source.contains("noctalia.log"), "{source}");
        assert!(source.contains("\"days\""), "{source}");
    }

    #[test]
    fn self_default_without_a_proven_default_impl_fails_closed() {
        let error = resolve_error(
            "struct Widget { label: &'static str } impl Widget { fn make() -> Self { Self::default() } } fn main() { let _ = Widget::make(); }",
        );
        assert!(
            error.message.contains("unresolved name `Self::default`"),
            "{error:?}"
        );
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn self_default_with_a_proven_default_impl_emits_the_impl_function() {
        let source = typed_ok(
            "struct Widget { label: &'static str } impl Default for Widget { fn default() -> Self { Widget { label: \"dflt\" } } } impl Widget { fn make_label() -> &'static str { Self::default().label } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(Widget::make_label())]) }",
            &[],
        );
        assert!(source.contains("\"dflt\""), "{source}");
        assert!(source.contains("noctalia.log"), "{source}");
    }

    #[test]
    fn self_default_with_a_derived_default_impl_emits_the_default_value() {
        let source = typed_ok(
            "#[derive(Default)] struct Widget { label: String } impl Widget { fn make_label() -> String { Self::default().label } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(Widget::make_label())]) }",
            &[],
        );
        assert!(source.contains("label = \"\""), "{source}");
    }

    #[test]
    fn self_assoc_inside_a_trait_impl_emits_the_impl_function() {
        let source = typed_ok(
            "trait Label { fn label() -> &'static str; fn shout() -> &'static str; } struct Widget; impl Label for Widget { fn label() -> &'static str { \"trait-label\" } fn shout() -> &'static str { Self::label() } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(Widget::shout())]) }",
            &[],
        );
        assert!(source.contains("\"trait-label\""), "{source}");
        assert!(source.contains("noctalia.log"), "{source}");
    }

    #[test]
    fn self_assoc_in_a_qualified_impl_header_emits_the_qualified_impl_function()
    {
        let source = typed_ok(
            "mod other { pub struct Duration; impl Duration { pub fn label() -> &'static str { \"other-label\" } } } mod here { impl crate::other::Duration { pub fn make() -> &'static str { Self::label() } } } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(other::Duration::make())]) }",
            &[],
        );
        assert!(source.contains("\"other-label\""), "{source}");
        assert!(source.contains("noctalia.log"), "{source}");
    }

    #[test]
    fn self_assoc_shadowed_by_a_local_type_fails_closed_as_ambiguous() {
        let error = resolve_error(
            "mod a { pub struct Duration; impl Duration { pub fn label() -> &'static str { \"a-label\" } } } mod b { pub struct Duration; impl Duration { pub fn label() -> &'static str { \"b-label\" } } } mod c { pub struct Duration; impl Duration { pub fn label() -> &'static str { \"c-label\" } } impl crate::b::Duration { pub fn make() -> &'static str { Self::label() } } } fn main() { let _ = b::Duration::make(); }",
        );
        assert!(
            error.message.contains("ambiguous name `Self::label`"),
            "{error:?}"
        );
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn self_assoc_outside_an_impl_fails_closed() {
        let error = resolve_error(
            "struct Widget; impl Widget { pub fn present() -> &'static str { \"a\" } } fn main() { let _ = Self::present(); }",
        );
        assert!(
            error.message.contains("unresolved name `Self::present`"),
            "{error:?}"
        );
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn self_trait_method_without_an_impl_for_the_type_fails_closed() {
        let error = resolve_error(
            "trait Greet { fn greet() -> &'static str; } struct Widget; impl Widget { fn make() -> &'static str { Self::greet() } } fn main() { let _ = Widget::make(); }",
        );
        assert!(
            error.message.contains("unresolved name `Self::greet`"),
            "{error:?}"
        );
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
    fn typed_parse(entry: &str) -> String {
        let source = typed_ok(entry, &[]);
        let parsed = crate::luau_ast::parse_script(&source, "main.luau");
        assert!(!parsed.opaque, "emitted Luau does not parse: {source}");
        source
    }

    #[test]
    fn drop_releases_the_guard_and_the_next_lock_runs() {
        let source = typed_parse(
            "use std::sync::Mutex; static STATE: Mutex<i64> = Mutex::new(0); fn handler(_ctx: &Context) -> Result<Vec<Op>> { *STATE.lock().unwrap() = 1; let state = STATE.lock().unwrap(); let value = *state; drop(state); let state = STATE.lock().unwrap(); Ok(vec![Op::log(format!(\"{}\", *state + value))]) }",
        );
        assert!(source.contains("noctalia.log"), "{source}");
    }

    #[test]
    fn a_user_drop_wins_over_the_prelude_drop() {
        let source = typed_parse(
            "fn drop<T>(value: T) -> T { value } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let value = drop(41); Ok(vec![Op::log(format!(\"{}\", value))]) }",
        );
        assert!(source.contains("41"), "{source}");
    }

    #[test]
    fn drop_as_a_value_fails_closed() {
        let error = typed(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let f = drop; let _ = f; Ok(Vec::new()) }",
            &[],
        )
        .expect_err("prelude drop is call-only");
        assert!(
            error.message.contains("unresolved name `drop`"),
            "{error:?}"
        );
    }

    #[test]
    fn drop_as_a_value_does_not_fall_back_to_an_unimported_sibling() {
        let error = resolve_error(
            "mod other { pub fn drop(value: i64) -> i64 { value } } fn main() { let f = drop; let _ = f; }",
        );
        assert!(
            error.message.contains("unresolved name `drop`"),
            "{error:?}"
        );
    }

    #[test]
    fn parenthesized_drop_call_is_call_position() {
        report("fn main() { let state = 1; (drop)(state); }");
    }

    #[test]
    fn glob_imported_drop_stays_rejected() {
        let error = typed(
            "mod other { pub fn drop(value: i64) -> i64 { value } } use other::*; fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(format!(\"{}\", drop(1)))]) }",
            &[],
        )
        .expect_err("glob-imported drop");
        assert!(error.message.contains("drop"), "{error:?}");
    }

    #[test]
    fn named_imported_drop_resolves_before_the_prelude_drop() {
        let found = report(
            "mod other { pub fn drop(value: i64) -> i64 { value } } use other::drop; fn main() { let value = drop(41); let _ = value; }",
        );
        assert!(found.functions.contains(&"drop".to_owned()), "{found:?}");
    }

    #[test]
    fn float_array_and_concat_consts_compile_through_typed() {
        let source = typed_parse(
            "const FACTOR: f64 = 1.5; const TABLE: [f64; 2] = [0.5, -1.5]; const LABEL: &str = concat!(\"a\", 'b'); fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(format!(\"{} {} {}\", FACTOR, TABLE[1], LABEL))]) }",
        );
        assert!(source.contains("1.5"), "{source}");
        assert!(source.contains("-1.5"), "{source}");
        assert!(source.contains("\"ab\""), "{source}");
    }
    #[test]
    fn struct_rest_default_with_a_derived_default_emits_the_default_value() {
        let source = typed_parse(
            "#[derive(Default)] struct Widget { label: String, count: u32 } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let widget = Widget { label: \"hi\".to_string(), ..Default::default() }; Ok(vec![Op::log(format!(\"{}:{}\", widget.label, widget.count))]) }",
        );
        assert!(source.contains("hi"), "{source}");
    }

    #[test]
    fn struct_rest_default_without_a_default_impl_fails_closed() {
        let error = resolve_error(
            "struct Widget { label: String } fn main() { let _ = Widget { label: \"x\".to_string(), ..Default::default() }; }",
        );
        assert!(error.message.contains("Default::default"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn annotated_default_with_a_proven_std_impl_emits_the_default_value() {
        let source = typed_parse(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let value: String = Default::default(); let count: u32 = Default::default(); Ok(vec![Op::log(format!(\"{}:{}\", value, count))]) }",
        );
        assert!(source.contains("noctalia.log"), "{source}");
    }

    #[test]
    fn a_bounded_type_parameter_default_resolves_at_its_specialization() {
        let source = typed_parse(
            "fn locked<T: Default>(value: T) -> T { let _ = T::default(); value } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let label = locked(\"hi\".to_string()); Ok(vec![Op::log(label)]) }",
        );
        assert!(source.contains("hi"), "{source}");
    }

    #[test]
    fn a_bounded_type_parameter_default_without_a_proven_impl_fails_closed() {
        let error = typed(
            "struct Widget { label: String } fn locked<T: Default>(value: T) -> T { let _ = T::default(); value } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let widget = Widget { label: \"hi\".to_string() }; let _ = locked(widget); Ok(Vec::new()) }",
            &[],
        )
        .expect_err("unproven concrete type");
        assert!(error.message.contains("Default"), "{error:?}");
    }

    #[test]
    fn a_type_default_without_a_proven_impl_fails_closed() {
        let error = resolve_error(
            "struct Widget { label: String } fn main() { let _ = Widget::default(); }",
        );
        assert!(error.message.contains("Widget::default"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn qualified_clone_call_with_a_derived_clone_impl_emits_the_clone() {
        let source = typed_parse(
            "#[derive(Clone)] struct Widget { label: String } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let widget = Widget { label: \"hi\".to_string() }; let copy = Clone::clone(&widget); Ok(vec![Op::log(copy.label)]) }",
        );
        assert!(source.contains("hi"), "{source}");
    }
    #[test]
    fn a_concrete_clone_head_with_a_derived_impl_resolves() {
        let output = resolved_source(
            "#[derive(Clone)] struct Widget { label: String } fn main() { let widget = Widget { label: String::new() }; let _ = Widget::clone(&widget); }",
        );
        assert!(output.contains("Widget :: clone"), "{output}");
    }

    #[test]
    fn a_concrete_clone_head_without_an_impl_fails_closed() {
        let error = resolve_error(
            "struct Widget { label: String } fn main() { let widget = Widget { label: String::new() }; let _ = Widget::clone(&widget); }",
        );
        assert!(error.message.contains("Widget::clone"), "{error:?}");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }

    #[test]
    fn self_to_string_with_a_display_impl_resolves() {
        report(
            "struct W; impl core::fmt::Display for W { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { Ok(()) } } impl W { fn make() -> String { Self::to_string(&W) } } fn main() { let _ = W::make(); }",
        );
    }

    #[test]
    fn qualified_clone_call_without_a_proven_impl_fails_closed() {
        let error = typed(
            "struct Widget { label: String } fn handler(_ctx: &Context) -> Result<Vec<Op>> { let widget = Widget { label: \"hi\".to_string() }; let _ = Clone::clone(&widget); Ok(Vec::new()) }",
            &[],
        )
        .expect_err("unproven clone impl");
        assert!(error.message.contains("Clone::clone"), "{error:?}");
    }

    #[test]
    fn map_with_to_owned_of_a_str_element_emits_the_string() {
        let source = typed_parse(
            "fn handler(ctx: &Context) -> Result<Vec<Op>> { let label = ctx.config_str(\"message\").and_then(|value| value.as_str().map(ToOwned::to_owned)); Ok(vec![Op::log(label.unwrap_or_default())]) }",
        );
        assert!(source.contains("noctalia.log"), "{source}");
    }

    #[test]
    fn same_name_helpers_in_different_files_compile_through_typed() {
        let modules = [crate::Module {
            path: "helpers",
            source: "pub fn state() -> &'static str { \"helper-state\" } pub fn label() -> &'static str { state() }",
        }];
        let source = typed_ok(
            "mod helpers; fn state() -> &'static str { \"main-state\" } fn handler(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::log(format!(\"{}:{}\", state(), helpers::label()))]) }",
            &modules,
        );
        assert!(source.contains("main-state"), "{source}");
        assert!(source.contains("helper-state"), "{source}");
    }
}
