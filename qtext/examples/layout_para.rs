// SPDX-License-Identifier: LGPL-3.0-only
//! Lays out one paragraph (UTF-8 on stdin, whitespace already collapsed) in one font and prints
//! each line as JSON (textStart, textLength with trailing spaces, naturalTextWidth), like the Qt
//! oracle's layout mode (scripts/qtext-oracle), for comparing the two.
//!   layout_para <font file> <pixel size> <A|B> <line width>
use qtext::breaks::{char_attributes, opt};
use qtext::fixed::Fixed;
use qtext::font::{Face, Mode};
use qtext::fontdb::{FontDb, FontSpec, Platform};
use qtext::itemize::{itemize, ItemizeOptions};
use qtext::line::{self, Fonts, TextOption};
use qtext::shape::shape_text;
use std::io::Read;

struct One(FontDb, usize);
impl One {
    fn e0(&self) -> &qtext::font::Engine {
        self.0.engine(self.0.multi_engine0(self.1))
    }
}
impl Fonts for One {
    fn right_bearing(&self, m: usize, g: u32) -> f64 {
        self.0.engine(self.0.multi_engine(m, (g >> 24) as usize).unwrap()).right_bearing(g & 0xff_ffff)
    }
    fn min_right_bearing(&self, _: usize) -> f64 {
        self.e0().min_right_bearing()
    }
    fn average_char_width(&self, _: usize) -> Fixed {
        self.e0().average_char_width()
    }
    fn default_height(&self) -> (Fixed, Fixed, Fixed) {
        let e = self.e0();
        (e.ascent(), e.descent(), e.leading())
    }
    fn tab_width(&self, _: usize, _: Fixed) -> Fixed {
        unimplemented!("tabs")
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mode = if a[3] == "A" { Mode::A } else { Mode::B };
    let path = std::path::Path::new(&a[1]);
    let family = Face::new(std::fs::read(path).unwrap()).unwrap().family;
    let mut db = FontDb::new(mode, Platform::Wine);
    db.add_file(path).unwrap();
    let spec = FontSpec { families: vec![family], pixel_size: a[2].parse::<f64>().unwrap() as i32, ..FontSpec::app_document_font() };
    let width: f64 = a[4].parse().unwrap();
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let s: Vec<u16> = text.trim_end_matches('\n').encode_utf16().collect();
    let script_items = itemize(&s, &[], ItemizeOptions { object_handlers: true, ..Default::default() }).expect("itemize");
    let mut items = Vec::new();
    let mut m = 0;
    for (k, si) in script_items.iter().enumerate() {
        let end = script_items.get(k + 1).map_or(s.len(), |n| n.position);
        m = db.multi_for(&spec, si.script).expect("font");
        items.push(shape_text(&s, si, end - si.position, &mut db, m, m, Default::default()).expect("shape"));
    }
    let fonts = One(db, m);
    let attrs = char_attributes(&s, opt::TEXT_ENGINE);
    let mut e = line::Engine {
        string: &s,
        attributes: &attrs,
        items: &mut items,
        option: TextOption::default(),
        fonts: &fonts,
        in_document: true,
        lines: vec![],
        min_width: Fixed::ZERO,
        max_width: Fixed::ZERO,
        current_max_width: Fixed::ZERO,
        fe_cache: Default::default(),
    };
    while let Some(k) = e.create_line() {
        e.set_line_width(k, width);
    }
    for l in &e.lines {
        println!(
            "{{\"textStart\": {}, \"textLength\": {}, \"naturalTextWidth\": {}}}",
            l.from,
            l.length + l.trailing_spaces as i32,
            l.text_width.to_real()
        );
    }
}
