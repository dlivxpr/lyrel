//! Source coordinates and paint for the continuous code diff. The projection
//! is independent of Git and retains every row, including folded context.

use std::collections::BTreeMap;
use std::ops::Range;

use lyrel_content_diff::{
    ByteRange, ChangeMagnitude, ContentError, DiffOperation, DiffSide, aligned_lines,
    structured_diff_bytes,
};
use lyrel_core::core::config::{DiffContentPreset, DiffViewMode};

use crate::ui::diff_rows::{DiffSelection, RowId, Side};

// Disjoint from ordinary patch hunks. Row positions are stable across folds
// and presets, and ordered for the existing drag selection range.
const CODE_HUNK: usize = usize::MAX;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum PaintRole {
    Move,
    Insert,
    Delete,
    Update,
}

#[derive(PartialEq, Eq)]
pub(super) struct PaintSpan {
    pub(super) range: ByteRange,
    pub(super) role: PaintRole,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct LinePaint {
    pub(super) role: Option<PaintRole>,
    // Byte coordinates in the raw line, without its line terminator.
    pub(super) spans: Vec<PaintSpan>,
    declaration: Option<ByteRange>,
}

struct Source {
    text: String,
    starts: Vec<usize>,
    paint: [Vec<LinePaint>; 2],
}

impl Source {
    fn new(text: String) -> Self {
        let mut end = 0;
        let starts: Vec<_> = std::iter::once(0)
            .chain(text.split_inclusive('\n').map(|line| {
                end += line.len();
                end
            }))
            .collect();
        let paint =
            std::array::from_fn(|_| (1..starts.len()).map(|_| LinePaint::default()).collect());
        Self {
            text,
            starts,
            paint,
        }
    }

    fn len(&self) -> usize {
        self.starts.len() - 1
    }

    fn raw_line(&self, index: usize) -> &str {
        &self.text[self.starts[index]..self.starts[index + 1]]
    }

    fn line(&self, index: usize) -> &str {
        let raw = self.raw_line(index);
        raw.strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw)
    }

    fn line_at(&self, byte: usize) -> usize {
        self.starts.partition_point(|&start| start <= byte) - 1
    }

    fn mark(&mut self, preset: usize, operation: DiffSide, role: PaintRole) {
        let ByteRange { start, end } = operation.range;
        let first = self.line_at(start);
        let last = self.line_at(end - 1);
        for index in first..=last {
            let offset = self.starts[index];
            let content_end = offset + self.line(index).len();
            let paint = &mut self.paint[preset][index];
            paint.role = paint.role.max(Some(role));
            // Only the first line of a multi-line operation supplies its
            // header candidate. The range remains in the engine operation.
            if index == first
                && let Some(header) = operation.declaration
                && header.end <= start
                && paint
                    .declaration
                    .is_none_or(|previous| previous.start < header.start)
            {
                paint.declaration = Some(header);
            }
            let start = start.max(offset);
            let end = end.min(content_end);
            if start < end {
                paint.spans.push(PaintSpan {
                    range: ByteRange {
                        start: start - offset,
                        end: end - offset,
                    },
                    role,
                });
            }
        }
    }
}

/// Ordered source coordinates, zero-based on each side. `equal` includes
/// original line endings. A move is painted at its real location on each side.
#[derive(Clone, Copy)]
pub(super) struct CodePair {
    pub(super) old: Option<usize>,
    pub(super) new: Option<usize>,
    pub(super) equal: bool,
}

impl CodePair {
    fn line(self, side: Side) -> Option<usize> {
        match side {
            Side::Old => self.old,
            Side::New => self.new,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct MoveJump {
    pub(super) id: usize,
    pub(super) peer_line: usize,
}

/// Reusable code presentation created from decoded texts, regardless of how
/// they were obtained. Both presets share the same source/row coordinates.
pub(super) struct CodeDiff {
    old: Source,
    new: Source,
    pairs: Vec<CodePair>,
    moves: [BTreeMap<usize, Vec<MoveJump>>; 2],
    move_ranges: Vec<[ByteRange; 2]>,
    magnitude: ChangeMagnitude,
}

impl CodeDiff {
    pub(super) fn from_bytes(
        old_path: &str,
        new_path: &str,
        old: Vec<u8>,
        new: Vec<u8>,
    ) -> Result<Self, ContentError> {
        let ([old, new], [minimal, full]) =
            structured_diff_bytes(old_path, new_path, old, new)?.into_parts();
        Ok(Self::from_parts(old, new, Some(&minimal), full))
    }

    pub(super) fn from_member(code: lyrel_content_diff::non_text::ContentCode) -> Self {
        // Nested members carry one structural projection from the engine.
        Self::from_parts(code.before, code.after, None, code.diff)
    }

    fn from_parts(
        old: String,
        new: String,
        minimal: Option<&lyrel_content_diff::StructuredDiff>,
        full: lyrel_content_diff::StructuredDiff,
    ) -> Self {
        let mut old = Source::new(old);
        let mut new = Source::new(new);
        let pairs = align(&old, &new);
        for (preset, operations) in [&minimal.unwrap_or(&full).operations, &full.operations]
            .into_iter()
            .enumerate()
        {
            for &operation in operations {
                match operation {
                    DiffOperation::Insert { new: side } => {
                        new.mark(preset, side, PaintRole::Insert)
                    }
                    DiffOperation::Delete { old: side } => {
                        old.mark(preset, side, PaintRole::Delete)
                    }
                    DiffOperation::Update { old: a, new: b } => {
                        old.mark(preset, a, PaintRole::Update);
                        new.mark(preset, b, PaintRole::Update);
                    }
                    DiffOperation::Move { old: a, new: b } => {
                        old.mark(preset, a, PaintRole::Move);
                        new.mark(preset, b, PaintRole::Move);
                    }
                }
            }
        }
        let mut moves: [BTreeMap<usize, Vec<MoveJump>>; 2] = Default::default();
        let mut move_ranges = Vec::new();
        for operation in &full.operations {
            if let DiffOperation::Move { old: a, new: b } = operation {
                let id = move_ranges.len();
                move_ranges.push([a.range, b.range]);
                let before = old.line_at(a.range.start);
                let after = new.line_at(b.range.start);
                moves[0].entry(before).or_default().push(MoveJump {
                    id,
                    peer_line: after,
                });
                moves[1].entry(after).or_default().push(MoveJump {
                    id,
                    peer_line: before,
                });
            }
        }
        Ok(Self {
            old,
            new,
            pairs,
            moves,
            move_ranges,
            magnitude: full.magnitude,
        }
    }
    fn source(&self, side: Side) -> &Source {
        match side {
            Side::Old => &self.old,
            Side::New => &self.new,
        }
    }

    pub(super) fn text(&self, side: Side) -> &str {
        &self.source(side).text
    }

    pub(super) fn line(&self, side: Side, index: usize) -> &str {
        self.source(side).line(index)
    }

    pub(super) fn line_count(&self, side: Side) -> usize {
        self.source(side).len()
    }

    pub(super) fn magnitude(&self) -> ChangeMagnitude {
        self.magnitude
    }

    pub(super) fn pairs(&self) -> &[CodePair] {
        &self.pairs
    }

    pub(super) fn single_side(&self) -> Option<Side> {
        match (self.old.len(), self.new.len()) {
            (0, 1..) => Some(Side::New),
            (1.., 0) => Some(Side::Old),
            _ => None,
        }
    }

    pub(super) fn paint(&self, preset: DiffContentPreset, side: Side, index: usize) -> &LinePaint {
        &self.source(side).paint[usize::from(preset == DiffContentPreset::Full)][index]
    }

    pub(super) fn changed(&self, pair: CodePair) -> bool {
        !pair.equal
            || [Side::Old, Side::New].into_iter().any(|side| {
                pair.line(side).is_some_and(|line| {
                    self.paint(DiffContentPreset::Full, side, line)
                        .role
                        .is_some()
                })
            })
    }

    pub(super) fn declaration(&self, shown: Range<usize>) -> Option<&str> {
        let mut visible_start = [None, None];
        for pair in &self.pairs[shown] {
            for (column, side) in [Side::New, Side::Old].into_iter().enumerate() {
                let Some(line) = pair.line(side) else {
                    continue;
                };
                let source = self.source(side);
                let start = *visible_start[column].get_or_insert(source.starts[line]);
                if let Some(header) = self.paint(DiffContentPreset::Full, side, line).declaration
                    && header.start < start
                {
                    return source.text.get(header.start..header.end);
                }
            }
        }
        None
    }

    /// Controls only appear on the first source line of each paired move.
    pub(super) fn moves(&self, side: Side, line: usize) -> &[MoveJump] {
        self.moves[usize::from(side == Side::New)]
            .get(&line)
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn move_range_in_line(
        &self,
        id: usize,
        side: Side,
        line: usize,
    ) -> Option<ByteRange> {
        let source = self.source(side);
        let start = source.starts[line];
        let range = self.move_ranges.get(id)?[usize::from(side == Side::New)];
        let from = range.start.max(start);
        let to = range.end.min(start + source.line(line).len());
        (from < to).then(|| ByteRange {
            start: from - start,
            end: to - start,
        })
    }

    pub(super) fn copy(&self, selection: &DiffSelection) -> String {
        let (start, end) = selection.range();
        let row = start.row / 2;
        let mut output = String::new();
        let mut previous = None;
        let mut append = |side, line| {
            if let Some((previous_side, previous_line)) = previous {
                if side == previous_side && line == previous_line + 1 {
                    let source = self.source(side);
                    let raw = source.raw_line(previous_line);
                    output.push_str(&raw[source.line(previous_line).len()..]);
                } else {
                    output.push('\n');
                }
            }
            output.push_str(self.line(side, line));
            previous = Some((side, line));
        };
        for (index, pair) in self
            .pairs
            .iter()
            .copied()
            .enumerate()
            .take(end.row / 2 + 1)
            .skip(row)
        {
            if let Some(side) = selection.side {
                if let Some(line) = pair.line(side) {
                    append(side, line);
                }
            } else if !self.changed(pair) {
                if let Some(line) = pair.new {
                    append(Side::New, line);
                }
            } else {
                if let Some(line) = pair.old
                    && start <= code_row_id(index, false)
                {
                    append(Side::Old, line);
                }
                if let Some(line) = pair.new
                    && code_row_id(index, pair.old.is_some()) <= end
                {
                    append(Side::New, line);
                }
            }
        }
        output
    }
}

fn align(old: &Source, new: &Source) -> Vec<CodePair> {
    // Same trimmed source is a useful visual anchor after AST wrapping or
    // reindentation. Paint and raw copy still use the exact original bytes.
    let a: Vec<_> = (0..old.len()).map(|i| old.line(i).trim()).collect();
    let b: Vec<_> = (0..new.len()).map(|i| new.line(i).trim()).collect();
    let matched = aligned_lines(&a, &b);
    let mut pairs = Vec::with_capacity(a.len().max(b.len()));
    let mut cursors = (0, 0);
    let mut emit = |x: Range<usize>, y: Range<usize>| {
        for offset in 0..x.len().max(y.len()) {
            let old_index = (offset < x.len()).then_some(x.start + offset);
            let new_index = (offset < y.len()).then_some(y.start + offset);
            pairs.push(CodePair {
                old: old_index,
                new: new_index,
                equal: old_index
                    .zip(new_index)
                    .is_some_and(|(a, b)| old.raw_line(a) == new.raw_line(b)),
            });
        }
    };
    for (x, y) in matched {
        emit(cursors.0..x.start, cursors.1..y.start);
        cursors = (x.end, y.end);
        emit(x, y);
    }
    emit(cursors.0..a.len(), cursors.1..b.len());
    pairs
}

pub(super) fn code_row_id(pair: usize, second: bool) -> RowId {
    RowId {
        hunk: CODE_HUNK,
        row: pair * 2 + usize::from(second),
    }
}

pub(super) fn is_code_row(id: RowId) -> bool {
    id.hunk == CODE_HUNK
}

pub(super) fn code_mode(code: &CodeDiff, requested: DiffViewMode) -> DiffViewMode {
    if code.single_side().is_some() {
        DiffViewMode::Unified
    } else {
        requested
    }
}
