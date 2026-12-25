use super::*;

fn lowered(text: &str) -> (LoweringReport, String) {
    let mut file = syn::parse_file(text).expect("parse");
    let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
    let traits = Traits::new(std::slice::from_ref(&file));
    let report =
        lower(std::slice::from_mut(&mut file), &env, &traits).expect("lower");
    (report, quote::quote!(#file).to_string())
}

fn lowered_err(text: &str) -> crate::Error {
    let mut file = syn::parse_file(text).expect("parse");
    let env = ConstEnv::new(std::slice::from_ref(&file)).expect("env");
    let traits = Traits::new(std::slice::from_ref(&file));
    lower(std::slice::from_mut(&mut file), &env, &traits)
        .expect_err("lower fails")
}
#[test]
fn specializes_a_generic_call_from_its_argument() {
    let (report, source) = lowered(
        "fn twice<T: Clone>(value: T) -> (T, T) { (value.clone(), value) } fn main() { let a = twice(1i32); let _ = a; }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("__mono_twice_1"), "{source}");
}

#[test]
fn dispatches_a_trait_method_by_receiver_type() {
    let (report, source) = lowered(
        "trait Label { fn label(&self) -> &'static str; } struct A; struct B; impl Label for A { fn label(&self) -> &'static str { \"a\" } } impl Label for B { fn label(&self) -> &'static str { \"b\" } } fn main() { let a = A; let b = B; let _ = a.label(); let _ = b.label(); }",
    );
    assert_eq!(report.dispatches.len(), 2, "{report:?}");
    assert!(source.contains("let __self_0 = a ; \"a\""), "{source}");
    assert!(source.contains("let __self_1 = b ; \"b\""), "{source}");
}
#[test]
fn binds_trait_method_arguments_in_the_inlined_body() {
    let (_, source) = lowered(
        "trait Add { fn add(&self, b: i32) -> i32; } struct A; impl Add for A { fn add(&self, b: i32) -> i32 { b + 1 } } fn main() { let a = A; let _ = a.add(2); }",
    );
    assert!(source.contains("__self_0_arg_0 = 2"), "{source}");
    assert!(source.contains("let b = __self_0_arg_0"), "{source}");
    assert!(source.contains("b + 1"), "{source}");
}

#[test]
fn rejects_differing_duplicate_generic_function_names_in_one_file() {
    let mut files = vec![syn::parse_file(
            "fn wrap<T>(value: T) -> T { value } fn wrap<T>(value: T) -> T { let _ = value; value }",
        )
        .expect("one file")];
    let env = ConstEnv::new(&files).expect("env");
    let traits = Traits::new(&files);
    let error = lower(&mut files, &env, &traits).expect_err("duplicate");
    assert!(error.message.contains("more than once"), "{error:?}");
}

#[test]
fn specializes_a_call_with_an_explicit_const_argument() {
    let (report, source) = lowered(
        "fn size<const N: usize>() -> usize { N } fn main() { let _ = size::<3>(); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("__mono_size_1 ()"), "{source}");
}

#[test]
fn keeps_an_ordinary_method_when_a_trait_shares_its_name() {
    let (report, _source) = lowered(
        "trait Trim { fn trim(&self) -> &str; } fn main() { let _ = \" x \".trim(); }",
    );
    assert!(report.dispatches.is_empty(), "{report:?}");
}

#[test]
fn receiver_bindings_do_not_capture_caller_locals() {
    let (_, source) = lowered(
        "trait Add { fn add(&self, b: i32) -> i32; } struct A; impl Add for A { fn add(&self, b: i32) -> i32 { b } } fn main() { let __self_0 = 2; let a = A; let _ = a.add(__self_0); }",
    );
    assert!(source.contains("__self_1"), "{source}");
}

#[test]
fn a_recursive_instance_is_generated_once() {
    let (report, _source) = lowered(
        "fn step<T>(value: T) -> i32 { if true { 0 } else { step(1i32) } } fn main() { let _ = step(2i32); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
}

#[test]
fn a_trait_name_on_an_unimplemented_type_fails_closed() {
    let error = lowered_err(
        "trait Len { fn len(&self) -> usize; } struct A; fn main() { let a = A; let _ = a.len(); }",
    );
    assert!(error.message.contains("no impl of `len`"), "{error:?}");
}

#[test]
fn const_parameters_substitute_inside_macro_arguments() {
    let (_, source) = lowered(
        "fn pick<const N: usize>() -> Vec<usize> { vec![N] } fn main() { let _ = pick::<3>(); }",
    );
    assert!(source.contains("vec ! [3]"), "{source}");
}

#[test]
fn self_is_replaced_inside_macro_arguments() {
    let (_, source) = lowered(
        "trait Show { fn show(&self) -> String; } struct A { name: String } impl Show for A { fn show(&self) -> String { format!(\"{}\", self.name) } } fn main() { let a = A { name: String::new() }; let _ = a.show(); }",
    );
    assert!(
        source
            .contains("let __self_0 = a ; format ! (\"{}\" , __self_0 . name)"),
        "{source}"
    );
}

#[test]
fn infers_a_generic_parameter_through_a_reference() {
    let (report, source) = lowered(
        "fn id<T>(value: &T) -> &T { value } fn main() { let a = 1i32; let _ = id(&a); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("__mono_id_1"), "{source}");
}
#[test]
fn keeps_identical_generic_definitions_per_file() {
    let mut files = vec![
            syn::parse_file(
                "fn wrap<T>(value: T) -> T { value } fn main() { let _ = wrap(1i32); }",
            )
            .expect("first"),
            syn::parse_file("fn wrap<T>(value: T) -> T { value }").expect("second"),
        ];
    let env = ConstEnv::new(&files).expect("env");
    let traits = Traits::new(&files);
    let report = lower(&mut files, &env, &traits).expect("lower");
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    let source = files
        .iter()
        .map(|file| quote::quote!(#file).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(source.matches("fn wrap < T >").count(), 2, "{source}");
    assert!(source.contains("__mono_wrap_1"), "{source}");
}
#[test]
fn specializes_a_type_parameter_nested_in_a_container() {
    let (report, source) = lowered(
        "fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let a: Vec<i32> = Vec::new(); let _ = head(a); let b: Vec<String> = Vec::new(); let _ = head(b); }",
    );
    assert_eq!(report.specializations.len(), 2, "{report:?}");
    assert!(source.contains("__mono_head_1"), "{source}");
    assert!(source.contains("__mono_head_2"), "{source}");
    assert!(source.contains("Vec < i32 >"), "{source}");
    assert!(source.contains("Vec < String >"), "{source}");
}
#[test]
fn infers_a_const_parameter_from_an_array_argument() {
    let (report, source) = lowered(
        "fn total<const N: usize>(values: &[i32; N]) -> usize { N } fn main() { let _ = total(&[1i32, 2, 3]); let b: [i32; 2] = [1, 2]; let _ = total(&b); }",
    );
    assert_eq!(report.specializations.len(), 2, "{report:?}");
    assert!(source.contains("[i32 ; 3]"), "{source}");
    assert!(source.contains("[i32 ; 2]"), "{source}");
    assert!(source.contains("-> usize { 3 }"), "{source}");
    assert!(source.contains("-> usize { 2 }"), "{source}");
}
#[test]
fn uses_a_declared_default_for_an_omitted_parameter() {
    let (report, source) = lowered(
        "fn make<T = i32>() -> usize { 1 } fn size<const N: usize = 4>() -> usize { N } fn main() { let _ = make(); let _ = size(); }",
    );
    assert_eq!(report.specializations.len(), 2, "{report:?}");
    assert!(source.contains("__mono_make_1"), "{source}");
    assert!(source.contains("-> usize { 4 }"), "{source}");
}
#[test]
fn still_rejects_a_type_parameter_no_call_site_proves() {
    let error = lowered_err(
        "fn make<T>() -> usize { 1 } fn main() { let _ = make(); }",
    );
    assert!(
        error.message.contains("cannot prove type parameter `T`"),
        "{error:?}"
    );
    assert!(error.line > 0, "{error:?}");
}
#[test]
fn still_rejects_a_const_parameter_no_call_site_proves() {
    let error = lowered_err(
        "fn size<const N: usize>() -> usize { N } fn main() { let _ = size(); }",
    );
    assert!(error.message.contains("const parameter `N`"), "{error:?}");
    assert!(error.line > 0, "{error:?}");
}
#[test]
fn shadowed_locals_specialize_by_their_current_binding() {
    let (report, source) = lowered(
        "fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let v: Vec<i32> = Vec::new(); let _ = head(v); let v: Vec<String> = Vec::new(); let _ = head(v); }",
    );
    assert_eq!(report.specializations.len(), 2, "{report:?}");
    assert!(source.contains("Vec < i32 >"), "{source}");
    assert!(source.contains("Vec < String >"), "{source}");
}
#[test]
fn a_generic_clone_call_lowers_through_its_specialization() {
    let (report, source) = lowered(
        "fn dup<T: Clone>(v: &T) -> usize { let _ = Clone::clone(v); 1 } fn main() { let _ = dup(&1i32); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("__mono_dup_1"), "{source}");
    assert!(source.contains("v . clone ()"), "{source}");
}

#[test]
fn a_generic_clone_call_without_a_proven_impl_fails_closed() {
    let error = lowered_err(
        "struct W; fn dup<T: Clone>(v: &T) -> usize { let _ = Clone::clone(v); 1 } fn main() { let w = W; let _ = dup(&w); }",
    );
    assert!(error.message.contains("Clone"), "{error:?}");
    assert!(error.line > 0, "{error:?}");
}

#[test]
fn a_generic_fn_value_clone_lowers_through_its_specialization() {
    let (report, source) = lowered(
        "fn first<T>(values: &Vec<T>) -> usize { values.iter().map(Clone::clone).count() } fn main() { let _ = first(&vec![1i32]); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("__trait_value"), "{source}");
}

#[test]
fn a_derived_clone_element_map_lowers_from_an_annotation() {
    let (_, source) = lowered(
        "#[derive(Clone)] struct Widget { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; let _ = widgets.iter().map(Clone::clone).count(); }",
    );
    assert!(source.contains("__trait_value"), "{source}");
}

#[test]
fn a_display_impl_proves_to_string() {
    let (_, source) = lowered(
        "struct W; impl core::fmt::Display for W { fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { Ok(()) } } fn main() { let w = W; let _ = ToString::to_string(&w); }",
    );
    assert!(source.contains("to_string"), "{source}");
}
#[test]
fn a_map_or_else_fallback_does_not_hide_a_custom_element() {
    let (_, source) = lowered(
        "#[derive(Clone)] struct Widget { label: String } fn main() { let maybe: Option<Widget> = Some(Widget { label: String::new() }); let _ = maybe.map_or_else(|| Widget { label: \"d\".to_string() }, Clone::clone); }",
    );
    assert!(source.contains("__trait_value"), "{source}");
}

#[test]
fn a_vec_get_element_map_lowers() {
    let (_, source) = lowered(
        "#[derive(Clone)] struct Widget { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; let _ = widgets.get(0).map(Clone::clone); }",
    );
    assert!(source.contains("__trait_value"), "{source}");
}

#[test]
fn an_iter_cloned_element_map_lowers() {
    let (_, source) = lowered(
        "#[derive(Clone)] struct Widget { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; let _ = widgets.iter().cloned().map(Clone::clone).count(); }",
    );
    assert!(source.contains("__trait_value"), "{source}");
}

#[test]
fn a_shadowed_annotation_does_not_prove_the_outer_element() {
    let error = lowered_err(
        "#[derive(Clone)] struct Widget { label: String } struct NoClone { label: String } fn main() { let widgets: Vec<Widget> = vec![Widget { label: String::new() }]; { let widgets: Vec<NoClone> = vec![NoClone { label: String::new() }]; let _ = widgets.iter().map(Clone::clone).count(); } }",
    );
    assert!(error.message.contains("Clone::clone"), "{error:?}");
    assert!(error.line > 0, "{error:?}");
}
#[test]
fn a_default_does_not_cover_an_unproven_argument() {
    let error = lowered_err(
        "struct Wrapper<T> { value: T } fn pick<T = i32>(wrapper: Wrapper<T>) -> usize { 1 } fn main() { let w: Wrapper<String> = Wrapper { value: String::new() }; let _ = pick(w.value); }",
    );
    assert!(error.message.contains("cannot prove"), "{error:?}");
}
#[test]
fn to_owned_proves_string_not_str() {
    let (report, source) = lowered(
        "fn take<T>(value: T) -> usize { 1 } fn main() { let _ = take(\"x\".to_owned()); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("(value : String)"), "{source}");
}
#[test]
fn an_explicit_type_wins_over_conflicting_inferred_arguments() {
    let (report, source) = lowered(
        "fn pick<T>(a: T, b: T) -> usize { 1 } fn main() { let _ = pick::<i64>(1, 2i64); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("(a : i64 , b : i64)"), "{source}");
}
#[test]
fn a_chained_generic_call_proves_the_outer_specialization() {
    let (report, source) = lowered(
        "fn wrap<T>(value: T) -> T { value } fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let _ = head(vec![wrap(1i32)]); }",
    );
    assert_eq!(report.specializations.len(), 2, "{report:?}");
    assert!(source.contains("__mono_wrap_1"), "{source}");
    assert!(source.contains("Vec < i32 >"), "{source}");
}
#[test]
fn a_shadowed_unproven_binding_stays_fail_closed() {
    let error = lowered_err(
        "fn take<T>(value: T) -> usize { 1 } fn main() { let x: i32 = 1; let x = unknown_call(); let _ = take(x); let x: String = String::new(); let _ = x; }",
    );
    assert!(
        error.message.contains("cannot prove type parameter `T`"),
        "{error:?}"
    );
}
#[test]
fn a_match_binder_does_not_inherit_the_outer_binding() {
    let error = lowered_err(
        "fn head<T>(values: Vec<T>) -> usize { values.len() } fn main() { let v: Vec<String> = Vec::new(); let _ = match Some(1i32) { Some(v) => head(v), None => 0 }; }",
    );
    assert!(error.message.contains("cannot prove"), "{error:?}");
}
#[test]
fn an_uppercase_binder_does_not_prove_its_name_as_a_type() {
    let error = lowered_err(
        "fn take<T>(value: T) -> usize { 1 } fn main() { let Value: String = String::new(); let _ = match Some(1i32) { Some(Value) => take(Value), None => 0 }; let _ = Value; }",
    );
    assert!(error.message.contains("cannot prove"), "{error:?}");
}
#[test]
fn an_intermediate_let_does_not_launder_a_blocked_binder() {
    let error = lowered_err(
        "fn take<T>(value: T) -> usize { 1 } fn main() { let Value: String = String::new(); let _ = match Some(1i32) { Some(Value) => { let z = Value; take(z) }, None => 0 }; let _ = Value; }",
    );
    assert!(error.message.contains("cannot prove"), "{error:?}");
}
#[test]
fn specializes_a_lock_from_a_static_mutex_type() {
    let (report, source) = lowered(
        "struct State; static STATE: Mutex<State> = Mutex::new(State); fn lock<T>(mutex: &Mutex<T>) -> usize { 1 } fn main() { let _ = lock(&STATE); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("__mono_lock_1"), "{source}");
    assert!(source.contains("Mutex < State >"), "{source}");
}

#[test]
fn specializes_a_lock_from_a_get_or_init_argument() {
    let (report, source) = lowered(
        "struct State; static SLOT: OnceLock<Mutex<State>> = OnceLock::new(); fn lock<T>(mutex: &Mutex<T>) -> usize { 1 } fn main() { let _ = lock(SLOT.get_or_init(|| Mutex::new(State))); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("Mutex < State >"), "{source}");
}

#[test]
fn specializes_a_lock_from_a_struct_field() {
    let (report, source) = lowered(
        "struct Holder { history: Mutex<i32> } fn lock<T>(mutex: &Mutex<T>) -> usize { 1 } fn main() { let holder = Holder { history: Mutex::new(1) }; let _ = lock(&holder.history); }",
    );
    assert_eq!(report.specializations.len(), 1, "{report:?}");
    assert!(source.contains("(mutex : & Mutex < i32 >)"), "{source}");
}

#[test]
fn differing_duplicates_in_different_files_each_specialize_in_their_file() {
    let mut files = vec![
            syn::parse_file(
                "fn wrap<T>(value: T) -> T { value } fn main() { let _ = wrap(1i32); }",
            )
            .expect("first"),
            syn::parse_file(
                "fn wrap<T>(value: T) -> T { let _ = value; value } fn other() { let _ = wrap(\"x\"); }",
            )
            .expect("second"),
        ];
    let env = ConstEnv::new(&files).expect("env");
    let traits = Traits::new(&files);
    let report = lower(&mut files, &env, &traits).expect("lower");
    assert_eq!(report.specializations.len(), 2, "{report:?}");
}

#[test]
fn differing_duplicates_in_one_file_stay_rejected() {
    let error = lowered_err(
        "fn state() -> i32 { 1 } fn state() -> i32 { 2 } fn main() { let _ = state(); }",
    );
    assert!(error.message.contains("more than once"), "{error:?}");
}
#[test]
fn a_map_iter_element_map_fails_closed() {
    let error = lowered_err(
        "struct NoClone { label: String } fn main() { let entries: HashMap<String, NoClone> = HashMap::new(); let _ = entries.iter().map(Clone::clone).count(); }",
    );
    assert!(error.message.contains("Clone::clone"), "{error:?}");
    assert!(error.line > 0, "{error:?}");
}
