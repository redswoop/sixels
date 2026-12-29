# mdsix demo

Text is **real text**: *select* it, grep it, ~~argue~~ agree with it. Here is `inline code`, a
[link](https://example.com), and some math in the line: $e^{i\pi} + 1 = 0$.

![An SVG, right here in the terminal](demo.svg)

## Diagrams

```mermaid
flowchart LR
    A[markdown] --> B{what is it?}
    B -->|words| C[terminal text]
    B -->|mermaid| D[merman]
    B -->|math| E[ratex]
    B -->|image| F[pixels]
    D --> G((sixel))
    E --> G
    F --> G
```

```mermaid
sequenceDiagram
    participant Y as You
    participant M as mdsix
    participant T as Terminal
    Y->>M: mdsix README.md
    M->>T: do you speak sixel?
    T-->>M: fluently
    Note over M,T: colours come from<br/>your own palette
    M->>T: words and pictures
```

```mermaid
pie title Where the bytes go
    "Pictures" : 72
    "Escape codes" : 20
    "Words" : 8
```

```mermaid
gitGraph
    commit
    branch pictures
    commit
    commit
    checkout main
    commit
    merge pictures
```

## Math

$$\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2} \qquad \begin{pmatrix} a & b \\ c & d \end{pmatrix}^{-1}$$

## The usual suspects

| Thing | Drawn as | Score |
|:--|:-:|--:|
| Images | png, jpeg, gif, webp, svg | 10 |
| Diagrams | every mermaid type `merman` knows | 9.5 |
| Euler | $e^{i\pi}$ | $\infty$ |

```rust
/// Highlighted with bat's own grammars.
fn main() {
    let pictures = vec!["image", "mermaid", "math"];
    println!("{} kinds of picture", pictures.len());
}
```

> [!TIP]
> Open this file, then edit it in another window. It reloads itself.

- [x] lists
  1. nested
  2. numbered
- [ ] world domination
