use similar::DiffTag;

use super::{
    ByteRange, DiffOperation, DiffSide, PaintingPreset,
    align::Alignment,
    matching::Matches,
    syntax::{NONE, Syntax, TokenClass},
};

const MAX_SEGMENTS: usize = 24_000;

pub(super) struct Painting<'a> {
    old: &'a str,
    new: &'a str,
    old_indent: Vec<ByteRange>,
    new_indent: Vec<ByteRange>,
    pub operations: Vec<DiffOperation>,
    preset: PaintingPreset,
}

impl<'a> Painting<'a> {
    pub fn new(old: &'a str, new: &'a str, preset: PaintingPreset) -> Self {
        let indent = |text: &str| {
            if preset == PaintingPreset::Minimal {
                indents(text)
            } else {
                Vec::new()
            }
        };
        Self {
            old,
            new,
            old_indent: indent(old),
            new_indent: indent(new),
            operations: Vec::new(),
            preset,
        }
    }

    pub fn syntax(
        &mut self,
        old: &Syntax<'_>,
        new: &Syntax<'_>,
        matches: &Matches,
        moves: &[(usize, usize)],
        align: &mut Alignment,
    ) {
        for &(i, j) in moves {
            self.operations.push(DiffOperation::Move {
                old: node_side(old, i),
                new: node_side(new, j),
            });
        }
        for &i in &old.leaves {
            let j = matches.old[i];
            let a = node_side(old, i);
            if j == NONE {
                self.push((!self.hide(old.nodes[i].class)).then_some(a), None);
            } else if old.leaf_text(i) != new.leaf_text(j) {
                let b = node_side(new, j);
                if old.nodes[i].class == new.nodes[j].class
                    && matches!(
                        old.nodes[i].class,
                        TokenClass::Comment | TokenClass::Literal | TokenClass::Recovery
                    )
                {
                    self.segments(a, b, align, false);
                } else {
                    self.push(
                        (!self.hide(old.nodes[i].class)).then_some(a),
                        (!self.hide(new.nodes[j].class)).then_some(b),
                    );
                }
            }
        }
        for &j in &new.leaves {
            if matches.new[j] == NONE && !self.hide(new.nodes[j].class) {
                self.push(None, Some(node_side(new, j)));
            }
        }
        self.gaps(old, new, matches);
    }

    fn hide(&self, class: TokenClass) -> bool {
        self.preset == PaintingPreset::Minimal && class == TokenClass::Delimiter
    }

    /// Match trivia between corresponding tokens first. At changed boundaries
    /// favor identical trivia at a single anchor before comparing changed gaps.
    fn gaps(&mut self, old: &Syntax<'_>, new: &Syntax<'_>, matches: &Matches) {
        let mut paired_a = vec![false; old.leaves.len() + 1];
        let mut paired_b = vec![false; new.leaves.len() + 1];
        for pass in 0..5 {
            for a in 0..paired_a.len() {
                if paired_a[a] {
                    continue;
                }
                let left = if a == 0 {
                    Some(0)
                } else {
                    leaf_position(new, matches.old[old.leaves[a - 1]]).map(|position| position + 1)
                };
                let right = if a == old.leaves.len() {
                    Some(new.leaves.len())
                } else {
                    leaf_position(new, matches.old[old.leaves[a]])
                };
                let unchanged = |&b: &usize| old.slice(old.gap(a)) == new.slice(new.gap(b));
                let b = match pass {
                    0 => right.filter(|&b| left == Some(b)),
                    1 => left.filter(unchanged),
                    2 => right.filter(unchanged),
                    3 => right,
                    _ => left,
                };
                if let Some(b) = b
                    && !paired_b[b]
                {
                    paired_a[a] = true;
                    paired_b[b] = true;
                    self.trimmed(gap_side(old, a), gap_side(new, b), true);
                }
            }
        }
        for (a, paired) in paired_a.into_iter().enumerate() {
            if !paired {
                self.push_trivia(Some(gap_side(old, a)), None);
            }
        }
        for (b, paired) in paired_b.into_iter().enumerate() {
            if !paired {
                self.push_trivia(None, Some(gap_side(new, b)));
            }
        }
    }

    pub fn words(&mut self, align: &mut Alignment) {
        let side = |text: &str| DiffSide {
            range: ByteRange {
                start: 0,
                end: text.len(),
            },
            declaration: None,
        };
        self.segments(side(self.old), side(self.new), align, true);
    }

    /// Both the lexical fallback and paired literals use the same delimiter
    /// and word segmentation, preserving source byte offsets on both sides.
    pub fn segments(&mut self, a: DiffSide, b: DiffSide, align: &mut Alignment, trivia: bool) {
        let old = tokenize(slice(self.old, a.range));
        let new = tokenize(slice(self.new, b.range));
        align.degraded |= old.truncated || new.truncated;
        let old_text = slice(self.old, a.range);
        let new_text = slice(self.new, b.range);
        let x: Vec<_> = old
            .ranges
            .iter()
            .map(|&range| slice(old_text, range))
            .collect();
        let y: Vec<_> = new
            .ranges
            .iter()
            .map(|&range| slice(new_text, range))
            .collect();
        align.run(&x, &y, |op| {
            let (tag, x, y) = op.as_tag_tuple();
            if tag == DiffTag::Equal {
                return;
            }
            let old = take_side(a, &old.ranges[x]);
            let new = take_side(b, &new.ranges[y]);
            // Equal whitespace prefixes and suffixes need not be painted,
            // but equal letters within a changed word are part of its range.
            if old
                .iter()
                .all(|side| slice(self.old, side.range).chars().all(char::is_whitespace))
                && new
                    .iter()
                    .all(|side| slice(self.new, side.range).chars().all(char::is_whitespace))
            {
                match (old, new) {
                    (Some(a), Some(b)) => self.trimmed(a, b, trivia),
                    _ if trivia => self.push_trivia(old, new),
                    _ => self.push(old, new),
                }
            } else {
                self.push(old, new);
            }
        });
    }

    fn trimmed(&mut self, mut a: DiffSide, mut b: DiffSide, trivia: bool) {
        let old = slice(self.old, a.range);
        let new = slice(self.new, b.range);
        if old == new {
            return;
        }
        let prefix = prefix_bytes(old.chars(), new.chars());
        let suffix = prefix_bytes(old[prefix..].chars().rev(), new[prefix..].chars().rev());
        a.range.start += prefix;
        b.range.start += prefix;
        a.range.end -= suffix;
        b.range.end -= suffix;
        if trivia {
            self.push_trivia(Some(a), Some(b));
        } else {
            self.push(Some(a), Some(b));
        }
    }

    fn push_trivia(&mut self, old: Option<DiffSide>, new: Option<DiffSide>) {
        let mut old = Trivia::new(old, &self.old_indent);
        let mut new = Trivia::new(new, &self.new_indent);
        loop {
            let a = old.next();
            let b = new.next();
            if a.is_none() && b.is_none() {
                break;
            }
            push_operation(&mut self.operations, a, b);
        }
    }

    fn push(&mut self, old: Option<DiffSide>, new: Option<DiffSide>) {
        push_operation(&mut self.operations, old, new);
    }
}

fn push_operation(
    operations: &mut Vec<DiffOperation>,
    old: Option<DiffSide>,
    new: Option<DiffSide>,
) {
    let a = old.filter(|side| side.range.start < side.range.end);
    let b = new.filter(|side| side.range.start < side.range.end);
    operations.push(match (a, b) {
        (Some(old), Some(new)) => DiffOperation::Update { old, new },
        (Some(old), None) => DiffOperation::Delete { old },
        (None, Some(new)) => DiffOperation::Insert { new },
        (None, None) => return,
    });
}

fn node_side(syntax: &Syntax<'_>, i: usize) -> DiffSide {
    let node = &syntax.nodes[i];
    DiffSide {
        range: node.span,
        declaration: syntax.header(i),
    }
}

fn gap_side(syntax: &Syntax<'_>, i: usize) -> DiffSide {
    let range = syntax.gap(i);
    DiffSide {
        range,
        declaration: syntax.gap_header(i, range),
    }
}

fn leaf_position(syntax: &Syntax<'_>, index: usize) -> Option<usize> {
    if index == NONE
        || syntax.nodes[index].end != index + 1
        || syntax.nodes[index].leaves.is_empty()
    {
        None
    } else {
        Some(syntax.nodes[index].leaves.start)
    }
}

fn slice(text: &str, range: ByteRange) -> &str {
    &text[range.start..range.end]
}

fn prefix_bytes(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    a.zip(b)
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum()
}

fn take_side(side: DiffSide, ranges: &[ByteRange]) -> Option<DiffSide> {
    let start = side.range.start + ranges.first()?.start;
    let end = side.range.start + ranges.last()?.end;
    Some(DiffSide {
        range: ByteRange { start, end },
        ..side
    })
}

struct Segments {
    ranges: Vec<ByteRange>,
    truncated: bool,
}

fn tokenize(text: &str) -> Segments {
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch.is_whitespace() {
            while chars.next_if(|&(_, next)| next.is_whitespace()).is_some() {}
        } else if !separator(ch) {
            while chars
                .next_if(|&(_, next)| !next.is_whitespace() && !separator(next))
                .is_some()
            {}
        }
        let end = chars.peek().map_or(text.len(), |&(pos, _)| pos);
        if ranges.len() == MAX_SEGMENTS {
            ranges.push(ByteRange {
                start,
                end: text.len(),
            });
            return Segments {
                ranges,
                truncated: true,
            };
        }
        ranges.push(ByteRange { start, end });
        start = end;
    }
    Segments {
        ranges,
        truncated: false,
    }
}

fn separator(ch: char) -> bool {
    matches!(ch, '.' | '/' | '-' | '_' | '"' | '\'' | '`')
}

fn indents(text: &str) -> Vec<ByteRange> {
    let mut offset = 0;
    let mut indents = Vec::new();
    for line in text.split_inclusive('\n') {
        let width = line
            .bytes()
            .take_while(|&byte| matches!(byte, b' ' | b'\t'))
            .count();
        if width != 0 {
            indents.push(ByteRange {
                start: offset,
                end: offset + width,
            });
        }
        offset += line.len();
    }
    indents
}

struct Trivia<'a> {
    side: Option<DiffSide>,
    indents: &'a [ByteRange],
}

impl<'a> Trivia<'a> {
    fn new(side: Option<DiffSide>, indents: &'a [ByteRange]) -> Self {
        let k = side.map_or(0, |side| {
            indents.partition_point(|indent| indent.end <= side.range.start)
        });
        Self {
            side,
            indents: &indents[k..],
        }
    }
}

impl Iterator for Trivia<'_> {
    type Item = DiffSide;

    fn next(&mut self) -> Option<Self::Item> {
        let mut side = self.side.take()?;
        while let Some((indent, rest)) = self.indents.split_first() {
            if indent.start >= side.range.end {
                break;
            }
            self.indents = rest;
            let start = side.range.start;
            side.range.start = indent.end;
            if start < indent.start {
                self.side = Some(side);
                return Some(DiffSide {
                    range: ByteRange {
                        start,
                        end: indent.start,
                    },
                    ..side
                });
            }
        }
        (side.range.start < side.range.end).then_some(side)
    }
}
