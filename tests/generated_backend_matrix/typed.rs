use axiom::{
    egraph,
    parser::parse_module,
    runtime::{Interpreter, Value},
};
use std::fmt::Write;

#[derive(serde::Deserialize)]
struct Op {
    source: String,
    values: [u8; 32],
}

struct Tree {
    code: String,
    table: [u8; 32],
}

// The first child always returns a word, the second a predicate.
fn grow(ops: &[Op], seed: &mut u64, index: usize, depth: usize) -> Tree {
    if depth == 0 {
        return if index < 16 {
            Tree {
                code: "(x + 0)".into(),
                table: std::array::from_fn(|n| (n / 2) as u8),
            }
        } else {
            Tree {
                code: "b".into(),
                table: std::array::from_fn(|n| (n % 2) as u8),
            }
        };
    }
    let mut next = || {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (*seed >> 60) as usize
    };
    let (left, right) = (next(), 16 + next());
    let a = grow(ops, seed, left, depth - 1);
    let b = grow(ops, seed, right, depth - 1);
    Tree {
        code: format!("op{index}({}, {})", a.code, b.code),
        table: std::array::from_fn(|n| ops[index].values[usize::from(2 * a.table[n] + b.table[n])]),
    }
}

fn program(seed: u64) -> (String, u64) {
    let ops: Vec<Op> =
        serde_json::from_str(include_str!("../../bench/syntax/operators.json")).unwrap();
    assert_eq!(ops.len(), 32);
    let mut source = String::new();
    for (i, op) in ops.iter().enumerate() {
        assert!(op.values.iter().all(|&v| v < if i < 16 { 16 } else { 2 }));
        writeln!(source, "{}", op.source).unwrap();
    }
    let mut rng = seed;
    let mut total = 0;
    source.push_str("fn main() -> u64 {\n let mut sum: u64 = 0;\n for n in 0..32 {\n let x = n / 2; let b = n % 2 == 1;\n");
    for i in 0..16 {
        let root = 2 * i + (seed % 2) as usize;
        let tree = grow(&ops, &mut rng, root, 2 + (i + seed as usize % 4) % 4);
        let call = if root >= 16 {
            format!("if {} {{ 1 }} else {{ 0 }}", tree.code)
        } else {
            tree.code
        };
        let mut words = [0u64; 2];
        for (n, v) in tree.table.iter().enumerate() {
            words[n / 16] |= u64::from(*v) << (4 * (n % 16));
            total += 16 + u64::from(*v);
        }
        writeln!(source," let got{i} = {call};\n let word{i} = if n < 16 {{ {} }} else {{ {} }};\n if got{i} != ((word{i} >> (4 * (n % 16))) & 15) {{ return {} + n; }}\n sum += 16 + got{i};",words[0],words[1],1+i*32).unwrap();
    }
    source.push_str(" }\n sum\n}\n");
    (source, total)
}

pub fn check(backend: &str, seed: u64, run: &impl Fn(&str) -> String) {
    let (src, expected) = program(seed);
    eprintln!("{backend} typed seed={seed}");
    assert_eq!(
        run(&src),
        expected.to_string(),
        "{backend} seed={seed}\n{src}"
    );
}

#[test]
fn optimizer_agrees_with_tables() {
    if std::env::var_os("AXIOM_TYPED").is_none() {
        return;
    }
    for seed in super::typed_seeds() {
        let (src, expected) = program(seed);
        let mut module = parse_module(&src).unwrap();
        for optimized in [false, true] {
            if optimized {
                let before = axiom::fmt::format_module(&module);
                egraph::optimize_module(&mut module);
                assert_ne!(
                    before,
                    axiom::fmt::format_module(&module),
                    "unchanged seed={seed}"
                );
            }
            let result = Interpreter::new(&module, 0)
                .call_fn("main", &mut [])
                .unwrap();
            assert_eq!(
                result,
                Value::U64(expected),
                "seed={seed} optimized={optimized}"
            );
        }
        eprintln!("optimized typed seed={seed}");
    }
}
