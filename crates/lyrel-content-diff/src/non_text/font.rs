mod decode;
mod glyph;
mod metadata;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use skrifa::{FontRef, MetadataProvider as _};
use ttf_parser::{Face, GlyphId};

use super::{
    ContainerKind, ContentContainer, ContentDiff, ContentMember, ContentNotice, MemberStatus,
};

pub(super) use decode::is_font;

const MAX_RASTERIZED_GLYPHS: usize = 500;

pub(super) fn compare(before: &[u8], after: &[u8]) -> ContentContainer {
    let mut result = ContentContainer::new(Vec::new(), 0).with_kind(ContainerKind::Font);
    let Err(notice) = compare_into(before, after, &mut result) else {
        return result;
    };
    result.notices.push(notice);
    result
}

struct Font<'a> {
    face: Face<'a>,
    glyphs: BTreeMap<GlyphKey<'a>, GlyphData>,
    outlines: glyph::Outlines<'a>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum GlyphKey<'a> {
    Unicode(u32),
    Variation(u32, u32),
    Name(&'a str),
    Index(u16),
}

impl GlyphKey<'_> {
    fn id(self) -> String {
        match self {
            Self::Unicode(code) => format!("U+{code:04X}"),
            Self::Variation(code, selector) => format!("U+{code:04X} U+{selector:04X}"),
            Self::Name(name) => format!("glyph/{name}"),
            Self::Index(id) => format!("gid/{id}"),
        }
    }
}

#[derive(Clone, Copy)]
struct GlyphData {
    index: GlyphId,
    mappings: u64,
}

impl<'a> Font<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, ContentNotice> {
        let face = Face::parse(bytes, 0).map_err(|_| ContentNotice::FontInvalid)?;
        let font = FontRef::new(bytes).map_err(|_| ContentNotice::FontInvalid)?;
        let glyphs = inventory(&face, &font);
        Ok(Self {
            face,
            glyphs,
            outlines: glyph::Outlines::new(font.outline_glyphs()),
        })
    }
}

fn inventory<'a>(face: &Face<'a>, font: &FontRef<'a>) -> BTreeMap<GlyphKey<'a>, GlyphData> {
    use skrifa::charmap::MapVariant;
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};

    let count = usize::from(face.number_of_glyphs());
    let mut keys = vec![(None, DefaultHasher::new()); count];
    let map = font.charmap();
    let nominal = map
        .mappings()
        .map(|(code, glyph)| (GlyphKey::Unicode(code), glyph));
    let variants = map
        .variant_mappings()
        .filter_map(|(code, selector, mapping)| {
            let MapVariant::Variant(glyph) = mapping else {
                return None;
            };
            Some((GlyphKey::Variation(code, selector), glyph))
        });
    for (candidate, glyph) in nominal.chain(variants) {
        if glyph.to_u32() != 0
            && let Some((key, mappings)) = keys.get_mut(glyph.to_u32() as usize)
        {
            if key.is_none_or(|current| candidate < current) {
                *key = Some(candidate);
            }
            candidate.hash(mappings);
        }
    }
    let mut glyphs = BTreeMap::new();
    for (ix, (key, mappings)) in keys.into_iter().enumerate() {
        let index = GlyphId(ix as u16);
        let key = key.unwrap_or_else(|| {
            face.tables()
                .post
                .and_then(|post| post.glyph_name(index))
                .filter(|name| !name.is_empty() && !glyphs.contains_key(&GlyphKey::Name(name)))
                .map_or(GlyphKey::Index(index.0), GlyphKey::Name)
        });
        glyphs.insert(
            key,
            GlyphData {
                index,
                mappings: mappings.finish(),
            },
        );
    }
    glyphs
}

fn compare_into(
    before: &[u8],
    after: &[u8],
    result: &mut ContentContainer,
) -> Result<(), ContentNotice> {
    let unchanged_bytes = before == after;
    let before = decode::decode(before)?;
    if unchanged_bytes && let Some(before) = &before {
        let face = Face::parse(before, 0).map_err(|_| ContentNotice::FontInvalid)?;
        result.unchanged = usize::from(face.number_of_glyphs());
        return Ok(());
    }
    let after = decode::decode(after)?;
    let mut before = before.as_deref().map(Font::parse).transpose()?;
    let mut after = after.as_deref().map(Font::parse).transpose()?;
    metadata::compare(
        &mut result.members,
        before.as_ref().map(|font| &font.face),
        after.as_ref().map(|font| &font.face),
    );
    let mut changes = Vec::new();
    let mut metrics = [String::new(), String::new()];
    let mut vertical_metrics = [String::new(), String::new()];
    let mut limited = false;
    let empty = BTreeMap::new();
    let (left_face, left_glyphs, mut left_outlines) =
        before.as_mut().map_or((None, &empty, None), |font| {
            (Some(&font.face), &font.glyphs, Some(&mut font.outlines))
        });
    let (right_face, right_glyphs, mut right_outlines) =
        after.as_mut().map_or((None, &empty, None), |font| {
            (Some(&font.face), &font.glyphs, Some(&mut font.outlines))
        });
    let mut left = left_glyphs.iter().peekable();
    let mut right = right_glyphs.iter().peekable();
    while left.peek().is_some() || right.peek().is_some() {
        use std::cmp::Ordering;
        let (old, new) = match (left.peek(), right.peek()) {
            (Some((old, _)), Some((new, _))) => match old.cmp(new) {
                Ordering::Less => (left.next(), None),
                Ordering::Equal => (left.next(), right.next()),
                Ordering::Greater => (None, right.next()),
            },
            (Some(_), None) => (left.next(), None),
            (None, Some(_)) => (None, right.next()),
            (None, None) => unreachable!(),
        };
        let key = *old.or(new).expect("loop consumes at least one glyph").0;
        let old = old.map(|(_, data)| *data);
        let new = new.map(|(_, data)| *data);
        let old_metrics = left_face
            .zip(old)
            .map(|(face, data)| glyph::Metrics::new(face, data.index));
        let new_metrics = right_face
            .zip(new)
            .map(|(face, data)| glyph::Metrics::new(face, data.index));
        if let (Some(old), Some(new)) = (old, new)
            && old_metrics == new_metrics
            && old.mappings == new.mappings
        {
            let old_outlines = left_outlines.as_deref_mut().unwrap();
            let old_hash = old_outlines.fingerprint(old.index);
            let old_spent = old_outlines.fingerprint_work_exhausted();
            let new_outlines = right_outlines.as_deref_mut().unwrap();
            let new_hash = new_outlines.fingerprint(new.index);
            let new_spent = new_outlines.fingerprint_work_exhausted();
            if old_hash.is_some() && old_hash == new_hash {
                result.unchanged += 1;
                continue;
            }
            // The work ledger, not the member cap, bounds proof-of-unchanged.
            // Degrade instead of mislabeling unproven glyphs as edits.
            if old_spent || new_spent {
                limited = true;
                break;
            }
        }
        if changes.len() == MAX_RASTERIZED_GLYPHS {
            limited = true;
            continue;
        }
        let id = key.id();
        if old_metrics.and_then(glyph::Metrics::horizontal)
            != new_metrics.and_then(glyph::Metrics::horizontal)
        {
            for (lines, values) in metrics.iter_mut().zip([old_metrics, new_metrics]) {
                if let Some(values) = values.and_then(|metrics| metrics.horizontal()) {
                    metric_line(lines, &id, values);
                }
            }
        }
        if old_metrics.and_then(glyph::Metrics::vertical)
            != new_metrics.and_then(glyph::Metrics::vertical)
        {
            for (lines, values) in vertical_metrics.iter_mut().zip([old_metrics, new_metrics]) {
                if let Some(values) = values.and_then(|metrics| metrics.vertical()) {
                    metric_line(lines, &id, values);
                }
            }
        }
        let status = match (old, new) {
            (Some(_), Some(_)) => MemberStatus::Modified,
            (Some(_), None) => MemberStatus::Deleted,
            (None, Some(_)) => MemberStatus::Added,
            (None, None) => unreachable!(),
        };
        let old = old
            .zip(old_metrics)
            .map(|(data, metrics)| (data.index, metrics.units_per_em));
        let new = new
            .zip(new_metrics)
            .map(|(data, metrics)| (data.index, metrics.units_per_em));
        let content = glyph::compare(
            left_outlines.as_deref_mut().zip(old),
            right_outlines.as_deref_mut().zip(new),
        );
        changes.push(ContentMember::new(id, status, content));
    }
    let [old, new] = metrics;
    metadata::push(&mut result.members, "hmtx", old, new);
    let [old, new] = vertical_metrics;
    metadata::push(&mut result.members, "vmtx", old, new);
    result.members.extend(changes);
    if limited {
        result.notices.push(ContentNotice::FontGlyphLimit);
    }
    Ok(())
}

fn metric_line(
    output: &mut String,
    glyph: &str,
    (advance, bearing, origin): (Option<u16>, Option<i16>, Option<i16>),
) {
    write!(output, "{glyph}").unwrap();
    if let Some(advance) = advance {
        write!(output, " · advance={advance}").unwrap();
    }
    if let Some(bearing) = bearing {
        write!(output, " · bearing={bearing}").unwrap();
    }
    if let Some(origin) = origin {
        write!(output, " · vertOriginY={origin}").unwrap();
    }
    output.push('\n');
}
