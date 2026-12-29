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

## mdsix: bat for markdown, with the pictures

    target/release/mdsix README.md      # try docs/demo.md

Prints short files, pages long ones, passes the source through when piped. Images (png, jpeg, gif, webp, svg), mermaid
and LaTeX math are drawn inline, on any sixel or kitty-graphics terminal, in the terminal's own colours. Text stays real
text. Without graphics, mermaid becomes box art. The pager searches inside diagrams too, and reloads when the file
changes.

Drag to select; dragging at an edge scrolls. Pictures select whole and copy as their source: diagrams as mermaid, math as
LaTeX, images as a markdown link plus ASCII art, which is also what they turn into on screen while selected (`a` turns
that off). Drag inside an image to cut out just a chunk of it. Wrapped lines are rejoined. This is the pager only: in printed output, selection is the terminal's own.

Animated gif, webp and png play in the pager (`p` pauses; short files need `--pager`), art in a selection included. Copying takes
the frame on screen.

Web images need `--remote`; see `--help` for the rest.

## How
- `src/vt.rs`: emulator. Rows are copy-on-write `Rc`s, so a history frame is a Vec of pointers.
  Images are stored in cells, so they scroll, reflow and rewind like text.
- `src/draw.rs`, `src/sixel.rs`: fonts and painting; sixel/kitty encoding, sixel decoding.
- `src/scan.rs`: number columns and search.
- `src/main.rs`: event loop and modes. Each frame is painted whole, diffed, and only the damage is sent.

History lives in memory only: 20,000 frames and about 50,000 lines of scrollback.

## Tests
`cargo test --release --workspace`, and `scripts/shoot.sh SCRIPT.json OUTDIR [cmd]` drives it in a real foot under headless
sway with scripted keys and screenshots (`TERMCMD="xterm -ti vt340 -e"` for another terminal).

## Not done
mdsix: printed (not paged) animations stay on their first frame, and printed picture headings can't be selected (`--small-heads`).
sixels: ligatures, OSC 8 links, kitty keyboard protocol, joined (ZWJ) emoji, more than one combining mark per cell.
