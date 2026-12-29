//! Sixel codec (encode for the outer terminal, decode for apps running inside us) plus the kitty fallback.
use base64::Engine;
use std::io::Write;

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>, // 0x00RRGGBB
}
impl Canvas {
    pub fn new(w: usize, h: usize, c: u32) -> Canvas {
        Canvas { w, h, px: vec![c; w * h] }
    }
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        self.blend_rect(x, y, w, h, c, 256)
    }
    /// alpha 0..=256
    pub fn blend_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32, a: u32) {
        let (x0, x1) = (x.clamp(0, self.w as i32) as usize, (x + w).clamp(0, self.w as i32) as usize);
        let (y0, y1) = (y.clamp(0, self.h as i32) as usize, (y + h).clamp(0, self.h as i32) as usize);
        if x0 >= x1 {
            return;
        }
        for y in y0..y1 {
            let row = &mut self.px[y * self.w + x0..y * self.w + x1];
            if a >= 256 { row.fill(c) } else { row.iter_mut().for_each(|p| *p = mix(*p, c, a)) }
        }
    }
}

/// a=0 gives p, a=256 gives q
#[inline]
pub fn mix(p: u32, q: u32, a: u32) -> u32 {
    let rb = ((p & 0xff00ff) * (256 - a) + (q & 0xff00ff) * a) >> 8 & 0xff00ff;
    let g = ((p & 0xff00) * (256 - a) + (q & 0xff00) * a) >> 8 & 0xff00;
    rb | g
}

fn num(out: &mut Vec<u8>, n: usize) {
    if n >= 10 {
        num(out, n / 10);
    }
    out.push(b'0' + (n % 10) as u8);
}

/// Map pixels to at most 256 colours. Exact when they fit (nearly always, for text); median cut if not.
fn quantize(px: &[u32]) -> (Vec<u8>, Vec<u32>) {
    let mut idx = vec![0u8; px.len()];
    let mut pal: Vec<u32> = vec![];
    let mut table = [u16::MAX; 1024];
    let (mut last, mut last_i) = (u32::MAX, 0u8);
    let mut exact = true;
    'px: for (o, &p) in idx.iter_mut().zip(px) {
        if p != last {
            let mut h = (p.wrapping_mul(0x9E3779B1) >> 22) as usize;
            loop {
                let t = table[h];
                if t == u16::MAX {
                    if pal.len() == 256 {
                        exact = false;
                        break 'px;
                    }
                    table[h] = pal.len() as u16;
                    last_i = pal.len() as u8;
                    pal.push(p);
                    break;
                }
                if pal[t as usize] == p {
                    last_i = t as u8;
                    break;
                }
                h = (h + 1) & 1023;
            }
            last = p;
        }
        *o = last_i;
    }
    if exact {
        return (idx, pal);
    }
    // 5 bit histogram; each bucket remembers a majority colour, so flat backgrounds survive exactly
    #[derive(Clone, Copy, Default)]
    struct B {
        n: u32,
        maj: u32,
        votes: u32,
    }
    let key = |p: u32| ((p >> 19 & 31) << 10 | (p >> 11 & 31) << 5 | (p >> 3 & 31)) as usize;
    let mut hist = vec![B::default(); 32768];
    for &p in px {
        let b = &mut hist[key(p)];
        b.n += 1;
        if b.votes == 0 {
            b.maj = p;
            b.votes = 1;
        } else if b.maj == p {
            b.votes += 1;
        } else {
            b.votes -= 1;
        }
    }
    let chan = |k: u16, c: usize| (k >> (10 - 5 * c) & 31) as i32;
    let score = |ks: &[u16], hist: &[B]| {
        let n: u64 = ks.iter().map(|&k| hist[k as usize].n as u64).sum();
        let (mut best, mut ax) = (0, 0);
        for c in 0..3 {
            let lo = ks.iter().map(|&k| chan(k, c)).min().unwrap();
            let hi = ks.iter().map(|&k| chan(k, c)).max().unwrap();
            if hi - lo > best {
                best = hi - lo;
                ax = c;
            }
        }
        ((n as f64).sqrt() * best as f64, ax)
    };
    let all: Vec<u16> = (0..32768u32).filter(|&k| hist[k as usize].n > 0).map(|k| k as u16).collect();
    let s = score(&all, &hist);
    let mut boxes = vec![(s.0, s.1, all)];
    while boxes.len() < 256 {
        let i = (0..boxes.len()).max_by(|&a, &b| boxes[a].0.total_cmp(&boxes[b].0)).unwrap();
        if boxes[i].0 <= 0.0 {
            break;
        }
        let (_, ax, mut ks) = boxes.swap_remove(i);
        ks.sort_unstable_by_key(|&k| chan(k, ax));
        let total: u64 = ks.iter().map(|&k| hist[k as usize].n as u64).sum();
        let (mut acc, mut cut) = (0u64, 1);
        for (j, &k) in ks.iter().enumerate() {
            acc += hist[k as usize].n as u64;
            if acc * 2 >= total {
                cut = (j + 1).clamp(1, ks.len() - 1);
                break;
            }
        }
        let hi = ks.split_off(cut);
        for part in [ks, hi] {
            let s = score(&part, &hist);
            boxes.push((s.0, s.1, part));
        }
    }
    let mut map = vec![0u8; 32768];
    pal.clear();
    for (i, (_, _, ks)) in boxes.iter().enumerate() {
        let total: u32 = ks.iter().map(|&k| hist[k as usize].n).sum();
        let top = ks.iter().max_by_key(|&&k| hist[k as usize].votes).unwrap();
        let b = hist[*top as usize];
        pal.push(if b.votes * 2 > total {
            b.maj
        } else {
            let mut s = [0u64; 3];
            for &k in ks {
                let b = hist[k as usize];
                for c in 0..3 {
                    s[c] += (b.maj >> (16 - 8 * c) & 255) as u64 * b.n as u64;
                }
            }
            s.iter().fold(0, |a, v| a << 8 | (v / total as u64) as u32)
        });
        ks.iter().for_each(|&k| map[k as usize] = i as u8);
    }
    for (o, &p) in idx.iter_mut().zip(px) {
        *o = map[key(p)];
    }
    (idx, pal)
}

pub fn encode(px: &[u32], w: usize, h: usize) -> Vec<u8> {
    let (idx, pal) = quantize(px);
    write(&idx, &pal, w, h)
}
/// For photos and gradients: slower and bulkier than `encode`, but without the banding.
pub fn encode_dithered(px: &[u32], w: usize, h: usize) -> Vec<u8> {
    let (mut idx, pal) = quantize(px);
    // what the terminal will really show, since sixel channels are percentages
    let shown: Vec<[i32; 3]> = pal.iter().map(|c| [16, 8, 0].map(|s| (((c >> s & 255) * 100 + 127) / 255 * 255 / 100) as i32)).collect();
    if px.iter().zip(&idx).any(|(p, i)| pal[*i as usize] != *p) {
        let mut near = vec![u16::MAX; 32768];
        let (mut cur, mut next) = (vec![[0i32; 3]; w + 2], vec![[0i32; 3]; w + 2]);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if pal[idx[i] as usize] == px[i] {
                    continue; // exact colours stay clean: flat areas and text edges get no noise
                }
                let want: [i32; 3] = std::array::from_fn(|c| ((px[i] >> (16 - 8 * c) & 255) as i32 + cur[x + 1][c] / 16).clamp(0, 255));
                let n = &mut near[(want[0] >> 3 << 10 | want[1] >> 3 << 5 | want[2] >> 3) as usize];
                if *n == u16::MAX {
                    let d = |p: &[i32; 3]| (0..3).map(|c| (p[c] - (want[c] & !7) - 4).pow(2)).sum::<i32>();
                    *n = (0..shown.len()).min_by_key(|&j| d(&shown[j])).unwrap() as u16;
                }
                idx[i] = *n as u8;
                for c in 0..3 {
                    let e = want[c] - shown[*n as usize][c];
                    cur[x + 2][c] += e * 7;
                    next[x][c] += e * 3;
                    next[x + 1][c] += e * 5;
                    next[x + 2][c] += e;
                }
            }
            std::mem::swap(&mut cur, &mut next);
            next.fill([0; 3]);
        }
    }
    write(&idx, &pal, w, h)
}
fn write(idx: &[u8], pal: &[u32], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h / 8 + 1024);
    out.extend(b"\x1bP0;1;0q\"1;1;");
    num(&mut out, w);
    out.push(b';');
    num(&mut out, h);
    for (i, c) in pal.iter().enumerate() {
        out.push(b'#');
        num(&mut out, i);
        out.extend(b";2");
        for s in [16, 8, 0] {
            out.push(b';');
            num(&mut out, ((c >> s & 255) as usize * 100 + 127) / 255);
        }
    }
    let mut bits = vec![0u8; 256 * w];
    for (band_i, band) in idx.chunks(6 * w).enumerate() {
        if band_i > 0 {
            out.push(b'-');
        }
        let mut span = [(usize::MAX, 0usize); 256];
        let mut used: Vec<u8> = vec![];
        for (y, row) in band.chunks(w).enumerate() {
            for (x, &c) in row.iter().enumerate() {
                let s = &mut span[c as usize];
                if s.0 == usize::MAX {
                    used.push(c);
                }
                s.0 = s.0.min(x);
                s.1 = s.1.max(x + 1);
                bits[c as usize * w + x] |= 1 << y;
            }
        }
        used.sort_unstable_by_key(|&c| span[c as usize].0);
        // Greedily chain colours whose spans don't overlap, saving carriage returns and long skips.
        let mut first = true;
        while !used.is_empty() {
            if !first {
                out.push(b'$');
            }
            first = false;
            let mut x = 0;
            used.retain(|&c| {
                let (a, b) = span[c as usize];
                if a < x {
                    return true;
                }
                out.push(b'#');
                num(&mut out, c as usize);
                run(&mut out, 0, a - x);
                let lane = &mut bits[c as usize * w + a..c as usize * w + b];
                let mut i = 0;
                while i < lane.len() {
                    let v = lane[i];
                    let mut j = i + 1;
                    while j < lane.len() && lane[j] == v {
                        j += 1;
                    }
                    run(&mut out, v, j - i);
                    i = j;
                }
                lane.fill(0);
                x = b;
                false
            });
        }
    }
    out.extend(b"\x1b\\");
    out
}

fn run(out: &mut Vec<u8>, v: u8, n: usize) {
    let c = v + 63;
    if n > 3 {
        out.push(b'!');
        num(out, n);
        out.push(c);
    } else {
        out.extend(std::iter::repeat_n(c, n));
    }
}

/// Kitty graphics, for hosts such as Ghostty that never learned sixel.
pub fn encode_kitty(px: &[u32], w: usize, h: usize, id: usize) -> Vec<u8> {
    kitty(px, w, h, id, "a=T,C=1,p=1")
}
/// Send the pixels without showing them; place them later, as often as you like, with `a=p`.
pub fn upload_kitty(px: &[u32], w: usize, h: usize, id: usize) -> Vec<u8> {
    kitty(px, w, h, id, "a=t")
}
fn kitty(px: &[u32], w: usize, h: usize, id: usize, action: &str) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    let rgb: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    z.write_all(&rgb).unwrap();
    let b = base64::engine::general_purpose::STANDARD.encode(z.finish().unwrap());
    let mut out = Vec::with_capacity(b.len() + 256);
    let n = b.len().div_ceil(4096);
    for (i, part) in b.as_bytes().chunks(4096).enumerate() {
        let more = (i + 1 < n) as u8;
        if i == 0 {
            write!(out, "\x1b_G{action},f=24,o=z,q=2,i={id},s={w},v={h},m={more};").unwrap();
        } else {
            write!(out, "\x1b_Gm={more};").unwrap();
        }
        out.extend(part);
        out.extend(b"\x1b\\");
    }
    out
}

fn hls(h: f32, l: f32, s: f32) -> u32 {
    let h = (h + 240.0) % 360.0; // DEC puts blue at 0
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let f = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    f(r) << 16 | f(g) << 8 | f(b)
}

/// Decode a sixel body to ARGB; unpainted pixels stay alpha 0.
pub fn decode(d: &[u8], theme: &[u32; 18]) -> (usize, usize, Vec<u32>) {
    const MAX: usize = 8192;
    let mut pal = [0u32; 1024];
    pal[..16].copy_from_slice(&theme[..16]);
    let mut rows: Vec<Vec<u32>> = vec![];
    let (mut w, mut x, mut band, mut col, mut rep) = (0usize, 0usize, 0usize, 0usize, 1usize);
    let mut declared = (0, 0);
    let mut i = 0;
    let nums = |i: &mut usize| {
        let mut v = vec![0usize];
        while *i < d.len() {
            match d[*i] {
                c @ b'0'..=b'9' => {
                    let l = v.last_mut().unwrap();
                    *l = (*l * 10 + (c - b'0') as usize).min(1 << 20);
                }
                b';' => v.push(0),
                _ => break,
            }
            *i += 1;
        }
        v
    };
    while i < d.len() {
        let c = d[i];
        i += 1;
        match c {
            b'"' => {
                let v = nums(&mut i);
                if v.len() >= 4 {
                    declared = (v[2].min(MAX), v[3].min(MAX));
                }
            }
            b'#' => {
                let v = nums(&mut i);
                col = v[0].min(1023);
                if v.len() >= 5 {
                    let p = |k: usize| (v[k].min(100) * 255 + 50) as u32 / 100;
                    pal[col] = if v[1] == 1 {
                        hls((v[2] % 360) as f32, v[3].min(100) as f32 / 100.0, v[4].min(100) as f32 / 100.0)
                    } else {
                        p(2) << 16 | p(3) << 8 | p(4)
                    };
                }
            }
            b'!' => rep = nums(&mut i)[0].max(1),
            b'$' => x = 0,
            b'-' => {
                x = 0;
                band += 1;
            }
            63..=126 => {
                let v = c - 63;
                let end = (x + rep).min(MAX);
                if v != 0 && x < end {
                    for b in 0..6 {
                        let y = band * 6 + b;
                        if v >> b & 1 == 1 && y < MAX {
                            if rows.len() <= y {
                                rows.resize(y + 1, vec![]);
                            }
                            if rows[y].len() < end {
                                rows[y].resize(end, 0);
                            }
                            rows[y][x..end].fill(pal[col] | 0xff000000);
                        }
                    }
                }
                x = end;
                w = w.max(x);
                rep = 1;
            }
            _ => {}
        }
    }
    let (w0, h0) = (w, rows.len());
    let (w, h) = (w.max(declared.0), h0.max(declared.1));
    // a few bytes can declare a quarter of a gigabyte; only believe big sizes that come with pixels
    let (w, h) = if w * h > 16 << 20 { (w0, h0) } else { (w, h) };
    let mut px = vec![0u32; w * h];
    for (y, r) in rows.iter().enumerate() {
        px[y * w..y * w + r.len()].copy_from_slice(r);
    }
    (w, h, px)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn body(e: &[u8]) -> Vec<u8> {
        let q = e.iter().position(|&b| b == b'q').unwrap();
        e[q + 1..e.len() - 2].to_vec()
    }
    #[test]
    fn roundtrip_exact() {
        // sixel channels are percentages, so only use colours that survive the trip
        let pal = [0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x333333];
        let (w, h) = (97, 41);
        let px: Vec<u32> = (0..w * h).map(|i| pal[(i * i / 7 + i / w) % 5]).collect();
        let (dw, dh, d) = decode(&body(&encode(&px, w, h)), &[0; 18]);
        assert_eq!((dw, dh), (w, h));
        assert!(d.iter().zip(&px).all(|(a, b)| a & 0xffffff == *b && a >> 24 == 255));
    }
    #[test]
    fn dither_keeps_the_average() {
        let (w, h) = (300, 60);
        let px: Vec<u32> = (0..w * h).map(|i| (100 + (i % w) as u32 / 3) << 16 | (90 + (i % w) as u32 / 4) << 8 | (i / w * 4) as u32).collect();
        let (_, _, d) = decode(&body(&encode_dithered(&px, w, h)), &[0; 18]);
        for c in [16, 8, 0] {
            let sum = |v: &[u32]| v.iter().map(|p| (p >> c & 255) as i64).sum::<i64>() / v.len() as i64;
            assert!((sum(&d) - sum(&px)).abs() <= 2);
        }
    }
    #[test]
    fn roundtrip_photo() {
        let (w, h) = (256, 120);
        let px: Vec<u32> = (0..w * h).map(|i| ((i % w) as u32) << 16 | ((i / w * 2) as u32) << 8 | 0x40).collect();
        let (_, _, d) = decode(&body(&encode(&px, w, h)), &[0; 18]);
        let worst = d.iter().zip(&px).map(|(a, b)| (0..3).map(|c| (a >> (c * 8) & 255).abs_diff(b >> (c * 8) & 255)).max().unwrap()).max();
        assert!(worst.unwrap() < 28, "{worst:?}");
    }
}
