//! The app's per-element rewrites of a spine item between QXmlStreamReader and QXmlStreamWriter,
//! EPubFragmentDocument::load FUN_140712990 (docs/traces/epub.md section 3.3 step 1). So far the
//! table structure check; the img sizing, inline SVG and span-to-div rewrites need the CSS
//! matcher trace.

/// What the load loop does with a start element the check looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Written with writeCurrentToken.
    Keep,
    /// skipCurrentElement: the element and everything in it are left out.
    Skip,
}

/// The table structure check (decompile lines 1210343-1210500 for start elements,
/// 1210534-1210659 for end elements): one std::vector entry of two bytes per open `table`,
/// byte 0 set inside a `tr`, byte 1 inside a `td`. Only `table`, `tr` and `td` are looked at,
/// by QXmlStreamReader::name() compared case-sensitively.
#[derive(Debug, Default)]
pub struct TableCheck {
    open: Vec<[bool; 2]>,
}

impl TableCheck {
    /// A start element. `table` pushes {0, 0}. `tr` is skipped when no table is open or the
    /// innermost one has either flag set, else sets its tr flag. `td` is skipped when no table is
    /// open, the tr flag is clear or the td flag is set, else sets its td flag.
    pub fn start(&mut self, name: &str) -> Start {
        match name {
            "table" => self.open.push([false, false]),
            "tr" => match self.open.last_mut() {
                Some(top) if !top[0] && !top[1] => top[0] = true,
                _ => return Start::Skip,
            },
            "td" => match self.open.last_mut() {
                Some(top) if top[0] && !top[1] => top[1] = true,
                _ => return Start::Skip,
            },
            _ => {}
        }
        Start::Keep
    }

    /// An end element (always written). `table` pops and `tr` and `td` clear their flag, each
    /// only when a table is open.
    pub fn end(&mut self, name: &str) {
        match (name, self.open.last_mut()) {
            ("table", Some(_)) => {
                self.open.pop();
            }
            ("tr", Some(top)) => top[0] = false,
            ("td", Some(top)) => top[1] = false,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a tag sequence ("<x", ">x" for start and end) as the load loop does: a skipped start
    /// drops everything up to its matching end, which the check never sees. Returns the kept tags.
    fn run(tags: &[&str]) -> Vec<String> {
        let mut c = TableCheck::default();
        let mut out = Vec::new();
        let mut i = 0;
        while i < tags.len() {
            let t = tags[i];
            let name = &t[1..];
            if t.starts_with('<') {
                if c.start(name) == Start::Skip {
                    let mut depth = 1;
                    while depth > 0 {
                        i += 1;
                        depth += if tags[i].starts_with('<') { 1 } else { -1 };
                    }
                    i += 1;
                    continue;
                }
            } else {
                c.end(name);
            }
            out.push(t.to_string());
            i += 1;
        }
        out
    }

    fn tags(s: &str) -> Vec<&str> {
        s.split(' ').collect()
    }

    #[test]
    fn plain_table_passes() {
        let t = tags("<table <tr <td >td <td >td >tr <tr <td >td >tr >table");
        assert_eq!(run(&t), t);
    }

    #[test]
    fn td_without_tr_is_lost() {
        // A td directly under table, and under tbody (not looked at), with no tr.
        assert_eq!(run(&tags("<table <td <p >p >td >table")), tags("<table >table"));
        assert_eq!(run(&tags("<table <tbody <td >td >tbody >table")), tags("<table <tbody >tbody >table"));
    }

    #[test]
    fn tr_inside_tr_or_td_of_the_same_table_is_lost() {
        assert_eq!(run(&tags("<table <tr <tr <td >td >tr >tr >table")), tags("<table <tr >tr >table"));
        assert_eq!(run(&tags("<table <tr <td <tr >tr >td >tr >table")), tags("<table <tr <td >td >tr >table"));
        // td inside td.
        assert_eq!(run(&tags("<table <tr <td <td >td >td >tr >table")), tags("<table <tr <td >td >tr >table"));
    }

    #[test]
    fn nested_table_in_a_td_gets_its_own_entry() {
        let t = tags("<table <tr <td <table <tr <td >td >tr >table >td <td >td >tr >table");
        assert_eq!(run(&t), t);
    }

    #[test]
    fn th_and_the_other_table_elements_pass_unchecked() {
        // th needs no tr; thead, tbody, caption, col pass; but a td under a th-only row is still
        // checked against the tr flag.
        let t = tags("<table <caption >caption <col >col <thead <th >th >thead <tbody <tr <th >th <td >td >tr >tbody >table");
        assert_eq!(run(&t), t);
        assert_eq!(run(&tags("<th <td >td >th")), tags("<th >th"));
    }

    #[test]
    fn rows_and_cells_outside_a_table_are_lost() {
        assert_eq!(run(&tags("<div <tr <td >td >tr <p >p >div")), tags("<div <p >p >div"));
    }

    #[test]
    fn names_are_case_sensitive() {
        let t = tags("<TABLE <TD >TD >TABLE");
        assert_eq!(run(&t), t);
    }
}
