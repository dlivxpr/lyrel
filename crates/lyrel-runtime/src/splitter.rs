//! In-band Stream Splitter placed ahead of `lyrel-vt` in `lyrel-runtime`.
//!
//! Splits:
//! - `ESC _ tsp;... (ST|BEL)` (TSP v1 APC payloads)
//! - `ESC ] 133;... (ST|BEL)` (Shell Integration command boundaries, command text, exit code)
//! - `ESC ] 7501;... (ST|BEL)` (Program Status Protocol updates & queries)
//!
//! Preceding non-protocol bytes always flush into `lyrel-vt` before the control
//! segment is dispatched so cursor logical line anchors are exact and synchronous
//! replies (`hello`, `blobs`, `7501;?`) are keyed at the sequence end offset
//! ahead of trailing `DA1` replies.

const TSP_PREFIX: &[u8] = b"\x1b_tsp;";
const OSC133_PREFIX: &[u8] = b"\x1b]133;";
const OSC7501_PREFIX: &[u8] = b"\x1b]7501;";
const MAX_SEQ_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Osc133Event {
    PromptStart,
    CommandStart { cmdline: Option<String> },
    CommandExecuted { cmdline: Option<String> },
    CommandFinished { exit_code: Option<i32> },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Segment {
    /// Non-intercepted bytes to feed into `lyrel-vt` starting at `start`.
    VtBytes { start: u64, bytes: Vec<u8> },
    /// Complete TSP APC content (bytes after `ESC _ tsp;` and before ST/BEL),
    /// with `start` equal to the byte offset of the opening `ESC` and `end`
    /// equal to the stream byte offset immediately after the terminator.
    TspApc {
        start: u64,
        end: u64,
        content: Vec<u8>,
    },
    /// Parsed `OSC 133` shell integration boundary.
    Osc133 {
        start: u64,
        end: u64,
        event: Osc133Event,
    },
    /// Raw `OSC 7501` program status payload (bytes after `ESC ] 7501;` and before ST/BEL).
    Osc7501 { start: u64, end: u64, body: Vec<u8> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeqKind {
    TspApc,
    Osc133,
    Osc7501,
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    /// Holding a non-empty proper prefix of one of the intercepted prefixes.
    Prefix { start: u64, buf: Vec<u8> },
    /// Collecting bytes inside an intercepted sequence until ST (`\x1b\\`) or BEL (`\x07`).
    InSeq {
        kind: SeqKind,
        start: u64,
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

    /// Returns the starting byte offset of an incomplete prefix or open sequence,
    /// used to freeze handover state at the last parser-safe cut before the sequence.
    pub(crate) fn pending_start(&self) -> Option<u64> {
        match &self.state {
            State::Ground => None,
            State::Prefix { start, .. } | State::InSeq { start, .. } => Some(*start),
        }
    }

    pub(crate) fn feed(&mut self, start: u64, bytes: &[u8]) -> Vec<Segment> {
        let mut out = Vec::new();
        let mut vt_start: Option<u64> = None;
        let mut vt_buf: Vec<u8> = Vec::new();

        let flush_vt =
            |out: &mut Vec<Segment>, vt_start: &mut Option<u64>, vt_buf: &mut Vec<u8>| {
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
                    let next_len = buf.len() + 1;
                    let matches_any = [TSP_PREFIX, OSC133_PREFIX, OSC7501_PREFIX].iter().any(|p| {
                        p.len() >= next_len && p[..buf.len()] == buf[..] && p[buf.len()] == b
                    });
                    if matches_any {
                        buf.push(b);
                        i += 1;
                        let matched = if buf.as_slice() == TSP_PREFIX {
                            Some(SeqKind::TspApc)
                        } else if buf.as_slice() == OSC133_PREFIX {
                            Some(SeqKind::Osc133)
                        } else if buf.as_slice() == OSC7501_PREFIX {
                            Some(SeqKind::Osc7501)
                        } else {
                            None
                        };
                        if let Some(kind) = matched {
                            let seq_start = *prefix_start;
                            flush_vt(&mut out, &mut vt_start, &mut vt_buf);
                            self.state = State::InSeq {
                                kind,
                                start: seq_start,
                                content: Vec::new(),
                                escape: false,
                                dropping: false,
                            };
                        }
                    } else {
                        let pstart = *prefix_start;
                        let pbytes = std::mem::take(buf);
                        self.state = State::Ground;
                        if vt_start.is_none() {
                            vt_start = Some(pstart);
                        }
                        vt_buf.extend_from_slice(&pbytes);
                        // Re-evaluate `b` in Ground state.
                    }
                }
                State::InSeq {
                    kind,
                    start: seq_start,
                    content,
                    escape,
                    dropping,
                } => {
                    i += 1;
                    if (*escape && b == b'\\') || b == 0x07 {
                        let was_dropping = *dropping;
                        let seq_kind = *kind;
                        let start_offset = *seq_start;
                        let body = std::mem::take(content);
                        self.state = State::Ground;
                        if !was_dropping {
                            match seq_kind {
                                SeqKind::TspApc => out.push(Segment::TspApc {
                                    start: start_offset,
                                    end: offset + 1,
                                    content: body,
                                }),
                                SeqKind::Osc133 => {
                                    if let Some(event) = parse_osc133(&body) {
                                        out.push(Segment::Osc133 {
                                            start: start_offset,
                                            end: offset + 1,
                                            event,
                                        });
                                    }
                                }
                                SeqKind::Osc7501 => out.push(Segment::Osc7501 {
                                    start: start_offset,
                                    end: offset + 1,
                                    body,
                                }),
                            }
                        }
                    } else if matches!(b, 0x18 | 0x1a) {
                        self.state = State::Ground;
                    } else if b == 0x1b {
                        if *escape && !*dropping && content.len() < MAX_SEQ_BYTES {
                            content.push(0x1b);
                        }
                        *escape = true;
                    } else {
                        if *escape {
                            if !*dropping && content.len() < MAX_SEQ_BYTES {
                                content.push(0x1b);
                            }
                            *escape = false;
                        }
                        if !*dropping {
                            if content.len() < MAX_SEQ_BYTES {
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

fn parse_osc133(body: &[u8]) -> Option<Osc133Event> {
    let text = std::str::from_utf8(body).ok()?;
    let mut parts = text.split(';');
    let code = parts.next()?.trim();
    match code {
        "A" => Some(Osc133Event::PromptStart),
        "B" => {
            let cmdline = extract_cmdline(parts);
            Some(Osc133Event::CommandStart { cmdline })
        }
        "C" => {
            let cmdline = extract_cmdline(parts);
            Some(Osc133Event::CommandExecuted { cmdline })
        }
        "D" => {
            let exit_code = parts.next().and_then(|s| {
                let s = s.trim();
                if s.is_empty() {
                    None
                } else if let Some(val) = s.strip_prefix("err=") {
                    val.parse::<i32>().ok()
                } else {
                    s.parse::<i32>().ok()
                }
            });
            Some(Osc133Event::CommandFinished { exit_code })
        }
        _ => None,
    }
}

fn extract_cmdline<'a>(parts: impl Iterator<Item = &'a str>) -> Option<String> {
    for part in parts {
        if let Some(raw) = part.strip_prefix("cmdline=") {
            if !raw.is_empty() {
                return Some(raw.to_owned());
            }
        } else if let Some(encoded) = part.strip_prefix("cmdline_url=") {
            let decoded = percent_decode(encoded);
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_single_buffer_hello_followed_by_da1_and_newlines() {
        let mut splitter = StreamSplitter::default();
        let input =
            b"line1\r\nline2\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\\x1b[c\r\nline3\r\n";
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
        let apc_start = 100 + b"line1\r\nline2".len() as u64;
        let apc_end =
            100 + b"line1\r\nline2\x1b_tsp;q;{\"q\":\"hello\",\"v\":[1]}\x1b\\".len() as u64;
        assert_eq!(
            segments[1],
            Segment::TspApc {
                start: apc_start,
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
                    start: 2,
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

    #[test]
    fn parses_osc133_boundaries_and_osc7501_status_updates() {
        let mut splitter = StreamSplitter::default();
        let input = b"\x1b]133;A\x07$ \x1b]133;B\x07git status\r\n\x1b]133;C;cmdline_url=git%20status\x1b\\On branch main\r\n\x1b]7501;state=working;app=git\x1b\\\x1b]133;D;0\x07";
        let segments = splitter.feed(0, input);
        assert!(splitter.is_ground());
        assert!(segments.iter().any(|s| matches!(
            s,
            Segment::Osc133 {
                event: Osc133Event::PromptStart,
                ..
            }
        )));
        assert!(segments.iter().any(|s| matches!(
            s,
            Segment::Osc133 {
                event: Osc133Event::CommandExecuted { cmdline: Some(cmd) },
                ..
            } if cmd == "git status"
        )));
        assert!(segments.iter().any(|s| matches!(
            s,
            Segment::Osc7501 { body, .. } if body == b"state=working;app=git"
        )));
        assert!(segments.iter().any(|s| matches!(
            s,
            Segment::Osc133 {
                event: Osc133Event::CommandFinished { exit_code: Some(0) },
                ..
            }
        )));
    }
}
