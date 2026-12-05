//! A page's scene from its .rm file, and how a tile of it is drawn: docs/traces/ink-rendering.md
//! section 6 (draw order) and docs/traces/document-open.md sections 1 to 3 (page geometry, the
//! PDF layer). The child order inside a group is crate::crdt's (docs/traces/crdt-sequence.md).

use crate::ink::{Canvas, Renderer, Xform};
use crate::lines::{BlockBody, File, Id, Item, ItemValue, Line};
use std::collections::HashMap;

/// The root group's node ID.
pub const ROOT: Id = Id { author: 0, counter: 1 };

/// The default paper (defaultPortraitBounds, QRectF(-702, 0, 1404, 1872)).
pub const DEFAULT_PAPER: (f64, f64) = (1404.0, 1872.0);

pub struct Scene {
    /// Group node ID to its visible flag (TreeNode field 3, last writer wins; true when absent).
    visible: HashMap<Id, bool>,
    /// Parent node ID to its sequence items, in resolved order, tombstones included.
    children: HashMap<Id, Vec<Item>>,
    /// SceneInfo backgroundVisible (scene +0x110): template and PDF layer.
    pub background_visible: bool,
    /// SceneInfo rootDocumentVisible (scene +0x120): FUN_1408a98a0 draws the root text only
    /// when it is set.
    pub root_document_visible: bool,
    /// Each node's parent by its latest tree move (layers::parents): a group item draws its
    /// node only while the node is linked under that item's parent, so a deleted or moved
    /// layer is not drawn twice (docs/traces/layers.md).
    parents: HashMap<Id, Id>,
    /// SceneInfo paper size, when the page has one (the scene's explicitPaperSize).
    pub paper_size: Option<(f64, f64)>,
    /// Anchored groups' offsets (SceneTreeNode +0x1f0/+0x1f8), docs/traces/anchors.md.
    offsets: HashMap<Id, (f64, f64)>,
    /// The root text as drawn (root-text.md), when the page has text and the app's fonts are
    /// here.
    pub text: Option<RootText>,
    /// The SceneImagesTable and where its pictures are read from (images.md 2).
    pub images: crate::images::Store,
}

/// A page's typed text, laid out: what to draw and its box (the root text bounds).
pub struct RootText {
    pub prims: Vec<crate::template::Prim>,
    pub bounds: Option<(f64, f64, f64, f64)>,
    /// The checkbox manager's links (scene +0x378, crate::checkbox::links), which
    /// Scene::linkAt falls back to after the document's own links.
    pub checkboxes: Vec<crate::links::SceneLink>,
    /// The inline pictures that loaded and their rects (x, y, w, h) in scene units
    /// (images.md 4). Drawn before `prims`: Qt's layout draws them with the glyphs, and the
    /// list markers come after the layout.
    pub images: Vec<(std::sync::Arc<tiny_skia::Pixmap>, (f64, f64, f64, f64))>,
}

impl RootText {
    /// The text onto `tile`: the inline pictures, then the glyphs and markers.
    pub fn draw(&self, tile: &mut Canvas, xf: Xform) {
        for (p, r) in &self.images {
            crate::images::draw_inline(tile, xf, *r, p);
        }
        crate::template::raster(tile, xf, &self.prims);
    }
}

/// A tree node's anchor: ID, type, and origin_x when its LWW has a timestamp.
struct Anchor {
    id: Id,
    kind: u8,
    origin_x: Option<f32>,
}

/// The paper size a SceneInfo block gives the scene, as the reader FUN_1409ef220 resolves it:
/// lwwPaperSizeF (field 8) when its timestamp's counter is not 0, else paperSizeF (field 7) when
/// both sides are above 0, else paperSize (field 5) when both are at least 1, else none.
pub fn info_paper(s: &crate::lines::SceneInfo) -> Option<(f64, f64)> {
    if let Some(l) = &s.lww_paper_size_f
        && l.timestamp.is_some_and(|t| t.counter & 0xffff_ffff_ffff != 0)
    {
        return l.value.as_ref().map(|v| (v.v[0], v.v[1]));
    }
    if let Some(f) = &s.paper_size_f
        && f.v[0] > 0.0
        && f.v[1] > 0.0
    {
        return Some((f.v[0], f.v[1]));
    }
    s.paper_size.as_ref().filter(|p| p.v[0] as i32 >= 1 && p.v[1] as i32 >= 1).map(|p| (p.v[0] as f64, p.v[1] as f64))
}

/// The scene integrate FUN_1408cab80, on the file-load path only (FUN_140a79840 ->
/// FUN_1408e1cf0): a line whose tool is 8, 9, 10, 11 or 22 (EraseSection, ClearPage, ZoomTool,
/// SelectionTool, MaskedEraser) is integrated and then deleted at once (FUN_1408c5630 ->
/// FUN_1408ce450, deleted length 1), so it is never drawn, bounded or hit (crdt-sequence.md 1,
/// 0x1408cac34-0x1408cac5c). The app joins it with a deleted neighbour too; that only changes
/// what a later store writes, which rmclient does from the file, not from this scene.
fn tombstone_tool_lines(mut items: Vec<Item>) -> Vec<Item> {
    for it in &mut items {
        if it.deleted_length.unwrap_or(0) == 0
            && let Some(ItemValue::Line(l)) = it.value.as_ref().map(|v| &v.v)
            && matches!(l.tool, Some(8..=11 | 22))
        {
            it.deleted_length = Some(1);
        }
    }
    items
}

impl Scene {
    pub fn from_file(f: &File) -> Scene {
        Scene::from_file_at(f, None)
    }

    /// from_file with the folder the page's pictures are read from (images::resource_dir), so
    /// the root text's inline pictures load before the text is laid out, as the load replay's
    /// image callback loads them (images.md 4).
    pub fn from_file_at(f: &File, dir: Option<std::path::PathBuf>) -> Scene {
        let mut visible = HashMap::new();
        let mut background_visible = true;
        let mut root_document_visible = true;
        let mut paper_size = None;
        let mut by_parent: HashMap<Id, Vec<Item>> = HashMap::new();
        let mut anchors: HashMap<Id, Anchor> = HashMap::new();
        let mut root_text = None;
        // Integrator +8 (FUN_140a7a4b0): any block that fails to integrate makes FUN_140a79060
        // skip the end-of-batch step FUN_140a794d0, attachAnchors included.
        let mut integrate_failed = false;
        let mut images = HashMap::new();
        for b in &f.blocks {
            match &b.body {
                BlockBody::Raw(body) if b.tag == crate::lines::tag::SCENE_IMAGES_TABLE => match crate::lines::images_table(body) {
                    Ok(t) => images.extend(t),
                    Err(e) => log::warn!("image table: {e:#}"),
                },
                BlockBody::TreeNode(n) => {
                    if let Some(id) = n.id {
                        let v = n.visible.as_ref().and_then(|l| l.value).map(|v| v != 0).unwrap_or(true);
                        visible.insert(id, v);
                        // FUN_1409f4b50: the new form (fields 7 to 10) only when field 4 is
                        // absent or zero; the old form has no origin_x.
                        let old = n.anchor_old.filter(|a| *a != Id::default());
                        let a = match old {
                            Some(a) => Some(Anchor { id: a, kind: n.anchor_type_old.unwrap_or(0), origin_x: None }),
                            None => n.anchor_id.as_ref().and_then(|l| l.value).filter(|a| *a != Id::default()).map(|a| Anchor {
                                id: a,
                                kind: n.anchor_type.as_ref().and_then(|l| l.value).unwrap_or(0),
                                origin_x: n
                                    .anchor_origin_x
                                    .as_ref()
                                    .filter(|l| l.timestamp.is_some_and(|t| t.counter != 0))
                                    .and_then(|l| l.value),
                            }),
                        };
                        if let Some(a) = a {
                            anchors.insert(id, a);
                        }
                    }
                }
                // FUN_140a79a20 keeps the scene's first root text and merges any later block
                // into it (FUN_1409374b0, FUN_140ab1160). APPROX: rmclient has no text merge,
                // so it keeps the first and ignores the rest; no writer makes two.
                BlockBody::RootText(t) => {
                    if root_text.is_none() {
                        root_text = Some(t);
                    } else {
                        log::warn!("second root text block ignored");
                    }
                }
                BlockBody::SceneInfo(s) => {
                    if let Some(v) = s.background_visible.as_ref().and_then(|l| l.value) {
                        background_visible = v != 0;
                    }
                    if let Some(v) = s.root_document_visible.as_ref().and_then(|l| l.value) {
                        root_document_visible = v != 0;
                    }
                    paper_size = info_paper(s).or(paper_size);
                }
                BlockBody::Item(i) => {
                    // FUN_140a79840: a glyph range with a start anchor before any root text
                    // ("attempt to integrate a glyph range item into non-existing root
                    // document") returns 0, but the item is already in the tree and keeps its
                    // stored rects.
                    if root_text.is_none()
                        && let Some(ItemValue::Glyph(g)) = i.value.as_ref().map(|v| &v.v)
                        && g.start_anchor.is_some_and(|a| a != Id::default())
                    {
                        log::warn!("attempt to integrate a glyph range item into non-existing root document");
                        integrate_failed = true;
                    }
                    if let Some(p) = i.parent {
                        by_parent.entry(p).or_default().push(i.clone());
                    }
                }
                _ => {}
            }
        }
        // Author index to its UUID bytes as read (Uuid2Index); author 0 or a missing index is
        // all zeros (FUN_140a977d0).
        let uuids: HashMap<u16, [u8; 16]> = f.authors().map(|a| (a.index, a.uuid)).collect();
        let uuid = |a: u16| uuids.get(&a).copied().unwrap_or([0; 16]);
        let children = by_parent.into_iter().map(|(p, items)| (p, tombstone_tool_lines(crate::crdt::order(items, &uuid)))).collect();
        let mut offsets = HashMap::new();
        let mut text = None;
        let mut images = crate::images::Store::new(images);
        images.dir = dir;
        if let Some(rt) = root_text
            && let Some(doc) = Some(crate::text::Doc::from_root(rt, &uuid).with_layout(crate::text::scene_layout(f)).with_pictures(&|k| images.inline(k)))
            && let Some(lay) = doc.layout()
        {
            if !doc.is_empty() {
                text = Some(RootText { prims: doc.prims(&lay), bounds: doc.bounds(&lay), checkboxes: crate::checkbox::links(&doc, &lay), images: doc.images(&lay) });
            }
            // A failed integrate leaves the anchor manager disconnected: every anchored group
            // stays at (0, 0) for this load.
            for (node, a) in anchors.into_iter().filter(|_| !integrate_failed) {
                // An ID the text does not hold drops the entry: the offset stays (0, 0).
                let Some(i) = doc.index_of(a.id) else { continue };
                let (px, py) = doc.char_pos(&lay, i);
                // Type 2 (Vertical) keeps its origin_x; without one the app falls back to
                // the character's x (and stores it, in memory only here).
                let x = match (a.kind, a.origin_x) {
                    (2, Some(ox)) => f64::from(ox),
                    _ => px,
                };
                offsets.insert(node, (x, py));
            }
        }
        let parents = crate::layers::parents(f);
        Scene { visible, children, background_visible, root_document_visible, parents, paper_size, offsets, text, images }
    }

    /// The note page's paper rect in scene units: QRectF(-pw/2, 0, pw, ph).
    pub fn paper(&self) -> (f64, f64) {
        self.paper_size.unwrap_or(DEFAULT_PAPER)
    }

    /// Draws the layer tree (the "tree" phase of FUN_1408a98a0) onto `tile`.
    pub fn draw_tree(&self, tile: &mut Canvas, xf: Xform) {
        self.draw_tree_where(tile, xf, &|_| true);
    }

    /// draw_tree with an item filter (the vectorizer's raster passes, export.md 4.4): lines and
    /// glyph ranges `keep` refuses are skipped.
    pub fn draw_tree_where(&self, tile: &mut Canvas, xf: Xform, keep: &dyn Fn(&ItemValue) -> bool) {
        let mut r = Renderer::new(tile, xf);
        self.draw_group(&mut r, ROOT, keep);
        r.flush();
    }

    /// Every live item of the visible groups in draw order, with the summed offset of the
    /// anchored groups it sits in (scene units).
    pub fn walk(&self, f: &mut dyn FnMut(&ItemValue, (f64, f64))) {
        self.walk_group(ROOT, (0.0, 0.0), f);
    }

    fn walk_group(&self, node: Id, off: (f64, f64), f: &mut dyn FnMut(&ItemValue, (f64, f64))) {
        if !self.visible.get(&node).copied().unwrap_or(true) {
            return;
        }
        let Some(items) = self.children.get(&node) else { return };
        for it in items.iter().filter(|i| i.deleted_length.unwrap_or(0) == 0) {
            match value(it) {
                Some(ItemValue::Group(g)) => {
                    if let Some(n) = g.node_id.filter(|n| self.linked(*n, node)) {
                        let (ox, oy) = self.offsets.get(&n).copied().unwrap_or((0.0, 0.0));
                        self.walk_group(n, (off.0 + ox, off.1 + oy), f);
                    }
                }
                Some(v) => f(v, off),
                None => {}
            }
        }
    }

    /// Whether the tree's bounding rect (FUN_1408c38d0) is not null, as the content test
    /// FUN_1408a6a30 asks (`!QRectF::isNull()`). It unites every live child's rect through
    /// vtable +0x18 with no visibility check, groups recursing (FUN_1408a4b50), and a union of
    /// null rects stays null. A line's rect (FUN_140b3d760) is its points' box padded by half
    /// the tool's width (FUN_140b3e5f0: a constant per tool, or thickness_scale times one for
    /// tools 6 and 22), null with no points; a glyph range's is the union of its rects
    /// (FUN_1405a4f50); an image's is its mapped rect, taken as not null, as is any other kind.
    pub fn has_bounds(&self) -> bool {
        self.group_has_bounds(ROOT)
    }

    fn group_has_bounds(&self, node: Id) -> bool {
        let Some(items) = self.children.get(&node) else { return false };
        items.iter().filter(|i| i.deleted_length.unwrap_or(0) == 0).any(|it| match value(it) {
            Some(ItemValue::Group(g)) => g.node_id.is_some_and(|n| self.linked(n, node) && self.group_has_bounds(n)),
            Some(ItemValue::Line(l)) => {
                let pts = l.points.as_ref().map(|p| p.v.v2()).unwrap_or_default();
                let Some(first) = pts.first() else { return false };
                let spread = pts.iter().any(|q| q.x != first.x || q.y != first.y);
                let padless = matches!(l.tool, Some(6 | 22)) && l.thickness_scale.unwrap_or(0.0) == 0.0;
                spread || !padless
            }
            Some(ItemValue::Glyph(g)) => g.rects.as_ref().is_some_and(|r| r.v.0.iter().any(|&[_, _, w, h]| w != 0.0 || h != 0.0)),
            Some(ItemValue::Raw { .. }) => true,
            None => false,
        })
    }

    /// Whether a group item under `parent` stands for `node` (layers::attached).
    fn linked(&self, node: Id, parent: Id) -> bool {
        crate::layers::attached(&self.parents, node, parent)
    }

    /// FUN_1408ccfe0 for one group.
    fn draw_group(&self, r: &mut Renderer, node: Id, keep: &dyn Fn(&ItemValue) -> bool) {
        if !self.visible.get(&node).copied().unwrap_or(true) {
            return;
        }
        let Some(items) = self.children.get(&node) else { return };
        let live: Vec<&Item> = items.iter().filter(|i| i.deleted_length.unwrap_or(0) == 0).collect();
        if live.is_empty() {
            return;
        }
        // Pre-pass: snapshot the target for erasers (inferred: the child's virtual +0x20 is
        // "has an eraser"; section 4.7).
        let saved = r.snapshot.take();
        if live.iter().any(|i| matches!(value(i), Some(ItemValue::Line(l)) if l.tool == Some(6))) {
            r.snapshot = Some(r.canvas.px.clone());
        }
        // The open batch: (field 9 ID, tool, colour) of its first line.
        let mut batch: Option<(Id, u32, u32)> = None;
        for it in live {
            match value(it) {
                Some(ItemValue::Group(g)) => {
                    r.flush();
                    batch = None;
                    if let Some(n) = g.node_id.filter(|n| self.linked(*n, node)) {
                        // An anchored group draws translated by its offset, in scene units,
                        // before the scene-to-pixel transform (anchors.md section 8).
                        let saved = r.xf;
                        if let Some(&(ox, oy)) = self.offsets.get(&n) {
                            r.xf.dx += ox * r.xf.m11;
                            r.xf.dy += oy * r.xf.m22;
                        }
                        self.draw_group(r, n, keep);
                        r.flush();
                        r.xf = saved;
                    }
                }
                Some(v @ (ItemValue::Line(_) | ItemValue::Glyph(_))) if !keep(v) => {}
                Some(ItemValue::Line(l)) => {
                    let src = l.source_id.filter(|s| *s != Id::default());
                    let (tool, color) = match (src, batch) {
                        (Some(s), Some((b, t, c))) if s == b => (t, c),
                        _ => {
                            r.flush();
                            let tc = (l.tool.unwrap_or(0), l.color.unwrap_or(0));
                            batch = src.map(|s| (s, tc.0, tc.1));
                            tc
                        }
                    };
                    draw_line(r, l, tool, color);
                }
                Some(ItemValue::Glyph(g)) => {
                    batch = None;
                    let rects = g.rects.as_ref().map(|r| r.v.0.clone()).unwrap_or_default();
                    r.glyph(&rects, g.color.unwrap_or(0), g.argb.unwrap_or(0xff000000));
                }
                // SceneImageItem: the batch is flushed, then the item paints itself
                // (images.md 1.4).
                Some(ItemValue::Raw { kind: 7, bytes }) => {
                    r.flush();
                    batch = None;
                    if let Some((v, g)) = image(bytes) {
                        let pic = self.images.get(&v.key);
                        crate::images::draw(r.canvas, r.xf, &g, pic.as_deref());
                    }
                }
                _ => {
                    r.flush();
                    batch = None;
                }
            }
        }
        r.snapshot = saved;
    }
}

/// An image item's value and placement; one the reader refuses is logged and not drawn
/// ("Failed to get image geometry with the error message:"). The app keeps such an item with
/// an empty rect and identity transform (FUN_140a00280 -> FUN_1409fde70), which meets no tile,
/// so nothing is drawn there either (images.md, the status table; the empty-rect draw is
/// inferred).
pub fn image(bytes: &[u8]) -> Option<(crate::lines::ImageValue, crate::images::Geometry)> {
    let v = crate::lines::ImageValue::read(bytes).map_err(|e| log::warn!("image item: {e:#}")).ok()?;
    let g = crate::images::geometry(&v).map_err(|e| log::warn!("Failed to get image geometry with the error message: {e}")).ok()?;
    Some((v, g))
}

fn value(i: &Item) -> Option<&ItemValue> {
    i.value.as_ref().map(|s| &s.v)
}

fn draw_line(r: &mut Renderer, l: &Line, tool: u32, color: u32) {
    r.line(l, tool, color);
}

/// A page ready to draw: its scene and, on PDF pages, the source page; on EPUB pages, where to
/// find the book page.
pub struct Page {
    pub scene: Option<Scene>,
    pub pdf: Option<crate::pdf::OpenPage>,
    pub epub: Option<EpubPage>,
    pub template: Option<std::sync::Arc<crate::template::Template>>,
}

/// An EPUB page's source: book page `n` of document `id` in `dir`, drawn by the document's
/// renderer (epub::pages).
#[derive(Clone)]
pub struct EpubPage {
    pub dir: std::path::PathBuf,
    pub id: String,
    pub n: i32,
}

/// The EPUB renderer's page size (EPubContext's, 1404 x 1872: epub::matcher::Page::DESKTOP).
const EPUB_PAGE: (f64, f64) = (1404.0, 1872.0);

/// A document's files, opened once: its pages in order and, for a PDF, the file's bytes.
pub struct Doc {
    pub dir: std::path::PathBuf,
    pub id: String,
    pub pages: Vec<(String, Option<i64>)>,
    /// Each page's template name (cPages `template`).
    pub templates: Vec<String>,
    pub is_pdf: bool,
    /// The worker's file type is "epub" (doGenerateThumbnail's cover check).
    pub is_epub: bool,
    /// The source PDF: a PDF's file, or an EPUB's `<id>.pdf` when there is one (then the EPUB
    /// is drawn from it).
    pub pdf: Option<std::sync::Arc<Vec<u8>>>,
    /// The password a locked PDF was unlocked with (memory only, pdf-password.md 2).
    pub password: Option<String>,
    /// Scenes held in memory until the worker's store set writes them (an added or converted
    /// page, document-open.md 4), by page id. A page here loads from these bytes.
    pub pending: std::collections::HashMap<String, Vec<u8>>,
}

impl Doc {
    /// The worker's file type as ensureDocumentRendererAvailable reads it.
    pub fn file_type(&self) -> crate::library::FileType {
        if self.is_pdf {
            crate::library::FileType::Pdf
        } else if self.is_epub {
            crate::library::FileType::Ebook
        } else {
            crate::library::FileType::Notebook
        }
    }

    pub fn open(dir: &std::path::Path, id: &str) -> Doc {
        let content = std::fs::read(dir.join(format!("{id}.content"))).unwrap_or_default();
        let pagedata = std::fs::read_to_string(dir.join(format!("{id}.pagedata"))).unwrap_or_default();
        let pages = crate::content::pages(&content, &pagedata);
        let templates = crate::content::page_templates(&content, &pagedata);
        let read_type = serde_json::from_slice::<serde_json::Value>(&content)
            .ok()
            .and_then(|v| v["fileType"].as_str().map(String::from))
            .unwrap_or_default();
        let ft = crate::library::file_type(dir, id, &read_type);
        let is_pdf = ft == crate::library::FileType::Pdf;
        let is_epub = ft == crate::library::FileType::Ebook;
        // ensureDocumentRendererAvailable (FUN_140560130, existence check at 0x14056071c): an
        // EPUB with `<id>.pdf` beside it gets a PdfRenderer, so its pages are that PDF's pages.
        let pdf = if is_pdf || is_epub { std::fs::read(dir.join(format!("{id}.pdf"))).ok().map(std::sync::Arc::new) } else { None };
        Doc { dir: dir.into(), id: id.into(), pages, templates, is_pdf, is_epub, pdf, password: None, pending: Default::default() }
    }

    /// The source PDF page behind page `i`, if any. An unset redir is -1, a note page: the
    /// PageData constructor (FUN_14086c580) starts the register at value -1, timestamp 0:0,
    /// and the reader (FUN_1408722f0) keeps that when the page has no `redir` key.
    pub fn source_index(&self, i: usize) -> Option<usize> {
        if !self.is_pdf && !self.is_epub {
            return None;
        }
        match self.pages.get(i)?.1 {
            Some(r) if r >= 0 => Some(r as usize),
            _ => None,
        }
    }

    /// The size migratePage passes for page `i`'s legacy file (lines-format.md, Legacy
    /// versions): the PDF page's scene size (`pdf`, its opened page), 1404 x 1872 for an EPUB page
    /// drawn by the EPUB renderer, else the notebook's, landscape or not.
    pub fn legacy_size(&self, i: usize, pdf: Option<&crate::pdf::OpenPage>) -> anyhow::Result<(f64, f64)> {
        match (self.source_index(i), pdf) {
            (Some(_), Some(p)) => Ok(p.scene_size()),
            (Some(_), None) if self.is_epub && self.pdf.is_none() => Ok(crate::lines_legacy::notebook_size(false)),
            (Some(_), None) => anyhow::bail!("legacy page {} has no source page size", self.pages.get(i).map_or("", |p| p.0.as_str())),
            (None, _) => Ok(crate::lines_legacy::notebook_size(crate::export::is_landscape(&self.dir, &self.id))),
        }
    }

    /// Page `i`'s legacy file `bytes` as the scene the worker holds once loadLines has migrated it
    /// and initPage has run (lines_legacy::migrated_scene), with `author` registered: its held
    /// bytes and the clock it stands at. An edit then stores it as version 6. The PDF page is
    /// opened again for its size.
    pub fn held_legacy(&self, i: usize, bytes: &[u8], author: &[u8; 16]) -> anyhow::Result<(Vec<u8>, u64)> {
        let pid = self.pages.get(i).map(|p| p.0.clone()).unwrap_or_default();
        let pdf = match (self.source_index(i), &self.pdf) {
            (Some(n), Some(b)) => Some(crate::pdf::OpenPage::open(b.clone(), n, self.password.as_deref())?),
            _ => None,
        };
        let size = self.legacy_size(i, pdf.as_ref())?;
        let page = crate::lines_legacy::read(bytes)?;
        let extra = crate::lines_legacy::Extras::read(&self.dir, &self.id, &pid);
        // The desktop's worker is not on a device (worker +0x4ec, page-edits-open.md C).
        let (f, clock) = crate::lines_legacy::migrated_scene(&page, size, &extra, author, false, self.is_pdf && pdf.is_some())?;
        Ok((f.write(), clock))
    }

    /// Loads page `i`. A page with no .rm yet is empty; a .rm the reader refuses, or a PDF
    /// page that fails to load, gives the error text (Page::StatusCode LoadError,
    /// docs/traces/document-open.md section 5) with whatever did load.
    pub fn page(&self, i: usize) -> (Page, Option<String>) {
        let mut err = None;
        // Opened first, since a legacy page takes its size; its error still wins.
        let mut pdf_err = None;
        let pdf = match (self.source_index(i), &self.pdf) {
            (Some(n), Some(b)) => match crate::pdf::OpenPage::open(b.clone(), n, self.password.as_deref()) {
                Ok(p) => Some(p),
                Err(e) => {
                    pdf_err = Some(format!("{e:#}"));
                    None
                }
            },
            _ => None,
        };
        let scene = self.pages.get(i).and_then(|(pid, _)| {
            let bytes = match self.pending.get(pid) {
                Some(b) => b.clone(),
                None => match std::fs::read(self.dir.join(&self.id).join(format!("{pid}.rm"))) {
                    Ok(b) => b,
                    // loadLines' missing file still reads highlights (lines_legacy::highlights_only).
                    Err(_) => {
                        let f = crate::lines_legacy::highlights_only(&crate::lines_legacy::Extras::read(&self.dir, &self.id, pid)).ok()??;
                        return Some(Scene::from_file_at(&f, Some(crate::images::resource_dir(&self.dir, &self.id, pid))));
                    }
                },
            };
            // A legacy page goes through the app's migration (lines_legacy::scene_file) at the
            // size migratePage passes (legacy_size).
            let read = match crate::lines_legacy::legacy_version(&bytes) {
                Some(_) => self
                    .legacy_size(i, pdf.as_ref())
                    .and_then(|size| crate::lines_legacy::read(&bytes).and_then(|p| crate::lines_legacy::scene_file(&p, size, &crate::lines_legacy::Extras::read(&self.dir, &self.id, pid)))),
                None => crate::lines::File::read(&bytes),
            };
            match read {
                Ok(f) => Some(Scene::from_file_at(&f, Some(crate::images::resource_dir(&self.dir, &self.id, pid)))),
                Err(e) => {
                    err = Some(format!("{e:#}"));
                    None
                }
            }
        });
        let epub = if self.is_epub && self.pdf.is_none() {
            self.source_index(i).map(|n| EpubPage { dir: self.dir.clone(), id: self.id.clone(), n: n as i32 })
        } else {
            None
        };
        if pdf_err.is_some() {
            err = pdf_err;
        }
        // The template is loaded once the page's paper size is known (FUN_140558ea0 sets the
        // size, then FUN_140562980 loads the page and its template).
        let paper = scene.as_ref().map(|s| s.paper()).unwrap_or(DEFAULT_PAPER);
        let template = self.templates.get(i).and_then(|n| crate::template::for_page(n, paper));
        (Page { scene, pdf, epub, template }, err)
    }
}

impl Page {
    /// primaryContentRect: the PDF page's rect, else the note rect QRectF(-pw/2, 0, pw, ph).
    /// (The landscape note rect FUN_1408a8df0 gives applies to the scene bounds, main.md 10.2.)
    pub fn rect(&self) -> (f64, f64, f64, f64) {
        if let Some(p) = &self.pdf {
            let (w, h) = p.scene_size();
            return (-w / 2.0, 0.0, w, h);
        }
        if self.epub.is_some() {
            let (w, h) = EPUB_PAGE;
            return (-w / 2.0, 0.0, w, h);
        }
        let (pw, ph) = self.scene.as_ref().map(|s| s.paper()).unwrap_or(DEFAULT_PAPER);
        (-pw / 2.0, 0.0, pw, ph)
    }

    /// One tile, in the order of FUN_1408a98a0: the paper (white, the base colour FUN_1408ea9a0
    /// sets, document-open.md Tiles; or the PDF raster with white around it), the template,
    /// root text, then the tree. The app renders the PDF once per block of tiles and slices it;
    /// rendering it for `tile` directly is the same up to rounding at a half pixel.
    pub fn draw(&self, tile: &mut Canvas, xf: Xform) -> anyhow::Result<()> {
        tile.px.fill(0xffffffff);
        if self.background_visible() && let Some(p) = &self.pdf {
            p.render_tile(tile, xf)?;
        }
        if self.background_visible() && let Some(e) = &self.epub {
            epub_tile(e, tile, xf)?;
        }
        self.draw_over(tile, xf);
        Ok(())
    }

    /// Whether the scene shows its background (the document page and the template).
    pub fn background_visible(&self) -> bool {
        self.scene.as_ref().is_none_or(|s| s.background_visible)
    }

    /// The phases after the paper: the template, root text, then the tree, over whatever the
    /// tile already holds (white, or the document renderer's raster).
    pub fn draw_over(&self, tile: &mut Canvas, xf: Xform) {
        let bg = self.background_visible();
        if bg && let Some(t) = &self.template {
            let paper = self.scene.as_ref().map(|s| s.paper()).unwrap_or(DEFAULT_PAPER);
            t.draw(tile, xf, paper);
        }
        if let Some(s) = &self.scene {
            // The rootDoc phase of FUN_1408a98a0: after the template, before the tree.
            if s.root_document_visible
                && let Some(t) = &s.text
            {
                t.draw(tile, xf);
            }
            s.draw_tree(tile, xf);
        }
    }
}

/// The background for an EPUB page (DocumentSceneAdaptor FUN_140569760, document-open.md
/// section 1): renderToImage at the tile size with T = page size x scale and O = the tile's
/// origin relative to the page's top left, then begin draws that image at (0, 0) over white. A
/// null image (a page the renderer refuses) leaves the white.
fn epub_tile(e: &EpubPage, tile: &mut Canvas, xf: Xform) -> anyhow::Result<()> {
    let (w, h) = EPUB_PAGE;
    let offset = (w / 2.0 * xf.m11 - xf.dx, -xf.dy);
    let Some(pm) = crate::epub::pages::render_into(&e.dir, &e.id, e.n, (tile.w as u32, tile.h as u32), offset, h * xf.m22)? else { return Ok(()) };
    for (d, s) in tile.px.iter_mut().zip(pm.data().chunks_exact(4)) {
        *d = 0xff000000 | u32::from(s[0]) << 16 | u32::from(s[1]) << 8 | u32::from(s[2]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An EPUB with `<id>.pdf` beside it is drawn from that PDF (FUN_140560130): its page has
    /// the PDF page and no EPUB source, and the page size is the PDF page's (100 x 200 pt x
    /// 227/72). Without the file the EPUB renderer draws it; export then fails as the app's does.
    #[test]
    fn an_epub_with_a_pdf_is_drawn_from_the_pdf() {
        let dir = std::env::temp_dir().join(format!("rmclient-epubpdf-{}", std::process::id()));
        let id = "e";
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.content")), r#"{"fileType":"epub","formatVersion":2,"cPages":{"pages":[{"id":"q","idx":{"timestamp":"1:2","value":"ba"},"redir":{"timestamp":"1:2","value":0}}]}}"#).unwrap();
        let (page, err) = Doc::open(&dir, id).page(0);
        assert!(err.is_none(), "{err:?}");
        assert!(page.pdf.is_none() && page.epub.is_some());
        let e = crate::export::pdf_document(&Doc::open(&dir, id), false, None, false, &mut |_| true).err().map(|e| e.to_string());
        assert_eq!(e.as_deref(), Some("Failed to find e.pdf"));
        std::fs::write(dir.join(format!("{id}.pdf")), crate::pdf::tests::square_pdf()).unwrap();
        let doc = Doc::open(&dir, id);
        assert!(doc.is_epub);
        let (page, err) = doc.page(0);
        assert!(err.is_none(), "{err:?}");
        assert!(page.epub.is_none());
        let (w, h) = page.pdf.as_ref().expect("the PDF page").scene_size();
        assert!((w - 100.0 * 227.0 / 72.0).abs() < 0.01 && (h - 200.0 * 227.0 / 72.0).abs() < 0.01, "{w} x {h}");
        assert_eq!(page.rect().2, w);
        assert!(crate::export::pdf_document(&doc, false, None, false, &mut |_| true).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The content test's rect (FUN_1408c38d0): hidden layers still count, and a line with
    /// no points gives a null rect.
    #[test]
    fn bounds_ignore_visibility_and_need_points() {
        use crate::lines::{BlockBody, File, ItemValue, Points};
        let data = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm/Lines_v2.rm")).unwrap();
        let mut f = File::read(&data).unwrap();
        assert!(Scene::from_file(&f).has_bounds());
        for b in &mut f.blocks {
            if let BlockBody::TreeNode(n) = &mut b.body {
                if let Some(v) = n.visible.as_mut().and_then(|l| l.value.as_mut()) {
                    *v = 0;
                }
            }
        }
        let hidden = Scene::from_file(&f);
        let mut walked = 0;
        hidden.walk(&mut |_, _| walked += 1);
        assert_eq!(walked, 0, "the layers are hidden");
        assert!(hidden.has_bounds(), "but their lines still give the tree a rect");
        for b in &mut f.blocks {
            if let BlockBody::Item(it) = &mut b.body {
                if let Some(ItemValue::Line(l)) = it.value.as_mut().map(|v| &mut v.v) {
                    if let Some(p) = l.points.as_mut() {
                        p.v = Points::V2(vec![]);
                    }
                }
            }
        }
        assert!(!Scene::from_file(&f).has_bounds());
    }

    /// FUN_1408cab80 deletes a loaded line of tool 8, 9, 10, 11 or 22: not walked, no bounds.
    #[test]
    fn tool_lines_are_deleted_at_load() {
        use crate::lines::{BlockBody, File, ItemValue};
        let data = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm/Lines_v2.rm")).unwrap();
        let count = |f: &File| {
            let mut n = 0;
            Scene::from_file(f).walk(&mut |v, _| n += usize::from(matches!(v, ItemValue::Line(_))));
            n
        };
        let mut f = File::read(&data).unwrap();
        let all = count(&f);
        assert!(all > 1);
        let mut first = true;
        for b in &mut f.blocks {
            if let BlockBody::Item(it) = &mut b.body
                && let Some(ItemValue::Line(l)) = it.value.as_mut().map(|v| &mut v.v)
            {
                l.tool = Some(if std::mem::take(&mut first) { 2 } else { 22 });
            }
        }
        assert_eq!(count(&f), 1, "only the tool 2 line is left");
        for b in &mut f.blocks {
            if let BlockBody::Item(it) = &mut b.body
                && let Some(ItemValue::Line(l)) = it.value.as_mut().map(|v| &mut v.v)
            {
                l.tool = Some(8);
            }
        }
        assert_eq!(count(&f), 0);
        assert!(!Scene::from_file(&f).has_bounds());
    }

    #[test]
    fn scene_info_paper_follows_the_readers_fallbacks() {
        use crate::lines::{Lww, SceneInfo, Sub};
        let id = |counter| Some(Id { author: 1, counter });
        let lww = |ts, v: [f64; 2]| Some(Lww { timestamp: ts, value: Some(Sub { v, extra: vec![] }), extra: vec![] });
        let info = |p: Option<[u32; 2]>, f: Option<[f64; 2]>, l| SceneInfo {
            current_layer: None,
            background_visible: None,
            root_document_visible: None,
            paper_size: p.map(|v| Sub { v, extra: vec![] }),
            extended_content_rect: None,
            paper_size_f: f.map(|v| Sub { v, extra: vec![] }),
            lww_paper_size_f: l,
            preferred_layout: None,
            extra: vec![],
        };
        // A stamped register wins over the other two.
        let s = info(Some([1404, 1872]), Some([1404.0, 1872.0]), lww(id(14), [954.0, 1696.0]));
        assert_eq!(info_paper(&s), Some((954.0, 1696.0)));
        // A register with counter 0 (whatever the author) falls back to paperSizeF.
        let s = info(Some([1404, 1872]), Some([1620.0, 2160.0]), lww(id(0), [954.0, 1696.0]));
        assert_eq!(info_paper(&s), Some((1620.0, 2160.0)));
        // Only paperSize: an older page.
        let s = info(Some([954, 1696]), None, None);
        assert_eq!(info_paper(&s), Some((954.0, 1696.0)));
        // A zero paperSizeF is skipped for paperSize; nothing usable gives none.
        let s = info(Some([954, 1696]), Some([0.0, 0.0]), None);
        assert_eq!(info_paper(&s), Some((954.0, 1696.0)));
        assert_eq!(info_paper(&info(Some([0, 0]), None, None)), None);
    }

    /// docs/traces/anchors.md section 6: Vertical anchors keep origin_x; y is the baseline of
    /// the anchor character's line (234 + 4 + 29.6, then 45.552 + 24 per plain line). Needs
    /// the app's fonts (scripts/extract.sh); skipped without them.
    #[test]
    fn anchored_groups_sit_on_their_lines() {
        if crate::text::fonts().is_none() {
            eprintln!("skipped: no app fonts");
            return;
        }
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Normal_A_stroke_2_layers_v3.3.2.rm");
        let s = Scene::from_file(&File::read(&std::fs::read(p).unwrap()).unwrap());
        let o = |c| s.offsets[&Id { author: 1, counter: c }];
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        assert!(near(o(20), (-464.0, 267.6)), "{:?}", o(20));
        assert!(near(o(26), (-464.0, 267.6)), "{:?}", o(26));
        assert!(near(o(39), (-396.59375, 337.152)), "{:?}", o(39));
        assert!(near(o(68), (-221.203125, 406.704)), "{:?}", o(68));
    }

    /// FUN_140a79840 / FUN_140a79060: a glyph range anchored into the text but read before the
    /// RootText block fails to integrate, so no anchor attaches and every group stays at (0, 0).
    #[test]
    fn a_glyph_before_the_root_text_leaves_groups_unanchored() {
        use crate::lines::{Block, BlockBody, Glyph, Item, ItemValue, Sub};
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rm/Normal_A_stroke_2_layers_v3.3.2.rm");
        let mut f = File::read(&std::fs::read(p).unwrap()).unwrap();
        let at = f.blocks.iter().position(|b| matches!(b.body, BlockBody::RootText(_))).unwrap();
        let glyph = Glyph { start: Some(0), length: Some(1), color: None, text: None, rects: None, start_anchor: Some(Id { author: 1, counter: 16 }), end_anchor: None, end_inclusive: None, argb: None };
        let item = Item { parent: Some(Id { author: 0, counter: 11 }), id: Some(Id { author: 9, counter: 1 }), left: None, right: None, deleted_length: None, value: Some(Sub { v: ItemValue::Glyph(glyph), extra: vec![] }), extra: vec![] };
        f.blocks.insert(at, Block { tag: 0x03, version: 1, min_version: 1, extra_header: vec![], body: BlockBody::Item(item.clone()) });
        assert!(Scene::from_file(&f).offsets.is_empty());
        // After the root text it integrates, and the anchors attach as usual.
        let mut f = File::read(&std::fs::read(p).unwrap()).unwrap();
        let at = f.blocks.iter().position(|b| matches!(b.body, BlockBody::RootText(_))).unwrap();
        f.blocks.insert(at + 1, Block { tag: 0x03, version: 1, min_version: 1, extra_header: vec![], body: BlockBody::Item(item) });
        if crate::text::fonts().is_some() {
            assert!(!Scene::from_file(&f).offsets.is_empty());
        }
    }
}
