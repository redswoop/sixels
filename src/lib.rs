//! Shared by the `sixels` terminal and the `mdsix` markdown viewer.
pub mod draw;
pub mod host;
pub mod scan;
pub mod sixel;
pub mod tty;
pub mod vt;

/// Bytes to spend on a cache: `most`, or a sixteenth of the machine's memory if that is less.
pub fn budget(most: usize) -> usize {
    let (n, sz) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    if n > 0 && sz > 0 { most.min(n as usize / 16 * sz as usize) } else { most }
}
