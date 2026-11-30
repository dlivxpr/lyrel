use std::{cmp::Reverse, collections::HashMap};

use similar::DiffTag;

use super::{
    align::{Alignment, increasing_positions},
    syntax::{NONE, Syntax},
};

const MAX_RESIDUAL_NODES: usize = 8_000;
const MAX_DESCENDANT_VOTES: usize = 200_000;

pub(super) struct Matches {
    pub old: Vec<usize>,
    pub new: Vec<usize>,
    movable: Vec<bool>,
}

impl Matches {
    pub fn new(old_len: usize, new_len: usize) -> Self {
        Self {
            old: vec![NONE; old_len],
            new: vec![NONE; new_len],
            movable: vec![false; old_len],
        }
    }

    pub fn link(&mut self, old: usize, new: usize) {
        debug_assert_eq!(self.old[old], NONE);
        debug_assert_eq!(self.new[new], NONE);
        self.old[old] = new;
        self.new[new] = old;
    }

    pub fn structural(old: &Syntax<'_>, new: &Syntax<'_>, align: &mut Alignment) -> Option<Self> {
        let mut result = Self::new(old.nodes.len(), new.nodes.len());
        let anchors = result.exact(old, new);
        if result
            .old
            .iter()
            .chain(&result.new)
            .filter(|&&target| target == NONE)
            .count()
            > MAX_RESIDUAL_NODES
        {
            return None;
        }
        if result.old[0] == NONE && result.new[0] == NONE && old.nodes[0].kind == new.nodes[0].kind
        {
            result.link(0, 0);
        }
        if !result.containers(old, new, &anchors) {
            return None;
        }
        result.local(old, new, align);
        Some(result)
    }

    /// Lock the tallest unique identical subtrees first. Leaf coincidences on
    /// their own are insufficient evidence to match across scopes.
    fn exact(&mut self, old: &Syntax<'_>, new: &Syntax<'_>) -> Vec<usize> {
        fn unique(syntax: &Syntax<'_>) -> HashMap<u64, usize> {
            let mut hashes = HashMap::new();
            for (i, node) in syntax
                .nodes
                .iter()
                .enumerate()
                .filter(|(i, node)| node.end > i + 1)
            {
                hashes
                    .entry(node.hash)
                    .and_modify(|slot| *slot = NONE)
                    .or_insert(i);
            }
            hashes
        }
        let old_hashes = unique(old);
        let new_hashes = unique(new);
        let mut candidates: Vec<_> = old
            .nodes
            .iter()
            .enumerate()
            .filter(|&(i, node)| {
                old_hashes.get(&node.hash) == Some(&i)
                    && new_hashes.get(&node.hash).is_some_and(|&j| j != NONE)
            })
            .map(|(i, node)| {
                (
                    Reverse(node.height),
                    Reverse(node.end - i),
                    i,
                    new_hashes[&node.hash],
                )
            })
            .collect();
        candidates.sort_unstable();
        let mut anchors = Vec::new();
        // A matching ancestor may consume a candidate already, while the
        // other side may have an independently matched descendant.
        let mut old_occupied = vec![false; old.nodes.len()];
        let mut new_occupied = vec![false; new.nodes.len()];
        for (_, _, i, j) in candidates {
            if (i == 0) != (j == 0)
                || self.old[i] != NONE
                || self.new[j] != NONE
                || old_occupied[i]
                || new_occupied[j]
            {
                continue;
            }
            if self.lock(old, new, i, j) {
                anchors.push(i);
                self.movable[i] = old.nodes[i].move_unit && new.nodes[j].move_unit;
                mark_ancestors(old, &mut old_occupied, i);
                mark_ancestors(new, &mut new_occupied, j);
            }
        }
        anchors.sort_unstable();
        anchors
    }

    fn lock(&mut self, old: &Syntax<'_>, new: &Syntax<'_>, i: usize, j: usize) -> bool {
        let a = i..old.nodes[i].end;
        let b = j..new.nodes[j].end;
        if a.len() != b.len()
            || !a.clone().zip(b.clone()).all(|(x, y)| {
                let a = &old.nodes[x];
                let b = &new.nodes[y];
                ((self.old[x] == NONE && self.new[y] == NONE) || self.old[x] == y)
                    && a.kind == b.kind
                    && (x == i || a.field == b.field)
                    && a.end - x == b.end - y
                    && (a.end != x + 1 || old.leaf_text(x) == new.leaf_text(y))
            })
        {
            return false;
        }
        for (x, y) in a.zip(b) {
            if self.old[x] == NONE {
                self.link(x, y);
            }
        }
        true
    }

    /// Matched descendants vote for their nearest compatible containers. A
    /// vote carries the anchor's leaf count; wrappers can add extra syntax
    /// but need substantial shared syntax or an identical declaration header.
    fn containers(&mut self, old: &Syntax<'_>, new: &Syntax<'_>, anchors: &[usize]) -> bool {
        let mut votes = HashMap::<usize, usize>::new();
        let mut budget = MAX_DESCENDANT_VOTES;
        for i in (1..old.nodes.len()).rev() {
            let node = &old.nodes[i];
            if self.old[i] != NONE || node.end <= i + 1 {
                continue;
            }
            let first = anchors.partition_point(|&anchor| anchor <= i);
            for &anchor in anchors[first..]
                .iter()
                .take_while(|&&anchor| anchor < node.end)
            {
                let count = old.nodes[anchor].leaves.len();
                let mut j = new.nodes[self.old[anchor]].parent;
                while j != NONE && j != 0 {
                    if budget == 0 {
                        return false;
                    }
                    budget -= 1;
                    if self.new[j] == NONE && node.kind == new.nodes[j].kind {
                        *votes.entry(j).or_default() += count;
                    }
                    j = new.nodes[j].parent;
                }
            }
            let mut best = None;
            let mut tied = false;
            for (j, shared) in votes.drain() {
                let other = &new.nodes[j];
                let smaller = node.leaves.len().min(other.leaves.len());
                let identity = same_identity(old, new, i, j);
                let same_header = identity
                    && node
                        .declaration
                        .zip(other.declaration)
                        .is_some_and(|(a, b)| old.slice(a) == new.slice(b));
                let strength = if same_header { 4 } else { 2 };
                if shared < 2 || (shared * strength < smaller && !same_wrapped_body(old, new, i, j))
                {
                    continue;
                }
                // A differing declaration name can still be paired locally as
                // a rename. Shared bodies alone cannot select a foreign scope.
                if node.identity.is_some() && other.identity.is_some() && !identity {
                    continue;
                }
                let score = (
                    identity,
                    same_header,
                    shared,
                    Reverse(node.leaves.len().abs_diff(other.leaves.len())),
                );
                match best {
                    Some((_, best_score, _)) if score < best_score => (),
                    Some((_, best_score, _)) if score == best_score => tied = true,
                    _ => {
                        best = Some((j, score, shared));
                        tied = false;
                    }
                }
            }
            if let Some((j, (identity, same_header, _, _), shared)) = best
                && !tied
            {
                self.link(i, j);
                self.movable[i] = node.move_unit
                    && new.nodes[j].move_unit
                    && identity
                    && shared * (if same_header { 4 } else { 2 })
                        >= node.leaves.len().max(new.nodes[j].leaves.len());
            }
        }
        true
    }

    /// Align children between already paired anchors. Exact keys keep inserted
    /// siblings from pulling edited tokens onto an unrelated peer; the residual
    /// ranges can then pair changed nodes of the same kind and grammar field.
    fn local(&mut self, old: &Syntax<'_>, new: &Syntax<'_>, align: &mut Alignment) {
        let mut old_children = Vec::new();
        let mut new_children = Vec::new();
        let mut anchors = Vec::new();
        let mut old_keys = Vec::new();
        let mut new_keys = Vec::new();
        let mut old_shapes = Vec::new();
        let mut new_shapes = Vec::new();
        let mut hashes_a = Vec::new();
        let mut hashes_b = Vec::new();
        let mut chunks = Vec::new();
        for i in 0..old.nodes.len() {
            let j = self.old[i];
            if j == NONE || old.nodes[i].end == i + 1 || new.nodes[j].end == j + 1 {
                continue;
            }
            old_children.clear();
            old_children.extend(old.children(i, old.nodes[i].end));
            if old_children.iter().all(|&child| self.old[child] != NONE) {
                continue;
            }
            new_children.clear();
            new_children.extend(new.children(j, new.nodes[j].end));
            anchors.clear();
            for (a, &child) in old_children.iter().enumerate() {
                let target = self.old[child];
                if target != NONE && new.nodes[target].parent == j {
                    let b = new_children.binary_search(&target).expect("direct child");
                    anchors.push((a, b));
                }
            }
            let ordered = increasing_positions(anchors.iter().map(|&(_, b)| b));
            let (mut start_a, mut start_b) = (0, 0);
            for (end_a, end_b) in ordered
                .into_iter()
                .map(|k| anchors[k])
                .chain([(old_children.len(), new_children.len())])
            {
                old_keys.clear();
                old_keys.extend(
                    old_children[start_a..end_a]
                        .iter()
                        .copied()
                        .filter(|&child| self.old[child] == NONE)
                        .map(|child| (old.nodes[child].hash, child)),
                );
                new_keys.clear();
                new_keys.extend(
                    new_children[start_b..end_b]
                        .iter()
                        .copied()
                        .filter(|&child| self.new[child] == NONE)
                        .map(|child| (new.nodes[child].hash, child)),
                );
                start_a = end_a + 1;
                start_b = end_b + 1;
                if old_keys.is_empty() || new_keys.is_empty() {
                    continue;
                }
                hashes_a.clear();
                hashes_b.clear();
                hashes_a.extend(old_keys.iter().map(|&(hash, _)| hash));
                hashes_b.extend(new_keys.iter().map(|&(hash, _)| hash));
                // Residual shape alignment shares the same global Myers budget.
                chunks.clear();
                align.run(&hashes_a, &hashes_b, |op| chunks.push(op));
                for &op in &chunks {
                    let (tag, a, b) = op.as_tag_tuple();
                    if tag == DiffTag::Equal {
                        for (x, y) in a.zip(b) {
                            self.lock(old, new, old_keys[x].1, new_keys[y].1);
                        }
                    } else if !a.is_empty() && !b.is_empty() {
                        let old_keys = &old_keys[a];
                        let new_keys = &new_keys[b];
                        old_shapes.clear();
                        old_shapes.extend(old_keys.iter().map(|&(_, child)| shape(old, child)));
                        new_shapes.clear();
                        new_shapes.extend(new_keys.iter().map(|&(_, child)| shape(new, child)));
                        align.run(&old_shapes, &new_shapes, |shape_op| {
                            let (tag, a, b) = shape_op.as_tag_tuple();
                            if tag == DiffTag::Equal {
                                for (x, y) in a.zip(b) {
                                    self.link(old_keys[x].1, new_keys[y].1);
                                }
                            }
                        });
                    }
                }
            }
        }
    }

    /// Commas between mapping entries belong to the container, so moving an
    /// entry across a comma need not introduce an independent edit.
    pub fn reconcile_mapping_separators(
        &mut self,
        old: &Syntax<'_>,
        new: &Syntax<'_>,
        moves: &[(usize, usize)],
    ) {
        let mut parents: Vec<_> = moves
            .iter()
            .filter_map(|&(i, j)| {
                let a = old.nodes[i].parent;
                let b = new.nodes[j].parent;
                (a != NONE
                    && b != NONE
                    && old.nodes[a].mapping
                    && new.nodes[b].mapping
                    && self.old[a] == b)
                    .then_some((a, b))
            })
            .collect();
        parents.sort_unstable();
        parents.dedup();
        for (a, b) in parents {
            let mut right = new.children(b, new.nodes[b].end);
            for i in old.children(a, old.nodes[a].end) {
                if self.old[i] == NONE && old.nodes[i].end == i + 1 && old.leaf_text(i) == "," {
                    if let Some(j) = right.find(|&j| {
                        self.new[j] == NONE && new.nodes[j].end == j + 1 && new.leaf_text(j) == ","
                    }) {
                        self.link(i, j);
                    } else {
                        break;
                    }
                }
            }
        }
    }

    pub fn moves(&self, old: &Syntax<'_>, new: &Syntax<'_>) -> Vec<(usize, usize)> {
        let parent_a = matched_parents(old, &self.old);
        let parent_b = matched_parents(new, &self.new);
        let mut scopes: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        let mut moves = Vec::new();
        for (i, &j) in self.old.iter().enumerate().skip(1) {
            if j == NONE || !old.nodes[i].move_unit || !new.nodes[j].move_unit {
                continue;
            }
            let (a, b) = (parent_a[i], parent_b[j]);
            if a == NONE || b == NONE {
                continue;
            }
            if self.old[a] == b {
                scopes.entry(a).or_default().push((i, j));
            } else if self.movable[i] {
                moves.push((i, j));
            }
        }
        for peers in scopes.values().filter(|peers| peers.len() > 1) {
            let order = increasing_positions(peers.iter().map(|&(_, j)| j));
            let mut ordered = order.into_iter().peekable();
            for (position, &(i, j)) in peers.iter().enumerate() {
                if ordered.next_if_eq(&position).is_none() && self.movable[i] {
                    moves.push((i, j));
                }
            }
        }
        moves
    }
}

fn shape(syntax: &Syntax<'_>, index: usize) -> (u16, u16, bool) {
    let node = &syntax.nodes[index];
    (node.kind, node.field, node.end == index + 1)
}

/// An exact descendant alone can fall below the voting threshold when a
/// wrapper surrounds edited statements. Require the same enclosing signature
/// and the complete sequence of child shapes before lowering that threshold.
fn same_wrapped_body(old: &Syntax<'_>, new: &Syntax<'_>, i: usize, j: usize) -> bool {
    let a = &old.nodes[i];
    let b = &new.nodes[j];
    if a.declaration.is_some()
        || b.declaration.is_some()
        || !old
            .header(i)
            .zip(new.header(j))
            .is_some_and(|(a, b)| a.end - a.start <= 512 && old.slice(a) == new.slice(b))
    {
        return false;
    }
    let mut x = old.children(i, a.end).map(|ix| shape(old, ix));
    let mut y = new.children(j, b.end).map(|ix| shape(new, ix));
    for _ in 0..64 {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if a == b => (),
            _ => return false,
        }
    }
    false
}

fn same_identity(old: &Syntax<'_>, new: &Syntax<'_>, i: usize, j: usize) -> bool {
    old.nodes[i]
        .identity
        .zip(new.nodes[j].identity)
        .is_some_and(|(a, b)| old.slice(a) == new.slice(b))
}

fn mark_ancestors(syntax: &Syntax<'_>, occupied: &mut [bool], mut index: usize) {
    while index != NONE && !occupied[index] {
        occupied[index] = true;
        index = syntax.nodes[index].parent;
    }
}

fn matched_parents(syntax: &Syntax<'_>, matches: &[usize]) -> Vec<usize> {
    let mut parents = Vec::with_capacity(matches.len());
    for node in &syntax.nodes {
        let parent = node.parent;
        parents.push(if parent == NONE || matches[parent] != NONE {
            parent
        } else {
            parents[parent]
        });
    }
    parents
}
