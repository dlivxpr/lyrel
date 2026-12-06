use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{AeadInOut, KeyInit},
};
use anyhow::{Context, Result, ensure};
use lyrel_wire::holder::{
    COLD_INDEX_VERSION, COLD_PAGE_VERSION, ColdIndex, ColdKey, ColdPage, HistorySpan,
    LogicalCheckpoint,
};
use lyrel_wire::push::HistoryPoint;
use lyrel_wire::terminal::Terminal;
use uuid::Uuid;

use super::ColdHistory;

const MAX_DISK_ROWS: u64 = 8192;
const MAX_DISK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DISK_PAGES: usize = 2048;

pub(crate) fn idle_age() -> Duration {
    #[cfg(feature = "cold-test-hooks")]
    if let Some(milliseconds) = std::env::var("LYREL_NEXT_COLD_TEST_IDLE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(milliseconds);
    }
    Duration::from_secs(60)
}

pub(crate) fn ready_for_swap(pages: usize) -> bool {
    #[cfg(feature = "cold-test-hooks")]
    if std::env::var_os("LYREL_NEXT_COLD_TEST_PAUSE").is_some() {
        return pages >= 3;
    }
    pages != 0
}

pub(crate) fn fault(root: &Path, point: &str) {
    #[cfg(feature = "cold-test-hooks")]
    if std::env::var("LYREL_NEXT_COLD_TEST_PAUSE").as_deref() == Ok(point) {
        std::fs::write(root.join("cold-fixture-paused"), point).expect("cold fixture marker");
        loop {
            std::thread::park();
        }
    }
    let _ = (root, point);
}

pub(crate) fn drop_commit_reply() -> bool {
    cfg!(feature = "cold-test-hooks")
        && std::env::var_os("LYREL_NEXT_COLD_TEST_LOSE_REPLY").is_some()
}

pub(crate) struct ColdWriter {
    key: ColdKey,
    nonce: u32,
}

impl ColdWriter {
    pub(crate) fn new(generation: u64) -> Result<Self> {
        let mut key = ColdKey {
            generation,
            key: [0; 32],
        };
        getrandom::fill(&mut key.key)
            .map_err(|error| anyhow::anyhow!("obtaining cold history key: {error}"))?;
        Ok(Self { key, nonce: 0 })
    }

    pub(crate) fn can_write(&self, pages: usize) -> bool {
        self.nonce.checked_add(pages as u32).is_some()
    }

    fn write(
        &mut self,
        root: &Path,
        terminal: Terminal,
        (first, end, rows, mut data): EncodedPage,
    ) -> Result<ColdPage> {
        let nonce = self.nonce;
        self.nonce += 1;
        let mut page = ColdPage {
            id: Uuid::new_v4(),
            version: COLD_PAGE_VERSION,
            first,
            end,
            rows,
            key_generation: self.key.generation,
            nonce: [0; 12],
            ciphertext_len: (data.len() + 16) as u32,
        };
        page.nonce[..4].copy_from_slice(&nonce.to_be_bytes());
        Aes256Gcm::new((&self.key.key).into())
            .encrypt_in_place(&Nonce::from(page.nonce), &page.aad(terminal), &mut data)
            .map_err(|_| anyhow::anyhow!("encrypting cold history page"))?;
        let path = root.join(page.file_name());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let written = file.write_all(&data).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written {
            let _ = std::fs::remove_file(path);
            return Err(error.into());
        }
        Ok(page)
    }
}

pub(crate) type EncodedPage = (HistoryPoint, HistoryPoint, u16, Vec<u8>);

pub(crate) struct ColdSwap {
    pub(crate) index: ColdIndex,
    pub(crate) checkpoint: LogicalCheckpoint,
    pub(crate) resident_pages: usize,
    pub(crate) created: Vec<ColdPage>,
    pub(crate) evicted: Vec<ColdPage>,
}

pub(crate) fn quota_spans(mut spans: Vec<HistorySpan>) -> Vec<HistorySpan> {
    spans.sort_unstable_by_key(|span| span.first);
    let mut ranges: Vec<HistorySpan> = Vec::new();
    for span in spans {
        if let Some(last) = ranges.last_mut().filter(|last| span.first <= last.end) {
            last.end = last.end.max(span.end);
        } else {
            ranges.push(span);
        }
    }
    ranges
}

pub(crate) fn stage(
    root: &Path,
    writer: &mut ColdWriter,
    previous: Option<&ColdHistory>,
    checkpoint: LogicalCheckpoint,
    pages: Vec<EncodedPage>,
    mut lost: Vec<HistorySpan>,
) -> Result<ColdSwap> {
    let terminal = checkpoint.terminal;
    let mut index = previous
        .map(|history| history.index.clone())
        .unwrap_or_else(|| ColdIndex {
            version: COLD_INDEX_VERSION,
            terminal,
            generation: 0,
            pages: Vec::new(),
            keys: Vec::new(),
            evicted: Vec::new(),
        });
    index.generation = index
        .generation
        .checked_add(1)
        .context("cold history generations exhausted")?;
    let resident_pages = pages.len();
    let mut created = Vec::with_capacity(resident_pages);
    let result = (|| {
        for page in pages {
            created.push(writer.write(root, terminal, page)?);
        }
        #[cfg(unix)]
        std::fs::File::open(root)?.sync_all()?;
        index.pages.extend(created.iter().cloned());
        if index
            .keys
            .last()
            .is_none_or(|key| key.generation != writer.key.generation)
        {
            index.keys.push(writer.key.clone());
        }
        let mut rows: u64 = index.pages.iter().map(|page| u64::from(page.rows)).sum();
        let mut bytes: u64 = index
            .pages
            .iter()
            .map(|page| u64::from(page.ciphertext_len))
            .sum();
        let mut keep = 0;
        while rows > MAX_DISK_ROWS
            || bytes > MAX_DISK_BYTES
            || index.pages.len() - keep > MAX_DISK_PAGES
        {
            rows -= u64::from(index.pages[keep].rows);
            bytes -= u64::from(index.pages[keep].ciphertext_len);
            keep += 1;
        }
        let evicted: Vec<_> = index.pages.drain(..keep).collect();
        index.keys.retain(|key| {
            index
                .pages
                .iter()
                .any(|page| page.key_generation == key.generation)
        });
        lost.extend(evicted.iter().map(|page| HistorySpan {
            first: page.first,
            end: page.end,
        }));
        index.evicted = quota_spans(lost);
        if let Some(oldest) = index.pages.first() {
            let prefix = index
                .evicted
                .partition_point(|span| span.end <= oldest.first);
            if prefix > 1 {
                index.evicted[0].end = index.evicted[prefix - 1].end;
                index.evicted.drain(1..prefix);
            }
        }
        ensure!(index.valid_for(terminal), "invalid staged cold index");
        Ok(evicted)
    })();
    match result {
        Ok(evicted) => Ok(ColdSwap {
            index,
            checkpoint,
            resident_pages,
            created,
            evicted,
        }),
        Err(error) => {
            remove_pages(root, &created);
            Err(error)
        }
    }
}

pub(crate) fn remove_pages(root: &Path, pages: &[ColdPage]) {
    for page in pages {
        let _ = std::fs::remove_file(root.join(page.file_name()));
    }
}
