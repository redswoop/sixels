//! mdsix: bat for markdown, with the pictures.
mod art;
mod code;
mod layout;
mod nav;
mod parse;
mod pics;
mod select;

use layout::{Layout, Row};
use parse::{Block, Style};
use pics::{Pics, Src};
use nav::{Go, Pick};
use select::{Sel, Spot};
use sixels::host::{self, Host};
use sixels::vt::Col;
use sixels::{sixel, tty};
use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const USAGE: &str = "mdsix: bat for markdown, with the pictures

usage: mdsix [options] [FILE | DIR | IMAGE | URL | github:OWNER/REPO]...      (- or nothing reads stdin)

  -P, --no-pager     print straight to the terminal, however long
  -p, --pager        always page (default: page when it doesn't fit)
  -w, --width N      wrap at N columns (default: the terminal, up to 100)
      --remote       fetch http(s) images (off: opening a file shouldn't phone home)
      --no-images    text only; mermaid becomes box art
      --small-heads  headings as text, not pixels
      --kitty/--sixel  force the graphics protocol
      --check-links  list local links and images that lead nowhere, and exit 1 if there are any

pager: j k space b d u g G   ] [ next/previous heading   / n N search   q quit
       o outline   l links   F files   ctrl-o or backspace goes back   e edit   + - = picture size   ? keys
       drag to select and copy (y copies again); double-click takes a word or a whole picture
       diagrams copy as mermaid, math as LaTeX, images as a link plus ASCII art (a turns art off)
       drag inside an image to cut out just that chunk, as ASCII art
       s copies the selected art as a shell script instead, in colour, and playing if the image does
       animated images play; p pauses, and then so does the art in a selection
       ctrl-click follows a link; shift-drag is your terminal's own selection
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
    url: Option<String>,
    zoom: f32,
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
    let mut check = false;
    let mut files = vec![];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-P" | "--no-pager" | "--paging=never" => o.page = Some(false),
            "-p" | "--pager" | "--paging=always" => o.page = Some(true),
            "-w" | "--width" => o.width = Some(args.next().and_then(|w| w.parse().ok()).filter(|w| *w >= 20).unwrap_or_else(|| die("--width wants a number, 20 or more"))),
            "--check-links" => check = true,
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
    if check {
        std::process::exit(check_links(&files));
    }
    let mut texts = vec![];
    for f in &files {
        let p = Path::new(f);
        let r = if f == "-" {
            let mut b = vec![];
            std::io::stdin().read_to_end(&mut b).map(|_| b).map_err(|e| e.to_string())
        } else if let Some(u) = nav::raw_url(f) {
            pics::fetch(&u)
        } else if p.is_dir() {
            Ok(vec![])
        } else {
            std::fs::read(f).map_err(|e| e.to_string())
        };
        texts.push(r.unwrap_or_else(|e| die(&format!("{f}: {e}"))));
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
    let _ = SAVED.set(saved);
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
        let dir = Path::new(f).is_dir().then(|| PathBuf::from(f));
        let mut d = if let Some(u) = nav::raw_url(f) {
            Doc::new(None, Some(u), &t, &host, th, &o)
        } else if dir.is_some() {
            Doc::new(None, None, b"", &host, th, &o)
        } else {
            Doc::new((f != "-").then(|| PathBuf::from(f)), None, &t, &host, th, &o)
        };
        d.layout(&host, &o);
        let picture = d.path.as_ref().is_some_and(|p| nav::is_image(p)); // selecting is the point, so page it
        let page = o.page.unwrap_or(picture || d.rows.len() + 1 > host.rows) || dir.is_some();
        let r = if page { pager(&mut d, &mut host, &o, dir) } else { print(&mut d, &host) };
        if !r {
            code = 130;
            break;
        }
    }
    tty::restore(&saved);
    std::process::exit(code);
}

static SAVED: std::sync::OnceLock<libc::termios> = std::sync::OnceLock::new();

fn check_links(files: &[String]) -> i32 {
    let mut bad = 0;
    for f in files {
        let p = Path::new(f);
        for f in if p.is_dir() { nav::files(p) } else { vec![p.to_path_buf()] } {
            match std::fs::read(&f) {
                Ok(t) => {
                    for l in nav::broken(&f, &parse::parse(&String::from_utf8_lossy(&t))) {
                        println!("{l}");
                        bad += 1;
                    }
                }
                Err(e) => die(&format!("{}: {e}", f.display())),
            }
        }
    }
    (bad > 0) as i32
}

impl Doc {
    fn new(path: Option<PathBuf>, url: Option<String>, text: &[u8], h: &Host, th: [u32; 18], o: &Opts) -> Doc {
        let base = path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_default();
        let mut pics = Pics::new(h.cw, h.ch, th, base, o.remote);
        pics.url = url.clone();
        let mut d = Doc {
            mtime: mtime(&path),
            name: path.as_ref().map(|p| p.display().to_string()).or(url.clone()).unwrap_or("stdin".into()),
            path, url, zoom: 1.0, blocks: vec![], pics, rows: vec![],
        };
        d.parse(text);
        d
    }
    fn parse(&mut self, text: &[u8]) {
        // a picture by itself is a page with one picture on it
        if let Some(p) = self.path.as_ref().filter(|p| nav::is_image(p)) {
            let n = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            self.pics.raw_names = true;
            self.blocks = vec![Block::Para(vec![parse::Inl::Img { alt: n.clone(), src: n, w: None }], false)];
            return;
        }
        self.blocks = parse::parse(&String::from_utf8_lossy(text));
    }
    fn layout(&mut self, h: &Host, o: &Opts) {
        if h.graphics {
            let mut s = vec![];
            layout::image_srcs(&self.blocks, &mut s);
            self.pics.preload(s);
        }
        let w = o.width.unwrap_or(100).min(h.cols.saturating_sub(1)).max(10);
        let mut l = Layout::new(&mut self.pics, h.graphics, w, h.rows.saturating_sub(3).max(4), o.big_heads);
        l.zoom = self.zoom;
        self.rows = l.run(&self.blocks);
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
            let l: String = l.chars().filter(|c| !layout::sneaky(*c)).collect();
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

const ENTER: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?1002h\x1b[?1006h";
const LEAVE: &[u8] = b"\x1b[?1002l\x1b[?1006l\x1b[?2026l\x1b[?25h\x1b[?1049l";

fn clipboard(t: &str) {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.encode(t);
    tty::write_all(1, format!("\x1b]52;c;{b}\x1b\\").as_bytes());
    // Terminal.app ignores that, and iTerm2 does until told otherwise
    if cfg!(target_os = "macos") && std::env::var_os("SSH_TTY").is_none() {
        if let Ok(mut c) = std::process::Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn() {
            let _ = c.stdin.take().unwrap().write_all(t.as_bytes());
            let _ = c.wait();
        }
    }
}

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
    pick: Option<Pick>,
    todo: Option<Todo>,
    back: Vec<(Option<Doc>, usize)>, // where we came from; no Doc means elsewhere in this one
    root: PathBuf, // what F lists
}
/// Things a key or a click asks for that need more than the pager to do.
enum Todo {
    Go(Go),
    Back,
    Edit,
    Zoom(f32),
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
fn pager(d: &mut Doc, h: &mut Host, o: &Opts, dir: Option<PathBuf>) -> bool {
    let sig = tty::signals();
    tty::write_all(1, ENTER);
    let mut p = Pager {
        top: 0, find: String::new(), typing: None, msg: String::new(), sent: HashMap::new(), weight: 0, drawn: HashMap::new(), strips: HashMap::new(),
        ids: (std::process::id() as usize & 0xfffff) << 11,
        shown: vec![], sel: None, drag: None, click: (Instant::now(), (0, 0), 0), no_art: false, artist: None, arts: HashMap::new(),
        pick: None, todo: None, back: vec![], root: dir.clone().unwrap_or(".".into()),
    };
    if dir.is_some() {
        p.list_files();
    }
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
        if ack.is_none() && inbuf.is_empty() && p.pick.is_none() {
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
                d.parse(&t);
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
            if let Some(k) = &mut p.pick {
                dirty = true;
                if let Some(go) = k.key(&t, h.rows.saturating_sub(3)) {
                    p.pick = None;
                    p.shown.clear();
                    p.todo = go.map(Todo::Go);
                    if p.todo.is_none() && d.path.is_none() && d.url.is_none() && d.rows.is_empty() {
                        break 'main; // nothing behind the list to go back to
                    }
                    p.act(d, h, o, sig);
                }
                continue;
            }
            if t.starts_with(b"\x1b[<") {
                dirty |= p.mouse(&t, d, h);
                p.act(d, h, o, sig);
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
            p.act(d, h, o, sig);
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
            b"s" => self.copy_script(d),
            b"o" | b"t" => {
                let hs = nav::heads(&d.blocks);
                let row = |b: usize| d.rows.iter().position(|r| r.block == b).unwrap_or(0);
                let at = hs.iter().rposition(|h| row(h.2) <= self.top).unwrap_or(0);
                let v = hs.iter().map(|h| (format!("{}{}", "  ".repeat(h.0 as usize - 1), h.1), Go::Row(row(h.2)))).collect();
                self.pick = Some(Pick::new("outline", v, at));
            }
            b"l" => {
                let v = nav::links(&d.blocks, false).into_iter().map(|(t, l)| (format!("{}  →  {l}", t.trim()), Go::Link(l))).collect();
                self.pick = Some(Pick::new("links", v, 0));
            }
            b"F" => self.list_files(),
            b"?" => {
                let v = USAGE.lines().skip_while(|l| !l.starts_with("pager:")).map(|l| (l.replace("pager:", "      ").trim_start().to_string(), Go::Nowhere)).collect();
                self.pick = Some(Pick::new("keys", v, 0));
            }
            b"\x0f" | b"\x7f" | b"\x08" => self.todo = Some(Todo::Back),
            b"e" => self.todo = Some(Todo::Edit),
            b"+" => self.todo = Some(Todo::Zoom(d.zoom * 1.25)),
            b"-" => self.todo = Some(Todo::Zoom(d.zoom / 1.25)),
            b"=" => self.todo = Some(Todo::Zoom(1.0)),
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

    // ---- getting around ----

    fn list_files(&mut self) {
        let v = nav::files(&self.root).into_iter().map(|p| (p.strip_prefix(&self.root).unwrap_or(&p).display().to_string(), Go::File(p.clone()))).collect();
        self.pick = Some(Pick::new(&format!("markdown in {}", self.root.display()), v, 0));
    }
    fn act(&mut self, d: &mut Doc, h: &mut Host, o: &Opts, sig: i32) {
        match self.todo.take() {
            None | Some(Todo::Go(Go::Nowhere)) => {}
            Some(Todo::Go(Go::Row(r))) => {
                self.back.push((None, self.top));
                self.top = r.min(d.rows.len().saturating_sub(h.rows.saturating_sub(1).max(1)));
            }
            Some(Todo::Go(Go::File(p))) => self.visit(p, "", d, h, o),
            Some(Todo::Go(Go::Link(l))) => self.follow(&l, d, h, o),
            Some(Todo::Back) => match self.back.pop() {
                None => self.msg = "nowhere to go back to".into(),
                Some((None, top)) => self.top = top.min(d.rows.len()),
                Some((Some(old), top)) => {
                    *d = old;
                    (d.pics.cw, d.pics.ch) = (h.cw, h.ch); // the window may have changed meanwhile
                    self.top = top;
                    self.relayout(d, h, o);
                }
            },
            Some(Todo::Zoom(z)) => {
                d.zoom = z.clamp(0.2, 6.0);
                d.pics.clear(false);
                self.relayout(d, h, o);
                self.msg = format!("pictures at {:.0}%", d.zoom * 100.0);
            }
            Some(Todo::Edit) => {
                let Some(p) = &d.path else {
                    self.msg = "no file to edit".into();
                    return;
                };
                let ed = ["VISUAL", "EDITOR"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.trim().is_empty()).unwrap_or("vi".into());
                let mut w = ed.split_whitespace();
                // a name starting with - must not read as an option
                let p = if p.to_string_lossy().starts_with('-') { Path::new(".").join(p) } else { p.clone() };
                tty::write_all(1, LEAVE);
                tty::restore(SAVED.get().unwrap());
                let r = std::process::Command::new(w.next().unwrap()).args(w).arg(p).status();
                tty::raw_mode();
                tty::write_all(1, ENTER);
                while tty::read(sig, &mut [0; 64]) > 0 {} // ctrl-c in there was not meant for us
                let was = (h.cw, h.ch);
                h.measure();
                if was != (h.cw, h.ch) {
                    d.pics.clear(false);
                    (d.pics.cw, d.pics.ch) = (h.cw, h.ch);
                }
                self.relayout(d, h, o);
                if let Err(e) = r {
                    self.msg = format!("{ed}: {e}");
                }
            }
        }
    }
    fn follow(&mut self, l: &str, d: &mut Doc, h: &Host, o: &Opts) {
        if let Some(a) = l.strip_prefix('#') {
            return self.anchor(a, d, h, true);
        }
        let (p, a) = l.split_once('#').unwrap_or((l, ""));
        if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:") {
            return self.browse(l);
        }
        // a relative link on a downloaded page is on the same site
        if let Some(u) = &d.url {
            let u = nav::join(u, p);
            if !nav::is_md(Path::new(&u)) {
                return self.browse(&u);
            }
            match pics::fetch(&u) {
                Ok(t) => self.enter(Doc::new(None, Some(u), &t, h, d.pics.th, o), a, d, h, o),
                Err(e) => self.msg = format!("{u}: {e}"),
            }
            return;
        }
        let p = String::from_utf8_lossy(&pics::unescape(p)).to_string();
        let p = d.path.as_ref().and_then(|d| d.parent()).unwrap_or(Path::new("")).join(p);
        if p.is_dir() {
            self.root = p;
            self.list_files();
        } else {
            self.visit(p, a, d, h, o);
        }
    }
    /// Open a local file here, if it's something we can show. Nothing is ever run.
    fn visit(&mut self, p: PathBuf, a: &str, d: &mut Doc, h: &Host, o: &Opts) {
        if !nav::is_md(&p) && !nav::is_image(&p) {
            self.msg = format!("not markdown: {}", p.display());
            return;
        }
        match pics::slurp(&p) {
            Ok(t) => self.enter(Doc::new(Some(p), None, &t, h, d.pics.th, o), a, d, h, o),
            Err(e) => self.msg = format!("{}: {e}", p.display()),
        }
    }
    fn enter(&mut self, new: Doc, a: &str, d: &mut Doc, h: &Host, o: &Opts) {
        let mut old = std::mem::replace(d, new);
        old.pics.clear(true);
        if !old.rows.is_empty() {
            self.back.push((Some(old), self.top));
        }
        self.top = 0;
        self.relayout(d, h, o);
        if !a.is_empty() {
            self.anchor(a, d, h, false);
        }
    }
    fn anchor(&mut self, a: &str, d: &Doc, h: &Host, remember: bool) {
        let hs = nav::heads(&d.blocks);
        let a = String::from_utf8_lossy(&pics::unescape(a)).to_lowercase();
        let row = nav::slugs(&hs).iter().position(|s| *s == a).and_then(|i| d.rows.iter().position(|r| r.block == hs[i].2));
        let Some(row) = row else {
            self.msg = format!("no heading #{a}");
            return;
        };
        if remember {
            self.back.push((None, self.top));
        }
        self.top = row.min(d.rows.len().saturating_sub(h.rows.saturating_sub(1).max(1)));
    }
    /// Hand a link to the desktop. Only kinds that open a browser or mail: file: or a custom scheme could start anything.
    fn browse(&mut self, u: &str) {
        if !["http://", "https://", "mailto:"].iter().any(|p| u.starts_with(p)) || u.contains(layout::sneaky) {
            self.msg = format!("won't open {u}");
            return;
        }
        use std::process::{Command, Stdio};
        let cmd = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let r = Command::new(cmd).arg(u).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        self.msg = match r {
            Ok(mut c) => {
                std::thread::spawn(move || c.wait()); // no zombies
                format!("opening {u}")
            }
            Err(_) => format!("no {cmd} here"),
        };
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
        if let Some(u) = url.flatten() {
            self.todo = Some(Todo::Go(Go::Link(u.to_string())));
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
        let Some(s) = self.sel else { return };
        let on: HashSet<usize> = select::spots(&d.rows, &d.pics, Some(s)).iter().map(|s| s.2).collect();
        let arts: HashMap<usize, Rc<art::Art>> = on.iter().filter_map(|&p| Some((p, self.art(&mut d.pics, p)?))).collect();
        let t = select::copy(&d.rows, &d.pics, s, &mut |p, part| arts.get(&p).map(|a| part.map_or_else(|| a.text(), |q| a.chunk(q))));
        if t.trim().is_empty() {
            self.msg = "nothing but blank there".into();
            return;
        }
        clipboard(&t);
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

    /// The selected part of one image, as something to paste into a shell.
    fn copy_script(&mut self, d: &mut Doc) {
        let on = select::spots(&d.rows, &d.pics, self.sel);
        let Some(&spot) = on.iter().find(|s| self.has_art(&d.pics, s.2)) else {
            self.msg = "select some of an image first".into();
            return;
        };
        let p = spot.2;
        let (w, cols, rows, cw, ch, fg, bg) = (d.pics.all[p].w, d.pics.all[p].cols, d.pics.all[p].rows, d.pics.cw, d.pics.ch, d.pics.th[16], d.pics.th[17]);
        let parts: Vec<_> = (0..rows).map(|k| select::part(self.sel, spot, cols, spot.0 + k)).collect();
        let Some(who) = self.artist.get_or_insert_with(art::Artist::new) else { return };
        d.pics.pixels(p);
        let reel = d.pics.reel(p);
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        let pics = &d.pics;
        let frames: Vec<(art::Art, u64)> = std::thread::scope(|s| {
            let who = &*who;
            let px: Vec<(&[u32], u64)> = reel.iter().map(|&(f, ms)| (pics.frame(p, f), ms)).collect();
            let hs: Vec<_> = px.chunks(px.len().div_ceil(cores)).map(|c| c.to_vec()).map(|c| s.spawn(move || c.into_iter().map(|(px, ms)| (who.draw(px, w, cw, ch, fg, bg), ms)).collect::<Vec<_>>())).collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        let frames: Vec<_> = frames.into_iter().map(|f| (Rc::new(f.0), f.1)).collect();
        let name = match &d.pics.all[p].src {
            Src::File(f) if !f.starts_with("data:") => f.rsplit('/').next().unwrap_or("").to_string(),
            _ => String::new(),
        };
        let t = art::script(&frames, &parts, &name, 200_000); // terminals drop clipboards much bigger than this
        clipboard(&t);
        self.msg = format!("copied a {} KB shell script{}", t.len().div_ceil(1024), if frames.len() > 1 { "; it moves" } else { "" });
    }

    fn paint(&mut self, d: &mut Doc, h: &Host) {
        if let Some(k) = &mut self.pick {
            let mut out: Vec<u8> = b"\x1b[?2026h".to_vec();
            if h.kitty && h.graphics {
                out.extend(b"\x1b_Ga=d,d=a,q=2\x1b\\");
            }
            let page = h.rows.saturating_sub(1).max(1);
            let l = k.lines(h.cols, page);
            for i in 0..page {
                out.extend(format!("\x1b[{};1H\x1b[0m\x1b[2K{}", i + 1, l.get(i).map_or("", |s| s)).bytes());
            }
            let st = nav::clip("type to filter   ↑ ↓ enter   esc", h.cols.saturating_sub(1));
            out.extend(format!("\x1b[{};1H\x1b[0;2m\x1b[2K{st}\x1b[0m\x1b[?2026l\x1b[5n", h.rows).bytes());
            tty::write_all(1, &out);
            return;
        }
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
        if self.weight > sixels::budget(192 << 20) {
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
                let m = if self.msg.is_empty() { "/ search  o outline  l links  ? keys  q quit" } else { &self.msg };
                format!("{}  {pct}%  {m}", d.name)
            }
        };
        let st: String = nav::clip(&st, h.cols.saturating_sub(1));
        out.extend(format!("\x1b[{};1H\x1b[0;2m\x1b[2K{st}\x1b[0m\x1b[?2026l\x1b[5n", h.rows).bytes());
        tty::write_all(1, &out);
    }
}
