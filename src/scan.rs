//! Reading meaning off the screen: numeric columns (for data bars) and text search.
use crate::vt::*;
use std::rc::Rc;

/// "1.5G", "37%", "1,204", "88ms" -> a comparable magnitude. None for dates, versions, words.
pub fn number(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(['+', '-', '$']);
    let cut = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(s.len());
    let (n, unit) = s.split_at(cut);
    if !n.starts_with(|c: char| c.is_ascii_digit()) || (n.len() > 1 && n.starts_with('0') && !n.starts_with("0.")) {
        return None;
    }
    let v: f64 = n.replace(',', "").parse().ok()?;
    let k = match unit {
        "" | "%" | "B" | "s" => 1.0,
        "k" | "K" | "KB" | "kB" | "Ki" | "KiB" => 1024.0,
        "M" | "MB" | "Mi" | "MiB" => 1048576.0,
        "G" | "GB" | "Gi" | "GiB" => 1073741824.0,
        "T" | "TB" | "Ti" | "TiB" => 1099511627776.0,
        "ms" => 1e-3,
        "us" | "µs" => 1e-6,
        "ns" => 1e-9,
        "m" => 60.0,
        _ => return None,
    };
    Some(v * k)
}

/// Find runs of 3+ vertically aligned numbers and return a bar (row, col, length in cells) for each.
pub fn bars(rows: &[Rc<Row>]) -> Vec<(usize, usize, f32)> {
    struct Tok {
        r: usize,
        a: usize,
        b: usize,
        v: f64,
        run: usize,
    }
    let mut toks: Vec<Tok> = vec![];
    let mut heads: Vec<(usize, usize, usize)> = vec![]; // columns of identifiers aren't quantities
    const MONTHS: &str = "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec";
    for (r, row) in rows.iter().enumerate() {
        let mut date = 0; // in "Dec 23 2026", neither number is a quantity
        let n = row.trimmed_len();
        let mut a = 0;
        while a < n {
            let blank = |c: usize| row.cells[c].ch == ' ' || row.cells[c].img != 0;
            if blank(a) {
                a += 1;
                continue;
            }
            let mut b = a;
            while b < n && !blank(b) {
                b += 1;
            }
            let t = row.text(a, b);
            if t.len() == 3 && MONTHS.contains(&t) {
                date = 3; // covers the next two numbers
            }
            if let Some(v) = number(&t) {
                date = i32::max(date - 1, 0);
                if date > 0 {
                    a = b;
                    continue;
                }
                toks.push(Tok { r, a, b, v, run: 0 });
            } else if ["PID", "PPID", "UID", "GID", "TPGID", "PGID", "SID"].contains(&t.as_str()) {
                heads.push((r, a, b));
            }
            a = b;
        }
    }
    let mut runs: Vec<Vec<usize>> = vec![];
    for right in [true, false] {
        let key = |t: &Tok| if right { t.b } else { t.a };
        let mut order: Vec<usize> = (0..toks.len()).collect();
        order.sort_by_key(|&i| (key(&toks[i]), toks[i].r));
        let mut cur: Vec<usize> = vec![];
        for i in order.into_iter().map(Some).chain([None]) {
            let joins = match (i, cur.last()) {
                (Some(i), Some(&l)) => key(&toks[i]) == key(&toks[l]) && toks[i].r == toks[l].r + 1,
                (Some(_), None) => true,
                _ => false,
            };
            if !joins && !cur.is_empty() {
                runs.push(std::mem::take(&mut cur));
            }
            cur.extend(i);
        }
    }
    runs.retain(|r| r.len() >= 3);
    runs.sort_by_key(|r| std::cmp::Reverse(r.len()));
    let mut out = vec![];
    for run in &runs {
        let free: Vec<usize> = run.iter().copied().filter(|&i| toks[i].run == 0).collect();
        if free.len() < 3 {
            continue;
        }
        free.iter().for_each(|&i| toks[i].run = 1);
        let a = free.iter().map(|&i| toks[i].a).min().unwrap();
        let b = free.iter().map(|&i| toks[i].b).max().unwrap();
        let r0 = toks[free[0]].r;
        let max = free.iter().map(|&i| toks[i].v).fold(0.0, f64::max);
        let min = free.iter().map(|&i| toks[i].v).fold(f64::MAX, f64::min);
        if max == min || heads.iter().any(|&(r, ha, hb)| r < r0 && r + 2 >= r0 && ha < b && hb > a) {
            continue;
        }
        for &i in &free {
            let l = (toks[i].v / max) as f32 * (b - a) as f32;
            if l > 0.0 {
                out.push((toks[i].r, a, l));
            }
        }
    }
    out
}

/// Column ranges of every match. Smart case: lowercase queries ignore case.
pub fn find(row: &Row, q: &[char]) -> Vec<(usize, usize)> {
    if q.is_empty() {
        return vec![];
    }
    let fold = !q.iter().any(|c| c.is_uppercase());
    let cs: Vec<(char, usize)> = row
        .cells
        .iter()
        .enumerate()
        .filter(|(_, c)| c.fl & SPACER == 0)
        .map(|(i, c)| (if fold { c.ch.to_lowercase().next().unwrap() } else { c.ch }, i))
        .collect();
    let mut out = vec![];
    let mut i = 0;
    while i + q.len() <= cs.len() {
        if q.iter().zip(&cs[i..]).all(|(a, b)| *a == b.0) {
            let l = cs[i + q.len() - 1].1;
            out.push((cs[i].1, l + if row.cells[l].fl & WIDE != 0 { 2 } else { 1 }));
            i += q.len();
        } else {
            i += 1;
        }
    }
    out
}
