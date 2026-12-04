//! HwcNotificationBar (qml/common/HwcNotificationBar.qml) as DocumentView's hwcFullPage uses it
//! (DocumentView.qml 846-915; docs/app/document.md 4.3).

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use super::pal;
use crate::hwc::job::ConvertError;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Processing,
    /// The page the converted text went to (recognitionJob.newPage).
    Done(usize),
    Error(ConvertError),
}

/// What the bar's button asks the document view to do.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// onCancel: Recognizer.abortRecognitionJob(), hide (Cancel while converting, Close on an
    /// error).
    Cancel,
    /// onUndo: delete the new page, go to the one before it, hide.
    Undo(usize),
}

pub struct HwcBar {
    pub doc: String,
    pub pages: Vec<usize>,
    lang: String,
    tasks: usize,
    started: f64,
    pub state: State,
    finished_at: Option<f64>,
    /// hwcFullPage.newPage: set when the converted page was opened (not from the overview),
    /// for goToPage's hide.
    pub new_page: Option<usize>,
}

/// HandwritingLanguageModel.languageWithRegion (FUN_140399e40): nine codes have a region name,
/// the rest fall back to language(code) (FUN_140399ca0, the en_US name for an unknown code).
pub fn language_with_region(code: &str) -> &'static str {
    const REGION: [(&str, &str); 9] = [
        ("nl_BE", "Flemish"),
        ("nl_NL", "Dutch"),
        ("en_CA", "Canadian English"),
        ("en_GB", "British English"),
        ("en_US", "American English"),
        ("fr_CA", "Canadian French"),
        ("fr_FR", "French"),
        ("de_AT", "Austrian German"),
        ("de_DE", "German"),
    ];
    if let Some((_, n)) = REGION.iter().find(|(c, _)| *c == code) {
        return n;
    }
    let names = &super::sheets::HWC_LANGUAGES;
    names.iter().find(|(c, _)| *c == code).or_else(|| names.iter().find(|(c, _)| *c == "en_US")).map_or("", |(_, n)| n)
}

/// errorMessage (HwcNotificationBar.qml 127-139).
pub fn error_message(e: ConvertError) -> &'static str {
    match e {
        ConvertError::NetworkError => "Unable to convert text. Please check your Wi-Fi connection.",
        ConvertError::ServerError => "Unable to convert that amount of notes",
        ConvertError::AuthenticationError => "Unable to convert text. Pair your device to an account.",
        ConvertError::NoTasks | ConvertError::NoText => "Unable to convert notes",
        _ => "Unknown error",
    }
}

pub const BAR_H: f32 = 56.0;

impl HwcBar {
    pub fn new(doc: &str, pages: Vec<usize>, lang: &str, tasks: usize, now: f64) -> HwcBar {
        HwcBar { doc: doc.into(), pages, lang: lang.into(), tasks, started: now, state: State::Processing, finished_at: None, new_page: None }
    }

    pub fn finish(&mut self, state: State, now: f64) {
        self.state = state;
        self.finished_at = Some(now);
    }

    /// The job's progress: setupProgressTimer fires every tasks x 20000 / 100 ms, each tick
    /// adds 0.01 and it stops after 95; Done sets 1.0 (handwriting.md section 3).
    fn progress(&self, now: f64) -> f32 {
        if matches!(self.state, State::Done(_)) {
            return 1.0;
        }
        if self.tasks == 0 {
            return 0.0;
        }
        let end = self.finished_at.unwrap_or(now);
        let interval = self.tasks as f64 * 20.0 / 100.0;
        (((end - self.started) / interval).floor().min(95.0) * 0.01) as f32
    }

    /// The bar along the bottom of `view`. The progress bar shows while converting and for
    /// 500 ms after (animationTimer); hidden at once on an error.
    pub fn ui(&self, ui: &mut egui::Ui, view: Rect, now: f64) -> Option<Out> {
        let r = Rect::from_min_max(Pos2::new(view.min.x, view.max.y - BAR_H), view.max);
        let p = ui.painter();
        p.rect_filled(r, 0.0, pal().dark);
        let fg = pal().light;
        let (text, button) = match self.state {
            State::Processing => (format!("Converting to text ({})", language_with_region(&self.lang)), "Cancel"),
            State::Done(_) => ("Converted text added as new page".to_string(), "Undo"),
            State::Error(e) => (error_message(e).to_string(), "Close"),
        };
        p.text(r.left_center() + Vec2::new(24.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(15.0), fg);
        let b = Rect::from_min_size(Pos2::new(r.max.x - 104.0, r.min.y + 8.0), Vec2::new(96.0, BAR_H - 16.0));
        let bar_visible = match self.state {
            State::Processing => true,
            State::Done(_) => self.finished_at.is_some_and(|t| now - t < 0.5),
            State::Error(_) => false,
        };
        p.line_segment([Pos2::new(b.min.x - 8.0, r.min.y + 12.0), Pos2::new(b.min.x - 8.0, r.max.y - 12.0)], Stroke::new(1.0, Color32::from_gray(120)));
        if bar_visible {
            let pb = Rect::from_min_size(Pos2::new(b.min.x - 16.0 - 124.0, r.center().y - 2.0), Vec2::new(124.0, 4.0));
            p.rect_filled(pb, 2.0, Color32::from_gray(90));
            let mut done = pb;
            done.max.x = pb.min.x + pb.width() * self.progress(now);
            p.rect_filled(done, 2.0, fg);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let resp = ui.interact(b, ui.scope_id().with("hwc-bar-button"), Sense::click());
        if resp.hovered() {
            p.rect_filled(b, 4.0, Color32::from_gray(70));
        }
        p.text(b.center(), Align2::CENTER_CENTER, button, FontId::proportional(15.0), fg);
        if !resp.clicked() {
            return None;
        }
        match self.state {
            State::Done(page) => Some(Out::Undo(page)),
            _ => Some(Out::Cancel),
        }
    }
}
