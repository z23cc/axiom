use std::fmt::Write;

#[derive(serde::Deserialize)]
struct Case {
    body: String,
}

// Independent of both the supplied postconditions and SMT lowering.
fn weight(group: usize, comparison: usize, y: u64) -> u64 {
    let limit = 9 + (group % 8) as u64;
    (0..limit)
        .filter(|&i| match comparison {
            0 => i != y,
            1 => i == y,
            2 => i >= y,
            3 => i > y,
            4 => i <= y,
            5 => i < y,
            _ => unreachable!(),
        })
        .map(|i| if group < 8 { 1 } else { i + 1 })
        .sum()
}

pub fn check(backend: &str, run: impl Fn(&str) -> String) {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../bench/syntax/long_continues.json")).unwrap();
    assert_eq!(cases.len(), 96);
    for (group, rows) in cases.as_chunks::<6>().0.iter().enumerate() {
        let mut src = String::from("module guards\n");
        for (j, row) in rows.iter().enumerate() {
            writeln!(src, "fn visit{j}(x:u64,y:u64) -> u64 {{ {} }}", row.body).unwrap();
        }
        src.push_str("fn main() -> u64 { let mut total:u64 = 0; for n in 0..256 { let x = n / 16; let y = n % 16;\n");
        let mut expected = 0;
        for j in 0..6 {
            let mut table = [0u64; 2];
            for y in 0..16 {
                let w = weight(group, j, y);
                assert!(w < 256);
                table[y as usize / 8] |= w << (8 * (y % 8));
                for x in 0..16 {
                    expected += 2 + w * if group < 8 { x } else { 1 };
                }
            }
            let scale = if group < 8 { "x" } else { "1" };
            writeln!(
                src,
                "let bits{j} = if y < 8 {{ {} }} else {{ {} }};
let actual{j} = visit{j}(x,y);
if actual{j} != (((bits{j} >> (8 * (y % 8))) & 255) * {scale}) {{ return {} + n; }}
total += 2 + actual{j};",
                table[0],
                table[1],
                1 + 256 * j
            )
            .unwrap();
        }
        src.push_str("} total }");
        // Failure codes occupy 1..=1536, and a skipped loop would return zero.
        assert!(expected > 1536);
        assert_eq!(run(&src), expected.to_string(), "{backend} group={group}");
        eprintln!("{backend} guards group={group} checked=1536");
    }
}
