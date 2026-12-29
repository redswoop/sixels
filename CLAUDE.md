# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

`sixels` is a terminal emulator that runs *inside* another terminal. It hosts a child on a pty and paints everything
itself as pixels, sent as sixels (or kitty graphics where the host lacks sixel, e.g. Ghostty). User-facing features and
keys are in `README.md`; undecided future directions are in `docs/IDEAS.md`.

## Commands

```sh
cargo build --release                      # the e2e harness runs target/release/sixels: rebuild before using it
cargo test --release                       # all unit tests
cargo test --release reflow_roundtrip      # one test
scripts/shoot.sh scripts/tour.json /tmp/out bash --norc    # end to end in real foot; writes PNGs to /tmp/out
```

`shoot.sh` starts a private headless sway (needs `sway`, `foot`, `grim`), so it never touches the desktop session.
Look at the PNGs: rendering bugs don't show up in unit tests. A script is a list of `[delay, action]`: a string is typed
(`\u001d` is the leader, mouse events are raw SGR in pixels), `{"shot": "name"}` takes a screenshot, `{"sh": "cmd"}` runs
a command (e.g. `swaymsg output HEADLESS-1 resolution 1100x700` to test resizing). It prints bytes sent and the time
from each keystroke to first output. Env knobs: `T` (timeout, s), `RES`, `SIZE`, and `TERMCMD` for other hosts:

```sh
TERMCMD="xterm -ti vt340 -fa JetBrainsMono -fs 13 -e"
TERMCMD="ghostty --gtk-single-instance=false --window-decoration=none -e" WLR_RENDERER=gles2   # kitty path
```

It can't be tried from a pane whose host has neither protocol; `probe()` refuses to start. Running inside herdr is untested.

## Architecture

One thread and one `poll` loop (`run` in `main.rs`): child bytes go through `vte` into `Term` (`vt.rs`), host input is
split by `tty::token` and dispatched by `Mode` (Live / Rewind / Overview), then `compose` paints and `frame` sends.
Threads are only used inside a frame, for encoding tiles and scaling images.

**Rows are `Rc<Row>` and copy-on-write.** A rewind frame (`Snap`) is just cloned row pointers, so thousands are cheap.
Always mutate rows through `Term::row()` / `Rc::make_mut`. Pointer equality means "unchanged"; snapshots, afterglow and
search all rely on it. A row may be shorter than the screen: missing cells are blank.

**Images live in cells.** Sixels from the child are decoded and each covered cell stores (image id, tile row, tile
column). That is why scrolling, erasing, reflow, zoom and rewind work on images without special cases.

**Lines are addressed absolutely** (`hist_base + hist.len() + row`), so selection and afterglow survive scrolling.

**Painting is immediate mode.** Every frame redraws the full canvas, diffs it against the last one sent, and encodes
only what changed. There is no damage tracking to maintain; new effects just draw.

**Our grid is independent of the host's.** Font zoom changes `Metrics` and resizes the child. `Host` holds the outer
cell size, which only matters for positioning tiles and mouse coordinates.

## Constraints that aren't obvious

- Sixel strips must be whole host rows *and* whole 6px bands, or neighbouring images overlap. Tiles stay under 1000px
  wide because xterm refuses more.
- The host's last row is never drawn on: a sixel there would scroll the host. It is the plain-text status line.
- Flow control: each frame ends with `CSI 5n`, and the next waits for the reply (1s timeout).
- Don't set `dirty` on ordinary keystrokes. An empty frame uses up the 14ms tick and delays the echo (16ms vs 3ms).
- Glyphs use 8 antialiasing levels to keep tiles within sixel's 256 colours and the stream small. Over 256, `quantize`
  falls back to median cut, keeping dominant flat colours exact so tile seams don't show.
- Colours are queried from the host at startup; the Rosé Pine `THEME` is only the fallback.
- The mouse is always grabbed and the host only sees pixels, so selection and copy (OSC 52) are ours to implement.
