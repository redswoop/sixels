//! mdsix: bat for markdown, with the pictures.
mod art;
mod code;
mod layout;
mod parse;
mod pics;
mod select;

use layout::{Layout, Row};
use parse::{Block, Style};
use pics::{Pics, Src};
use select::{Sel, Spot};
use sixels::host::{self, Host};
use sixels::vt::Col;
use sixels::{sixel, tty};
use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const USAGE: &str = "mdsix: bat for markdown, with the pictures

usage: mdsix [options] [FILE...]      (- or nothing reads stdin)

  -P, --no-pager     print straight to the terminal, however long
  -p, --pager        always page (default: page when it doesn't fit)
  -w, --width N      wrap at N columns (default: the terminal, up to 100)
      --remote       fetch http(s) images (off: opening a file shouldn't phone home)
      --no-images    text only; mermaid becomes box art
      --small-heads  headings as text, not pixels
      --kitty/--sixel  force the graphics protocol

pager: j k space b d u g G   ] [ next/previous heading   / n N search   q quit
       drag to select and copy (y copies again); double-click takes a word or a whole picture
       diagrams copy as mermaid, math as LaTeX, images as a link plus ASCII art (a turns art off)
       drag inside an image to cut out just that chunk, as ASCII art
       animated images play; p pauses, and then so does the art in a selection
       ctrl-click opens a link; shift-drag is your terminal's own selection
       reloads by itself when the file changes
Piped, it passes the markdown through untouched.
";

struct Opts {
    page: Option<bool>,
    width: Option<usize>,
    remote: bool,
    images: bool,
    big_heads: bool,
    proto: Option<bool>,
}

struct Doc {
    path: Option<PathBuf>,
    name: String,
    mtime: Option<SystemTime>,
    blocks: Vec<Block>,
    pics: Pics,
    rows: Vec<Row>,
}

fn die(m: &str) -> ! {
    eprintln!("mdsix: {m}");
    std::process::exit(1)
}
fn mtime(p: &Option<PathBuf>) -> Option<SystemTime> {
    std::fs::metadata(p.as_ref()?).ok()?.modified().ok()
}

fn main() {
    let mut o = Opts { page: None, width: None, remote: false, images: true, big_heads: true, proto: None };
    let mut files = vec![];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-P" | "--no-pager" | "--paging=never" => o.page = Some(false),
            "-p" | "--pager" | "--paging=always" => o.page = Some(true),
            "-w" | "--width" => o.width = Some(args.next().and_then(|w| w.parse().ok()).filter(|w| *w >= 20).unwrap_or_else(|| die("--width wants a number, 20 or more"))),
            "--remote" => o.remote = true,
            "--no-images" => o.images = false,
            "--small-heads" => o.big_heads = false,
            "--kitty" => o.proto = Some(true),
            "--sixel" => o.proto = Some(false),
            "-h" | "--help" => return print!("{USAGE}"),
            "--" => files.extend(args.by_ref()),
            _ if a.starts_with('-') && a != "-" => die(&format!("unknown option {a} (try --help)")),
            _ => files.push(a),
        }
    }
    if files.is_empty() {
        if std::io::stdin().is_terminal() {
            return print!("{USAGE}");
        }
        files.push("-".into());
    }
    let mut texts = vec![];
    for f in &files {
        let mut b = vec![];
        let r = if f == "-" { std::io::stdin().read_to_end(&mut b).map(|_| ()) } else { std::fs::read(f).map(|d| b = d) };
        r.unwrap_or_else(|e| die(&format!("{f}: {e}")));
        texts.push(b);
    }
    if !std::io::stdout().is_terminal() {
        let mut so = std::io::stdout().lock();
        texts.iter().for_each(|t| drop(so.write_all(t)));
        return;
    }
    // Everything below talks to the terminal through fd 0, which may be the pipe we just drained.
    if !std::io::stdin().is_terminal() {
        unsafe {
            let fd = libc::open(c"/dev/tty".as_ptr(), libc::O_RDWR);
            if fd < 0 {
                die("no terminal to ask about graphics");
            }
            libc::dup2(fd, 0);
        }
    }
    let Some(saved) = tty::raw_mode() else { die("can't set up the terminal") };
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        if !pics::QUIET.with(|q| q.get()) {
            tty::write_all(1, LEAVE);
            tty::restore(&saved);
            hook(i);
        }
    }));
    let (mut host, th) = host::probe(o.proto);
    host.graphics &= o.images && host.cw > 0;
    if host.cw == 0 {
        (host.cw, host.ch) = (10, 20);
    }
    let mut code = 0;
    for (f, t) in files.iter().zip(texts) {
        let path = (f != "-").then(|| PathBuf::from(f));
        let base = path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_default();
        let mut d = Doc {
            mtime: mtime(&path),
            name: path.as_ref().map_or("stdin".into(), |p| p.display().to_string()),
            path,
            blocks: parse::parse(&String::from_utf8_lossy(&t)),
            pics: Pics::new(host.cw, host.ch, th, base, o.remote),
            rows: vec![],
        };
        d.layout(&host, &o);
        let r = if o.page.unwrap_or(d.rows.len() + 1 > host.rows) { pager(&mut d, &mut host, &o) } else { print(&mut d, &host) };
        if !r {
            code = 130;
            break;
        }
    }
    tty::restore(&saved);
    std::process::exit(code);
}

impl Doc {
    fn layout(&mut self, h: &Host, o: &Opts) {
        if h.graphics {
            let mut s = vec![];
            layout::image_srcs(&self.blocks, &mut s);
            self.pics.preload(s);
        }
        let w = o.width.unwrap_or(100).min(h.cols.saturating_sub(1)).max(10);
        self.rows = Layout::new(&mut self.pics, h.graphics, w, h.rows.saturating_sub(3).max(4), o.big_heads).run(&self.blocks);
    }
}

// ---- output ----

fn sgr(out: &mut String, st: &Style, rev: bool) {
    *out += "\x1b[0";
    for (on, n) in [(st.bold, ";1"), (st.dim, ";2"), (st.italic, ";3"), (st.under, ";4"), (rev, ";7"), (st.strike, ";9")] {
        if on {
            *out += n;
        }
    }
    for (c, base) in [(st.fg, 38), (st.bg, 48)] {
        match c {
            Some(Col::Idx(i @ 0..=7)) => *out += &format!(";{}", base - 8 + i as i32),
            Some(Col::Idx(i @ 8..=15)) => *out += &format!(";{}", base + 44 + i as i32),
            Some(Col::Idx(i)) => *out += &format!(";{base};5;{i}"),
            Some(Col::Rgb(r, g, b)) => *out += &format!(";{base};2;{r};{g};{b}"),
            _ => {}
        }
    }
    out.push('m');
}

/// The text of a row, with search matches reversed and the selected columns on `sel`'s background.
fn row_text(r: &Row, find: &str, sel: Option<((usize, usize), Col)>) -> String {
    let mut marks: Vec<(usize, usize)> = vec![];
    if !find.is_empty() {
        let (t, f) = fold(&r.text(), find);
        let mut i = 0;
        while let Some(j) = t[i..].find(&f) {
            marks.push((i + j, i + j + f.len()));
            i += j + f.len();
        }
    }
    let mut out = String::new();
    let (mut at, mut col) = (0, 0);
    for (t, st) in &r.spans {
        let link = st.link.as_ref().filter(|l| !l.is_empty() && !l.starts_with('#'));
        if let Some(l) = link {
            let l: String = l.chars().filter(|c| !c.is_control()).collect();
            out += &format!("\x1b]8;;{l}\x1b\\");
        }
        let mut was = None;
        for g in t.graphemes(true) {
            let hit = marks.iter().any(|m| at >= m.0 && at < m.1);
            let bg = sel.filter(|((a, b), _)| col >= *a && col < *b).map(|s| s.1);
            if was != Some((hit, bg.is_some())) {
                let mut st = Style { bg: bg.or(st.bg), ..st.clone() };
                if bg.is_some() && (st.dim || st.fg == Some(Col::Idx(8))) {
                    (st.dim, st.fg) = (false, None); // grey on the selection's grey would vanish
                }
                sgr(&mut out, &st, hit);
                was = Some((hit, bg.is_some()));
            }
            out += g;
            at += g.len();
            col += g.width();
        }
        if link.is_some() {
            out += "\x1b]8;;\x1b\\";
        }
    }
    out + "\x1b[0m"
}
/// Smart case. ASCII folding only, so byte offsets still line up.
fn fold(t: &str, q: &str) -> (String, String) {
    if q.chars().any(|c| c.is_uppercase()) { (t.into(), q.into()) } else { (t.to_ascii_lowercase(), q.to_ascii_lowercase()) }
}

/// Consecutive rows of the same picture, as (first row, column, picture, first slice, count).
fn pic_runs(rows: &[Row], max: usize) -> Vec<(usize, usize, usize, usize, usize)> {
    let mut out: Vec<(usize, usize, usize, usize, usize)> = vec![];
    for (r, row) in rows.iter().enumerate() {
        for &(c, p, k) in &row.pics {
            match out.iter_mut().rev().take(8).find(|o| o.1 == c && o.2 == p && o.0 + o.4 == r && o.3 + o.4 == k && o.4 < max) {
                Some(o) => o.4 += 1,
                None => out.push((r, c, p, k, 1)),
            }
        }
    }
    out
}

/// Host rows per picture strip: whole sixel bands, so strips never overlap.
fn strip_rows(h: &Host) -> usize {
    (1..=6).find(|n| n * h.ch % 6 == 0).unwrap_or(6)
}

/// Into the scrollback, like cat. Pictures go out in strips no taller than the screen, so they scroll.
fn print(d: &mut Doc, h: &Host) -> bool {
    let unit = strip_rows(h);
    let step = (12 / unit * unit).clamp(unit, (h.rows - 1).max(unit));
    let step = if step >= h.rows { 1 } else { step };
    let mut id = (std::process::id() as usize & 0xfffff) << 11;
    let mut i = 0;
    while i < d.rows.len() {
        let n = step.min(d.rows.len() - i);
        let chunk = &d.rows[i..i + n];
        // text first, then climb back up and lay the pictures over the gaps left for them
        let mut out: Vec<u8> = b"\x1b[?2026h".to_vec();
        for r in chunk {
            out.extend(row_text(r, "", None).bytes());
            out.extend(b"\r\n");
        }
        for (r, c, p, k, cnt) in pic_runs(chunk, usize::MAX) {
            let w = d.pics.all[p].w;
            let px = &d.pics.pixels(p)[k * h.ch * w..(k + cnt) * h.ch * w];
            out.extend(format!("\x1b7\x1b[{}A\r{}", n - r, if c > 0 { format!("\x1b[{c}C") } else { String::new() }).bytes());
            id += 1;
            out.extend(if h.kitty { sixel::encode_kitty(px, w, cnt * h.ch, id) } else { sixel::encode_dithered(px, w, cnt * h.ch) });
            out.extend(b"\x1b8");
        }
        out.extend(b"\x1b[?2026l");
        tty::write_all(1, &out);
        i += n;
    }
    true
}

// ---- pager ----

const LEAVE: &[u8] = b"\x1b[?1002l\x1b[?1006l\x1b[?2026l\x1b[?25h\x1b[?1049l";

struct Pager {
    top: usize,
    find: String,
    typing: Option<String>,
    msg: String,
    sent: HashMap<(usize, bool, usize), usize>, // kitty: id of each (picture, tinted, frame) uploaded
    weight: usize, // bytes of frames held, by the terminal or in `strips`
    drawn: HashMap<usize, usize>, // the frame each picture was last painted at
    strips: HashMap<Strip, Vec<u8>>, // sixel: encoded
    ids: usize,
    shown: Vec<(String, Vec<(usize, usize)>)>, // each screen row as last sent, and the columns of its images shown as art
    sel: Option<Sel>,
    drag: Option<Drag>,
    click: (Instant, (usize, usize), u8),
    no_art: bool,
    artist: Option<Option<art::Artist>>,
    arts: HashMap<(usize, usize), Option<Rc<art::Art>>>, // by picture and frame
}
/// Picture, tinted, frame, rows from and to, columns from and to.
type Strip = (usize, bool, usize, usize, usize, usize, usize);
struct Drag {
    from: (usize, usize),
    image: Option<Spot>, // began on this image
    mouse: (usize, usize),
    moved: bool,
    edge: Option<Instant>, // since when the pointer has been pushing at an edge
    tick: Instant,
}

/// False if interrupted with ctrl-C.
fn pager(d: &mut Doc, h: &mut Host, o: &Opts) -> bool {
    let sig = tty::signals();
    tty::write_all(1, b"\x1b[?1049h\x1b[?25l\x1b[?1002h\x1b[?1006h");
    let mut p = Pager {
        top: 0, find: String::new(), typing: None, msg: String::new(), sent: HashMap::new(), weight: 0, drawn: HashMap::new(), strips: HashMap::new(),
        ids: (std::process::id() as usize & 0xfffff) << 11,
        shown: vec![], sel: None, drag: None, click: (Instant::now(), (0, 0), 0), no_art: false, artist: None, arts: HashMap::new(),
    };
    let (mut dirty, mut ack, mut ok) = (true, None::<Instant>, true);
    let (mut played, mut film) = (Instant::now(), None::<Duration>);
    let mut inbuf: Vec<u8> = vec![];
    'main: loop {
        if ack.is_some_and(|t: Instant| t.elapsed() > Duration::from_secs(1)) {
            ack = None;
        }
        if dirty && ack.is_none() {
            p.paint(d, h);
            ack = Some(Instant::now());
            dirty = false;
        }
        // Animations wait for the terminal to finish the last frame, and at most 30 a second.
        let mut wait = if !inbuf.is_empty() || p.drag.as_ref().is_some_and(|d| d.edge.is_some()) { 25 } else { 400 };
        if ack.is_none() && inbuf.is_empty() {
            let soon = Duration::from_millis(33).saturating_sub(played.elapsed());
            if soon.is_zero() {
                played = Instant::now();
                let page = h.rows.saturating_sub(1).max(1);
                let mut on: Vec<usize> = d.rows.iter().skip(p.top).take(page).flat_map(|r| r.pics.iter().map(|q| q.1)).collect();
                on.sort_unstable();
                on.dedup();
                let (moved, next) = d.pics.tick(&on);
                if moved {
                    dirty = true;
                    continue;
                }
                film = next;
            }
            if let Some(n) = film {
                wait = wait.min(n.max(soon).as_millis() as i32 + 1);
            }
        }
        let mut f = [
            libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: sig, events: libc::POLLIN, revents: 0 },
        ];
        let n = unsafe { libc::poll(f.as_mut_ptr(), 2, wait) };
        let mut buf = [0; 4096];
        if f[1].revents != 0 {
            let k = tty::read(sig, &mut buf).max(0) as usize;
            if buf[..k].contains(&b'q') {
                break;
            }
            let was = (h.cw, h.ch);
            h.measure();
            if was != (h.cw, h.ch) {
                d.pics.clear(false);
                (d.pics.cw, d.pics.ch) = (h.cw, h.ch);
            }
            p.relayout(d, h, o);
            dirty = true;
        }
        if f[0].revents != 0 {
            let k = tty::read(0, &mut buf);
            if k <= 0 {
                break;
            }
            inbuf.extend(&buf[..k as usize]);
        }
        let now = mtime(&d.path);
        if now.is_some() && now != d.mtime {
            if let Ok(t) = std::fs::read(d.path.as_ref().unwrap()) {
                d.mtime = now;
                d.blocks = parse::parse(&String::from_utf8_lossy(&t));
                d.pics.clear(true);
                p.relayout(d, h, o);
                p.msg = "reloaded".into();
                dirty = true;
            }
        }
        dirty |= p.push_edge(d, h);
        while !inbuf.is_empty() {
            let len = match tty::token(&inbuf) {
                Some(l) => l,
                None if n == 0 => 1, // a lone escape
                None => break,
            };
            let t: Vec<u8> = inbuf.drain(..len).collect();
            if t == b"\x1b[0n" {
                ack = None;
                continue;
            }
            if t.starts_with(b"\x1b[<") {
                dirty |= p.mouse(&t, d, h);
                continue;
            }
            if t == b"\x03" && p.sel.is_none() {
                ok = false;
                break 'main;
            }
            dirty = true;
            if !p.key(&t, d, h) {
                break 'main;
            }
        }
    }
    if h.kitty && h.graphics {
        tty::write_all(1, b"\x1b_Ga=d,d=A,q=2\x1b\\");
    }
    tty::write_all(1, LEAVE);
    ok
}

impl Pager {
    fn relayout(&mut self, d: &mut Doc, h: &Host, o: &Opts) {
        // stay on the same block, the same distance in
        let b = d.rows.get(self.top).map_or(0, |r| r.block);
        let into = self.top - d.rows.iter().position(|r| r.block == b).unwrap_or(0).min(self.top);
        self.shown.clear();
        self.sel = None;
        self.drag = None;
        self.arts.clear();
        d.layout(h, o);
        let start = d.rows.iter().position(|r| r.block >= b).unwrap_or(0);
        let len = d.rows[start.min(d.rows.len())..].iter().take_while(|r| r.block == b).count();
        self.top = start + into.min(len.saturating_sub(1));
        self.sent.clear();
        self.strips.clear();
        self.drawn.clear();
        self.weight = 0;
        if h.kitty && h.graphics {
            tty::write_all(1, b"\x1b_Ga=d,d=A,q=2\x1b\\");
        }
    }
    fn hits(&self, d: &Doc, i: usize) -> bool {
        let r = &d.rows[i];
        let (t, f) = fold(&(r.text() + "\n" + &r.find), &self.find);
        !f.is_empty() && t.contains(&f)
    }
    fn search(&mut self, d: &Doc, fwd: bool, from: usize) {
        let n = d.rows.len();
        let hit = if fwd { (from..n).find(|&i| self.hits(d, i)) } else { (0..from.min(n)).rev().find(|&i| self.hits(d, i)) };
        match hit {
            Some(i) => self.top = i,
            None => self.msg = format!("no {}match for {}", if fwd { "" } else { "earlier " }, self.find),
        }
    }
    fn key(&mut self, t: &[u8], d: &mut Doc, h: &Host) -> bool {
        self.msg.clear();
        let page = h.rows.saturating_sub(1).max(1);
        if let Some(q) = &mut self.typing {
            match t {
                b"\r" => {
                    self.find = self.typing.take().unwrap();
                    let from = self.top;
                    self.search(d, true, from);
                }
                b"\x1b" => self.typing = None,
                b"\x7f" | b"\x08" => {
                    if q.pop().is_none() {
                        self.typing = None;
                    }
                }
                _ if t[0] >= 32 => *q += &String::from_utf8_lossy(t),
                _ => {}
            }
            return true;
        }
        let max = d.rows.len().saturating_sub(page);
        let up = |s: &mut Self, n: usize| s.top = s.top.min(max).saturating_sub(n);
        match t {
            b"\x1b" if self.sel.is_some() => self.sel = None,
            b"y" | b"\x03" => self.copy(d),
            b"a" => {
                self.no_art = !self.no_art;
                self.msg = format!("images copy as {}", if self.no_art { "links only" } else { "links and ASCII art" });
            }
            b"p" => {
                d.pics.paused = !d.pics.paused;
                self.msg = if d.pics.paused { "paused" } else { "playing" }.into();
            }
            b"q" | b"\x1b" => return false,
            b"j" | b"\r" | b"\x1b[B" | b"\x1bOB" => self.top += 1,
            b"k" | b"\x1b[A" | b"\x1bOA" => up(self, 1),
            b" " | b"f" | b"\x1b[6~" => self.top += page - 1,
            b"b" | b"\x1b[5~" => up(self, page - 1),
            b"d" | b"\x04" => self.top += page / 2,
            b"u" | b"\x15" => up(self, page / 2),
            b"g" | b"\x1b[H" | b"\x1bOH" => self.top = 0,
            b"G" | b"\x1b[F" | b"\x1bOF" => self.top = max,
            b"]" => self.top = (self.top + 1..d.rows.len()).find(|&i| d.rows[i].head).unwrap_or(self.top),
            b"[" => self.top = (0..self.top).rev().find(|&i| d.rows[i].head).unwrap_or(0),
            b"/" => self.typing = Some(String::new()),
            b"n" => self.search(d, true, self.top + 1),
            b"N" => self.search(d, false, self.top),
            _ => {}
        }
        self.top = self.top.min(max);
        true
    }

    // ---- mouse ----

    fn at(&self, d: &Doc, h: &Host, m: (usize, usize)) -> (usize, usize) {
        let page = h.rows.saturating_sub(1).max(1);
        ((self.top + m.1.min(page - 1)).min(d.rows.len().saturating_sub(1)), m.0)
    }
    fn scroll(&mut self, d: &Doc, h: &Host, by: isize) {
        let max = d.rows.len().saturating_sub(h.rows.saturating_sub(1).max(1));
        self.top = self.top.saturating_add_signed(by).min(max);
        self.extend(d, h);
    }
    fn extend(&mut self, d: &Doc, h: &Host) {
        if let Some(g) = self.drag.as_ref().filter(|g| g.moved) {
            let (a, b) = (g.from, self.at(d, h, g.mouse));
            // within the image it began on, a drag cuts a rectangle; beyond it, it's an ordinary selection
            let block = g.image.filter(|s| (s.0..s.0 + d.pics.all[s.2].rows).contains(&b.0));
            self.sel = Some(Sel { block, ..Sel::new(a, b) });
        }
    }
    fn has_art(&self, pics: &Pics, p: usize) -> bool {
        !self.no_art && pics.all[p].rows > 1 && matches!(pics.all[p].src, Src::File(_)) && !matches!(self.artist, Some(None))
    }
    /// Holding a drag at the top or bottom edge scrolls, faster the longer you hold.
    fn push_edge(&mut self, d: &Doc, h: &Host) -> bool {
        let page = h.rows.saturating_sub(1).max(1);
        let Some(g) = self.drag.as_mut().filter(|g| g.moved) else { return false };
        let by = if g.mouse.1 == 0 { -1 } else if g.mouse.1 >= page { 1 } else { 0 };
        if by == 0 {
            g.edge = None;
            return false;
        }
        let since = *g.edge.get_or_insert_with(Instant::now);
        if g.tick.elapsed() < Duration::from_millis(45) {
            return false;
        }
        g.tick = Instant::now();
        let n = 1 + (since.elapsed().as_millis() / 700).min(5) as isize;
        let was = self.top;
        self.scroll(d, h, by * n);
        self.top != was
    }
    fn mouse(&mut self, t: &[u8], d: &mut Doc, h: &Host) -> bool {
        let s = String::from_utf8_lossy(&t[3..t.len() - 1]).to_string();
        let v: Vec<usize> = s.split(';').filter_map(|x| x.parse().ok()).collect();
        let [b, x, y] = v[..] else { return false };
        let m = (x.saturating_sub(1), y.saturating_sub(1));
        let press = t.ends_with(b"M");
        if d.rows.is_empty() {
            return false;
        }
        if b & 64 != 0 {
            if press && b & 3 < 2 {
                self.scroll(d, h, if b & 1 == 0 { -3 } else { 3 });
            }
            return press;
        }
        if b & 3 != 0 {
            return false;
        }
        let at = self.at(d, h, m);
        if press && b & 32 == 0 {
            if m.1 + 1 >= h.rows {
                return false; // the status line
            }
            if b & 16 != 0 {
                self.open(&d.rows[at.0], at.1);
                return true;
            }
            self.msg.clear();
            let n = if self.click.0.elapsed() < Duration::from_millis(350) && self.click.1 == at { self.click.2 % 3 + 1 } else { 1 };
            self.click = (Instant::now(), at, n);
            let pic = select::spots(&d.rows, &d.pics, Some(Sel::new(at, at))).into_iter().next();
            let image = pic.filter(|s| self.has_art(&d.pics, s.2));
            self.drag = Some(Drag { from: at, image, mouse: m, moved: false, edge: None, tick: Instant::now() });
            self.sel = match n {
                1 => None,
                _ if image.is_some() => image.map(|s| {
                    let e = &d.pics.all[s.2];
                    Sel { block: image, ..Sel::new((s.0, s.1), (s.0 + e.rows - 1, s.1 + e.cols - 1)) }
                }),
                _ if pic.is_some() => Some(Sel::new(at, at)),
                2 => {
                    let (a, b) = select::word(&d.rows[at.0], at.1);
                    Some(Sel::new((at.0, a), (at.0, b)))
                }
                _ => {
                    // the whole line, as it was before wrapping
                    let (mut a, mut b) = (at.0, at.0);
                    while a > 0 && d.rows[a].join != layout::Join::No {
                        a -= 1;
                    }
                    while d.rows.get(b + 1).is_some_and(|r| r.join != layout::Join::No) {
                        b += 1;
                    }
                    Some(Sel::new((a, d.rows[a].lead), (b, usize::MAX - 1)))
                }
            };
        } else if press {
            let Some(g) = &mut self.drag else { return false };
            g.mouse = m;
            g.moved |= at != g.from;
            self.extend(d, h);
        } else if self.drag.take().is_some() && self.sel.is_some() {
            self.copy(d);
        }
        true
    }
    fn open(&mut self, r: &Row, col: usize) {
        let mut at = 0;
        let url = r.spans.iter().find_map(|(t, st)| {
            at += t.width();
            (at > col).then(|| st.link.clone())
        });
        let Some(u) = url.flatten() else { return };
        if ["http://", "https://", "mailto:"].iter().any(|p| u.starts_with(p)) {
            use std::process::{Command, Stdio};
            let r = Command::new("xdg-open").arg(&*u).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
            self.msg = if r.is_ok() { format!("opening {u}") } else { "no xdg-open here".into() };
        } else {
            self.msg = format!("link: {u}");
        }
    }
    fn art(&mut self, pics: &mut Pics, p: usize) -> Option<Rc<art::Art>> {
        if !self.has_art(pics, p) {
            return None;
        }
        let key = (p, pics.now(p));
        if let Some(a) = self.arts.get(&key) {
            return a.clone();
        }
        let who = self.artist.get_or_insert_with(art::Artist::new).as_ref();
        let (w, cw, ch, fg, bg) = (pics.all[p].w, pics.cw, pics.ch, pics.th[16], pics.th[17]);
        let a = who.map(|a| Rc::new(a.draw(pics.pixels(p), w, cw, ch, fg, bg)));
        self.arts.insert(key, a.clone());
        a
    }
    fn copy(&mut self, d: &mut Doc) {
        use base64::Engine;
        let Some(s) = self.sel else { return };
        let on: HashSet<usize> = select::spots(&d.rows, &d.pics, Some(s)).iter().map(|s| s.2).collect();
        let arts: HashMap<usize, Rc<art::Art>> = on.iter().filter_map(|&p| Some((p, self.art(&mut d.pics, p)?))).collect();
        let t = select::copy(&d.rows, &d.pics, s, &mut |p, part| arts.get(&p).map(|a| part.map_or_else(|| a.text(), |q| a.chunk(q))));
        if t.trim().is_empty() {
            self.msg = "nothing but blank there".into();
            return;
        }
        let b = base64::engine::general_purpose::STANDARD.encode(&t);
        tty::write_all(1, format!("\x1b]52;c;{b}\x1b\\").as_bytes());
        let n = |c: usize, one: &str| match c {
            0 => String::new(),
            1 => format!(" + 1 {one}"),
            _ => format!(" + {c} {one}s"),
        };
        let kind = |f: fn(&Src) -> bool| on.iter().filter(|p| f(&d.pics.all[**p].src)).count();
        self.msg = format!("copied {} chars", t.chars().count())
            + &n(kind(|s| matches!(s, Src::Mermaid(_))), "diagram")
            + &n(kind(|s| matches!(s, Src::Math(..))), "formula")
            + &n(kind(|s| matches!(s, Src::File(_))), "image");
        if let Some(b) = s.block.filter(|b| arts.contains_key(&b.2)) {
            let (x, y) = select::part(Some(s), b, d.pics.all[b.2].cols, s.a.0);
            self.msg = format!("copied {}x{} of the image", y - x, s.b.0 - s.a.0 + 1);
        }
    }

    fn paint(&mut self, d: &mut Doc, h: &Host) {
        let page = h.rows.saturating_sub(1).max(1);
        self.top = self.top.min(d.rows.len().saturating_sub(page));
        let vis = &d.rows[self.top..(self.top + page).min(d.rows.len())];
        let on: HashSet<Spot> = select::spots(&d.rows, &d.pics, self.sel);
        let hue = sixels::sixel::mix(d.pics.th[17], d.pics.th[16], 70);
        let blue = d.pics.th[4];
        let deep = sixels::sixel::mix(d.pics.th[17], blue, 36); // behind the art: low, so the ink stands out
        let art_bg = Col::Rgb((deep >> 16) as u8, (deep >> 8) as u8, deep as u8);
        let hue_bg = Col::Rgb((hue >> 16) as u8, (hue >> 8) as u8, hue as u8);
        let mut out: Vec<u8> = b"\x1b[?2026h".to_vec();
        if h.kitty && h.graphics {
            out.extend(b"\x1b_Ga=d,d=a,q=2\x1b\\"); // placements only; the uploads stay
        }
        // A row is resent only if it changed; a picture strip, only if it lies on such a row. Photos are megabytes.
        self.shown.resize(page, ("?".into(), vec![]));
        let mut fresh = vec![false; page];
        let mut grown = vec![false; page]; // only turned more image into art, which can be written straight over it
        for i in 0..page {
            let mut line = String::new();
            let mut parts = vec![];
            if let Some(r) = vis.get(i) {
                let sel = select::cols(self.sel, self.top + i).map(|c| (c, hue_bg));
                line = row_text(r, &self.find, sel);
                for p in &r.pics {
                    // not printed: just makes the comparison notice pictures
                    let spot = (self.top + i - p.2, p.0, p.1);
                    let art = self.has_art(&d.pics, p.1);
                    line += &format!("\0{p:?}{}{art}", !art && on.contains(&spot));
                    parts.push(if art { select::part(self.sel, spot, d.pics.all[p.1].cols, self.top + i) } else { (0, 0) });
                }
            }
            let (was, had) = &self.shown[i];
            if *was != line || had.iter().zip(&parts).any(|(o, n)| o.0 < o.1 && (o.0 < n.0 || o.1 > n.1)) {
                fresh[i] = true;
                // clear before writing: that is also what removes old sixels
                out.extend(format!("\x1b[{};1H\x1b[0m\x1b[2K{}", i + 1, line.split('\0').next().unwrap()).bytes());
            } else {
                grown[i] = *had != parts;
            }
            self.shown[i] = (line, parts);
        }
        let mut placed = 0;
        let mut drew = vec![];
        if self.weight > 192 << 20 {
            // a long film: start over rather than fill up the terminal, or us
            self.weight = 0;
            self.strips.clear();
            self.sent.drain().for_each(|(_, id)| out.extend(format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").bytes()));
        }
        let unit = strip_rows(h);
        for (r, c, p, k, cnt) in pic_runs(vis, usize::MAX) {
            let (w, rows) = (d.pics.all[p].w, d.pics.all[p].rows);
            let spot = (self.top + r - k, c, p);
            let on = on.contains(&spot);
            // the selected part of an image turns into the very text that will be copied; the rest stays a picture
            let art = on.then(|| self.art(&mut d.pics, p)).flatten();
            let wide = d.pics.all[p].cols;
            let parts: Vec<(usize, usize)> = (0..cnt).map(|i| if art.is_some() { select::part(self.sel, spot, wide, spot.0 + k + i) } else { (0, 0) }).collect();
            d.pics.pixels(p);
            let now = d.pics.now(p);
            let was = self.drawn.get(&p).copied().unwrap_or(now);
            let mut write: Vec<bool> = (0..cnt).map(|i| fresh[r + i] || grown[r + i] || was != now).collect();
            drew.push((p, now));
            let lit = on && art.is_none();
            let tint = |px: &[u32]| -> Vec<u32> { px.iter().map(|p| if lit { sixels::sixel::mix(*p, blue, 80) } else { *p }).collect() };
            if h.kitty {
                let id = match self.sent.get(&(p, lit, now)) {
                    Some(id) => *id,
                    None => {
                        self.ids += 1;
                        self.sent.insert((p, lit, now), self.ids);
                        self.weight += w * rows * h.ch * 3;
                        out.extend(sixel::upload_kitty(&tint(d.pics.pixels(p)), w, rows * h.ch, self.ids));
                        self.ids
                    }
                };
                // everything but the hole: runs of rows with the same hole, left and right of it
                let mut i = 0;
                while i < cnt {
                    let n = parts[i..].iter().take_while(|q| **q == parts[i]).count();
                    let (x, y) = parts[i];
                    for (x, y) in if x < y { [(0, x), (y, wide)] } else { [(0, wide), (0, 0)] } {
                        if x < y {
                            placed += 1;
                            let (px, pw) = (x * h.cw, (y - x) * h.cw);
                            out.extend(format!("\x1b[{};{}H", r + i + 1, c + x + 1).bytes());
                            out.extend(format!("\x1b_Ga=p,q=2,C=1,i={id},p={placed},x={px},y={},w={pw},h={}\x1b\\", (k + i) * h.ch, n * h.ch).bytes());
                        }
                    }
                    i += n;
                }
            }
            // Strips are aligned to the picture, not the screen, so scrolling reuses nearly all of them.
            let mut todo: Vec<Strip> = vec![];
            let mut a = k;
            while !h.kitty && a < k + cnt {
                let b = ((a / unit + 1) * unit).min(k + cnt);
                let (i, j) = (a - k, b - k);
                // all of a fresh row; otherwise the columns that differ from the frame on screen
                let (x, y) = if fresh[r + i..r + j].contains(&true) {
                    (0, wide)
                } else if was != now {
                    let (old, new) = (d.pics.frame(p, was), d.pics.frame(p, now));
                    let (mut x, mut y) = (w, 0);
                    for l in a * h.ch..b * h.ch {
                        let (o, n) = (&old[l * w..(l + 1) * w], &new[l * w..(l + 1) * w]);
                        if let Some(f) = o.iter().zip(n).position(|(o, n)| o != n) {
                            x = x.min(f);
                            y = y.max(w - o.iter().zip(n).rev().position(|(o, n)| o != n).unwrap());
                        }
                    }
                    (x / h.cw, y.div_ceil(h.cw))
                } else {
                    (0, 0)
                };
                if x < y && !parts[i..j].iter().all(|q| q.0 <= x && q.1 >= y) {
                    todo.push((p, lit, now, a, b, x, y));
                    write[i..j].fill(true); // the strip is about to cover any art on these rows
                }
                a = b;
            }
            let new: Vec<Strip> = todo.iter().filter(|t| !self.strips.contains_key(t)).copied().collect();
            if !new.is_empty() {
                let (px, cores) = (d.pics.frame(p, now), std::thread::available_parallelism().map_or(4, |n| n.get()).min(12));
                let tint = &tint;
                let done: Vec<(Strip, Vec<u8>)> = std::thread::scope(|s| {
                    let hs: Vec<_> = new
                        .chunks(new.len().div_ceil(cores))
                        .map(|c| {
                            s.spawn(move || {
                                c.iter()
                                    .map(|&t| {
                                        let (.., a, b, x, y) = t;
                                        let cut: Vec<u32> = (a * h.ch..b * h.ch).flat_map(|l| &px[l * w + x * h.cw..l * w + y * h.cw]).copied().collect();
                                        (t, sixel::encode_dithered(&tint(&cut), (y - x) * h.cw, (b - a) * h.ch))
                                    })
                                    .collect::<Vec<_>>()
                            })
                        })
                        .collect();
                    hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
                });
                self.weight += done.iter().map(|d| d.1.len()).sum::<usize>();
                self.strips.extend(done);
            }
            for t in &todo {
                out.extend(format!("\x1b[{};{}H", r + t.3 - k + 1, c + t.5 + 1).bytes());
                out.extend(&self.strips[t]);
            }
            let Some(art) = art else { continue };
            for i in (0..cnt).filter(|i| write[*i] && parts[*i].0 < parts[*i].1) {
                let (x, y) = parts[i];
                let mut s = format!("\x1b[{};{}H", r + i + 1, c + x + 1);
                let mut was = None;
                for &(g, col) in &art.rows[k + i][x..y] {
                    let fg = Col::Rgb((col >> 16) as u8, (col >> 8) as u8, col as u8);
                    if was != Some(fg) && g != ' ' || was.is_none() {
                        sgr(&mut s, &Style { fg: Some(fg), bg: Some(art_bg), ..Default::default() }, false);
                        was = Some(fg);
                    }
                    s.push(g);
                }
                out.extend(s.bytes());
            }
        }
        self.drawn.extend(drew);
        let st = match &self.typing {
            Some(q) => format!("/{q}▏"),
            None => {
                let pct = if d.rows.len() <= page { 100 } else { self.top * 100 / (d.rows.len() - page) };
                let m = if self.msg.is_empty() { "/ search  ] [ headings  q quit" } else { &self.msg };
                format!("{}  {pct}%  {m}", d.name)
            }
        };
        let st: String = st.chars().filter(|c| !c.is_control()).take(h.cols.saturating_sub(1)).collect();
        out.extend(format!("\x1b[{};1H\x1b[0;2m\x1b[2K{st}\x1b[0m\x1b[?2026l\x1b[5n", h.rows).bytes());
        tty::write_all(1, &out);
    }
}
