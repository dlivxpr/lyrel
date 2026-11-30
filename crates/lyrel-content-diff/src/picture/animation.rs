//! Single-loop frame alignment and bounded Picture results.

use std::collections::HashMap;
use std::ops::Range;

use image::{ImageFormat, RgbaImage};
use lyrel_document::image::{animation::AnimationDecoder, raster::RasterError};
use serde::{Deserialize, Serialize};

use super::{
    MAX_PICTURE_BYTES, Picture, PictureError, PictureInput, RasterFormat, compare_picture, decode,
    pixels, raster_format,
};

pub const MAX_FRAMES: usize = 300;
/// Per-side decoded prefix. The first admitted canvas is always reviewable.
pub(crate) const DECODED_PREFIX_BYTES: usize = 32 * 1024 * 1024;
/// Includes both BGRA sides and the expanded RGBA heatmap that the UI retains.
const PRESENTATION_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Truncation {
    FrameLimit,
    PixelBudget,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStatus {
    Unchanged,
    Changed,
    Inserted,
    Deleted,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AnimationSide {
    frame_count: usize,
    duration_ms: u64,
    animated: bool,
}

impl AnimationSide {
    pub fn frame_count(self) -> usize {
        self.frame_count
    }
    pub fn duration_ms(self) -> u64 {
        self.duration_ms
    }
    pub fn is_animated(self) -> bool {
        self.animated
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FramePosition {
    index: usize,
    delay_ms: Option<u32>,
}

impl FramePosition {
    /// Zero-based position in the original animation (zero for a still).
    pub fn index(self) -> usize {
        self.index
    }
    pub fn delay_ms(self) -> Option<u32> {
        self.delay_ms
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FrameStep {
    before: Option<FramePosition>,
    after: Option<FramePosition>,
    status: FrameStatus,
    picture: Picture,
}

impl FrameStep {
    pub fn before(&self) -> Option<FramePosition> {
        self.before
    }
    pub fn after(&self) -> Option<FramePosition> {
        self.after
    }
    pub fn status(&self) -> FrameStatus {
        self.status
    }
    pub fn picture(&self) -> &Picture {
        &self.picture
    }
    pub fn into_picture(self) -> Picture {
        self.picture
    }
    pub fn is_retimed(&self) -> bool {
        matches!((self.before.and_then(FramePosition::delay_ms), self.after.and_then(FramePosition::delay_ms)),
            (Some(before), Some(after)) if before != after)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FrameRun {
    status: FrameStatus,
    steps: Range<usize>,
}

impl FrameRun {
    pub fn status(&self) -> FrameStatus {
        self.status
    }
    pub fn steps(&self) -> Range<usize> {
        self.steps.clone()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Animation {
    version: u32,
    before: Option<AnimationSide>,
    after: Option<AnimationSide>,
    truncation: Option<Truncation>,
    steps: Vec<FrameStep>,
    runs: Vec<FrameRun>,
}

impl Animation {
    pub fn before(&self) -> Option<AnimationSide> {
        self.before
    }
    pub fn after(&self) -> Option<AnimationSide> {
        self.after
    }
    pub fn truncation(&self) -> Option<Truncation> {
        self.truncation
    }
    pub fn steps(&self) -> &[FrameStep] {
        &self.steps
    }
    pub fn runs(&self) -> &[FrameRun] {
        &self.runs
    }
    pub fn into_steps(self) -> Vec<FrameStep> {
        self.steps
    }
    pub fn magnitude(&self) -> super::PictureMagnitude {
        use super::PictureMagnitude::*;
        self.steps
            .iter()
            .map(|step| {
                let magnitude = step.picture.magnitude();
                if step.is_retimed() && matches!(magnitude, Invisible | Imperceptible | Artifacts) {
                    Edited
                } else {
                    magnitude
                }
            })
            .max_by_key(|magnitude| match magnitude {
                Invisible => 0,
                Imperceptible => 1,
                Artifacts => 2,
                Edited => 3,
                Redrawn => 4,
                Replaced => 5,
            })
            .unwrap_or(Invisible)
    }
}

struct Frame {
    position: FramePosition,
    input: PictureInput,
}

struct Side {
    summary: Option<AnimationSide>,
    frames: Vec<Frame>,
    truncation: Option<Truncation>,
}

/// Recognizes animated GIF/WebP in either binary side. A still is a one-frame
/// sequence with no timing. Unrecognized format pairs go back to still routing.
pub(crate) fn compare_animations(
    before: &[u8],
    after: &[u8],
) -> Result<Option<Animation>, PictureError> {
    let (old_format, new_format) = (raster_format(before), raster_format(after));
    let animation_format = |format| match format {
        Some(RasterFormat::Gif) => Some(ImageFormat::Gif),
        Some(RasterFormat::WebP) => Some(ImageFormat::WebP),
        _ => None,
    };
    let (old_animation, new_animation) =
        (animation_format(old_format), animation_format(new_format));
    if old_animation.is_none() && new_animation.is_none() {
        return Ok(None);
    }
    if (!before.is_empty() && old_format.is_none()) || (!after.is_empty() && new_format.is_none()) {
        return Err(PictureError::IncompatibleSides);
    }
    if before.len() > MAX_PICTURE_BYTES || after.len() > MAX_PICTURE_BYTES {
        return Err(PictureError::OverBudget);
    }
    let open = |bytes, format: Option<ImageFormat>| {
        format
            .map(|format| AnimationDecoder::open(bytes, format, MAX_FRAMES))
            .transpose()
            .map(Option::flatten)
            .map_err(decode_error)
    };
    let old_animation = open(before, old_animation)?;
    let new_animation = open(after, new_animation)?;
    if old_animation.is_none() && new_animation.is_none() {
        return Ok(None);
    }
    let before = read_side(before, old_format, old_animation)?;
    let after = read_side(after, new_format, new_animation)?;
    align(before, after).map(Some)
}

fn read_side(
    bytes: &[u8],
    format: Option<RasterFormat>,
    decoder: Option<AnimationDecoder<'_>>,
) -> Result<Side, PictureError> {
    let (summary, mut frames, truncation) = match (format, decoder) {
        (None, _) => {
            return Ok(Side {
                summary: None,
                frames: Vec::new(),
                truncation: None,
            });
        }
        (Some(format), None) => (
            AnimationSide {
                frame_count: 1,
                duration_ms: 0,
                animated: false,
            },
            vec![Frame {
                position: FramePosition {
                    index: 0,
                    delay_ms: None,
                },
                input: decode(bytes, format)?,
            }],
            None,
        ),
        (Some(format), Some(mut decoder)) => {
            let frame_count = decoder.frame_count();
            let (w, h) = decoder.dimensions();
            // Check before the decoder allocates another full composited canvas.
            let pixel_limit = (DECODED_PREFIX_BYTES / (w as usize * h as usize * 4)).max(1);
            let limit = frame_count.min(MAX_FRAMES).min(pixel_limit);
            let truncation = if limit == frame_count {
                None
            } else if pixel_limit < MAX_FRAMES {
                Some(Truncation::PixelBudget)
            } else {
                Some(Truncation::FrameLimit)
            };
            let mut frames = Vec::with_capacity(limit);
            for index in 0..limit {
                let (pixels, delay) = decoder.read_frame().map_err(decode_error)?;
                frames.push(Frame {
                    position: FramePosition {
                        index,
                        delay_ms: Some(delay),
                    },
                    input: PictureInput::new(format, pixels),
                });
            }
            (
                AnimationSide {
                    frame_count,
                    duration_ms: decoder.duration_ms(),
                    animated: true,
                },
                frames,
                truncation,
            )
        }
    };
    for frame in &mut frames {
        // Hidden RGB is not a visual difference. Canonicalize once before
        // exact matching, including across re-encoded GIF/WebP/still pairs.
        for pixel in frame.input.pixels.pixels_mut() {
            if pixel[3] == 0 {
                pixel.0 = [0; 4];
            }
        }
    }
    Ok(Side {
        summary: Some(summary),
        frames,
        truncation,
    })
}

fn align(before: Side, after: Side) -> Result<Animation, PictureError> {
    let anchors = {
        let mut identities = HashMap::new();
        let old = frame_identities(&before.frames, &mut identities);
        let new = frame_identities(&after.frames, &mut identities);
        exact_anchors(&old, &new)
    };
    let (old_summary, new_summary) = (before.summary, after.summary);
    let (old_truncation, new_truncation) = (before.truncation, after.truncation);
    let mut truncation = match (old_truncation, new_truncation) {
        (Some(Truncation::PixelBudget), _) | (_, Some(Truncation::PixelBudget)) => {
            Some(Truncation::PixelBudget)
        }
        _ => old_truncation.or(new_truncation),
    };
    let (old_count, new_count) = (before.frames.len(), after.frames.len());
    let mut old = before.frames.into_iter();
    let mut new = after.frames.into_iter();
    let (mut old_ix, mut new_ix) = (0, 0);
    let mut steps = Vec::new();
    let mut runs: Vec<FrameRun> = Vec::new();
    let mut budget = PRESENTATION_BYTES;
    'alignment: for (old_anchor, new_anchor) in anchors.into_iter().chain([(old_count, new_count)])
    {
        let tail = old_anchor == old_count;
        while old_ix < old_anchor || new_ix < new_anchor {
            // If one prefix ran out of budget, its absent tail is unknown,
            // so don't report the other side's unpaired tail as insert/delete.
            if tail
                && ((old_ix == old_count && old_truncation.is_some())
                    || (new_ix == new_count && new_truncation.is_some()))
            {
                break;
            }
            let take_old = old_ix < old_anchor;
            let take_new = new_ix < new_anchor;
            if !push_step(
                &mut steps,
                &mut runs,
                &mut budget,
                take_old.then(|| old.next().unwrap()),
                take_new.then(|| new.next().unwrap()),
                false,
            )? {
                truncation = Some(Truncation::PixelBudget);
                break 'alignment;
            }
            old_ix += usize::from(take_old);
            new_ix += usize::from(take_new);
        }
        if tail {
            break;
        }
        if !push_step(
            &mut steps,
            &mut runs,
            &mut budget,
            old.next(),
            new.next(),
            true,
        )? {
            truncation = Some(Truncation::PixelBudget);
            break;
        }
        old_ix += 1;
        new_ix += 1;
    }
    Ok(Animation {
        version: 1,
        before: old_summary,
        after: new_summary,
        truncation,
        steps,
        runs,
    })
}

type FrameIdentities<'a> = HashMap<((u32, u32), &'a [u8]), usize>;

fn frame_identities<'a>(frames: &'a [Frame], identities: &mut FrameIdentities<'a>) -> Vec<usize> {
    frames
        .iter()
        .map(|frame| {
            let pixels: &RgbaImage = &frame.input.pixels;
            let next = identities.len();
            *identities
                .entry((pixels.dimensions(), pixels.as_raw()))
                .or_insert(next)
        })
        .collect()
}

fn push_step(
    steps: &mut Vec<FrameStep>,
    runs: &mut Vec<FrameRun>,
    budget: &mut usize,
    before: Option<Frame>,
    after: Option<Frame>,
    exact: bool,
) -> Result<bool, PictureError> {
    let old = before.as_ref().map(|frame| frame.input.pixels.dimensions());
    let new = after.as_ref().map(|frame| frame.input.pixels.dimensions());
    let (width, height) = pixels::comparison_dimensions(old.or(new).unwrap(), new.or(old).unwrap());
    let surfaces = usize::from(old.is_some()) + usize::from(new.is_some()) + usize::from(!exact);
    let cost = width as usize * height as usize * 4 * surfaces;
    if cost > *budget {
        return Ok(false);
    }
    let before_position = before.as_ref().map(|frame| frame.position);
    let after_position = after.as_ref().map(|frame| frame.position);
    let mut picture = compare_picture(
        before.map(|frame| frame.input),
        after.map(|frame| frame.input),
    )?;
    if old.is_none() || new.is_none() {
        let side = picture
            .before()
            .or_else(|| picture.after())
            .expect("aligned step has a side");
        (picture.stats, picture.regions, picture.heatmap) =
            pixels::compare_to_empty(side, picture.dimensions());
    }
    let status = match (before_position, after_position) {
        (None, Some(_)) => FrameStatus::Inserted,
        (Some(_), None) => FrameStatus::Deleted,
        _ if picture.stats().changed == 0 => FrameStatus::Unchanged,
        _ => FrameStatus::Changed,
    };
    let ix = steps.len();
    if let Some(run) = runs.last_mut().filter(|run| run.status == status) {
        run.steps.end = ix + 1;
    } else {
        runs.push(FrameRun {
            status,
            steps: ix..ix + 1,
        });
    }
    steps.push(FrameStep {
        before: before_position,
        after: after_position,
        status,
        picture,
    });
    *budget -= cost;
    Ok(true)
}

/// A longest common sequence of exact pixel identities splits substitutions
/// from insert/delete gaps. The 301×301 table is bounded independently of pixels.
fn exact_anchors(old: &[usize], new: &[usize]) -> Vec<(usize, usize)> {
    let stride = new.len() + 1;
    let mut lengths = vec![0u16; (old.len() + 1) * stride];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lengths[i * stride + j] = if old[i] == new[j] {
                1 + lengths[(i + 1) * stride + j + 1]
            } else {
                lengths[(i + 1) * stride + j].max(lengths[i * stride + j + 1])
            };
        }
    }
    let mut anchors = Vec::with_capacity(lengths[0] as usize);
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if lengths[(i + 1) * stride + j] >= lengths[i * stride + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    anchors
}

fn decode_error(error: RasterError) -> PictureError {
    match error {
        RasterError::OverBudget => PictureError::OverBudget,
        RasterError::Invalid => PictureError::DecodeFailed,
    }
}
