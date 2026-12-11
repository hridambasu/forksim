//! Terminal rendering of a block tree.

use crate::chain::Blockchain;
use crate::transaction::Hash;
use colored::Colorize;
use std::collections::HashSet;
use std::fmt::Write;

/// Renders the block tree with the main chain as a straight spine and each fork indented
/// beneath the block it branches from.
///
/// ```text
///    0  1ffbd6c42e1b9b2d  genesis
///    1  00a9c1e1d4f2b83c  14 txs
///          ╰─ 2  00f3d1e77a0c4b19  13 txs  fork
///    2  0031be8a0a5c27d0  13 txs
///    3  00a1772c3e5d9b46  12 txs  ◀ tip
/// ```
pub fn render_tree(chain: &Blockchain) -> String {
    let mut out = String::new();
    let Some(genesis) = chain.genesis() else {
        return out;
    };
    let renderer = Renderer {
        chain,
        main_chain: chain.main_chain_hashes().into_iter().collect(),
        tip: chain.tip().map(|tip| tip.hash.clone()),
    };
    renderer.branch(&genesis.hash, "", "", &mut out);
    out
}

struct Renderer<'a> {
    chain: &'a Blockchain,
    main_chain: HashSet<Hash>,
    tip: Option<Hash>,
}

impl Renderer<'_> {
    /// Renders the branch starting at `start`, following its main-chain (or deepest) child
    /// as the spine and recursing into every other child as a side branch.
    fn branch(&self, start: &Hash, lead_first: &str, lead_rest: &str, out: &mut String) {
        let mut current = Some(start.clone());
        let mut lead = lead_first;
        while let Some(hash) = current {
            self.line(&hash, lead, out);
            lead = lead_rest;

            let children: Vec<&Hash> = self.chain.children_of(&hash).collect();
            let spine = children
                .iter()
                .find(|child| self.main_chain.contains(**child))
                .or_else(|| children.iter().max_by_key(|child| self.depth(child)))
                .map(|child| (*child).clone());

            let side_first = format!("{lead_rest}      ╰─ ");
            let side_rest = format!("{lead_rest}         ");
            for child in children.iter().filter(|c| Some(**c) != spine.as_ref()) {
                self.branch(child, &side_first, &side_rest, out);
            }
            current = spine;
        }
    }

    fn depth(&self, hash: &Hash) -> usize {
        1 + self
            .chain
            .children_of(hash)
            .map(|child| self.depth(child))
            .max()
            .unwrap_or(0)
    }

    fn line(&self, hash: &Hash, lead: &str, out: &mut String) {
        let Some(block) = self.chain.get(hash) else {
            return;
        };
        let height = self.chain.height_of(hash).unwrap_or(0);
        let on_main = self.main_chain.contains(hash);
        let is_tip = self.tip.as_ref() == Some(hash);
        let is_leaf = self.chain.children_of(hash).next().is_none();

        let short = block.short_hash();
        let hash_text = if on_main {
            short.cyan().bold()
        } else {
            short.dimmed()
        };
        let txs = format!("{:>3} txs", block.transactions.len());
        let label = if block.is_genesis() {
            "genesis".dimmed()
        } else if is_tip {
            "◀ tip".magenta().bold()
        } else if is_leaf && !on_main {
            "fork".yellow()
        } else {
            "".normal()
        };
        let txs = if block.is_genesis() {
            "       ".normal()
        } else {
            txs.normal()
        };

        let _ = writeln!(
            out,
            "{lead}{height:>4}  {hash_text}  {txs}  {label}",
            height = height.to_string().yellow()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;

    #[test]
    fn renders_forks_under_their_parent() {
        colored::control::set_override(false);
        let mut rng = rand::thread_rng();
        let mut chain = Blockchain::with_genesis();
        let genesis = chain.genesis().unwrap().clone();
        let a = Block::random(&mut rng, 2).with_parent(genesis.hash.clone());
        let b = Block::random(&mut rng, 2).with_parent(a.hash.clone());
        let fork = Block::random(&mut rng, 2).with_parent(genesis.hash.clone());
        for block in [&a, &b, &fork] {
            chain.insert(block.clone());
        }

        let text = render_tree(&chain);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains("genesis"));
        assert!(lines[1].contains("╰─") && lines[1].contains(fork.short_hash()));
        assert!(lines[2].contains(a.short_hash()));
        assert!(lines[3].contains(b.short_hash()) && lines[3].contains("tip"));
    }
}
