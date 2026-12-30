//! The `ownership` suite of `axiom diff-fuzz`: who owns a container, and who still reads it.
//!
//! `check_case` counts a refused program as a divergence, so a generator tracks what is moved,
//! shared and captured, and only writes programs that pass Tier 0.

use super::diff_fuzz::Rng;
use std::collections::BTreeSet;

mod captures;
mod moves;

pub const FAMILIES: &[&str] = &["loops_and_moves", "changed_captures"];

/// What a planned rule against mutable aliases can forbid.
#[derive(Clone, Copy)]
struct Allowed {
    /// `let w = v` and `w = v` for a container or a struct, and changes through either name.
    second_names: bool,
    /// A closure that pushes to, writes to or replaces what it captured.
    closures_change_captures: bool,
}

/// The only switch: with `false`, no program of the suite has the construct.
const ALLOWED: Allowed = Allowed {
    second_names: true,
    closures_change_captures: true,
};

struct Program {
    family: &'static str,
    source: String,
    /// The constructs in it, so that a test can see when a generator stops making one.
    #[cfg_attr(not(test), allow(dead_code))]
    seen: BTreeSet<&'static str>,
}

/// Generate a deterministic program that is valid, terminates and returns `u64`.
pub fn generate_ownership_program(case_idx: usize, seed: u64) -> (&'static str, String) {
    let program = generate(case_idx, seed, ALLOWED);
    (program.family, program.source)
}

fn generate(case_idx: usize, seed: u64, allowed: Allowed) -> Program {
    let mut rng = Rng::new(seed ^ (case_idx as u64).wrapping_mul(0x517c_c1b7_2722_0a95));
    // The first values from seeds that differ in a few bits are alike.
    for _ in 0..8 {
        rng.next_u64();
    }
    let nth = case_idx % FAMILIES.len();
    let (source, seen) = match nth {
        0 => moves::program(&mut rng, allowed),
        _ => captures::program(&mut rng, allowed),
    };
    Program {
        family: FAMILIES[nth],
        source,
        seen,
    }
}

impl Rng {
    fn percent(&mut self, chance: u64) -> bool {
        self.range(0, 100) < chance
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        items.get(self.range(0, items.len() as u64) as usize)
    }

    fn word(&mut self, words: &[&'static str]) -> &'static str {
        self.pick(words).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::check_module;
    use crate::parser::parse_module;
    use std::collections::BTreeMap;

    const PROGRAMS: usize = 400;

    /// How many of the programs have each construct. All of them pass Tier 0.
    fn constructs(allowed: Allowed) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for idx in 0..PROGRAMS {
            let seed = (u64::MAX - 99).wrapping_add(idx as u64);
            let program = generate(idx, seed, allowed);
            let again = generate(idx, seed, allowed);
            assert_eq!(program.source, again.source);
            let checked = check_module(&parse_module(&program.source).unwrap());
            assert!(
                !checked.has_errors(),
                "{:?}\n{}",
                checked.diagnostics,
                program.source
            );
            for name in program.seen {
                *counts.entry(name).or_default() += 1;
            }
        }
        counts
    }

    #[test]
    fn programs_are_reproducible_and_valid_and_have_each_construct() {
        let counts = constructs(ALLOWED);
        let expect = |name: &str, at_least: usize| {
            let count = counts.get(name).copied().unwrap_or(0);
            assert!(
                count >= at_least,
                "{name}: {count} of {PROGRAMS}, {counts:#?}"
            );
        };
        for (name, at_least) in [
            ("arena", 60),
            ("break", 50),
            ("call after the capture got a new value", 20),
            ("closure over a container", 40),
            ("closure passed to a function", 25),
            ("closure that calls a closure", 45),
            ("container in a struct", 25),
            ("continue", 60),
            ("exit in a value", 55),
            ("for over a container", 20),
            ("send", 70),
            ("take", 65),
            ("take before an exit", 35),
            ("view of a StrBuf", 65),
        ] {
            expect(name, at_least);
        }
        if ALLOWED.second_names {
            expect("second name", 80);
            expect("second name by assignment", 5);
            expect("take of a shared value", 20);
        }
        if ALLOWED.closures_change_captures {
            expect("closure that changes its capture", 60);
        }
    }

    #[test]
    fn what_is_not_allowed_is_in_no_program() {
        let counts = constructs(Allowed {
            second_names: false,
            closures_change_captures: false,
        });
        for name in [
            "second name",
            "second name by assignment",
            "closure that changes its capture",
        ] {
            assert_eq!(counts.get(name), None);
        }
        assert!(counts["take"] > 0 && counts["call after the capture got a new value"] > 0);
    }
}
