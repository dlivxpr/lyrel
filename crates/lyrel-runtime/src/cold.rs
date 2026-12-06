use std::io::{self, Read};
use std::path::PathBuf;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{AeadInOut, KeyInit},
};
use lyrel_vt::ColdRows;
use lyrel_wire::holder::{ColdIndex, ColdPage};
use lyrel_wire::terminal::{Row, Terminal};

pub(crate) struct ColdHistory {
    root: PathBuf,
    index: ColdIndex,
    rows: u64,
}

impl ColdHistory {
    pub(crate) fn new(root: PathBuf, terminal: Terminal, index: ColdIndex) -> Option<Self> {
        if !index.valid_for(terminal) {
            return None;
        }
        let rows = index.pages.iter().map(|page| u64::from(page.rows)).sum();
        Some(Self { root, index, rows })
    }

    pub(crate) fn len(&self) -> u64 {
        self.rows
    }

    fn read(&self, page: &ColdPage) -> io::Result<ColdRows> {
        let len = page.ciphertext_len as usize;
        let mut ciphertext = Vec::with_capacity(len);
        std::fs::File::open(self.root.join(page.file_name()))?
            .take(len as u64 + 1)
            .read_to_end(&mut ciphertext)?;
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "damaged cold history page");
        if ciphertext.len() != len {
            return Err(damaged());
        }
        let key = self.index.key(page.key_generation).ok_or_else(damaged)?;
        Aes256Gcm::new(key.into())
            .decrypt_in_place(
                &Nonce::from(page.nonce),
                &page.aad(self.index.terminal),
                &mut ciphertext,
            )
            .map_err(|_| damaged())?;
        ColdRows::decode(page, &ciphertext).ok_or_else(damaged)
    }

    pub(crate) fn rows(&self, first: u64, end: u64) -> impl Iterator<Item = (u64, Row)> + '_ {
        let mut base = 0;
        self.index
            .pages
            .iter()
            .filter_map(move |page| {
                let start = base;
                base += u64::from(page.rows);
                let from = first.saturating_sub(start) as usize;
                let count = end.min(base).saturating_sub(first.max(start)) as usize;
                if count == 0 {
                    return None;
                }
                Some(
                    self.read(page)
                        .ok()?
                        .rows()
                        .skip(from)
                        .take(count)
                        .enumerate()
                        .map(|(index, (_, row))| (start + (from + index) as u64, row))
                        .collect::<Vec<_>>(),
                )
            })
            .flatten()
    }
}
