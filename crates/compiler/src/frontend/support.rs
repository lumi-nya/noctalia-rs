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

pub(super) fn pattern_name(pattern: &syn::Pat) -> Option<String> {
    match pattern {
        syn::Pat::Ident(ident) => Some(ident.ident.to_string()),
        _ => None,
    }
}

const INT_TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64",
    "u128", "usize",
];

/// Std trait impls the frontend can name without guessing. A class outside
/// this table needs an explicit impl or a derive in the crate.
pub(super) fn std_proven(class: &str, trait_name: &str) -> bool {
    let primitive = INT_TYPES.contains(&class)
        || matches!(class, "bool" | "char" | "f32" | "f64");
    match trait_name {
        "Default" => {
            primitive
                || matches!(
                    class,
                    "String"
                        | "Vec"
                        | "VecDeque"
                        | "Option"
                        | "Box"
                        | "HashMap"
                        | "HashSet"
                        | "BTreeMap"
                        | "BTreeSet"
                        | "PathBuf"
                        | "OsString"
                        | "CString"
                        | "Cow"
                        | "Rc"
                        | "Arc"
                        | "Value"
                        | "Ordering"
                        | "SystemTime"
                        | "Duration"
                )
        }
        "Clone" => {
            primitive
                || matches!(
                    class,
                    "str"
                        | "String"
                        | "Vec"
                        | "VecDeque"
                        | "Option"
                        | "Box"
                        | "HashMap"
                        | "HashSet"
                        | "BTreeMap"
                        | "BTreeSet"
                        | "PathBuf"
                        | "Path"
                        | "OsString"
                        | "OsStr"
                        | "CString"
                        | "Cow"
                        | "Rc"
                        | "Arc"
                        | "Value"
                        | "Ordering"
                        | "Duration"
                        | "SystemTime"
                )
        }
        "ToOwned" => {
            primitive
                || matches!(
                    class,
                    "str"
                        | "String"
                        | "Vec"
                        | "VecDeque"
                        | "Option"
                        | "Box"
                        | "Path"
                        | "PathBuf"
                        | "OsStr"
                        | "OsString"
                        | "Value"
                )
        }
        "ToString" | "Display" => {
            primitive
                || matches!(
                    class,
                    "str"
                        | "String"
                        | "Path"
                        | "PathBuf"
                        | "OsString"
                        | "Value"
                        | "Ordering"
                )
        }
        _ => false,
    }
}
