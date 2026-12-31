use std::fmt::Write;

#[derive(serde::Deserialize)]
struct Function {
    source: String,
    values: [u8; 16],
}

pub fn check(backend: &str, run: impl Fn(&str) -> String) {
    let functions: Vec<Function> =
        serde_json::from_str(include_str!("../../bench/syntax/compositions.json")).unwrap();
    assert_eq!(functions.len(), 64);
    for f in &functions {
        assert!(f.values.iter().all(|&x| x < 16));
    }
    let (inner, outer) = functions.split_at(32);
    for (index, f) in outer.iter().enumerate() {
        let j = index + 32;
        let mut source = String::new();
        for g in inner.iter().chain([f]) {
            writeln!(source, "{}", g.source).unwrap();
        }
        source.push_str("fn main() -> u64 {\n    let mut total: u64 = 0;\n    for x in 0..16 {\n");
        // Each nibble is an expected result. Report the first mismatching input
        // without folding unrelated results into a lossy checksum.
        let mut expected = 0u64;
        let mut compare = |call: String, values: [u8; 16], slot: usize| {
            expected += values.iter().map(|v| 16 + u64::from(*v)).sum::<u64>();
            let word = values
                .into_iter()
                .rev()
                .fold(0u64, |a, b| (a << 4) | u64::from(b));
            writeln!(
                source,
                "        let result{slot} = {call};\n        if result{slot} != (({word} >> (4 * x)) & 15) {{ return {} + x; }}\n        total += 16 + result{slot};",
                slot * 16 + 1
            )
            .unwrap();
        };
        compare(format!("outer{j}(x)"), f.values, 64);
        for (i, g) in inner.iter().enumerate() {
            if index == 0 {
                compare(format!("inner{i}(x)"), g.values, i + 32);
            }
            compare(
                format!("outer{j}(inner{i}(x))"),
                g.values.map(|v| f.values[usize::from(v)]),
                i,
            );
        }
        source.push_str("    }\n    total\n}\n");
        eprintln!("{backend} outer{j} 32 pairs x 16 inputs");
        assert_eq!(
            run(&source),
            expected.to_string(),
            "{backend} outer{j}, mismatch code = slot * 16 + x + 1\n{source}"
        );
    }
}
