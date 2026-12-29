//! What a selection covers, and what it copies. Images can be cut into, cell by cell, because they have ASCII
//! art to give. Other pictures are atomic: touch any part and you have all of it.
use crate::layout::{Join, Row};
use crate::pics::{Pics, Src};
use std::collections::HashSet;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// First and last cell as (row, column), inclusive, in reading order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sel {
    pub a: (usize, usize),
    pub b: (usize, usize),
    /// Set when the selection is a rectangle cut out of this one image; `a` and `b` are then opposite corners.
    pub block: Option<Spot>,
}
impl Sel {
    pub fn new(a: (usize, usize), b: (usize, usize)) -> Sel {
        Sel { a: a.min(b), b: a.max(b), block: None }
    }
}
/// One placed picture: its first row, column, and picture number.
pub type Spot = (usize, usize, usize);

/// Selected columns of a row's text, end exclusive.
pub fn cols(s: Option<Sel>, r: usize) -> Option<(usize, usize)> {
    let Sel { a, b, block: None } = s? else { return None };
    (r >= a.0 && r <= b.0).then_some((if r == a.0 { a.1 } else { 0 }, if r == b.0 { b.1.saturating_add(1) } else { usize::MAX }))
}

/// Which of a picture's own columns are selected on row `r`, end exclusive. (0, 0) if none.
pub fn part(s: Option<Sel>, spot: Spot, wide: usize, r: usize) -> (usize, usize) {
    let Some(sel) = s else { return (0, 0) };
    let (x, y) = match sel.block {
        Some(b) if b != spot || r < sel.a.0 || r > sel.b.0 => return (0, 0),
        Some(_) => {
            let edge = |c: usize| c.clamp(spot.1, spot.1 + wide - 1);
            (edge(sel.a.1.min(sel.b.1)), edge(sel.a.1.max(sel.b.1)) + 1)
        }
        None => match cols(s, r) {
            Some(c) => c,
            None => return (0, 0),
        },
    };
    let (x, y) = (x.saturating_sub(spot.1), y.saturating_sub(spot.1).min(wide));
    if x < y { (x, y) } else { (0, 0) }
}

pub fn spots(rows: &[Row], pics: &Pics, s: Option<Sel>) -> HashSet<Spot> {
    let mut out = HashSet::new();
    let Some(Sel { a, b, block }) = s else { return out };
    if let Some(b) = block {
        out.insert(b);
        return out;
    }
    for r in a.0..=b.0.min(rows.len().saturating_sub(1)) {
        let (x, y) = cols(s, r).unwrap();
        out.extend(rows[r].pics.iter().filter(|p| p.0 < y && p.0 + pics.all[p.1].cols > x).map(|p| (r - p.2, p.0, p.1)));
    }
    out
}

/// The word (or run of punctuation-free text) around a column.
pub fn word(row: &Row, col: usize) -> (usize, usize) {
    let mut at = 0;
    let mut start = 0;
    let t = row.text();
    for g in t.graphemes(true) {
        let sep = g.trim().is_empty() || "\"'`()[]{}<>|,;│▌".contains(g);
        if sep {
            if at > col {
                return (start, at - 1);
            }
            start = at + g.width();
            if start > col {
                return (col, col);
            }
        }
        at += g.width();
    }
    (start.min(col), at.saturating_sub(1).max(col))
}

/// Draws picture `.0` as text: just the given columns of each of its rows, or all of it.
pub type Draw<'a> = &'a mut dyn FnMut(usize, Option<&[(usize, usize)]>) -> Option<String>;

/// A tall picture: the selected chunk if it's an image only partly covered, else the whole source.
fn tall(pics: &Pics, s: Sel, b: Spot, alone: bool, art: Draw) -> String {
    let (wide, high) = (pics.all[b.2].cols, pics.all[b.2].rows);
    let parts: Vec<_> = (0..high).map(|k| part(Some(s), b, wide, b.0 + k)).collect();
    if parts.iter().any(|p| *p != (0, wide)) {
        if let Some(t) = art(b.2, Some(&parts)) {
            return t;
        }
    }
    source(pics, b.2, alone, art)
}

fn source(pics: &Pics, p: usize, alone: bool, art: Draw) -> String {
    match &pics.all[p].src {
        Src::Mermaid(c) if alone => c.trim_end().into(),
        Src::Mermaid(c) => format!("```mermaid\n{}\n```", c.trim_end()),
        Src::Math(t, _) if alone => t.clone(),
        Src::Math(t, true) => format!("$${t}$$"),
        Src::Math(t, false) => format!("${t}$"),
        Src::Head(t, _) => t.clone(),
        Src::File(f) => {
            // a data: url is the whole file again, so leave it out
            let url = if f.starts_with("data:") { "data:..." } else { f };
            let link = format!("![{}]({url})", pics.alts.get(f).map_or("", |s| s));
            match art(p, None).filter(|_| pics.all[p].rows > 1) {
                Some(a) => format!("{link}\n{a}"),
                None => link,
            }
        }
    }
}

/// The selection as text. Copied sources can hold what the screen never showed, and pasting that into a shell runs it.
pub fn copy(rows: &[Row], pics: &Pics, s: Sel, art: Draw) -> String {
    raw(rows, pics, s, art).chars().filter(|c| matches!(c, '\n' | '\t') || !crate::layout::sneaky(*c)).collect()
}
/// Wrapped lines rejoined, decoration dropped, pictures as their source.
fn raw(rows: &[Row], pics: &Pics, s: Sel, art: Draw) -> String {
    if let Some(b) = s.block {
        return tall(pics, s, b, true, art).trim_matches('\n').to_string();
    }
    let on = spots(rows, pics, Some(s));
    let last = s.b.0.min(rows.len().saturating_sub(1));
    let texty = (s.a.0..=last).any(|r| {
        let (x, y) = cols(Some(s), r).unwrap();
        !rows[r].chrome && !slice(&rows[r], x, y).trim().is_empty()
    });
    let alone = on.len() == 1 && !texty;
    let mut out: Vec<String> = vec![];
    let mut done: HashSet<Spot> = HashSet::new();
    for r in s.a.0..=last {
        let row = &rows[r];
        if row.chrome {
            continue;
        }
        let (x, y) = cols(Some(s), r).unwrap();
        // big pictures own their rows
        let big: Vec<Spot> = row.pics.iter().map(|p| (r - p.2, p.0, p.1)).filter(|p| on.contains(p) && pics.all[p.2].rows > 1).collect();
        if !big.is_empty() {
            for b in big {
                if done.insert(b) {
                    out.push(tall(pics, s, b, alone, art));
                }
            }
            continue;
        }
        let joined = row.join != Join::No && r > s.a.0 && !out.is_empty();
        let x = if joined || row.code { x.max(row.lead) } else { x };
        // splice inline pictures' source into the gaps they occupy
        let mut t = String::new();
        let mut at = x;
        let mut inline: Vec<Spot> = row.pics.iter().map(|p| (r, p.0, p.1)).filter(|p| on.contains(p)).collect();
        inline.sort_by_key(|p| p.1);
        for p in inline {
            t += &slice(row, at, p.1);
            t += &source(pics, p.2, alone, art);
            at = p.1 + pics.all[p.2].cols;
        }
        t += &slice(row, at, y);
        let mut t = t.trim_end().to_string();
        if !joined && !row.code {
            t = t.replace('▌', ">");
        }
        if joined {
            let l = out.last_mut().unwrap();
            if row.join == Join::Space {
                l.push(' ');
            }
            *l += &t;
        } else {
            out.push(t);
        }
    }
    let t = out.join("\n");
    t.trim_matches('\n').to_string()
}

fn slice(row: &Row, x: usize, y: usize) -> String {
    let mut at = 0;
    let mut out = String::new();
    for g in row.text().graphemes(true) {
        if at >= x && at < y {
            out += g;
        }
        at += g.width();
    }
    out
}
