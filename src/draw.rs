//! Fonts and painting rows of cells onto a canvas.
use crate::sixel::{mix, Canvas};
use crate::vt::*;
use std::collections::HashMap;
use std::process::Command;
use std::rc::Rc;

pub fn resolve(c: Col, def: u32, th: &[u32; 18]) -> u32 {
    match c {
        Col::Def => def,
        Col::Idx(i @ 0..=15) => th[i as usize],
        Col::Idx(i @ 16..=231) => {
            let i = i as u32 - 16;
            let f = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            f(i / 36) << 16 | f(i / 6 % 6) << 8 | f(i % 6)
        }
        Col::Idx(i) => (8 + (i as u32 - 232) * 10) * 0x010101,
        Col::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Metrics {
    pub px: f32,
    pub cw: i32,
    pub ch: i32,
    pub base: i32,
}
impl Metrics {
    pub fn twice(self) -> Metrics {
        Metrics { px: self.px * 2.0, cw: self.cw * 2, ch: self.ch * 2, base: self.base * 2 }
    }
}

struct Glyph {
    x: i32,
    y: i32, // top, relative to cell top
    w: i32,
    h: i32,
    mask: Vec<u8>,
    color: Vec<u32>, // ARGB, for emoji
}

pub struct Fonts {
    main: Vec<fontdue::Font>, // regular, bold, italic, bold italic
    extra: Vec<fontdue::Font>,
    loaded: HashMap<String, usize>,
    by_char: HashMap<char, Option<usize>>,
    emoji: Option<Vec<u8>>,
    cache: HashMap<(char, u8, u32, bool), Rc<Glyph>>,
}

fn fc_match(pat: &str) -> Option<String> {
    let o = Command::new("fc-match").args(["-f", "%{file}", pat]).output().ok()?;
    let s = String::from_utf8(o.stdout).ok()?;
    (!s.is_empty()).then_some(s)
}
fn load(path: &str, index: u32) -> Option<fontdue::Font> {
    fontdue::Font::from_bytes(std::fs::read(path).ok()?, fontdue::FontSettings { collection_index: index, ..Default::default() }).ok()
}
/// Macs have no fontconfig. Menlo.ttc holds regular, bold, italic and bold italic, in that order.
const MAC_MONO: [&str; 4] = ["/System/Library/Fonts/Menlo.ttc", "/System/Library/Fonts/SFNSMono.ttf", "/System/Library/Fonts/Supplemental/Courier New.ttf", "/Library/Fonts/Courier New.ttf"];
const MAC_EMOJI: &str = "/System/Library/Fonts/Apple Color Emoji.ttc";

impl Fonts {
    pub fn new(family: &str) -> Result<Fonts, String> {
        let mut main = vec![];
        for st in ["", ":bold", ":italic", ":bold:italic"] {
            let Some(p) = fc_match(&format!("{family}{st}")) else {
                let f = MAC_MONO.iter().find_map(|p| load(p, main.len() as u32).or_else(|| load(p, 0)));
                main.push(f.ok_or("no monospace font found (is fontconfig installed?)")?);
                continue;
            };
            match load(&p, 0) {
                Some(f) => main.push(f),
                None if !main.is_empty() => main.push(main[0].clone()),
                None => return Err(format!("can't load font {p}")),
            }
        }
        let emoji = fc_match("emoji").or_else(|| Some(MAC_EMOJI.into())).and_then(|p| std::fs::read(p).ok());
        Ok(Fonts { main, extra: vec![], loaded: HashMap::new(), by_char: HashMap::new(), emoji, cache: HashMap::new() })
    }
    pub fn metrics(&self, px: f32) -> Metrics {
        let l = self.main[0].horizontal_line_metrics(px).unwrap();
        let cw = self.main[0].metrics('M', px).advance_width.round().max(1.0) as i32;
        let ch = (l.ascent - l.descent + l.line_gap).round().max(2.0) as i32;
        Metrics { px, cw, ch, base: (l.ascent + l.line_gap / 2.0).round() as i32 }
    }
    /// Largest size whose cell fits in the given height.
    pub fn fit(&self, h: i32) -> f32 {
        (8..400).map(|q| q as f32 / 2.0).take_while(|&p| self.metrics(p).ch <= h).last().unwrap_or(4.0)
    }
    fn fallback(&mut self, ch: char) -> Option<usize> {
        if let Some(r) = self.by_char.get(&ch) {
            return *r;
        }
        let mut found = None;
        for pat in [format!("DejaVu Sans Mono:charset={:x}", ch as u32), format!(":charset={:x}", ch as u32)] {
            let Some(p) = fc_match(&pat) else { continue };
            let i = match self.loaded.get(&p) {
                Some(&i) => i,
                None => {
                    let Some(f) = load(&p, 0) else { continue };
                    self.extra.push(f);
                    self.loaded.insert(p, self.extra.len() - 1);
                    self.extra.len() - 1
                }
            };
            if self.extra[i].lookup_glyph_index(ch) != 0 {
                found = Some(i);
                break;
            }
        }
        self.by_char.insert(ch, found);
        found
    }
    fn emoji(&self, ch: char, m: Metrics) -> Option<Glyph> {
        let face = ttf_parser::Face::parse(self.emoji.as_ref()?, 0).ok()?;
        let img = face.glyph_raster_image(face.glyph_index(ch)?, 128)?;
        let mut dec = png::Decoder::new(img.data);
        dec.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
        let mut r = dec.read_info().ok()?;
        let mut buf = vec![0; r.output_buffer_size()];
        let info = r.next_frame(&mut buf).ok()?;
        if info.color_type != png::ColorType::Rgba {
            return None;
        }
        let (sw, sh) = (info.width as usize, info.height as usize);
        let k = (m.cw as f32 * 2.0 / sw as f32).min(m.ch as f32 / sh as f32);
        let (w, h) = (((sw as f32 * k) as usize).max(1), ((sh as f32 * k) as usize).max(1));
        let mut color = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (x0, x1) = (x * sw / w, ((x + 1) * sw / w).max(x * sw / w + 1));
                let (y0, y1) = (y * sh / h, ((y + 1) * sh / h).max(y * sh / h + 1));
                let mut s = [0u32; 4];
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let p = &buf[(yy * sw + xx) * 4..][..4];
                        let a = p[3] as u32;
                        (0..3).for_each(|c| s[c] += p[c] as u32 * a);
                        s[3] += a;
                    }
                }
                let n = ((x1 - x0) * (y1 - y0)) as u32;
                let a = s[3].max(1);
                color.push((s[3] / n) << 24 | (s[0] / a) << 16 | (s[1] / a) << 8 | (s[2] / a));
            }
        }
        Some(Glyph {
            x: (m.cw * 2 - w as i32) / 2, y: (m.ch - h as i32) / 2, w: w as i32, h: h as i32, mask: vec![], color,
        })
    }
    fn glyph(&mut self, ch: char, style: u8, m: Metrics, wide: bool) -> Rc<Glyph> {
        let key = (ch, style, (m.px * 4.0) as u32, wide);
        if let Some(g) = self.cache.get(&key) {
            return g.clone();
        }
        if self.cache.len() > 20_000 {
            self.cache.clear();
        }
        let g = Rc::new(self.make(ch, style, m, wide));
        self.cache.insert(key, g.clone());
        g
    }
    fn make(&mut self, ch: char, style: u8, m: Metrics, wide: bool) -> Glyph {
        if let Some(mask) = builtin(ch, m.cw, m.ch) {
            return Glyph { x: 0, y: 0, w: m.cw, h: m.ch, mask, color: vec![] };
        }
        if wide {
            if let Some(g) = self.emoji(ch, m) {
                return g;
            }
        }
        let mut fi = style as usize;
        if self.main[fi].lookup_glyph_index(ch) == 0 {
            fi = 0;
        }
        let ex = if self.main[fi].lookup_glyph_index(ch) == 0 { self.fallback(ch) } else { None };
        let font = ex.map_or(&self.main[fi], |i| &self.extra[i]);
        let cells = if wide { 2.0 } else { 1.0 } * m.cw as f32;
        let mut px = m.px;
        let mut met = font.metrics(ch, px);
        if ex.is_some() && met.advance_width > cells * 1.05 {
            px *= cells / met.advance_width;
            met = font.metrics(ch, px);
        }
        let (met, cov) = font.rasterize(ch, if met.width == 0 { m.px } else { px });
        // Eight levels of antialiasing: looks the same, and makes the sixel stream far smaller.
        let mask = cov.iter().map(|&c| ((c as u32 * 7 + 127) / 255 * 255 / 7) as u8).collect();
        let pad = if ex.is_some() { ((cells - met.advance_width) / 2.0).max(0.0) as i32 } else { 0 };
        Glyph {
            x: met.xmin + pad,
            y: m.base - met.height as i32 - met.ymin,
            w: met.width as i32,
            h: met.height as i32,
            mask,
            color: vec![],
        }
    }
    fn blit(&mut self, cv: &mut Canvas, ch: char, style: u8, m: Metrics, wide: bool, x: i32, y: i32, fg: u32) {
        let g = self.glyph(ch, style, m, wide);
        let (gx, gy) = (x + g.x, y + g.y);
        let (x0, x1) = ((-gx).max(0), (cv.w as i32 - gx).min(g.w));
        for yy in (-gy).max(0)..(cv.h as i32 - gy).min(g.h) {
            for xx in x0..x1 {
                let i = (yy * g.w + xx) as usize;
                let (a, c) = if g.color.is_empty() { (g.mask[i] as u32, fg) } else { (g.color[i] >> 24, g.color[i] & 0xffffff) };
                if a > 0 {
                    let p = &mut cv.px[(gy + yy) as usize * cv.w + (gx + xx) as usize];
                    *p = mix(*p, c, a + (a >> 7));
                }
            }
        }
    }
    pub fn text(&mut self, cv: &mut Canvas, s: &str, m: Metrics, x: i32, y: i32, fg: u32) -> i32 {
        let mut x = x;
        for ch in s.chars() {
            if ch != ' ' {
                self.blit(cv, ch, 0, m, false, x, y, fg);
            }
            x += m.cw;
        }
        x
    }
}

/// Box drawing, blocks, braille and powerline, drawn by hand so they always tile seamlessly.
fn builtin(ch: char, w: i32, h: i32) -> Option<Vec<u8>> {
    // weights of the arms: up right down left; 1 light, 2 heavy, 3 double
    const BOX: &str = "0101020210102020010102021010202001010202101020200110021001200220\
0011001200210022110012002100220010011002200120021110121021101120\
2120221012202220101110122011102120212012102220220111011202110212\
0121012202210222110111021201120221012102220122021111111212111212\
2111112121212112221111221221221212222122222122220101020210102020\
0303303003100130033000130031003313003100330010033001300313103130\
3330101330313033031301310333130331013303131331313333011000111001\
1100000000000000000110000100001000022000020000200201102001022010";
    let c = ch as u32;
    let (wu, hu) = (w as usize, h as usize);
    let mut m = vec![0u8; wu * hu];
    let mut rect = |x0: i32, y0: i32, x1: i32, y1: i32, v: u8| {
        for y in y0.max(0)..y1.min(h) {
            for x in x0.max(0)..x1.min(w) {
                m[(y * w + x) as usize] = v;
            }
        }
    };
    let t = (h / 14).max(1);
    match c {
        0x2571..=0x2573 => return None,
        0x256d..=0x2570 => {
            // rounded corners
            let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
            let r = cx.min(cy);
            let (sx, sy) = match c {
                0x256d => (1.0, 1.0),
                0x256e => (-1.0, 1.0),
                0x256f => (-1.0, -1.0),
                _ => (1.0, -1.0),
            };
            // match the pixel positions the straight lines use
            let lx = (w - t) as f32 / 2.0;
            let (cx, cy) = (lx.floor() + t as f32 / 2.0, ((h - t) / 2) as f32 + t as f32 / 2.0);
            for y in 0..h {
                for x in 0..w {
                    let dx = (x as f32 + 0.5 - cx) * sx;
                    let dy = (y as f32 + 0.5 - cy) * sy;
                    let d = if dx > r {
                        dy.abs()
                    } else if dy > r {
                        dx.abs()
                    } else {
                        ((dx - r).hypot(dy - r) - r).abs()
                    };
                    let on = dx > -(t as f32) && dy > -(t as f32);
                    let a = if on { (t as f32 / 2.0 + 0.5 - d).clamp(0.0, 1.0) } else { 0.0 };
                    m[(y * w + x) as usize] = ((a * 7.0).round() * 255.0 / 7.0) as u8;
                }
            }
        }
        0x2500..=0x257f => {
            let i = (c - 0x2500) as usize * 4;
            let arm: Vec<i32> = BOX.as_bytes()[i..i + 4].iter().map(|b| (b - b'0') as i32).collect();
            let gap = t.max((w / 6).max(1));
            let vert_d = arm[0] == 3 || arm[2] == 3;
            let horz_d = arm[1] == 3 || arm[3] == 3;
            for (k, &a) in arm.iter().enumerate() {
                if a == 0 {
                    continue;
                }
                let th = if a == 2 { t * 2 + t % 2 } else { t };
                let offs: &[i32] = if a == 3 { &[-1, 1] } else { &[0] };
                // reach past the centre far enough to meet the crossing arms
                let over = if k % 2 == 0 { if horz_d { gap } else { 0 } } else if vert_d { gap } else { 0 };
                for o in offs {
                    let x = (w - th) / 2 + o * gap;
                    let y = (h - th) / 2 + o * gap;
                    let (mx, my) = ((w - t) / 2, (h - t) / 2);
                    match k {
                        0 => rect(x, 0, x + th, my + t + over, 255),
                        1 => rect(mx - over, y, w, y + th, 255),
                        2 => rect(x, my - over, x + th, h, 255),
                        _ => rect(0, y, mx + t + over, y + th, 255),
                    }
                }
            }
            if vert_d && horz_d {
                let (mx, my) = ((w - t) / 2, (h - t) / 2);
                rect(mx - gap + t, my - gap + t, mx + gap, my + gap, 0);
            }
            let dashes = match c {
                0x2504..=0x2507 => 3,
                0x2508..=0x250b => 4,
                0x254c..=0x254f => 2,
                _ => 0,
            };
            if dashes > 0 {
                let horiz = arm[1] > 0;
                let n = if horiz { w } else { h };
                for d in 1..=dashes {
                    let e = d * n / dashes;
                    let g = (n / dashes / 3).max(1);
                    if horiz { rect(e - g, 0, e, h, 0) } else { rect(0, e - g, w, e, 0) }
                }
            }
        }
        0x2580 => rect(0, 0, w, h / 2, 255),
        0x2581..=0x2588 => rect(0, h - (h * (c as i32 - 0x2580) + 4) / 8, w, h, 255),
        0x2589..=0x258f => rect(0, 0, (w * (0x2590 - c as i32) + 4) / 8, h, 255),
        0x2590 => rect(w / 2, 0, w, h, 255),
        0x2591..=0x2593 => rect(0, 0, w, h, 64 * (c - 0x2590) as u8),
        0x2594 => rect(0, 0, w, (h + 4) / 8, 255),
        0x2595 => rect(w - (w + 4) / 8, 0, w, h, 255),
        0x2596..=0x259f => {
            // bits: upper-left 1, upper-right 2, lower-left 4, lower-right 8
            let q = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][(c - 0x2596) as usize];
            for (b, x, y) in [(1, 0, 0), (2, 1, 0), (4, 0, 1), (8, 1, 1)] {
                if q & b != 0 {
                    let (x0, x1) = if x == 0 { (0, w / 2) } else { (w / 2, w) };
                    let (y0, y1) = if y == 0 { (0, h / 2) } else { (h / 2, h) };
                    rect(x0, y0, x1, y1, 255);
                }
            }
        }
        0x2800..=0x28ff => {
            let d = (w / 4).max(1);
            for (b, x, y) in [(0, 0, 0), (1, 0, 1), (2, 0, 2), (3, 1, 0), (4, 1, 1), (5, 1, 2), (6, 0, 3), (7, 1, 3)] {
                if c >> b & 1 == 1 {
                    let (px, py) = (w * (2 * x + 1) / 4 - d / 2, h * (2 * y + 1) / 8 - d / 2);
                    rect(px, py, px + d, py + d, 255);
                }
            }
        }
        0xe0b0 | 0xe0b2 => {
            for y in 0..h {
                let e = (1.0 - ((2 * y + 1 - h) as f32 / h as f32).abs()) * w as f32;
                for x in 0..w {
                    let xx = if c == 0xe0b0 { x } else { w - 1 - x };
                    m[(y * w + x) as usize] = ((e - xx as f32).clamp(0.0, 1.0) * 255.0) as u8;
                }
            }
        }
        _ => return None,
    }
    Some(m)
}

/// Everything needed to paint a stack of rows.
#[derive(Default)]
pub struct View {
    pub rows: Vec<Rc<Row>>,
    pub oy: i32,
    pub cursor: Option<(usize, usize, u16)>, // row, col, shape (99 = hollow)
    pub sel: Vec<(usize, usize, usize)>,
    pub hits: Vec<(usize, usize, usize)>,
    pub bars: Vec<(usize, usize, f32)>, // row, start col, length in cells
    pub heat: Vec<(usize, usize, u8)>,  // row, col, 1..=6
}

pub struct Accent {
    pub sel: u32,
    pub hit: u32,
    pub bar: u32,
    pub heat: u32,
}

pub fn draw(
    cv: &mut Canvas, f: &mut Fonts, v: &View, m: Metrics, ox: i32, oy: i32, th: &[u32; 18],
    imgs: &std::collections::BTreeMap<u32, Image>,
) {
    let (dfg, dbg) = (th[16], th[17]);
    let ac = Accent { sel: mix(dbg, dfg, 70), hit: th[3], bar: mix(dbg, th[4], 120), heat: th[3] };
    let oy = oy + v.oy;
    let vis = |r: usize| {
        let y = oy + r as i32 * m.ch;
        (y > -m.ch && y < cv_h(cv)).then_some(y)
    };
    fn cv_h(c: &Canvas) -> i32 {
        c.h as i32
    }
    let ys: Vec<Option<i32>> = (0..v.rows.len()).map(vis).collect();
    let colors = |c: &Cell| {
        let mut fg = c.fg;
        if let (Col::Idx(i @ 0..=7), true) = (fg, c.fl & BOLD != 0) {
            fg = Col::Idx(i + 8);
        }
        let (mut fg, mut bg) = (resolve(fg, dfg, th), resolve(c.bg, dbg, th));
        if c.fl & REV != 0 {
            std::mem::swap(&mut fg, &mut bg);
        }
        if c.fl & DIM != 0 {
            fg = mix(fg, bg, 110);
        }
        if c.fl & HIDE != 0 {
            fg = bg;
        }
        (fg, bg)
    };
    for (row, y) in v.rows.iter().zip(&ys) {
        let Some(y) = *y else { continue };
        let mut i = 0;
        while i < row.cells.len() {
            let bg = colors(&row.cells[i]).1;
            let mut j = i + 1;
            while j < row.cells.len() && colors(&row.cells[j]).1 == bg {
                j += 1;
            }
            if bg != dbg {
                cv.rect(ox + i as i32 * m.cw, y, (j - i) as i32 * m.cw, m.ch, bg);
            }
            i = j;
        }
    }
    let y_of = |r: usize| ys.get(r).copied().flatten();
    for &(r, c, n) in &v.bars {
        if let Some(y) = y_of(r) {
            cv.rect(ox + c as i32 * m.cw, y + 1, ((n * m.cw as f32) as i32).max(1), m.ch - 2, ac.bar);
        }
    }
    for &(r, c, a) in &v.heat {
        if let Some(y) = y_of(r) {
            cv.blend_rect(ox + c as i32 * m.cw, y, m.cw, m.ch, ac.heat, a as u32 * 24);
        }
    }
    for (list, col, a) in [(&v.sel, ac.sel, 256), (&v.hits, ac.hit, 150)] {
        for &(r, c0, c1) in list {
            if let Some(y) = y_of(r) {
                cv.blend_rect(ox + c0 as i32 * m.cw, y, (c1 - c0) as i32 * m.cw, m.ch, col, a);
            }
        }
    }
    for (r, (row, y)) in v.rows.iter().zip(&ys).enumerate() {
        let Some(y) = *y else { continue };
        for (c, cell) in row.cells.iter().enumerate() {
            let x = ox + c as i32 * m.cw;
            if x >= cv.w as i32 {
                break;
            }
            if x < -2 * m.cw || cell.fl & SPACER != 0 {
                continue;
            }
            if cell.img != 0 {
                if let Some(im) = imgs.get(&cell.img) {
                    tile(cv, im, cell, m, x, y);
                    if v.sel.iter().any(|s| s.0 == r && c >= s.1 && c < s.2) {
                        cv.blend_rect(x, y, m.cw, m.ch, th[4], 80); // or a selected picture looks unselected
                    }
                }
                continue;
            }
            let (mut fg, bg) = colors(cell);
            let w = if cell.fl & WIDE != 0 { 2 } else { 1 };
            if let Some((cr, cc, 0..=2)) = v.cursor {
                if (cr, cc) == (r, c) {
                    cv.rect(x, y, m.cw * w, m.ch, dfg);
                    fg = if bg == dfg { dbg } else { bg };
                }
            }
            let st = (cell.fl & BOLD != 0) as u8 | ((cell.fl & ITALIC != 0) as u8) << 1;
            if cell.ch != ' ' {
                f.blit(cv, cell.ch, st, m, w == 2, x, y, fg);
            }
            if cell.mark != '\0' {
                f.blit(cv, cell.mark, st, m, false, x, y, fg);
            }
            let t = (m.ch / 14).max(1);
            if cell.fl & UNDER != 0 {
                let uc = resolve(cell.ul, fg, th);
                let uy = (y + m.base + t + 1).min(y + m.ch - t);
                if cell.fl & CURLY != 0 {
                    for i in 0..m.cw * w {
                        let s = ((x + i) as f32 * std::f32::consts::TAU / m.cw as f32).sin();
                        cv.rect(x + i, (uy as f32 + s * t as f32) as i32, 1, t, uc);
                    }
                } else {
                    cv.rect(x, uy, m.cw * w, t, uc);
                }
            }
            if cell.fl & STRIKE != 0 {
                cv.rect(x, y + m.ch / 2, m.cw * w, t, fg);
            }
        }
    }
    if let Some((r, c, shape)) = v.cursor {
        if let Some(y) = y_of(r) {
            let x = ox + c as i32 * m.cw;
            let beyond = c >= v.rows[r].cells.len();
            let t = (m.ch / 10).max(2);
            match shape {
                3 | 4 => cv.rect(x, y + m.ch - t, m.cw, t, dfg),
                5 | 6 => cv.rect(x, y, t, m.ch, dfg),
                99 => {
                    cv.rect(x, y, m.cw, 1, dfg);
                    cv.rect(x, y + m.ch - 1, m.cw, 1, dfg);
                    cv.rect(x, y, 1, m.ch, dfg);
                    cv.rect(x + m.cw - 1, y, 1, m.ch, dfg);
                }
                _ if beyond => cv.rect(x, y, m.cw, m.ch, dfg),
                _ => {}
            }
        }
    }
}

fn tile(cv: &mut Canvas, im: &Image, c: &Cell, m: Metrics, x: i32, y: i32) {
    let (sx0, sy0) = (c.tc as usize * im.cw, c.tr as usize * im.ch);
    for yy in 0..m.ch {
        let (dy, sy) = (y + yy, sy0 + yy as usize * im.ch / m.ch as usize);
        if dy < 0 || dy >= cv.h as i32 || sy >= im.h {
            continue;
        }
        for xx in 0..m.cw {
            let (dx, sx) = (x + xx, sx0 + xx as usize * im.cw / m.cw as usize);
            if dx < 0 || dx >= cv.w as i32 || sx >= im.w {
                continue;
            }
            let p = im.px[sy * im.w + sx];
            if p >> 24 != 0 {
                cv.px[dy as usize * cv.w + dx as usize] = p & 0xffffff;
            }
        }
    }
}

/// Bilinear scaled copy of `src` into a destination rect, faded toward `fade`.
pub fn blit_scaled(cv: &mut Canvas, src: &Canvas, dx: f32, dy: f32, scale: f32, fade: u32, a: u32) {
    let (x0, x1) = (dx.max(0.0) as usize, ((dx + src.w as f32 * scale) as i32).clamp(0, cv.w as i32) as usize);
    let (y0, y1) = (dy.max(0.0) as usize, ((dy + src.h as f32 * scale) as i32).clamp(0, cv.h as i32) as usize);
    let inv = 65536.0 / scale;
    let w = cv.w;
    // rows are independent, so spread them over cores
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(12);
    if y1 <= y0 || x1 <= x0 {
        return;
    }
    let per = (y1 - y0).div_ceil(n);
    std::thread::scope(|s| {
        for (k, part) in cv.px[y0 * w..y1 * w].chunks_mut(per * w).enumerate() {
            s.spawn(move || {
                for (j, row) in part.chunks_mut(w).enumerate() {
                    let sy = (((y0 + k * per + j) as f32 - dy) * inv).max(0.0) as usize;
                    let (iy, fy) = ((sy >> 16).min(src.h - 1), (sy >> 8 & 255) as u32);
                    let iy2 = (iy + 1).min(src.h - 1);
                    for (x, p) in row.iter_mut().enumerate().take(x1).skip(x0) {
                        let sx = ((x as f32 - dx) * inv).max(0.0) as usize;
                        let (ix, fx) = ((sx >> 16).min(src.w - 1), (sx >> 8 & 255) as u32);
                        let ix2 = (ix + 1).min(src.w - 1);
                        let t = mix(src.px[iy * src.w + ix], src.px[iy * src.w + ix2], fx);
                        let b = mix(src.px[iy2 * src.w + ix], src.px[iy2 * src.w + ix2], fx);
                        let c = mix(mix(t, b, fy), fade, a);
                        *p = c & 0xfcfcfc | c >> 6 & 0x030303; // slightly coarser: fewer colours to send
                    }
                }
            });
        }
    });
}
