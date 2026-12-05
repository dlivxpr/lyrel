//! Recognize clauses that cannot be represented by the cell-only client.
#[derive(Default)]
pub(crate) struct Resources {
    scan: Scan,
    pub(crate) missing: Option<&'static str>,
}

#[derive(Default)]
enum Scan {
    #[default]
    Ground,
    Escape,
    Apc,
    Dcs,
    Osc {
        name: [u8; 10],
        len: usize,
    },
    Glyph,
}

impl Resources {
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        if self.missing.is_some() {
            return;
        }
        for &byte in bytes {
            if byte == 27 {
                self.scan = Scan::Escape;
                continue;
            }
            match &mut self.scan {
                Scan::Ground => {}
                Scan::Escape => {
                    self.scan = match byte {
                        b'_' => Scan::Apc,
                        b'P' => Scan::Dcs,
                        b']' => Scan::Osc {
                            name: [0; 10],
                            len: 0,
                        },
                        0x7f => Scan::Escape,
                        _ => Scan::Ground,
                    }
                }
                Scan::Apc => match byte {
                    b'G' => {
                        self.missing =
                            Some("Kitty image resources are unavailable in this client dialect");
                        break;
                    }
                    b't' => {
                        self.missing = Some("TSP surfaces are unavailable in this client dialect");
                        break;
                    }
                    b'2' => self.scan = Scan::Glyph,
                    _ => self.scan = Scan::Ground,
                },
                Scan::Glyph => {
                    if byte == b'5' {
                        self.missing =
                            Some("terminal glyph resources are unavailable in this client dialect");
                        break;
                    }
                    self.scan = Scan::Ground;
                }
                Scan::Dcs => {
                    if byte == b'q' {
                        self.missing =
                            Some("Sixel image resources are unavailable in this client dialect");
                        break;
                    }
                    if !byte.is_ascii_digit() && byte != b';' {
                        self.scan = Scan::Ground;
                    }
                }
                Scan::Osc { name, len } => {
                    if byte < 0x20 {
                        self.scan = Scan::Ground;
                        continue;
                    }
                    name[*len] = byte;
                    *len += 1;
                    if *len == name.len() {
                        if name == b"1337;File=" {
                            self.missing = Some(
                                "iTerm image resources are unavailable in this client dialect",
                            );
                            break;
                        }
                        self.scan = Scan::Ground;
                    }
                }
            }
        }
    }
}
