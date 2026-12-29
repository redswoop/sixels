//! sixels: a terminal inside your terminal. Every glyph is a pixel we own, so the grid is optional.
mod draw;
mod scan;
mod sixel;
mod tty;
mod vt;

use draw::{blit_scaled, draw, Fonts, Metrics, View};
use sixel::{mix, Canvas};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};
use vt::{Row, Term};

/// Rosé Pine, used when the outer terminal won't tell us its colours.
const THEME: [u32; 18] = [
    0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4, 0x6e6a86, 0xeb6f92, 0x31748f,
    0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4, 0xe0def4, 0x191724,
];
const USAGE: &str = "sixels: a terminal in your terminal, made of pixels

usage: sixels [options] [command [args...]]

  --font FAMILY    font family (default: $SIXELS_FONT or 'JetBrains Mono')
  --px N           font size in pixels (default: match the outer terminal)
  --leader C       leader is ctrl-C (default: ])
  --kitty/--sixel  force the graphics protocol (default: sixel, then kitty)

leader keys (default ctrl-]):
  r rewind    / grep the past    o overview    b data bars    g afterglow    l lens
  + - 0 zoom  y copy screen      s screenshot  ? help         q quit
  press the leader twice to send it to the program inside
";
const SNAP_MAX: usize = 20_000;
const FRAME: Duration = Duration::from_millis(14);

struct Snap {
    t: SystemTime,
    rows: Vec<Rc<Row>>,
    cur: Option<(usize, usize, u16)>,
    weight: usize,
    enter: bool,
}

struct Host {
    cols: usize,
    rows: usize,
    cw: usize,
    ch: usize,
    kitty: bool,
    pixel_mouse: bool,
}

struct Rewind {
    idx: usize,
    pos: f32,
    query: String,
    typing: bool,
    from: usize, // where the search started
    hits: Vec<bool>,
    play: bool,
    next_play: Instant,
    cache: HashMap<usize, Rc<Canvas>>,
}

struct Overview {
    cv: Canvas,
    cw: i32,
    ch: i32,
    per: usize, // lines per column
    pitch: i32,
    first: usize,
    end: usize,
    t: f32, // 0 = live, 1 = overview
    closing: bool,
    line: usize, // line we zoom from / to
}

enum Mode {
    Live,
    Rewind(Box<Rewind>),
    Overview(Box<Overview>),
}

struct App {
    host: Host,
    fonts: Fonts,
    m: Metrics,
    w: usize,
    h: usize,
    term: Term,
    pty: i32,
    to_child: Vec<u8>,
    mode: Mode,
    leader: u8,
    lead: bool,
    zooming: bool, // just zoomed: + - 0 keep working without the leader
    help: bool,
    bars: bool,
    glow: bool,
    lens: bool,
    focused: bool,
    scroll: f32, // pixels up from the bottom
    scroll_to: f32,
    mouse: (i32, i32),
    sel: Option<((usize, usize), (usize, usize))>,
    selecting: bool,
    click: (Instant, (usize, usize), u8),
    snaps: Vec<Snap>,
    snap_dirty: bool,
    entered: bool,
    glow_rows: Vec<Rc<Row>>,
    glow_top: usize,
    heat: HashMap<(usize, usize), Instant>, // keyed by absolute line
    prev: Option<Canvas>,
    msg: Option<(String, Instant)>,
    status: String,
    dirty: bool,
    host_modes: (bool, bool),
    quit: bool,
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let mut family = std::env::var("SIXELS_FONT").unwrap_or("JetBrains Mono".into());
    let (mut px, mut leader, mut proto) = (None, 0x1d, None);
    let die = |m: &str| -> ! {
        eprintln!("sixels: {m}");
        std::process::exit(2)
    };
    while let Some(a) = args.next_if(|a| a.starts_with('-')) {
        let mut val = || args.next().unwrap_or_else(|| die("missing option value"));
        match a.as_str() {
            "--font" => family = val(),
            "--px" => px = Some(val().parse::<f32>().ok().filter(|p| (4.0..=200.0).contains(p)).unwrap_or_else(|| die("--px wants 4 to 200"))),
            "--leader" => leader = val().bytes().next().unwrap_or(b']') & 0x1f,
            "--kitty" => proto = Some(true),
            "--sixel" => proto = Some(false),
            "--" => break,
            "-h" | "--help" => return print!("{USAGE}"),
            _ => die(&format!("unknown option {a} (try --help)")),
        }
    }
    let mut cmd: Vec<String> = args.collect();
    if cmd.is_empty() {
        cmd.push(std::env::var("SHELL").unwrap_or("/bin/sh".into()));
    }
    let fonts = Fonts::new(&family).unwrap_or_else(|e| die(&e));
    let Some(saved) = tty::raw_mode() else { die("stdin is not a terminal") };
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        tty::write_all(1, RESET);
        tty::restore(&saved);
        hook(i);
    }));
    let code = match probe(proto) {
        Ok((host, theme)) => run(host, theme, fonts, px, leader, &cmd),
        Err(e) => Err(e),
    };
    tty::restore(&saved);
    match code {
        Ok(c) => std::process::exit(c),
        Err(e) => die(&e),
    }
}

const RESET: &[u8] =
    b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[?2026l\x1b[?1003l\x1b[?1006l\x1b[?1016l\x1b[?1004l\x1b[?2004l\x1b[?1l\x1b>\x1b[?25h\x1b[?1049l";

/// Ask the outer terminal who it is: graphics protocol, cell size, colours, pixel mouse.
fn probe(proto: Option<bool>) -> Result<(Host, [u32; 18]), String> {
    let mut q = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c\x1b[16t\x1b[?1016$p\x1b]10;?\x1b\\\x1b]11;?\x1b\\".to_vec();
    (0..16).for_each(|i| q.extend(format!("\x1b]4;{i};?\x1b\\").bytes()));
    q.extend(b"\x1b[5n");
    tty::write_all(1, &q);
    let (mut buf, mut theme, mut cell) = (vec![], THEME, (0, 0));
    let (mut six, mut kit, mut pixel_mouse) = (false, false, false);
    let end = Instant::now() + Duration::from_millis(1500);
    'wait: while let Some(left) = end.checked_duration_since(Instant::now()) {
        let mut p = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, left.as_millis() as i32 + 1) };
        if p.revents == 0 {
            break;
        }
        let mut b = [0; 4096];
        let n = tty::read(0, &mut b);
        if n <= 0 {
            break;
        }
        buf.extend(&b[..n as usize]);
        while let Some(n) = tty::token(&buf) {
            let t: Vec<u8> = buf.drain(..n).collect();
            let s = String::from_utf8_lossy(&t).to_string();
            if s == "\x1b[0n" {
                break 'wait;
            } else if let Some(a) = s.strip_prefix("\x1b[?").and_then(|s| s.strip_suffix('c')) {
                six = a.split(';').skip(1).any(|x| x == "4");
            } else if s.starts_with("\x1b_Gi=31;OK") {
                kit = true;
            } else if let Some(a) = s.strip_prefix("\x1b[6;").and_then(|s| s.strip_suffix('t')) {
                if let Some((h, w)) = a.split_once(';') {
                    cell = (w.parse().unwrap_or(0), h.parse().unwrap_or(0));
                }
            } else if s.starts_with("\x1b[?1016;") {
                pixel_mouse = matches!(s.as_bytes().get(8), Some(b'1' | b'2'));
            } else if let Some((k, c)) = s.strip_prefix("\x1b]").and_then(|s| s.split_once(";rgb:")) {
                let v: Vec<u32> = c
                    .trim_end_matches(['\x07', '\x1b', '\\'])
                    .split('/')
                    .filter_map(|x| u32::from_str_radix(x.get(..2)?, 16).ok())
                    .collect();
                let slot = match k {
                    "10" => Some(16),
                    "11" => Some(17),
                    _ => k.strip_prefix("4;").and_then(|n| n.parse::<usize>().ok()).filter(|n| *n < 16),
                };
                if let (Some(i), &[r, g, b]) = (slot, &v[..]) {
                    theme[i] = r << 16 | g << 8 | b;
                }
            }
        }
    }
    let kitty = match proto {
        Some(k) => k,
        None if six => false,
        None if kit => true,
        None => {
            return Err("this terminal speaks neither sixel nor kitty graphics.\n  foot, xterm -ti vt340, WezTerm and Windows Terminal do sixel; Ghostty and kitty do kitty.\n  (--sixel or --kitty forces it anyway)".into())
        }
    };
    let mut host = Host { cols: 0, rows: 0, cw: cell.0, ch: cell.1, kitty, pixel_mouse };
    measure(&mut host);
    if host.cw == 0 || host.ch == 0 {
        return Err("the terminal won't say how big its cells are in pixels".into());
    }
    if host.cols < 10 || host.rows < 4 {
        return Err("the window is too small".into());
    }
    Ok((host, theme))
}

fn measure(h: &mut Host) {
    let w = tty::host_size();
    h.cols = w.ws_col as usize;
    h.rows = w.ws_row as usize;
    if w.ws_xpixel > 0 && w.ws_ypixel > 0 && w.ws_col > 0 && w.ws_row > 0 {
        h.cw = (w.ws_xpixel / w.ws_col) as usize;
        h.ch = (w.ws_ypixel / w.ws_row) as usize;
    }
}
fn canvas_size(h: &Host) -> (usize, usize) {
    // The bottom row stays real text: it is our status line, and it stops sixels from scrolling the host.
    (h.cols * h.cw, (h.rows.max(2) - 1) * h.ch / 6 * 6)
}

fn run(host: Host, theme: [u32; 18], fonts: Fonts, px: Option<f32>, leader: u8, cmd: &[String]) -> Result<i32, String> {
    let (w, h) = canvas_size(&host);
    let m = fonts.metrics(px.unwrap_or_else(|| fonts.fit(host.ch as i32)));
    let (cols, rows) = ((w / m.cw as usize).max(2), (h / m.ch as usize).max(2));
    let sig = tty::signals();
    let (pty, pid) = tty::spawn(cmd, cols, rows, m.cw as usize, m.ch as usize);
    let mut s = "\x1b[?1049h\x1b[2J\x1b[?25l\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?2004h".to_string();
    if host.pixel_mouse {
        s += "\x1b[?1016h";
    }
    tty::write_all(1, s.as_bytes());
    let now = Instant::now();
    let mut a = App {
        term: Term::new(cols, rows, m.cw as usize, m.ch as usize, theme),
        host, fonts, m, w, h, pty, to_child: vec![], mode: Mode::Live, leader, lead: false, zooming: false, help: false,
        bars: false, glow: false, lens: false, focused: true, scroll: 0.0, scroll_to: 0.0, mouse: (0, 0),
        sel: None, selecting: false, click: (now, (0, 0), 0), snaps: vec![], snap_dirty: true,
        entered: false, glow_rows: vec![], glow_top: 0, heat: HashMap::new(), prev: None, msg: None,
        status: String::new(), dirty: true, host_modes: (false, false), quit: false,
    };
    let mut parser = vte::Parser::new();
    let mut inbuf: Vec<u8> = vec![];
    let mut in_at = now;
    let mut paste = false;
    let (mut ack, mut last_frame, mut last_snap) = (None::<Instant>, now - FRAME, now - FRAME);
    let mut sync_at: Option<Instant> = None;
    let mut buf = vec![0u8; 1 << 16];
    let mut child_gone = false;
    while !a.quit {
        let anim = a.animating();
        let wait = if a.dirty || anim || a.snap_dirty || !inbuf.is_empty() {
            if ack.is_some() { 30 } else { (FRAME.saturating_sub(last_frame.elapsed()).as_millis() as i32).max(1) }
        } else if a.msg.is_some() {
            200
        } else {
            -1
        };
        let mut p = [
            libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: pty, events: libc::POLLIN | if a.to_child.is_empty() { 0 } else { libc::POLLOUT }, revents: 0 },
            libc::pollfd { fd: sig, events: libc::POLLIN, revents: 0 },
        ];
        unsafe { libc::poll(p.as_mut_ptr(), 3, wait) };
        if p[2].revents != 0 {
            let n = tty::read(sig, &mut buf);
            for b in &buf[..n.max(0) as usize] {
                if *b == b'q' { a.quit = true } else { a.host_resized() }
            }
        }
        if p[1].revents & libc::POLLOUT != 0 {
            let n = unsafe { libc::write(pty, a.to_child.as_ptr() as _, a.to_child.len()) };
            if n > 0 {
                a.to_child.drain(..n as usize);
            }
        }
        if p[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_millis(7) {
                let n = tty::read(pty, &mut buf);
                if n <= 0 {
                    child_gone = n == 0 || !tty::would_block();
                    break;
                }
                parser.advance(&mut a.term, &buf[..n as usize]);
                a.dirty = true;
                a.snap_dirty = true;
            }
            a.to_child.append(&mut a.term.out);
            let h = std::mem::take(&mut a.term.host);
            if !h.is_empty() {
                tty::write_all(1, &h);
            }
            if child_gone {
                a.quit = true;
            }
        }
        if p[0].revents != 0 {
            let n = tty::read(0, &mut buf);
            if n > 0 {
                inbuf.extend(&buf[..n as usize]);
                in_at = Instant::now();
            } else if n == 0 || !tty::would_block() {
                a.quit = true;
            }
        }
        while !inbuf.is_empty() {
            let n = match tty::token(&inbuf) {
                Some(n) => n,
                None if in_at.elapsed() > Duration::from_millis(30) => if inbuf[0] == 0x1b { 1 } else { inbuf.len() },
                None => break,
            };
            let t: Vec<u8> = inbuf.drain(..n).collect();
            match &t[..] {
                b"\x1b[0n" => ack = None,
                b"\x1b[200~" | b"\x1b[201~" => {
                    paste = t[4] == b'0';
                    if a.term.bracketed && matches!(a.mode, Mode::Live) {
                        a.to_child.extend(&t);
                    }
                }
                _ if paste => match &mut a.mode {
                    Mode::Live => a.to_child.extend(&t),
                    Mode::Rewind(r) if r.typing && t[0] >= 32 => {
                        r.query.push_str(&String::from_utf8_lossy(&t));
                        a.search();
                    }
                    _ => {}
                },
                _ => a.input(&t),
            }
        }
        if a.snap_dirty && !a.term.sync && last_snap.elapsed() > Duration::from_millis(33) {
            a.snapshot();
            last_snap = Instant::now();
        }
        if a.msg.as_ref().is_some_and(|m| m.1.elapsed() > Duration::from_secs(3)) {
            a.msg = None;
            a.dirty = true;
        }
        if !a.term.sync {
            sync_at = None;
        } else if sync_at.is_none() {
            sync_at = Some(Instant::now());
        }
        let held = sync_at.is_some_and(|t| t.elapsed() < Duration::from_millis(200)) && matches!(a.mode, Mode::Live);
        if ack.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            ack = None;
        }
        if (a.dirty || a.animating()) && !held && ack.is_none() && last_frame.elapsed() >= FRAME {
            last_frame = Instant::now();
            a.dirty = false;
            if a.frame() {
                ack = Some(Instant::now());
            }
        }
    }
    tty::write_all(1, RESET);
    let mut st = 0;
    unsafe {
        if !child_gone {
            libc::kill(pid, libc::SIGHUP);
        }
        libc::close(pty);
        for _ in 0..50 {
            if libc::waitpid(pid, &mut st, libc::WNOHANG) != 0 {
                break;
            }
            libc::usleep(10_000);
        }
    }
    Ok(if libc::WIFEXITED(st) { libc::WEXITSTATUS(st) } else { 128 + libc::WTERMSIG(st) })
}

/// Final byte plus numeric params of a CSI/SS3 key: arrows come out as ('A', [..]) either way.
fn key(t: &[u8]) -> (u8, Vec<usize>) {
    if t.len() > 2 && t[0] == 0x1b && (t[1] == b'[' || t[1] == b'O') {
        let ps = std::str::from_utf8(&t[2..t.len() - 1]).unwrap_or("");
        (t[t.len() - 1], ps.split(';').map(|s| s.parse().unwrap_or(0)).collect())
    } else {
        (0, vec![])
    }
}
fn ease(cur: &mut f32, to: f32, k: f32, eps: f32) {
    *cur += (to - *cur) * k;
    if (*cur - to).abs() < eps {
        *cur = to;
    }
}

impl App {
    fn animating(&self) -> bool {
        self.scroll != self.scroll_to
            || !self.heat.is_empty()
            || match &self.mode {
                Mode::Live => false,
                Mode::Rewind(r) => r.pos != r.idx as f32 || r.play,
                Mode::Overview(o) => o.closing || o.t < 1.0,
            }
    }
    fn say(&mut self, s: impl Into<String>) {
        self.msg = Some((s.into(), Instant::now()));
        self.dirty = true;
    }
    fn copy(&mut self, s: &str) {
        use base64::Engine;
        let b = base64::engine::general_purpose::STANDARD.encode(s);
        tty::write_all(1, format!("\x1b]52;c;{b}\x1b\\").as_bytes());
        self.say(format!("copied {} chars", s.chars().count()));
    }

    fn host_resized(&mut self) {
        measure(&mut self.host);
        if self.host.cols < 10 || self.host.rows < 4 {
            return;
        }
        (self.w, self.h) = canvas_size(&self.host);
        tty::write_all(1, b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[2J");
        self.prev = None;
        self.status.clear();
        self.relayout();
    }
    fn relayout(&mut self) {
        let (cols, rows) = ((self.w / self.m.cw as usize).max(2), (self.h / self.m.ch as usize).max(2));
        self.term.resize(cols, rows, self.m.cw as usize, self.m.ch as usize);
        tty::set_size(self.pty, cols, rows, self.m.cw as usize, self.m.ch as usize);
        self.sel = None;
        self.heat.clear();
        self.glow_rows.clear();
        self.scroll = 0.0;
        self.scroll_to = 0.0;
        if let Mode::Rewind(r) = &mut self.mode {
            r.cache.clear();
        }
        if matches!(self.mode, Mode::Overview(_)) {
            self.mode = Mode::Live;
        }
        self.dirty = true;
        self.snap_dirty = true;
    }
    fn zoom(&mut self, d: f32) {
        let px = if d == 0.0 { self.fonts.fit(self.host.ch as i32) } else { (self.m.px + d).clamp(5.0, 96.0) };
        let m = self.fonts.metrics(px);
        if self.w as i32 / m.cw >= 10 && self.h as i32 / m.ch >= 3 {
            self.m = m;
            self.relayout();
            self.say(format!("{px}px, {}x{}", self.term.cols, self.term.rows));
        }
    }

    fn snapshot(&mut self) {
        self.snap_dirty = false;
        let t = &self.term;
        let cur = t.cursor_on.then_some((t.r, t.c, t.cursor_shape));
        let weight = match self.snaps.last() {
            Some(l) => {
                let n = t.screen.iter().enumerate().filter(|(i, r)| !l.rows.get(*i).is_some_and(|o| Rc::ptr_eq(o, r))).count();
                if n == 0 && l.rows.len() == t.screen.len() && !self.entered {
                    return;
                }
                n
            }
            None => 1,
        };
        self.snaps.push(Snap { t: SystemTime::now(), rows: t.screen.clone(), cur, weight, enter: std::mem::take(&mut self.entered) });
        if self.snaps.len() > SNAP_MAX {
            let n = SNAP_MAX / 10;
            self.snaps.drain(..n);
            if let Mode::Rewind(r) = &mut self.mode {
                r.idx = r.idx.saturating_sub(n);
                r.from = r.from.saturating_sub(n);
                r.pos = r.idx as f32;
                r.cache.clear();
                r.hits.drain(..n.min(r.hits.len()));
            }
        }
        if matches!(self.mode, Mode::Rewind(_)) {
            self.dirty = true; // the timeline grew
        }
    }

    // ---- input ----

    fn input(&mut self, t: &[u8]) {
        if t == b"\x1b[I" || t == b"\x1b[O" {
            self.focused = t[2] == b'I';
            if self.term.focus {
                self.to_child.extend(t);
            }
            self.dirty = true;
            return;
        }
        if t.starts_with(b"\x1b[<") {
            let s = std::str::from_utf8(&t[3..t.len() - 1]).unwrap_or("");
            let v: Vec<i32> = s.split(';').filter_map(|x| x.parse().ok()).collect();
            if let [b, x, y] = v[..] {
                self.mouse = if self.host.pixel_mouse {
                    (x, y)
                } else {
                    let (cw, ch) = (self.host.cw as i32, self.host.ch as i32);
                    (x * cw - cw / 2, y * ch - ch / 2)
                };
                self.mouse_event(b as u8, t[t.len() - 1] == b'M');
            }
            return;
        }
        // Late answers to our own probe are not keystrokes.
        if matches!(t.get(..2), Some(b"\x1b]" | b"\x1b_" | b"\x1bP")) {
            return;
        }
        if self.help {
            self.help = false;
            self.dirty = true;
            return;
        }
        let again = std::mem::take(&mut self.zooming) && matches!(t, b"+" | b"=" | b"-" | b"0");
        if self.lead || again {
            self.lead = false;
            self.dirty = true;
            return self.leader_key(t);
        }
        if t == [self.leader] {
            self.lead = true;
            self.dirty = true;
            return;
        }
        match self.mode {
            Mode::Live => {
                match key(t) {
                    (b'~', p) if p.len() == 2 && p[1] == 2 && (p[0] == 5 || p[0] == 6) => {
                        let d = (self.term.rows as i32 - 2) * self.m.ch;
                        return self.scroll_by(if p[0] == 5 { d } else { -d } as f32);
                    }
                    _ => {}
                }
                if t == b"\r" && !self.term.is_alt() {
                    self.entered = true;
                }
                // no repaint unless we must: an empty frame here would delay the echo by a whole tick
                self.dirty |= self.sel.take().is_some() || self.scroll_to != 0.0;
                self.scroll_to = 0.0;
                self.to_child.extend(t);
            }
            Mode::Rewind(_) => self.rewind_key(t),
            Mode::Overview(_) => match (t, key(t).0) {
                (b"\x1b" | b"q" | b"o", _) => self.close_overview(None),
                (b"\r", _) => self.overview_pick(),
                _ => {}
            },
        }
    }
    fn leader_key(&mut self, t: &[u8]) {
        if t == [self.leader] {
            self.to_child.push(self.leader);
            return;
        }
        let flag = |b: &mut bool| {
            *b = !*b;
            if *b { "on" } else { "off" }
        };
        match t {
            b"r" => self.enter_rewind(false),
            b"/" => self.enter_rewind(true),
            b"o" => self.open_overview(),
            b"b" => {
                let s = flag(&mut self.bars);
                self.say(format!("data bars {s}"));
            }
            b"g" => {
                let s = flag(&mut self.glow);
                self.glow_rows.clear();
                self.heat.clear();
                self.say(format!("afterglow {s}"));
            }
            b"l" => {
                let s = flag(&mut self.lens);
                self.say(format!("lens {s}"));
            }
            b"+" | b"=" | b"-" => {
                self.zoom(if t == b"-" { -1.0 } else { 1.0 });
                self.zooming = true;
            }
            b"0" => self.zoom(0.0),
            b"y" => {
                let rows = match &self.mode {
                    Mode::Rewind(r) => &self.snaps[r.idx].rows,
                    _ => &self.term.screen,
                };
                let s = screen_text(rows);
                self.copy(&s);
            }
            b"s" => self.shot(),
            b"?" => self.help = true,
            b"q" => self.quit = true,
            _ => {}
        }
    }
    fn shot(&mut self) {
        let Some(cv) = &self.prev else { return };
        let ts = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis();
        let name = format!("sixels-{ts}.png");
        let r = (|| -> Result<String, Box<dyn std::error::Error>> {
            let path = std::env::current_dir()?.join(&name);
            let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&path)?), cv.w as u32, cv.h as u32);
            e.set_color(png::ColorType::Rgb);
            e.write_header()?.write_image_data(&cv.px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect::<Vec<_>>())?;
            Ok(path.display().to_string())
        })();
        self.say(match r {
            Ok(p) => format!("saved {p}"),
            Err(e) => format!("screenshot failed: {e}"),
        });
    }

    fn scroll_by(&mut self, d: f32) {
        let max = if self.term.is_alt() { 0.0 } else { self.term.hist.len() as f32 * self.m.ch as f32 };
        self.scroll_to = (self.scroll_to + d).clamp(0.0, max);
        self.dirty = true;
    }
    /// (absolute line, column) under the pointer
    fn at_mouse(&self) -> (usize, usize) {
        let y = self.mouse.1.clamp(0, self.term.rows as i32 * self.m.ch - 1) as f32 - self.scroll;
        let l = self.term.top_abs() as i64 + (y / self.m.ch as f32).floor() as i64;
        (l.max(0) as usize, (self.mouse.0.max(0) / self.m.cw).min(self.term.cols as i32 - 1) as usize)
    }
    fn mouse_event(&mut self, b: u8, press: bool) {
        let (motion, wheel, base) = (b & 32 != 0, b & 64 != 0, b & 3);
        let moved_only = motion && base == 3;
        if self.lens {
            self.dirty = true;
        }
        if wheel && b & 16 != 0 {
            if press && base < 2 {
                self.zoom(if base == 0 { 1.0 } else { -1.0 });
            }
            return;
        }
        match &mut self.mode {
            Mode::Overview(o) => {
                if o.t == 1.0 && !o.closing && press && b == 0 {
                    self.overview_pick();
                }
                self.dirty = true;
                return;
            }
            Mode::Rewind(_) => {
                if wheel && press && base < 2 {
                    self.step(if base == 0 { -1 } else { 1 });
                } else if press && base == 0 && !wheel && self.mouse.1 > self.h as i32 - 70 {
                    let n = self.snaps.len();
                    let i = self.mouse.0.max(0) as usize * n / self.w;
                    self.seek(i.min(n - 1));
                }
                return;
            }
            Mode::Live => {}
        }
        let force = b & 12 != 0; // shift or alt: ours, not the app's
        if self.term.mouse != 0 && !force && !self.selecting && self.scroll_to == 0.0 {
            let want = match self.term.mouse {
                9 => press && !motion,
                1000 => !motion,
                1002 => !motion || base != 3,
                _ => true,
            };
            if want {
                let c = (self.mouse.0.max(0) / self.m.cw).min(self.term.cols as i32 - 1) + 1;
                let r = (self.mouse.1.max(0) / self.m.ch).min(self.term.rows as i32 - 1) + 1;
                if self.term.sgr_mouse {
                    self.to_child.extend(format!("\x1b[<{b};{c};{r}{}", if press { 'M' } else { 'm' }).bytes());
                } else if c < 224 && r < 224 {
                    let b = if press { b } else { b | 3 };
                    self.to_child.extend([0x1b, b'[', b'M', b + 32, c as u8 + 32, r as u8 + 32]);
                }
            }
            return;
        }
        if wheel {
            if press && base < 2 {
                if self.term.is_alt() {
                    if self.term.alt_scroll {
                        let k: &[u8] = match (self.term.app_cursor, base) {
                            (true, 0) => b"\x1bOA",
                            (true, _) => b"\x1bOB",
                            (_, 0) => b"\x1b[A",
                            _ => b"\x1b[B",
                        };
                        (0..3).for_each(|_| self.to_child.extend(k));
                    }
                } else {
                    let d = 3.0 * self.m.ch as f32;
                    self.scroll_by(if base == 0 { d } else { -d });
                }
            }
            return;
        }
        if moved_only || base != 0 {
            return;
        }
        let at = self.at_mouse();
        if press && !motion {
            let n = if self.click.0.elapsed() < Duration::from_millis(350) && self.click.1 == at { self.click.2 % 3 + 1 } else { 1 };
            self.click = (Instant::now(), at, n);
            self.selecting = true;
            self.sel = match (n, self.term.line(at.0)) {
                (2, Some(row)) => {
                    let word = |c: usize| row.cells.get(c).is_some_and(|c| c.ch != ' ' && !"\"'`()[]{}<>|,;│".contains(c.ch));
                    let (mut x, mut y) = (at.1, at.1);
                    if word(at.1) {
                        while x > 0 && word(x - 1) {
                            x -= 1;
                        }
                        while word(y + 1) {
                            y += 1;
                        }
                    }
                    Some(((at.0, x), (at.0, y)))
                }
                (3, _) => Some(((at.0, 0), (at.0, self.term.cols - 1))),
                _ => None,
            };
        } else if self.selecting && motion {
            let from = self.click.1;
            if at != from || self.sel.is_some() {
                self.sel = Some((from, at));
            }
        } else if self.selecting {
            self.selecting = false;
            if let Some(s) = self.sel {
                let s = self.sel_text(s);
                if !s.is_empty() {
                    self.copy(&s);
                }
            }
        }
        self.dirty = true;
    }
    fn sel_text(&self, (a, b): ((usize, usize), (usize, usize))) -> String {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let mut s = String::new();
        for l in a.0..=b.0 {
            let Some(row) = self.term.line(l) else { continue };
            let t = row.text(if l == a.0 { a.1 } else { 0 }, if l == b.0 { b.1 + 1 } else { usize::MAX });
            if row.wrapped && l < b.0 {
                s += &t;
            } else {
                s += t.trim_end();
                if l < b.0 {
                    s.push('\n');
                }
            }
        }
        s
    }

    // ---- rewind ----

    fn enter_rewind(&mut self, typing: bool) {
        self.snapshot();
        if self.snaps.is_empty() {
            return;
        }
        if let Mode::Rewind(r) = &mut self.mode {
            r.typing = typing;
            r.from = r.idx;
            return;
        }
        let idx = self.snaps.len() - 1;
        self.mode = Mode::Rewind(Box::new(Rewind {
            idx, pos: idx as f32, query: String::new(), typing, from: idx, hits: vec![], play: false,
            next_play: Instant::now(), cache: HashMap::new(),
        }));
    }
    fn seek(&mut self, i: usize) {
        if let Mode::Rewind(r) = &mut self.mode {
            r.idx = i.min(self.snaps.len() - 1);
            r.pos = r.pos.clamp(r.idx as f32 - 5.0, r.idx as f32 + 5.0);
            self.dirty = true;
        }
    }
    fn step(&mut self, d: i64) {
        if let Mode::Rewind(r) = &self.mode {
            self.seek((r.idx as i64 + d).max(0) as usize);
        }
    }
    /// Which frames contain the query? Rows are shared between frames, so each distinct row is scanned once.
    fn search(&mut self) {
        let Mode::Rewind(r) = &mut self.mode else { return };
        r.cache.clear();
        let q: Vec<char> = r.query.chars().collect();
        let mut memo: HashMap<*const Row, bool> = HashMap::new();
        r.hits = if q.is_empty() {
            vec![]
        } else {
            self.snaps
                .iter()
                .map(|s| s.rows.iter().any(|row| *memo.entry(Rc::as_ptr(row)).or_insert_with(|| !scan::find(row, &q).is_empty())))
                .collect()
        };
        let to = r.hits.iter().take(r.from + 1).rposition(|h| *h).unwrap_or(r.from);
        self.seek(to);
    }
    /// Jump to the previous/next stretch of time in which the match was on screen.
    fn next_hit(&mut self, older: bool) {
        let Mode::Rewind(r) = &self.mode else { return };
        let h = |i: usize| r.hits.get(i).copied().unwrap_or(false);
        let mut i = r.idx;
        let found = if older {
            while i > 0 && h(i) {
                i -= 1;
            }
            (0..=i).rev().find(|&i| h(i))
        } else {
            while i < r.hits.len() && h(i) {
                i += 1;
            }
            (i..r.hits.len()).find(|&i| h(i)).map(|mut i| {
                while h(i + 1) {
                    i += 1;
                }
                i
            })
        };
        match found {
            Some(i) => self.seek(i),
            None => self.say(if older { "no earlier match" } else { "no later match" }),
        }
    }
    fn rewind_key(&mut self, t: &[u8]) {
        self.dirty = true;
        let n = self.snaps.len();
        let Mode::Rewind(r) = &mut self.mode else { return };
        let k = key(t).0;
        if r.typing {
            match t {
                b"\x1b" => {
                    r.typing = false;
                    r.query.clear();
                    self.search();
                }
                b"\r" => r.typing = false,
                b"\x7f" | b"\x08" => {
                    r.query.pop();
                    self.search();
                }
                b"\x15" => {
                    r.query.clear();
                    self.search();
                }
                _ if k == b'A' => self.next_hit(true),
                _ if k == b'B' => self.next_hit(false),
                _ if t[0] >= 32 => {
                    r.query.push_str(&String::from_utf8_lossy(t));
                    self.search();
                }
                _ => {}
            }
            return;
        }
        let idx = r.idx;
        let cmd = |i: usize, s: &Vec<Snap>| i > 0 && s[i].enter;
        match (t, k) {
            (b"\x1b" | b"q" | b"r" | b"\r", _) => {
                self.mode = Mode::Live;
            }
            (b" ", _) => {
                r.play = !r.play;
                r.next_play = Instant::now();
                if r.play && r.idx + 1 == n {
                    r.idx = 0;
                    r.pos = 0.0;
                }
            }
            (b"/", _) => {
                r.typing = true;
                r.from = n - 1;
            }
            (b"n", _) => self.next_hit(true),
            (b"N", _) => self.next_hit(false),
            (b"y", _) => {
                let s = screen_text(&self.snaps[idx].rows);
                self.copy(&s);
            }
            (b"h", _) | (_, b'D') => self.step(-1),
            (b"l", _) | (_, b'C') => self.step(1),
            (b"H", _) => self.step(-20),
            (b"L", _) => self.step(20),
            (b"k", _) | (_, b'A') => {
                let i = (0..idx).rev().find(|&i| cmd(i, &self.snaps)).unwrap_or(0);
                self.seek(i);
            }
            (b"j", _) | (_, b'B') => {
                let i = (idx + 1..n).find(|&i| cmd(i, &self.snaps)).unwrap_or(n - 1);
                self.seek(i);
            }
            (b"g", _) | (_, b'H') => self.seek(0),
            (b"G", _) | (_, b'F') => self.seek(n - 1),
            _ => {}
        }
    }

    // ---- overview ----

    fn open_overview(&mut self) {
        let t = &self.term;
        let end = t.top_abs() + t.screen.iter().rposition(|r| r.trimmed_len() > 0).map_or(1, |i| i + 1);
        let n = end - t.hist_base;
        let (w, h) = (self.w as i32, self.h as i32);
        let gap = 10;
        let widest = (t.hist_base..end).filter_map(|l| t.line(l)).map(|r| r.cells.len().min(r.trimmed_len())).max().unwrap_or(0).max(20) as i32;
        let cap = |cw: i32, ch: i32| ((w + gap) / (widest * cw + gap)).max(0) as usize * (h / ch) as usize;
        let fonts: Vec<Metrics> = [10.0, 9.0, 8.0, 7.0, 6.0, 5.0].iter().map(|p| self.fonts.metrics(*p)).filter(|m| m.px < self.m.px).collect();
        let pick = fonts.iter().find(|m| cap(m.cw, m.ch) >= n).copied();
        // past legibility, each character becomes a small block: you navigate by shape and colour
        let (cw, ch) = pick.map(|m| (m.cw, m.ch)).unwrap_or_else(|| {
            [(2, 4), (2, 3), (1, 2)].into_iter().find(|&(a, b)| cap(a, b) >= n).unwrap_or((1, 2))
        });
        let per = (h / ch) as usize;
        let first = end - n.min(cap(cw, ch).max(per));
        let pitch = widest * cw + gap;
        let th = t.theme;
        let mut cv = Canvas::new(self.w, self.h, th[17]);
        for (col, a) in (first..end).step_by(per).enumerate() {
            let rows: Vec<Rc<Row>> = (a..(a + per).min(end)).filter_map(|l| t.line(l).cloned()).collect();
            let ox = col as i32 * pitch;
            if let Some(m) = pick {
                draw(&mut cv, &mut self.fonts, &View { rows, ..Default::default() }, m, ox, 0, &th, &t.images);
                continue;
            }
            for (r, row) in rows.iter().enumerate() {
                for (c, x) in row.cells.iter().enumerate() {
                    let (px, py) = (ox + c as i32 * cw, r as i32 * ch);
                    let bg = draw::resolve(x.bg, th[17], &th);
                    if bg != th[17] {
                        cv.rect(px, py, cw, ch, bg);
                    }
                    if x.img != 0 {
                        cv.rect(px, py, cw, ch, th[5]);
                    } else if x.ch != ' ' {
                        cv.blend_rect(px, py, cw, (ch - 1).max(1), draw::resolve(x.fg, th[16], &th), 170);
                    }
                }
            }
            cv.rect(ox + pitch - gap / 2, 0, 1, h, mix(th[17], th[16], 40));
        }
        let line = (t.top_abs() - (self.scroll as usize / self.m.ch as usize)).clamp(first, end - 1);
        self.mode = Mode::Overview(Box::new(Overview { cv, cw, ch, per, pitch, first, end, t: 0.0, closing: false, line }));
        self.dirty = true;
    }
    fn overview_line(&self, o: &Overview) -> usize {
        let col = (self.mouse.0.max(0) / o.pitch) as usize;
        let r = ((self.mouse.1.max(0) / o.ch) as usize).min(o.per - 1);
        (o.first + col * o.per + r).min(o.end - 1)
    }
    fn overview_pick(&mut self) {
        let Mode::Overview(o) = &self.mode else { return };
        let l = self.overview_line(o);
        self.close_overview(Some(l));
    }
    fn close_overview(&mut self, to: Option<usize>) {
        if let Some(l) = to {
            let top = l.saturating_sub(self.term.rows / 2);
            let s = self.term.top_abs().saturating_sub(top).min(self.term.hist.len());
            self.scroll = if self.term.is_alt() { 0.0 } else { (s * self.m.ch as usize) as f32 };
            self.scroll_to = self.scroll;
        }
        let top = self.term.top_abs() - self.scroll as usize / self.m.ch as usize;
        if let Mode::Overview(o) = &mut self.mode {
            o.closing = true;
            o.line = top.clamp(o.first, o.end - 1);
        }
        self.dirty = true;
    }

    // ---- painting ----

    fn live_view(&mut self) -> View {
        let t = &self.term;
        let up = (self.scroll / self.m.ch as f32).ceil() as usize;
        let up = up.min(t.hist.len());
        let first = t.top_abs() - up;
        let rows: Vec<Rc<Row>> = (first..t.top_abs() + t.rows).take(t.rows + 1).filter_map(|l| t.line(l).cloned()).collect();
        let mut v = View { oy: self.scroll as i32 - up as i32 * self.m.ch, ..Default::default() };
        if t.cursor_on {
            v.cursor = Some((t.r + up, t.c, if self.focused { t.cursor_shape } else { 99 }));
        }
        if let Some((a, b)) = self.sel {
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            for r in 0..rows.len() {
                let l = first + r;
                if l >= a.0 && l <= b.0 {
                    v.sel.push((r, if l == a.0 { a.1 } else { 0 }, if l == b.0 { b.1 + 1 } else { t.cols }));
                }
            }
        }
        if self.bars {
            v.bars = scan::bars(&rows);
        }
        if self.glow {
            let now = Instant::now();
            let top = t.top_abs();
            for (r, row) in t.screen.iter().enumerate() {
                // compare against the same line, even if it has scrolled
                let old = (r + top).checked_sub(self.glow_top).and_then(|i| self.glow_rows.get(i));
                if self.glow_rows.is_empty() || old.is_some_and(|o| Rc::ptr_eq(o, row)) {
                    continue;
                }
                for (c, x) in row.cells.iter().enumerate() {
                    if x.ch != ' ' && old.and_then(|o| o.cells.get(c)) != Some(x) {
                        self.heat.insert((top + r, c), now);
                    }
                }
            }
            self.glow_rows = t.screen.clone();
            self.glow_top = top;
            self.heat.retain(|_, t| t.elapsed() < Duration::from_millis(900));
            v.heat = self
                .heat
                .iter()
                .filter(|((l, _), _)| *l >= first)
                .map(|((l, c), t)| (l - first, *c, 6 - (t.elapsed().as_millis() / 150).min(5) as u8))
                .collect();
        }
        v.rows = rows;
        if v.cursor.is_some_and(|c| c.0 >= v.rows.len()) {
            v.cursor = None;
        }
        v
    }

    fn compose(&mut self) -> Canvas {
        let th = self.term.theme;
        let (w, h) = (self.w, self.h);
        let mut cv = Canvas::new(w, h, th[17]);
        if self.scroll != self.scroll_to {
            let to = self.scroll_to;
            ease(&mut self.scroll, to, 0.35, 1.0);
        }
        let mut mode = std::mem::replace(&mut self.mode, Mode::Live);
        let mut done = false;
        match &mut mode {
            Mode::Live => {
                let v = self.live_view();
                draw(&mut cv, &mut self.fonts, &v, self.m, 0, 0, &th, &self.term.images);
                if self.lens {
                    self.draw_lens(&mut cv, &v);
                }
            }
            Mode::Rewind(r) => self.draw_rewind(&mut cv, r),
            Mode::Overview(o) => {
                if o.closing { o.t -= 0.12 } else { o.t = (o.t + 0.1).min(1.0) }
                done = o.closing && o.t <= 0.0;
                if done {
                    let v = self.live_view();
                    draw(&mut cv, &mut self.fonts, &v, self.m, 0, 0, &th, &self.term.images);
                } else {
                    self.draw_overview(&mut cv, o);
                }
            }
        }
        if !done {
            self.mode = mode;
        }
        if self.help {
            self.draw_help(&mut cv);
        }
        cv
    }

    /// Fisheye: the text under the pointer is rasterised again at twice the size, then bent at the rim.
    fn draw_lens(&mut self, cv: &mut Canvas, v: &View) {
        let r = (self.m.ch * 6).min(self.h as i32 / 3);
        let (mx, my) = self.mouse;
        let th = self.term.theme;
        let side = 2 * r + 4;
        let mut hi = Canvas::new(side as usize * 2, side as usize * 2, th[17]);
        let vv = View { rows: v.rows.clone(), oy: 0, cursor: v.cursor, sel: v.sel.clone(), hits: vec![], bars: v.bars.clone(), heat: v.heat.clone() };
        draw(&mut hi, &mut self.fonts, &vv, self.m.twice(), -2 * (mx - side / 2), -2 * (my - side / 2) + 2 * v.oy, &th, &self.term.images);
        let rf = r as f32;
        for dy in -r..=r {
            for dx in -r..=r {
                let (x, y) = (mx + dx, my + dy);
                let d = ((dx * dx + dy * dy) as f32).sqrt();
                if d > rf || x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
                    continue;
                }
                let p = &mut cv.px[y as usize * self.w + x as usize];
                if d > rf - 1.5 {
                    *p = mix(th[17], th[16], 110);
                    continue;
                }
                // 1.0 = true 2x in the middle, easing to 1x at the rim
                let k = ((d / rf - 0.65) / 0.35).max(0.0);
                let s = 1.0 + k;
                let (hx, hy) = (side as f32 + dx as f32 * s, side as f32 + dy as f32 * s);
                let at = |x: i32, y: i32| hi.px[y.clamp(0, 2 * side - 1) as usize * hi.w + x.clamp(0, 2 * side - 1) as usize];
                let (ix, iy) = (hx.floor() as i32, hy.floor() as i32);
                let fx = ((hx - hx.floor()) * 8.0) as u32 * 32;
                let fy = ((hy - hy.floor()) * 8.0) as u32 * 32;
                *p = mix(mix(at(ix, iy), at(ix + 1, iy), fx), mix(at(ix, iy + 1), at(ix + 1, iy + 1), fx), fy);
            }
        }
    }

    fn snap_canvas(&mut self, r: &mut Rewind, i: usize) -> Rc<Canvas> {
        if let Some(c) = r.cache.get(&i) {
            return c.clone();
        }
        let th = self.term.theme;
        let bg = mix(th[17], th[16], 10);
        let mut t2 = th;
        t2[17] = bg;
        let mut cv = Canvas::new(self.w, self.h, bg);
        let s = &self.snaps[i];
        let q: Vec<char> = r.query.chars().collect();
        let hits = s.rows.iter().enumerate().flat_map(|(y, row)| scan::find(row, &q).into_iter().map(move |(a, b)| (y, a, b))).collect();
        let bars = if self.bars { scan::bars(&s.rows) } else { vec![] };
        let cursor = s.cur.filter(|c| c.0 < s.rows.len());
        draw(&mut cv, &mut self.fonts, &View { rows: s.rows.clone(), cursor, hits, bars, ..Default::default() }, self.m, 0, 0, &t2, &self.term.images);
        let edge = mix(th[17], th[16], 90);
        let (w, h) = (self.w as i32, self.h as i32);
        for (x, y, a, b) in [(0, 0, w, 2), (0, h - 2, w, 2), (0, 0, 2, h), (w - 2, 0, 2, h)] {
            cv.rect(x, y, a, b, edge);
        }
        if r.cache.len() > 16 {
            r.cache.retain(|k, _| k.abs_diff(i) < 6);
        }
        let c = Rc::new(cv);
        r.cache.insert(i, c.clone());
        c
    }

    fn draw_rewind(&mut self, cv: &mut Canvas, r: &mut Rewind) {
        let th = self.term.theme;
        let n = self.snaps.len();
        if r.play && r.next_play <= Instant::now() {
            if r.idx + 1 < n {
                // real time, but never sit through a pause longer than 400ms
                let gap = self.snaps[r.idx + 1].t.duration_since(self.snaps[r.idx].t).unwrap_or_default();
                r.next_play = Instant::now() + gap.min(Duration::from_millis(400));
                r.idx += 1;
                r.pos = r.idx as f32;
            } else {
                r.play = false;
            }
        }
        ease(&mut r.pos, r.idx as f32, 0.3, 0.02);
        let (w, h) = (self.w as f32, self.h as f32);
        const S: f32 = 0.8;
        let floor = h - 78.0;
        let near = r.pos.round() as usize;
        for i in near.saturating_sub(5)..=near.min(n - 1) {
            let d = (r.pos - i as f32).max(0.0);
            let s = S * ((floor - 8.0) / h / S).min(1.0) / (1.0 + 0.09 * d);
            let c = self.snap_canvas(r, i);
            // the past recedes upward, each frame's top edge peeking over the one in front
            let y = floor - h * s * (1.0 + 0.09 * d) - h * 0.03 * d / (1.0 + 0.09 * d);
            blit_scaled(cv, &c, (w - w * s) / 2.0, y, s, th[17], (d * 44.0).min(215.0) as u32);
        }
        // the timeline: one column per slice of history, height = how much changed
        let (dim, fg) = (mix(th[17], th[16], 90), th[16]);
        let base = self.h as i32 - 4;
        let buckets = (self.w / 3).max(1);
        let mut acc = vec![(0usize, false, false); buckets];
        for (i, s) in self.snaps.iter().enumerate() {
            let b = &mut acc[i * buckets / n];
            b.0 = b.0.max(s.weight);
            b.1 |= s.enter && i > 0;
            b.2 |= r.hits.get(i).copied().unwrap_or(false);
        }
        let bw = (buckets / n).max(1) as i32 * 3;
        for (i, (wt, enter, hit)) in acc.iter().enumerate() {
            if *wt == 0 {
                continue;
            }
            let x = i as i32 * 3;
            let bh = 3 + (((*wt as f32).ln_1p() / (self.term.rows as f32).ln_1p()).min(1.0) * 27.0) as i32;
            cv.rect(x, base - bh, (bw - 1).max(2), bh, if *hit { th[3] } else { dim });
            if *enter {
                cv.rect(x, base - 38, 2, 5, th[4]);
            }
        }
        let x = (r.idx * buckets / n) as i32 * 3;
        cv.rect(x, base - 40, 2, 44, th[1]);
        let m = self.fonts.metrics(self.fonts.fit(22));
        let age = SystemTime::now().duration_since(self.snaps[r.idx].t).unwrap_or_default().as_secs();
        let ago = match age {
            0 => "now".into(),
            s @ 1..=59 => format!("{s}s ago"),
            s @ 60..=3599 => format!("{}m{:02}s ago", s / 60, s % 60),
            s => format!("{}h{:02}m ago", s / 3600, s / 60 % 60),
        };
        let y = base - 42 - m.ch;
        let label = format!("{} {}   {}/{}", if r.play { "▶" } else { "◀" }, ago, r.idx + 1, n);
        let end = self.fonts.text(cv, &label, m, 8, y, fg);
        if r.typing || !r.query.is_empty() {
            let hits = r.hits.iter().filter(|h| **h).count();
            let s = format!("/{}{}  {} frames", r.query, if r.typing { "▏" } else { "" }, hits);
            self.fonts.text(cv, &s, m, end + 3 * m.cw, y, if hits > 0 || r.query.is_empty() { th[3] } else { th[1] });
        }
    }

    fn draw_overview(&mut self, cv: &mut Canvas, o: &Overview) {
        let th = self.term.theme;
        let e = 1.0 - (1.0 - o.t.clamp(0.0, 1.0)).powi(3);
        let i = o.line - o.first;
        let (ax, ay) = ((i / o.per) as f32 * o.pitch as f32, (i % o.per) as f32 * o.ch as f32);
        if o.t < 1.0 {
            let s1 = self.m.cw as f32 / o.cw as f32;
            let s = (s1.ln() * (1.0 - e)).exp();
            let k = if s1 > 1.0 { (s - 1.0) / (s1 - 1.0) } else { 0.0 };
            blit_scaled(cv, &o.cv, -ax * s1 * k, -ay * s1 * k, s, th[17], 0);
            return;
        }
        cv.px.copy_from_slice(&o.cv.px);
        let l = self.overview_line(o);
        let li = l - o.first;
        let (x, y) = ((li / o.per) as i32 * o.pitch, (li % o.per) as i32 * o.ch);
        cv.blend_rect(x, y - o.ch / 2, o.pitch - 10, o.ch * 2, th[3], 110);
        // a real-size peek at what is under the pointer
        let k = 9usize;
        let a = l.saturating_sub(k / 2).max(o.first);
        let rows: Vec<Rc<Row>> = (a..(a + k).min(o.end)).filter_map(|l| self.term.line(l).cloned()).collect();
        let widest = rows.iter().map(|r| r.trimmed_len()).max().unwrap_or(0).max(20) as i32;
        let bg = mix(th[17], th[16], 24);
        let mut t2 = th;
        t2[17] = bg;
        let (pw, ph) = ((widest * self.m.cw + 16).min(self.w as i32 * 2 / 3), rows.len() as i32 * self.m.ch + 12);
        let mut pop = Canvas::new(pw as usize, ph as usize, mix(th[17], th[16], 110));
        pop.rect(2, 2, pw - 4, ph - 4, bg);
        let hits = vec![(l - a, 0, 1)];
        draw(&mut pop, &mut self.fonts, &View { rows, hits, ..Default::default() }, self.m, 8, 6, &t2, &self.term.images);
        let px = (self.mouse.0 + 24).min(self.w as i32 - pw).max(0) as usize;
        let below = self.mouse.1 + 24;
        let py = if below + ph > self.h as i32 { self.mouse.1 - ph - 24 } else { below }.max(0) as usize;
        for y in 0..(ph as usize).min(self.h.saturating_sub(py)) {
            cv.px[(py + y) * self.w + px..][..pw as usize].copy_from_slice(&pop.px[y * pw as usize..][..pw as usize]);
        }
    }

    fn draw_help(&mut self, cv: &mut Canvas) {
        let th = self.term.theme;
        let l = (self.leader | 0x40) as char;
        let lines = [
            format!("ctrl-{l} then:"),
            "".into(),
            "r  rewind: the screen's whole past".into(),
            "/  grep the past, cleared or not".into(),
            "o  overview: all scrollback at once".into(),
            "b  data bars behind numeric columns".into(),
            "g  afterglow on whatever changed".into(),
            "l  magnifier under the mouse".into(),
            "+ - 0  zoom (or ctrl-wheel)".into(),
            "y  copy screen     s  screenshot".into(),
            "q  quit".into(),
            "".into(),
            "rewind: ←→ frame  ↑↓ command  n N match".into(),
            "        space play  y copy  esc live".into(),
            "drag selects; shift/alt-drag inside apps".into(),
        ];
        let m = self.fonts.metrics(self.fonts.fit((self.h as i32 / 18).min(26)));
        let (w, h) = (44 * m.cw, (lines.len() as i32 + 2) * m.ch);
        let (x, y) = ((self.w as i32 - w) / 2, (self.h as i32 - h) / 2);
        cv.rect(x - 2, y - 2, w + 4, h + 4, mix(th[17], th[16], 110));
        cv.rect(x, y, w, h, mix(th[17], th[16], 20));
        for (i, s) in lines.iter().enumerate() {
            self.fonts.text(cv, s, m, x + 2 * m.cw, y + (i as i32 + 1) * m.ch, if i == 0 { th[3] } else { th[16] });
        }
    }

    /// Paint, diff against what the host already shows, send only the damage. True if anything was sent.
    fn frame(&mut self) -> bool {
        let cv = self.compose();
        let (cw, ch) = (self.host.cw, self.host.ch);
        // Strips are whole host rows AND whole sixel bands, so images never overlap.
        let gcd = |mut a: usize, mut b: usize| {
            while b > 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let sh = if self.host.kitty { ch * 4 } else { ch / gcd(ch, 6) * 6 };
        let tw = (960 / cw).max(1) * cw; // xterm refuses graphics wider than 1000px
        let prev = self.prev.take().filter(|p| (p.w, p.h) == (cv.w, cv.h));
        let mut jobs = vec![];
        for (si, y) in (0..cv.h).step_by(sh).enumerate() {
            let h = sh.min(cv.h - y);
            for (ti, x) in (0..cv.w).step_by(tw).enumerate() {
                let w = tw.min(cv.w - x);
                let (mut a, mut b) = (w, 0);
                match &prev {
                    None => (a, b) = (0, w),
                    Some(p) => {
                        for yy in y..y + h {
                            let (n, o) = (&cv.px[yy * cv.w + x..][..w], &p.px[yy * cv.w + x..][..w]);
                            if n != o {
                                a = a.min(n.iter().zip(o).position(|(n, o)| n != o).unwrap());
                                b = b.max(n.iter().zip(o).rposition(|(n, o)| n != o).unwrap() + 1);
                            }
                        }
                    }
                }
                if a >= b {
                    continue;
                }
                let (a, b) = if self.host.kitty { (0, w) } else { (a / cw * cw, (b.div_ceil(cw) * cw).min(w)) };
                jobs.push((x + a, y, b - a, h, 1 + si * 64 + ti));
            }
        }
        let mut out: Vec<u8> = b"\x1b[?2026h".to_vec();
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(12);
        let kitty = self.host.kitty;
        let cvr = &cv;
        let parts: Vec<Vec<u8>> = std::thread::scope(|s| {
            let hs: Vec<_> = jobs
                .chunks(jobs.len().div_ceil(n).max(1))
                .map(|js| {
                    s.spawn(move || {
                        let mut o = vec![];
                        for &(x, y, w, h, id) in js {
                            let px: Vec<u32> = (y..y + h).flat_map(|yy| &cvr.px[yy * cvr.w + x..][..w]).copied().collect();
                            o.extend(format!("\x1b[{};{}H", y / ch + 1, x / cw + 1).bytes());
                            o.extend(if kitty { sixel::encode_kitty(&px, w, h, id) } else { sixel::encode(&px, w, h) });
                        }
                        o
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        parts.iter().for_each(|p| out.extend(p));
        let modes = (self.term.app_cursor, self.term.app_keypad);
        if modes != self.host_modes {
            out.extend(if modes.0 { b"\x1b[?1h" } else { b"\x1b[?1l" });
            out.extend(if modes.1 { b"\x1b=" } else { b"\x1b>" });
            self.host_modes = modes;
        }
        let st = self.status_line();
        let changed = st != self.status;
        if changed {
            out.extend(format!("\x1b[{};1H\x1b[0;2m{st}\x1b[0m\x1b[K", self.host.rows).bytes());
            self.status = st;
        }
        self.prev = Some(cv);
        if jobs.is_empty() && !changed {
            return false;
        }
        out.extend(b"\x1b[?2026l\x1b[5n"); // the reply to 5n is our flow control
        tty::write_all(1, &out);
        true
    }
    fn status_line(&self) -> String {
        let l = (self.leader | 0x40) as char;
        let s = if let Some((m, _)) = &self.msg {
            m.clone()
        } else if self.lead {
            "r rewind  / grep past  o overview  b bars  g glow  l lens  +/- zoom  y copy  s shot  ? help  q quit".into()
        } else {
            match &self.mode {
                Mode::Rewind(r) if r.typing => "type to search everything that was ever on screen   ↑↓ older/newer   enter keep   esc clear".into(),
                Mode::Rewind(_) => "←→ frame  ↑↓ command  / search  n/N older/newer  space play  y copy  esc back to live".into(),
                Mode::Overview(_) => "click to land there   esc back".into(),
                Mode::Live => {
                    let mut s = format!("^{l} {}", if self.term.title.is_empty() { "sixels" } else { &self.term.title });
                    for (on, n) in [(self.bars, "bars"), (self.glow, "glow"), (self.lens, "lens")] {
                        if on {
                            s += &format!("  [{n}]");
                        }
                    }
                    if self.scroll_to > 0.0 {
                        s += &format!("  ↑{}", self.scroll_to as i32 / self.m.ch);
                    }
                    s
                }
            }
        };
        s.chars().take(self.host.cols - 1).collect()
    }
}

fn screen_text(rows: &[Rc<Row>]) -> String {
    let v: Vec<String> = rows.iter().map(|r| r.text(0, usize::MAX).trim_end().to_string()).collect();
    v.join("\n").trim_end().to_string() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    fn term(cols: usize, rows: usize, s: &str) -> Term {
        let mut t = Term::new(cols, rows, 10, 20, THEME);
        feed(&mut t, s);
        t
    }
    fn feed(t: &mut Term, s: &str) {
        vte::Parser::new().advance(t, s.as_bytes());
    }
    fn lines(t: &Term) -> Vec<String> {
        t.screen.iter().map(|r| r.text(0, 999).trim_end().to_string()).collect()
    }
    #[test]
    fn basics() {
        let t = term(10, 3, "hello\r\nworld\x1b[1;3HXY\x1b[2;1H\x1b[K!");
        assert_eq!(lines(&t), ["heXYo", "!", ""]);
        let t = term(5, 3, "abcdefg\r\n1\r\n2\r\n3");
        assert_eq!(lines(&t), ["1", "2", "3"]);
        assert_eq!((t.hist.len(), t.hist[0].wrapped), (2, true));
    }
    #[test]
    fn scroll_region_and_alt() {
        let mut t = term(10, 4, "a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\nX");
        assert_eq!(lines(&t), ["a", "c", "X", "d"]);
        feed(&mut t, "\x1b[?1049h\x1b[2Jvim\x1b[?1049l");
        assert_eq!(lines(&t), ["a", "c", "X", "d"]);
        assert!(t.hist.is_empty());
    }
    #[test]
    fn wide() {
        let t = term(5, 2, "ab日本");
        assert_eq!(lines(&t), ["ab日", "本"]);
        let t = term(6, 1, "日本\x1b[1;2Hx");
        assert_eq!(lines(&t), [" x本"]);
    }
    #[test]
    fn reflow_roundtrip() {
        let mut t = term(20, 4, "one two three four five six\r\n$ ");
        feed(&mut t, "ls");
        for (c, r) in [(7, 4), (13, 3), (40, 6), (20, 4)] {
            t.resize(c, r, 10, 20);
            assert_eq!(t.line(t.top_abs() + t.r).unwrap().text(0, 99).trim_end(), "$ ls", "{c}x{r}");
            assert_eq!(t.c, 4);
        }
        let all: String = t.hist.iter().chain(&t.screen).map(|r| r.text(0, 99)).collect();
        assert!(all.contains("one two three four five six"), "{all}");
    }
    #[test]
    fn clear_then_grow_keeps_history_hidden() {
        let mut t = term(10, 3, "1\r\n2\r\n3\r\n4\r\n5\x1b[H\x1b[2J$");
        t.resize(8, 6, 10, 20);
        assert_eq!(lines(&t)[0], "$");
    }
    #[test]
    fn nested_sixel_lands_in_cells() {
        let img = sixel::encode(&vec![0xff0000; 25 * 42], 25, 42);
        let mut t = term(10, 5, "x\r\n");
        vte::Parser::new().advance(&mut t, &img);
        assert!(t.screen[1].cells[0].img != 0 && t.screen[3].cells[2].img != 0 && t.screen[3].cells[3].img == 0);
        assert_eq!(t.r, 3);
        feed(&mut t, "\x1b[2J");
        assert!(t.screen.iter().all(|r| r.trimmed_len() == 0));
    }
    #[test]
    fn numbers() {
        assert_eq!(scan::number("1.5K"), Some(1536.0));
        assert_eq!(scan::number("1,204"), Some(1204.0));
        for s in ["12:30", "2026-12-23", "v1.2", "1.2.3", "007", "-", "drwx"] {
            assert_eq!(scan::number(s), None, "{s}");
        }
        let t = term(30, 6, "  PID SIZE\r\n    1  10M a\r\n    2  20M b\r\n   33   5M c");
        let b = scan::bars(&t.screen);
        assert_eq!(b.len(), 3, "{b:?}"); // SIZE, not PID
        assert_eq!(b[1], (2, 7, 3.0));
    }
    #[test]
    fn garbage_never_panics() {
        let mut s = 1u64;
        let mut t = Term::new(12, 5, 10, 20, THEME);
        let mut p = vte::Parser::new();
        let alpha = b"\x1b\x1b[[[;;?0123456789ABCDEFGHJKLMPSTXZ@`abdfghlmnrstu7 8\r\n\t\x08\xe6\x97\xa5\xcc\x81xyz#q~-$!\\P";
        for i in 0..400_000 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            p.advance(&mut t, &[alpha[(s % alpha.len() as u64) as usize]]);
            if i % 5000 == 0 {
                t.resize(2 + (s >> 20) as usize % 40, 2 + (s >> 30) as usize % 20, 10, 20);
            }
            t.out.clear();
            t.host.clear();
        }
    }
}
