//! Offline usvg parsing shared by the editor and SVG comparisons.

use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, Ordering},
};

use resvg::usvg;

/// Options for a single parse. A request for a file, URL or embedded image
/// is denied and recorded so the caller can decline an incomplete preview.
pub struct OfflineSvg {
    options: usvg::Options<'static>,
    blocked: Arc<AtomicBool>,
}

impl OfflineSvg {
    pub fn new(default_width: f32, default_height: f32) -> Self {
        let blocked = Arc::new(AtomicBool::new(false));
        let strings = blocked.clone();
        let data = blocked.clone();
        // System fonts come from the desktop installation, never a path or URL
        // supplied by the document.
        static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
            let mut database = usvg::fontdb::Database::new();
            database.load_system_fonts();
            Arc::new(database)
        });
        let options = usvg::Options {
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(move |_, _| {
                    strings.store(true, Ordering::Relaxed);
                    None
                }),
                resolve_data: Box::new(move |_, _, _| {
                    data.store(true, Ordering::Relaxed);
                    None
                }),
            },
            fontdb: Arc::clone(&FONTS),
            default_size: usvg::Size::from_wh(default_width, default_height)
                .expect("non-empty SVG default viewport"),
            ..Default::default()
        };
        Self { options, blocked }
    }

    pub fn options(&self) -> &usvg::Options<'static> {
        &self.options
    }

    pub fn references_blocked(&self) -> bool {
        self.blocked.load(Ordering::Relaxed)
    }
}
