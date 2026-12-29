# Where this could go

Discussed 2026-12-24; **nothing here is chosen or built yet**. The brief: not more terminal-level effects, but
capabilities the *apps running inside* can use, truly crazy ones. "Just render a GUI in there" was rejected as meh.
Apps would opt in by printing escape sequences (OSC), which most other terminals ignore.

1. **Multiverse** (Claude's pick). An app says "checkpoint": it `fork()`s and the copy is frozen, tied to that rewind
   frame. Scrub back, hit enter, and that process wakes up; now there are two live timelines. Screen and process memory
   are both copy-on-write. Limits: files and sockets don't rewind, threads don't survive a fork. Open problems: the
   copies share one pty, and the shell is waiting on the original pid, so a supervisor is needed.
   First step: a Python REPL that checkpoints at every prompt.
2. **Fractal terminal** (proposed as the interface to 1). A region of cells hosts a child's live terminal at microscopic
   size; zoom in and you are inside it. `make -j32` as 32 tiny live terminals.
3. **Output that stays alive.** A printed number is marked as a knob; dragging it sends the program a new value and it
   redraws in place. Then wire one program's output to another's knob.
4. **Text with identity.** Spans carry IDs, so redrawn text glides to its new place: sorting `top`, `git rebase -i`.
5. **Text as matter.** Shaders and physics on spans, with collision events sent back. Least useful, best demo.
