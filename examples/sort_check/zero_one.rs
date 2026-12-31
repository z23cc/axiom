// Bit b of mask i is bit i of b, for all 64 assignments to the low six wires.
const LOW_WIRES: [u64; 6] = [
    0xaaaa_aaaa_aaaa_aaaa,
    0xcccc_cccc_cccc_cccc,
    0xf0f0_f0f0_f0f0_f0f0,
    0xff00_ff00_ff00_ff00,
    0xffff_0000_ffff_0000,
    0xffff_ffff_0000_0000,
];

/// Return the first input whose output is unsorted, counting with wire 0 as
/// the least significant bit. None means all binary outputs are sorted.
pub fn counterexample(width: usize, pairs: &[(usize, usize)]) -> Result<Option<Vec<u64>>, String> {
    if !(1..=16).contains(&width) {
        return Err(format!("width {width} must be in 1..=16"));
    }
    if pairs.len() > 256 {
        return Err("at most 256 comparators are allowed".into());
    }
    for &(i, j) in pairs {
        if i >= j || j >= width {
            return Err(format!("expected 0 <= i < j < {width}, got ({i}, {j})"));
        }
    }

    // Each batch fixes the high wires. Below width six, the valid patterns
    // repeat in the word, so the first failing lane is always in range.
    for base in (0..1usize << width).step_by(64) {
        let mut wires = [0u64; 16];
        let wires = &mut wires[..width];
        for (i, wire) in wires.iter_mut().enumerate() {
            *wire = if i < LOW_WIRES.len() {
                LOW_WIRES[i]
            } else if base & (1 << i) != 0 {
                u64::MAX
            } else {
                0
            };
        }
        for &(i, j) in pairs {
            let (a, b) = (wires[i], wires[j]);
            wires[i] = a & b;
            wires[j] = a | b;
        }
        let failed = wires.windows(2).fold(0u64, |mask, w| mask | (w[0] & !w[1]));
        if failed != 0 {
            let input = base + failed.trailing_zeros() as usize;
            return Ok(Some(
                (0..width).map(|i| ((input >> i) & 1) as u64).collect(),
            ));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::counterexample;

    fn naive(width: usize, pairs: &[(usize, usize)]) -> Option<Vec<u64>> {
        for bits in 0..1u64 << width {
            let input: Vec<_> = (0..width).map(|i| (bits >> i) & 1).collect();
            let mut output = input.clone();
            for &(i, j) in pairs {
                if output[i] > output[j] {
                    output.swap(i, j);
                }
            }
            if output.windows(2).any(|p| p[0] > p[1]) {
                return Some(input);
            }
        }
        None
    }

    #[test]
    fn all_short_networks_match_scalar_simulation() {
        fn visit(width: usize, pairs: &mut Vec<(usize, usize)>) {
            assert_eq!(
                counterexample(width, pairs).unwrap(),
                naive(width, pairs),
                "width {width}, pairs {pairs:?}"
            );
            if pairs.len() < 5 {
                for j in 1..width {
                    for i in 0..j {
                        pairs.push((i, j));
                        visit(width, pairs);
                        pairs.pop();
                    }
                }
            }
        }
        for width in 1..=4 {
            visit(width, &mut Vec::new());
        }
    }

    #[test]
    fn sixteen_wires_and_a_late_failure_in_lane_63() {
        let mut insertion: Vec<_> = (1..16)
            .flat_map(|end| (1..=end).rev().map(|j| (j - 1, j)))
            .collect();
        assert_eq!(naive(16, &insertion), None);
        assert_eq!(counterexample(16, &insertion), Ok(None));

        // Omitting the last swap only fails when the final zero must pass 15 ones.
        assert_eq!(insertion.pop(), Some((0, 1)));
        let witness = naive(16, &insertion).unwrap();
        assert_eq!(witness, [vec![1; 15], vec![0]].concat());
        assert_eq!(counterexample(16, &insertion), Ok(Some(witness)));
    }

    #[test]
    fn only_the_last_batch_contains_a_counterexample() {
        // Find the minimum excluding wire 1, then sort the entire suffix.
        let mut pairs: Vec<_> = (2..16).map(|j| (0, j)).collect();
        for end in 2..16 {
            pairs.extend((2..=end).rev().map(|j| (j - 1, j)));
        }
        let mut witness = vec![1; 16];
        witness[1] = 0;
        assert_eq!(naive(16, &pairs), Some(witness.clone()));
        assert_eq!(counterexample(16, &pairs), Ok(Some(witness)));
    }

    #[test]
    fn validate_limits_before_simulating() {
        assert_eq!(counterexample(1, &[]), Ok(None));
        assert_eq!(counterexample(2, &[(0, 1); 256]), Ok(None));
        assert!(counterexample(2, &[(0, 1); 257]).is_err());
        for width in [0, 17, usize::MAX] {
            assert!(counterexample(width, &[]).is_err());
        }
        for bad in [(1, 1), (1, 0), (0, 16), (0, usize::MAX)] {
            assert!(counterexample(16, &[(0, 1), bad]).is_err());
        }
    }
}
