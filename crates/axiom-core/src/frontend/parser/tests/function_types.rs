use crate::ast::{Item, Module, TypeExpr};
use crate::check::check_module;
use crate::fmt::format_module;
use crate::opt::generic_types::subst_type_expr;
use crate::parser::parse_module;

fn before_and_after_format(source: &str) -> [Module; 2] {
    let original = parse_module(source).unwrap();
    let formatted = format_module(&original);
    let reparsed = parse_module(&formatted).unwrap();
    assert_eq!(format_module(&reparsed), formatted);
    [original, reparsed]
}

fn signature(params: Vec<TypeExpr>, ret: TypeExpr, uses: &[&str]) -> TypeExpr {
    TypeExpr::Fn {
        params,
        ret: Box::new(ret),
        uses: uses.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn formatting_keeps_uses_on_each_signature() {
    let source = "module callbacks
        trait Runner {
            fn run(self, f: fn(fn(u64) -> bool uses { Rand, Console, Rand }, str)
                -> u64 uses { Fs, Clock, Fs }) -> u64 uses { Net, AuditLog, Net };
            fn stop(self, done: fn() uses {});
        }
        struct Worker { id: u64 }
        impl Worker {
            fn notify(self, f: fn() uses { Fs }) uses { Console } {}
        }
        extern fn register(f: fn() uses { Fs }) -> u64;
        fn apply(f: fn(u64) -> bool uses { Rand, Console, Rand }) -> bool
            uses { Console, Net, Rand } { f(1) }";
    let predicate = signature(vec![TypeExpr::U64], TypeExpr::Bool, &["Console", "Rand"]);
    let nested = signature(
        vec![predicate.clone(), TypeExpr::Str],
        TypeExpr::U64,
        &["Clock", "Fs"],
    );
    let notify = signature(vec![], TypeExpr::Unit, &["Fs"]);
    for module in before_and_after_format(source) {
        let [
            Item::Trait(tr),
            Item::Struct(_),
            Item::Impl(im),
            Item::ExternFn(ext),
            Item::Fn(apply),
        ] = module.items.as_slice()
        else {
            panic!("unexpected declarations")
        };
        assert_eq!(tr.methods[0].params[1].ty, nested);
        assert_eq!(tr.methods[0].uses, ["AuditLog", "Net"]);
        assert_eq!(
            tr.methods[1].params[1].ty,
            signature(vec![], TypeExpr::Unit, &[])
        );
        assert!(tr.methods[1].uses.is_empty());
        assert_eq!(im.methods[0].params[1].ty, notify);
        assert_eq!(im.methods[0].uses, ["Console"]);
        assert_eq!(ext.params[0].ty, notify);
        assert!(ext.uses.is_none());
        assert_eq!(apply.params[0].ty, predicate);
        assert_eq!(apply.uses, ["Console", "Net", "Rand"]);
        let result = check_module(&module);
        assert!(!result.has_errors(), "{:?}", result.diagnostics);
    }
}

#[test]
fn formatting_preserves_callback_argument_errors() {
    let source = "module callbacks
        fn bad(f: fn(u64) -> bool uses { Console }) -> bool uses { Console } { f(true) }";
    for module in before_and_after_format(source) {
        let result = check_module(&module);
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| d.severity == "ERROR")
            .map(|d| (d.symbol.as_str(), d.code.as_str()))
            .collect();
        assert_eq!(errors, [("bad", "TYPE_MISMATCH")]);
    }
}

#[test]
fn source_rejects_function_types_outside_parameter_positions() {
    for declaration in [
        "fn make() -> fn() -> u64 { 0 }",
        "trait Factory { fn make(self) -> fn() -> u64; }",
        "fn receive(f: fn() -> fn() -> u64) {}",
        "struct Holder { callback: fn() -> u64 }",
        "fn receive(fs: Vec<fn() -> u64>) {}",
        "fn receive(pair: (u64, fn() -> u64)) {}",
        "fn receive(value: u64 | fn() -> u64) {}",
        "type Callback = fn() -> u64;",
    ] {
        let source = format!("module callbacks\n{declaration}");
        let error = parse_module(&source).unwrap_err();
        assert_eq!(error.span.start, source.rfind("fn()").unwrap(), "{source}");
    }
}

#[test]
fn source_rejects_uses_outside_a_signature() {
    for declaration in [
        "fn run(x: u64 uses { Rand }) {}",
        "fn run(f: fn(u64 uses { Rand }) -> bool) {}",
        "trait Runner { fn run(self) uses { Rand } -> bool; }",
    ] {
        let source = format!("module callbacks\n{declaration}");
        assert!(parse_module(&source).is_err(), "{source}");
    }
}

#[test]
fn type_text_distinguishes_returned_functions_and_unions() {
    let predicate = signature(vec![TypeExpr::Str], TypeExpr::Bool, &["Out", "Rand"]);
    let either = TypeExpr::Union(vec![TypeExpr::U64, TypeExpr::Str]);
    for ty in [
        signature(vec![predicate.clone()], predicate.clone(), &["Fs", "Net"]),
        signature(vec![], predicate.clone(), &[]),
        signature(vec![], signature(vec![], TypeExpr::Bool, &[]), &["Net"]),
        signature(vec![either.clone()], either, &["Fs"]),
        TypeExpr::Union(vec![predicate, TypeExpr::Unit]),
    ] {
        assert_eq!(TypeExpr::parse(&ty.display()), ty);
    }
}

#[test]
fn type_text_keeps_container_tuple_and_union_boundaries() {
    let source = "module callbacks
        fn run(f: fn(Map<str, Vec<bool>>, (u64, str), bool | str)
            -> (bool, u64) uses { Fs, Rand }) {}";
    let text =
        "fn(Map<str,Vec<bool>>, (u64, str), bool | str) -> (bool, u64) uses { Rand, Fs, Rand }";
    let ty = TypeExpr::parse(text);
    for module in before_and_after_format(source) {
        let Item::Fn(run) = &module.items[0] else {
            panic!("expected function")
        };
        assert_eq!(run.params[0].ty, ty);
    }
    assert_eq!(TypeExpr::parse(&ty.display()), ty);
}

#[test]
fn type_text_keeps_callbacks_inside_containers_and_tuples() {
    let callback = signature(vec![TypeExpr::U64], TypeExpr::Bool, &["Fs", "Rand"]).display();
    let container = TypeExpr::Named(format!("Map<str,{callback}>"));
    let tuple = TypeExpr::Named(format!("Tuple2<{callback},u64>"));
    let ty = signature(vec![container, tuple], TypeExpr::Unit, &["Net"]);
    let text = format!("fn(Map<str,{callback}>, ({callback}, u64)) -> unit uses {{ Net }}");
    assert_eq!(TypeExpr::parse(&text), ty);
    assert_eq!(TypeExpr::parse(&ty.display()), ty);
}

#[test]
fn substitution_preserves_uses_on_nested_callbacks() {
    let callback = |t: TypeExpr| {
        let inner = signature(vec![t.clone()], t.clone(), &["Fs", "Rand"]);
        signature(vec![inner, t.clone()], t, &["Net"])
    };
    let generic = callback(TypeExpr::Named("T".into()));
    let subst = [("T".into(), TypeExpr::Bool)].into();
    assert_eq!(subst_type_expr(&generic, &subst), callback(TypeExpr::Bool));
}
