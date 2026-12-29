//! Block tree to terminal rows. A row is styled text plus slices of pictures.
use crate::parse::{Block, Inl, Style};
use crate::pics::{Pics, Src};
use pulldown_cmark::Alignment;
use sixels::sixel::mix;
use sixels::vt::Col;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default, Clone, Debug)]
pub struct Row {
    pub spans: Vec<(String, Style)>,
    pub pics: Vec<(usize, usize, usize)>, // column, picture, which of its rows
    pub find: String,                     // searchable text that isn't in the spans
    pub block: usize,                     // top-level block, to keep your place across re-layouts
    pub head: bool,
    pub join: Join,   // how this row continues the one above
    pub lead: usize,  // columns of indent, bullets and quote bars before the content
    pub code: bool,
    pub chrome: bool, // decoration: never copied
}
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub enum Join {
    #[default]
    No,
    Space, // wrapped at a space
    Glue,  // wrapped mid-word
}
impl Row {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.0.as_str()).collect()
    }
}

struct Pre {
    first: Vec<(String, Style)>,
    rest: Vec<(String, Style)>,
    w: usize,
    used: bool,
}

#[derive(Clone, Debug)]
enum Kind {
    Glyph(String),
    Space,
    Pic(usize),
    Break,
}
#[derive(Clone, Debug)]
struct Atom {
    k: Kind,
    w: usize,
    st: Rc<Style>,
}
#[derive(Default, Clone, Debug)]
struct Line {
    spans: Vec<(String, Style)>,
    pics: Vec<(usize, usize)>,
    w: usize,
    join: Join,
}

pub struct Layout<'a> {
    pub pics: &'a mut Pics,
    pub graphics: bool,
    pub width: usize,
    pub max_rows: usize, // tallest an image may be
    pub big_heads: bool,
    pub zoom: f32, // of pictures
    pub rows: Vec<Row>,
    pre: Vec<Pre>,
    block: usize,
}

fn fg(i: u8) -> Style {
    Style { fg: Some(Col::Idx(i)), ..Default::default() }
}
fn dim() -> Style {
    Style { dim: true, ..Default::default() }
}
fn rgb(c: u32) -> Col {
    Col::Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Characters that change what the terminal does, or the order things appear to be in. Never shown, never copied.
pub fn sneaky(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn image_srcs(b: &[Block], out: &mut Vec<String>) {
    fn inl(v: &[Inl], out: &mut Vec<String>) {
        for i in v {
            if let Inl::Img { src, .. } = i {
                if !out.contains(src) {
                    out.push(src.clone());
                }
            }
        }
    }
    for b in b {
        match b {
            Block::Para(i, _) | Block::Head(_, i, _) => inl(i, out),
            Block::Quote(_, b) | Block::Foot(_, b) => image_srcs(b, out),
            Block::List(_, it, _) => it.iter().for_each(|i| image_srcs(&i.1, out)),
            Block::Table(_, r) => r.iter().flatten().for_each(|c| inl(c, out)),
            Block::Def(t, d) => {
                inl(t, out);
                d.iter().for_each(|b| image_srcs(b, out));
            }
            Block::Code(..) | Block::Rule => {}
        }
    }
}

impl<'a> Layout<'a> {
    pub fn new(pics: &'a mut Pics, graphics: bool, width: usize, max_rows: usize, big_heads: bool) -> Self {
        Layout { pics, graphics, width, max_rows, big_heads, zoom: 1.0, rows: vec![], pre: vec![], block: 0 }
    }
    pub fn run(mut self, blocks: &[Block]) -> Vec<Row> {
        for (i, b) in blocks.iter().enumerate() {
            self.block = i;
            if i > 0 {
                self.gap();
            }
            self.one(b);
        }
        while self.rows.last().is_some_and(|r| r.spans.is_empty() && r.pics.is_empty()) {
            self.rows.pop();
        }
        self.rows
    }
    fn avail(&self) -> usize {
        self.width.saturating_sub(self.pre.iter().map(|p| p.w).sum()).max(8)
    }
    fn push(&mut self, line: Line, find: &str, head: bool) {
        let mut spans = vec![];
        let mut off = 0;
        for p in &mut self.pre {
            spans.extend(if p.used { p.rest.clone() } else { p.first.clone() });
            p.used = true;
            off += p.w;
        }
        spans.extend(line.spans);
        let join = line.join;
        let pics = line.pics.into_iter().map(|(c, p)| (c + off, p, 0)).collect();
        self.rows.push(Row { spans, pics, find: find.into(), block: self.block, head, join, lead: off, ..Default::default() });
    }
    fn gap(&mut self) {
        if self.rows.last().is_none_or(|r| r.pics.is_empty() && r.text().trim().is_empty() && r.block == self.block) {
            return;
        }
        let mut spans: Vec<_> = self.pre.iter().filter(|p| p.used).flat_map(|p| p.rest.clone()).collect();
        if spans.iter().all(|s| s.0.trim().is_empty()) {
            spans.clear();
        }
        self.rows.push(Row { spans, block: self.block, ..Default::default() });
    }
    fn text(&mut self, s: &str, st: Style) {
        self.push(Line { spans: vec![(s.into(), st)], ..Default::default() }, "", false);
    }

    fn many(&mut self, b: &[Block], tight: bool) {
        for (i, x) in b.iter().enumerate() {
            if i > 0 && !tight {
                self.gap();
            }
            self.one(x);
        }
    }
    fn nest(&mut self, first: Vec<(String, Style)>, rest: Vec<(String, Style)>, f: impl FnOnce(&mut Self)) {
        let w = first.iter().map(|s| s.0.width()).sum();
        self.pre.push(Pre { first, rest, w, used: false });
        f(self);
        if !self.pre.last().unwrap().used {
            self.push(Line::default(), "", false);
        }
        self.pre.pop();
    }

    fn one(&mut self, b: &Block) {
        match b {
            Block::Para(i, c) => self.para(i, *c),
            Block::Head(l, i, c) => self.head(*l, i, *c),
            Block::Code(lang, s) => match lang.to_ascii_lowercase().as_str() {
                "mermaid" => self.mermaid(s),
                "math" | "latex-math" => self.math(s),
                _ => self.code(lang, s),
            },
            Block::Quote(k, b) => {
                let c = match k {
                    Some("Note") => 4,
                    Some("Tip") => 2,
                    Some("Important") => 5,
                    Some("Warning") => 3,
                    Some("Caution") => 1,
                    _ => 8,
                };
                let bar = vec![("▌ ".to_string(), fg(c))];
                self.nest(bar.clone(), bar, |s| {
                    if let Some(k) = k {
                        s.text(k, Style { bold: true, ..fg(c) });
                    }
                    s.many(b, false);
                });
            }
            Block::List(start, items, tight) => {
                let depth = self.pre.len();
                let digits = start.map_or(0, |n| (n + items.len() as u64).to_string().len());
                for (i, (task, b)) in items.iter().enumerate() {
                    if i > 0 && !tight {
                        self.gap();
                    }
                    let (m, st) = match (task, start) {
                        (Some(true), _) => ("✓ ".into(), fg(2)),
                        (Some(false), _) => ("○ ".into(), fg(8)),
                        (_, Some(n)) => (format!("{:>digits$}. ", n + i as u64), fg(4)),
                        _ => (["• ", "◦ ", "▪ "][depth % 3].into(), fg(4)),
                    };
                    let pad = " ".repeat(m.width());
                    self.nest(vec![(m, st)], vec![(pad, Style::default())], |s| s.many(b, *tight));
                }
            }
            Block::Table(al, rows) => self.table(al, rows),
            Block::Def(t, defs) => {
                let t: Vec<Inl> = t.iter().map(|i| emphasise(i, |s| s.bold = true)).collect();
                self.para(&t, false);
                for d in defs {
                    let p = vec![("  ".to_string(), Style::default())];
                    self.nest(p.clone(), p, |s| s.many(d, true));
                }
            }
            Block::Foot(n, b) => {
                let m = format!("[{n}] ");
                let pad = " ".repeat(m.width());
                self.nest(vec![(m, fg(4))], vec![(pad, Style::default())], |s| s.many(b, false));
            }
            Block::Rule => {
                let s = "─".repeat(self.avail());
                self.text(&s, dim());
            }
        }
    }

    // ---- pictures ----

    /// CSS pixels to device pixels, judging a hi-dpi screen by its cell height.
    fn css(&self) -> f32 {
        (self.pics.ch as f32 / 20.0).max(1.0)
    }
    /// Stack a picture into rows, scaled down (never up) to fit.
    fn place(&mut self, s: &Src, w: f32, h: f32, max_rows: usize, center: bool, find: &str, head: bool) {
        let z = if matches!(s, Src::Head(..)) { 1.0 } else { self.zoom };
        let (w, h, max_rows) = (w * z, h * z, (max_rows as f32 * z.max(1.0)) as usize);
        let k = (self.avail() as f32 * self.pics.cw as f32 / w).min(max_rows as f32 * self.pics.ch as f32 / h).min(1.0);
        let id = self.pics.draw(s, w * k, h * k);
        let (cols, rows) = (self.pics.all[id].cols, self.pics.all[id].rows);
        let col = if center { self.avail().saturating_sub(cols) / 2 } else { 0 };
        for r in 0..rows {
            self.push(Line { pics: vec![(col, id)], ..Default::default() }, if r == 0 { find } else { "" }, head && r == 0);
            self.rows.last_mut().unwrap().pics[0].2 = r;
        }
    }
    fn mermaid(&mut self, code: &str) {
        let s = Src::Mermaid(code.to_string());
        if !self.graphics && !crate::pics::deep(code) {
            let art = std::panic::catch_unwind(|| merman::Renderer::new().render_ascii(code).map(|a| a.text.to_string()));
            if let Ok(Ok(a)) = art {
                if a.lines().all(|l| l.width() <= self.avail()) {
                    a.trim_end().lines().for_each(|l| self.text(&l.replace(sneaky, ""), Style::default()));
                    return;
                }
            }
            return self.code("mermaid", code);
        }
        if !self.graphics {
            return self.code("mermaid", code);
        }
        match self.pics.natural(&s) {
            Ok((w, h)) => {
                // diagram labels are 16px; bring them near the size of the text around them
                let k = self.pics.ch as f32 * 0.75 / 16.0;
                self.place(&s, w * k, h * k, self.max_rows * 5 / 2, false, code, false);
            }
            Err(e) => {
                self.code("mermaid", code);
                self.text(&format!("mermaid: {}", crate::nav::clip(e.lines().next().unwrap_or(""), self.avail().saturating_sub(9))), fg(1));
            }
        }
    }
    fn math(&mut self, tex: &str) {
        let s = Src::Math(tex.trim().to_string(), true);
        if self.graphics {
            if let Ok((w, h)) = self.pics.natural(&s) {
                return self.place(&s, w, h, self.max_rows, true, tex, false);
            }
        }
        self.code("latex", tex);
    }
    fn head(&mut self, l: u8, i: &[Inl], center: bool) {
        let plain: String = i.iter().map(|x| if let Inl::Text(t, _) = x { t.as_str() } else { "" }).collect();
        let simple = i.iter().all(|x| matches!(x, Inl::Text(..)));
        if l <= 2 && simple && self.graphics && self.big_heads && !plain.trim().is_empty() {
            let s = Src::Head(plain.clone(), l);
            if let Ok((w, h)) = self.pics.natural(&s) {
                if w <= (self.avail() * self.pics.cw) as f32 {
                    self.place(&s, w, h, self.max_rows, center, &plain, true);
                    if l == 1 {
                        let r = "─".repeat(self.avail());
                        self.text(&r, dim());
                        self.rows.last_mut().unwrap().chrome = true;
                    }
                    return;
                }
            }
        }
        let c = [5, 5, 4, 6, 6, 8][(l as usize - 1).min(5)];
        let v: Vec<Inl> = i.iter().map(|x| emphasise(x, |s| {
            s.bold = true;
            s.under = l <= 2;
            s.fg = Some(Col::Idx(c));
        })).collect();
        let n = self.rows.len();
        self.para(&v, center);
        if let Some(r) = self.rows.get_mut(n) {
            r.head = true;
        }
    }

    // ---- text ----

    /// Inline content to atoms. Pictures too big to sit in a line come back as `Err`, to be placed on their own.
    fn atoms(&mut self, v: &[Inl], in_table: bool) -> Vec<Result<Atom, (Src, f32, f32, String)>> {
        let mut out = vec![];
        let code_bg = rgb(mix(self.pics.th[17], self.pics.th[16], 26));
        let ch = self.pics.ch as f32;
        for i in v {
            match i {
                Inl::Break => out.push(Ok(Atom { k: Kind::Break, w: 0, st: Rc::default() })),
                Inl::Text(t, st) => {
                    let mut st = st.clone();
                    if st.code {
                        st.bg = Some(code_bg);
                    } else if st.link.is_some() && st.fg.is_none() {
                        st.fg = Some(Col::Idx(4));
                        st.under = true;
                    }
                    let st = Rc::new(st);
                    for g in t.graphemes(true) {
                        let space = g == " " || g == "\t" || g == "\n";
                        if !space && g.chars().any(sneaky) {
                            continue; // no smuggling escape codes to the terminal
                        }
                        let k = if space { Kind::Space } else { Kind::Glyph(g.into()) };
                        out.push(Ok(Atom { k, w: if space { 1 } else { g.width() }, st: st.clone() }));
                    }
                }
                Inl::Img { .. } | Inl::Math(..) => {
                    let (s, k, name) = match i {
                        Inl::Img { src, alt, w } => {
                            let s = Src::File(src.clone());
                            self.pics.alts.insert(src.clone(), alt.clone());
                            let css = self.css();
                            let k = match (w, self.pics.natural(&s)) {
                                (Some(w), Ok((nw, _))) => w * css / nw,
                                _ => css,
                            };
                            (s, k, if alt.is_empty() { src.rsplit('/').next().unwrap_or(src).to_string() } else { alt.clone() })
                        }
                        Inl::Math(t, d) => (Src::Math(t.trim().into(), *d), 1.0, t.clone()),
                        _ => unreachable!(),
                    };
                    let math = matches!(s, Src::Math(..));
                    let size = if self.graphics { self.pics.natural(&s) } else { Err(String::new()) };
                    match size {
                        Ok((w, h)) => {
                            let (w, h) = (w * k, h * k);
                            let display = matches!(s, Src::Math(_, true));
                            if in_table || (h <= ch * 1.7 && !display) {
                                let f = (ch / h).min((self.avail() * self.pics.cw) as f32 / w).min(1.0);
                                let id = self.pics.draw(&s, w * f, h * f);
                                out.push(Ok(Atom { k: Kind::Pic(id), w: self.pics.all[id].cols, st: Rc::default() }));
                            } else {
                                out.push(Err((s, w, h, name)));
                            }
                        }
                        Err(why) => {
                            let t = if math { name } else if why.is_empty() { format!("[image: {name}]") } else { format!("[image: {name} ({why})]") };
                            let link = match &s {
                                Src::File(u) if u.starts_with("http") => Some(u.as_str().into()),
                                _ => None,
                            };
                            let st = Style { italic: math, dim: !math, link, ..Default::default() };
                            let v = self.atoms(&[Inl::Text(t, Style { fg: Some(Col::Idx(8)), ..st })], in_table);
                            out.extend(v);
                        }
                    }
                }
            }
        }
        out
    }

    fn para(&mut self, v: &[Inl], center: bool) {
        let mut run = vec![];
        for a in self.atoms(v, false) {
            match a {
                Ok(a) => run.push(a),
                Err((s, w, h, name)) => {
                    self.lines(std::mem::take(&mut run), center);
                    let mid = center || matches!(s, Src::Math(..));
                    self.place(&s, w, h, self.max_rows, mid, &name, false);
                }
            }
        }
        self.lines(run, center);
    }
    fn lines(&mut self, a: Vec<Atom>, center: bool) {
        let w = self.avail();
        for mut l in wrap(&a, w) {
            if center && l.w < w {
                let pad = (w - l.w) / 2;
                l.spans.insert(0, (" ".repeat(pad), Style::default()));
                l.pics.iter_mut().for_each(|p| p.0 += pad);
            }
            self.push(l, "", false);
        }
    }

    fn code(&mut self, lang: &str, src: &str) {
        let bg = rgb(mix(self.pics.th[17], self.pics.th[16], 14));
        let w = self.avail();
        let inner = w - 2;
        let on = |st: Style| Style { bg: Some(bg), ..st };
        let label = lang.width().min(inner);
        let lang: String = lang.chars().filter(|c| !sneaky(*c)).take(label).collect();
        self.push(Line { spans: vec![(" ".repeat(w - lang.width() - 1), on(Style::default())), (lang.clone(), on(fg(8))), (" ".into(), on(Style::default()))], ..Default::default() }, "", false);
        self.rows.last_mut().unwrap().chrome = true;
        for line in crate::code::highlight(&lang, src) {
            // hard wrap: code has no polite places to break
            let mut cur: Vec<(String, Style)> = vec![];
            let mut n = 0;
            let mut join = Join::No;
            let mut flush = |s: &mut Self, cur: &mut Vec<(String, Style)>, n: &mut usize| {
                let mut spans = vec![(" ".to_string(), on(Style::default()))];
                spans.append(cur);
                spans.push((" ".repeat(inner - *n + 1), on(Style::default())));
                *n = 0;
                s.push(Line { spans, join, ..Default::default() }, "", false);
                join = Join::Glue;
                let r = s.rows.last_mut().unwrap();
                r.code = true;
                r.lead += 1;
            };
            for (t, st) in line {
                for g in t.graphemes(true) {
                    let tab = " ".repeat(4 - n % 4);
                    let g = if g == "\t" { tab.as_str() } else { g };
                    if g.chars().any(sneaky) {
                        continue;
                    }
                    if n + g.width() > inner {
                        flush(self, &mut cur, &mut n);
                    }
                    n += g.width();
                    match cur.last_mut() {
                        Some((s, x)) if x.fg == st.fg && x.bold == st.bold && x.italic == st.italic => *s += g,
                        _ => cur.push((g.into(), on(st.clone()))),
                    }
                }
            }
            flush(self, &mut cur, &mut n);
        }
        self.text(&" ".repeat(w), on(Style::default()));
        self.rows.last_mut().unwrap().chrome = true;
    }

    fn table(&mut self, al: &[Alignment], rows: &[Vec<Vec<Inl>>]) {
        let n = al.len();
        if n == 0 {
            return;
        }
        if self.avail() < 6 * n + 1 && rows.len() > 1 {
            // hopeless as a grid: turn each row into a record
            for (r, row) in rows[1..].iter().enumerate() {
                if r > 0 {
                    self.gap();
                }
                for (h, v) in rows[0].iter().zip(row) {
                    let mut l: Vec<Inl> = h.iter().map(|x| emphasise(x, |s| s.bold = true)).collect();
                    l.push(Inl::Text(": ".into(), Style::default()));
                    l.extend(v.iter().cloned());
                    self.para(&l, false);
                }
            }
            return;
        }
        let cells: Vec<Vec<Vec<Atom>>> = rows
            .iter()
            .enumerate()
            .map(|(r, row)| {
                (0..n)
                    .map(|c| {
                        let v = row.get(c).cloned().unwrap_or_default();
                        let v: Vec<Inl> = if r == 0 { v.iter().map(|x| emphasise(x, |s| s.bold = true)).collect() } else { v };
                        self.atoms(&v, true).into_iter().flatten().collect()
                    })
                    .collect()
            })
            .collect();
        let max = |f: &dyn Fn(&[Atom]) -> usize, c: usize| cells.iter().map(|r| f(&r[c])).max().unwrap_or(0).max(1);
        let full = |a: &[Atom]| a.split(|x| matches!(x.k, Kind::Break)).map(|l| l.iter().map(|x| x.w).sum()).max().unwrap_or(0);
        let word = |a: &[Atom]| a.split(|x| matches!(x.k, Kind::Space | Kind::Break)).map(|l| l.iter().map(|x| x.w).sum()).max().unwrap_or(0);
        let want: Vec<usize> = (0..n).map(|c| max(&full, c)).collect();
        let mut ws: Vec<usize> = (0..n).map(|c| max(&word, c).min(24).min(want[c])).collect();
        let room = self.avail().saturating_sub(3 * n + 1);
        while ws.iter().sum::<usize>() > room && ws.iter().any(|w| *w > 1) {
            let i = (0..n).max_by_key(|&i| ws[i]).unwrap();
            ws[i] -= 1;
        }
        // hand out what's left, a cell at a time, to whoever is proportionally shortest
        while ws.iter().sum::<usize>() < room {
            let Some(i) = (0..n).filter(|&i| ws[i] < want[i]).min_by_key(|&i| ws[i] * 1000 / want[i]) else { break };
            ws[i] += 1;
        }
        let rule = |l: &str, m: &str, r: &str| l.to_string() + &ws.iter().map(|w| "─".repeat(w + 2)).collect::<Vec<_>>().join(m) + r;
        self.text(&rule("╭", "┬", "╮"), dim());
        for (r, row) in cells.iter().enumerate() {
            let ls: Vec<Vec<Line>> = row.iter().zip(&ws).map(|(a, w)| wrap(a, *w)).collect();
            for i in 0..ls.iter().map(|l| l.len()).max().unwrap_or(1).max(1) {
                let mut out = Line { spans: vec![("│".into(), dim())], ..Default::default() };
                let mut x = 1;
                for c in 0..n {
                    let l = ls[c].get(i).cloned().unwrap_or_default();
                    let slack = ws[c].saturating_sub(l.w);
                    let left = match al[c] {
                        Alignment::Right => slack,
                        Alignment::Center => slack / 2,
                        _ => 0,
                    };
                    out.spans.push((" ".repeat(left + 1), Style::default()));
                    out.pics.extend(l.pics.iter().map(|p| (p.0 + x + left + 1, p.1)));
                    out.spans.extend(l.spans);
                    out.spans.push((" ".repeat(slack - left + 1), Style::default()));
                    out.spans.push(("│".into(), dim()));
                    x += ws[c] + 3;
                }
                self.push(out, "", false);
            }
            if r == 0 && cells.len() > 1 {
                self.text(&rule("├", "┼", "┤"), dim());
            }
        }
        self.text(&rule("╰", "┴", "╯"), dim());
    }
}

fn emphasise(i: &Inl, f: impl Fn(&mut Style)) -> Inl {
    match i {
        Inl::Text(t, s) => {
            let mut s = s.clone();
            f(&mut s);
            Inl::Text(t.clone(), s)
        }
        x => x.clone(),
    }
}

fn wrap(a: &[Atom], width: usize) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    let mut cur: Vec<Atom> = vec![];
    let mut w = 0;
    let mut join = Join::No;
    let mut flush = |cur: &mut Vec<Atom>, w: &mut usize, out: &mut Vec<Line>, hard: bool, next: Join| {
        let how = std::mem::replace(&mut join, next);
        while cur.last().is_some_and(|a| matches!(a.k, Kind::Space)) {
            cur.pop();
        }
        *w = 0;
        if cur.is_empty() && (!hard || out.is_empty()) {
            return;
        }
        let mut l = Line { join: how, ..Default::default() };
        for a in cur.drain(..) {
            let s = match &a.k {
                Kind::Glyph(g) => g.clone(),
                Kind::Pic(p) => {
                    l.pics.push((l.w, *p));
                    " ".repeat(a.w)
                }
                _ => " ".into(),
            };
            l.w += a.w;
            match l.spans.last_mut() {
                Some((t, st)) if *st == *a.st => *t += &s,
                _ => l.spans.push((s, (*a.st).clone())),
            }
        }
        out.push(l);
    };
    let mut i = 0;
    while i < a.len() {
        match a[i].k {
            Kind::Break => {
                flush(&mut cur, &mut w, &mut out, true, Join::No);
                i += 1;
            }
            Kind::Space => {
                if w > 0 && !matches!(cur.last().unwrap().k, Kind::Space) && w < width {
                    cur.push(a[i].clone());
                    w += 1;
                }
                i += 1;
            }
            _ => {
                let mut j = i;
                let mut ww = 0;
                while j < a.len() && !matches!(a[j].k, Kind::Space | Kind::Break) {
                    ww += a[j].w;
                    j += 1;
                }
                if w + ww > width && w > 0 {
                    flush(&mut cur, &mut w, &mut out, false, Join::Space);
                }
                for x in &a[i..j] {
                    if w + x.w > width && w > 0 {
                        flush(&mut cur, &mut w, &mut out, false, Join::Glue);
                    }
                    cur.push(x.clone());
                    w += x.w;
                }
                i = j;
            }
        }
    }
    flush(&mut cur, &mut w, &mut out, false, Join::No);
    // blank lines at the edges come from html block tags
    while out.last().is_some_and(|l| l.w == 0) {
        out.pop();
    }
    out.dedup_by(|a, b| a.w == 0 && b.w == 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lay(md: &str, width: usize, graphics: bool) -> (Vec<Row>, Pics) {
        let mut p = Pics::new(10, 20, sixels::host::THEME, ".".into(), false);
        let b = crate::parse::parse(md);
        let mut s = vec![];
        image_srcs(&b, &mut s);
        p.preload(s);
        let r = Layout::new(&mut p, graphics, width, 30, true).run(&b);
        (r, p)
    }
    fn txt(md: &str, w: usize) -> Vec<String> {
        lay(md, w, false).0.iter().map(|r| r.text().trim_end().to_string()).collect()
    }
    #[test]
    fn wraps_and_nests() {
        assert_eq!(txt("one two three four", 10), ["one two", "three four"]);
        assert_eq!(txt("- a\n  - b\n- [x] c", 20), ["• a", "  ◦ b", "✓ c"]);
        assert_eq!(txt("- [ ] a\n\n- [x] b", 20), ["○ a", "", "✓ b"]);
        assert_eq!(txt("9. a\n10. b", 20), [" 9. a", "10. b"]);
        assert_eq!(txt("> [!NOTE]\n> hi", 20), ["▌ Note", "▌ hi"]);
        assert_eq!(txt("supercalifragilistic", 8), ["supercal", "ifragili", "stic"]);
    }
    #[test]
    fn everything_fits_the_width() {
        let md = "| a | b |\n|--|--:|\n| some long cell text here | 日本語 and `code` |\n\n```rust\nfn main() { println!(\"a very long line indeed\"); }\n```\n\n> - x\n>   1. deep nested words wrap too\n";
        for w in [20, 33, 60] {
            for r in lay(md, w, true).0 {
                assert!(r.text().width() <= w, "{w}: {:?}", r.text());
            }
        }
    }
    #[test]
    fn hostile() {
        // nesting must cost neither the stack nor the text
        let (r, _) = lay(&(">".repeat(50_000) + " still here"), 100, false);
        assert!(r.iter().any(|r| r.text().contains("still here")));
        lay(&"- ".repeat(20_000), 100, false);
        // nothing that reaches the terminal or the clipboard may carry an escape code
        let md = "a\u{1b}]0;x\u{7} \u{202e}b\n\n```mermaid\nflowchart LR\n A[\u{1b}[201~rm] --> B\n```\n\n$x\u{1b}[2J$ ![\u{1b}c](\u{9b}2J)\n\n```\n\u{9b}2J\n```";
        for g in [true, false] {
            let (r, p) = lay(md, 80, g);
            assert!(!r.iter().any(|r| r.text().contains(sneaky)));
            let t = crate::select::copy(&r, &p, crate::select::Sel::new((0, 0), (r.len() - 1, 999)), &mut |_, _| None);
            assert!(!t.chars().any(|c| c != '\n' && c != '\t' && sneaky(c)), "{t:?}");
        }
    }
    #[test]
    fn copying() {
        use crate::select::{copy, Sel};
        let get = |md: &str, w: usize, g: bool, a: (usize, usize), b: (usize, usize)| {
            let (r, p) = lay(md, w, g);
            copy(&r, &p, Sel::new(a, (b.0.min(r.len() - 1), b.1)), &mut |i, part| matches!(p.all[i].src, Src::File(_)).then(|| if part.is_some() { "CHUNK" } else { "ART" }.into()))
        };
        let all = |md: &str, w: usize| get(md, w, true, (0, 0), (999, 999));
        // wrapping is undone, decoration goes, structure stays
        assert_eq!(all("one two three four", 10), "one two three four");
        assert_eq!(all("supercalifragilistic", 8), "supercalifragilistic");
        assert_eq!(all("> quoted words that wrap\n>\n> b", 12), "> quoted words that wrap\n>\n> b");
        assert_eq!(all("- a\n\n  ```py\n  if x:\n      yyyyyyyyyyyyyyyyyyyyyy()\n  ```", 20), "• a\n\nif x:\n    yyyyyyyyyyyyyyyyyyyyyy()");
        assert_eq!(get("hello world", 40, true, (0, 6), (0, 8)), "wor");
        // a picture alone copies bare, among text it copies as markdown
        let mer = "```mermaid\nflowchart LR\n A --> B\n```";
        assert_eq!(all(mer, 60), "flowchart LR\n A --> B");
        assert_eq!(get(mer, 60, true, (2, 3), (2, 3)), "flowchart LR\n A --> B");
        assert_eq!(all(&format!("hi\n\n{mer}\n\nbye"), 60), format!("hi\n\n{mer}\n\nbye"));
        assert_eq!(all("$$\\frac{a}{b}$$", 60), "\\frac{a}{b}");
        assert_eq!(all("so $x^2$ it is", 60), "so $x^2$ it is");
        assert_eq!(all("# Big *title*\n\ntext", 60), "Big title\n\ntext");
        assert_eq!(all("![a cat](../docs/demo.svg)", 60), "![a cat](../docs/demo.svg)\nART");
        assert_eq!(get("hi\n\n![a cat](../docs/demo.svg)", 60, true, (0, 0), (4, 5)), "hi\n\nCHUNK");
    }
    #[test]
    fn cutting_images() {
        use crate::art::Art;
        use crate::select::{copy, part, spots, Sel};
        let (rows, p) = lay("![a cat](../docs/demo.svg)", 60, true);
        let (wide, high) = (p.all[0].cols, p.all[0].rows);
        let art = Art { rows: (0..high).map(|r| (0..wide).map(|c| ((b'a' + ((r * 7 + c) % 26) as u8) as char, 0)).collect()).collect() };
        let take = |s: Sel| copy(&rows, &p, s, &mut |_, q| Some(q.map_or(art.text(), |q| art.chunk(q))));
        let spot = *spots(&rows, &p, Some(Sel::new((0, 0), (0, 0)))).iter().next().unwrap();
        let x = spot.1;
        // a rectangle, whichever corner it was dragged from
        assert_eq!(take(Sel { block: Some(spot), ..Sel::new((1, x + 2), (2, x + 4)) }), "jkl\nqrs");
        assert_eq!(take(Sel { block: Some(spot), ..Sel::new((1, x + 4), (2, x + 2)) }), "jkl\nqrs");
        // past the side it stops at the edge; covering everything is the whole image, link included
        assert_eq!(part(Some(Sel { block: Some(spot), ..Sel::new((1, x + 4), (2, 999)) }), spot, wide, 1), (4, wide));
        assert!(take(Sel { block: Some(spot), ..Sel::new((0, 0), (high - 1, 999)) }).starts_with("![a cat]"));
        // running text: lines stay aligned
        let t = take(Sel::new((1, x + 3), (2, x + 4)));
        assert!(t.starts_with("   klm") && t.ends_with("\nopqrs"), "{t}");
    }
    #[test]
    fn tables_too_wide_become_records() {
        let md = "|a|b|c|d|\n|-|-|-|-|\n|1|2|3|4|\n|5|6|7|8|";
        assert_eq!(txt(md, 20)[..5], ["a: 1", "b: 2", "c: 3", "d: 4", ""]);
        assert!(txt(md, 40)[0].starts_with('╭'));
    }
    #[test]
    fn pictures() {
        let (r, mut p) = lay("```mermaid\nflowchart LR\n A --> B\n```\n\ntext $x^2$ end\n\n$$\\frac{a}{b}$$", 60, true);
        assert!(p.all.len() == 3 && p.all[0].rows > 1 && p.all[1].rows == 1, "{}", p.all.len());
        for i in 0..3 {
            assert!(p.pixels(i).iter().any(|c| *c != sixels::host::THEME[17]), "picture {i} is blank");
        }
        assert!(r.iter().any(|r| r.pics.len() == 1 && r.text().starts_with("text")));
        for r in &r {
            for (c, id, k) in &r.pics {
                assert!(c + p.all[*id].cols <= 60 && *k < p.all[*id].rows);
            }
        }
    }
    #[test]
    fn failures_leave_the_source_visible() {
        let all = lay("```mermaid\nnonsense here\n```\n\n![pic](nope.png) ![r](https://example.com/x.png)", 80, true).0.iter().map(|r| r.text()).collect::<String>();
        for s in ["nonsense here", "mermaid:", "pic (not found)", "--remote"] {
            assert!(all.contains(s), "{s} missing from {all}");
        }
    }
    #[test]
    fn mermaid_without_graphics_is_drawn_in_text() {
        let all = txt("```mermaid\nflowchart LR\n A[Start] --> B[End]\n```", 60).join("\n");
        assert!(all.contains("Start") && !all.contains("flowchart"), "{all}");
    }
    #[test]
    fn html_and_escapes() {
        let t = txt("<p align=\"center\">\n<b>Hi</b> &amp; <!-- no --> bye<br>two</p>\n\na\u{1b}[31mb", 20);
        assert_eq!(t, ["      Hi & bye", "        two", "", "a[31mb"]);
    }
    /// Every markdown file under $MD_CORPUS: nothing panics, nothing overflows. Slow, so only on request.
    #[test]
    #[ignore]
    fn corpus() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let (p, n) = (e.path(), e.file_name().to_string_lossy().to_string());
                match e.file_type() {
                    Ok(t) if t.is_dir() && !n.starts_with('.') && !["node_modules", "target"].contains(&n.as_str()) => walk(&p, out),
                    Ok(t) if t.is_file() && n.ends_with(".md") => out.push(p),
                    _ => {}
                }
            }
        }
        let mut files = vec![];
        walk(std::path::Path::new(&std::env::var("MD_CORPUS").expect("set MD_CORPUS")), &mut files);
        let (files, next) = (&files, std::sync::atomic::AtomicUsize::new(0));
        let start = std::time::Instant::now();
        let tally = std::sync::Mutex::new((0, 0, 0, vec![]));
        std::thread::scope(|s| {
            for _ in 0..12 {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(f) = files.get(i).filter(|_| start.elapsed().as_secs() < 50) else { return };
                    let md = String::from_utf8_lossy(&std::fs::read(f).unwrap_or_default()).to_string();
                    let t = std::time::Instant::now();
                    let r = std::panic::catch_unwind(|| {
                        let mut p = Pics::new(10, 20, sixels::host::THEME, f.parent().unwrap().into(), false);
                        let b = crate::parse::parse(&md);
                        let mut v = vec![];
                        image_srcs(&b, &mut v);
                        p.preload(v);
                        let rows = Layout::new(&mut p, true, 80, 40, true).run(&b);
                        let wide = rows.iter().find(|r| r.text().width() > 80 || r.pics.iter().any(|x| x.0 + p.all[x.1].cols > 80)).map(|r| r.text());
                        let fail: Vec<String> = rows.iter().map(|r| r.text()).filter(|t| t.starts_with("mermaid: ")).collect();
                        (wide, fail)
                    });
                    let mut g = tally.lock().unwrap();
                    g.0 += 1;
                    let ms = t.elapsed().as_millis();
                    let mut note = |s: String| g.3.push(format!("{}: {s}", f.display()));
                    if ms > 1500 {
                        note(format!("slow, {ms} ms"));
                    }
                    match r {
                        Err(_) => note("PANIC".into()),
                        Ok((w, fail)) => {
                            w.map(|w| note(format!("WIDE {w}")));
                            fail.into_iter().for_each(&mut note);
                        }
                    }
                });
            }
        });
        let g = tally.into_inner().unwrap();
        println!("{} of {} files\n{}", g.0, files.len(), g.3.join("\n"));
        assert!(!g.3.iter().any(|l| l.contains("PANIC") || l.contains("WIDE")));
    }
}
