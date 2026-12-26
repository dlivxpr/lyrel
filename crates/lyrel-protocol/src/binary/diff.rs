//! Diff revision streaming binary frame codec (opcodes `0x40`–`0x42`, reserved `0x40`–`0x4f`).
//!
//! Common header: `[opcode: u8][slot: u8][version: u8 == 1][revision: LEB128 varint (<= 8 bytes)]`.
//! Highlight run lengths are validated in **UTF-16 code units** to match Paseo `v0.22.4`
//! (`line.content.length` in JS). Unknown highlight style bytes (`23..=255`) decode to
//! [`DiffHighlightStyle::None`] per Paseo `v0.22.4` forward-compatibility behavior.

use std::fmt;

use bytes::Bytes;

use crate::limits::DIFF_BATCH_BYTES;

/// Start of the opcode range reserved for diff revision traffic.
pub const DIFF_OPCODE_RESERVED_START: u8 = 0x40;
/// Inclusive end of the opcode range reserved for diff revision traffic.
pub const DIFF_OPCODE_RESERVED_END: u8 = 0x4f;
/// Wire version byte expected in all diff frames.
pub const DIFF_FRAME_VERSION: u8 = 1;
/// Maximum byte length of a LEB128 varint in diff frames.
pub const DIFF_MAX_VARINT_BYTES: usize = 8;
/// Largest safe integer matching IEEE-754 double precision (`2^53 - 1`).
pub const DIFF_MAX_SAFE_UINT: u64 = (1u64 << 53) - 1;

const LINE_FLAG_HAS_RUNS: u8 = 0x80;

/// Active diff binary frame opcodes (`0x40`–`0x42`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DiffOpcode {
    /// Begins a diff revision with metadata entries.
    Begin = 0x40,
    /// Carries one batch of file hunks and highlighted lines.
    Bodies = 0x41,
    /// Completes a diff revision with omission and error status.
    End = 0x42,
}

impl DiffOpcode {
    /// Converts a raw opcode byte into a [`DiffOpcode`].
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x40 => Some(Self::Begin),
            0x41 => Some(Self::Bodies),
            0x42 => Some(Self::End),
            _ => None,
        }
    }
}

/// Syntax highlight style indices (`0..=22`) matching Paseo `DIFF_HIGHLIGHT_STYLES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DiffHighlightStyle {
    /// Unstyled text (`0`).
    None = 0,
    /// Language keyword (`1`).
    Keyword = 1,
    /// Comment (`2`).
    Comment = 2,
    /// String literal (`3`).
    String = 3,
    /// Numeric literal (`4`).
    Number = 4,
    /// Boolean/null/constant literal (`5`).
    Literal = 5,
    /// Function call/reference (`6`).
    Function = 6,
    /// Symbol definition (`7`).
    Definition = 7,
    /// Class identifier (`8`).
    Class = 8,
    /// Type identifier (`9`).
    Type = 9,
    /// Markup tag (`10`).
    Tag = 10,
    /// Markup attribute (`11`).
    Attribute = 11,
    /// Object/struct property (`12`).
    Property = 12,
    /// Variable identifier (`13`).
    Variable = 13,
    /// Operator token (`14`).
    Operator = 14,
    /// Punctuation token (`15`).
    Punctuation = 15,
    /// Regular expression literal (`16`).
    Regexp = 16,
    /// Escape sequence (`17`).
    Escape = 17,
    /// Metadata/preprocessor directive (`18`).
    Meta = 18,
    /// Document heading (`19`).
    Heading = 19,
    /// Hyperlink (`20`).
    Link = 20,
    /// Inline diff addition highlight (`21`).
    DiffAddition = 21,
    /// Inline diff deletion highlight (`22`).
    DiffDeletion = 22,
}

impl DiffHighlightStyle {
    /// All 23 defined highlight styles ordered by wire index (`0..=22`).
    pub const ALL: [Self; 23] = [
        Self::None,
        Self::Keyword,
        Self::Comment,
        Self::String,
        Self::Number,
        Self::Literal,
        Self::Function,
        Self::Definition,
        Self::Class,
        Self::Type,
        Self::Tag,
        Self::Attribute,
        Self::Property,
        Self::Variable,
        Self::Operator,
        Self::Punctuation,
        Self::Regexp,
        Self::Escape,
        Self::Meta,
        Self::Heading,
        Self::Link,
        Self::DiffAddition,
        Self::DiffDeletion,
    ];

    /// Maps a wire style byte to [`DiffHighlightStyle`], falling back to [`Self::None`] for
    /// unknown indices (`23..=255`) for Paseo `v0.22.4` forward compatibility.
    pub const fn from_wire_lossy(byte: u8) -> Self {
        let index = byte as usize;
        if index < Self::ALL.len() {
            Self::ALL[index]
        } else {
            Self::None
        }
    }
}

/// File change kind carried inside a [`DiffEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DiffChange {
    /// Newly added file (`0`).
    Added = 0,
    /// Modified existing file (`1`).
    Modified = 1,
    /// Deleted file (`2`).
    Deleted = 2,
    /// Renamed file (`3`).
    Renamed = 3,
}

impl DiffChange {
    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Added),
            1 => Some(Self::Modified),
            2 => Some(Self::Deleted),
            3 => Some(Self::Renamed),
            _ => None,
        }
    }
}

/// Content classification for a [`DiffEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DiffContentKind {
    /// UTF-8 text file (`0`).
    Text = 0,
    /// Binary file (`1`).
    Binary = 1,
}

impl DiffContentKind {
    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Text),
            1 => Some(Self::Binary),
            _ => None,
        }
    }
}

/// Line classification inside a [`DiffStreamHunk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DiffLineKind {
    /// Unchanged context line (`0`).
    Context = 0,
    /// Added line (`1`).
    Add = 1,
    /// Removed line (`2`).
    Remove = 2,
    /// Hunk header line (`3`).
    Header = 3,
}

impl DiffLineKind {
    const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Context),
            1 => Some(Self::Add),
            2 => Some(Self::Remove),
            3 => Some(Self::Header),
            _ => None,
        }
    }
}

/// Non-null diff error codes (`1..=5`; wire code `0` represents no error / `None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DiffErrorCode {
    /// Target directory is not a Git repository (`1`).
    NotGitRepo = 1,
    /// Requested Git ref could not be resolved (`2`).
    RefNotFound = 2,
    /// Compare range or arguments are invalid (`3`).
    InvalidCompare = 3,
    /// Subscription limit exceeded (`4`).
    TooManySubscriptions = 4,
    /// Unclassified error (`5`).
    Unknown = 5,
}

impl DiffErrorCode {
    const fn from_nonzero_byte(byte: u8) -> Result<Option<Self>, DiffFrameError> {
        match byte {
            0 => Ok(None),
            1 => Ok(Some(Self::NotGitRepo)),
            2 => Ok(Some(Self::RefNotFound)),
            3 => Ok(Some(Self::InvalidCompare)),
            4 => Ok(Some(Self::TooManySubscriptions)),
            5 => Ok(Some(Self::Unknown)),
            other => Err(DiffFrameError::UnknownEnumValue(other)),
        }
    }
}

/// Metadata summary for one changed file in a [`DiffBegin`] frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEntry {
    /// Current path of the file.
    pub path: String,
    /// Previous path if renamed (`""` on wire maps to `None`).
    pub old_path: Option<String>,
    /// File change kind (`0..=3`).
    pub change: DiffChange,
    /// Text or binary classification (`0..=1`).
    pub content: DiffContentKind,
    /// Number of added lines.
    pub additions: u64,
    /// Number of deleted lines.
    pub deletions: u64,
    /// Whether body hunks will follow (forbidden to be `true` when `content == Binary`).
    pub body: bool,
}

/// One syntax-highlighted run measured in **UTF-16 code units**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRun {
    /// Highlight style (`0..=22`).
    pub style: DiffHighlightStyle,
    /// Run length in UTF-16 code units (must be `>= 1`).
    pub length: u64,
}

/// One line inside a [`DiffStreamHunk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffStreamLine {
    /// Line kind (`0..=3`).
    pub kind: DiffLineKind,
    /// Line content text (strict UTF-8, BOM preserved).
    pub content: String,
    /// Optional highlight runs whose UTF-16 lengths sum to `content.encode_utf16().count()`.
    pub runs: Option<Vec<DiffRun>>,
}

/// One unified diff hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffStreamHunk {
    /// Starting line in the old file.
    pub old_start: u64,
    /// Line count in the old file.
    pub old_count: u64,
    /// Starting line in the new file.
    pub new_start: u64,
    /// Line count in the new file.
    pub new_count: u64,
    /// Lines belonging to this hunk.
    pub lines: Vec<DiffStreamLine>,
}

/// Streamed diff body for a single file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffBody {
    /// File path matching the corresponding [`DiffEntry`].
    pub path: String,
    /// Hunks for this file.
    pub hunks: Vec<DiffStreamHunk>,
}

/// `0x40 Begin` frame starting a diff revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffBegin {
    /// Multiplexed diff subscription slot byte.
    pub slot: u8,
    /// Revision number being transmitted.
    pub revision: u64,
    /// Base revision number (`0` for full snapshot).
    pub base_revision: u64,
    /// Base commit SHA (empty string when absent).
    pub base_sha: String,
    /// Head commit SHA (empty string when absent).
    pub head_sha: String,
    /// Merge-base commit SHA (empty string when absent).
    pub merge_base_sha: String,
    /// Changed file metadata entries.
    pub entries: Vec<DiffEntry>,
}

/// `0x41 Bodies` frame carrying a batch of file bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffBodies {
    /// Multiplexed diff subscription slot byte.
    pub slot: u8,
    /// Revision number being transmitted.
    pub revision: u64,
    /// File bodies included in this batch.
    pub files: Vec<DiffBody>,
}

/// Structured error carried inside a [`DiffEnd`] frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffError {
    /// Error code (`1..=5` on the wire).
    pub code: DiffErrorCode,
    /// Human-readable error message.
    pub message: String,
}

/// `0x42 End` frame concluding a diff revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffEnd {
    /// Multiplexed diff subscription slot byte.
    pub slot: u8,
    /// Revision number being concluded.
    pub revision: u64,
    /// Whether the overall diff exceeded size limits.
    pub diff_too_large: bool,
    /// Paths omitted from body streaming.
    pub omitted: Vec<String>,
    /// Optional error (`code = 0` on wire maps to `None`).
    pub error: Option<DiffError>,
}

/// Decoded diff revision binary frame (`0x40`–`0x42`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffFrame {
    /// `0x40 Begin`.
    Begin(DiffBegin),
    /// `0x41 Bodies`.
    Bodies(DiffBodies),
    /// `0x42 End`.
    End(DiffEnd),
}

/// Errors produced when encoding or decoding diff binary frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffFrameError {
    /// Input ended before the expected field completed.
    Truncated,
    /// Opcode byte was not `0x40`–`0x42`.
    UnknownOpcode(u8),
    /// Version byte was not `1`.
    UnknownVersion(u8),
    /// LEB128 varint exceeded 8 bytes.
    InvalidVarint,
    /// Unsigned integer exceeded [`DIFF_MAX_SAFE_UINT`] or overflowed.
    IntegerOverflow,
    /// Declared count/length exceeded remaining frame bytes.
    CountExceedsFrame,
    /// String bytes failed strict UTF-8 validation.
    InvalidUtf8,
    /// Unexpected bytes remained after parsing the frame.
    TrailingBytes,
    /// Enum byte was outside the valid range.
    UnknownEnumValue(u8),
    /// Flags byte in `End` frame was `> 1`.
    InvalidFlags(u8),
    /// Binary entry illegally set `body = true`, or entry body byte was `> 1`.
    BinaryEntryWithBody,
    /// Line omitted `has_runs` bit (`0x80`) while still declaring non-zero runs.
    RunsWithoutFlag,
    /// Highlight run declared zero length.
    InvalidRunLength,
    /// Sum of highlight run lengths did not equal the line's UTF-16 code unit count.
    RunsDoNotCoverLine,
}

impl fmt::Display for DiffFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated diff frame"),
            Self::UnknownOpcode(op) => write!(f, "unknown diff opcode: 0x{op:02x}"),
            Self::UnknownVersion(ver) => write!(f, "unknown diff frame version: {ver}"),
            Self::InvalidVarint => f.write_str("invalid LEB128 varint (> 8 bytes)"),
            Self::IntegerOverflow => f.write_str("diff integer exceeds safe uint range"),
            Self::CountExceedsFrame => f.write_str("diff count exceeds remaining frame bytes"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 in diff frame"),
            Self::TrailingBytes => f.write_str("trailing bytes after diff frame"),
            Self::UnknownEnumValue(val) => write!(f, "unknown diff enum value: {val}"),
            Self::InvalidFlags(flags) => write!(f, "invalid diff flags byte: 0x{flags:02x}"),
            Self::BinaryEntryWithBody => f.write_str("invalid diff entry body flag"),
            Self::RunsWithoutFlag => f.write_str("diff line encoded runs without flag 0x80"),
            Self::InvalidRunLength => f.write_str("diff highlight run length must be > 0"),
            Self::RunsDoNotCoverLine => {
                f.write_str("diff highlight runs do not match line UTF-16 length")
            }
        }
    }
}

impl std::error::Error for DiffFrameError {}

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn byte(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn uint(&mut self, mut value: u64) -> Result<(), DiffFrameError> {
        if value > DIFF_MAX_SAFE_UINT {
            return Err(DiffFrameError::IntegerOverflow);
        }
        loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                self.byte(low);
                return Ok(());
            }
            self.byte(low | 0x80);
        }
    }

    fn str(&mut self, value: &str) -> Result<(), DiffFrameError> {
        let bytes = value.as_bytes();
        self.uint(bytes.len() as u64)?;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn finish(self) -> Bytes {
        Bytes::from(self.bytes)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn byte(&mut self) -> Result<u8, DiffFrameError> {
        let Some(&b) = self.bytes.get(self.offset) else {
            return Err(DiffFrameError::Truncated);
        };
        self.offset += 1;
        Ok(b)
    }

    fn uint(&mut self) -> Result<u64, DiffFrameError> {
        let mut value: u64 = 0;
        let mut shift: u32 = 0;
        for _ in 0..DIFF_MAX_VARINT_BYTES {
            let b = self.byte()?;
            let payload = u64::from(b & 0x7f);
            let shifted = payload
                .checked_shl(shift)
                .ok_or(DiffFrameError::IntegerOverflow)?;
            value = value
                .checked_add(shifted)
                .ok_or(DiffFrameError::IntegerOverflow)?;
            if value > DIFF_MAX_SAFE_UINT {
                return Err(DiffFrameError::IntegerOverflow);
            }
            if b < 0x80 {
                return Ok(value);
            }
            shift += 7;
        }
        Err(DiffFrameError::InvalidVarint)
    }

    fn count(&mut self) -> Result<usize, DiffFrameError> {
        let value = self.uint()?;
        let remaining = self.bytes.len() - self.offset;
        let count = usize::try_from(value).map_err(|_| DiffFrameError::CountExceedsFrame)?;
        if count > remaining {
            return Err(DiffFrameError::CountExceedsFrame);
        }
        Ok(count)
    }

    fn str(&mut self) -> Result<String, DiffFrameError> {
        let size = self.count()?;
        let end = self
            .offset
            .checked_add(size)
            .ok_or(DiffFrameError::CountExceedsFrame)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(DiffFrameError::Truncated)?;
        self.offset = end;
        let text = std::str::from_utf8(slice).map_err(|_| DiffFrameError::InvalidUtf8)?;
        Ok(text.to_owned())
    }

    fn done(&self) -> Result<(), DiffFrameError> {
        if self.offset != self.bytes.len() {
            return Err(DiffFrameError::TrailingBytes);
        }
        Ok(())
    }
}

fn validate_runs(content: &str, runs: &[DiffRun]) -> Result<(), DiffFrameError> {
    let mut total: u64 = 0;
    for run in runs {
        if run.length == 0 || run.length > DIFF_MAX_SAFE_UINT {
            return Err(DiffFrameError::InvalidRunLength);
        }
        total = total
            .checked_add(run.length)
            .ok_or(DiffFrameError::IntegerOverflow)?;
    }
    let expected = content.encode_utf16().count() as u64;
    if total != expected {
        return Err(DiffFrameError::RunsDoNotCoverLine);
    }
    Ok(())
}

fn write_line(writer: &mut Writer, line: &DiffStreamLine) -> Result<(), DiffFrameError> {
    let has_runs = line.runs.is_some();
    if let Some(runs) = &line.runs {
        validate_runs(&line.content, runs)?;
    }
    let flags = (line.kind as u8) | if has_runs { LINE_FLAG_HAS_RUNS } else { 0 };
    writer.byte(flags);
    writer.str(&line.content)?;
    match &line.runs {
        Some(runs) => {
            writer.uint(runs.len() as u64)?;
            for run in runs {
                writer.byte(run.style as u8);
                writer.uint(run.length)?;
            }
        }
        None => writer.uint(0)?,
    }
    Ok(())
}

fn read_line(reader: &mut Reader<'_>) -> Result<DiffStreamLine, DiffFrameError> {
    let flags = reader.byte()?;
    let kind = DiffLineKind::from_byte(flags & 0x7f)
        .ok_or(DiffFrameError::UnknownEnumValue(flags & 0x7f))?;
    let content = reader.str()?;
    let count = reader.count()?;
    let mut runs = Vec::with_capacity(count);
    for _ in 0..count {
        let style = DiffHighlightStyle::from_wire_lossy(reader.byte()?);
        let length = reader.uint()?;
        runs.push(DiffRun { style, length });
    }
    if (flags & LINE_FLAG_HAS_RUNS) == 0 {
        if count != 0 {
            return Err(DiffFrameError::RunsWithoutFlag);
        }
        return Ok(DiffStreamLine {
            kind,
            content,
            runs: None,
        });
    }
    validate_runs(&content, &runs)?;
    Ok(DiffStreamLine {
        kind,
        content,
        runs: Some(runs),
    })
}

/// Encodes a [`DiffFrame`] into its Paseo `v0.22.4` wire representation.
pub fn encode_diff_frame(frame: &DiffFrame) -> Result<Bytes, DiffFrameError> {
    let mut writer = Writer::new();
    match frame {
        DiffFrame::Begin(begin) => {
            writer.byte(DiffOpcode::Begin as u8);
            writer.byte(begin.slot);
            writer.byte(DIFF_FRAME_VERSION);
            writer.uint(begin.revision)?;
            writer.uint(begin.base_revision)?;
            writer.str(&begin.base_sha)?;
            writer.str(&begin.head_sha)?;
            writer.str(&begin.merge_base_sha)?;
            writer.uint(begin.entries.len() as u64)?;
            for entry in &begin.entries {
                if entry.content == DiffContentKind::Binary && entry.body {
                    return Err(DiffFrameError::BinaryEntryWithBody);
                }
                writer.str(&entry.path)?;
                writer.str(entry.old_path.as_deref().unwrap_or(""))?;
                writer.byte(entry.change as u8);
                writer.byte(entry.content as u8);
                writer.uint(entry.additions)?;
                writer.uint(entry.deletions)?;
                writer.byte(u8::from(entry.body));
            }
        }
        DiffFrame::Bodies(bodies) => {
            writer.byte(DiffOpcode::Bodies as u8);
            writer.byte(bodies.slot);
            writer.byte(DIFF_FRAME_VERSION);
            writer.uint(bodies.revision)?;
            writer.uint(bodies.files.len() as u64)?;
            for file in &bodies.files {
                writer.str(&file.path)?;
                writer.uint(file.hunks.len() as u64)?;
                for hunk in &file.hunks {
                    writer.uint(hunk.old_start)?;
                    writer.uint(hunk.old_count)?;
                    writer.uint(hunk.new_start)?;
                    writer.uint(hunk.new_count)?;
                    writer.uint(hunk.lines.len() as u64)?;
                    for line in &hunk.lines {
                        write_line(&mut writer, line)?;
                    }
                }
            }
        }
        DiffFrame::End(end) => {
            writer.byte(DiffOpcode::End as u8);
            writer.byte(end.slot);
            writer.byte(DIFF_FRAME_VERSION);
            writer.uint(end.revision)?;
            writer.byte(u8::from(end.diff_too_large));
            writer.uint(end.omitted.len() as u64)?;
            for path in &end.omitted {
                writer.str(path)?;
            }
            match &end.error {
                Some(err) => {
                    writer.byte(err.code as u8);
                    writer.str(&err.message)?;
                }
                None => {
                    writer.byte(0);
                    writer.str("")?;
                }
            }
        }
    }
    Ok(writer.finish())
}

/// Decodes and strictly validates a Paseo `v0.22.4` diff binary frame.
pub fn decode_diff_frame(bytes: &[u8]) -> Result<DiffFrame, DiffFrameError> {
    let mut reader = Reader::new(bytes);
    let opcode = reader.byte()?;
    let slot = reader.byte()?;
    let version = reader.byte()?;
    if version != DIFF_FRAME_VERSION {
        return Err(DiffFrameError::UnknownVersion(version));
    }
    let revision = reader.uint()?;

    let frame = match DiffOpcode::from_byte(opcode) {
        Some(DiffOpcode::Begin) => {
            let base_revision = reader.uint()?;
            let base_sha = reader.str()?;
            let head_sha = reader.str()?;
            let merge_base_sha = reader.str()?;
            let count = reader.count()?;
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let path = reader.str()?;
                let raw_old_path = reader.str()?;
                let old_path = if raw_old_path.is_empty() {
                    None
                } else {
                    Some(raw_old_path)
                };
                let change_byte = reader.byte()?;
                let change = DiffChange::from_byte(change_byte)
                    .ok_or(DiffFrameError::UnknownEnumValue(change_byte))?;
                let content_byte = reader.byte()?;
                let content = DiffContentKind::from_byte(content_byte)
                    .ok_or(DiffFrameError::UnknownEnumValue(content_byte))?;
                let additions = reader.uint()?;
                let deletions = reader.uint()?;
                let body_byte = reader.byte()?;
                if body_byte > 1 || (content == DiffContentKind::Binary && body_byte == 1) {
                    return Err(DiffFrameError::BinaryEntryWithBody);
                }
                entries.push(DiffEntry {
                    path,
                    old_path,
                    change,
                    content,
                    additions,
                    deletions,
                    body: body_byte == 1,
                });
            }
            DiffFrame::Begin(DiffBegin {
                slot,
                revision,
                base_revision,
                base_sha,
                head_sha,
                merge_base_sha,
                entries,
            })
        }
        Some(DiffOpcode::Bodies) => {
            let file_count = reader.count()?;
            let mut files = Vec::with_capacity(file_count);
            for _ in 0..file_count {
                let path = reader.str()?;
                let hunk_count = reader.count()?;
                let mut hunks = Vec::with_capacity(hunk_count);
                for _ in 0..hunk_count {
                    let old_start = reader.uint()?;
                    let old_count = reader.uint()?;
                    let new_start = reader.uint()?;
                    let new_count = reader.uint()?;
                    let line_count = reader.count()?;
                    let mut lines = Vec::with_capacity(line_count);
                    for _ in 0..line_count {
                        lines.push(read_line(&mut reader)?);
                    }
                    hunks.push(DiffStreamHunk {
                        old_start,
                        old_count,
                        new_start,
                        new_count,
                        lines,
                    });
                }
                files.push(DiffBody { path, hunks });
            }
            DiffFrame::Bodies(DiffBodies {
                slot,
                revision,
                files,
            })
        }
        Some(DiffOpcode::End) => {
            let flags = reader.byte()?;
            if flags > 1 {
                return Err(DiffFrameError::InvalidFlags(flags));
            }
            let omitted_count = reader.count()?;
            let mut omitted = Vec::with_capacity(omitted_count);
            for _ in 0..omitted_count {
                omitted.push(reader.str()?);
            }
            let code_byte = reader.byte()?;
            let code = DiffErrorCode::from_nonzero_byte(code_byte)?;
            let message = reader.str()?;
            let error = code.map(|c| DiffError { code: c, message });
            DiffFrame::End(DiffEnd {
                slot,
                revision,
                diff_too_large: flags == 1,
                omitted,
                error,
            })
        }
        None => return Err(DiffFrameError::UnknownOpcode(opcode)),
    };

    reader.done()?;
    Ok(frame)
}

/// Splits diff file bodies into [`DiffBodies`] batches targeting [`DIFF_BATCH_BYTES`] (`256 KiB`).
///
/// Mirrors Paseo's `server/src/server/diff/batches.ts`: a single file larger than the target
/// is emitted as its own single-file batch.
pub fn pack_diff_bodies(
    slot: u8,
    revision: u64,
    files: Vec<DiffBody>,
) -> Result<Vec<DiffBodies>, DiffFrameError> {
    let mut batches = Vec::new();
    let mut current: Vec<DiffBody> = Vec::new();
    let mut current_bytes: usize = 0;

    for file in files {
        let single_len = encode_diff_frame(&DiffFrame::Bodies(DiffBodies {
            slot,
            revision,
            files: vec![file.clone()],
        }))?
        .len();

        if !current.is_empty() && current_bytes.saturating_add(single_len) > DIFF_BATCH_BYTES {
            batches.push(DiffBodies {
                slot,
                revision,
                files: std::mem::take(&mut current),
            });
            current_bytes = 0;
        }

        current.push(file);
        current_bytes = current_bytes.saturating_add(single_len);

        if current_bytes >= DIFF_BATCH_BYTES {
            batches.push(DiffBodies {
                slot,
                revision,
                files: std::mem::take(&mut current),
            });
            current_bytes = 0;
        }
    }

    if !current.is_empty() {
        batches.push(DiffBodies {
            slot,
            revision,
            files: current,
        });
    }

    Ok(batches)
}
