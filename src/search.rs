//! In-document search: DocumentSearchController (xochitl src/search/src/documentsearchcontroller.cpp,
//! meta-object 0x140cfcc50, static_metacall FUN_1405f8230) and the per-page searches it runs
//! on the document worker. docs/traces/search.md has the trace; this file keeps its state
//! fields by their offsets in the controller.
//!
//! What each page gives (searchPage FUN_1405eec10, lockAndSearchScene FUN_1405ed600):
//! - a note page (no source page): its typed text, RootText, matched case-insensitively
//!   (text::Doc::find) with one rect per line of each hit (text::Doc::range_rects);
//! - a PDF page, or an EPUB page drawn from `<id>.pdf`: pdfium's own find on the source page
//!   (pdf::SearchDoc::search), the rects moved left by half the page width into scene space;
//! - an EPUB page without `<id>.pdf`: nothing (the EPUB renderer's text slots are empty on
//!   desktop, ISSUES.md `.rm` pages).
//!
//! Handwriting is not searched on desktop: searchMixed (FUN_1405f68e0) asks the document
//! searcher at +0x68 for handwriting matches, and only forwardLibrarySearcher (method 20)
//! sets it; no QML file and no C++ caller was found, so it stays null and the handwriting
//! pass yields nothing.

use crate::scene;
use std::collections::BTreeMap;

/// A rect in scene units: x, y, width, height.
pub type Rect = (f64, f64, f64, f64);

/// PageSearchResult: one hit, one rect per line it covers.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub rects: Vec<Rect>,
}

/// What the controller asks of the view.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// openPage(pageNumber): SearchResultsHeader.openPage, which sets the viewport's page.
    OpenPage(usize),
    /// resultLocationChanged(rect): scrollToMakeSceneRectangleVisible(rect, 0, 100, 0, 100).
    ResultLocation(Rect),
}

/// The pages one search() still has to search, worked through a few at a time on the UI
/// thread (the app runs them on the document worker and posts each page's results back).
pub struct Job {
    term: String,
    pages: Vec<usize>,
    next: usize,
    pdf: Option<crate::pdf::SearchDoc>,
    pdf_failed: bool,
}

impl Job {
    /// searchAndHighlightPages (FUN_1405e76d0): every page id in order from page 0
    /// (getPageIds FUN_1405657c0); with pageOnly only the request's page is searched.
    fn new(term: &str, page: usize, page_only: bool, count: usize) -> Job {
        let pages = if page_only { vec![page].into_iter().filter(|&p| p < count).collect() } else { (0..count).collect() };
        Job { term: term.into(), pages, next: 0, pdf: None, pdf_failed: false }
    }

    fn done(&self) -> bool {
        self.next >= self.pages.len()
    }

    /// Searches the next page: (page, its hits).
    fn step(&mut self, doc: &scene::Doc) -> Option<(usize, Vec<Hit>)> {
        let page = *self.pages.get(self.next)?;
        self.next += 1;
        Some((page, search_page(doc, page, &self.term, &mut self.pdf, &mut self.pdf_failed)))
    }
}

/// searchPage for page `i` of `doc`.
fn search_page(doc: &scene::Doc, i: usize, term: &str, pdf: &mut Option<crate::pdf::SearchDoc>, failed: &mut bool) -> Vec<Hit> {
    let Some(n) = doc.source_index(i) else { return note_page(doc, i, term) };
    let Some(bytes) = &doc.pdf else { return Vec::new() };
    if pdf.is_none() && !*failed {
        match crate::pdf::SearchDoc::open(bytes.clone(), doc.password.as_deref()) {
            Ok(d) => *pdf = Some(d),
            Err(e) => {
                log::warn!("search: {e:#}");
                *failed = true;
            }
        }
    }
    let Some(sd) = pdf else { return Vec::new() };
    // The renderer's page size (+0xb8): the PDF page in points times 227/72.
    let width = crate::pdf::page_sizes(bytes).ok().and_then(|s| s.get(n).copied()).map(|(w, _)| f64::from(w) * crate::pdf::SCENE_PER_POINT);
    match sd.search(n, term) {
        Ok(hits) => {
            let w = width.unwrap_or(0.0);
            // QRectF::translated(-width / 2, 0) (0x1405eef9c: xmm2 = -width * 0.5, xmm3 = 0).
            hits.into_iter().map(|h| Hit { rects: h.into_iter().map(|((x, y, rw, rh), _)| (x - w / 2.0, y, rw, rh)).collect() }).collect()
        }
        Err(e) => {
            log::warn!("search page {i}: {e:#}");
            Vec::new()
        }
    }
}

/// searchPageScene (FUN_1405f6bb0): the page's root text, when it has one. APPROX: without
/// the app's fonts the text cannot be laid out, so each hit is counted with no rects (the app
/// always has its fonts).
fn note_page(doc: &scene::Doc, i: usize, term: &str) -> Vec<Hit> {
    let Some((pid, _)) = doc.pages.get(i) else { return Vec::new() };
    let bytes = match doc.pending.get(pid) {
        Some(b) => b.clone(),
        None => match std::fs::read(doc.dir.join(&doc.id).join(format!("{pid}.rm"))) {
            Ok(b) => b,
            Err(_) => return Vec::new(),
        },
    };
    // A legacy page (version 3 to 5) has no root text.
    if crate::lines_legacy::legacy_version(&bytes).is_some() {
        return Vec::new();
    }
    let Ok(f) = crate::lines::File::read(&bytes) else { return Vec::new() };
    let Some(rt) = f.blocks.iter().find_map(|b| match &b.body {
        crate::lines::BlockBody::RootText(t) => Some(t),
        _ => None,
    }) else {
        return Vec::new();
    };
    let uuids: std::collections::HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
    let text = crate::text::Doc::from_root(rt, &|a| uuids.get(&a).copied().unwrap_or([0; 16])).with_layout(crate::text::scene_layout(&f));
    let lay = text.layout();
    let len = term.encode_utf16().count();
    text.find(term)
        .into_iter()
        .map(|at| Hit { rects: lay.as_ref().map(|l| text.range_rects(l, at, len)).unwrap_or_default() })
        .collect()
}

/// DocumentSearchController's state.
pub struct Search {
    /// +0xb8: the page the search was asked from (search()'s page).
    start_page: usize,
    /// +0xc0: each searched page's hits, by page.
    results: BTreeMap<usize, Vec<Hit>>,
    /// +0xd0: the highest page registered.
    max_page: Option<usize>,
    /// +0xd8: totalResults.
    total: usize,
    /// +0xe0/+0xe8: the page-of-interest cursor, a global result index.
    cursor: Option<usize>,
    /// +0x80: currentResultIndex (-1 only after a decrement with no results).
    pub current: i64,
    /// +0x88: filteredResultIndex.
    pub filtered_index: i64,
    /// +0x90: filteredResults, the hits on one page.
    pub filtered: Vec<Hit>,
    /// +0xa8: currentPageNumber.
    pub current_page: i64,
    /// +0xac: running.
    pub running: bool,
    /// +0xb0: lastSearchedPage.
    pub last_searched: i64,
    job: Option<Job>,
}

impl Search {
    pub fn new(current_page: usize) -> Search {
        Search {
            start_page: 0,
            results: BTreeMap::new(),
            max_page: None,
            total: 0,
            cursor: None,
            current: 0,
            filtered_index: -1,
            filtered: Vec::new(),
            current_page: current_page as i64,
            running: false,
            last_searched: -1,
            job: None,
        }
    }

    pub fn total(&self) -> usize {
        self.total
    }

    /// hasNextResult: currentResultIndex + 1 < totalResults.
    pub fn has_next(&self) -> bool {
        self.current + 1 < self.total as i64
    }

    /// hasPreviousResult: currentResultIndex > 0.
    pub fn has_previous(&self) -> bool {
        self.current > 0
    }

    /// cancel() (FUN_1405f3d70): start page 0, results dropped, no cursor, filteredResults
    /// empty, currentPageNumber and lastSearchedPage -1, currentResultIndex 0 (which runs
    /// focusOnActiveResult) and filteredResultIndex -1; the worker is released.
    pub fn cancel(&mut self) -> Vec<Event> {
        log::debug!("Cancel: {}", self.running);
        self.start_page = 0;
        self.results.clear();
        self.max_page = None;
        self.total = 0;
        self.cursor = None;
        self.filtered.clear();
        self.current_page = -1;
        self.last_searched = -1;
        self.current = 0;
        let ev = self.focus_on_active_result();
        self.filtered_index = -1;
        self.job = None;
        self.running = false;
        ev
    }

    /// search(term, page, pageOnly) (FUN_1405f6710): an empty or whitespace-only term is only
    /// logged; otherwise the worker is acquired and the pages are queued (searchMixed,
    /// startHighlightingSearch). Nothing already found is cleared: QML cancels first.
    /// UX-FIX(FUN_1405f70e0): the app's new job feeds the same relay as one still running, so
    /// a second search started while one runs (Return with no results yet) has both jobs'
    /// pages registered; rmclient drops the older job.
    pub fn search(&mut self, term: &str, page: usize, page_only: bool, page_count: usize) {
        log::debug!("Search: {term} for page: {page} {}", self.running);
        if term.is_empty() {
            log::debug!("empty search term..");
            return;
        }
        if term.trim().is_empty() {
            log::debug!("search term contains only whitespace");
            return;
        }
        self.start_page = page;
        self.job = Some(Job::new(term, page, page_only, page_count));
        self.running = true;
    }

    /// Runs the queued pages for up to `budget`, at least one page; returns what the view must
    /// do. The search finishes in the call that runs out of pages.
    pub fn step(&mut self, doc: &scene::Doc, budget: std::time::Duration) -> Vec<Event> {
        let mut ev = Vec::new();
        let t0 = std::time::Instant::now();
        while let Some(job) = self.job.as_mut() {
            match job.step(doc) {
                Some((page, hits)) => ev.extend(self.accept(page, hits)),
                None => {}
            }
            if self.job.as_ref().is_some_and(Job::done) {
                self.job = None;
                ev.extend(self.finished());
                break;
            }
            if t0.elapsed() >= budget {
                break;
            }
        }
        ev
    }

    /// acceptSearchResults (FUN_1405f36d0) for one page: its hits join the store (FUN_1405f6060),
    /// and when it is the start page the cursor is placed on the first hit of the last page at
    /// or before it that has any (FUN_1405f3a90). focusOnPageOfInterest then moves the current
    /// result to the cursor, on this and every later page's results while the search runs.
    pub fn accept(&mut self, page: usize, hits: Vec<Hit>) -> Vec<Event> {
        self.total += hits.len();
        self.results.entry(page).or_default().extend(hits);
        self.max_page = Some(self.max_page.map_or(page, |m| m.max(page)));
        if page == self.start_page {
            self.cursor = Some(self.first_index_at_or_before(page));
        }
        log::debug!("after registering results for page {page} focusing on page {:?}", self.cursor);
        let ev = self.focus_on_page_of_interest();
        self.last_searched = page as i64;
        ev
    }

    /// The relay's finished signal (FUN_1405f4ba0): a cursor if none was placed, focus on it,
    /// and the worker released (running false).
    pub fn finished(&mut self) -> Vec<Event> {
        if self.cursor.is_none() {
            self.cursor = Some(self.first_index_at_or_before(self.start_page));
        }
        let ev = self.focus_on_page_of_interest();
        self.running = false;
        log::debug!("Search totally finished...");
        ev
    }

    /// incrementCurrentResultIndex (metacall 13): one on, or back to 0 at the end unless the
    /// search still runs.
    pub fn increment(&mut self) -> Vec<Event> {
        if self.current + 1 < self.total as i64 {
            self.current += 1;
        } else if !self.running {
            self.current = 0;
        } else {
            return Vec::new();
        }
        self.focus_on_active_result()
    }

    /// decrementCurrentResultIndex (metacall 14): one back, or to the last at the start unless
    /// the search still runs.
    pub fn decrement(&mut self) -> Vec<Event> {
        let mut i = self.current;
        if i < 1 {
            if self.running {
                return Vec::new();
            }
            i = self.total as i64;
        }
        self.current = i - 1;
        self.focus_on_active_result()
    }

    /// setCurrentPageNumber (FUN_1405f6de0), bound to the viewport's page: on a change the
    /// filtered results become that page's (FUN_1405f4850), with the active hit's index when
    /// it is on that page, else -1.
    pub fn set_current_page(&mut self, page: usize) {
        let page = page as i64;
        if self.current_page == page {
            return;
        }
        self.current_page = page;
        let (p, i) = self.page_and_result_index();
        self.filtered = self.page_hits(page);
        self.filtered_index = if p == page { i } else { -1 };
    }

    /// resultLocation(): the active hit's first rect, when there is one.
    pub fn result_location(&self) -> Option<Rect> {
        let i = usize::try_from(self.filtered_index).ok()?;
        self.filtered.get(i)?.rects.first().copied()
    }

    fn page_hits(&self, page: i64) -> Vec<Hit> {
        usize::try_from(page).ok().and_then(|p| self.results.get(&p)).cloned().unwrap_or_default()
    }

    /// FUN_1405f3a90: the global index of the first hit on the last page at or before `page`
    /// that has hits, else 0.
    fn first_index_at_or_before(&self, page: usize) -> usize {
        let (mut idx, mut cum) = (0, 0);
        for (_, hits) in self.results.range(..=page) {
            if !hits.is_empty() {
                idx = cum;
            }
            cum += hits.len();
        }
        idx
    }

    /// getPageAndResultIndex (FUN_1405f54e0 over FUN_1405f3fd0): the page and in-page index of
    /// currentResultIndex in page order, or (-1, -1).
    fn page_and_result_index(&self) -> (i64, i64) {
        let Ok(g) = usize::try_from(self.current) else { return (-1, -1) };
        let mut cum = 0;
        for (&p, hits) in &self.results {
            if g < cum + hits.len() {
                return (p as i64, (g - cum) as i64);
            }
            cum += hits.len();
        }
        (-1, -1)
    }

    /// focusOnPageOfInterest (FUN_1405f4ff0).
    fn focus_on_page_of_interest(&mut self) -> Vec<Event> {
        let Some(c) = self.cursor else { return Vec::new() };
        self.current = c as i64;
        self.focus_on_active_result()
    }

    /// focusOnActiveResult (FUN_1405f4cb0; also the slot on currentResultIndexChanged): the
    /// filtered results become the active hit's page's, openPage when that page is not
    /// currentPageNumber, then resultLocationChanged with its first rect.
    fn focus_on_active_result(&mut self) -> Vec<Event> {
        let mut ev = Vec::new();
        let (page, i) = self.page_and_result_index();
        self.filtered = self.page_hits(page);
        self.filtered_index = i;
        if page != -1 && page != self.current_page {
            self.current_page = page;
            ev.push(Event::OpenPage(page as usize));
        }
        if self.filtered_index != -1 && !self.filtered.is_empty() {
            if let Some(r) = self.result_location() {
                ev.push(Event::ResultLocation(r));
            }
        }
        ev
    }
}

/// The scroll SceneViewport::scrollToMakeSceneRectangleVisible (FUN_1408e6050, observed) asks
/// for, in view pixels: `r` is the hit's rect mapped to the view and rounded (QRectF::toRect),
/// `edges` the left, top, right and bottom insets, `size` the view's size. Each axis moves only
/// when the rect is outside its band: by the distance to the near edge, capped by the far one.
/// The content moves by the returned amount (the focal point by minus it over the scale).
pub fn scroll_into_view(r: (i32, i32, i32, i32), edges: (i32, i32, i32, i32), size: (i32, i32)) -> (i32, i32) {
    let axis = |near: i32, far: i32| {
        if near < 0 || far > 0 {
            if near >= 1 {
                near.min(far)
            } else if far < 0 {
                far.max(near)
            } else {
                0
            }
        } else {
            0
        }
    };
    let (x, y, w, h) = r;
    let (l, t, rt, b) = edges;
    (axis(l - x, size.0 - rt - x - w), axis(t - y, size.1 - b - y - h))
}

/// PageSearchResultOverlayItem's ColorHighlights paint (FUN_1405f9d70): each rect is filled
/// with `argb` in QPainter::CompositionMode_Darken (16), over the page as drawn, so ink stays
/// dark and paper takes the tint. `rect` is in canvas pixels; pixels whose centres fall inside
/// are filled (QPainter's aliased fill).
pub fn darken(c: &mut crate::ink::Canvas, rect: (f64, f64, f64, f64), argb: u32) {
    let (x0, y0, x1, y1) = (rect.0, rect.1, rect.0 + rect.2, rect.1 + rect.3);
    let sa = f64::from(argb >> 24) / 255.0;
    let ch = |v: u32, s: u32| {
        // Premultiplied source over an opaque destination: min(Sca, Dc * Sa) + Dc * (1 - Sa).
        let (d, sc) = (f64::from(v) / 255.0, f64::from(s) / 255.0 * sa);
        ((sc.min(d * sa) + d * (1.0 - sa)) * 255.0).round().clamp(0.0, 255.0) as u32
    };
    let px0 = (x0 - 0.5).ceil().max(0.0) as usize;
    let py0 = (y0 - 0.5).ceil().max(0.0) as usize;
    let px1 = ((x1 - 0.5).ceil().max(0.0) as usize).min(c.w);
    let py1 = ((y1 - 0.5).ceil().max(0.0) as usize).min(c.h);
    for y in py0..py1 {
        for x in px0..px1 {
            let d = c.px[y * c.w + x];
            let r = ch(d >> 16 & 0xff, argb >> 16 & 0xff);
            let g = ch(d >> 8 & 0xff, argb >> 8 & 0xff);
            let b = ch(d & 0xff, argb & 0xff);
            c.px[y * c.w + x] = 0xff000000 | r << 16 | g << 8 | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(n: usize) -> Vec<Hit> {
        (0..n).map(|i| Hit { rects: vec![(i as f64, 0.0, 1.0, 1.0)] }).collect()
    }

    /// Runs a whole-document search over pages with `counts` hits each, from `start`.
    fn run(counts: &[usize], start: usize, page_only: bool) -> (Search, Vec<Event>) {
        let mut s = Search::new(start);
        s.cancel();
        s.set_current_page(start);
        s.search("x", start, page_only, counts.len());
        let mut ev = Vec::new();
        let pages: Vec<usize> = if page_only { vec![start] } else { (0..counts.len()).collect() };
        for p in pages {
            ev.extend(s.accept(p, hits(counts[p])));
        }
        s.job = None;
        ev.extend(s.finished());
        (s, ev)
    }

    /// FUN_1405f3a90: the first hit of the last page at or before the start page that has
    /// any, else the first hit of all.
    #[test]
    fn the_active_hit_starts_at_or_before_the_current_page() {
        let (s, ev) = run(&[0, 2, 0, 0, 3, 0], 3, false);
        assert_eq!((s.current, s.total), (0, 5), "page 1's first hit");
        assert_eq!(s.filtered.len(), 2);
        assert_eq!(s.filtered_index, 0);
        assert!(ev.contains(&Event::OpenPage(1)));
        let (s, _) = run(&[0, 2, 0, 0, 3, 0], 4, false);
        assert_eq!(s.current, 2, "page 4 has hits itself");
        let (s, ev) = run(&[0, 0, 0, 0, 3, 0], 2, false);
        assert_eq!(s.current, 0, "nothing at or before: the first hit, on page 4");
        assert_eq!(ev.last(), Some(&Event::ResultLocation((0.0, 0.0, 1.0, 1.0))));
        assert!(ev.contains(&Event::OpenPage(4)));
    }

    /// While the search runs, every page's results put the current hit back on the cursor.
    #[test]
    fn running_results_snap_back_to_the_cursor() {
        let mut s = Search::new(0);
        s.cancel();
        s.search("x", 0, false, 3);
        s.accept(0, hits(2));
        assert!(s.running);
        s.increment();
        assert_eq!(s.current, 1);
        s.accept(1, hits(1));
        assert_eq!(s.current, 0, "focusOnPageOfInterest on page 1's results");
    }

    /// Next and previous wrap only once the search has finished.
    #[test]
    fn stepping_wraps_only_when_idle() {
        let mut s = Search::new(0);
        s.cancel();
        s.search("x", 0, false, 2);
        s.accept(0, hits(2));
        s.decrement();
        assert_eq!(s.current, 0, "no wrap while running");
        s.increment();
        s.increment();
        assert_eq!(s.current, 1, "no wrap while running");
        s.accept(1, hits(1));
        s.job = None;
        s.finished();
        assert_eq!(s.current, 0);
        s.decrement();
        assert_eq!(s.current, 2, "wraps to the last");
        s.increment();
        assert_eq!(s.current, 0, "wraps to the first");
        assert!(s.has_next() && !s.has_previous());
    }

    /// A hit on another page opens it; the filtered list follows the viewport's page.
    #[test]
    fn stepping_to_another_page_opens_it() {
        let (mut s, _) = run(&[1, 0, 2], 0, false);
        assert_eq!(s.current_page, 0);
        let ev = s.increment();
        assert_eq!(ev[0], Event::OpenPage(2));
        assert_eq!((s.filtered.len(), s.filtered_index), (2, 0));
        s.set_current_page(1);
        assert_eq!((s.filtered.len(), s.filtered_index), (0, -1));
        s.set_current_page(2);
        assert_eq!((s.filtered.len(), s.filtered_index), (2, 0));
    }

    /// Page only: one page searched; no hits gives the "0 / 0" state with nothing focused.
    #[test]
    fn page_only_and_no_hits() {
        let (s, ev) = run(&[3, 0, 2], 1, true);
        assert_eq!(s.total, 0);
        assert!(ev.is_empty());
        assert_eq!((s.filtered_index, s.result_location()), (-1, None));
        let (s, _) = run(&[3, 0, 2], 2, true);
        assert_eq!((s.total, s.current, s.filtered_index), (2, 0, 0));
        assert_eq!(Job::new("x", 2, true, 3).pages, vec![2]);
        assert_eq!(Job::new("x", 2, false, 3).pages, vec![0, 1, 2]);
    }

    /// cancel clears everything and leaves currentPageNumber at -1, so the next focus opens
    /// the hit's page even when it is the viewport's.
    #[test]
    fn cancel_resets_the_state() {
        let (mut s, _) = run(&[2], 0, false);
        s.cancel();
        assert_eq!((s.total, s.current, s.filtered_index, s.current_page, s.last_searched), (0, 0, -1, -1, -1));
        s.search("x", 0, true, 1);
        let ev = s.accept(0, hits(1));
        assert_eq!(ev[0], Event::OpenPage(0));
    }

    #[test]
    fn empty_and_blank_terms_do_not_search() {
        let mut s = Search::new(0);
        s.search("", 0, false, 3);
        s.search("  ", 0, false, 3);
        assert!(!s.running && s.job.is_none());
    }

    /// FUN_1408e6050 with the search's edges (0, 100, 0, 100) in a 1000 x 800 view.
    #[test]
    fn scroll_moves_only_as_far_as_needed() {
        let e = (0, 100, 0, 100);
        assert_eq!(scroll_into_view((10, 300, 50, 20), e, (1000, 800)), (0, 0), "inside the band");
        assert_eq!(scroll_into_view((10, 750, 50, 20), e, (1000, 800)), (0, -70), "below: up to 100 from the bottom");
        assert_eq!(scroll_into_view((10, 40, 50, 20), e, (1000, 800)), (0, 60), "above: down to 100 from the top");
        assert_eq!(scroll_into_view((-30, 300, 50, 20), e, (1000, 800)), (30, 0));
        assert_eq!(scroll_into_view((10, 90, 50, 700), e, (1000, 800)), (0, 0), "past both edges: no move");
    }

    /// QString::indexOf(term, from, CaseInsensitive) stepping one past each hit: overlapping,
    /// case-blind, positions in UTF-16 units, the term untrimmed.
    #[test]
    fn typed_text_matches_case_blind_and_overlapping() {
        let u = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(crate::text::find_in(&u("aaaa"), "aa"), vec![0, 1, 2]);
        assert_eq!(crate::text::find_in(&u("Hello hELLO"), "hello"), vec![0, 6]);
        assert_eq!(crate::text::find_in(&u("a b"), " b"), vec![1]);
        assert_eq!(crate::text::find_in(&u("\u{1F600}x X"), "x"), vec![2, 4], "after a surrogate pair");
        assert_eq!(crate::text::find_in(&u("ÄBC äbc"), "äb"), vec![0, 4]);
        assert!(crate::text::find_in(&u("abc"), "").is_empty());
        assert!(crate::text::find_in(&u("resume"), "résumé").is_empty(), "no diacritic folding");
    }

    /// A notebook page's typed text is searched; with the app's fonts each hit gets one rect
    /// per line inside the text's box. A PDF document's note pages and an EPUB without its PDF
    /// are covered by search_page's dispatch.
    #[test]
    fn a_note_pages_typed_text_is_searched() {
        let dir = std::env::temp_dir().join(format!("rmclient-search-{}", std::process::id()));
        let id = "n";
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"notebook","formatVersion":2,"cPages":{"pages":[{"id":"p","idx":{"timestamp":"1:2","value":"ba"}},{"id":"q","idx":{"timestamp":"1:2","value":"bb"}}]}}"#).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Bold_Heading_Bullet_Normal.rm"), dir.join(id).join("p.rm")).unwrap();
        let doc = scene::Doc::open(&dir, id);
        assert_eq!(doc.pages.len(), 2);
        let (mut pdf, mut failed) = (None, false);
        let lower = search_page(&doc, 0, "line", &mut pdf, &mut failed);
        let upper = search_page(&doc, 0, "LINE", &mut pdf, &mut failed);
        assert!(!lower.is_empty());
        assert_eq!(lower, upper);
        assert!(search_page(&doc, 1, "line", &mut pdf, &mut failed).is_empty(), "a page with no file");
        if crate::text::fonts().is_some() {
            for h in &lower {
                assert_eq!(h.rects.len(), 1, "{h:?}");
                let (x, _, w, hh) = h.rects[0];
                assert!(w > 20.0 && hh > 20.0 && (-468.0..468.0).contains(&x), "{h:?}");
            }
        } else {
            eprintln!("rects skipped: no app fonts");
        }
        // The whole document from page 1: the hits are on page 0, before it.
        let mut s = Search::new(1);
        s.search("line", 1, false, 2);
        let ev = s.step(&doc, std::time::Duration::from_secs(5));
        assert!(!s.running);
        assert_eq!(s.total(), lower.len());
        assert_eq!(ev[0], Event::OpenPage(0));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// PDF pages go through pdfium, moved into scene space (x from -W/2); an EPUB without
    /// `<id>.pdf` has no searchable text.
    #[test]
    fn pdf_pages_are_searched_and_bare_epubs_are_not() {
        crate::pdf::pdfium().expect("pdfium; run scripts/fetch-pdfium.sh");
        let dir = std::env::temp_dir().join(format!("rmclient-search-pdf-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d.content"), r#"{"fileType":"pdf","formatVersion":2,"cPages":{"pages":[{"id":"p","idx":{"timestamp":"1:2","value":"ba"},"redir":{"timestamp":"1:2","value":0}},{"id":"n","idx":{"timestamp":"1:2","value":"bb"}}]}}"#).unwrap();
        std::fs::write(dir.join("d.pdf"), crate::pdf::tests::text_pdf("")).unwrap();
        let doc = scene::Doc::open(&dir, "d");
        let (mut pdf, mut failed) = (None, false);
        let hits = search_page(&doc, 0, "world", &mut pdf, &mut failed);
        assert_eq!(hits.len(), 1);
        let w = 200.0 * crate::pdf::SCENE_PER_POINT;
        let (x, _, rw, _) = hits[0].rects[0];
        assert!(x > -w / 2.0 + 70.0 * crate::pdf::SCENE_PER_POINT && x + rw < w / 2.0, "World starts past Hello, 70 pt in: {x}");
        assert!(search_page(&doc, 1, "world", &mut pdf, &mut failed).is_empty(), "the note page has no text");
        std::fs::write(dir.join("e.content"), r#"{"fileType":"epub","formatVersion":2,"cPages":{"pages":[{"id":"p","idx":{"timestamp":"1:2","value":"ba"},"redir":{"timestamp":"1:2","value":0}}]}}"#).unwrap();
        let epub = scene::Doc::open(&dir, "e");
        assert!(epub.is_epub && epub.pdf.is_none());
        assert!(search_page(&epub, 0, "world", &mut None, &mut false).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Darken keeps black ink black and tints white paper as source-over would.
    #[test]
    fn darken_tints_paper_and_keeps_ink() {
        let mut c = crate::ink::Canvas::new(2, 1, 0xffffffff);
        c.px[1] = 0xff000000;
        darken(&mut c, (0.0, 0.0, 2.0, 1.0), 0x4034a7ff);
        assert_eq!(c.px[1], 0xff000000);
        // 0x34: 0.051 + 0.749 = 204; 0xa7: 0.164 + 0.749 = 233; 0xff stays 255.
        assert_eq!(c.px[0], 0xffcce9ff, "{:08x}", c.px[0]);
    }
}
