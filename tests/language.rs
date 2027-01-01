#[path = "support/engines.rs"]
mod engines;
mod support;
#[path = "support/temp.rs"]
pub mod temp;

mod bitwise_negation;
mod borrow_places;
mod branch_union_types;
mod builtin_args;
mod builtin_ops;
mod bytes_utf8;
mod captures;
mod checked_map;
mod closure_places;
mod closure_returns;
mod compound_assignment;
mod comptime_word;
mod conditions;
mod declaration_syntax;
mod default_pure;
mod effect_polymorphism;
mod empty_vectors;
mod expression_boundaries;
mod extern_types;
mod float_comparisons;
mod formatting;
mod frontend;
mod generic_growth;
mod generic_impl;
mod generic_local_names;
mod guarded_or_patterns;
mod habit_advice;
mod handler_arity;
mod if_statement_continuations;
mod if_values;
mod impl_name_conflicts;
mod impls;
mod integer_literal_range;
mod integer_semantics;
mod integer_vector_inference;
mod key_entry;
mod labels;
mod loop_exits;
mod match_arm_blocks;
mod match_coverage;
mod module_qualifiers;
mod modules;
mod names;
mod narrow_mod;
mod nested_elements;
mod nesting;
mod numeric_literals_and_line_comments;
mod occurrences;
mod operands;
mod option_result_shorthand;
mod pipelines;
mod preconditions;
mod pure_modules;
mod range_control;
mod result_combinators;
mod selfhost_subset;
mod signature_types;
mod signed_integers;
mod signed_places;
mod str_ergonomics;
mod str_len;
mod syntax;
mod text_methods;
mod transaction_typestate;
mod tuple_destructuring;
mod type_aliases;
mod type_names;
mod untyped_values;
mod variant_access;
mod variant_shadowing;

#[test]
fn every_integration_module_has_one_target() {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut remaining: BTreeSet<_> = fs::read_dir(&tests)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    let manifest = include_str!("../Cargo.toml")
        .parse::<toml::Table>()
        .unwrap();
    for target in manifest["test"].as_array().unwrap() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(target["path"].as_str().unwrap());
        assert!(
            remaining.remove(&path),
            "duplicate target {}",
            path.display()
        );
        let source = fs::read_to_string(&path).unwrap();
        for name in source
            .lines()
            .filter_map(|line| line.strip_prefix("mod ")?.strip_suffix(';'))
        {
            let module = tests.join(format!("{name}.rs"));
            if module.is_file() {
                assert!(remaining.remove(&module), "duplicate test module {name}");
            }
        }
    }
    assert!(
        remaining.is_empty(),
        "register each file in a test target: {remaining:?}"
    );
}
