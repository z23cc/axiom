//! Exact Boolean ICE learning over at most four predicates.
//! For b predicates and n = 2^b rows, cached tree sizes take O(b n 2^n)
//! time once and O(2^n) bytes. Each call takes O(samples + n² + n 2^free)
//! time, with at most 14 free rows after the constant cases.
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Sample {
    Positive(u8),
    Negative(u8),
    Implies(u8, u8),
}

// Minimum number of tests in a decision tree for each truth table. Fixing
// its root leaves two independent functions of one fewer variable.
fn costs(bits: u8) -> &'static [u8] {
    static LEVELS: [OnceLock<Vec<u8>>; 5] = [const { OnceLock::new() }; 5];
    LEVELS[bits as usize].get_or_init(|| {
        if bits == 0 {
            return vec![0, 0];
        }
        let smaller = costs(bits - 1);
        let rows = 1usize << bits;
        let all = (1usize << rows) - 1;
        let mut nodes = vec![0; all + 1];
        // Complementing all leaves does not change the tree size.
        for table in 1..=all / 2 {
            let mut best = u8::MAX;
            for root in 0..bits {
                // Compact alternating runs where the root predicate is false or true.
                let run = 1usize << root;
                let mask = (1usize << run) - 1;
                let (mut low, mut high) = (0, 0);
                for offset in (0..rows / 2).step_by(run) {
                    low |= ((table >> (2 * offset)) & mask) << offset;
                    high |= ((table >> (2 * offset + run)) & mask) << offset;
                }
                best = best.min(1 + smaller[low] + smaller[high]);
            }
            nodes[table] = best;
            nodes[all ^ table] = best;
        }
        nodes
    })
}

/// Bit v of the result accepts valuation v. Among smallest trees prefer
/// greater coverage, then the smallest mask. No evidence gives constant true.
pub(super) fn learn(bits: u8, samples: &[Sample]) -> Option<u16> {
    if !(1..=4).contains(&bits) {
        return None;
    }
    let rows = 1usize << bits;
    let all = ((1u32 << rows) - 1) as u16;
    let bit = |v: u8| (usize::from(v) < rows).then(|| 1u16 << v);
    let mut edges = [0u16; 16];
    let reach = &mut edges[..rows];
    let (mut yes, mut no) = (0, 0);
    for &sample in samples {
        match sample {
            Sample::Positive(v) => yes |= bit(v)?,
            Sample::Negative(v) => no |= bit(v)?,
            Sample::Implies(a, b) => *reach.get_mut(usize::from(a))? |= bit(b)?,
        }
    }
    if no == 0 {
        return Some(all);
    }
    if yes == 0 {
        return Some(0);
    }

    // Transitive closure propagates positives forward and negatives backward.
    for k in 0..rows {
        let next = reach[k];
        for row in reach.iter_mut() {
            if *row & (1 << k) != 0 {
                *row |= next;
            }
        }
    }
    for (v, &targets) in reach.iter().enumerate() {
        if yes & (1 << v) != 0 {
            yes |= targets;
        }
        if no & targets != 0 {
            no |= 1 << v;
        }
    }
    if yes & no != 0 {
        return None;
    }

    // The positive closure itself is feasible. Only optional additions
    // need testing, including implications between unlabelled valuations.
    let free = all & !(yes | no);
    if free == 0 {
        return Some(yes);
    }
    let nodes = costs(bits);
    let key = |table: u16| (nodes[table as usize], table.count_zeros(), table);
    let mut best = yes;
    let mut subset = free;
    while subset != 0 {
        let table = yes | subset;
        if key(table) < key(best)
            && reach
                .iter()
                .enumerate()
                .all(|(v, &targets)| subset & (1 << v) == 0 || targets & !table == 0)
        {
            best = table;
        }
        subset = (subset - 1) & free;
    }
    Some(best)
}

#[cfg(test)]
mod tests {
    use super::{Sample::*, costs, learn};

    #[test]
    fn chains_cycles_and_conflicts() {
        let edges = [Implies(2, 3), Implies(1, 2), Implies(2, 1), Implies(0, 1)];
        let mut samples = edges.to_vec();
        samples.push(Positive(0));
        samples.push(Negative(4));
        assert_eq!(learn(3, &samples).unwrap() & 0b11111, 0b01111);
        samples.reverse();
        assert_eq!(learn(3, &samples), Some(0x0f));
        samples.push(Negative(3));
        assert_eq!(learn(3, &samples), None);
        assert_eq!(learn(2, &[Positive(2), Negative(2)]), None);
    }

    #[test]
    fn empty_and_one_sided_samples_use_constants() {
        assert_eq!(learn(1, &[]), Some(3));
        assert_eq!(learn(4, &[Implies(1, 15)]), Some(u16::MAX));
        assert_eq!(learn(2, &[Positive(2)]), Some(15));
        assert_eq!(learn(4, &[Negative(15), Implies(0, 15)]), Some(0));
    }

    #[test]
    fn rejects_invalid_dimensions_and_observations_before_shortcuts() {
        for bits in [0, 5, u8::MAX] {
            assert_eq!(learn(bits, &[]), None);
        }
        for sample in [Positive(4), Negative(5), Implies(4, 0), Implies(0, 255)] {
            assert_eq!(learn(2, &[sample]), None);
        }
        assert_eq!(learn(4, &[Negative(16)]), None);
    }

    #[test]
    fn four_predicates_and_unlabelled_implications() {
        assert_eq!(
            learn(2, &[Positive(0), Negative(3), Implies(1, 2)]),
            Some(5)
        );
        let samples = [
            Positive(0),
            Negative(15),
            Implies(1, 15),
            Implies(2, 15),
            Implies(4, 15),
        ];
        assert_eq!(learn(4, &samples), Some(0x0101));
        assert_eq!(costs(4)[0x6996], 15); // Four-way parity needs every leaf.
        assert_eq!(costs(4)[0xff00], 1);
    }

    // Independent oracle: build full-width truth tables from constant leaves
    // in increasing size order, without restricting either subtree's predicates.
    fn enumerate_trees(bits: u8) -> Vec<u8> {
        let rows = 1 << bits;
        let all = (1usize << rows) - 1;
        let mut sizes = vec![u8::MAX; all + 1];
        sizes[0] = 0;
        sizes[all] = 0;
        let mut levels = vec![vec![0, all]];
        let predicates: Vec<usize> = (0..bits)
            .map(|j| {
                (0..rows)
                    .filter(|v| v & (1 << j) != 0)
                    .map(|v| 1usize << v)
                    .sum()
            })
            .collect();
        for size in 1..rows {
            let mut next = vec![];
            for left in 0..size {
                for &a in &levels[left] {
                    for &b in &levels[size - left - 1] {
                        for &p in &predicates {
                            let table = (a & p) | (b & !p);
                            if sizes[table] == u8::MAX {
                                sizes[table] = size as u8;
                                next.push(table);
                            }
                        }
                    }
                }
            }
            levels.push(next);
        }
        sizes
    }

    #[test]
    fn minimum_sizes_match_bottom_up_enumeration() {
        for bits in 1..=3 {
            assert_eq!(costs(bits), enumerate_trees(bits));
        }
    }

    #[test]
    fn every_two_predicate_sample_triple_matches_exhaustive_search() {
        let mut choices = Vec::new();
        for v in 0..4 {
            choices.extend([Positive(v), Negative(v)]);
            choices.extend((0..4).map(|w| Implies(v, w)));
        }
        let sizes = enumerate_trees(2);
        for &a in &choices {
            for &b in &choices {
                for &c in &choices {
                    let samples = [a, b, c];
                    let expected = (0u16..16)
                        .filter(|&table| {
                            let accepts = |v: u8| table & (1u16 << v) != 0;
                            samples.iter().all(|&s| match s {
                                Positive(v) => accepts(v),
                                Negative(v) => !accepts(v),
                                Implies(x, y) => !accepts(x) || accepts(y),
                            })
                        })
                        .min_by_key(|&t| (sizes[t as usize], 4 - t.count_ones(), t));
                    assert_eq!(learn(2, &samples), expected, "{samples:?}");
                }
            }
        }
    }
}
