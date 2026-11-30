use std::{collections::HashMap, hash::Hash, ops::Range};

use similar::{Algorithm, DiffOp, capture_diff_slices};

/// Limit both any single Myers call and the sum of their worst-case search work.
const MYERS_WINDOW: usize = 24_000;
const MYERS_TOTAL: usize = 2_000_000;

#[derive(Clone, Copy)]
pub(super) struct Alignment {
    remaining: usize,
    pub degraded: bool,
}

impl Alignment {
    pub fn new() -> Self {
        Self {
            remaining: MYERS_TOTAL,
            degraded: false,
        }
    }

    /// Align the entire sequences, including replacement ranges. Large windows
    /// use unique anchors, then Myers on the smaller windows between them.
    pub fn run<T: Copy + Eq + Hash>(&mut self, old: &[T], new: &[T], mut emit: impl FnMut(DiffOp)) {
        if window_cost(old.len(), new.len()) <= MYERS_WINDOW {
            self.window(old, new, 0, 0, &mut emit);
            return;
        }
        let prefix = common_prefix(old.iter(), new.iter());
        let suffix = common_prefix(old[prefix..].iter().rev(), new[prefix..].iter().rev());
        if prefix != 0 {
            emit(equal(0, 0, prefix));
        }
        let old_end = old.len() - suffix;
        let new_end = new.len() - suffix;
        let mut a = prefix;
        let mut b = prefix;
        let anchors = unique_anchors(&old[a..old_end], &new[b..new_end]);
        let ordered = increasing_positions(anchors.iter().map(|&(_, j)| j));
        for k in ordered {
            let (i, j) = anchors[k];
            let (i, j) = (i + prefix, j + prefix);
            self.window(&old[a..i], &new[b..j], a, b, &mut emit);
            emit(equal(i, j, 1));
            a = i + 1;
            b = j + 1;
        }
        self.window(&old[a..old_end], &new[b..new_end], a, b, &mut emit);
        if suffix != 0 {
            emit(equal(old_end, new_end, suffix));
        }
    }

    fn window<T: Copy + Eq + Hash>(
        &mut self,
        old: &[T],
        new: &[T],
        a: usize,
        b: usize,
        emit: &mut impl FnMut(DiffOp),
    ) {
        let prefix = common_prefix(old.iter(), new.iter());
        let suffix = common_prefix(old[prefix..].iter().rev(), new[prefix..].iter().rev());
        if prefix != 0 {
            emit(equal(a, b, prefix));
        }
        let old_end = old.len() - suffix;
        let new_end = new.len() - suffix;
        let old = &old[prefix..old_end];
        let new = &new[prefix..new_end];
        let (a, b) = (a + prefix, b + prefix);
        let cost = window_cost(old.len(), new.len());
        if !old.is_empty() && !new.is_empty() && cost <= MYERS_WINDOW.min(self.remaining) {
            self.remaining -= cost;
            for op in capture_diff_slices(Algorithm::Myers, old, new) {
                let (tag, x, y) = op.as_tag_tuple();
                emit(match tag {
                    similar::DiffTag::Equal => equal(a + x.start, b + y.start, x.len()),
                    _ => replace(x.start + a..x.end + a, y.start + b..y.end + b),
                });
            }
        } else if !old.is_empty() || !new.is_empty() {
            self.degraded |= !old.is_empty() && !new.is_empty();
            emit(replace(a..a + old.len(), b..b + new.len()));
        }
        if suffix != 0 {
            emit(equal(a + old.len(), b + new.len(), suffix));
        }
    }
}

fn window_cost(a: usize, b: usize) -> usize {
    if a == 0 || b == 0 {
        0
    } else {
        (a + b).saturating_pow(2)
    }
}

fn common_prefix<T: Eq>(a: impl Iterator<Item = T>, b: impl Iterator<Item = T>) -> usize {
    a.zip(b).take_while(|(a, b)| a == b).count()
}

fn equal(old_index: usize, new_index: usize, len: usize) -> DiffOp {
    DiffOp::Equal {
        old_index,
        new_index,
        len,
    }
}

fn replace(old: Range<usize>, new: Range<usize>) -> DiffOp {
    DiffOp::Replace {
        old_index: old.start,
        old_len: old.len(),
        new_index: new.start,
        new_len: new.len(),
    }
}

fn unique_anchors<T: Copy + Eq + Hash>(old: &[T], new: &[T]) -> Vec<(usize, usize)> {
    fn positions<T: Copy + Eq + Hash>(items: &[T]) -> HashMap<T, Option<usize>> {
        let mut positions = HashMap::new();
        for (i, &value) in items.iter().enumerate() {
            positions
                .entry(value)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(i));
        }
        positions
    }
    let left = positions(old);
    let right = positions(new);
    old.iter()
        .enumerate()
        .filter_map(|(i, value)| {
            (left.get(value) == Some(&Some(i))).then_some(())?;
            Some((i, right.get(value).copied().flatten()?))
        })
        .collect()
}

/// Recover one deterministic longest increasing subsequence, as input indices.
pub(super) fn increasing_positions(values: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut tails: Vec<(usize, usize)> = Vec::new();
    let mut previous = Vec::new();
    for (i, value) in values.enumerate() {
        let k = tails.partition_point(|&(tail, _)| tail < value);
        previous.push(k.checked_sub(1).map(|j| tails[j].1));
        if k == tails.len() {
            tails.push((value, i));
        } else {
            tails[k] = (value, i);
        }
    }
    let mut ordered = Vec::with_capacity(tails.len());
    let mut cursor = tails.last().map(|&(_, i)| i);
    while let Some(i) = cursor {
        ordered.push(i);
        cursor = previous[i];
    }
    ordered.reverse();
    ordered
}
