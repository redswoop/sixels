# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

`sixels` is a terminal emulator that runs *inside* another terminal. It hosts a child on a pty and paints everything
itself as pixels, sent as sixels (or kitty graphics where the host lacks sixel, e.g. Ghostty). User-facing features and
keys are in `README.md`. The workspace also holds `mdsix/`, a markdown viewer that shares the library; undecided future directions are in `docs/IDEAS.md`.

## Commands

```sh
cargo build --release --workspace          # the e2e harness runs target/release/sixels: rebuild before using it
cargo test --release --workspace           # all unit tests
cargo test --release reflow_roundtrip      # one test
MD_CORPUS=~/src cargo test --release -p mdsix corpus -- --ignored --nocapture    # mdsix against every .md under a dir
scripts/shoot.sh scripts/tour.json /tmp/out bash --norc    # end to end in real foot; writes PNGs to /tmp/out
```

`shoot.sh` starts a private headless sway (needs `sway`, `foot`, `grim`), so it never touches the desktop session.
Look at the PNGs: rendering bugs don't show up in unit tests. A script is a list of `[delay, action]`: a string is typed
(`\u001d` is the leader, mouse events are raw SGR in pixels), `{"shot": "name"}` takes a screenshot, `{"sh": "cmd"}` runs
a command (e.g. `swaymsg output HEADLESS-1 resolution 1100x700` to test resizing).
Anything copied lands in `OUTDIR/clipN.txt`. It prints bytes sent and the time
from each keystroke to first output. Env knobs: `BIN` (run
something else, e.g. `mdsix`), `T` (timeout, s), `RES`, `SIZE`, and `TERMCMD` for other hosts:

```sh
TERMCMD="xterm -ti vt340 -fa JetBrainsMono -fs 13 -e"
TERMCMD="ghostty --gtk-single-instance=false --window-decoration=none -e" WLR_RENDERER=gles2   # kitty path
```

It can't be tried from a pane whose host has neither protocol; `sixels` refuses to start. Running inside herdr is untested.

## Architecture: sixels

`src/lib.rs` is the shared part (host probing, codecs, VT, fonts); `src/main.rs` is the terminal app.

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

## Architecture: mdsix

`parse.rs` (pulldown-cmark events, plus a small HTML scanner, to a `Block` tree) → `layout.rs` (`Block`s to `Row`s) →
`main.rs` (print or page). Every `Row` is styled spans plus slices of pictures, `(column, picture, slice)`, so text,
inline math, badges and 30-row diagrams all scroll the same way. `pics.rs` owns pictures: layout only needs their size;
pixels are produced by `Pics::pixels` when a row is first shown. Pictures are padded to whole cells.

- The pager owns the mouse. `select.rs` decides what a selection covers and copies; pictures are `Spot`s,
  atomic except images, which can be partly selected (`part`; `Sel::block` is a rectangle within one image). `Row`
  carries what copying needs: `join` (wrapped from the row above), `lead` (prefix columns), `code`, `chrome`.
- `art.rs` matches real glyph shapes from the user's monospace font. The art shown on a selected image is the text copied.
- `paint` resends only rows that differ from `shown`, and only picture strips lying on those rows. Art is written over
  the picture, so a strip that is resent must be followed by the art on all of its rows (kitty: placements leave a hole).
- Animations (`Film` in `pics.rs`) decode on a thread, `tick` by wall clock while visible, and skip frames when the
  terminal's reply is late. `paint` sends only the columns that differ from the frame last painted (`drawn`).
- Never lose content: anything that can't be drawn falls back to its source, with the reason.
- Third-party renderers run inside `guard` (catches panics); `hush` silences ratex's stderr chatter.
- Document text reaches the terminal, so control characters are stripped in layout. Keep it that way.
- Lists (outline, links, files, keys) are all one `Pick` in `nav.rs`. Anything needing more than the pager itself goes
  through `todo` and `act`; `back` is the history.
- No network unless `--remote`, a URL argument, or following a link on a downloaded page.
- Documents are hostile. `sneaky` characters must reach neither terminal nor clipboard; sizes go through `sane`, files
  through `slurp`, downloads through `fetch`; nesting is capped (`DEEP`, `deep`) because a stack overflow can't be caught.
- `s` copies art as a script people will run: the document's file name is the only untrusted text in it (`art::script`).
- Diagram colours come from `mermaid_theme`, built from the terminal palette. Code uses bat's grammars and Base16 theme.
- mdsix encodes with `encode_dithered`; `sixels` uses plain `encode`, since it repaints at 60fps.

## Constraints that aren't obvious

- It must run on a 2010 MacBook Air: baseline x86-64 only (no `target-cpu`), macOS 10.12, and caches via `budget`.
  macOS has no `fc-match` or `pipe2`; CI is the only place that build is exercised.
- Sixel strips must be whole host rows *and* whole 6px bands, or neighbouring images overlap. Tiles stay under 1000px
  wide because xterm refuses more.
- The host's last row is never drawn on: a sixel there would scroll the host. It is the plain-text status line.
- Flow control: each frame ends with `CSI 5n`, and the next waits for the reply (1s timeout).
- Don't set `dirty` on ordinary keystrokes. An empty frame uses up the 14ms tick and delays the echo (16ms vs 3ms).
- Glyphs use 8 antialiasing levels to keep tiles within sixel's 256 colours and the stream small. Over 256, `quantize`
  falls back to median cut, keeping dominant flat colours exact so tile seams don't show.
- Colours are queried from the host at startup; the Rosé Pine `THEME` is only the fallback.
- The mouse is always grabbed and the host only sees pixels, so selection and copy (OSC 52) are ours to implement.
