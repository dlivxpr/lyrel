//! Check that applied resource commands produced the required terminal state.
use lyrel_wire::terminal::RecoveryReason;

#[derive(Default)]
pub(crate) struct Resources {
    scan: Scan,
    multipart: Option<Kitty>,
    pub(crate) revision: u64,
}

#[derive(Default)]
enum Scan {
    #[default]
    Ground,
    Escape,
    Body {
        kind: u8,
        header: Vec<u8>,
        delimiter: bool,
        escape: bool,
        atlas_id: u64,
    },
}

pub(crate) enum Requirement {
    Kitty(Kitty),
    Glyph(Option<u32>),
    Atlas(u64),
    Surface,
}

pub(crate) struct Kitty {
    image_id: Option<u32>,
    image_number: Option<u32>,
    placement: Option<u32>,
    show: bool,
}

impl Resources {
    pub(crate) fn at_cut(&self) -> bool {
        matches!(self.scan, Scan::Ground) && self.multipart.is_none()
    }

    pub(crate) fn advance(&mut self, byte: u8, atlas_id: u64) -> Option<Requirement> {
        match &mut self.scan {
            Scan::Ground if byte == 27 => self.scan = Scan::Escape,
            Scan::Escape => {
                if byte == b'c' {
                    self.revision += 1;
                }
                self.scan = match byte {
                    b'_' | b']' | b'P' => Scan::Body {
                        kind: byte,
                        header: Vec::new(),
                        delimiter: false,
                        escape: false,
                        atlas_id,
                    },
                    27 => Scan::Escape,
                    _ => Scan::Ground,
                };
            }
            Scan::Body {
                kind,
                header,
                delimiter,
                escape,
                ..
            } => {
                if (*escape && byte == b'\\') || (matches!(*kind, b']' | b'_') && byte == 7) {
                    let Scan::Body {
                        kind,
                        header,
                        atlas_id,
                        ..
                    } = std::mem::take(&mut self.scan)
                    else {
                        unreachable!()
                    };
                    if matches!((kind, header.first()), (b'_', Some(b'G' | b'2' | b't')))
                        || (kind == b']' && header.starts_with(b"1337;File="))
                        || (kind == b'P' && header.ends_with(b"q"))
                    {
                        self.revision += 1;
                    }
                    return self.finish(kind, &header, atlas_id);
                }
                if matches!(byte, 0x18 | 0x1a) {
                    self.scan = Scan::Ground;
                } else if byte == 27 {
                    *escape = true;
                } else {
                    *escape = false;
                    if !*delimiter && header.len() < 512 {
                        header.push(byte);
                        *delimiter = match *kind {
                            b'_' if header.starts_with(b"G") => byte == b';',
                            b'_' => header.iter().filter(|&&b| b == b';').count() >= 10,
                            b']' => header.len() >= 10,
                            b'P' => byte.is_ascii_alphabetic(),
                            _ => true,
                        };
                    }
                }
            }
            Scan::Ground => {}
        }
        None
    }

    fn finish(&mut self, kind: u8, header: &[u8], atlas_id: u64) -> Option<Requirement> {
        match (kind, header.first()) {
            (b'_', Some(b'G')) => {
                let header =
                    std::str::from_utf8(header.strip_prefix(b"G")?.strip_suffix(b";")?).ok()?;
                let mut fields = header.split(',').filter_map(|field| field.split_once('='));
                let mut action = "t";
                let mut more = false;
                let mut command = Kitty {
                    image_id: None,
                    image_number: None,
                    placement: None,
                    show: false,
                };
                for (field, value) in &mut fields {
                    match field {
                        "a" => action = value,
                        "m" => more = value == "1",
                        "i" => command.image_id = value.parse().ok(),
                        "I" => command.image_number = value.parse().ok(),
                        "p" => command.placement = value.parse().ok().filter(|&id| id != 0),
                        _ => {}
                    }
                }
                if !matches!(action, "T" | "t" | "p") {
                    return None;
                }
                command.show = matches!(action, "T" | "p");
                let command = self.multipart.take().unwrap_or(command);
                if more {
                    self.multipart = Some(command);
                    return None;
                }
                Some(Requirement::Kitty(command))
            }
            (b'_', Some(b't')) => Some(Requirement::Surface),
            (b'_', Some(b'2')) if header.starts_with(b"25") => {
                if header.starts_with(b"25a1;r;") {
                    let header = std::str::from_utf8(header).ok()?;
                    let cp = header
                        .split(';')
                        .find_map(|s| s.strip_prefix("cp="))
                        .and_then(|cp| u32::from_str_radix(cp, 16).ok());
                    Some(Requirement::Glyph(cp))
                } else if !header.starts_with(b"25a1;") {
                    Some(Requirement::Glyph(None))
                } else {
                    None
                }
            }
            (b']', _) if header.starts_with(b"1337;File=") => Some(Requirement::Atlas(atlas_id)),
            (b'P', _) if header.ends_with(b"q") => Some(Requirement::Atlas(atlas_id)),
            _ => None,
        }
    }
}

impl Requirement {
    pub(crate) fn missing(
        self,
        terminal: &lyrel_vt::Grid,
        surface_issue: Option<RecoveryReason>,
    ) -> Option<RecoveryReason> {
        match self {
            // `ESC _ tsp;...` sequences are intercepted by `StreamSplitter` and verified
            // via `tsp_integrity_issue()`; any remaining `ESC _ t...` APC that reaches
            // `resources.rs` is an unsupported non-TSP surface protocol.
            Self::Surface => surface_issue.or(Some(RecoveryReason::MissingSurface)),
            Self::Glyph(cp) => (!cp.is_some_and(|cp| terminal.has_glyph(cp)))
                .then_some(RecoveryReason::MissingBlob),
            Self::Atlas(before) => {
                (terminal.last_atlas_id() <= before).then_some(RecoveryReason::MissingGraphic)
            }
            Self::Kitty(command) => {
                let id = command.image_id.or_else(|| {
                    command
                        .image_number
                        .and_then(|number| terminal.kitty_by_number(number))
                });
                if let Some(id) = id {
                    if !terminal.has_kitty(id) {
                        return Some(RecoveryReason::MissingGraphic);
                    }
                    if command.show
                        && let Some(place) = command.placement
                        && !terminal.has_kitty_placement(id, place)
                    {
                        return Some(RecoveryReason::MissingSurface);
                    }
                } else if command.show {
                    return Some(RecoveryReason::MissingGraphic);
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_requirement_reflects_real_tsp_integrity_status() {
        let grid = lyrel_vt::Grid::new(lyrel_wire::terminal::Size { cols: 80, rows: 24 }, 0);
        let mut scanner = Resources::default();
        let mut req = None;
        for &b in b"\x1b_tsp;o;{\"id\":\"s1\"}\x1b\\" {
            if let Some(found) = scanner.advance(b, 0) {
                req = Some(found);
            }
        }
        assert!(matches!(req, Some(Requirement::Surface)));
        assert_eq!(
            Requirement::Surface.missing(&grid, None),
            Some(RecoveryReason::MissingSurface)
        );
        assert_eq!(
            Requirement::Surface.missing(&grid, Some(RecoveryReason::MissingSurface)),
            Some(RecoveryReason::MissingSurface)
        );
        assert_eq!(
            Requirement::Surface.missing(&grid, Some(RecoveryReason::MissingBlob)),
            Some(RecoveryReason::MissingBlob)
        );
    }
}
