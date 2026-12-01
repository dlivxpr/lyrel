//! Lyrel-owned ordinary file/URL navigation. Notebook/wiki constructs stay source-only.
//!
//! This module is pure resolution: it turns a raw link into a [`Target`] and
//! locates a heading anchor in document text. Following a link is split by
//! the editor inversion (#327): same-document anchors and external URLs stay
//! with the editor (`EditorPanelState::follow_link`), while locating the
//! presentation's tab/group and opening a file destination is shell work
//! (`ui::app::editor_links`).
use super::super::*;
use lyrel_core::host::Host;
use std::io;

pub enum Target {
    External(url::Url),
    File(PathBuf, Option<String>),
    Anchor(String),
}

pub fn parent(host: &dyn Host, path: &Path) -> io::Result<PathBuf> {
    lyrel_core::host::path::parent(path, host.separator()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            t(L10nKey::MarkdownLinkSaveFirst),
        )
    })
}

pub fn resolve(host: &dyn Host, document: Option<&Path>, raw: &str) -> Result<Target, L10nKey> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(L10nKey::MarkdownLinkInvalidDestination);
    }
    if let Some(anchor) = raw.strip_prefix('#') {
        return Ok(Target::Anchor(decode(anchor)?));
    }
    // A drive-letter path is not a URL scheme on a Windows owning Host.
    let windows_path = host.separator() == '\\' && host.is_absolute(Path::new(raw));
    if !windows_path && let Ok(url) = url::Url::parse(raw) {
        match url.scheme() {
            "http" | "https"
                if url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none() =>
            {
                return Ok(Target::External(url));
            }
            "mailto" => return Ok(Target::External(url)),
            "file"
                if host.id().is_local()
                    && url.host_str().is_none_or(|host| host == "localhost") =>
            {
                let path = url
                    .to_file_path()
                    .map_err(|_| L10nKey::MarkdownLinkInvalidDestination)?;
                return Ok(Target::File(path, url.fragment().map(decode).transpose()?));
            }
            _ => return Err(L10nKey::MarkdownLinkUnsupportedScheme),
        }
    }
    if raw.starts_with("//") || raw.starts_with("\\\\") {
        return Err(L10nKey::MarkdownLinkUnsupportedScheme);
    }
    let (path, anchor) = raw
        .split_once('#')
        .map_or((raw, None), |(path, fragment)| (path, Some(fragment)));
    let path = decode(path)?;
    if host.separator() == '/' && (path.contains('\\') || path.contains(':')) {
        return Err(L10nKey::MarkdownLinkRemotePath);
    }
    let path = if host.is_absolute(Path::new(&path)) {
        PathBuf::from(path)
    } else {
        let document = document.ok_or(L10nKey::MarkdownLinkSaveFirst)?;
        let dir = parent(host, document).map_err(|_| L10nKey::MarkdownLinkInvalidDestination)?;
        lyrel_core::host::path::resolve_relative(&dir, &path, host.separator())
    };
    Ok(Target::File(path, anchor.map(decode).transpose()?))
}
fn decode(value: &str) -> Result<String, L10nKey> {
    let value = percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .map_err(|_| L10nKey::MarkdownLinkInvalidDestination)?
        .into_owned();
    if value.chars().any(char::is_control) {
        return Err(L10nKey::MarkdownLinkInvalidDestination);
    }
    Ok(value)
}

pub fn anchor_position(source: &str, anchor: &str) -> Option<Position> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut fence: Option<(char, usize)> = None;
    for (row, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        let first = trimmed.chars().next();
        if matches!(first, Some('`' | '~')) {
            let ch = first.unwrap();
            let count = trimmed.chars().take_while(|c| *c == ch).count();
            if count >= 3 {
                match fence {
                    None => fence = Some((ch, count)),
                    Some((c, n)) if ch == c && count >= n => fence = None,
                    _ => {}
                }
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if !(1..=6).contains(&level) || !trimmed[level..].starts_with(char::is_whitespace) {
            continue;
        }
        let title = trimmed[level..].trim().trim_end_matches('#').trim_end();
        let slug: String = title
            .chars()
            .flat_map(char::to_lowercase)
            .filter_map(|ch| {
                if ch.is_whitespace() {
                    Some('-')
                } else if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                    Some(ch)
                } else {
                    None
                }
            })
            .collect();
        let count = seen.entry(slug.clone()).or_default();
        let unique = if *count == 0 {
            slug
        } else {
            format!("{slug}-{count}")
        };
        *count += 1;
        if unique == anchor {
            return Some(Position::new(row as u32, 0));
        }
    }
    None
}

/// Finds where a `#anchor` lands in the document at `path`, read on its
/// owning Host — never by opening a local lookalike. The 4 MiB cap matches
/// the bounded read the old link follower used.
pub fn locate_anchor(host: &dyn Host, path: &Path, anchor: &str) -> io::Result<Position> {
    let bytes = host.read_file(path, 4 * 1024 * 1024)?;
    let source = lyrel_document::text::decode_source(&bytes)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            t(L10nKey::MarkdownLinkInvalidDestination),
        )
    })?;
    anchor_position(&source.text, anchor).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            t(L10nKey::MarkdownLinkAnchorNotFound),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_core::host::{
        ContentLimits, ContentQuery, ContentResults, Entry, Meta, Output, SearchHit,
        ShellInventory, WatchSub,
    };

    struct WindowsRemoteStub;
    impl Host for WindowsRemoteStub {
        fn id(&self) -> HostId {
            HostId::from_connection_key("ssh-direct:win@box:22")
        }
        fn os(&self) -> Option<&str> {
            Some("windows")
        }
        fn separator(&self) -> char {
            '\\'
        }
        fn is_absolute(&self, p: &Path) -> bool {
            lyrel_core::host::path::is_absolute(p, '\\')
        }
        fn read_dir(&self, _: &Path, _: Option<&Path>) -> io::Result<Vec<Entry>> {
            unimplemented!()
        }
        fn stat(&self, _: &Path) -> io::Result<Meta> {
            unimplemented!()
        }
        fn read_file(&self, _: &Path, _: u64) -> io::Result<Vec<u8>> {
            unimplemented!()
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            Ok(p.to_path_buf())
        }
        fn search(
            &self,
            _: &[PathBuf],
            _: &str,
            _: usize,
            _: usize,
            _: bool,
        ) -> io::Result<Vec<SearchHit>> {
            unimplemented!()
        }
        fn search_content(
            &self,
            _: &[PathBuf],
            _: &ContentQuery,
            _: &ContentLimits,
        ) -> io::Result<ContentResults> {
            unimplemented!()
        }
        fn write_file(&self, _: &Path, _: &[u8]) -> io::Result<Meta> {
            unimplemented!()
        }
        fn create_file_new(&self, _: &Path) -> io::Result<()> {
            unimplemented!()
        }
        fn create_dir(&self, _: &Path, _: bool) -> io::Result<()> {
            unimplemented!()
        }
        fn remove(&self, _: &Path, _: bool) -> io::Result<()> {
            unimplemented!()
        }
        fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
            unimplemented!()
        }
        fn repo_root(&self, _: &Path) -> io::Result<Option<PathBuf>> {
            unimplemented!()
        }
        fn git(&self, _: &Path, _: &[&str]) -> io::Result<Output> {
            unimplemented!()
        }
        fn shells(&self) -> io::Result<ShellInventory> {
            unimplemented!()
        }
        fn watch(&self, _: &[PathBuf]) -> io::Result<WatchSub> {
            unimplemented!()
        }
    }

    #[test]
    fn resolves_markdown_relative_links_against_windows_remote_host() {
        let host = WindowsRemoteStub;
        let doc = Path::new(r"C:\work\proj\docs\guide.md");

        match resolve(&host, Some(doc), "../src/lib.rs").expect("resolve parent link") {
            Target::File(path, anchor) => {
                assert_eq!(path, PathBuf::from(r"C:\work\proj\src\lib.rs"));
                assert_eq!(anchor, None);
            }
            _ => panic!("expected file target"),
        }

        match resolve(&host, Some(doc), "sub/page.md#intro").expect("resolve child link") {
            Target::File(path, anchor) => {
                assert_eq!(path, PathBuf::from(r"C:\work\proj\docs\sub\page.md"));
                assert_eq!(anchor.as_deref(), Some("intro"));
            }
            _ => panic!("expected file target"),
        }

        match resolve(&host, Some(doc), r"D:\other\README.md").expect("resolve abs drive link") {
            Target::File(path, anchor) => {
                assert_eq!(path, PathBuf::from(r"D:\other\README.md"));
                assert_eq!(anchor, None);
            }
            _ => panic!("expected file target"),
        }
    }
}
