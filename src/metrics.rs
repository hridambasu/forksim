//! Metrics for judging how well a network of nodes behaved.

use crate::chain::Blockchain;
use crate::transaction::Transaction;
use std::collections::HashSet;

/// Edit (Levenshtein) distance between two sequences.
pub fn levenshtein<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }

    // Single-row dynamic programme: `row[j]` is the distance between a[..i] and b[..j].
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, item_a) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, item_b) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if item_a == item_b {
                diagonal
            } else {
                1 + diagonal.min(above).min(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

/// Agreement between the main chains of several nodes, in `[0, 1]`.
///
/// For every pair of chains the edit distance is normalised by the longer chain's length,
/// which is the largest distance two chains can have. One minus the summed ratio is
/// returned, so identical chains score `1.0` and chains sharing nothing score `0.0`. A
/// single chain trivially agrees with itself and also scores `1.0`.
///
/// The score is dominated by long shared prefixes, so it rewards agreement on history more
/// than agreement at the tip. [`tip_agreement`] measures the latter.
pub fn convergence_score<T: PartialEq>(chains: &[Vec<T>]) -> f64 {
    let mut distance = 0usize;
    let mut worst_case = 0usize;
    for (i, a) in chains.iter().enumerate() {
        for b in &chains[i + 1..] {
            distance += levenshtein(a, b);
            worst_case += a.len().max(b.len());
        }
    }
    if worst_case == 0 {
        1.0
    } else {
        1.0 - distance as f64 / worst_case as f64
    }
}

/// Fraction of chains whose last element matches the most common last element.
pub fn tip_agreement<T: PartialEq>(chains: &[Vec<T>]) -> f64 {
    let tips: Vec<&T> = chains.iter().filter_map(|chain| chain.last()).collect();
    if tips.is_empty() {
        return 1.0;
    }
    let majority = tips
        .iter()
        .map(|tip| tips.iter().filter(|other| *other == tip).count())
        .max()
        .unwrap_or(0);
    majority as f64 / chains.len() as f64
}

/// Fraction of `submitted` transactions that appear on `chain`'s main chain.
pub fn inclusion_rate(chain: &Blockchain, submitted: &[Transaction]) -> f64 {
    if submitted.is_empty() {
        return 1.0;
    }
    let included: HashSet<&Transaction> = chain
        .main_chain()
        .into_iter()
        .flat_map(|block| block.transactions.iter())
        .collect();
    let hits = submitted.iter().filter(|tx| included.contains(tx)).count();
    hits as f64 / submitted.len() as f64
}

/// Fraction of `accepted` blocks that are not on a main chain of height `main_height`.
///
/// Every accepted block either extends the main chain or ends up on a fork, so the
/// difference is the number of blocks whose work was wasted.
pub fn stale_rate(accepted: u64, main_height: u64) -> f64 {
    if accepted == 0 {
        return 0.0;
    }
    accepted.saturating_sub(main_height) as f64 / accepted as f64
}

/// Number of transactions included more than once on `chain`'s main chain.
pub fn duplicate_inclusions(chain: &Blockchain) -> usize {
    let mut seen = HashSet::new();
    chain
        .main_chain()
        .into_iter()
        .flat_map(|block| block.transactions.iter())
        .filter(|tx| !seen.insert(*tx))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein::<u8>(&[], &[]), 0);
        assert_eq!(levenshtein(&[1, 2, 3], &[]), 3);
        assert_eq!(levenshtein(&[1, 2, 3], &[1, 2, 3]), 0);
        assert_eq!(levenshtein(&[1, 2, 3], &[1, 2, 4]), 1);
        assert_eq!(levenshtein(&[1, 2, 3], &[1, 3]), 1);
        assert_eq!(
            levenshtein(
                &"kitten".chars().collect::<Vec<_>>(),
                &"sitting".chars().collect::<Vec<_>>()
            ),
            3
        );
    }

    #[test]
    fn convergence_of_identical_chains_is_one() {
        let chain = vec!["a", "b", "c"];
        assert_eq!(
            convergence_score(&[chain.clone(), chain.clone(), chain]),
            1.0
        );
        assert_eq!(convergence_score(&[vec!["a"]]), 1.0);
        assert_eq!(convergence_score::<u8>(&[]), 1.0);
    }

    #[test]
    fn convergence_of_disjoint_chains_is_zero() {
        assert_eq!(convergence_score(&[vec![1, 2], vec![3, 4]]), 0.0);
    }

    #[test]
    fn convergence_penalises_divergent_tips_lightly() {
        let a: Vec<u32> = (0..30).collect();
        let mut b = a.clone();
        *b.last_mut().unwrap() = 999;
        let score = convergence_score(&[a, b]);
        assert!((score - (1.0 - 1.0 / 30.0)).abs() < 1e-9, "{score}");
    }

    #[test]
    fn stale_rate_counts_blocks_off_the_main_chain() {
        assert_eq!(stale_rate(0, 0), 0.0);
        assert_eq!(stale_rate(10, 10), 0.0);
        assert!((stale_rate(10, 8) - 0.2).abs() < 1e-9);
    }

    #[test]
    fn tip_agreement_counts_majority() {
        let chains = vec![vec![1, 2], vec![1, 2], vec![1, 3]];
        assert!((tip_agreement(&chains) - 2.0 / 3.0).abs() < 1e-9);
    }
}
