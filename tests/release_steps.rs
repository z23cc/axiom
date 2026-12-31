use axiom::runtime::{Interpreter, RuntimeFault};

fn steps(source: &str, budget: usize) -> Result<usize, RuntimeFault> {
    let module = axiom::parser::parse_module(source).unwrap();
    let mut vm = Interpreter::new(&module, 0);
    vm.world.max_steps = budget;
    vm.call_fn("main", &mut [])?;
    Ok(vm.world.steps)
}

#[test]
fn replacing_and_releasing_rows_fit_the_source_budget() {
    let options = "module m
        fn main() -> u64 {
            let mut v = Vec<Option<Vec<bool>>>.new();
            v.push(None);
            for i in 0..2 { v.set(0, Some([true, false])); }
            v.len()
        }";
    let rows = "module m
        fn turn(i: u64) -> u64 {
            let mut g: Vec<Vec<f64>> = Vec.new();
            for k in 0..8 {
                let mut r: Vec<f64> = Vec.new();
                r.push(1.5);
                g.push(r);
            }
            g.len()
        }
        fn main() -> u64 { let mut s = 0; for i in 0..2 { s += turn(i); } s }";
    for (source, budget) in [(options, 28), (rows, 245)] {
        steps(source, budget).unwrap();
    }
}

#[test]
fn a_user_drop_called_by_generated_code_still_needs_fuel() {
    let source = "module m
        struct R { n: u64 }
        impl Drop for R { fn drop(self) { for i in 0..self.n { let x = i; } } }
        fn main() -> u64 {
            let mut v = Vec<R>.new();
            v.push(new R { n: 1000 });
            v.len()
        }";
    assert!(matches!(
        steps(source, 50),
        Err(RuntimeFault::StepLimitExceeded)
    ));
    assert!(steps(source, 10000).unwrap() > 1000);
}

#[test]
fn a_loop_in_an_argument_of_rewritten_set_still_needs_fuel() {
    let source = "module m
        fn main() -> u64 {
            let mut v = [[1]];
            v.set(0, if true { for i in 0..1000 { let x = i; } [2] } else { [3] });
            v.len()
        }";
    assert!(matches!(
        steps(source, 50),
        Err(RuntimeFault::StepLimitExceeded)
    ));
}
