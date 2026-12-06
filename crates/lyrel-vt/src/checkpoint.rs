use base64::{Engine as _, engine::general_purpose::STANDARD};
use bincode::Options;
use lyrel_wire::holder::LOGICAL_STATE_BYTES;
use rio_vt::performer::handler::{Handler, Processor};

use crate::{Grid, screen::Terminal};

const RAW_LIMIT: usize = LOGICAL_STATE_BYTES / 4 * 3;

pub(crate) fn codec(limit: usize) -> impl Options {
    bincode::DefaultOptions::new().with_limit(limit as u64)
}

impl Grid {
    /// Capture operational state at a safe cut selected from the ordered PTY stream.
    pub fn checkpoint(&self) -> Option<String> {
        if !self.terminal.graphics.can_checkpoint() {
            return None;
        }
        let bytes = codec(RAW_LIMIT).serialize(&self.terminal).ok()?;
        Some(STANDARD.encode(bytes))
    }

    /// Encode the operational state as it will be after an index commit. The
    /// resident prefix remains available until the Holder confirms that commit.
    pub fn checkpoint_after_cold_swap(&mut self, pages: usize) -> Option<String> {
        let prefix = self.terminal.history.take_prefix(pages);
        let checkpoint = self.checkpoint();
        self.terminal.history.restore_prefix(prefix);
        checkpoint
    }

    pub fn restore(state: &str) -> Option<Self> {
        if state.len() > LOGICAL_STATE_BYTES {
            return None;
        }
        let bytes = STANDARD.decode(state).ok()?;
        let terminal: Terminal = codec(RAW_LIMIT).deserialize(&bytes).ok()?;
        if !terminal.valid_checkpoint() {
            return None;
        }
        let mut parser = Processor::default();
        if let Some(ch) = terminal.preceding {
            struct Discard;
            impl Handler for Discard {}
            parser.advance(&mut Discard, ch.encode_utf8(&mut [0; 4]).as_bytes());
        }
        Some(Self { terminal, parser })
    }

    pub fn size(&self) -> lyrel_wire::terminal::Size {
        self.terminal.size
    }
}

pub(crate) mod charsets {
    use rio_vt::crosswords::pos::StandardCharset;
    use serde::{Deserialize, Serialize};

    pub fn serialize<S: serde::Serializer>(
        values: &[StandardCharset; 4],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        values
            .map(|charset| charset != StandardCharset::Ascii)
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[StandardCharset; 4], D::Error> {
        Ok(<[bool; 4]>::deserialize(deserializer)?.map(|line_drawing| {
            if line_drawing {
                StandardCharset::SpecialCharacterAndLineDrawing
            } else {
                StandardCharset::Ascii
            }
        }))
    }
}

pub(crate) mod charset_index {
    use rio_vt::crosswords::pos::CharsetIndex;
    use serde::{Deserialize, Serialize};

    pub fn serialize<S: serde::Serializer>(
        value: &CharsetIndex,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        (*value as u8).serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<CharsetIndex, D::Error> {
        use CharsetIndex::{G0, G1, G2, G3};
        [G0, G1, G2, G3]
            .get(u8::deserialize(deserializer)? as usize)
            .copied()
            .ok_or_else(|| serde::de::Error::custom("invalid terminal character set"))
    }
}

pub(crate) mod keyboard {
    use rio_vt::ansi::KeyboardModes;
    use serde::Deserialize;

    pub fn serialize<S: serde::Serializer>(
        values: &[KeyboardModes],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(values.iter().map(|value| value.bits()))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<KeyboardModes>, D::Error> {
        Vec::<u8>::deserialize(deserializer)?
            .into_iter()
            .map(|bits| {
                KeyboardModes::from_bits(bits)
                    .ok_or_else(|| serde::de::Error::custom("invalid terminal keyboard mode"))
            })
            .collect()
    }
}

/// Tracks safe positions without reinterpreting terminal commands. The actual
/// byte stream, including unfinished sequences, is always applied by Rio.
#[derive(Default)]
pub struct SafeCut {
    state: Escape,
    utf8: [u8; 4],
    used: usize,
    needed: usize,
}

#[derive(Default, PartialEq, Eq)]
enum Escape {
    #[default]
    Ground,
    Start,
    Intermediate,
    Csi,
    DcsEntry,
    Dcs,
    String,
}

impl SafeCut {
    pub fn ground(&self) -> bool {
        self.state == Escape::Ground && self.needed == 0
    }

    /// Last safe cut reached by this byte slice, including its initial boundary.
    pub fn advance(&mut self, bytes: &[u8]) -> Option<usize> {
        if self.ground() && bytes.is_ascii() && !bytes.contains(&0x1b) {
            return Some(bytes.len());
        }
        let mut last = self.ground().then_some(0);
        for (index, &byte) in bytes.iter().enumerate() {
            self.byte(byte);
            if self.ground() {
                last = Some(index + 1);
            }
        }
        last
    }

    fn byte(&mut self, byte: u8) {
        use Escape::*;
        if self.needed != 0 {
            self.utf8[self.used] = byte;
            let utf8 = std::str::from_utf8(&self.utf8[..=self.used]);
            if utf8
                .as_ref()
                .is_err_and(|error| error.error_len().is_none())
            {
                self.used += 1;
                return;
            }
            self.needed = 0;
            if utf8.is_ok() || (0x80..=0xbf).contains(&byte) {
                return;
            }
        }
        self.state = match (&self.state, byte) {
            (_, 0x1b) => Start,
            (Ground, 0xc2..=0xf4) => {
                self.utf8[0] = byte;
                self.used = 1;
                self.needed = 1;
                Ground
            }
            (Ground, _) | (_, 0x18 | 0x1a) => Ground,
            (Start, b'[') => Csi,
            (Start, b'P') => DcsEntry,
            (Start, b']' | b'_' | b'X' | b'^') => String,
            (Start, 0x20..=0x2f) => Intermediate,
            (Start | Intermediate, 0x30..=0x7e) | (Csi, 0x40..=0x7e) => Ground,
            (DcsEntry, 0x40..=0x7e) => Dcs,
            (String, 7) | (Dcs, 0x9c) => Ground,
            (Start, _) => Start,
            (Intermediate, _) => Intermediate,
            (Csi, _) => Csi,
            (DcsEntry, _) => DcsEntry,
            (Dcs, _) => Dcs,
            (String, _) => String,
        };
    }
}
