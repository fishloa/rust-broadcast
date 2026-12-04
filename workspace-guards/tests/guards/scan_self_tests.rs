//! Self-tests for the shared lexer (`workspace_guards::scan`): the one rule
//! every guard family relies on, so the predicate that decides what is test
//! code is pinned here once.

use workspace_guards::scan::{
    non_test_source, test_only_attribute, test_starting_attribute, without_attributed_items,
};

const PLAIN: &str = "#[cfg(test)]";
const ALL_TEST: &str = "#[cfg(all(test))]";
const ALL_TEST_UNIX: &str = "#[cfg(all(test, unix))]";
const ALL_NESTED: &str = "#[cfg(all(test, all(unix, test)))]";

#[test]
fn test_only_attributes_are_recognised() {
    assert!(test_only_attribute(PLAIN), "{PLAIN}");
    assert!(test_only_attribute(ALL_TEST), "{ALL_TEST}");
    assert!(test_only_attribute(ALL_TEST_UNIX), "{ALL_TEST_UNIX}");
    assert!(test_only_attribute(ALL_NESTED), "{ALL_NESTED}");
}

#[test]
fn a_condition_that_also_builds_outside_test_is_not_test_only() {
    assert!(!test_only_attribute("#[cfg(any(test, feature = \"x\"))]"));
    assert!(!test_only_attribute("#[cfg(any(test))]"));
    assert!(!test_only_attribute("#[cfg(all(test, feature = \"x\"))]"));
    assert!(!test_only_attribute("#[cfg(all(test, not(unix)))]"));
    assert!(!test_only_attribute("#[cfg(not(test))]"));
    assert!(!test_only_attribute("#[cfg(feature = \"x\")]"));
    assert!(!test_only_attribute("#[cfg(unix)]"));
    assert!(!test_only_attribute("mod tests {"));
}

#[test]
fn both_test_module_forms_are_stripped_and_the_code_after_them_kept() {
    let plain = "#[cfg(test)] mod t { fn f() { marker_in_tests(); } }\nfn production() { marker_production(); }\n";
    let out = non_test_source(plain);
    assert!(!out.contains("marker_in_tests"), "{out:?}");
    assert!(out.contains("marker_production"), "{out:?}");
    assert_eq!(out.lines().count(), plain.lines().count());

    let conditional = "#[cfg(all(test, unix))] mod t { fn f() { marker_conditional(); } }\nfn second() { marker_second(); }\n";
    let out = non_test_source(conditional);
    assert!(!out.contains("marker_conditional"), "{out:?}");
    assert!(out.contains("marker_second"), "{out:?}");
    assert_eq!(out.lines().count(), conditional.lines().count());
}

#[test]
fn a_conditional_module_that_is_not_test_only_is_kept() {
    let src = "#[cfg(any(test, feature = \"x\"))] mod t { fn f() { marker_kept(); } }\n";
    assert!(non_test_source(src).contains("marker_kept"));
}

#[test]
fn item_after_a_test_only_last_field_is_kept() {
    let src = "pub struct Config {\n    pub kept: u32,\n    #[cfg(test)]\n    pub test_only: u32,\n}\nfn production() { marker_production(); }\n";
    let out = non_test_source(src);
    assert!(!out.contains("test_only"), "{out:?}");
    assert!(out.contains("pub struct Config"), "{out:?}");
    assert!(out.contains("marker_production"), "{out:?}");
    let blanked = workspace_guards::scan::non_test_source_blanked(src);
    assert!(blanked.contains("pub struct Config"), "{blanked:?}");
    assert!(blanked.contains("marker_production"), "{blanked:?}");
    assert_eq!(blanked.lines().count(), src.lines().count(), "{blanked:?}");
    assert_eq!(out.lines().count(), src.lines().count() - 2, "{out:?}");
}

#[test]
fn code_after_test_only_tuple_fields_is_kept() {
    let src = "pub struct Packet(\n    pub u8,\n    #[cfg(test)]\n    pub Vec<u8>,\n);\npub struct Frame(#[cfg(test)] [u8; 4]);\nfn production() { marker_tuple(); }\n";
    let out = non_test_source(src);
    assert!(!out.contains("Vec<u8>"), "{out:?}");
    assert!(!out.contains("[u8; 4]"), "{out:?}");
    assert!(out.contains("pub struct Packet"), "{out:?}");
    assert!(out.contains("pub struct Frame"), "{out:?}");
    assert!(out.contains("marker_tuple"), "{out:?}");
}

#[test]
fn code_after_test_only_enum_variants_and_raw_fields_is_kept() {
    let src = "pub enum E {\n    A,\n    #[cfg(test)]\n    B(u8),\n}\npub enum V { A, #[cfg(test)] B = 3, }\npub struct R { #[cfg(test)] r#type: u8, }\nfn production() { marker_enum(); }\n";
    let out = non_test_source(src);
    assert!(!out.contains("B(u8)"), "{out:?}");
    assert!(!out.contains("B = 3"), "{out:?}");
    assert!(!out.contains("r#type"), "{out:?}");
    assert!(out.contains("pub enum E"), "{out:?}");
    assert!(out.contains("pub enum V"), "{out:?}");
    assert!(out.contains("pub struct R"), "{out:?}");
    assert!(out.contains("marker_enum"), "{out:?}");
}

#[test]
fn test_only_field_with_nested_generics_and_braces_is_one_region() {
    let src = "pub struct M { #[cfg(test)] m: HashMap<u8, ArrayVec<u8, 16>>, }\npub struct T { #[cfg(test)] t: if x {1} else {2}, }\nfn production() { marker_nested(); }\n";
    let out = non_test_source(src);
    assert!(!out.contains("ArrayVec"), "{out:?}");
    assert!(!out.contains("else {2}"), "{out:?}");
    assert!(out.contains("pub struct M"), "{out:?}");
    assert!(out.contains("pub struct T"), "{out:?}");
    assert!(out.contains("marker_nested"), "{out:?}");
}

#[test]
fn a_mid_line_test_only_match_arm_hides_only_that_arm() {
    let src = "fn f(x: u8) -> u8 { match x { #[cfg(test)] 10 => a(), _ => b() } }\nfn production() { marker_arm(); }\n";
    let out = non_test_source(src);
    assert!(!out.contains("a()"), "{out:?}");
    assert!(out.contains("_ => b()"), "{out:?}");
    assert!(out.contains("marker_arm"), "{out:?}");
}

#[test]
fn an_attribute_inside_a_string_or_comment_is_not_an_attribute() {
    let src = "const S: &str = \"a,#[cfg(test)] mod x {\";\n// a, #[cfg(test)] mod y {\nconst R: &str = r#\"(#[cfg(test)] mod z {\"#;\nfn production() { marker_string(); }\n";
    let out = non_test_source(src);
    assert_eq!(out, src);
}

#[test]
fn a_multi_line_test_only_match_arm_hides_only_that_arm() {
    for pattern in ["10", "\"t\"", "(1, 2)", "Some(v) if v < 3"] {
        let src = format!(
            "fn f() {{\n    match x {{\n        #[cfg(test)]\n        {pattern} => a()\n    }}\n    match y {{\n        #[cfg(test)]\n        {pattern} => {{ c() }}\n        _ => d(),\n    }}\n}}\nfn production() {{ marker_multi(); }}\n"
        );
        let out = non_test_source(&src);
        assert!(!out.contains("a()"), "{pattern}: {out:?}");
        assert!(!out.contains("c()"), "{pattern}: {out:?}");
        assert!(out.contains("_ => d()"), "{pattern}: {out:?}");
        assert!(out.contains("marker_multi"), "{pattern}: {out:?}");
    }
}

#[test]
fn test_only_tuple_and_fn_pointer_fields_and_shifted_discriminants_are_removed() {
    let src = "pub struct P(#[cfg(test)] (u8, u16), u32);\npub struct F(#[cfg(test)] fn(u8) -> u8, u64);\npub struct G {\n    #[cfg(test)]\n    g: Box<dyn Fn(u8) -> Vec<u8>>,\n    kept_g: u8,\n}\npub enum E { #[cfg(test)] B = 1 << 3, C }\nfn production() { marker_shift(); }\n";
    let out = non_test_source(src);
    assert!(!out.contains("(u8, u16)"), "{out:?}");
    assert!(!out.contains("fn(u8)"), "{out:?}");
    assert!(!out.contains("dyn Fn"), "{out:?}");
    assert!(!out.contains("1 << 3"), "{out:?}");
    assert!(out.contains("u32);"), "{out:?}");
    assert!(out.contains("u64);"), "{out:?}");
    assert!(out.contains("kept_g"), "{out:?}");
    assert!(out.contains("C }"), "{out:?}");
    assert!(out.contains("marker_shift"), "{out:?}");
}

#[test]
fn an_attribute_that_starts_with_test_is_test_code_even_with_a_feature() {
    assert!(test_starting_attribute("#[cfg(test)]"));
    assert!(test_starting_attribute(
        "#[cfg(all(test, feature = \"std\"))]"
    ));
    assert!(!test_starting_attribute(
        "#[cfg(any(test, feature = \"x\"))]"
    ));
    assert!(!test_starting_attribute("#[cfg(feature = \"x\")]"));
}

#[test]
fn an_array_type_semicolon_does_not_end_the_item() {
    let src = "#[cfg(test)]\nconst TABLE: [(u8, usize); 3] = [];\nfn prod() { marker(); }\n";
    let out = without_attributed_items(src, test_starting_attribute);
    assert!(!out.contains("const TABLE"), "{out:?}");
    assert!(out.contains("marker"), "{out:?}");
}

#[test]
fn a_test_only_path_macro_item_ends_at_its_body() {
    let src = "#[cfg(test)]\nstd::thread_local! { static X: u8 = 0; }\n\n/// marker_doc\nconst PROD: u8 = 1;\n";
    let out = non_test_source(src);
    assert!(!out.contains("thread_local"), "{out:?}");
    assert!(out.contains("marker_doc"), "{out:?}");
    assert!(out.contains("const PROD"), "{out:?}");
}
