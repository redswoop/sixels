//! The unix plumbing: raw mode, the child pty, signals, and splitting input into tokens.
use std::ffi::CString;
use std::sync::atomic::{AtomicI32, Ordering};

pub static PIPE_W: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(sig: i32) {
    let b = [if sig == libc::SIGWINCH { b'w' } else { b'q' }];
    unsafe { libc::write(PIPE_W.load(Ordering::Relaxed), b.as_ptr() as _, 1) };
}

/// Returns the read end of a pipe that gets 'w' on resize and 'q' on a termination signal.
pub fn signals() -> i32 {
    unsafe {
        let mut p = [0; 2];
        libc::pipe(p.as_mut_ptr()); // not pipe2, which macOS lacks
        for fd in p {
            libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        PIPE_W.store(p[1], Ordering::Relaxed);
        for s in [libc::SIGWINCH, libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            libc::signal(s, on_signal as extern "C" fn(i32) as usize);
        }
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        p[0]
    }
}

pub fn raw_mode() -> Option<libc::termios> {
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut t) != 0 {
            return None;
        }
        let mut r = t;
        libc::cfmakeraw(&mut r);
        libc::tcsetattr(0, libc::TCSANOW, &r);
        Some(t)
    }
}
pub fn restore(t: &libc::termios) {
    unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, t) };
}

pub fn host_size() -> libc::winsize {
    unsafe {
        let mut w: libc::winsize = std::mem::zeroed();
        libc::ioctl(1, libc::TIOCGWINSZ, &mut w);
        w
    }
}
fn ws(cols: usize, rows: usize, cw: usize, ch: usize) -> libc::winsize {
    libc::winsize { ws_row: rows as u16, ws_col: cols as u16, ws_xpixel: (cols * cw) as u16, ws_ypixel: (rows * ch) as u16 }
}
pub fn set_size(fd: i32, cols: usize, rows: usize, cw: usize, ch: usize) {
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws(cols, rows, cw, ch)) };
}

pub fn spawn(cmd: &[String], cols: usize, rows: usize, cw: usize, ch: usize) -> (i32, i32) {
    std::env::set_var("TERM", "xterm-256color");
    std::env::set_var("COLORTERM", "truecolor");
    std::env::set_var("TERM_PROGRAM", "sixels");
    for v in ["LINES", "COLUMNS", "KITTY_WINDOW_ID", "GHOSTTY_RESOURCES_DIR", "TERM_PROGRAM_VERSION"] {
        std::env::remove_var(v);
    }
    let args: Vec<CString> = cmd.iter().map(|s| CString::new(s.as_str()).expect("NUL in command")).collect();
    let mut argv: Vec<_> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    unsafe {
        let mut fd = 0;
        let mut size = ws(cols, rows, cw, ch);
        let pid = libc::forkpty(&mut fd, std::ptr::null_mut(), std::ptr::null_mut(), &mut size);
        if pid == 0 {
            for s in [libc::SIGPIPE, libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGWINCH] {
                libc::signal(s, libc::SIG_DFL);
            }
            libc::execvp(argv[0], argv.as_ptr());
            let m = b"sixels: can't run that command\r\n";
            libc::write(2, m.as_ptr() as _, m.len());
            libc::_exit(127);
        }
        assert!(pid > 0, "forkpty failed");
        libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        (fd, pid)
    }
}

pub fn read(fd: i32, buf: &mut [u8]) -> isize {
    unsafe { libc::read(fd, buf.as_mut_ptr() as _, buf.len()) }
}
pub fn would_block() -> bool {
    matches!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EAGAIN | libc::EINTR))
}
pub fn write_all(fd: i32, mut b: &[u8]) {
    while !b.is_empty() {
        let n = unsafe { libc::write(fd, b.as_ptr() as _, b.len()) };
        if n > 0 {
            b = &b[n as usize..];
        } else if would_block() {
            let mut p = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
            unsafe { libc::poll(&mut p, 1, 1000) };
        } else {
            return;
        }
    }
}

/// Length of the first complete input token, or None if more bytes are needed.
pub fn token(b: &[u8]) -> Option<usize> {
    let first = *b.first()?;
    if first != 0x1b {
        let n = match first {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        return (b.len() >= n).then_some(n);
    }
    match b.get(1)? {
        b'[' => b[2..].iter().position(|c| (0x40..=0x7e).contains(c)).map(|i| i + 3),
        b'O' => (b.len() >= 3).then_some(3),
        b']' | b'_' | b'P' => (2..b.len()).find_map(|i| match b[i] {
            7 => Some(i + 1),
            b'\\' if b[i - 1] == 0x1b => Some(i + 1),
            _ => None,
        }),
        0x1b => Some(1),
        _ => Some(1 + token(&b[1..])?),
    }
}
