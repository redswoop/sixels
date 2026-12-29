# sixels

A terminal inside your terminal. It runs your shell like any VT, but draws every glyph itself as sixels
(or kitty graphics, for Ghostty), so it can do things a grid of cells can't.

    cargo build --release && target/release/sixels [command...]

`ctrl-]` is the leader (`--leader C` changes it):

| key | |
|---|---|
| `r` | **rewind**: scrub through every frame the screen has shown, `clear` and vim included |
| `/` | **grep the past**: find text that was ever on screen; `n`/`N` for older/newer |
| `o` | **overview**: all scrollback on one screen; hover to peek, click to land |
| `b` | **data bars** behind any column of numbers (`df -h`, `ls -l`, `du -h`...) |
| `g` | **afterglow** on whatever just changed |
| `l` | **lens**: fisheye under the mouse, re-rasterised at 2x |
| `+ - 0` | font zoom with reflow |
| `y` `s` `?` `q` | copy screen, PNG to the current directory, help, quit |

Apps inside can use sixel too, including another `sixels`.

## How
- `src/vt.rs`: emulator. Rows are copy-on-write `Rc`s, so a history frame is a Vec of pointers.
  Images are stored in cells, so they scroll, reflow and rewind like text.
- `src/draw.rs`, `src/sixel.rs`: fonts and painting; sixel/kitty encoding, sixel decoding.
- `src/scan.rs`: number columns and search.
- `src/main.rs`: event loop and modes. Each frame is painted whole, diffed, and only the damage is sent.

History lives in memory only: 20,000 frames and about 50,000 lines of scrollback.

## Tests
`cargo test --release`, and `scripts/shoot.sh SCRIPT.json OUTDIR [cmd]` drives it in a real foot under headless
sway with scripted keys and screenshots (`TERMCMD="xterm -ti vt340 -e"` for another terminal).

## Not done
Ligatures, OSC 8 links, kitty keyboard protocol, joined (ZWJ) emoji, more than one combining mark per cell.
