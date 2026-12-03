//! Lays out one paragraph (UTF-8 on stdin, whitespace already collapsed) in one font and prints
//! each line as JSON (textStart, textLength with trailing spaces, naturalTextWidth), like the Qt
//! oracle's layout mode (scripts/qtext-oracle), for comparing the two.
//!   layout_para <font file> <pixel size> <A|B> <line width>
use qtext::breaks::{char_attributes, opt};
use qtext::fixed::Fixed;
use qtext::font::{Engine, Face, Mode};
use qtext::itemize::{itemize, ItemizeOptions};
use qtext::line::{self, Fonts, TextOption};
use qtext::shape::shape_text;
use std::io::Read;
use std::sync::Arc;

struct One(Engine);
impl Fonts for One {
    fn right_bearing(&self, _: usize, g: u32) -> f64 {
        self.0.right_bearing(g)
    }
    fn min_right_bearing(&self, _: usize) -> f64 {
        self.0.min_right_bearing()
    }
    fn average_char_width(&self, _: usize) -> Fixed {
        self.0.average_char_width()
    }
    fn default_height(&self) -> (Fixed, Fixed, Fixed) {
        (self.0.ascent(), self.0.descent(), self.0.leading())
    }
    fn tab_width(&self, _: usize, _: Fixed) -> Fixed {
        unimplemented!("tabs")
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let face = Arc::new(Face::new(std::fs::read(&a[1]).unwrap()).unwrap());
    let mode = if a[3] == "A" { Mode::A } else { Mode::B };
    let fonts = One(Engine::new(face, a[2].parse().unwrap(), mode));
    let width: f64 = a[4].parse().unwrap();
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).unwrap();
    let s: Vec<u16> = text.trim_end_matches('\n').encode_utf16().collect();
    let script_items = itemize(&s, &[], ItemizeOptions { object_handlers: true, ..Default::default() }).expect("itemize");
    let mut items = Vec::new();
    for (k, si) in script_items.iter().enumerate() {
        let end = script_items.get(k + 1).map_or(s.len(), |n| n.position);
        items.push(shape_text(&s, si, end - si.position, &fonts.0, 0).expect("shape"));
    }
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
