mod align;
mod matching;
mod model;
mod paint;
mod syntax;

use similar::DiffTag;
use tree_sitter::Parser;

pub use model::{
    ByteRange, ChangeMagnitude, DiffOperation, DiffSide, PaintingPreset, STRUCTURED_DIFF_VERSION,
    StructuredDiff,
};

use self::{
    align::Alignment,
    matching::Matches,
    paint::Painting,
    syntax::{NONE, Syntax, TokenClass},
};
use crate::{ContentError, MAX_LINES, languages};

const MAX_STRUCTURED_BYTES: usize = 2 * 1024 * 1024;

/// Compares decoded UTF-8 using the named tree-sitter grammar, or bounded
/// word-level alignment when the name is unknown. A large residual sets
/// [`StructuredDiff::large_residual`]. Inputs beyond 2 MiB or 20,000 lines
/// per side are rejected.
pub fn structured_diff(
    language: &str,
    old: &str,
    new: &str,
    preset: PaintingPreset,
) -> Result<StructuredDiff, ContentError> {
    diff_presets(language, old, new, [preset]).map(|[diff]| diff)
}

/// Build both painting presets from one syntax parse and structural match.
pub fn structured_diff_presets(
    language: &str,
    old: &str,
    new: &str,
) -> Result<[StructuredDiff; 2], ContentError> {
    diff_presets(
        language,
        old,
        new,
        [PaintingPreset::Minimal, PaintingPreset::Full],
    )
}

/// Bounded word alignment for a paired removed/added patch line.
pub fn patch_word_changes(old: &str, new: &str) -> Vec<DiffOperation> {
    const MAX_PATCH_LINE_BYTES: usize = 16 * 1024;
    if old == new || old.len().max(new.len()) > MAX_PATCH_LINE_BYTES {
        return Vec::new();
    }
    let mut painting = Painting::new(old, new, PaintingPreset::Full);
    painting.words(&mut Alignment::new());
    painting.operations
}

/// Exact line matches for a display projection. Alignment is monotonic and
/// uses the same bounded sequence comparison as the structural matcher.
pub fn aligned_lines(
    old: &[&str],
    new: &[&str],
) -> Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let mut matched = Vec::new();
    Alignment::new().run(old, new, |op| {
        let (tag, old, new) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            matched.push((old, new));
        }
    });
    matched
}

fn diff_presets<const N: usize>(
    language: &str,
    old: &str,
    new: &str,
    presets: [PaintingPreset; N],
) -> Result<[StructuredDiff; N], ContentError> {
    let spec = languages::spec(language);
    if old.len().max(new.len()) > MAX_STRUCTURED_BYTES {
        return Err(ContentError::OverBudget("2 MiB"));
    }
    if [old, new]
        .into_iter()
        .any(|text| text.split_inclusive('\n').nth(MAX_LINES as usize).is_some())
    {
        return Err(ContentError::OverBudget("20,000 lines"));
    }
    let output = |preset, magnitude, large_residual, operations| StructuredDiff {
        version: STRUCTURED_DIFF_VERSION,
        language: spec.map_or("text", |spec| spec.name).to_owned(),
        encoding: None,
        preset,
        magnitude,
        large_residual,
        operations,
    };
    if old == new {
        return Ok(
            presets.map(|preset| output(preset, ChangeMagnitude::Unchanged, false, Vec::new()))
        );
    }
    let line_endings = crlf_bytes(old).eq(crlf_bytes(new));
    let blank = old.trim().is_empty() && new.trim().is_empty();
    let syntax = if let Some(spec) = spec {
        let mut parser = Parser::new();
        parser
            .set_language(&(spec.language)())
            .map_err(|_| ContentError::Unsupported)?;
        let mut collect = |text| {
            syntax::parse(&mut parser, text).and_then(|tree| Syntax::collect(&tree, spec, text))
        };
        collect(old).zip(collect(new))
    } else {
        None
    };
    let mut align = Alignment::new();
    let (magnitude, large_residual, matched) = if let Some((old, new)) = &syntax {
        let matches = Matches::structural(old, new, &mut align);
        let moves = matches
            .as_ref()
            .map_or_else(Vec::new, |matches| matches.moves(old, new));
        let large_residual = matches.is_none();
        let mut matches = matches.unwrap_or_else(|| residual_matches(old, new, &mut align));
        matches.reconcile_mapping_separators(old, new, &moves);
        (
            magnitude(old, new, &matches, &moves),
            large_residual,
            Some((matches, moves)),
        )
    } else {
        let magnitude = if old.split_whitespace().eq(new.split_whitespace()) {
            ChangeMagnitude::WhitespaceOnly
        } else {
            ChangeMagnitude::Edited
        };
        (magnitude, spec.is_some() && !blank, None)
    };
    let magnitude = if line_endings {
        ChangeMagnitude::LineEndingOnly
    } else if blank {
        ChangeMagnitude::WhitespaceOnly
    } else {
        magnitude
    };
    Ok(presets.map(|preset| {
        let mut paint_align = align;
        let mut painting = Painting::new(old, new, preset);
        if let (Some((old, new)), Some((matches, moves))) = (&syntax, &matched) {
            painting.syntax(old, new, matches, moves, &mut paint_align);
        } else {
            painting.words(&mut paint_align);
        }
        let mut operations = painting.operations;
        operations.sort_unstable_by_key(operation_order);
        output(
            preset,
            magnitude,
            large_residual || paint_align.degraded,
            operations,
        )
    }))
}

fn residual_matches(old: &Syntax<'_>, new: &Syntax<'_>, align: &mut Alignment) -> Matches {
    // Keep token kinds and immediate parent kinds even when the full tree
    // cannot be matched within budget. This avoids anchoring on unrelated
    // repeated punctuation and tokens inside other grammar contexts.
    fn tokens<'a>(syntax: &Syntax<'a>) -> Vec<((u16, u16), &'a str)> {
        syntax
            .leaves
            .iter()
            .map(|&i| {
                let node = &syntax.nodes[i];
                let parent = syntax
                    .nodes
                    .get(node.parent)
                    .map_or(0, |parent| parent.kind);
                ((node.kind, parent), syntax.leaf_text(i))
            })
            .collect()
    }
    let a = tokens(old);
    let b = tokens(new);
    let mut matches = Matches::new(old.nodes.len(), new.nodes.len());
    align.run(&a, &b, |op| {
        let (tag, x, y) = op.as_tag_tuple();
        if tag == DiffTag::Equal || x.len() == y.len() {
            for (i, j) in x.zip(y) {
                if a[i].0 == b[j].0 {
                    matches.link(old.leaves[i], new.leaves[j]);
                }
            }
        }
    });
    matches
}

fn magnitude(
    old: &Syntax<'_>,
    new: &Syntax<'_>,
    matches: &Matches,
    moves: &[(usize, usize)],
) -> ChangeMagnitude {
    use ChangeMagnitude::*;
    let ordinary_gaps = |syntax: &Syntax<'_>| {
        (0..=syntax.leaves.len())
            .all(|i| syntax.slice(syntax.gap(i)).chars().all(char::is_whitespace))
    };
    if !ordinary_gaps(old) || !ordinary_gaps(new) {
        return Edited;
    }
    if projection(old, Skip::None).eq(projection(new, Skip::None)) {
        return WhitespaceOnly;
    }
    if projection(old, Skip::Comments).eq(projection(new, Skip::Comments)) {
        return CommentOnly;
    }
    if projection(old, Skip::TrailingCommas).eq(projection(new, Skip::TrailingCommas)) {
        return FormattingOnly;
    }
    if !moves.is_empty()
        && old.leaves.iter().all(|&i| {
            let j = matches.old[i];
            j != NONE && old.leaf_text(i) == new.leaf_text(j)
        })
        && new.leaves.iter().all(|&j| matches.new[j] != NONE)
    {
        return MoveOnly;
    }
    Edited
}

#[derive(Clone, Copy)]
enum Skip {
    None,
    Comments,
    TrailingCommas,
}

/// Compare syntax and token spelling while retaining every ancestor boundary.
/// Identical token sequences alone would miss a Python/YAML change of scope.
fn projection<'a>(
    syntax: &Syntax<'a>,
    skip: Skip,
) -> impl Iterator<Item = (usize, u16, u16, Option<&'a str>)> {
    let mut ancestors = Vec::new();
    syntax
        .nodes
        .iter()
        .enumerate()
        .filter_map(move |(i, node)| {
            while ancestors.last().is_some_and(|&end| end <= i) {
                ancestors.pop();
            }
            let text = (node.end == i + 1).then(|| syntax.leaf_text(i));
            match skip {
                Skip::Comments if node.class == TokenClass::Comment => return None,
                Skip::TrailingCommas if text == Some(",") && node.parent != NONE => {
                    if let Some(next) = syntax.nodes.get(i + 1)
                        && next.parent == node.parent
                        && next.end == i + 2
                        && matches!(syntax.leaf_text(i + 1), ")" | "]" | "}")
                    {
                        return None;
                    }
                }
                _ => (),
            }
            let depth = ancestors.len();
            if text.is_none() {
                ancestors.push(node.end);
            }
            Some((depth, node.kind, node.field, text))
        })
}

fn crlf_bytes(text: &str) -> impl Iterator<Item = u8> + '_ {
    text.bytes().enumerate().filter_map(move |(i, byte)| {
        (byte != b'\r' || text.as_bytes().get(i + 1) != Some(&b'\n')).then_some(byte)
    })
}

fn operation_order(op: &DiffOperation) -> (bool, ByteRange, u8, Option<ByteRange>) {
    match *op {
        DiffOperation::Move { old, new } => (false, new.range, 0, Some(old.range)),
        DiffOperation::Update { old, new } => (false, new.range, 1, Some(old.range)),
        DiffOperation::Insert { new } => (false, new.range, 2, None),
        DiffOperation::Delete { old } => (true, old.range, 3, None),
    }
}
