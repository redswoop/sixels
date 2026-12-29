//! Pictures as ASCII. Each cell gets the character whose actual shape, in a real monospace font, looks most like
//! that patch of the picture, so edges come out as / | _ and not just as shades of grey.
use sixels::draw::Fonts;
use sixels::sixel::{mix, Canvas};

const GW: usize = 4;
const GH: usize = 8;
const N: usize = GW * GH;

pub struct Art {
    /// character and colour, row by row
    pub rows: Vec<Vec<(char, u32)>>,
}
impl Art {
    pub fn text(&self) -> String {
        let l: Vec<String> = self.rows.iter().map(|r| r.iter().map(|c| c.0).collect::<String>().trim_end().to_string()).collect();
        l.join("\n").trim_end().to_string()
    }
    /// The chunk as arguments for `printf %b`, one per line, in colour if asked.
    fn quoted(&self, parts: &[(usize, usize)], colour: bool) -> String {
        let left = parts.iter().filter(|p| p.0 < p.1).map(|p| p.0).min().unwrap_or(0);
        let mut out = String::new();
        for (r, p) in self.rows.iter().zip(parts).filter(|(_, p)| p.0 < p.1) {
            out += " '";
            out += &" ".repeat(p.0 - left);
            let mut was = None;
            for &(c, col) in &r[p.0..p.1] {
                let col = col & 0xe0e0e0 | 0x101010; // fewer colours, longer runs
                if colour && c != ' ' && was != Some(col) {
                    out += &format!("\\0033[38;2;{};{};{}m", col >> 16, col >> 8 & 255, col & 255);
                    was = Some(col);
                }
                match c {
                    '\'' => out += "'\\''",
                    '\\' => out += "\\\\",
                    c => out.push(c),
                }
            }
            out += if colour { "\\0033[0m'" } else { "'" };
        }
        out
    }
    /// Only the given columns of each row, still lined up with each other.
    pub fn chunk(&self, parts: &[(usize, usize)]) -> String {
        let on = |p: &&(usize, usize)| p.0 < p.1;
        let left = parts.iter().filter(on).map(|p| p.0).min().unwrap_or(0);
        let l: Vec<String> = self.rows.iter().zip(parts).filter(|(_, p)| on(p)).map(|(r, p)| {
            let t: String = r[p.0..p.1].iter().map(|c| c.0).collect();
            format!("{}{t}", " ".repeat(p.0 - left)).trim_end().to_string()
        }).collect();
        l.join("\n")
    }
}

/// A shell script that draws the chunk, or plays it if it moves. Plain text on purpose: whoever is handed it can read it.
pub fn script(frames: &[(std::rc::Rc<Art>, u64)], parts: &[(usize, usize)], name: &str, most: usize) -> String {
    // the name comes from the document, so it must not be able to end the comment
    let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || " ._-".contains(*c)).take(60).collect();
    let high = parts.iter().filter(|p| p.0 < p.1).count();
    let make = |colour: bool, step: usize| {
        let mut s = format!("#!/bin/sh\n# {name}, as ASCII, by mdsix. {}\n", if frames.len() > 1 { "Ctrl-C stops it." } else { "" });
        if frames.len() == 1 {
            return s + "printf '%b\\n'" + &frames[0].0.quoted(parts, colour) + "\n";
        }
        s += "(trap 'printf \"\\033[0m\\033[?25h\"; exit 0' INT TERM\nprintf '\\033[?25l'\n";
        s += &format!("f() {{ t=$1; shift; printf '%b\\n' \"$@\"; sleep \"$t\"; printf '\\033[{high}A'; }}\nwhile :; do\n");
        for c in frames.chunks(step) {
            let ms: u64 = c.iter().map(|f| f.1).sum();
            s += &format!("f {}.{:03}{}\n", ms / 1000, ms % 1000, c[0].0.quoted(parts, colour));
        }
        s + "done)\n"
    };
    for (colour, step) in [(true, 1), (true, 2), (true, 3), (false, 1), (false, 2), (false, 4), (false, 8)] {
        let s = make(colour, step);
        if s.len() <= most {
            return s;
        }
    }
    make(false, frames.len().div_ceil(8).max(1))
}

/// Average an image's cells down to GW x GH samples each.
fn sample(w: usize, h: usize, cw: usize, ch: usize, at: impl Fn(usize) -> f32) -> Vec<[f32; N]> {
    let (cols, rows) = (w / cw, h / ch);
    let mut out = vec![[0.0; N]; cols * rows];
    let mut n = vec![[0.0f32; N]; cols * rows];
    for y in 0..rows * ch {
        for x in 0..cols * cw {
            let c = y / ch * cols + x / cw;
            let g = (y % ch) * GH / ch * GW + (x % cw) * GW / cw;
            out[c][g] += at(y * w + x);
            n[c][g] += 1.0;
        }
    }
    for (o, n) in out.iter_mut().zip(&n) {
        o.iter_mut().zip(n).for_each(|(o, n)| *o /= n.max(1.0));
    }
    out
}

pub struct Artist {
    glyphs: Vec<(char, [f32; N])>,
}
impl Artist {
    pub fn new() -> Option<Artist> {
        let mut f = Fonts::new("monospace").ok()?;
        let m = f.metrics(32.0);
        let (cw, ch) = (m.cw as usize, m.ch as usize);
        let mut glyphs: Vec<(char, [f32; N])> = (' '..='~')
            .map(|c| {
                let mut cv = Canvas::new(cw, ch, 0);
                f.text(&mut cv, &c.to_string(), m, 0, 0, 0xffffff);
                (c, sample(cw, ch, cw, ch, |i| (cv.px[i] & 255) as f32 / 255.0)[0])
            })
            .collect();
        // even '@' is mostly holes: call the densest glyph full brightness
        let max = glyphs.iter().map(|g| g.1.iter().sum::<f32>() / N as f32).fold(0.01, f32::max);
        glyphs.iter_mut().for_each(|g| g.1.iter_mut().for_each(|v| *v /= max));
        Some(Artist { glyphs })
    }

    /// `px` is whole cells. On a dark background light areas get the ink; on a light one, dark areas do.
    pub fn draw(&self, px: &[u32], w: usize, cw: usize, ch: usize, fg: u32, bg: u32) -> Art {
        let h = px.len() / w;
        let lum = |p: u32| ((p >> 16 & 255) as f32 * 0.3 + (p >> 8 & 255) as f32 * 0.59 + (p & 255) as f32 * 0.11) / 255.0;
        let dark = lum(bg) < lum(fg);
        let mut cells = sample(w, h, cw, ch, |i| if dark { lum(px[i]) } else { 1.0 - lum(px[i]) });
        // stretch to the full range, ignoring the odd extreme pixel
        let mut all: Vec<f32> = cells.iter().flatten().copied().collect();
        all.sort_unstable_by(f32::total_cmp);
        let q = |f: f32| all[((all.len() - 1) as f32 * f) as usize];
        let (lo, hi) = (q(0.02), q(0.985));
        let k = 1.0 / (hi - lo).max(0.08);
        cells.iter_mut().flatten().for_each(|v| *v = ((*v - lo) * k).clamp(0.0, 1.0).powf(1.15));
        let cols = w / cw;
        let rows = cells
            .chunks(cols)
            .enumerate()
            .map(|(r, line)| {
                line.iter()
                    .enumerate()
                    .map(|(c, t)| {
                        let mean = t.iter().sum::<f32>() / N as f32;
                        let quiet = t.iter().all(|v| *v < 0.16); // leave near-black empty, not full of ticks
                        let norm = |v: &[f32; N], m: f32| v.iter().map(|x| (x - m).powi(2)).sum::<f32>().sqrt();
                        let tn = norm(t, mean);
                        // flat patches are matched on brightness; the more structure there is, the more shape counts
                        let edge = (4.0 * tn / (N as f32).sqrt()).min(1.2);
                        let score = |g: &[f32; N]| {
                            let gm = g.iter().sum::<f32>() / N as f32;
                            let dot: f32 = g.iter().zip(t).map(|(g, t)| (g - gm) * (t - mean)).sum();
                            let like = dot / (norm(g, gm) * tn).max(1e-4);
                            (gm - mean).powi(2) + edge * (1.0 - like) * 0.5
                        };
                        let best = self.glyphs.iter().min_by(|a, b| score(&a.1).total_cmp(&score(&b.1)));
                        let mut s = [0u32; 3];
                        for y in 0..ch {
                            for x in 0..cw {
                                let p = px[(r * ch + y) * w + c * cw + x];
                                (0..3).for_each(|i| s[i] += p >> (16 - 8 * i) & 255);
                            }
                        }
                        let col = s.iter().fold(0, |a, v| a << 8 | v / (cw * ch) as u32);
                        // the ink covers little of the cell, so lift it toward the foreground to compensate
                        (best.filter(|_| !quiet).map_or(' ', |g| g.0), mix(col, fg, 130))
                    })
                    .collect()
            })
            .collect();
        Art { rows }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scripts_run() {
        let nasty = r#"'\\ "$(touch /tmp/no)`%s!~"#;
        let a = std::rc::Rc::new(Art { rows: vec![nasty.chars().map(|c| (c, 0xff8800)).collect(); 2] });
        let parts = [(0, nasty.len()); 2];
        let run = |s: &str, t: &str| {
            let o = std::process::Command::new("sh").args(["-c", &format!("( {s} ) & p=$!; sleep {t}; kill $p 2>/dev/null; wait $p 2>/dev/null; true")]).output().unwrap();
            String::from_utf8(o.stdout).unwrap()
        };
        assert_eq!(run(&script(&[(a.clone(), 0)], &parts, "x\nrm -rf", 50), "0.1"), format!("{nasty}\n{nasty}\n"));
        assert!(!script(&[(a.clone(), 0)], &parts, "x\nrm -rf", 1 << 20).contains("\nrm"));
        let film = script(&[(a.clone(), 20), (a, 20)], &parts, "x", 1 << 20);
        assert!(film.contains("38;2;") && film.is_ascii() && !film.contains('\u{1b}'));
    }
    #[test]
    fn shapes_and_shades() {
        let a = Artist::new().unwrap();
        let (cw, ch) = (10, 20);
        let w = 30;
        // black, a vertical line, solid white
        let px: Vec<u32> = (0..w * ch).map(|i| match i % w { 14 | 15 => 0xffffff, 20.. => 0xffffff, _ => 0 }).collect();
        let t = &a.draw(&px, w, cw, ch, 0xffffff, 0).rows[0];
        assert_eq!(t[0].0, ' ');
        assert!("|Il1!".contains(t[1].0), "{}", t[1].0);
        assert!("@#MWB$%&8NQ0".contains(t[2].0), "{}", t[2].0);
        // same picture on a light terminal: ink swaps
        assert_eq!(a.draw(&px, w, cw, ch, 0, 0xffffff).rows[0][2].0, ' ');
    }
}
