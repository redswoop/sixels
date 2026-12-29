//! The VT emulator. Rows are `Rc<Row>` and copy-on-write, so a snapshot of the whole screen is just a
//! Vec of pointers. That is what makes the time machine affordable.
use std::collections::BTreeMap;
use std::rc::Rc;
use unicode_width::UnicodeWidthChar;
use vte::{Params, Perform};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Col {
    Def,
    Idx(u8),
    Rgb(u8, u8, u8),
}

pub const BOLD: u16 = 1;
pub const DIM: u16 = 2;
pub const ITALIC: u16 = 4;
pub const UNDER: u16 = 8;
pub const REV: u16 = 16;
pub const HIDE: u16 = 32;
pub const STRIKE: u16 = 64;
pub const CURLY: u16 = 128;
pub const WIDE: u16 = 256;
pub const SPACER: u16 = 512;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cell {
    pub ch: char,
    pub mark: char, // one combining mark, '\0' if none
    pub fg: Col,
    pub bg: Col,
    pub ul: Col,
    pub fl: u16,
    /// Nonzero: this cell shows tile (tr, tc) of image `img`. Images living in cells means scrolling,
    /// erasing, reflow and time travel all work on them for free.
    pub img: u32,
    pub tr: u16,
    pub tc: u16,
}
pub const BLANK: Cell =
    Cell { ch: ' ', mark: '\0', fg: Col::Def, bg: Col::Def, ul: Col::Def, fl: 0, img: 0, tr: 0, tc: 0 };

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Row {
    pub cells: Vec<Cell>, // may be shorter than the screen; the rest is blank
    pub wrapped: bool,    // continues on the next row
}
impl Row {
    pub fn trimmed_len(&self) -> usize {
        self.cells.iter().rposition(|c| *c != BLANK).map_or(0, |i| i + 1)
    }
    pub fn text(&self, a: usize, b: usize) -> String {
        let mut s = String::new();
        for c in self.cells.iter().take(b).skip(a) {
            if c.fl & SPACER != 0 {
                continue;
            }
            s.push(if c.img != 0 { ' ' } else { c.ch });
            if c.mark != '\0' {
                s.push(c.mark);
            }
        }
        s
    }
}

pub struct Image {
    pub w: usize,
    pub h: usize,
    pub cw: usize, // cell size when it arrived: tiles rescale when the font zooms
    pub ch: usize,
    pub px: Vec<u32>, // ARGB, alpha 0 or 255
}

#[derive(Clone, Copy)]
struct Saved {
    r: usize,
    c: usize,
    pen: Cell,
    g: [bool; 2],
    gl: usize,
    origin: bool,
}

pub struct Term {
    pub cols: usize,
    pub rows: usize,
    pub cw: usize,
    pub ch: usize,
    pub screen: Vec<Rc<Row>>,
    pub hist: Vec<Rc<Row>>,
    pub hist_base: usize, // rows dropped off the front of hist
    main: Option<Vec<Rc<Row>>>,
    pub r: usize,
    pub c: usize,
    wrap_next: bool,
    pen: Cell,
    top: usize,
    bot: usize,
    tabs: Vec<bool>,
    saved: [Saved; 2],
    g: [bool; 2], // true = DEC line drawing
    gl: usize,
    origin: bool,
    autowrap: bool,
    insert: bool,
    lnm: bool,
    sdm: bool,
    last: char,
    pub cursor_on: bool,
    pub cursor_shape: u16,
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub bracketed: bool,
    pub focus: bool,
    pub mouse: u16, // 0, 9, 1000, 1002, 1003
    pub sgr_mouse: bool,
    pub alt_scroll: bool,
    pub sync: bool,
    pub title: String,
    pub images: BTreeMap<u32, Image>,
    next_img: u32,
    img_bytes: usize,
    dcs: Option<Vec<u8>>,
    dcs_kind: u8,
    pub out: Vec<u8>,  // replies to the child
    pub host: Vec<u8>, // passed through to the outer terminal
    pub theme: [u32; 18], // 16 ansi + fg + bg
}

const HIST_MAX: usize = 50_000;
const IMG_BUDGET: usize = 512 << 20; // less on small machines

impl Term {
    pub fn new(cols: usize, rows: usize, cw: usize, ch: usize, theme: [u32; 18]) -> Term {
        let s = Saved { r: 0, c: 0, pen: BLANK, g: [false; 2], gl: 0, origin: false };
        Term {
            cols, rows, cw, ch,
            screen: (0..rows).map(|_| Rc::new(Row::default())).collect(),
            hist: vec![],
            hist_base: 0,
            main: None,
            r: 0, c: 0, wrap_next: false, pen: BLANK, top: 0, bot: rows - 1,
            tabs: (0..1000).map(|i| i % 8 == 0).collect(),
            saved: [s; 2],
            g: [false; 2], gl: 0, origin: false, autowrap: true, insert: false, lnm: false, sdm: false,
            last: ' ', cursor_on: true, cursor_shape: 0, app_cursor: false, app_keypad: false,
            bracketed: false, focus: false, mouse: 0, sgr_mouse: false, alt_scroll: true, sync: false,
            title: String::new(), images: BTreeMap::new(), next_img: 1, img_bytes: 0, dcs: None, dcs_kind: 0,
            out: vec![], host: vec![], theme,
        }
    }
    pub fn is_alt(&self) -> bool {
        self.main.is_some()
    }
    /// Absolute line number of the top of the screen.
    pub fn top_abs(&self) -> usize {
        self.hist_base + self.hist.len()
    }
    pub fn line(&self, abs: usize) -> Option<&Rc<Row>> {
        if abs < self.hist_base {
            return None;
        }
        let i = abs - self.hist_base;
        if i < self.hist.len() { self.hist.get(i) } else { self.screen.get(i - self.hist.len()) }
    }
    fn blank(&self) -> Cell {
        Cell { bg: self.pen.bg, ..BLANK }
    }
    fn row(&mut self, r: usize) -> &mut Row {
        let cols = self.cols;
        let row = Rc::make_mut(&mut self.screen[r]);
        if row.cells.len() != cols {
            row.cells.resize(cols, BLANK);
        }
        row
    }
    fn blank_row(&self) -> Rc<Row> {
        let b = self.blank();
        Rc::new(Row { cells: if b == BLANK { vec![] } else { vec![b; self.cols] }, wrapped: false })
    }
    fn push_hist(&mut self, mut row: Rc<Row>) {
        let n = row.trimmed_len();
        if row.cells.len() > n {
            let r = Rc::make_mut(&mut row);
            r.cells.truncate(n);
            r.cells.shrink_to_fit();
        }
        self.hist.push(row);
        if self.hist.len() > HIST_MAX + 5000 {
            self.hist.drain(..5000);
            self.hist_base += 5000;
        }
    }
    fn scroll_up(&mut self, n: usize) {
        for _ in 0..n.min(self.bot - self.top + 1) {
            let row = self.screen.remove(self.top);
            if self.top == 0 && self.main.is_none() {
                self.push_hist(row);
            }
            let b = self.blank_row();
            self.screen.insert(self.bot, b);
        }
    }
    fn scroll_down(&mut self, n: usize) {
        for _ in 0..n.min(self.bot - self.top + 1) {
            self.screen.remove(self.bot);
            let b = self.blank_row();
            self.screen.insert(self.top, b);
        }
    }
    fn lf(&mut self) {
        self.wrap_next = false;
        if self.r == self.bot {
            self.scroll_up(1);
        } else if self.r + 1 < self.rows {
            self.r += 1;
        }
    }
    fn goto(&mut self, r: usize, c: usize) {
        let (off, max) = if self.origin { (self.top, self.bot) } else { (0, self.rows - 1) };
        self.r = (r + off).min(max);
        self.c = c.min(self.cols - 1);
        self.wrap_next = false;
    }
    fn erase(&mut self, r: usize, a: usize, b: usize) {
        let bl = self.blank();
        let cols = self.cols;
        if a >= b {
            return;
        }
        let row = self.row(r);
        // don't leave half a wide character behind
        let mut a = a;
        let mut b = b.min(cols);
        if a > 0 && a < cols && row.cells[a].fl & SPACER != 0 {
            a -= 1;
        }
        if b < cols && row.cells[b].fl & SPACER != 0 {
            b += 1;
        }
        row.cells[a..b].fill(bl);
        if b == cols {
            row.wrapped = false;
        }
    }
    fn put_char(&mut self, ch: char) {
        let ch = if self.g[self.gl] { dec_line(ch) } else { ch };
        let w = match ch.width() {
            None => return,
            Some(0) => {
                let (r, mut c) = (self.r, if self.wrap_next { self.c } else { self.c.saturating_sub(1) });
                if ('\u{fe00}'..='\u{fe0f}').contains(&ch) || ch == '\u{200d}' {
                    return;
                }
                if c > 0 && self.row(r).cells[c].fl & SPACER != 0 {
                    c -= 1;
                }
                self.row(r).cells[c].mark = ch;
                return;
            }
            Some(w) => w.min(self.cols),
        };
        if self.wrap_next || self.c + w > self.cols {
            if self.autowrap {
                let r = self.r;
                self.row(r).wrapped = true;
                self.lf();
                self.c = 0;
            } else {
                self.c = self.cols - w;
            }
            self.wrap_next = false;
        }
        let (r, c, ins, pen, cols) = (self.r, self.c, self.insert, self.pen, self.cols);
        if ins {
            let bl = self.blank();
            let row = self.row(r);
            for _ in 0..w {
                row.cells.insert(c, bl);
            }
            row.cells.truncate(cols);
        }
        let row = self.row(r);
        if row.cells[c].fl & SPACER != 0 && c > 0 {
            row.cells[c - 1] = Cell { bg: row.cells[c - 1].bg, ..BLANK };
        }
        if c + w < cols && row.cells[c + w].fl & SPACER != 0 {
            row.cells[c + w] = Cell { bg: row.cells[c + w].bg, ..BLANK };
        }
        row.cells[c] = Cell { ch, fl: pen.fl | if w == 2 { WIDE } else { 0 }, ..pen };
        if w == 2 {
            row.cells[c + 1] = Cell { ch: ' ', fl: (pen.fl & !UNDER) | SPACER, ..pen };
        }
        self.last = ch;
        if c + w >= cols {
            self.c = cols - 1;
            self.wrap_next = true;
        } else {
            self.c = c + w;
        }
    }
    fn save(&mut self) {
        let i = self.is_alt() as usize;
        self.saved[i] =
            Saved { r: self.r, c: self.c, pen: self.pen, g: self.g, gl: self.gl, origin: self.origin };
    }
    fn restore(&mut self) {
        let s = self.saved[self.is_alt() as usize];
        self.r = s.r.min(self.rows - 1);
        self.c = s.c.min(self.cols - 1);
        self.pen = s.pen;
        self.g = s.g;
        self.gl = s.gl;
        self.origin = s.origin;
        self.wrap_next = false;
    }
    fn set_alt(&mut self, on: bool) {
        if on && self.main.is_none() {
            let blank = (0..self.rows).map(|_| self.blank_row()).collect();
            self.main = Some(std::mem::replace(&mut self.screen, blank));
        } else if !on {
            if let Some(m) = self.main.take() {
                self.screen = m;
            }
        }
        self.top = 0;
        self.bot = self.rows - 1;
    }
    fn mode(&mut self, m: u16, on: bool) {
        match m {
            1 => self.app_cursor = on,
            6 => {
                self.origin = on;
                self.goto(0, 0)
            }
            7 => self.autowrap = on,
            9 | 1000 | 1002 | 1003 => self.mouse = if on { m } else { 0 },
            25 => self.cursor_on = on,
            47 | 1047 => self.set_alt(on),
            80 => self.sdm = on,
            1004 => self.focus = on,
            1006 => self.sgr_mouse = on,
            1007 => self.alt_scroll = on,
            1048 => if on { self.save() } else { self.restore() },
            1049 => {
                if on {
                    if !self.is_alt() {
                        self.save();
                    }
                    self.set_alt(true);
                    for r in 0..self.rows {
                        self.screen[r] = self.blank_row();
                    }
                } else if self.is_alt() {
                    self.set_alt(false);
                    self.restore();
                }
            }
            2004 => self.bracketed = on,
            2026 => self.sync = on,
            _ => {}
        }
    }
    fn mode_state(&self, m: u16) -> u8 {
        let b = match m {
            1 => self.app_cursor,
            6 => self.origin,
            7 => self.autowrap,
            9 | 1000 | 1002 | 1003 => self.mouse == m,
            25 => self.cursor_on,
            47 | 1047 | 1049 => self.is_alt(),
            80 => self.sdm,
            1004 => self.focus,
            1006 => self.sgr_mouse,
            1007 => self.alt_scroll,
            2004 => self.bracketed,
            2026 => self.sync,
            _ => return 0,
        };
        if b { 1 } else { 2 }
    }
    fn sgr(&mut self, params: &Params) {
        let ps: Vec<&[u16]> = params.iter().collect();
        let mut i = 0;
        while i < ps.len() {
            let p = ps[i];
            let f = &mut self.pen.fl;
            match p[0] {
                0 => self.pen = BLANK,
                1 => *f |= BOLD,
                2 => *f |= DIM,
                3 => *f |= ITALIC,
                4 => {
                    *f &= !(UNDER | CURLY);
                    match p.get(1) {
                        Some(0) => {}
                        Some(3) => *f |= UNDER | CURLY,
                        _ => *f |= UNDER,
                    }
                }
                7 => *f |= REV,
                8 => *f |= HIDE,
                9 => *f |= STRIKE,
                21 => *f |= UNDER,
                22 => *f &= !(BOLD | DIM),
                23 => *f &= !ITALIC,
                24 => *f &= !(UNDER | CURLY),
                27 => *f &= !REV,
                28 => *f &= !HIDE,
                29 => *f &= !STRIKE,
                n @ 30..=37 => self.pen.fg = Col::Idx(n as u8 - 30),
                n @ 90..=97 => self.pen.fg = Col::Idx(n as u8 - 82),
                n @ 40..=47 => self.pen.bg = Col::Idx(n as u8 - 40),
                n @ 100..=107 => self.pen.bg = Col::Idx(n as u8 - 92),
                39 => self.pen.fg = Col::Def,
                49 => self.pen.bg = Col::Def,
                59 => self.pen.ul = Col::Def,
                n @ (38 | 48 | 58) => {
                    let col = if p.len() > 1 {
                        match p[1] {
                            5 => p.get(2).map(|x| Col::Idx(*x as u8)),
                            2 if p.len() >= 6 => Some(Col::Rgb(p[3] as u8, p[4] as u8, p[5] as u8)),
                            2 if p.len() == 5 => Some(Col::Rgb(p[2] as u8, p[3] as u8, p[4] as u8)),
                            _ => None,
                        }
                    } else {
                        let g = |k: usize| ps.get(i + k).map(|x| x[0] as u8);
                        match g(1) {
                            Some(5) => {
                                let c = g(2).map(Col::Idx);
                                i += 2;
                                c
                            }
                            Some(2) => {
                                let c = match (g(2), g(3), g(4)) {
                                    (Some(r), Some(gg), Some(b)) => Some(Col::Rgb(r, gg, b)),
                                    _ => None,
                                };
                                i += 4;
                                c
                            }
                            _ => None,
                        }
                    };
                    if let Some(c) = col {
                        match n {
                            38 => self.pen.fg = c,
                            48 => self.pen.bg = c,
                            _ => self.pen.ul = c,
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    fn reset(&mut self) {
        let mut t = Term::new(self.cols, self.rows, self.cw, self.ch, self.theme);
        std::mem::swap(&mut t.hist, &mut self.hist);
        t.hist_base = self.hist_base;
        std::mem::swap(&mut t.images, &mut self.images);
        t.next_img = self.next_img;
        t.img_bytes = self.img_bytes;
        t.out = std::mem::take(&mut self.out);
        t.host = std::mem::take(&mut self.host);
        *self = t;
    }

    fn place_image(&mut self, w: usize, h: usize, px: Vec<u32>) {
        if w == 0 || h == 0 {
            return;
        }
        let id = self.next_img;
        self.next_img += 1;
        self.img_bytes += px.len() * 4;
        self.images.insert(id, Image { w, h, cw: self.cw, ch: self.ch, px });
        while self.img_bytes > crate::budget(IMG_BUDGET) && self.images.len() > 1 {
            let (_, im) = self.images.pop_first().unwrap();
            self.img_bytes -= im.px.len() * 4;
        }
        let (tw, th) = (w.div_ceil(self.cw), h.div_ceil(self.ch));
        let (r0, c0) = (self.r, self.c);
        if self.sdm {
            self.r = 0;
            self.c = 0;
        }
        for tr in 0..th {
            let (r, c) = (self.r, self.c);
            let cols = self.cols;
            let row = self.row(r);
            for tc in 0..tw.min(cols - c) {
                row.cells[c + tc] = Cell { img: id, tr: tr as u16, tc: tc as u16, ..BLANK };
            }
            if tr + 1 < th {
                if self.sdm {
                    if self.r + 1 >= self.rows {
                        break;
                    }
                    self.r += 1;
                } else {
                    self.lf();
                }
            }
        }
        if self.sdm {
            self.r = r0;
            self.c = c0;
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize, cw: usize, ch: usize) {
        self.cw = cw;
        self.ch = ch;
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        let alt = self.main.take().map(|m| std::mem::replace(&mut self.screen, m));
        // reflow the primary screen
        let (cur_r, cur_c) = if alt.is_some() { (self.saved[0].r, self.saved[0].c) } else { (self.r, self.c) };
        let hist_n = self.hist.len();
        let last = self.screen.iter().rposition(|r| r.trimmed_len() > 0).map_or(0, |i| i + 1).max(cur_r + 1);
        let mut src: Vec<Rc<Row>> = std::mem::take(&mut self.hist);
        src.extend(self.screen.drain(..).take(last));
        let cur_i = hist_n + cur_r;
        let mut dst: Vec<Rc<Row>> = Vec::with_capacity(src.len());
        let (mut new_top, mut new_r, mut new_c) = (0, 0, cur_c);
        let mut i = 0;
        while i < src.len() {
            let mut j = i;
            while j + 1 < src.len() && src[j].wrapped {
                j += 1;
            }
            let start = dst.len();
            if i == j && src[i].trimmed_len() <= cols {
                if hist_n == i {
                    new_top = start;
                }
                if cur_i == i {
                    new_r = start;
                }
                let mut row = src[i].clone();
                if row.wrapped || row.cells.len() > cols {
                    let m = Rc::make_mut(&mut row);
                    m.wrapped = false;
                    m.cells.truncate(cols);
                }
                dst.push(row);
            } else {
                let mut cells: Vec<Cell> = vec![];
                let (mut top_off, mut cur_off) = (None, None);
                for k in i..=j {
                    if k == hist_n {
                        top_off = Some(cells.len());
                    }
                    if k == cur_i {
                        cur_off = Some(cells.len() + cur_c);
                    }
                    cells.extend_from_slice(&src[k].cells);
                    if k < j {
                        cells.resize(cells.len().max((k - i + 1) * self.cols), BLANK);
                    }
                }
                let n = cells.iter().rposition(|c| *c != BLANK).map_or(0, |x| x + 1);
                cells.truncate(n);
                let mut a = 0;
                loop {
                    let mut b = (a + cols).min(n);
                    if b < n && cells[b].fl & SPACER != 0 && b > a + 1 {
                        b -= 1;
                    }
                    let end = b >= n;
                    let here = dst.len();
                    if top_off.is_some_and(|o| o >= a && (o < b || end)) {
                        new_top = here;
                        top_off = None;
                    }
                    if let Some(o) = cur_off {
                        if o >= a && (o < b || end) {
                            new_r = here;
                            new_c = o - a;
                            cur_off = None;
                        }
                    }
                    dst.push(Rc::new(Row { cells: cells[a..b].to_vec(), wrapped: !end }));
                    if end {
                        break;
                    }
                    a = b;
                }
            }
            i = j + 1;
        }
        let top = new_top.max((new_r + 1).saturating_sub(rows));
        let mut screen = dst.split_off(top.min(dst.len()));
        screen.resize_with(rows, || Rc::new(Row::default()));
        self.hist = dst;
        self.screen = screen;
        let (nr, nc) = ((new_r - top).min(rows - 1), new_c.min(cols - 1));
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bot = rows - 1;
        self.wrap_next = false;
        if let Some(mut a) = alt {
            self.saved[0].r = nr;
            self.saved[0].c = nc;
            a.resize_with(rows, || Rc::new(Row::default()));
            for r in &mut a {
                if r.cells.len() > cols {
                    Rc::make_mut(r).cells.truncate(cols);
                }
            }
            self.main = Some(std::mem::replace(&mut self.screen, a));
            self.r = self.r.min(rows - 1);
            self.c = self.c.min(cols - 1);
        } else {
            self.r = nr;
            self.c = nc;
        }
    }

    fn color_query(&mut self, code: &str, c: u32) {
        let (r, g, b) = (c >> 16 & 255, c >> 8 & 255, c & 255);
        let s = format!("\x1b]{code};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
        self.out.extend(s.bytes());
    }
}

fn dec_line(c: char) -> char {
    const M: &str = "◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    if ('`'..='~').contains(&c) { M.chars().nth(c as usize - 0x60).unwrap() } else { c }
}

impl Perform for Term {
    fn print(&mut self, c: char) {
        self.put_char(c)
    }
    fn execute(&mut self, b: u8) {
        match b {
            7 => self.host.push(7),
            8 => {
                self.c = self.c.saturating_sub(1);
                self.wrap_next = false;
            }
            9 => {
                let mut c = self.c + 1;
                while c < self.cols - 1 && !self.tabs.get(c).copied().unwrap_or(false) {
                    c += 1;
                }
                self.c = c.min(self.cols - 1);
            }
            10..=12 => {
                self.lf();
                if self.lnm {
                    self.c = 0;
                }
            }
            13 => {
                self.c = 0;
                self.wrap_next = false;
            }
            14 => self.gl = 1,
            15 => self.gl = 0,
            _ => {}
        }
    }
    fn hook(&mut self, _p: &Params, inter: &[u8], _i: bool, action: char) {
        self.dcs_kind = match (inter, action) {
            ([], 'q') => b's',
            ([b'$'], 'q') => b'$',
            ([b'+'], 'q') => b'+',
            _ => 0,
        };
        self.dcs = Some(vec![]);
    }
    fn put(&mut self, b: u8) {
        if let Some(d) = &mut self.dcs {
            if d.len() < 64 << 20 {
                d.push(b);
            }
        }
    }
    fn unhook(&mut self) {
        let d = self.dcs.take().unwrap_or_default();
        match self.dcs_kind {
            b's' => {
                let (w, h, px) = crate::sixel::decode(&d, &self.theme);
                self.place_image(w, h, px);
            }
            b'$' => self.out.extend(b"\x1bP0$r\x1b\\"),
            b'+' => self.out.extend(b"\x1bP0+r\x1b\\"),
            _ => {}
        }
    }
    fn osc_dispatch(&mut self, p: &[&[u8]], _bell: bool) {
        let code = std::str::from_utf8(p[0]).unwrap_or("");
        match code {
            "0" | "2" if p.len() > 1 => {
                let t: String = String::from_utf8_lossy(&p[1..].join(&b';')).chars().filter(|c| !c.is_control()).collect();
                self.title = t;
                self.host.extend(format!("\x1b]2;{}\x1b\\", self.title).bytes());
            }
            // Clipboard writes go to the outer terminal, whose own policy applies. Reads don't.
            "52" if p.len() > 2 && p[2] != b"?" => {
                self.host.extend(b"\x1b]52;c;");
                self.host.extend(p[2].iter().filter(|b| b.is_ascii_graphic()));
                self.host.extend(b"\x1b\\");
            }
            "10" if p.get(1) == Some(&&b"?"[..]) => self.color_query("10", self.theme[16]),
            "11" if p.get(1) == Some(&&b"?"[..]) => self.color_query("11", self.theme[17]),
            "4" => {
                for q in p[1..].chunks(2) {
                    if let [n, b"?"] = q {
                        if let Some(n) = std::str::from_utf8(n).ok().and_then(|s| s.parse::<u8>().ok()) {
                            let c = crate::draw::resolve(Col::Idx(n), 0, &self.theme);
                            self.color_query(&format!("4;{n}"), c);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], _ign: bool, action: char) {
        let ps: Vec<u16> = params.iter().map(|p| p[0]).collect();
        let raw = |i: usize| ps.get(i).copied().unwrap_or(0) as usize;
        let n = raw(0).max(1);
        match (inter, action) {
            ([], 'A') => {
                let lim = if self.r >= self.top { self.top } else { 0 };
                self.r = self.r.saturating_sub(n).max(lim);
                self.wrap_next = false;
            }
            ([], 'B' | 'e') => {
                let lim = if self.r <= self.bot { self.bot } else { self.rows - 1 };
                self.r = (self.r + n).min(lim);
                self.wrap_next = false;
            }
            ([], 'C' | 'a') => {
                self.c = (self.c + n).min(self.cols - 1);
                self.wrap_next = false;
            }
            ([], 'D') => {
                self.c = self.c.saturating_sub(n);
                self.wrap_next = false;
            }
            ([], 'E') => {
                self.r = (self.r + n).min(self.rows - 1);
                self.c = 0;
                self.wrap_next = false;
            }
            ([], 'F') => {
                self.r = self.r.saturating_sub(n);
                self.c = 0;
                self.wrap_next = false;
            }
            ([], 'G' | '`') => {
                self.c = (n - 1).min(self.cols - 1);
                self.wrap_next = false;
            }
            ([], 'd') => {
                let c = self.c;
                self.goto(n - 1, c)
            }
            ([], 'H' | 'f') => self.goto(n - 1, raw(1).max(1) - 1),
            ([], 'I') => (0..n).for_each(|_| self.execute(9)),
            ([], 'Z') => {
                for _ in 0..n {
                    while self.c > 0 {
                        self.c -= 1;
                        if self.tabs.get(self.c).copied().unwrap_or(false) {
                            break;
                        }
                    }
                }
            }
            ([] | [b'?'], 'J') => {
                let (r, c, cols, rows) = (self.r, self.c, self.cols, self.rows);
                match raw(0) {
                    0 => {
                        self.erase(r, c, cols);
                        (r + 1..rows).for_each(|i| self.screen[i] = self.blank_row());
                    }
                    1 => {
                        self.erase(r, 0, c + 1);
                        (0..r).for_each(|i| self.screen[i] = self.blank_row());
                    }
                    2 => (0..rows).for_each(|i| self.screen[i] = self.blank_row()),
                    3 => {
                        self.hist_base += self.hist.len();
                        self.hist.clear();
                    }
                    _ => {}
                }
                self.wrap_next = false;
            }
            ([] | [b'?'], 'K') => {
                let (r, c, cols) = (self.r, self.c, self.cols);
                match raw(0) {
                    0 => self.erase(r, c, cols),
                    1 => self.erase(r, 0, c + 1),
                    2 => self.erase(r, 0, cols),
                    _ => {}
                }
                self.wrap_next = false;
            }
            ([], 'X') => self.erase(self.r, self.c, self.c + n),
            ([], '@') => {
                let (r, c, bl, cols) = (self.r, self.c, self.blank(), self.cols);
                let row = self.row(r);
                for _ in 0..n.min(cols - c) {
                    row.cells.pop();
                    row.cells.insert(c, bl);
                }
            }
            ([], 'P') => {
                let (r, c, bl, cols) = (self.r, self.c, self.blank(), self.cols);
                let row = self.row(r);
                for _ in 0..n.min(cols - c) {
                    row.cells.remove(c);
                    row.cells.push(bl);
                }
            }
            ([], 'L' | 'M') if self.r >= self.top && self.r <= self.bot => {
                for _ in 0..n.min(self.bot - self.r + 1) {
                    let b = self.blank_row();
                    if action == 'L' {
                        self.screen.remove(self.bot);
                        self.screen.insert(self.r, b);
                    } else {
                        self.screen.remove(self.r);
                        self.screen.insert(self.bot, b);
                    }
                }
                self.c = 0;
                self.wrap_next = false;
            }
            ([], 'S') => self.scroll_up(n),
            ([], 'T') => self.scroll_down(n),
            ([], 'b') => {
                let c = self.last;
                (0..n.min(self.cols * self.rows)).for_each(|_| self.put_char(c));
            }
            ([], 'g') => match raw(0) {
                0 => {
                    if let Some(t) = self.tabs.get_mut(self.c) {
                        *t = false
                    }
                }
                3 => self.tabs.fill(false),
                _ => {}
            },
            ([], 'm') => self.sgr(params),
            ([], 'r') => {
                let bot = if raw(1) == 0 { self.rows } else { raw(1).min(self.rows) };
                if n < bot {
                    self.top = n - 1;
                    self.bot = bot - 1;
                    self.goto(0, 0);
                }
            }
            ([], 's') => self.save(),
            ([], 'u') => self.restore(),
            ([b'?'], 'h' | 'l') => ps.iter().for_each(|&m| self.mode(m, action == 'h')),
            ([], 'h' | 'l') => {
                for m in &ps {
                    match m {
                        4 => self.insert = action == 'h',
                        20 => self.lnm = action == 'h',
                        _ => {}
                    }
                }
            }
            ([b'?', b'$'], 'p') => {
                let s = format!("\x1b[?{};{}$y", raw(0), self.mode_state(raw(0) as u16));
                self.out.extend(s.bytes());
            }
            ([b'!'], 'p') => {
                self.pen = BLANK;
                self.top = 0;
                self.bot = self.rows - 1;
                self.origin = false;
                self.autowrap = true;
                self.insert = false;
                self.app_cursor = false;
                self.cursor_on = true;
                self.g = [false; 2];
                self.gl = 0;
            }
            ([b' '], 'q') => self.cursor_shape = raw(0) as u16,
            ([], 'n') => match raw(0) {
                5 => self.out.extend(b"\x1b[0n"),
                6 => {
                    let r = if self.origin { self.r - self.top } else { self.r };
                    self.out.extend(format!("\x1b[{};{}R", r + 1, self.c + 1).bytes());
                }
                _ => {}
            },
            ([], 'c') => self.out.extend(b"\x1b[?62;4;22c"), // yes, we do sixel
            ([b'>'], 'c') => self.out.extend(b"\x1b[>1;10;0c"),
            ([b'>'], 'q') => self.out.extend(b"\x1bP>|sixels 0.1\x1b\\"),
            ([b'?'], 'S') => {
                let s = match (raw(0), raw(1)) {
                    (1, 1 | 2 | 4) => "\x1b[?1;0;256S".to_string(),
                    (2, 1 | 4) => format!("\x1b[?2;0;{};{}S", self.cols * self.cw, self.rows * self.ch),
                    (x, _) => format!("\x1b[?{x};3;0S"),
                };
                self.out.extend(s.bytes());
            }
            ([], 't') => {
                let (w, h) = (self.cols * self.cw, self.rows * self.ch);
                let s = match raw(0) {
                    14 => format!("\x1b[4;{h};{w}t"),
                    16 => format!("\x1b[6;{};{}t", self.ch, self.cw),
                    18 => format!("\x1b[8;{};{}t", self.rows, self.cols),
                    _ => return,
                };
                self.out.extend(s.bytes());
            }
            _ => {}
        }
    }
    fn esc_dispatch(&mut self, inter: &[u8], _ign: bool, b: u8) {
        match (inter, b) {
            ([], b'7') => self.save(),
            ([], b'8') => self.restore(),
            ([], b'D') => self.lf(),
            ([], b'E') => {
                self.lf();
                self.c = 0;
            }
            ([], b'M') => {
                self.wrap_next = false;
                if self.r == self.top {
                    self.scroll_down(1)
                } else {
                    self.r = self.r.saturating_sub(1)
                }
            }
            ([], b'H') => {
                if let Some(t) = self.tabs.get_mut(self.c) {
                    *t = true
                }
            }
            ([], b'c') => self.reset(),
            ([], b'=') => self.app_keypad = true,
            ([], b'>') => self.app_keypad = false,
            ([b'('], c) => self.g[0] = c == b'0',
            ([b')'], c) => self.g[1] = c == b'0',
            ([b'#'], b'8') => {
                for r in 0..self.rows {
                    self.row(r).cells.fill(Cell { ch: 'E', ..BLANK });
                }
            }
            _ => {}
        }
    }
}
