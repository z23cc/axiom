//! Translation checks for the integer guards. Decode the condition chosen by
//! each emitter, then ask for operands on which it disagrees with the range
//! of the widened source operation. This models the specified flag semantics,
//! not register allocation or the entire instruction set.
use super::*;
use crate::backend::{codegen_ssa_arm64 as arm, codegen_ssa_x86_64 as x86};
use crate::verify::z3_pool::query_z3;

fn check(body: &str, expected: &str) {
    let script = format!(
        "(set-logic QF_BV)
        (set-option :timeout 5000)
        (declare-const x (_ BitVec 64))
        (declare-const y (_ BitVec 64))
        {body}
        (check-sat)"
    );
    assert_eq!(
        query_z3(&script, None).unwrap().status,
        expected,
        "{script}"
    );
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
        assert!(needs_check(op, false, None));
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
        assert!(needs_check(op, false, Some(0)));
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
