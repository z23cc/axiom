//! Generate only total expressions. This module does not use Axiom's AST or evaluator.

struct Generator(u64);

impl Generator {
    // SplitMix64: each case owns its stream, including when replayed on a different host.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn literal(&mut self) -> u64 {
        match self.next() % 8 {
            0 => 0,
            1 => 1,
            2 => u64::MAX,
            3 => 1 << 63,
            _ => self.next(),
        }
    }

    fn expr(&mut self, depth: u8) -> Expr {
        if depth == 0 {
            return match self.next() % 3 {
                0 => Expr::Acc,
                1 => Expr::Index,
                _ => Expr::Literal(self.literal()),
            };
        }
        let left = Box::new(self.expr(depth - 1));
        match self.next() % 7 {
            0 => Expr::Div(left, 1 + self.next() % 127),
            1 => Expr::Rem(left, 1 + self.next() % 127),
            2 => Expr::Shr(left, self.next() % 64),
            3 => Expr::SignedShr(left, self.next() % 64),
            4 => Expr::Add(left, Box::new(self.expr(depth - 1))),
            5 => Expr::Sub(left, Box::new(self.expr(depth - 1))),
            _ => Expr::Mul(left, Box::new(self.expr(depth - 1))),
        }
    }
}

enum Expr {
    Acc,
    Index,
    Literal(u64),
    Add(Box<Expr>, Box<Expr>),
    Sub(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
    Div(Box<Expr>, u64),
    Rem(Box<Expr>, u64),
    Shr(Box<Expr>, u64),
    SignedShr(Box<Expr>, u64),
}

impl Expr {
    fn source(&self) -> String {
        match self {
            Self::Acc => "x".into(),
            Self::Index => "i".into(),
            Self::Literal(n) => n.to_string(),
            Self::Add(a, b) => format!("({} +% {})", a.source(), b.source()),
            Self::Sub(a, b) => format!("({} -% {})", a.source(), b.source()),
            Self::Mul(a, b) => format!("({} *% {})", a.source(), b.source()),
            Self::Div(a, n) => format!("({} / {n})", a.source()),
            Self::Rem(a, n) => format!("({} % {n})", a.source()),
            Self::Shr(a, n) => format!("({} >> {n})", a.source()),
            Self::SignedShr(a, n) => format!("U64.from_bits(I64.from_bits({}) >> {n})", a.source()),
        }
    }

    fn eval(&self, x: u64, i: u64) -> u64 {
        let value = |e: &Expr| e.eval(x, i);
        match self {
            Self::Acc => x,
            Self::Index => i,
            Self::Literal(n) => *n,
            Self::Add(a, b) => value(a).wrapping_add(value(b)),
            Self::Sub(a, b) => value(a).wrapping_sub(value(b)),
            Self::Mul(a, b) => value(a).wrapping_mul(value(b)),
            Self::Div(a, n) => value(a) / n,
            Self::Rem(a, n) => value(a) % n,
            Self::Shr(a, n) => value(a) >> n,
            Self::SignedShr(a, n) => ((value(a) as i64) >> n) as u64,
        }
    }
}

pub fn program(seed: u64) -> (String, u64) {
    let mut rng = Generator(seed);
    let start = rng.literal();
    let rounds = 2 + rng.next() % 7;
    let even = rng.expr(3);
    let odd = rng.expr(3);
    let source = format!(
        "module generated
fn step(x: u64, i: u64) -> u64 {{
    let delta = if i % 2 == 0 {{ {} }} else {{ {} }};
    (x *% 31) +% delta
}}
fn main() -> u64 {{
    let mut acc: u64 = {start};
    for i in 0..{rounds} {{ acc = step(acc, i); }}
    acc
}}
",
        even.source(),
        odd.source()
    );
    let expected = (0..rounds).fold(start, |x, i| {
        let expr = if i % 2 == 0 { &even } else { &odd };
        x.wrapping_mul(31).wrapping_add(expr.eval(x, i))
    });
    (source, expected)
}
