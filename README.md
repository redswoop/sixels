# mdsix

**A markdown viewer that lets you cut a robot out of a photograph, as punctuation.**

![Dragging a selection across an image, which turns into ASCII art under the mouse](docs/hero.gif)

That is a terminal. That is a real image in it. You drag across the image, and the part under your mouse *becomes ASCII
art*, and then it is in your clipboard. The rest of the picture carries on being a picture, trying not to make eye contact.

Nobody asked for this. That's not quite true: one person asked for this, and has not stopped laughing.

## It gets worse

It plays animated gifs. Naturally the selection keeps playing too.

![The selected part of a dancing robot gif, dancing in ASCII while the rest dances in pixels](docs/live.gif)

## It gets so much worse

Press `s` and the selection goes to your clipboard **as a shell script**. Paste it in any terminal, on any machine, and
the robot dances there. No mdsix, no image support, no dignity. Just `printf` and `sleep`.

![The robot dancing in a plain bash prompt](docs/run.gif)

    sh docs/dance.sh        # you should read it first. you won't, but you should

## Unfortunately, it is also useful

This is an ordinary markdown file, in a terminal, with no browser anywhere nearby:

![A design doc in the terminal, with a flowchart, inline and display math, a table, highlighted code and a warning](docs/useful.png)

- **Mermaid**, 35 kinds of diagram, drawn natively. No Node, no headless Chrome hiding in the basement.
- **LaTeX**, inline with the text and on its own line.
- **Code** highlighted with [bat](https://github.com/sharkdp/bat)'s grammars, **tables** that fit, GitHub's alerts, footnotes and task lists.
- **Your colours.** Diagrams, code and math all take your terminal's palette.
- **Live.** Save the file in your editor and the page redraws, diagrams included. Search looks inside the diagrams too.

Select a diagram and what you copy is its source, ready to paste into a pull request:

![The flowchart, selected and tinted](docs/copy.png)

```mermaid
flowchart LR
    A[Browser] -->|POST /order| B(API)
    B --> C{Seen this key?}
    C -->|yes| D[Return old receipt]
    C -->|no| E[(Orders)]
    E --> F[Charge card]
    F --> G((Receipt))
```

GitHub draws that block in your browser. `mdsix github:redswoop/sixels` draws it in your terminal, along with this, which
copies as LaTeX:

$$\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}$$

<details>
<summary>More diagrams: sequence, state, gantt</summary>

![Sequence, state and gantt diagrams in the terminal](docs/diagrams.png)

</details>

## Frequently asked questions

**Why?**
The mouse selection didn't scroll. One thing led to another.

**Is it any good as a markdown viewer?**
Annoyingly, yes, see above. It has laid out all 2,424 markdown files on one developer's disk without crashing.

**What's the ASCII art doing that a brightness ramp isn't?**
Every cell is compared with the actual shape of every character *in your actual font*, so edges come out as `/ | _`
rather than as fog. This is a lot of engineering to spend on `ggggg%&8gRRDGEFL7`.

**Will it run on my computer?**
It was built with a 2010 MacBook Air in mind, so there is no AVX requirement, and it has been run on an emulated Core 2 Duo.
Caches shrink on machines with little memory. If your computer is older than that, I'd like to see it.

**Is it written in Rust?**
We are contractually obliged to say yes.

**Who wrote it?**
A person had the ideas and Claude did the typing, in one evening. Judge both accordingly.

## Install

    git clone https://github.com/redswoop/sixels && cd sixels
    cargo build --release --workspace
    target/release/mdsix docs/useful.md

You need a terminal that shows pictures: foot, Ghostty, kitty, WezTerm, iTerm2, or xterm with `-ti vt340`. Tested in foot,
Ghostty and xterm on Linux. macOS builds and passes its tests in CI, but nobody has sat in front of it yet. Old Macs want an
old iTerm2, with *Applications in terminal may access clipboard* switched on. Without graphics you still get text, and
mermaid as box art.

    mdsix README.md                  # short files print, long ones page
    mdsix robot.gif                  # skip the markdown, get straight to the crimes
    mdsix docs/                      # pick from every markdown file in there
    mdsix github:redswoop/sixels     # read a README without the rest of GitHub
    mdsix --check-links docs/        # exits 1 if a local link goes nowhere

| key | |
|---|---|
| drag | select; push against an edge to scroll; stay inside an image to cut out a chunk |
| double-click | a word, or a whole picture |
| `y` | copy again |
| `s` | copy the selected art as a shell script, in colour, moving if it moves |
| `a` | art off: images copy as links only, for work |
| `p` | pause animations |
| `o` `l` `F` | outline, links, files; type to filter |
| ctrl-click | follow a link; `ctrl-o` or backspace goes back |
| `+ - =` | bigger, smaller, normal pictures |
| `e` | open in `$EDITOR`; the page also reloads by itself when the file changes |
| `/ n N` `] [` `?` `q` | search, next/previous heading, keys, quit |

## Is it safe to open strange markdown with it?

That's the idea, and it has been attacked on purpose:

- Escape codes and text-direction tricks in a document never reach your terminal, *or your clipboard*, so a diagram can't
  hide a command in what you paste.
- Nothing touches the network unless you say `--remote`, pass a URL, or follow a link on a page you got from one.
- Links open only if they are `http`, `https`, `mailto`, or local markdown and images. Nothing in a document is ever executed.
- Image bombs, endless files, `/dev/zero` dressed as an SVG, and quotes nested 20,000 deep are refused or flattened.
- Known advisories: none for vulnerabilities. Three dependencies (`bincode`, `ttf-parser`, `yaml-rust`) are flagged unmaintained.

Images do get read from wherever a document points on your own disk, and shown to you. Only `--remote` lets a document make
requests, and then it may ask for any http address your machine can reach, so save it for pages you trust.

## Also in the box: sixels

`mdsix` fell out of this: a terminal inside your terminal. It runs your shell like any other, but draws every glyph itself
as pixels, so it can do things a grid of cells can't.

    target/release/sixels [command...]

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

You can run `mdsix` inside `sixels` inside a terminal. You can run `sixels` inside `sixels`. We can't stop you. History lives in
memory only: 20,000 frames and about 50,000 lines.

## Prior art, robbed with respect

[mlux](https://github.com/saka1/mlux), [markdown-reader](https://github.com/leboiko/markdown-reader),
[mdfried](https://github.com/benjajaja/mdfried) and markless had outlines, link following, file browsing, zoom and link checking first.
They are serious tools by serious people. [Alex Harri's write-up](https://alexharri.com/blog/ascii-rendering) is the
one to read on ASCII and shape. The hard parts here are other people's too: [merman](https://crates.io/crates/merman) draws
the diagrams, [ratex](https://crates.io/crates/ratex-svg) the math, [resvg](https://github.com/linebender/resvg) the SVGs.

## Not done

Printed (not paged) animations sit on their first frame. A long animation inside `sixels` can push older pictures out of its
512 MB image memory. A table cell with math in it copies as LaTeX and knocks the borders crooked. `sixels` has no
ligatures, OSC 8 links or kitty keyboard protocol. The robot has not been consulted.

`cargo test --release --workspace` runs the tests. `scripts/shoot.sh` drives the real thing in a headless desktop and takes
screenshots, which is how the pictures above were made. Architecture notes are in [CLAUDE.md](CLAUDE.md).

MIT licensed. The robot is included.
