//! In-band Stream Splitter placed ahead of `lyrel-vt` in `lyrel-runtime`.
//!
//! Splits `ESC _ tsp;... ESC \` (or BEL-terminated) payloads out of the PTY
//! output stream at exact byte offsets so preceding bytes flush into `lyrel-vt`
//! before the APC is dispatched to `lyrel-tsp`, synchronous replies (`hello`,
//! `blobs`) are keyed by the APC end offset ahead of trailing `DA1` replies,
//! and `flow` surfaces capture the exact pre-APC logical line anchor.

const TSP_PREFIX: &[u8] = b"\x1b_tsp;";
const MAX_APC_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Segment {
    /// Non-TSP bytes to feed into `lyrel-vt` starting at `start`.
    VtBytes { start: u64, bytes: Vec<u8> },
    /// Complete TSP APC content (bytes after `ESC _ tsp;` and before ST/BEL),
    /// with `end` equal to the stream byte offset immediately after the terminator.
    TspApc { end: u64, content: Vec<u8> },
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    /// Holding a non-empty proper prefix of `\x1b_tsp;` starting at `start`.
    Prefix { start: u64, buf: Vec<u8> },
    /// Collecting bytes inside `\x1b_tsp; ...` until ST (`\x1b\\`) or BEL (`\x07`).
    InApc {
        content: Vec<u8>,
        escape: bool,
        dropping: bool,
    },
}

#[derive(Default)]
pub(crate) struct StreamSplitter {
    state: State,
}

impl StreamSplitter {
    pub(crate) fn is_ground(&self) -> bool {
        matches!(self.state, State::Ground)
    }

    pub(crate) fn feed(&mut self, start: u64, bytes: &[u8]) -> Vec<Segment> {
        let mut out = Vec::new();
        let mut vt_start: Option<u64> = None;
        let mut vt_buf: Vec<u8> = Vec::new();

        let flush_vt = |out: &mut Vec<Segment>, vt_start: &mut Option<u64>, vt_buf: &mut Vec<u8>| {
            if !vt_buf.is_empty() {
                out.push(Segment::VtBytes {
                    start: vt_start.take().unwrap_or(0),
                    bytes: std::mem::take(vt_buf),
                });
            } else {
                *vt_start = None;
            }
        };

        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            let offset = start + i as u64;
            match &mut self.state {
                State::Ground => {
                    if b == 0x1b {
                        self.state = State::Prefix {
                            start: offset,
                            buf: vec![b],
                        };
                    } else {
                        if vt_start.is_none() {
                            vt_start = Some(offset);
                        }
                        vt_buf.push(b);
                    }
                    i += 1;
                }
                State::Prefix {
                    start: prefix_start,
                    buf,
                } => {
                    let expected = TSP_PREFIX[buf.len()];
                    if b == expected {
                        buf.push(b);
                        i += 1;
                        if buf.len() == TSP_PREFIX.len() {
                            flush_vt(&mut out, &mut vt_start, &mut vt_buf);
                            self.state = State::InApc {
                                content: Vec::new(),
                                escape: false,
                                dropping: false,
                            };
                        }
                    } else {
                        // Not a TSP APC: flush buffered prefix bytes as VT bytes and re-process `b`.
                        let pstart = *prefix_start;
                        let pbytes = std::mem::take(buf);
                        self.state = State::Ground;
                        if vt_start.is_none() {
                            vt_start = Some(pstart);
                        }
                        vt_buf.extend_from_slice(&pbytes);
                        // Do not increment `i`; re-evaluate `b` in Ground state
                        // (so a second `0x1b` immediately starts a fresh prefix).
                    }
                }
                State::InApc {
                    content,
                    escape,
                    dropping,
                } => {
                    i += 1;
                    if (*escape && b == b'\\') || b == 0x07 {
                        let was_dropping = *dropping;
                        let body = std::mem::take(content);
                        self.state = State::Ground;
                        if !was_dropping {
                            out.push(Segment::TspApc {
                                end: offset + 1,
                                content: body,
                            });
                        }
                    } else if matches!(b, 0x18 | 0x1a) {
                        self.state = State::Ground;
                    } else if b == 0x1b {
                        if *escape && !*dropping && content.len() < MAX_APC_BYTES {
                            content.push(0x1b);
                        }
                        *escape = true;
                    } else {
                        if *escape {
                            if !*dropping && content.len() < MAX_APC_BYTES {
                                content.push(0x1b);
                            }
                            *escape = false;
                        }
                        if !*dropping {
                            if content.len() < MAX_APC_BYTES {
                                content.push(b);
                            } else {
                                content.clear();
                                *dropping = true;
                            }
                        }
                    }
                }
            }
        }
        flush_vt(&mut out, &mut vt_start, &mut vt_buf);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_single_buffer_hello_followed_by_da1_and_newlines() {
        let mut splitter = StreamSplitter::default();
        let input = b"line1\r\nline2\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\\x1b[c\r\nline3\r\n";
        let segments = splitter.feed(100, input);
        assert!(splitter.is_ground());
        assert_eq!(segments.len(), 3);
        assert_eq!(
            segments[0],
            Segment::VtBytes {
                start: 100,
                bytes: b"line1\r\nline2".to_vec(),
            }
        );
        let apc_end = 100 + b"line1\r\nline2\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\".len() as u64;
        assert_eq!(
            segments[1],
            Segment::TspApc {
                end: apc_end,
                content: br#"q;{"q":"hello","v":[1]}"#.to_vec(),
            }
        );
        assert_eq!(
            segments[2],
            Segment::VtBytes {
                start: apc_end,
                bytes: b"\x1b[c\r\nline3\r\n".to_vec(),
            }
        );
    }

    #[test]
    fn passes_through_non_tsp_apc_like_kitty_graphics() {
        let mut splitter = StreamSplitter::default();
        let input = b"hi\x1b_Gf=32;AAAA\x1b\\bye";
        let segments = splitter.feed(0, input);
        assert!(splitter.is_ground());
        assert_eq!(
            segments,
            vec![Segment::VtBytes {
                start: 0,
                bytes: input.to_vec(),
            }]
        );
    }

    #[test]
    fn handles_chunked_prefix_and_apc_across_reads() {
        let mut splitter = StreamSplitter::default();
        let s1 = splitter.feed(0, b"ok\x1b_ts");
        assert!(!splitter.is_ground());
        assert_eq!(
            s1,
            vec![Segment::VtBytes {
                start: 0,
                bytes: b"ok".to_vec(),
            }]
        );
        let s2 = splitter.feed(6, b"p;o;{\"id\":\"s1\"}\x1b");
        assert!(!splitter.is_ground());
        assert!(s2.is_empty());
        let s3 = splitter.feed(22, b"\\after");
        assert!(splitter.is_ground());
        assert_eq!(
            s3,
            vec![
                Segment::TspApc {
                    end: 23,
                    content: br#"o;{"id":"s1"}"#.to_vec(),
                },
                Segment::VtBytes {
                    start: 23,
                    bytes: b"after".to_vec(),
                },
            ]
        );
    }
}
