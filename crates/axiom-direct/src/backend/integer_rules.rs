//! Translation checks for the integer guards. Decode the condition chosen by
//! each emitter, then ask for operands on which it disagrees with the range
//! of the widened source operation. This models the specified flag semantics,
//! not register allocation or the entire instruction set.
use crate::ast::BinOp;
use crate::backend::integer::*;
use crate::backend::{codegen_ssa_arm64 as arm, codegen_ssa_x86_64 as x86};
use crate::verify::solver::query;

fn check(body: &str, expected: &str) {
    let script = format!(
        "(set-logic QF_BV)
        (set-option :timeout 60000)
        (declare-const x (_ BitVec 64))
        (declare-const y (_ BitVec 64))
        {body}
        (check-sat)"
    );
    assert_eq!(query(&script, None).unwrap().status, expected, "{script}");
}

#[test]
fn arithmetic_flags_match_wide_integer_ranges() {
    use BinOp::*;
    for (op, signed, arm_prefix, x86_prefix) in [
        (Add, false, &[0xab01_0000][..], &[0x48, 0x01, 0xc8][..]),
        (Add, true, &[0xab01_0000], &[0x48, 0x01, 0xc8]),
        (Sub, false, &[0xeb01_0000], &[0x48, 0x29, 0xc8]),
        (Sub, true, &[0xeb01_0000], &[0x48, 0x29, 0xc8]),
        (
            Mul,
            false,
            &[0x9bc1_7c11, 0x9b01_7c00, 0xf100_023f],
            &[0x48, 0xf7, 0xe1],
        ),
        (
            Mul,
            true,
            &[0x9b41_7c11, 0x9b01_7c00, 0xeb80_fe3f],
            &[0x48, 0x0f, 0xaf, 0xc1],
        ),
    ] {
        assert!(needs_check(op, None));
        let (mut a, mut p, mut b, mut q) = (vec![], vec![], vec![], vec![]);
        arm::checked_binop(&mut a, &mut p, op, signed, [0, 0, 1]);
        x86::checked_binop(&mut b, &mut q, op, signed);
        let fault = if op == Sub && !signed {
            Fault::Underflow
        } else {
            Fault::Overflow
        };
        assert_eq!(p, [(arm_prefix.len() + 1, fault.label().to_string())]);
        assert_eq!(q, [(x86_prefix.len() + 2, fault.label().to_string())]);
        assert!(a.starts_with(arm_prefix));
        assert!(b.starts_with(x86_prefix));
        assert_eq!(a[arm_prefix.len()] & !15, 0x54000040); // B.cond +8
        assert_eq!(b[x86_prefix.len()], 0x0f);
        let arith = match op {
            Add => "bvadd",
            Sub => "bvsub",
            Mul => "bvmul",
            _ => unreachable!(),
        };
        let ext = if signed { "sign_extend" } else { "zero_extend" };
        let product_flag = if signed {
            "(distinct hi (bvashr lo (_ bv63 64)))"
        } else {
            "(distinct hi (_ bv0 64))"
        };
        let overflow = match op {
            Add => "(and (= sx sy) (distinct sx sr))",
            Sub => "(and (distinct sx sy) (distinct sx sr))",
            _ => product_flag,
        };
        // The ARM branch skips the trap. x86 branches directly to the trap.
        let arm_trap = match a[arm_prefix.len()] & 15 {
            7 => overflow,
            3 => "(bvult lo x)",
            2 => "(bvult x y)",
            0 if op == Mul => product_flag,
            cc => panic!("unexpected ARM condition {cc}"),
        };
        let x86_trap = match b[x86_prefix.len() + 1] {
            0x80 => overflow,
            0x82 if op == Add => "(bvult lo x)",
            0x82 => "(bvult x y)",
            cc => panic!("unexpected x86 condition {cc}"),
        };
        check(
            &format!(
                "
            (define-fun wide () (_ BitVec 128) ({arith} ((_ {ext} 64) x) ((_ {ext} 64) y)))
            (define-fun lo () (_ BitVec 64) ((_ extract 63 0) wide))
            (define-fun hi () (_ BitVec 64) ((_ extract 127 64) wide))
            (define-fun sx () (_ BitVec 1) ((_ extract 63 63) x))
            (define-fun sy () (_ BitVec 1) ((_ extract 63 63) y))
            (define-fun sr () (_ BitVec 1) ((_ extract 63 63) lo))
            (define-fun trap () Bool (distinct wide ((_ {ext} 64) lo)))
            (assert (or (distinct trap {arm_trap}) (distinct trap {x86_trap})
                        (distinct lo ({arith} x y))))"
            ),
            "unsat",
        );
    }
}

#[test]
fn division_guards_and_strength_reductions() {
    use BinOp::*;
    for op in [Div, Mod] {
        assert!(needs_check(op, Some(0)));
        for signed in [false, true] {
            let (mut a, mut p, mut b, mut q) = (vec![], vec![], vec![], vec![]);
            arm::checked_binop(&mut a, &mut p, op, signed, [0, 0, 1]);
            x86::checked_binop(&mut b, &mut q, op, signed);
            assert_eq!(&a[..2], &[0xf100_003f, 0x5400_0041]); // cmp x1,0; b.ne
            assert_eq!(&b[..5], &[0x48, 0x85, 0xc9, 0x0f, 0x84]); // test rcx,rcx; jz
            assert_eq!(p, [(2, Fault::Zero.label().to_string())]);
            assert_eq!(q, [(5, Fault::Zero.label().to_string())]);
            assert_eq!(a[3] & !31, if signed { 0x9ac1_0c00 } else { 0x9ac1_0800 });
        }
    }
    check(
        "(assert (or (distinct (bvsdiv x #xffffffffffffffff) (bvneg x))
               (distinct (bvsrem x #xffffffffffffffff) (_ bv0 64))))",
        "unsat",
    );
    for shift in 0..64 {
        let divisor = 1u64 << shift;
        check(
            &format!(
                "(assert (or
            (distinct (bvudiv x (_ bv{divisor} 64)) (bvlshr x (_ bv{shift} 64)))
            (distinct (bvurem x (_ bv{divisor} 64)) (bvand x (_ bv{} 64)))))",
                divisor - 1
            ),
            "unsat",
        );
    }
    // Negative control. Truncating signed division cannot use this rewrite.
    check(
        "(assert (distinct (bvsdiv x (_ bv2 64)) (bvashr x (_ bv1 64))))",
        "sat",
    );
}

/// axiom_checked_reduce splits each u64 into two 32-bit limbs. Combining
/// partial sums is exact and the final range test catches precisely the
/// scalar faults. This depends on unsigned inputs.
#[test]
fn checked_simd_reduction_preserves_carries_and_faults() {
    // Even after folding all lanes, a chunk has at most UINT32_MAX limbs.
    let limit = u128::from(u32::MAX).pow(2);
    assert!(limit < (1 << 64));
    assert!((limit << 32) + limit < (1 << 96));
    check(
        "(define-fun lo ((v (_ BitVec 64))) (_ BitVec 64) (bvand v #x00000000ffffffff))
         (define-fun hi ((v (_ BitVec 64))) (_ BitVec 64) (bvlshr v (_ bv32 64)))
         (define-fun wide ((v (_ BitVec 64))) (_ BitVec 128) ((_ zero_extend 64) v))
         (define-fun sum () (_ BitVec 128)
            (bvadd (bvshl (wide (bvadd (hi x) (hi y))) (_ bv32 128))
                   (wide (bvadd (lo x) (lo y)))))
         (assert (distinct sum (bvadd (wide x) (wide y))))",
        "unsat",
    );
    for (op, fault, bound) in [
        (
            "bvadd",
            "(or (bvult t acc) (bvult (bvadd t y) t))",
            "(bvnot acc)",
        ),
        ("bvsub", "(or (bvult acc x) (bvult t y))", "acc"),
    ] {
        check(
            &format!(
                "(declare-const acc (_ BitVec 64))
                 (define-fun t () (_ BitVec 64) ({op} acc x))
                 (define-fun sum () (_ BitVec 65)
                    (bvadd ((_ zero_extend 1) x) ((_ zero_extend 1) y)))
                 (define-fun vector_fault () Bool (bvugt sum ((_ zero_extend 1) {bound})))
                 (assert (or (distinct {fault} vector_fault)
                    (distinct ({op} t y) ({op} acc ((_ extract 63 0) sum)))))"
            ),
            "unsat",
        );
    }
    // Negative control: discarding the carry hides an overflow.
    check("(assert (bvult (bvadd x y) x))", "sat");
}

#[test]
fn runtime_reduction_matches_scalar_for_unaligned_pairs_and_all_tails() {
    unsafe extern "C" {
        fn axiom_checked_reduce(data: *const u64, count: u64, initial: u64, sub: u64) -> u64;
    }
    let values: Vec<u64> = (0..=513u64)
        .map(|i| ((i * 1031) << 32) | (u32::MAX as u64 - i))
        .collect();
    for start in 0..=1 {
        for n in (0..=33).chain([127, 255, 512, 513]) {
            let slice = &values[start..start + n];
            let sum: u64 = slice.iter().sum();
            for (initial, sub, expected) in [(u64::MAX - sum, 0, u64::MAX), (sum, 1, 0)] {
                // The slice covers all n elements. Neither case can trap.
                let result =
                    unsafe { axiom_checked_reduce(slice.as_ptr(), n as u64, initial, sub) };
                assert_eq!(result, expected, "offset {start}, len {n}, subtract {sub}");
            }
        }
    }
}

/// Each lane produces the low word and a bit recording a lost carry/borrow.
/// The kernel may store all four pairs only if their combined mask is clear.
#[test]
fn checked_map_lane_flags_and_batch_commit_match_scalar() {
    for (op, bad, carries) in [
        (
            "bvadd",
            "(bvult r x)",
            "(bvor (bvand x y) (bvand (bvor x y) (bvnot r)))",
        ),
        (
            "bvsub",
            "(bvult x y)",
            "(bvor (bvand (bvnot x) y) (bvand (bvnot (bvxor x y)) r))",
        ),
    ] {
        check(
            &format!(
                "(define-fun wide () (_ BitVec 65)
                    ({op} ((_ zero_extend 1) x) ((_ zero_extend 1) y)))
                 (define-fun r () (_ BitVec 64) ({op} x y))
                 (assert (or (distinct r ((_ extract 63 0) wide))
                             (distinct ((_ extract 63 63) {carries}) ((_ extract 64 64) wide))
                             (distinct {bad} (= ((_ extract 64 64) wide) #b1))))"
            ),
            "unsat",
        );
    }
    // One 2-bit mask per pair. A lone nonzero lane must veto the entire
    // batch, including pairs earlier than the one with a fault.
    let masks = "(declare-const a (_ BitVec 2))
                 (declare-const b (_ BitVec 2))
                 (declare-const c (_ BitVec 2))
                 (declare-const d (_ BitVec 2))
                 (define-fun safe () Bool (= (concat a b c d) #x00))";
    check(
        &format!("{masks} (assert (distinct safe (= (bvor a b c d) #b00)))"),
        "unsat",
    );
    check(
        &format!("{masks} (assert (distinct safe (= (bvor a b c) #b00)))"),
        "sat",
    );
}

#[test]
fn checked_map_commits_only_the_valid_prefix_in_place_or_out_of_place() {
    unsafe extern "C" {
        fn axiom_checked_map_prefix(
            a: *const u64,
            b: *const u64,
            out: *mut u64,
            count: u64,
            sub: u64,
        ) -> u64;
    }
    for sub in [false, true] {
        for n in 0..=33 {
            for first_bad in 0..=n {
                // Include multiple faults, unaligned vector reads, and sentinels
                // just outside the written range. first_bad == n means success.
                let mut a = [u64::MAX - 32; 35];
                let b = [31u64; 35];
                a[1 + first_bad..1 + n].fill(if sub { 0 } else { u64::MAX });
                let expected = if sub { a[0] - 31 } else { a[0] + 31 };
                for in_place in [false, true] {
                    let mut out = if in_place { a } else { [7; 35] };
                    let mut reference = out;
                    reference[1..1 + first_bad].fill(expected);
                    let dst = out[1..].as_mut_ptr();
                    let src = if in_place {
                        dst.cast_const()
                    } else {
                        a[1..].as_ptr()
                    };
                    // Both inputs and the output have room for n elements.
                    // Exact aliasing of one input and the output is allowed.
                    let done = unsafe {
                        axiom_checked_map_prefix(src, b[1..].as_ptr(), dst, n as u64, sub.into())
                    };
                    assert_eq!(done, first_bad as u64);
                    assert_eq!(out, reference, "sub={sub}, len={n}, at={first_bad}");
                }
            }
        }
    }
}
