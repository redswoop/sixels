//! Everything that becomes pixels: image files, mermaid, math, big headings.
use image::{DynamicImage, ImageDecoder, RgbaImage};
use resvg::{tiny_skia, usvg};
use sixels::sixel::mix;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Src {
    File(String),
    Mermaid(String),
    Math(String, bool),
    Head(String, u8),
}

pub enum Raw {
    Bitmap(Vec<u8>, u32, u32), // still encoded: decoded only when it scrolls into view
    Svg(Box<usvg::Tree>),
}
impl Raw {
    pub fn size(&self) -> (f32, f32) {
        match self {
            Raw::Bitmap(_, w, h) => (*w as f32, *h as f32),
            Raw::Svg(t) => (t.size().width(), t.size().height()),
        }
    }
}

/// Pixels padded with background to whole cells, so rows of it tile with rows of text.
pub struct Pic {
    pub cols: usize,
    pub rows: usize,
    pub w: usize,
    px: Vec<u32>, // empty until `pixels` asks
    pub src: Src,
    size: (usize, usize),
    film: Film,
}

pub struct Pics {
    pub cw: usize,
    pub ch: usize,
    pub th: [u32; 18],
    pub base: PathBuf,
    pub url: Option<String>, // the page came from here, so relative images do too
    pub remote: bool,
    pub sans: String,
    fonts: usvg::FontdbResolver,
    raw: HashMap<Src, Result<Raw, String>>,
    done: HashMap<(Src, usize, usize), usize>,
    pub all: Vec<Pic>,
    pub alts: HashMap<String, String>,
    pub paused: bool,
    pub raw_names: bool, // sources are plain file names, not urls
}

const MAX_BYTES: u64 = 64 << 20;

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

/// Third-party parsers get arbitrary input; a panic in one should cost a picture, not the document.
fn guard<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    QUIET.with(|q| q.set(true));
    let r = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("renderer crashed".into()));
    QUIET.with(|q| q.set(false));
    r
}
/// ratex announces its font discoveries on stderr, which would land in the middle of the page.
fn hush<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        let old = libc::dup(2);
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        libc::dup2(null, 2);
        let r = f();
        libc::dup2(old, 2);
        libc::close(old);
        libc::close(null);
        r
    }
}
thread_local!(pub static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Where a picture stands on moving.
enum Film {
    Unknown,
    Still,
    Loading(Receiver<Reel>, #[allow(dead_code)] Arc<()>), // dropping the Arc tells the loader to give up
    Playing { reel: Reel, now: usize, due: Option<Instant> },
}
#[derive(Default)]
struct Reel {
    frames: Vec<(Vec<u32>, Duration)>,
    plays: Option<u32>, // left to go; None is forever
}
/// Per animation. Past this, every other frame is dropped (and the rest shown for longer).
const MAX_REEL: usize = 256 << 20;

impl Pics {
    pub fn new(cw: usize, ch: usize, th: [u32; 18], base: PathBuf, remote: bool) -> Pics {
        let sans = std::process::Command::new("fc-match")
            .args(["-f", "%{family[0]}", "sans-serif"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .filter(|s| !s.is_empty())
            .unwrap_or("DejaVu Sans".into());
        Pics { cw, ch, th, base, url: None, remote, sans, fonts: usvg::FontdbResolver::system(), raw: HashMap::new(), done: HashMap::new(), all: vec![], alts: HashMap::new(), paused: false, raw_names: false }
    }
    /// Forget everything drawn, e.g. when the cell size changes. `files`: also forget what was read from disk.
    pub fn clear(&mut self, files: bool) {
        self.done.clear();
        self.all.clear();
        self.raw.retain(|k, _| !files && matches!(k, Src::File(_)));
    }

    /// Read image files and their dimensions up front, in parallel.
    pub fn preload(&mut self, srcs: Vec<String>) {
        let todo: Vec<String> = srcs.into_iter().filter(|s| !self.raw.contains_key(&Src::File(s.clone()))).collect();
        let me = (&self.base, self.remote, self.url.as_deref(), self.raw_names);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let got: Vec<(usize, Result<Loaded, String>)> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..todo.len().min(8))
                .map(|_| {
                    s.spawn(|| {
                        let mut v = vec![];
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(src) = todo.get(i) else { return v };
                            v.push((i, guard(|| if me.3 { slurp(&me.0.join(src)).and_then(|d| sort(d, src)) } else { load(src, me.0, me.1, me.2) })));
                        }
                    })
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        for (i, r) in got {
            let r = r.and_then(|l| match l {
                Loaded::Bitmap(b, w, h) => Ok(Raw::Bitmap(b, w, h)),
                Loaded::Svg(s) => self.svg(&s),
            });
            self.raw.insert(Src::File(todo[i].clone()), r);
        }
    }
    fn svg(&self, data: &[u8]) -> Result<Raw, String> {
        // An svg may not pull in other files (one could be /dev/zero), nor carry a picture we wouldn't open by itself.
        let inner = usvg::ImageHrefResolver::default_data_resolver();
        let image_href = usvg::ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, o, r| (mime == "image/svg+xml" || decoder(&data).is_ok_and(|d| sane(d.dimensions()).is_ok())).then(|| inner(mime, data, o, r)).flatten()),
            resolve_string: Box::new(|_, _, _| None),
        };
        let r = usvg::Resolvers { font: &self.fonts, image_href };
        let opt = usvg::Options { font_family: self.sans.clone(), ..Default::default() };
        guard(|| usvg::Tree::from_data(data, &opt, &r).map(|t| Raw::Svg(Box::new(t))).map_err(|e| e.to_string()))
    }
    fn render(&self, s: &Src) -> Result<Raw, String> {
        match s {
            Src::File(_) => Err("not loaded".into()),
            Src::Mermaid(c) | Src::Math(c, _) if c.len() > 100_000 || deep(c) => Err("too complicated".into()),
            Src::Mermaid(code) => {
                let themed = self.mermaid_theme(code);
                let svg = guard(|| merman::Renderer::new().render_svg(&themed).map(|o| o.svg().to_string()).map_err(|e| e.to_string()))?;
                self.svg(svg.as_bytes())
            }
            Src::Math(tex, display) => {
                let fg = self.th[16];
                let c = |s: u32| (fg >> s & 255) as f32 / 255.0;
                let em = self.ch as f64 * if *display { 0.95 } else { 0.8 };
                let svg = hush(|| guard(|| {
                    let ast = ratex_parser::parser::parse(tex).map_err(|e| e.to_string())?;
                    let style = if *display { ratex_types::math_style::MathStyle::Display } else { ratex_types::math_style::MathStyle::Text };
                    let l = ratex_layout::layout(&ast, &ratex_layout::LayoutOptions { style, color: ratex_types::color::Color::rgb(c(16), c(8), c(0)), ..Default::default() });
                    let o = ratex_svg::SvgOptions { embed_glyphs: true, font_size: em, padding: 1.0, stroke_width: em / 25.0, ..Default::default() };
                    Ok(ratex_svg::render_to_svg(&ratex_layout::to_display_list(&l), &o))
                }))?;
                self.svg(svg.as_bytes())
            }
            Src::Head(text, level) => {
                let size = self.ch as f32 * if *level == 1 { 1.5 } else { 1.15 };
                let h = self.ch as f32 * 2.0;
                let esc = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                let make = |w: f32| {
                    format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><text x="0" y="{}" font-family="{}" font-weight="700" font-size="{size}" fill="{}">{esc}</text></svg>"#,
                        h * 0.5 + size * 0.36, self.sans, hex(self.th[16])
                    )
                };
                // measure first, then make the canvas fit
                let Raw::Svg(t) = self.svg(make(8000.0).as_bytes())? else { unreachable!() };
                let w = t.root().abs_bounding_box().map_or(1.0, |b| b.right());
                self.svg(make((w + 2.0).max(1.0)).as_bytes())
            }
        }
    }
    /// Dress diagrams in the terminal's own palette.
    fn mermaid_theme(&self, code: &str) -> String {
        let t = &self.th;
        let (fg, bg) = (t[16], t[17]);
        let soft = |c: u32| hex(mix(bg, c, 90));
        let (panel, line) = (hex(mix(bg, fg, 24)), hex(mix(bg, fg, 150)));
        let mut v: Vec<(String, String)> = [
            ("background", hex(bg)), ("primaryColor", panel.clone()), ("primaryTextColor", hex(fg)), ("primaryBorderColor", hex(t[4])),
            ("lineColor", line.clone()), ("secondaryColor", soft(t[5])), ("tertiaryColor", soft(t[6])), ("textColor", hex(fg)),
            ("titleColor", hex(fg)), ("mainBkg", panel.clone()), ("clusterBkg", hex(mix(bg, fg, 10))), ("clusterBorder", line.clone()),
            ("edgeLabelBackground", hex(bg)), ("noteBkgColor", soft(t[3])), ("noteTextColor", hex(fg)), ("noteBorderColor", hex(t[3])),
            ("actorBkg", panel), ("actorBorder", hex(t[4])), ("actorTextColor", hex(fg)), ("signalColor", hex(fg)), ("signalTextColor", hex(fg)),
            ("pieTitleTextColor", hex(fg)), ("pieSectionTextColor", hex(fg)), ("pieLegendTextColor", hex(fg)), ("pieStrokeColor", hex(bg)),
            ("pieOuterStrokeColor", line), ("pieOpacity", "1".into()), ("commitLabelColor", hex(fg)), ("commitLabelBackground", hex(bg)),
            ("fontFamily", self.sans.clone()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let hues = [4, 2, 5, 3, 1, 6, 12, 10, 13, 11, 9, 14];
        for (i, h) in hues.iter().enumerate() {
            let c = soft(t[*h]);
            v.push((format!("cScale{i}"), c.clone()));
            v.push((format!("cScaleLabel{i}"), hex(fg)));
            v.push((format!("pie{}", i + 1), c));
            if i < 8 {
                v.push((format!("git{i}"), hex(t[*h])));
                v.push((format!("gitBranchLabel{i}"), hex(bg)));
            }
        }
        let vars: Vec<String> = v.iter().map(|(k, v)| format!("\"{k}\":\"{}\"", v.replace('"', ""))).collect();
        let init = format!("%%{{init: {{\"theme\":\"base\",\"themeVariables\":{{{}}}}}}}%%\n", vars.join(","));
        // front matter has to stay first
        let t = code.trim_start();
        if let Some(j) = t.strip_prefix("---").and_then(|r| r.find("\n---")) {
            let end = t[j + 7..].find('\n').map_or(t.len(), |k| j + 8 + k);
            return format!("{}{init}{}", &t[..end], &t[end..]);
        }
        init + code
    }

    pub fn natural(&mut self, s: &Src) -> Result<(f32, f32), String> {
        if !self.raw.contains_key(s) {
            let r = self.render(s);
            self.raw.insert(s.clone(), r);
        }
        self.raw[s].as_ref().map(|r| r.size()).map_err(|e| e.clone())
    }

    /// Reserve a picture at a pixel size (already loaded by `natural`). Nothing is drawn until `pixels`.
    pub fn draw(&mut self, s: &Src, w: f32, h: f32) -> usize {
        let size = ((w.round() as usize).max(1), (h.round() as usize).max(1));
        let key = (s.clone(), size.0, size.1);
        if let Some(i) = self.done.get(&key) {
            return *i;
        }
        let (cols, rows) = (size.0.div_ceil(self.cw), size.1.div_ceil(self.ch));
        self.all.push(Pic { cols, rows, w: cols * self.cw, px: vec![], src: s.clone(), size, film: Film::Unknown });
        self.done.insert(key, self.all.len() - 1);
        self.all.len() - 1
    }
    /// The picture as it looks now.
    pub fn pixels(&mut self, i: usize) -> &[u32] {
        if self.all[i].px.is_empty() && !matches!(self.all[i].film, Film::Playing { .. }) {
            self.all[i].px = self.paint(&self.all[i]);
        }
        self.frame(i, self.now(i))
    }
    /// Which frame is showing.
    pub fn now(&self, i: usize) -> usize {
        if let Film::Playing { now, .. } = self.all[i].film { now } else { 0 }
    }
    /// A frame that has been shown before.
    pub fn frame(&self, i: usize, f: usize) -> &[u32] {
        match &self.all[i].film {
            Film::Playing { reel, .. } => &reel.frames[f].0,
            _ => &self.all[i].px,
        }
    }
    /// How long the picture runs: (frame, milliseconds).
    pub fn reel(&self, i: usize) -> Vec<(usize, u64)> {
        match &self.all[i].film {
            Film::Playing { reel, .. } => reel.frames.iter().enumerate().map(|(i, f)| (i, f.1.as_millis() as u64)).collect(),
            _ => vec![(0, 0)],
        }
    }
    /// Move the visible animations along. Says if any frame changed, and how soon to call again.
    pub fn tick(&mut self, visible: &[usize]) -> (bool, Option<Duration>) {
        let t = Instant::now();
        let (mut moved, mut next) = (false, None::<Duration>);
        for &i in visible {
            if matches!(self.all[i].film, Film::Unknown) {
                self.all[i].film = self.film(&self.all[i]);
            }
            if let Film::Loading(rx, _) = &self.all[i].film {
                match rx.try_recv() {
                    Ok(reel) => {
                        self.all[i].px = vec![];
                        self.all[i].film = Film::Playing { reel, now: 0, due: None };
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => self.all[i].film = Film::Still,
                    Err(_) => next = Some(next.map_or(Duration::from_millis(30), |n| n.min(Duration::from_millis(30)))),
                }
            }
            let Film::Playing { reel, now, due } = &mut self.all[i].film else { continue };
            if self.paused {
                *due = None;
                continue;
            }
            if reel.plays == Some(0) {
                continue;
            }
            // frames are skipped to keep time, but not a whole absence: off screen counts as paused
            let mut d = due.filter(|d| t.saturating_duration_since(*d) < Duration::from_secs(1)).unwrap_or(t + reel.frames[*now].1);
            while d <= t {
                if *now + 1 == reel.frames.len() {
                    if let Some(n) = &mut reel.plays {
                        *n -= 1;
                        if *n == 0 {
                            break;
                        }
                    }
                }
                *now = (*now + 1) % reel.frames.len();
                d += reel.frames[*now].1;
                moved = true;
            }
            *due = Some(d);
            let left = d.saturating_duration_since(t);
            next = Some(next.map_or(left, |n| n.min(left)));
        }
        (moved, next)
    }
    /// Decode every frame at its final size, on another thread.
    fn film(&self, pic: &Pic) -> Film {
        let Some(Ok(Raw::Bitmap(data, w, h))) = self.raw.get(&pic.src) else { return Film::Still };
        if !matches!(image::guess_format(data), Ok(image::ImageFormat::Gif | image::ImageFormat::WebP | image::ImageFormat::Png)) {
            return Film::Still;
        }
        let (data, native, fit) = (data.clone(), *w as usize * *h as usize * 4, self.fit(pic));
        let (tx, rx) = channel();
        let here = Arc::new(());
        let wanted = Arc::downgrade(&here);
        std::thread::spawn(move || {
            if let Ok(r) = guard(|| reel(&data, native, fit, &wanted)) {
                let _ = tx.send(r);
            }
        });
        Film::Loading(rx, here)
    }
    fn fit(&self, pic: &Pic) -> Fit {
        let (h, ph) = (pic.size.1, pic.rows * self.ch);
        Fit { size: pic.size, pw: pic.w, ph, y0: if pic.rows == 1 { (ph - h) / 2 } else { 0 }, bg: self.th[17] }
    }
    /// A single row is centred vertically, to sit well in a line of text.
    fn paint(&self, pic: &Pic) -> Vec<u32> {
        let (s, (w, h), fit) = (&pic.src, pic.size, self.fit(pic));
        let mut px = vec![fit.bg; fit.pw * fit.ph];
        match self.raw.get(s) {
            Some(Ok(Raw::Bitmap(data, ..))) => {
                let Ok(im) = guard(|| decode(data)) else { return px };
                return fit.bitmap(&im);
            }
            Some(Ok(Raw::Svg(t))) => {
                if let Some(mut pm) = tiny_skia::Pixmap::new(w as u32, h as u32) {
                    let (sw, sh) = (w as f32 / t.size().width(), h as f32 / t.size().height());
                    let _ = guard(|| {
                        resvg::render(t, tiny_skia::Transform::from_scale(sw, sh), &mut pm.as_mut());
                        Ok(())
                    });
                    for (i, p) in pm.pixels().iter().enumerate() {
                        let c = p.demultiply();
                        fit.put(&mut px, i % w, i / w, c.red() as u32, c.green() as u32, c.blue() as u32, c.alpha() as u32);
                    }
                }
            }
            _ => {}
        }
        px
    }
}

/// How a picture sits in its cells.
#[derive(Clone, Copy)]
struct Fit {
    size: (usize, usize),
    pw: usize,
    ph: usize,
    y0: usize,
    bg: u32,
}
impl Fit {
    #[allow(clippy::too_many_arguments)]
    fn put(&self, px: &mut [u32], x: usize, y: usize, r: u32, g: u32, b: u32, a: u32) {
        let i = (y + self.y0) * self.pw + x;
        px[i] = mix(px[i], r << 16 | g << 8 | b, a + (a >> 7));
    }
    fn bitmap(&self, im: &RgbaImage) -> Vec<u32> {
        let (w, h) = self.size;
        let mut px = vec![self.bg; self.pw * self.ph];
        let small;
        let im = if (im.width() as usize, im.height() as usize) == (w, h) {
            im
        } else {
            // a cheap box shrink first keeps 40-megapixel photos quick
            let pre = (im.width() as usize > w * 3).then(|| image::imageops::thumbnail(im, w as u32 * 2, h as u32 * 2));
            small = image::imageops::resize(pre.as_ref().unwrap_or(im), w as u32, h as u32, image::imageops::FilterType::CatmullRom);
            &small
        };
        for (x, y, p) in im.enumerate_pixels() {
            let [r, g, b, a] = p.0.map(u32::from);
            self.put(&mut px, x as usize, y as usize, r, g, b, a);
        }
        px
    }
}

/// An error means there is nothing to play: one frame, or not that kind of file.
fn reel(data: &[u8], native: usize, fit: Fit, wanted: &Weak<()>) -> Result<Reel, String> {
    use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
    use image::{metadata::LoopCount, AnimationDecoder, ImageFormat};
    let e = |e: image::ImageError| e.to_string();
    let c = Cursor::new(data);
    let (loops, mut frames) = match image::guess_format(data).map_err(e)? {
        ImageFormat::Gif => {
            let d = GifDecoder::new(c).map_err(e)?;
            (d.loop_count(), d.into_frames())
        }
        ImageFormat::WebP => {
            let d = WebPDecoder::new(c).map_err(e)?;
            if !d.has_animation() {
                return Err("still".into());
            }
            (d.loop_count(), d.into_frames())
        }
        _ => {
            let d = PngDecoder::new(c).map_err(e)?;
            if !d.is_apng().map_err(e)? {
                return Err("still".into());
            }
            let d = d.apng().map_err(e)?;
            (d.loop_count(), d.into_frames())
        }
    };
    let batch = (sixels::budget(128 << 20) / native.max(1)).clamp(1, 12);
    let max = (sixels::budget(MAX_REEL) / (fit.pw * fit.ph * 4)).max(2);
    let mut out: Vec<(Vec<u32>, Duration)> = vec![];
    let (mut n, mut step) = (0usize, 1usize);
    loop {
        // a broken frame ends the film there
        let got: Vec<_> = frames.by_ref().take(batch).map_while(Result::ok).collect();
        if got.is_empty() || wanted.upgrade().is_none() {
            break;
        }
        let whole = got.len() == batch;
        std::thread::scope(|s| {
            let hs: Vec<_> = got
                .into_iter()
                .enumerate()
                .map(|(i, f)| {
                    let (num, den) = f.delay().numer_denom_ms();
                    let ms = num / den.max(1);
                    // like browsers: files that ask for "as fast as possible" don't mean it
                    let t = Duration::from_millis(if ms <= 10 { 100 } else { ms as u64 });
                    let keep = (n + i) % step == 0;
                    (t, s.spawn(move || keep.then(|| fit.bitmap(f.buffer()))))
                })
                .collect();
            n += hs.len();
            for (t, h) in hs {
                match (h.join().unwrap(), out.last_mut()) {
                    (Some(px), _) => out.push((px, t)),
                    (None, Some(l)) => l.1 += t,
                    _ => {}
                }
            }
        });
        while out.len() > max {
            step *= 2;
            let mut half: Vec<(Vec<u32>, Duration)> = vec![];
            for (i, f) in out.drain(..).enumerate() {
                if i % 2 == 0 { half.push(f) } else { half.last_mut().unwrap().1 += f.1 }
            }
            out = half;
        }
        if !whole {
            break;
        }
    }
    if out.len() < 2 {
        return Err("still".into());
    }
    Ok(Reel { frames: out, plays: match loops { LoopCount::Infinite => None, LoopCount::Finite(n) => Some(n.get()) } })
}

/// Brackets nested deeper than anyone means; the renderers recurse.
pub fn deep(s: &str) -> bool {
    let mut n = 0i32;
    s.bytes().any(|b| {
        n += match b { b'{' | b'[' | b'(' => 1, b'}' | b']' | b')' => -1, _ => 0 };
        n = n.max(0);
        n > 200
    })
}

enum Loaded {
    Bitmap(Vec<u8>, u32, u32),
    Svg(Vec<u8>),
}

/// Decoding takes this much memory whatever the file's size, so refuse what the machine can't hold.
fn sane((w, h): (u32, u32)) -> Result<(), String> {
    let max = sixels::budget(128 << 20) as u64; // pixels: a quarter of a small machine's memory
    if w as u64 * h as u64 > max { Err(format!("{w}x{h} is too big")) } else { Ok(()) }
}
/// Download, without trusting the server about the size.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    const MAX: u64 = 20_000_000;
    let mut c = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "8", "--max-redirs", "5", "--proto", "=http,https", "--proto-redir", "=http,https", "--url", url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    let mut v = vec![];
    let r = c.stdout.take().unwrap().take(MAX + 1).read_to_end(&mut v);
    if v.len() as u64 > MAX {
        let _ = c.kill();
        let _ = c.wait();
        return Err("too big".into());
    }
    match (r, c.wait()) {
        (Ok(_), Ok(s)) if s.success() => Ok(v),
        _ => Err("download failed".into()),
    }
}
/// A file from disk, but not a device, a pipe, or anything endless.
pub fn slurp(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let m = std::fs::metadata(path).map_err(|_| "not found")?;
    if !m.is_file() || m.len() > MAX_BYTES {
        return Err("not a reasonable file".into());
    }
    let mut v = vec![];
    std::fs::File::open(path).and_then(|f| f.take(MAX_BYTES).read_to_end(&mut v)).map_err(|e| e.to_string())?;
    Ok(v)
}

fn load(src: &str, base: &std::path::Path, remote: bool, page: Option<&str>) -> Result<Loaded, String> {
    let full = page.filter(|_| !src.starts_with("data:")).map(|p| crate::nav::join(p, src));
    let src = full.as_deref().unwrap_or(src);
    let data = if src.starts_with("http://") || src.starts_with("https://") {
        if !remote {
            return Err("remote, use --remote".into());
        }
        fetch(src)?
    } else if let Some(d) = src.strip_prefix("data:") {
        use base64::Engine;
        let (meta, body) = d.split_once(',').ok_or("bad data url")?;
        if meta.ends_with(";base64") {
            base64::engine::general_purpose::STANDARD.decode(body.trim()).map_err(|e| e.to_string())?
        } else {
            unescape(body)
        }
    } else {
        let p = src.strip_prefix("file://").unwrap_or(src);
        let p = p.split(['?', '#']).next().unwrap_or(p);
        let path = base.join(String::from_utf8_lossy(&unescape(p)).as_ref());
        slurp(&path)?
    };
    sort(data, src)
}
fn sort(data: Vec<u8>, src: &str) -> Result<Loaded, String> {
    let head = String::from_utf8_lossy(&data[..data.len().min(1024)]).to_string();
    if head.contains("<svg") || head.contains("<!DOCTYPE svg") || (head.trim_start().starts_with("<?xml") && src.contains(".svg")) {
        return Ok(Loaded::Svg(data));
    }
    let mut d = decoder(&data)?;
    let (w, h) = d.dimensions();
    sane((w, h))?;
    use image::metadata::Orientation::*;
    let turned = matches!(d.orientation(), Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH));
    drop(d);
    Ok(if turned { Loaded::Bitmap(data, h, w) } else { Loaded::Bitmap(data, w, h) })
}
fn decoder(data: &[u8]) -> Result<impl ImageDecoder + '_, String> {
    let r = image::ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    r.into_decoder().map_err(|_| "unknown image format".into())
}
fn decode(data: &[u8]) -> Result<RgbaImage, String> {
    let mut d = decoder(data)?;
    let o = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut im = DynamicImage::from_decoder(d).map_err(|e| e.to_string())?;
    im.apply_orientation(o); // phone photos
    Ok(im.into_rgba8())
}

pub fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let h = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(h.unwrap_or(b[i]));
        i += if h.is_some() { 3 } else { 1 };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gifs_play() {
        let mut gif = vec![];
        {
            let mut e = image::codecs::gif::GifEncoder::new(&mut gif);
            e.set_repeat(image::codecs::gif::Repeat::Finite(1)).unwrap();
            for c in [255u8, 128, 0] {
                let im = RgbaImage::from_pixel(20, 20, image::Rgba([c, c, c, 255]));
                e.encode_frame(image::Frame::from_parts(im, 0, 0, image::Delay::from_numer_denom_ms(40, 1))).unwrap();
            }
        }
        let mut p = Pics::new(10, 20, [0; 18], ".".into(), false);
        let s = Src::File("x.gif".into());
        p.raw.insert(s.clone(), Ok(Raw::Bitmap(gif, 20, 20)));
        let i = p.draw(&s, 20.0, 20.0);
        let mut seen = vec![p.pixels(i)[0] & 255];
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1500) {
            p.tick(&[i]);
            let v = p.pixels(i)[0] & 255;
            if seen.last() != Some(&v) {
                seen.push(v);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // it stops on the last frame when it has played as often as it asked to
        assert!(seen.len() >= 3 && seen.len() % 3 == 0 && *seen.last().unwrap() < 8, "{seen:?}");
        // stills are left alone
        let mut png = vec![];
        RgbaImage::new(4, 4).write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let s = Src::File("x.png".into());
        p.raw.insert(s.clone(), Ok(Raw::Bitmap(png, 4, 4)));
        let i = p.draw(&s, 4.0, 4.0);
        p.tick(&[i]);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(p.tick(&[i]), (false, None));
    }
}
