//! The outer terminal: what it can do, how big it is, what colours it uses.
use crate::tty;
use std::time::{Duration, Instant};

/// Rosé Pine, used when the outer terminal won't tell us its colours.
pub const THEME: [u32; 18] = [
    0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4, 0x6e6a86, 0xeb6f92, 0x31748f,
    0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4, 0xe0def4, 0x191724,
];
pub struct Host {
    pub cols: usize,
    pub rows: usize,
    pub cw: usize,
    pub ch: usize,
    pub graphics: bool, // it can show pictures at all
    pub kitty: bool, // ...with kitty graphics rather than sixel
    pub pixel_mouse: bool,
}

impl Host {
    pub fn measure(&mut self) {
        let w = tty::host_size();
        self.cols = w.ws_col as usize;
        self.rows = w.ws_row as usize;
        if w.ws_xpixel > 0 && w.ws_ypixel > 0 && w.ws_col > 0 && w.ws_row > 0 {
            self.cw = (w.ws_xpixel / w.ws_col) as usize;
            self.ch = (w.ws_ypixel / w.ws_row) as usize;
        }
    }
}

/// Ask the outer terminal who it is: graphics protocol, cell size, colours, pixel mouse.
/// `proto` forces kitty (true) or sixel (false). Needs raw mode; a cell size of 0 means it wouldn't say.
pub fn probe(proto: Option<bool>) -> (Host, [u32; 18]) {
    let mut q = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c\x1b[16t\x1b[14t\x1b[?1016$p\x1b]10;?\x1b\\\x1b]11;?\x1b\\".to_vec();
    (0..16).for_each(|i| q.extend(format!("\x1b]4;{i};?\x1b\\").bytes()));
    q.extend(b"\x1b[5n");
    tty::write_all(1, &q);
    let (mut buf, mut theme, mut cell, mut window) = (vec![], THEME, (0, 0), (0, 0));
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
            } else if let Some((h, w)) = s.strip_prefix("\x1b[4;").and_then(|s| s.strip_suffix('t')).and_then(|a| a.split_once(';')) {
                window = (w.parse().unwrap_or(0), h.parse().unwrap_or(0));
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
    let mut host = Host {
        cols: 0, rows: 0, cw: cell.0, ch: cell.1,
        kitty: proto.unwrap_or(!six && kit),
        graphics: proto.is_some() || six || kit,
        pixel_mouse,
    };
    host.measure();
    if (host.cw == 0 || host.ch == 0) && host.cols > 0 && host.rows > 0 {
        (host.cw, host.ch) = (window.0 / host.cols, window.1 / host.rows); // older iTerm2
    }
    (host, theme)
}
