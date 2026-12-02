//! Host-aware links and their pointer/probe lifecycle. The retained terminal view
//! schedules Host work and delivers navigation; this owner never receives it.
use std::path::{Path, PathBuf};

use parking_lot::FairMutex;
use rio_vt::crosswords::pos::{Column, Line, Pos};
use rio_vt::crosswords::{Crosswords, grid::Dimensions};

use super::link_probe::{Existence, LinkProbeCache};
use super::remote::EventProxy;
use super::search::{self, LinkRoots, LinkTarget, PathStyle};
use lyrel_core::core::config::LinkFileOpen;
use lyrel_ui_base::host_ops::HostId;

type Grid = FairMutex<Crosswords<EventProxy>>;

#[derive(Clone, Debug, PartialEq)]
pub struct HoveredLink {
    runs: Vec<(Pos, Pos)>,
    armed: bool,
}

impl HoveredLink {
    pub fn runs(&self) -> &[(Pos, Pos)] {
        &self.runs
    }
    pub fn is_armed(&self) -> bool {
        self.armed
    }
}

pub enum LinkAt {
    Found(LinkTarget, Vec<(Pos, Pos)>),
    Unresolved {
        candidate: search::FileCandidate,
        pending: bool,
    },
    None,
}

pub enum GridLink {
    Hyperlink(String, Vec<(Pos, Pos)>),
    Text(String, Vec<Pos>, usize),
}

/// Every input that can change the meaning of a printed path. Geometry changes
/// also bump the epoch, even if no pointer event follows the resize.
#[derive(Clone, PartialEq)]
struct Location {
    host: HostId,
    cwd: Option<PathBuf>,
    home: Option<PathBuf>,
    local_paths: bool,
    files: bool,
    wsl_distro: Option<String>,
}

pub struct CapturedLink {
    host: HostId,
    target: LinkTarget,
}

impl CapturedLink {
    pub fn host(&self) -> HostId {
        self.host
    }
    pub fn target(&self) -> &LinkTarget {
        &self.target
    }
    pub fn path(&self) -> Option<&Path> {
        match &self.target {
            LinkTarget::File { path, .. } => Some(path),
            LinkTarget::Url(_) => None,
        }
    }
    pub fn url(&self) -> Option<&str> {
        match &self.target {
            LinkTarget::Url(url) => Some(url),
            LinkTarget::File { .. } => None,
        }
    }
    pub fn open_mode(&self, configured: LinkFileOpen) -> LinkFileOpen {
        LinkInteraction::file_open_mode(self.host, configured)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingLinkClick {
    pub col: usize,
    pub row: usize,
    pub shift: bool,
    pub epoch: u64,
}

pub struct LinkInteraction {
    location: Option<Location>,
    epoch: u64,
    probes: LinkProbeCache,
    repo_root: Option<Option<PathBuf>>,
    root_pending: bool,
    root_wanted: bool,
    last_cell: Option<(usize, usize)>,
    modifier_down: bool,
    hovered: Option<HoveredLink>,
    menu: Option<CapturedLink>,
    menu_allowed: bool,
    pending_click: Option<PendingLinkClick>,
}

impl Default for LinkInteraction {
    fn default() -> Self {
        Self {
            location: None,
            epoch: 0,
            probes: Default::default(),
            repo_root: None,
            root_pending: false,
            last_cell: None,
            root_wanted: false,
            modifier_down: false,
            hovered: None,
            menu: None,
            menu_allowed: true,
            pending_click: None,
        }
    }
}

impl LinkInteraction {
    pub fn retarget(
        &mut self,
        host: HostId,
        cwd: Option<PathBuf>,
        home: Option<PathBuf>,
        local_paths: bool,
        files: bool,
        wsl_distro: Option<String>,
    ) {
        let location = Location {
            host,
            cwd,
            home,
            local_paths,
            files,
            wsl_distro,
        };
        if self.location.as_ref() == Some(&location) {
            return;
        }
        self.location = Some(location);
        self.invalidate_geometry();
        self.repo_root = None;
        self.root_wanted = false;
        self.probes = LinkProbeCache::default();
        self.probes.retarget(host);
    }

    pub fn uses_async_probes(&self) -> bool {
        self.location
            .as_ref()
            .is_some_and(|loc| !loc.host.is_local() || loc.wsl_distro.is_some())
    }

    pub fn invalidate_geometry(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.clear_hover();
        self.pending_click = None;
        // Retired work cannot leave a path permanently in flight.
        self.probes.cancel_pending();
        self.root_pending = false;
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn queue_click(&mut self, col: usize, row: usize, shift: bool) {
        self.pending_click = Some(PendingLinkClick {
            col,
            row,
            shift,
            epoch: self.epoch,
        });
    }

    pub fn pending_click(&self) -> Option<PendingLinkClick> {
        self.pending_click
    }

    pub fn cancel_pending_click(&mut self) {
        self.pending_click = None;
    }

    pub fn cached_hover(&self, col: usize, row: usize, armed: bool) -> Option<bool> {
        (self.last_cell == Some((col, row)) && self.modifier_down == armed)
            .then_some(self.hovered.is_some())
    }

    pub fn file_open_mode(host: HostId, configured: LinkFileOpen) -> LinkFileOpen {
        if host.is_local() {
            configured
        } else {
            LinkFileOpen::Internal
        }
    }

    pub fn hovered(&self) -> Option<&HoveredLink> {
        self.hovered.as_ref()
    }
    pub fn modifier_down(&self) -> bool {
        self.modifier_down
    }
    #[cfg(test)]
    pub fn last_cell(&self) -> Option<(usize, usize)> {
        self.last_cell
    }
    pub fn menu(&self) -> Option<&CapturedLink> {
        self.menu.as_ref()
    }
    pub fn menu_allowed(&self) -> bool {
        self.menu_allowed
    }
    pub fn record_menu_permission(&mut self, mouse_mode: bool, shift: bool) {
        self.menu_allowed = should_show_context_menu(mouse_mode, shift);
    }
    pub fn forget_menu(&mut self) {
        self.menu = None;
    }
    pub fn capture_menu(&mut self, result: LinkAt) {
        self.menu = match result {
            LinkAt::Found(target, _) => Some(CapturedLink {
                host: self.location.as_ref().expect("link location").host,
                target,
            }),
            _ => None,
        };
    }
    pub fn clear_hover(&mut self) -> bool {
        self.last_cell = None;
        self.hovered.take().is_some()
    }
    pub fn refresh_cell(&mut self, armed: bool, recompute: bool) -> Option<(usize, usize)> {
        if self.last_cell.is_none() {
            self.modifier_down = armed;
        }
        if recompute {
            self.last_cell.take()
        } else {
            self.last_cell
        }
    }

    /// Handles cheap hover cases before the adapter obtains a cwd snapshot or
    /// asks the Host registry. Returns (link present, painted hover changed).
    pub fn prepare_hover(
        &mut self,
        grid: &Grid,
        col: usize,
        row: usize,
        armed: bool,
        enabled: bool,
        alt_screen: bool,
    ) -> Option<(bool, bool)> {
        if let Some(found) = self.cached_hover(col, row, armed) {
            return Some((found, false));
        }
        if !enabled || (!armed && alt_screen) || cell_is_blank(grid, col, row) {
            self.last_cell = enabled.then_some((col, row));
            self.modifier_down = armed;
            return Some((false, self.hovered.take().is_some()));
        }
        None
    }

    pub fn resolve_hover(
        &mut self,
        grid: &Grid,
        col: usize,
        row: usize,
        armed: bool,
        include_loopback: bool,
        cached_root: impl FnOnce(HostId, &Path) -> Option<PathBuf>,
    ) -> (bool, bool) {
        let result = self.resolve(grid, col, row, true, include_loopback, cached_root);
        self.hover_resolved(col, row, armed, result)
    }

    pub fn hover_resolved(
        &mut self,
        col: usize,
        row: usize,
        armed: bool,
        result: LinkAt,
    ) -> (bool, bool) {
        self.last_cell = Some((col, row));
        self.modifier_down = armed;
        let next = match result {
            LinkAt::Found(_, runs) => Some(HoveredLink { runs, armed }),
            _ => None,
        };
        let changed = next != self.hovered;
        self.hovered = next;
        (self.hovered.is_some(), changed)
    }

    pub fn roots(&self) -> LinkRoots {
        let Some(location) = &self.location else {
            return LinkRoots::default();
        };
        let mut dirs = Vec::new();
        if let Some(cwd) = &location.cwd {
            dirs.push(cwd.clone());
            if let Some(Some(root)) = &self.repo_root
                && root != cwd
            {
                dirs.push(root.clone());
            }
        }
        LinkRoots {
            dirs,
            home: location.home.clone(),
            local_home: location.host.is_local() && location.wsl_distro.is_none(),
            style: if location.wsl_distro.is_some() {
                PathStyle::Posix
            } else {
                link_path_style(
                    location.local_paths,
                    location.cwd.as_deref().or(location.home.as_deref()),
                )
            },
            wsl_distro: location.wsl_distro.clone(),
        }
    }

    pub fn unresolved_message(
        &self,
        candidate: &search::FileCandidate,
        pending: bool,
    ) -> Option<String> {
        use lyrel_ui_base::i18n::{L10nKey, t_fmt};
        let roots = self.roots();
        // Ordinary words and unanswered remote probes must remain silent.
        if pending || !candidate.looks_like_a_path(roots.style) {
            return None;
        }
        let rooted = candidate.is_rooted(roots.style);
        let root = if rooted {
            None
        } else {
            roots.dirs.into_iter().next()
        };
        Some(match root {
            Some(root) => t_fmt(
                L10nKey::LinkFileNotUnder,
                &[
                    ("path", &candidate.path),
                    ("dir", &root.display().to_string()),
                ],
            ),
            None if rooted => t_fmt(L10nKey::LinkFileMissing, &[("path", &candidate.path)]),
            None => t_fmt(L10nKey::LinkFileNoDirectory, &[("path", &candidate.path)]),
        })
    }

    pub fn wants_root(&self) -> bool {
        self.root_wanted && !self.root_pending && self.repo_root.is_none()
    }

    pub fn request_root(&mut self) -> Option<(u64, PathBuf)> {
        if !self.wants_root() {
            return None;
        }
        let cwd = self.location.as_ref()?.cwd.clone()?;
        self.root_pending = true;
        Some((self.epoch, cwd))
    }
    pub fn land_root(&mut self, epoch: u64, root: Option<PathBuf>) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.root_pending = false;
        self.repo_root = Some(root);
        true
    }
    pub fn take_probes(&mut self) -> (u64, Vec<PathBuf>) {
        (self.epoch, self.probes.take_wanted())
    }
    pub fn land_probes(&mut self, epoch: u64, answers: Vec<(PathBuf, Existence)>) -> bool {
        epoch == self.epoch && self.probes.land(answers)
    }

    pub fn resolve(
        &mut self,
        grid: &Grid,
        col: usize,
        row: usize,
        include_files: bool,
        include_loopback: bool,
        cached_root: impl FnOnce(HostId, &Path) -> Option<PathBuf>,
    ) -> LinkAt {
        self.resolve_line(
            link_line_at(grid, col, row),
            include_files,
            include_loopback,
            cached_root,
            |points| {
                let term = grid.lock();
                super::smart_select::row_runs(&term, points)
            },
        )
    }

    pub fn resolve_line(
        &mut self,
        line: Option<GridLink>,
        include_files: bool,
        include_loopback: bool,
        cached_root: impl FnOnce(HostId, &Path) -> Option<PathBuf>,
        row_runs: impl FnOnce(&[Pos]) -> Vec<(Pos, Pos)>,
    ) -> LinkAt {
        let Some(line) = line else {
            return LinkAt::None;
        };
        let (text, points, click_idx) = match line {
            GridLink::Hyperlink(uri, runs) => {
                if uri
                    .get(..7)
                    .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
                {
                    let Some(location) = &self.location else {
                        return LinkAt::None;
                    };
                    let files = include_files && location.files;
                    if !files {
                        return LinkAt::None;
                    }
                    let roots = self.roots();
                    let Some((path, line, column)) =
                        search::file_target_from_url(&uri, roots.style)
                    else {
                        return LinkAt::None;
                    };
                    let path = roots.map_path(path);
                    let use_async = self.uses_async_probes();
                    let answer = if use_async {
                        self.probes.probe(&path, line.is_some())
                    } else {
                        search::local_probe(&path, line.is_some())
                    };
                    return match answer {
                        search::Probe::Hit { is_dir } => LinkAt::Found(
                            LinkTarget::File {
                                path,
                                line: if is_dir { None } else { line },
                                column: if is_dir { None } else { column },
                                is_dir,
                            },
                            runs,
                        ),
                        search::Probe::Miss => LinkAt::Unresolved {
                            candidate: search::FileCandidate {
                                start: 0,
                                end: 0,
                                path: path.display().to_string(),
                                line,
                                column,
                            },
                            pending: false,
                        },
                        search::Probe::Unknown => LinkAt::Unresolved {
                            candidate: search::FileCandidate {
                                start: 0,
                                end: 0,
                                path: path.display().to_string(),
                                line,
                                column,
                            },
                            pending: true,
                        },
                    };
                }
                return LinkAt::Found(LinkTarget::Url(uri), runs);
            }
            GridLink::Text(text, points, click_idx) => (text, points, click_idx),
        };
        let Some(location) = &self.location else {
            return LinkAt::None;
        };
        let files = include_files && location.files;
        if files
            && location.wsl_distro.is_none()
            && let Some(cwd) = location.cwd.as_deref()
        {
            self.root_wanted = true;
            if self.repo_root.is_none()
                && !self.root_pending
                && let Some(root) = cached_root(location.host, cwd)
            {
                self.repo_root = Some(Some(root));
            }
        }
        let roots = if files {
            self.roots()
        } else {
            LinkRoots::default()
        };
        let use_async = self.uses_async_probes();
        let mut pending = false;
        let mut probe = |path: &Path, require_file: bool| {
            let answer = if use_async {
                self.probes.probe(path, require_file)
            } else {
                search::local_probe(path, require_file)
            };
            pending |= matches!(answer, search::Probe::Unknown);
            answer
        };
        let link = search::link_at(&text, click_idx, &roots, files, &mut probe);
        let link = link.or_else(|| {
            include_loopback.then(|| {
                super::loopback::loopback_url_span_at(&text, click_idx).map(|(start, end, url)| {
                    search::LinkMatch {
                        start,
                        end,
                        target: LinkTarget::Url(url),
                    }
                })
            })?
        });
        match link {
            Some(link) => {
                let runs = row_runs(&points[link.start..=link.end]);
                LinkAt::Found(link.target, runs)
            }
            None => match files
                .then(|| search::unresolved_candidate(&text, click_idx, roots.style))
                .flatten()
            {
                Some(candidate) => LinkAt::Unresolved { candidate, pending },
                None => LinkAt::None,
            },
        }
    }
}

/// Local output uses the native dialect; remote output follows the Host cwd,
/// defaulting to POSIX when the Host has not reported one. Home is never local
/// merely because the desktop process happens to run here.
pub fn link_path_style(local: bool, cwd: Option<&Path>) -> PathStyle {
    if local {
        PathStyle::NATIVE
    } else {
        cwd.map_or(PathStyle::Posix, PathStyle::of_dir)
    }
}

fn grid_line(term: &Crosswords<EventProxy>, row: usize) -> Option<Line> {
    let line = Line(row as i32 - term.grid.display_offset() as i32);
    (line >= term.topmost_line() && line <= term.bottommost_line()).then_some(line)
}

pub fn cell_is_blank(grid: &Grid, col: usize, row: usize) -> bool {
    let term = grid.lock();
    let Some(line) = grid_line(&term, row) else {
        return true;
    };
    if col >= term.columns() {
        return true;
    }
    let cell = &term.grid[line][Column(col)];
    cell.wide() == rio_vt::crosswords::square::Wide::Narrow && cell.c().is_whitespace()
}

fn link_line_at(grid: &Grid, col: usize, row: usize) -> Option<GridLink> {
    let term = grid.lock();
    let line = grid_line(&term, row)?;
    if col >= term.columns() {
        return None;
    }
    let click = Pos::new(line, Column(col));
    if let Some(hl) = term.cell_hyperlink(line, Column(col)) {
        let uri = hl.uri().to_string();
        if let Some((start, end)) = super::smart_select::hyperlink_run(&term, click) {
            return Some(GridLink::Hyperlink(
                uri,
                super::smart_select::grid_runs(start, end, term.columns()),
            ));
        }
    }
    let (text, points, click_idx) = super::smart_select::logical_line_at(&term, click, true)?;
    Some(GridLink::Text(text, points, click_idx))
}

/// Mouse-reporting applications own right-click unless Shift overrides them.
pub fn should_show_context_menu(mouse_mode: bool, shift: bool) -> bool {
    !mouse_mode || shift
}

#[cfg(test)]
mod tests;
