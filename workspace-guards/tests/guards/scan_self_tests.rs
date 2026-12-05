//! Self-tests for the shared scanner (`workspace_guards::scan`): the one rule
//! every guard family relies on, so the predicate that decides what is test
//! code is pinned here once.

use workspace_guards::scan::{
    filter, non_test_source, test_only_attribute, test_starting_attribute, without_attributed_items,
};

const PLAIN: &str = "#[cfg(test)]";
const ALL_TEST: &str = "#[cfg(all(test))]";
const ALL_TEST_UNIX: &str = "#[cfg(all(test, unix))]";
const ALL_NESTED: &str = "#[cfg(all(test, all(unix, test)))]";

/// Parses `src` (never the lexer fallback), keeps its line count, keeps every
/// `kept` text and drops every `dropped` text.
fn check(src: &str, kept: &[&str], dropped: &[&str]) -> String {
    let filtered = filter(src, test_only_attribute);
    let out = filtered.text;
    assert_eq!(filtered.fallback, None, "{src:?}");
    assert_eq!(out.lines().count(), src.lines().count(), "{out:?}");
    for text in kept {
        assert!(out.contains(text), "kept {text:?}: {out:?}");
    }
    for text in dropped {
        assert!(!out.contains(text), "dropped {text:?}: {out:?}");
    }
    out
}

#[test]
fn test_only_attributes_are_recognised() {
    assert!(test_only_attribute(PLAIN), "{PLAIN}");
    assert!(test_only_attribute(ALL_TEST), "{ALL_TEST}");
    assert!(test_only_attribute(ALL_TEST_UNIX), "{ALL_TEST_UNIX}");
    assert!(test_only_attribute(ALL_NESTED), "{ALL_NESTED}");
    assert!(test_only_attribute("#[cfg(all(test, feature = \"x\"))]"));
    assert!(test_only_attribute("#[cfg(all(test, not(unix)))]"));
    assert!(test_only_attribute("#[cfg(any(test))]"));
    assert!(test_only_attribute("#[cfg(any(test, all(test, unix)))]"));
    assert!(test_only_attribute("#![cfg(test)]"));
    assert!(test_only_attribute("cfg(test)"));
    assert!(test_only_attribute("#[test]"));
}

#[test]
fn a_condition_that_also_builds_outside_test_is_not_test_only() {
    assert!(!test_only_attribute("#[cfg(any(test, feature = \"x\"))]"));
    assert!(!test_only_attribute("#[cfg(not(test))]"));
    assert!(test_only_attribute("#[cfg(not(not(test)))]"));
    assert!(!test_only_attribute("#[cfg(any())]"));
    assert!(!test_only_attribute("#[cfg(feature = \"x\")]"));
    assert!(!test_only_attribute("#[cfg(unix)]"));
    assert!(!test_only_attribute("#[cfg_attr(test, derive(Debug))]"));
    assert!(!test_only_attribute("#[tokio::test]"));
    assert!(!test_only_attribute("mod tests {"));
}

#[test]
fn both_test_module_forms_are_stripped_and_the_code_after_them_kept() {
    check(
        "#[cfg(test)] mod t { fn f() { marker_in_tests(); } }\nfn production() { marker_production(); }\n",
        &["marker_production"],
        &["marker_in_tests"],
    );
    check(
        "#[cfg(all(test, unix))] mod t { fn f() { marker_conditional(); } }\nfn second() { marker_second(); }\n",
        &["marker_second"],
        &["marker_conditional"],
    );
    check(
        "#[cfg(test)]\nmod tests;\nfn production() { marker_production(); }\n",
        &["marker_production"],
        &["mod tests"],
    );
}

#[test]
fn a_conditional_module_that_is_not_test_only_is_kept() {
    check(
        "#[cfg(any(test, feature = \"x\"))] mod t { fn f() { marker_kept(); } }\n#[cfg(not(test))] fn g() { marker_not(); }\n",
        &["marker_kept", "marker_not"],
        &[],
    );
}

#[test]
fn item_after_a_test_only_last_field_is_kept() {
    check(
        "pub struct Config {\n    pub kept: u32,\n    #[cfg(test)]\n    pub test_only: u32,\n}\nfn production() { marker_production(); }\n",
        &["pub struct Config", "pub kept", "marker_production"],
        &["test_only"],
    );
}

#[test]
fn code_after_test_only_tuple_fields_is_kept() {
    check(
        "pub struct Packet(\n    pub u8,\n    #[cfg(test)]\n    pub Vec<u8>,\n);\npub struct Frame(#[cfg(test)] [u8; 4]);\nfn production() { marker_tuple(); }\n",
        &["pub struct Packet", "pub struct Frame", "marker_tuple"],
        &["Vec<u8>", "[u8; 4]"],
    );
}

#[test]
fn code_after_test_only_enum_variants_and_raw_fields_is_kept() {
    check(
        "pub enum E {\n    A,\n    #[cfg(test)]\n    B(u8),\n}\npub enum V { A, #[cfg(test)] B = 3, }\npub struct R { #[cfg(test)] r#type: u8, }\nfn production() { marker_enum(); }\n",
        &["pub enum E", "pub enum V", "pub struct R", "marker_enum"],
        &["B(u8)", "B = 3", "r#type"],
    );
}

#[test]
fn test_only_field_with_nested_generics_and_braces_is_one_region() {
    check(
        "pub struct M { #[cfg(test)] m: HashMap<u8, ArrayVec<u8, 16>>, kept_m: u8 }\nfn f() { let t = T { #[cfg(test)] t: if x {1} else {2}, kept_t: 3 }; }\nfn production() { marker_nested(); }\n",
        &["pub struct M", "kept_m", "kept_t", "marker_nested"],
        &["ArrayVec", "else {2}"],
    );
}

#[test]
fn a_mid_line_test_only_match_arm_hides_only_that_arm() {
    check(
        "fn f(x: u8) -> u8 { match x { #[cfg(test)] 10 => a(), _ => b() } }\nfn production() { marker_arm(); }\n",
        &["_ => b()", "marker_arm"],
        &["a()"],
    );
}

#[test]
fn an_attribute_inside_a_string_or_comment_is_not_an_attribute() {
    let src = "const S: &str = \"a,#[cfg(test)] mod x {\";\n// a, #[cfg(test)] mod y {\nconst R: &str = r#\"(#[cfg(test)] mod z {\"#;\nfn production() { marker_string(); }\n";
    assert_eq!(check(src, &[], &[]), src);
}

#[test]
fn a_multi_line_test_only_match_arm_hides_only_that_arm() {
    for pattern in ["10", "\"t\"", "(1, 2)", "Some(v) if v < 3"] {
        let src = format!(
            "fn f() {{\n    match x {{\n        #[cfg(test)]\n        {pattern} => a()\n    }}\n    match y {{\n        #[cfg(test)]\n        {pattern} => {{ c() }}\n        _ => d(),\n    }}\n}}\nfn production() {{ marker_multi(); }}\n"
        );
        check(&src, &["_ => d()", "marker_multi"], &["a()", "c()"]);
    }
}

#[test]
fn test_only_tuple_and_fn_pointer_fields_and_shifted_discriminants_are_removed() {
    check(
        "pub struct P(#[cfg(test)] (u8, u16), u32);\npub struct F(#[cfg(test)] fn(u8) -> u8, u64);\npub struct G {\n    #[cfg(test)]\n    g: Box<dyn Fn(u8) -> Vec<u8>>,\n    kept_g: u8,\n}\npub enum E { #[cfg(test)] B = 1 << 3, C }\nfn production() { marker_shift(); }\n",
        &["u32);", "u64);", "kept_g", "C }", "marker_shift"],
        &["(u8, u16)", "fn(u8)", "dyn Fn", "1 << 3"],
    );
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
    assert_eq!(out.lines().count(), src.lines().count(), "{out:?}");
}

#[test]
fn a_test_only_path_macro_item_ends_at_its_body() {
    check(
        "#[cfg(test)]\nstd::thread_local! { static X: u8 = 0; }\n\n/// marker_doc\nconst PROD: u8 = 1;\n",
        &["marker_doc", "const PROD"],
        &["thread_local"],
    );
}

#[test]
fn a_non_ascii_char_literal_in_a_test_block_does_not_hide_what_follows() {
    check(
        "#[cfg(test)] mod t { fn f(){ let a = ('é','{'); } }  fn prod(){ marker_prod(); }\n",
        &["fn prod", "marker_prod"],
        &["'é'"],
    );
}

#[test]
fn a_shift_or_comparison_in_a_test_only_field_does_not_hide_the_next_field() {
    check(
        "struct S { #[cfg(test)] b: [u8; 1 << 3], c: u8 }\nfn f() { let s = S { #[cfg(test)] b: x < y, c: a > b }; }\n",
        &["c: u8", "c: a > b"],
        &["1 << 3", "x < y"],
    );
}

#[test]
fn a_test_only_array_element_or_argument_hides_only_itself() {
    check(
        "fn f() {\n    let a = [1, #[cfg(test)] -2, 3];\n    let b = [\"a\", #[cfg(test)] \"b\", \"c\"];\n    let c = [a::B, #[cfg(test)] a::C, a::D];\n    g(#[cfg(test)] 1, 2);\n    let v = vec![10, #[cfg(test)] 20, 30];\n    h(#[cfg(test)] -7, kept_arg);\n}\n",
        &[
            "[1, ", " 3]", "\"a\"", "\"c\"", "a::B", "a::D", "g(", "2)", "10", "30", "kept_arg",
        ],
        &["-2", "\"b\"", "a::C", "20", "-7"],
    );
}

#[test]
fn a_braced_use_const_or_static_leaves_nothing_behind() {
    let out = check(
        "#[cfg(test)]\nuse a::{b, c};\n#[cfg(test)]\nconst K: S = S { a: 1 };\n#[cfg(test)]\nstatic Z: S = S { a: 2 };\nfn prod() {}\n",
        &["fn prod"],
        &["use a", "const K", "static Z"],
    );
    assert_eq!(out.matches(';').count(), 0, "{out:?}");
}

#[test]
fn a_test_only_arm_with_a_method_on_a_block_body_is_dropped_whole() {
    check(
        "fn f(x: u8) -> u8 {\n    match x {\n        #[cfg(test)]\n        1 => { a }.b(),\n        _ => kept(),\n    }\n}\n",
        &["_ => kept()"],
        &[".b()", "{ a }", "1 =>"],
    );
}

#[test]
fn an_attribute_after_a_semicolon_on_the_same_line_is_honoured() {
    check(
        "fn f() {\n    let kept = 1; #[cfg(test)] let dropped = 2;\n    kept_too();\n}\n",
        &["let kept = 1;", "kept_too"],
        &["dropped"],
    );
}

#[test]
fn a_bracket_inside_a_string_in_a_stacked_attribute_does_not_end_it() {
    check(
        "#[doc = \"a ] b\"]\n#[cfg(test)]\n#[path = \"x]y.rs\"]\nmod t { fn in_test() {} }\nfn prod() { marker_prod(); }\n",
        &["marker_prod"],
        &["in_test", "x]y.rs"],
    );
}

#[test]
fn a_test_only_statement_expression_and_macro_item_are_dropped() {
    check(
        "fn f() {\n    #[cfg(test)]\n    dropped_call();\n    #[cfg(test)]\n    dropped_macro!(x);\n    kept_call();\n}\n#[cfg(test)]\nsome_macro! { fn dropped_item() {} }\nfn prod() {}\n",
        &["kept_call", "fn prod"],
        &["dropped_call", "dropped_macro", "dropped_item"],
    );
}

#[test]
fn a_test_only_impl_trait_and_parameter_member_is_dropped() {
    check(
        "impl S {\n    #[cfg(test)]\n    fn dropped_method() {}\n    fn kept_method() {}\n}\ntrait T {\n    #[cfg(test)]\n    fn dropped_trait_fn();\n    fn kept_trait_fn();\n}\nfn g(#[cfg(test)] dropped_param: u8, kept_param: u8) {}\n",
        &["kept_method", "kept_trait_fn", "kept_param"],
        &["dropped_method", "dropped_trait_fn", "dropped_param"],
    );
}

#[test]
fn a_doc_comment_above_a_test_only_item_is_kept_and_the_item_dropped() {
    check(
        "/// marker_doc\n#[cfg(test)]\nfn dropped() {}\nfn prod() {}\n",
        &["marker_doc", "fn prod"],
        &["dropped"],
    );
}

#[test]
fn a_file_level_test_only_attribute_drops_the_whole_file() {
    let out = check("#![cfg(test)]\nfn in_test() {}\n", &[], &["in_test"]);
    assert!(out.trim().is_empty(), "{out:?}");
}

#[test]
fn a_shebang_or_byte_order_mark_does_not_shift_what_is_dropped() {
    check(
        "#!/usr/bin/env rust-script\n#[cfg(test)]\nfn dropped() {}\nfn prod() {}\n",
        &["#!/usr/bin/env", "fn prod"],
        &["dropped"],
    );
    check(
        "\u{feff}#[cfg(test)]\nfn dropped() {}\nfn prod() {}\n",
        &["fn prod"],
        &["dropped"],
    );
}

#[test]
fn test_code_in_a_macro_rules_transcriber_is_left_to_the_lexer() {
    check(
        "macro_rules! m {\n    ($x:ident) => {\n        fn $x() { kept_body(); }\n        #[cfg(test)]\n        mod drift { fn dropped_drift() {} }\n    };\n}\nfn prod() {}\n",
        &["kept_body", "fn prod"],
        &["dropped_drift"],
    );
}

#[test]
fn an_attributed_expression_statement_is_dropped_whole() {
    for statement in [
        "x = 1;",
        "x += 1;",
        "a.b = 1;",
        "v[0] = 1;",
        "*p = 3;",
        "a + b;",
        "a == b;",
        "a && b;",
        "a as u8;",
    ] {
        let src = format!(
            "fn f() {{\n    #[cfg(test)]\n    {statement}\n    kept();\n}}\nfn prod() {{ marker_prod(); }}\n"
        );
        let tail = statement.trim_end_matches(';').trim();
        let out = check(&src, &["kept()", "marker_prod"], &[tail]);
        assert!(
            out.lines()
                .nth(1)
                .is_some_and(|line| line.trim().is_empty()),
            "{out:?}"
        );
    }
}

#[test]
fn a_test_only_double_negated_cfg_drops_the_whole_statement() {
    check(
        "fn f() {\n    #[cfg(not(not(test)))]\n    let dropped = 1;\n    kept();\n}\nfn prod() { marker_prod(); }\n",
        &["kept()", "marker_prod"],
        &["dropped"],
    );
}

#[test]
fn lexer_fallback_keeps_production_after_an_attributed_array_element_or_statement() {
    let in_transcriber = |body: &str| {
        format!(
            "macro_rules! m {{ () => {{ fn f() {{ {body} }} }}; }}\nfn prod() {{ marker_prod(); }}\nfn broken() {{\n"
        )
    };
    let array = in_transcriber("let a = [1, #[cfg(test)] 2, 3];");
    let filtered = filter(&array, test_only_attribute);
    assert!(filtered.fallback.is_some(), "{array:?}");
    assert!(filtered.text.contains("marker_prod"), "{:?}", filtered.text);
    assert!(filtered.text.contains("3]"), "{:?}", filtered.text);
    assert!(!filtered.text.contains("2,"), "{:?}", filtered.text);
    assert_eq!(filtered.text.lines().count(), array.lines().count());

    for (body, tail) in [
        ("#[cfg(test)] let dropped = 2; kept();", "dropped"),
        ("#[cfg(test)] a(); b();", "a()"),
        ("#[cfg(test)] x.b();", ".b()"),
    ] {
        let src = in_transcriber(body);
        let filtered = filter(&src, test_only_attribute);
        assert!(filtered.fallback.is_some(), "{src:?}");
        assert!(filtered.text.contains("marker_prod"), "{:?}", filtered.text);
        assert!(!filtered.text.contains(tail), "{:?}", filtered.text);
    }

    let src = "#![cfg(test)]\nfn in_test() {}\nfn prod() { marker_prod(); }\nfn broken() {\n";
    let filtered = filter(src, test_only_attribute);
    assert!(filtered.fallback.is_some(), "{src:?}");
    assert!(filtered.text.trim().is_empty(), "{:?}", filtered.text);
    assert_eq!(filtered.text.lines().count(), src.lines().count());
}

#[test]
fn every_member_source_file_parses_without_the_lexer_fallback() {
    let mut fallbacks = Vec::new();
    for member in workspace_guards::workspace_members() {
        for path in workspace_guards::rs_files(&workspace_guards::crate_dir(&member)) {
            let src = std::fs::read_to_string(&path).expect("read source");
            if let Some(reason) = filter(&src, test_only_attribute).fallback {
                fallbacks.push(format!("{}: {reason}", path.display()));
            }
        }
    }
    for fallback in &fallbacks {
        eprintln!("lexer fallback: {fallback}");
    }
    assert!(fallbacks.is_empty(), "{}", fallbacks.join("\n"));
}

#[test]
fn a_file_syn_cannot_parse_falls_back_to_the_lexer_and_says_so() {
    let src = "#[cfg(test)] mod t { fn f() {} }\nfn prod() { marker_prod(); \n";
    let filtered = filter(src, test_only_attribute);
    assert!(filtered.fallback.is_some(), "{:?}", filtered.text);
    assert!(filtered.text.contains("marker_prod"), "{:?}", filtered.text);
    assert!(!filtered.text.contains("mod t"), "{:?}", filtered.text);
    assert_eq!(non_test_source(src), filtered.text);
}
