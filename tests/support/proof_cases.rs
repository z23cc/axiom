pub const CHANGED_TAKE: &str = "module m
fn g(take x: u64) ensures { x == 0 } { x = 0; }
fn f() -> u64 ensures |r| { r == 1 } { g(take 1); 0 }
fn main() -> u64 { f() }";

pub const MOVED_VECTOR: &str = "module m
fn eat(take w: Vec<u64>) { w.push(1); }
fn f(take v: Vec<u64>) requires { v.len() == 0 } ensures { v.len() == 0 } { eat(take v) }
fn main() { f(take []) }";

pub const NESTED_VECTOR: &str = "module m
fn f() -> bool ensures |r| { r } { let vv = [[1]]; let w = vv[0]; let n = w.len(); let mut z = vv[0]; z.clear(); w.len() == n }
fn main() -> bool { f() }";

pub const CLEAR_MAP: &str = "module m
table T { v: u64 }
struct R { a: u64 }
impl Drop for R { fn drop(self) uses { T } { T.insert(1); } }
fn f(mut m: Map<u64, R>) uses { T } ensures { T.len() == old(T.len()) } { m.clear(); }
fn main() -> u64 uses { T } { let mut m: Map<u64, R> = Map<u64, R>.new(); m[1] = new R { a: 1 }; f(mut m); T.len() }";

pub const GENERIC_DROP: &str = "module m
table T { v: u64 }
struct R<X> { a: X }
impl<X> Drop for R<X> { fn drop(self) uses { T } { T.insert(1); } }
fn f() uses { T } ensures { T.len() == old(T.len()) } { let r = new R<u64> { a: 1 }; }
fn main() -> u64 uses { T } { f(); T.len() }";

pub const METHOD_LOOP: &str = "module m
struct S { n: u64 }
impl S { fn m(k: u64) { for i in 0..k { 1 / i; } } }
fn f(k: u64) ensures { true } { S.m(k); }
fn main() { f(1) }";

pub const FAULTING_DROP: &str = "module m
struct D { n: u64 }
impl Drop for D { fn drop(self) { 1 / self.n; } }
fn f() ensures { true } { let d = new D { n: 0 }; }
fn main() { f() }";

pub const USER_NEW: &str = "module m
struct S { a: u64 }
impl S { fn newx() -> Vec<u64> { [1] } }
fn f() -> u64 ensures |r| { r == 0 } { S.newx().len() }
fn main() -> u64 { f() }";

pub const SHADOWED_PARAMETER: &str = "module m
fn g(mut r: u64) -> u64 ensures |r| { r == 5 } { r = 9; 5 }
fn f() -> u64 ensures |q| { q == 5 } { let mut x = 0; g(mut x); x }
fn main() -> u64 { f() }";

pub const SIGNED_JOIN: &str = "module m
fn f(u: u64) -> bool ensures |r| { r } { (if true { I64.from_bits(u) } else { -1 }) >= 0 }
fn main() -> bool { f(18446744073709551615) }";

pub const RECURSIVE_CLAUSE: &str = "module m
fn d() -> bool ensures { false } { d() }
fn f() -> u64 ensures |r| { d(), r == 1 } { 0 }
fn main() -> u64 { f() }";

pub const RECURSIVE_INVARIANT: &str = "module m
fn f() -> bool ensures { false } { while false invariant { f() } { } true }
fn main() -> bool { f() }";

pub const LOOP_CONDITION: &str = "module m
fn up(mut n: u64) -> bool requires { n == 0 } ensures |r| { n == 1, r } { n = 1; true }
fn f() ensures { false } { let mut n = 0; while up(mut n) invariant { n == 0 } decreases { n } { n = 0; } }
fn main() { f() }";

pub const CALLBACK: &str = "module m
effect E { fn op() -> u64; }
fn h() -> u64 uses { E } ensures { true } { E.op() }
fn f() -> u64 uses { E } decreases { 0 } { h() }
fn main() -> u64 { handle f() with E { op() => main() } }";
