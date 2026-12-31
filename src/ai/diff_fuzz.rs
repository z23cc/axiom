//! Deterministic differential compiler tests (`axiom diff-fuzz`).
//!
//! Compare reference and optimized AST execution with the host JIT, including the
//! result type and exact bits. Both ARM64 and x86_64 must emit machine code.

use crate::codegen_arm64::{compile_to_arm64_jit_words, JitValue};
use crate::codegen_x86_64::{compile_to_x86_64_jit_bytes, jit_run_native};
use crate::egraph::optimize_module;
use crate::json;
use crate::parser::parse_module;
use crate::runtime::{Interpreter, Value};
use std::collections::BTreeMap;
use std::time::Instant;

/// A generator of programs. The case index and the seed of a program are only valid for its suite.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Suite {
    #[default]
    Stress,
    Ownership,
}

impl Suite {
    pub const NAMES: &'static str = "stress, ownership";

    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "stress" => Ok(Suite::Stress),
            "ownership" => Ok(Suite::Ownership),
            _ => Err(format!("unknown suite '{name}' (one of: {})", Self::NAMES)),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Suite::Stress => "stress",
            Suite::Ownership => "ownership",
        }
    }

    fn family_count(self) -> usize {
        match self {
            Suite::Stress => 12,
            Suite::Ownership => crate::ai::ownership_fuzz::FAMILIES.len(),
        }
    }

    fn generate(self, case_idx: usize, seed: u64) -> (&'static str, String) {
        match self {
            Suite::Stress => generate_stress_program(case_idx, seed),
            Suite::Ownership => {
                crate::ai::ownership_fuzz::generate_ownership_program(case_idx, seed)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiffDivergence {
    pub case_index: usize,
    pub seed: u64,
    pub family: String,
    pub stage: String,
    pub expected: String,
    pub actual: String,
    pub source: String,
}

impl DiffDivergence {
    // Generation depends on both the case index and seed. Re-run the same
    // prefix, including a possible u64 wraparound in the original campaign.
    fn replay_command(&self, suite: Suite) -> String {
        let base = self.seed.wrapping_sub(self.case_index as u64);
        let suite = match suite {
            Suite::Stress => String::new(),
            _ => format!(" --suite {}", suite.name()),
        };
        format!(
            "axiom diff-fuzz{suite} --seed 0x{base:016x} --seeds {}",
            self.case_index + 1
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct DiffFuzzReport {
    pub suite: Suite,
    /// The number of programs of each family.
    pub families: BTreeMap<&'static str, usize>,
    pub programs_tested: usize,
    pub programs_passed: usize,
    pub ssa_direct_arm64_fns: usize,
    pub ssa_direct_x86_fns: usize,
    pub spilled_arm64_slots: usize,
    pub spilled_x86_slots: usize,
    pub unrolled_loops_verified: usize,
    pub f64_ops_verified: usize,
    pub divergences: Vec<DiffDivergence>,
    pub elapsed_ms: f64,
}

impl DiffFuzzReport {
    /// Whether at least one program ran, and all of them passed.
    pub fn all_clean(&self) -> bool {
        self.programs_tested > 0 && self.programs_tested == self.programs_passed
    }
}

pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }
    pub(super) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub(super) fn range(&mut self, lo: u64, hi_excl: u64) -> u64 {
        lo + (self.next_u64() % (hi_excl - lo).max(1))
    }
}

fn value_to_canonical_bits(v: &Value) -> Option<(u8, u64)> {
    match v {
        Value::U64(x) => Some((0, *x)),
        Value::I64(x) => Some((1, *x as u64)),
        Value::F64(x) => Some((2, x.to_bits())),
        Value::Bool(b) => Some((3, u64::from(*b))),
        _ => None,
    }
}

fn jit_to_canonical_bits(v: &JitValue) -> (u8, u64) {
    match v {
        JitValue::U64(x) => (0, *x),
        JitValue::I64(x) => (1, *x as u64),
        JitValue::F64(x) => (2, x.to_bits()),
        JitValue::Bool(b) => (3, u64::from(*b)),
    }
}

/// Generate a deterministic, valid, terminating, overflow-safe Axiom stress program for `seed`.
pub fn generate_stress_program(case_idx: usize, seed: u64) -> (&'static str, String) {
    let mut rng = Rng::new(seed ^ ((case_idx as u64).wrapping_mul(0x517c_c1b7_2722_0a95)));
    // Alternate the secondary branch cases across two rounds while retaining
    // the original spill, unroll and floating-point workloads.
    match case_idx % 16 {
        0 | 5 | 10 => (
            "high_reg_pressure_spill",
            gen_high_pressure_spill(&mut rng, case_idx),
        ),
        1 | 6 | 11 => (
            "unroll_4x_inlining_gvn_licm",
            gen_unroll_inlining_gvn(&mut rng, case_idx),
        ),
        2 | 7 => (
            "ieee754_f64_loops_and_branches",
            gen_f64_stress(&mut rng, case_idx),
        ),
        3 if case_idx % 32 == 3 => (
            "signed_i64_diamond_phis",
            gen_signed_i64_diamond(&mut rng, case_idx),
        ),
        4 | 9 => (
            "nested_calls_callee_saved_spills",
            gen_nested_calls_spill(&mut rng, case_idx),
        ),
        12 => (
            "full_ssa_nested_struct_and_mut",
            gen_nested_struct_mut(&mut rng, case_idx),
        ),
        13 => (
            "full_ssa_payload_enum_match_guards",
            gen_payload_enum_match(&mut rng, case_idx),
        ),
        14 => (
            "full_ssa_vec_cond_take_and_drop",
            gen_vec_cond_take_drop(&mut rng, case_idx),
        ),
        15 => (
            "full_ssa_generics_mixed_signedness",
            gen_generics_mixed_signedness(&mut rng, case_idx),
        ),
        8 if case_idx % 32 == 8 => (
            "short_circuit_mut_bool",
            gen_short_circuit(&mut rng, case_idx),
        ),
        3 => ("tuple_str_match", gen_tuple_str_match(&mut rng, case_idx)),
        8 => (
            "capturing_vec_chain",
            gen_capturing_vec_chain(&mut rng, case_idx),
        ),
        _ => unreachable!(),
    }
}

fn gen_high_pressure_spill(rng: &mut Rng, idx: usize) -> String {
    let nvars = rng.range(20, 27) as usize;
    let trips = rng.range(3, 14);
    let mut s = format!(
        "module fuzz_spill_{}\n\nfn spill_kernel(seed: u64, n: u64) -> u64 {{\n",
        idx
    );
    // Create 20..26 simultaneously live variables so BOTH ARM64 (16 GPRs) & x86_64 (9 GPRs) MUST spill!
    for v in 0..nvars {
        let c1 = rng.range(1, 251);
        let c2 = rng.range(1, 97);
        s.push_str(&format!(
            "    let mut v{}: u64 = ((seed + {}) * {}) & 65535;\n",
            v, c1, c2
        ));
    }
    s.push_str("    for i in 0..n {\n");
    let a = rng.range(0, nvars as u64) as usize;
    let b = (a + 7) % nvars;
    let c = (a + 13) % nvars;
    let k = rng.range(3, 31);
    s.push_str(&format!(
        "        let t: u64 = ((v{} ^ v{}) + i * {}) & 65535;\n",
        a, b, k
    ));
    s.push_str(&format!("        v{} = (v{} + t) & 1048575;\n", a, a));
    s.push_str(&format!("        v{} = (v{} ^ (t + 1)) & 1048575;\n", c, c));
    s.push_str("    }\n");
    // Combine ALL variables at the end so NONE expire early!
    s.push_str("    let mut acc: u64 = 0;\n");
    for v in 0..nvars {
        let op = match rng.range(0, 3) {
            0 => "+",
            1 => "^",
            _ => "+",
        };
        if op == "^" {
            s.push_str(&format!("    acc = (acc ^ v{}) + {};\n", v, v + 1));
        } else {
            s.push_str(&format!("    acc = acc + v{};\n", v));
        }
    }
    s.push_str("    acc\n}\n\n");
    let seed_arg = rng.range(1, 5000);
    s.push_str(&format!(
        "fn main() -> u64 {{\n    spill_kernel({}, {})\n}}\n",
        seed_arg, trips
    ));
    s
}

fn gen_unroll_inlining_gvn(rng: &mut Rng, idx: usize) -> String {
    let m1 = rng.range(3, 199);
    let sh = rng.range(1, 5);
    let mask = (1u64 << rng.range(4, 12)) - 1;
    let inv_k = rng.range(2, 41);
    let dead_flag = rng.range(10, 50);
    // Cover critical 4x unroll boundaries: 0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 23
    let edge_trips = [0u64, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 15, 16, 17, 23];
    let n1 = edge_trips[(rng.next_u64() as usize) % edge_trips.len()];
    let n2 = edge_trips[(rng.next_u64() as usize) % edge_trips.len()];
    let salt = rng.range(1, 999);
    format!(
        "module fuzz_unroll_{idx}\n\n\
        fn step_{idx}(acc: u64, x: u64, salt: u64) -> u64 {{\n\
            let k: u64 = ((x * {m1} + salt) ^ (acc >> {sh})) & {mask};\n\
            (acc ^ k) + (x & 15) + 1\n\
        }}\n\n\
        fn loop_{idx}(n: u64, a: u64, b: u64) -> u64 {{\n\
            let mut acc: u64 = 17;\n\
            let mode: u64 = {dead_flag} + 2;\n\
            for i in 0..n {{\n\
                let inv1: u64 = (a * {inv_k} + b) & 4095;\n\
                let inv2: u64 = (b + a * {inv_k}) & 4095;\n\
                let dead_v: u64 = i * 997 + 13;\n\
                if mode == {mode_eq} {{\n\
                    acc = step_{idx}(acc, i, inv1 ^ inv2);\n\
                }} else {{\n\
                    acc = acc + dead_v;\n\
                }}\n\
            }}\n\
            acc\n\
        }}\n\n\
        fn main() -> u64 {{\n\
            loop_{idx}({n1}, {salt}, 7) + loop_{idx}({n2}, {salt}, 13)\n\
        }}\n",
        mode_eq = dead_flag + 2
    )
}

fn gen_f64_stress(rng: &mut Rng, idx: usize) -> String {
    // Use exact dyadic binary64 floats for 100% bit-exact IEEE-754 parity across every engine!
    let dyadics = ["0.25", "0.5", "0.75", "1.25", "1.5", "2.5", "3.25", "0.125"];
    let d0 = dyadics[(rng.next_u64() as usize) % dyadics.len()];
    let d1 = dyadics[(rng.next_u64() as usize) % dyadics.len()];
    let d2 = dyadics[(rng.next_u64() as usize) % dyadics.len()];
    let trips = rng.range(0, 18);
    let cmp_ops = ["<", "<=", ">", ">=", "!="];
    let cop = cmp_ops[(rng.next_u64() as usize) % cmp_ops.len()];
    format!(
        "module fuzz_f64_{idx}\n\n\
        fn fp_step(acc: f64, scale: f64, bias: f64) -> f64 {{\n\
            let t: f64 = acc * scale + bias;\n\
            if t {cop} 64.0 {{\n\
                t + 0.5\n\
            }} else {{\n\
                (t - 32.0) * 0.5\n\
            }}\n\
        }}\n\n\
        fn fp_kernel(n: u64, init: f64) -> f64 {{\n\
            let mut acc: f64 = init;\n\
            let mut neg_acc: f64 = -init;\n\
            for i in 0..n {{\n\
                acc = acc * 0.5 + {d0};\n\
                neg_acc = neg_acc * 0.5 - {d1};\n\
            }}\n\
            let combined: f64 = fp_step(acc - neg_acc, {d2}, 1.25);\n\
            combined / 2.0\n\
        }}\n\n\
        fn main() -> f64 {{\n\
            fp_kernel({trips}, {d1})\n\
        }}\n"
    )
}

fn gen_signed_i64_diamond(rng: &mut Rng, idx: usize) -> String {
    let a0 = (rng.range(0, 200) as i64) - 100;
    let b0 = (rng.range(0, 200) as i64) - 100;
    let d = rng.range(2, 13) as i64;
    let thresh = (rng.range(0, 60) as i64) - 30;
    let iters = rng.range(1, 14) as i64;
    let bias = rng.range(0, 32);
    let shift = rng.range(1, 5);
    format!(
        "module fuzz_i64_{idx}\n\n\
        fn signed_kernel(a: i64, b: i64, limit: i64) -> i64 {{\n\
            let bias: i64 = {bias};\n\
            let mut x: i64 = a;\n\
            let mut y: i64 = -b;\n\
            let mut i: i64 = 0;\n\
            while i < limit {{\n\
                let mut delta: i64 = 0;\n\
                if x < {thresh} {{\n\
                    if y >= 0 {{\n\
                        delta = (x - y) / {d} + 3;\n\
                    }} else {{\n\
                        delta = (y - x) % {d} - 5;\n\
                    }}\n\
                }} else {{\n\
                    delta = -(x % {d}) + (y / {d});\n\
                }}\n\
                x = x +% delta;\n\
                y = y -% ((delta -% bias) >> {shift});\n\
                i = i + 1;\n\
            }}\n\
            x *% 3 -% y\n\
        }}\n\n\
        fn main() -> i64 {{\n\
            signed_kernel({a0}, {b0}, {iters})\n\
        }}\n"
    )
}

fn gen_nested_calls_spill(rng: &mut Rng, idx: usize) -> String {
    let k1 = rng.range(1, 70);
    let k2 = rng.range(1, 70);
    let k3 = rng.range(1, 70);
    let k4 = rng.range(1, 70);
    // Keep 14 locals live ACROSS multiple non-inlined function calls (forcing callee-saved spilling on x86_64 & ARM64!)
    let mut s = format!(
        "module fuzz_calls_{idx}\n\n\
        fn big_callee(a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {{\n\
            let t0: u64 = (a + b) & 65535;\n\
            let t1: u64 = (c ^ d) & 65535;\n\
            let t2: u64 = (e * 3 + t0) & 65535;\n\
            let t3: u64 = (t1 + t2) & 65535;\n\
            let t4: u64 = (t3 ^ a) & 65535;\n\
            let t5: u64 = (t4 + b) & 65535;\n\
            let t6: u64 = (t5 ^ c) & 65535;\n\
            let t7: u64 = (t6 + d) & 65535;\n\
            let t8: u64 = (t7 ^ e) & 65535;\n\
            let t9: u64 = (t8 + t0 + t1) & 65535;\n\
            t9 + t2 + t3\n\
        }}\n\n\
        fn caller_kernel(x: u64, y: u64) -> u64 {{\n"
    );
    for v in 0..14usize {
        let m = rng.range(2, 19);
        s.push_str(&format!(
            "    let p{}: u64 = ((x + {}) * {} + y) & 65535;\n",
            v,
            v + 1,
            m
        ));
    }
    s.push_str("    let r1: u64 = big_callee(p0, p1, p2, p3, p4);\n");
    s.push_str("    let r2: u64 = big_callee(p5, p6, p7, p8, r1 & 65535);\n");
    s.push_str("    let r3: u64 = big_callee(p9, p10, p11, p12, p13);\n");
    s.push_str("    let mut sum: u64 = r1 + r2 + r3;\n");
    for v in 0..14usize {
        s.push_str(&format!("    sum = sum + p{};\n", v));
    }
    s.push_str("    sum\n}\n\n");
    s.push_str(&format!(
        "fn main() -> u64 {{\n    caller_kernel({}, {}) + caller_kernel({}, {})\n}}\n",
        k1, k2, k3, k4
    ));
    s
}

/// Family 5: Full-SSA Nested Structs + `mut` Param Write-Back + Loop + IEEE-754 f64.
fn gen_nested_struct_mut(rng: &mut Rng, idx: usize) -> String {
    let n = rng.range(4, 15);
    let init_a = rng.range(5, 80) as i64 - 40;
    let step_a = rng.range(1, 9) as i64;
    let init_tag = rng.range(1, 50);
    let scale = rng.range(1, 7) as f64 * 0.5;
    format!(
        "module fuzz_f5_{idx}\n\
         struct Inner {{ a: i64, b: f64 }}\n\
         struct Outer {{ inner: Inner, tag: u64 }}\n\
         fn step_outer(mut o: Outer, k: u64) -> i64 {{\n\
             let mut next_a: i64 = o.inner.a + {step_a};\n\
             if (k & 1) == 0 {{\n\
                 next_a = next_a - 3;\n\
             }} else {{\n\
                 next_a = next_a + 2;\n\
             }}\n\
             let next_b: f64 = o.inner.b + {scale:.1};\n\
             o.inner = new Inner {{ a: next_a, b: next_b }};\n\
             o.tag = o.tag + k + 1;\n\
             o.inner.a\n\
         }}\n\
         fn main() -> i64 {{\n\
             let mut o = new Outer {{ inner: new Inner {{ a: {init_a}, b: 1.5 }}, tag: {init_tag} }};\n\
             let mut acc: i64 = 0;\n\
             let mut i: u64 = 0;\n\
             while i < {n} {{\n\
                 acc = acc + step_outer(mut o, i);\n\
                 i = i + 1;\n\
             }}\n\
             let bonus: i64 = if o.inner.b > 3.0 {{ 17 }} else {{ -11 }};\n\
             acc + o.inner.a + bonus + (o.tag % 97)\n\
         }}\n"
    )
}

/// Family 6: Full-SSA Payload Enum + Match Guards + Variable Binding + Early Return.
fn gen_payload_enum_match(rng: &mut Rng, idx: usize) -> String {
    let n = rng.range(5, 16);
    let thresh = rng.range(3, 12) as i64;
    let bias = rng.range(1, 25) as i64;
    format!(
        "module fuzz_f6_{idx}\n\
         enum Packet {{\n\
             Signed {{ v: i64 }},\n\
             Raw {{ u: u64 }},\n\
             Empty,\n\
         }}\n\
         fn eval_pkt(p: Packet, k: i64) -> i64 {{\n\
             if k == 0 {{\n\
                 return {bias} + 3;\n\
             }}\n\
             match p {{\n\
                 Packet.Signed as s if s.v < -{thresh} => s.v / 2 - k,\n\
                 Packet.Signed as s => s.v * 3 + {bias},\n\
                 Packet.Raw as r if r.u > 20 => (r.u % 19) - k,\n\
                 Packet.Raw as r => r.u + 5,\n\
                 Packet.Empty => -7,\n\
             }}\n\
         }}\n\
         fn main() -> i64 {{\n\
             let mut sum: i64 = 0;\n\
             let mut i: i64 = 0;\n\
             let mut uval: u64 = 4;\n\
             while i < {n} {{\n\
                 let rem: i64 = i % 3;\n\
                 let p: Packet = if rem == 0 {{\n\
                     new Packet.Signed {{ v: (i * 5) - 30 }}\n\
                 }} else {{\n\
                     if rem == 1 {{\n\
                         new Packet.Raw {{ u: uval }}\n\
                     }} else {{\n\
                         Packet.Empty\n\
                     }}\n\
                 }};\n\
                 sum = sum + eval_pkt(p, i - 4);\n\
                 i = i + 1;\n\
                 uval = uval + 7;\n\
             }}\n\
             sum\n\
         }}\n"
    )
}

/// Family 7: Full-SSA `Vec` + Conditional `take` Ownership Moves + Zero-Leak Telemetry Check.
fn gen_vec_cond_take_drop(rng: &mut Rng, idx: usize) -> String {
    let n = rng.range(4, 14);
    let take_bit = rng.range(0, 2);
    let seed_mul = rng.range(3, 19);
    format!(
        "module fuzz_f7_{idx}\n\
         fn consume_vec(take v: Vec<u64>) -> u64 {{\n\
             let mut s: u64 = 0;\n\
             let mut i: u64 = 0;\n\
             let len: u64 = v.len();\n\
             while i < len {{\n\
                 s = s + v.get(i);\n\
                 i = i + 1;\n\
             }}\n\
             s + len\n\
         }}\n\
         fn run_once(k: u64) -> u64 {{\n\
             let mut v = Vec.new();\n\
             let mut i: u64 = 0;\n\
             while i < {n} {{\n\
                 v.push((i * {seed_mul} + k) & 255);\n\
                 i = i + 1;\n\
             }}\n\
             let mut out: u64 = 0;\n\
             if (k & 1) == {take_bit} {{\n\
                 out = consume_vec(take v);\n\
             }} else {{\n\
                 out = v.get(0) + v.get(v.len() - 1) + v.len();\n\
             }}\n\
             out\n\
         }}\n\
         fn main() -> u64 uses {{ Mem }} {{\n\
             let before: u64 = Mem.live_allocs();\n\
             let mut total: u64 = 0;\n\
             let mut k: u64 = 0;\n\
             while k < 6 {{\n\
                 total = total + run_once(k);\n\
                 k = k + 1;\n\
             }}\n\
             let after: u64 = Mem.live_allocs();\n\
             if after == before {{ total }} else {{ 999999999 }}\n\
         }}\n"
    )
}

/// Family 8: Full-SSA Generic Functions + Signed `i64` / Unsigned `u64` / `f64` Exact Typing.
fn gen_generics_mixed_signedness(rng: &mut Rng, idx: usize) -> String {
    let neg_a = -(rng.range(10, 200) as i64);
    let neg_b = -(rng.range(3, 17) as i64);
    let u_a = rng.range(10, 300);
    let u_b = rng.range(2, 13);
    let fl = rng.range(1, 9) as f64 * 0.5;
    let pick_flag = if rng.range(0, 2) == 0 {
        "true"
    } else {
        "false"
    };
    format!(
        "module fuzz_f8_{idx}\n\
         fn id<T>(x: T) -> T {{ x }}\n\
         fn pick<T>(flag: bool, a: T, b: T) -> T {{\n\
             if flag {{ a }} else {{ b }}\n\
         }}\n\
         fn signed_mix(a: i64, b: i64) -> i64 {{\n\
             let chosen = pick({pick_flag}, a, a - 15);\n\
             let q = id(chosen) / b;\n\
             let r = id(chosen) % b;\n\
             q * 10 + r\n\
         }}\n\
         fn main() -> i64 {{\n\
             let s = signed_mix({neg_a}, {neg_b});\n\
             let u = id({u_a}) / id({u_b});\n\
             let f = pick(true, {fl:.1}, 2.5) + id(1.5);\n\
             let f_tag: i64 = if f > 3.0 {{ 100 }} else {{ -100 }};\n\
             s + u + f_tag\n\
         }}\n"
    )
}

fn gen_short_circuit(rng: &mut Rng, idx: usize) -> String {
    let start = rng.range(0, 1000);
    let lhs = rng.range(1, 31);
    let rhs = rng.range(32, 63);
    let expected = rng.range(0, 2) != 0;
    format!(
        r#"module fuzz_short_{idx}
fn hit(mut n: u64, delta: u64) -> bool {{
    n = n + delta;
    true
}}
fn visit(gate: bool) -> bool {{
    let mut n: u64 = {start};
    let a = gate && hit(mut n, {lhs});
    let b = gate || hit(mut n, {rhs});
    let delta: u64 = if gate {{ {lhs} }} else {{ {rhs} }};
    n == {start} + delta && a == gate && b
}}
fn main() -> bool {{
    let ok = visit(true) && visit(false);
    ok == {expected}
}}
"#
    )
}

fn gen_tuple_str_match(rng: &mut Rng, idx: usize) -> String {
    let a = rng.range(1, 100);
    let b = rng.range(1, 100);
    let k = rng.range(2, 17);
    format!(
        r#"module fuzz_patterns_{idx}
fn score(cmd: str, a: u64, b: u64) -> u64 {{
    let weight: u64 = match cmd {{
        "get" => 1,
        "set" => {k},
        _ => 100,
    }};
    let pair = (a, b);
    match pair {{
        (0, let y) => weight + y,
        (let x, 0) => weight * x,
        (let x, let y) => weight * x + y,
    }}
}}
fn main() -> u64 {{
    score("set", {a}, 0) + score("get", 0, {b}) + score("other", {a}, {b})
}}
"#
    )
}

fn gen_capturing_vec_chain(rng: &mut Rng, idx: usize) -> String {
    let length = rng.range(0, 24);
    let scale = rng.range(2, 20);
    let bias = rng.range(1, 100);
    let cutoff = rng.range(0, length + 1) * scale + bias;
    format!(
        r#"module fuzz_capture_{idx}
fn main() -> u64 {{
    let mut v = Vec.new();
    for i in 0..{length} {{ v.push(i); }}
    let scale: u64 = {scale};
    let bias: u64 = {bias};
    let cutoff: u64 = {cutoff};
    let transform = |x| x * scale + bias;
    let mapped = v.map(transform);
    let selected = mapped.filter(|x| x >= cutoff);
    let total = selected.fold(0, |acc, x| acc + x + bias);
    total + selected.len()
}}
"#
    )
}

/// Run a prefix of the deterministic generator schedule.
pub fn run_differential_fuzz(count: usize, base_seed: u64) -> DiffFuzzReport {
    run_suite(Suite::Stress, count, base_seed)
}

/// Run a prefix of the deterministic generator schedule of `suite`.
pub fn run_suite(suite: Suite, count: usize, base_seed: u64) -> DiffFuzzReport {
    let t0 = Instant::now();
    let mut report = DiffFuzzReport {
        suite,
        programs_tested: count,
        ..Default::default()
    };
    for idx in 0..count {
        let seed = base_seed.wrapping_add(idx as u64);
        let (family, src) = suite.generate(idx, seed);
        *report.families.entry(family).or_default() += 1;
        match check_case(&mut report, seed, &src) {
            Ok(()) => report.programs_passed += 1,
            Err((stage, expected, actual)) => report.divergences.push(DiffDivergence {
                case_index: idx,
                seed,
                family: family.into(),
                stage: stage.into(),
                expected,
                actual,
                source: src,
            }),
        }
    }
    report.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    report
}

fn check_case(
    report: &mut DiffFuzzReport,
    seed: u64,
    src: &str,
) -> Result<(), (&'static str, String, String)> {
    let m = parse_module(src).map_err(|e| ("parse", "valid generated module".into(), e.message))?;
    let check = crate::check::check_module(&m);
    if let Some(error) = check.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err((
            "tier0",
            "well-typed generated module".into(),
            format!(
                "{} at {}:{}: {}",
                error.code, error.line, error.col, error.message
            ),
        ));
    }

    let ref_val = Interpreter::new(&m, seed)
        .call_fn("main", &mut [])
        .map_err(|f| ("interp_ref", "clean execution".into(), f.display()))?;
    let ref_bits = value_to_canonical_bits(&ref_val)
        .ok_or_else(|| ("interp_ref", "scalar result".into(), ref_val.display()))?;

    let mut m_opt = m.clone();
    optimize_module(&mut m_opt);
    let opt_val = Interpreter::new(&m_opt, seed)
        .call_fn("main", &mut [])
        .map_err(|f| ("ssa_opt_ast_fault", ref_val.display(), f.display()))?;
    if value_to_canonical_bits(&opt_val) != Some(ref_bits) {
        return Err((
            "ssa_opt_ast_vs_ref",
            format!("{ref_val:?}"),
            format!("{opt_val:?}"),
        ));
    }

    let arm = compile_to_arm64_jit_words(&m)
        .map_err(|e| ("arm64_codegen", "clean ARM64 emit".into(), e))?;
    report.ssa_direct_arm64_fns += arm.ssa_direct_fns;
    report.spilled_arm64_slots += arm.ssa_spills_used;
    report.unrolled_loops_verified += arm.ssa_loops_unrolled;
    report.f64_ops_verified += arm.ssa_f64_ops;

    let x86 = compile_to_x86_64_jit_bytes(&m)
        .map_err(|e| ("x86_64_codegen", "clean x86_64 emit".into(), e))?;
    report.ssa_direct_x86_fns += x86.ssa_direct_fns;
    report.spilled_x86_slots += x86.ssa_spills_used;
    report.f64_ops_verified += x86.ssa_f64_ops;

    let jr =
        jit_run_native(&m).map_err(|e| ("native_jit_exec", ref_val.display(), e.to_string()))?;
    let jit_bits = jit_to_canonical_bits(&jr.value);
    if jit_bits != ref_bits {
        return Err((
            "native_jit_vs_ref",
            format!("{ref_val:?} (bits=0x{:016x})", ref_bits.1),
            format!("{:?} (bits=0x{:016x})", jr.value, jit_bits.1),
        ));
    }
    Ok(())
}

pub fn render_diff_fuzz_json(rep: &DiffFuzzReport) -> String {
    let divs: Vec<String> = rep
        .divergences
        .iter()
        .map(|d| {
            format!(
                "{{\"seed\": {}, \"family\": {}, \"stage\": {}, \"expected\": {}, \"actual\": {}, \"case_index\": {}, \"source\": {}, \"replay\": {}}}",
                d.seed,
                json::esc(&d.family),
                json::esc(&d.stage),
                json::esc(&d.expected),
                json::esc(&d.actual),
                d.case_index,
                json::esc(&d.source),
                json::esc(&d.replay_command(rep.suite))
            )
        })
        .collect();
    let families: Vec<String> = (rep.families.iter())
        .map(|(family, programs)| format!("{}: {programs}", json::esc(family)))
        .collect();
    format!(
        "{{\n  \"suite\": \"{}\",\n  \"families\": {{{}}},\n  \"all_clean\": {},\n  \"programs_tested\": {},\n  \"programs_passed\": {},\n  \"ssa_direct_arm64_fns\": {},\n  \"ssa_direct_x86_fns\": {},\n  \"spilled_arm64_slots\": {},\n  \"spilled_x86_slots\": {},\n  \"unrolled_loops_verified\": {},\n  \"f64_ops_verified\": {},\n  \"elapsed_ms\": {:.2},\n  \"divergences\": {}\n}}",
        rep.suite.name(),
        families.join(", "),
        rep.all_clean(),
        rep.programs_tested,
        rep.programs_passed,
        rep.ssa_direct_arm64_fns,
        rep.ssa_direct_x86_fns,
        rep.spilled_arm64_slots,
        rep.spilled_x86_slots,
        rep.unrolled_loops_verified,
        rep.f64_ops_verified,
        rep.elapsed_ms,
        json::raw_array(&divs)
    )
}

pub fn render_diff_fuzz_human(rep: &DiffFuzzReport) -> String {
    let mut out = format!(
        "=== Axiom Differential Compiler Fuzzer ({} Families) ===\n  Suite:              {}\n",
        rep.suite.family_count(),
        rep.suite.name()
    );
    for (family, programs) in &rep.families {
        out.push_str(&format!("    {family}: {programs}\n"));
    }
    out.push_str(&format!(
        "  Programs Passed:    {}/{} ({:.2} ms)\n  SSA-Direct Fns:     ARM64={} | x86_64={}\n  Spill Slots Used:   ARM64={} | x86_64={}\n  4× Unrolled Loops:  {}\n  IEEE-754 f64 Ops:   {}\n  Divergences Found:  {}\n",
        rep.programs_passed,
        rep.programs_tested,
        rep.elapsed_ms,
        rep.ssa_direct_arm64_fns,
        rep.ssa_direct_x86_fns,
        rep.spilled_arm64_slots,
        rep.spilled_x86_slots,
        rep.unrolled_loops_verified,
        rep.f64_ops_verified,
        rep.divergences.len()
    ));
    for d in rep.divergences.iter().take(5) {
        out.push_str(&format!(
            "  ✗ DIVERGENCE [seed={} family={} stage={}]: expected={} actual={}\n    Replay: {}\n",
            d.seed,
            d.family,
            d.stage,
            d.expected,
            d.actual,
            d.replay_command(rep.suite)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn generated_cycle_is_reproducible_and_well_typed() {
        let mut families = BTreeSet::new();
        for idx in 0..32 {
            let seed = (u64::MAX - 15).wrapping_add(idx as u64);
            let (family, src) = generate_stress_program(idx, seed);
            let repeated = generate_stress_program(idx, seed);
            assert_eq!((family, &src), (repeated.0, &repeated.1));
            let module = parse_module(&src).unwrap();
            let checked = crate::check::check_module(&module);
            assert!(!checked.has_errors(), "{family}: {:?}", checked.diagnostics);
            families.insert(family);
        }
        assert_eq!(families.len(), 12);
    }

    #[test]
    fn invalid_or_uncomparable_programs_report_the_failing_stage() {
        let mut report = DiffFuzzReport::default();
        for (source, stage) in [
            ("module m\nfn main() -> u64 { undefined_name }", "tier0"),
            ("module m\nfn main() -> str { \"hi\" }", "interp_ref"),
        ] {
            let err = check_case(&mut report, 0, source).unwrap_err();
            assert_eq!(err.0, stage, "{err:?}");
        }
    }

    #[test]
    fn divergence_includes_exact_source_and_replay_after_seed_wraparound() {
        let (family, source) = generate_stress_program(19, 0);
        let report = DiffFuzzReport {
            programs_tested: 20,
            programs_passed: 19,
            divergences: vec![DiffDivergence {
                case_index: 19,
                seed: 0,
                family: family.into(),
                stage: "native_jit_vs_ref".into(),
                expected: "1".into(),
                actual: "2".into(),
                source: source.clone(),
            }],
            ..Default::default()
        };
        let json: serde_json::Value =
            serde_json::from_str(&render_diff_fuzz_json(&report)).unwrap();
        let failure = &json["divergences"][0];
        let replay = "axiom diff-fuzz --seed 0xffffffffffffffed --seeds 20";
        assert_eq!(json["all_clean"], false);
        assert_eq!(failure["source"], source);
        assert_eq!(failure["case_index"], 19);
        assert_eq!(failure["replay"], replay);
        assert!(render_diff_fuzz_human(&report).contains(replay));

        let report = DiffFuzzReport {
            suite: Suite::Ownership,
            ..report
        };
        let replay = "axiom diff-fuzz --suite ownership --seed 0xffffffffffffffed --seeds 20";
        assert!(render_diff_fuzz_human(&report).contains(replay));
        assert!(render_diff_fuzz_json(&report).contains(replay));
    }
}
