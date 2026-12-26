use super::*;

impl ItemIndex {
    pub(crate) fn new(files: &[File]) -> Self {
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

    pub(crate) fn build_unit(
        &mut self,
        items: &[Item],
        parent: Option<usize>,
    ) -> usize {
        let id = self.units.len();
        self.units.push(Unit {
            parent,
            ..Unit::default()
        });
        for item in items {
            if super::super::item_cfg_test_disabled(item) {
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
                        if super::super::cfg_test_disabled(attrs) {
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
                if !super::super::item_cfg_test_disabled(item) {
                    heads.visit_item(item);
                }
            }
            self.units[id].module_refs = heads.refs;
        }
        id
    }

    pub(crate) fn collect_use(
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

    pub(crate) fn assign(&mut self, unit: usize, pool: &mut Vec<usize>) {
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

    pub(crate) fn assign_score(
        &self,
        unit: usize,
        name: &str,
        candidate: usize,
    ) -> usize {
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

    pub(crate) fn valid(&self, unit: usize) -> bool {
        unit < self.units.len()
    }

    pub(crate) fn file_unit_for(&self, file: &File) -> Option<usize> {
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

    pub(crate) fn child_of(&self, unit: usize, name: &str) -> Option<usize> {
        self.valid(unit)
            .then(|| self.units[unit].children.get(name).copied())
            .flatten()
    }

    pub(crate) fn declares_type(&self, name: &str) -> bool {
        self.units.iter().any(|unit| unit.types.contains_key(name))
    }

    /// True only when a derive, an explicit trait impl, or a known std impl
    /// proves `trait_name` for the type `type_name` names from `from`.
    pub(crate) fn proven_trait(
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
        super::super::support::std_proven(&declared, trait_name)
            || super::super::support::std_proven(type_name, trait_name)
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

    pub(crate) fn imports_name(&self, unit: usize, name: &str) -> bool {
        self.valid(unit) && self.units[unit].imports.contains_key(name)
    }
    pub(crate) fn imports_std_env(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["std", "env"])
    }
    pub(crate) fn imports_std_env_var_os(
        &self,
        unit: usize,
        name: &str,
    ) -> bool {
        self.imports_std_path(unit, name, &["std", "env", "var_os"])
    }
    pub(crate) fn imports_std_str_from_utf8(
        &self,
        unit: usize,
        name: &str,
    ) -> bool {
        self.imports_std_path(unit, name, &["std", "str", "from_utf8"])
            || self.imports_std_path(unit, name, &["core", "str", "from_utf8"])
    }
    pub(crate) fn imports_memchr(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["memchr", "memchr"])
    }
    pub(crate) fn imports_memchr_crate(&self, unit: usize, name: &str) -> bool {
        self.imports_std_path(unit, name, &["memchr"])
    }
    /// Proven `memchr` byte-search shapes. `Some(true)` is the one
    /// function the corpus uses, `Some(false)` is a `memchr` crate shape
    /// with no proof, and `None` is not a `memchr` path at all. Consulted
    /// only after local resolution fails, so a crate module named
    /// `memchr` keeps winning over the extern crate.
    pub(crate) fn memchr_path(
        &self,
        unit: usize,
        segments: &[String],
    ) -> Option<bool> {
        let first = segments.first()?;
        if first != "memchr" && !self.imports_memchr_crate(unit, first) {
            return None;
        }
        Some(segments.len() == 2 && segments[1] == "memchr")
    }
    pub(crate) fn imports_std_path(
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
    pub(crate) fn glob_only(&self, unit: usize, name: &str) -> bool {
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
    pub(crate) fn io_error_ctor(
        &self,
        unit: usize,
        segments: &[String],
    ) -> Option<bool> {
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

    pub(crate) fn resolve_path(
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

    pub(crate) fn resolve_from(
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

    pub(crate) fn resolve_name(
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

    pub(crate) fn resolve_module_path(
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

    pub(crate) fn resolve_module_from(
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

    pub(crate) fn find_module_alias(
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

    pub(crate) fn type_binding(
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

    pub(crate) fn assoc_target(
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

    pub(crate) fn global_unique(
        &self,
        name: &str,
    ) -> Result<Option<Target>, ()> {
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

impl Resolver<'_> {
    pub(crate) fn push(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    pub(crate) fn pop(&mut self) {
        self.scopes.pop();
    }

    pub(crate) fn declare(&mut self, ident: &mut syn::Ident) {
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

    pub(crate) fn lookup(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    // "plugin" is generated by the build crate and pulled in with
    // include!(generated.rs), which syn never expands.
    pub(crate) fn known_external(&self, name: &str) -> bool {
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

    pub(crate) fn fail(&mut self, span: proc_macro2::Span, message: String) {
        self.error.get_or_insert(Error::at(span, message));
    }

    pub(crate) fn note(&mut self, target: &Target) {
        if target.kind == TargetKind::Function {
            self.report.functions.push(target.declared.clone());
        }
    }

    pub(crate) fn segments_of(path: &syn::Path) -> Vec<String> {
        path.segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect()
    }

    pub(crate) fn rename_segment(
        path: &mut syn::Path,
        index: usize,
        declared: &str,
    ) {
        if let Some(segment) = path.segments.get_mut(index)
            && segment.ident != declared
        {
            let span = segment.ident.span();
            segment.ident = syn::Ident::new(declared, span);
        }
    }

    pub(crate) fn resolve_self(
        &mut self,
        path: &mut syn::Path,
        span: proc_macro2::Span,
    ) {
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
    pub(crate) fn resolve_struct_path(&mut self, path: &mut syn::Path) {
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
    pub(crate) fn push_generic_bounds(
        &mut self,
        generics: &syn::Generics,
    ) -> usize {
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

    pub(crate) fn function(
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
