//! Getting around: headings, links, files, and the list you pick them from.
use crate::parse::{Block, Inl};
use std::path::{Path, PathBuf};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Debug, PartialEq)]
pub enum Go {
    Row(usize),
    Link(String),
    File(PathBuf),
    Nowhere,
}

pub struct Pick {
    pub title: String,
    items: Vec<(String, Go)>,
    filter: String,
    at: usize,
    top: usize,
}
impl Pick {
    pub fn new(title: &str, items: Vec<(String, Go)>, at: usize) -> Pick {
        Pick { title: title.into(), items, filter: String::new(), at, top: 0 }
    }
    fn shown(&self) -> Vec<&(String, Go)> {
        let f = self.filter.to_lowercase();
        self.items.iter().filter(|i| f.split_whitespace().all(|w| i.0.to_lowercase().contains(w))).collect()
    }
    /// None: still picking. Some(None): gave up.
    pub fn key(&mut self, t: &[u8], page: usize) -> Option<Option<Go>> {
        let n = self.shown().len();
        match t {
            b"\x1b" | b"\x03" => return Some(None),
            b"\r" => return Some(self.shown().get(self.at).map(|i| i.1.clone())),
            b"\x1b[A" | b"\x1bOA" | b"\x10" => self.at = self.at.saturating_sub(1),
            b"\x1b[B" | b"\x1bOB" | b"\x0e" => self.at += 1,
            b"\x1b[5~" => self.at = self.at.saturating_sub(page),
            b"\x1b[6~" => self.at += page,
            b"\x7f" | b"\x08" => {
                if self.filter.pop().is_none() {
                    return Some(None);
                }
            }
            _ if t.starts_with(b"\x1b[<") => {
                let s = String::from_utf8_lossy(&t[3..]);
                let v: Vec<usize> = s.trim_end_matches(['M', 'm']).split(';').filter_map(|x| x.parse().ok()).collect();
                match v[..] {
                    [64, ..] => self.at = self.at.saturating_sub(1),
                    [65, ..] => self.at += 1,
                    // act on release, or the release would land in whatever opens
                    [0, _, y] if t.ends_with(b"m") && y >= 3 && self.top + y - 3 < n => return Some(Some(self.shown()[self.top + y - 3].1.clone())),
                    _ => {}
                }
            }
            _ if t[0] >= 32 => {
                self.filter += &String::from_utf8_lossy(t).chars().filter(|c| !c.is_control()).collect::<String>();
                self.at = 0;
            }
            _ => {}
        }
        self.at = self.at.min(self.shown().len().saturating_sub(1));
        None
    }
    pub fn lines(&mut self, cols: usize, rows: usize) -> Vec<String> {
        let list = rows.saturating_sub(2).max(1);
        self.top = self.top.min(self.at).max((self.at + 1).saturating_sub(list));
        let mut out = vec![format!("\x1b[1;35m{}\x1b[0m  {}▏", clip(&self.title, cols / 2), clip(&self.filter, cols / 3)), String::new()];
        for (i, (s, _)) in self.shown().iter().enumerate().skip(self.top).take(list) {
            let s = clip(s, cols.saturating_sub(3));
            out.push(if i == self.at { format!("\x1b[1;34m▌ {s}\x1b[0m") } else { format!("  {s}") });
        }
        if out.len() == 2 {
            out.push("  \x1b[2mnothing\x1b[0m".into());
        }
        out
    }
}
/// Safe to print, and no wider than `w`.
pub fn clip(s: &str, w: usize) -> String {
    let mut n = 0;
    s.chars().filter(|c| !crate::layout::sneaky(*c)).take_while(|c| {
        n += c.width().unwrap_or(0);
        n <= w
    }).collect()
}

fn plain(v: &[Inl]) -> String {
    v.iter().map(|i| match i { Inl::Text(t, _) | Inl::Math(t, _) => t.as_str(), _ => "" }).collect()
}
/// (level, text, top-level block) of each heading.
pub fn heads(b: &[Block]) -> Vec<(u8, String, usize)> {
    b.iter().enumerate().filter_map(|(i, b)| if let Block::Head(l, v, _) = b { Some((*l, plain(v), i)) } else { None }).collect()
}
/// The anchors GitHub would give these headings.
pub fn slugs(h: &[(u8, String, usize)]) -> Vec<String> {
    let mut seen = std::collections::HashMap::new();
    h.iter()
        .map(|h| {
            let s: String = h.1.trim().to_lowercase().chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).map(|c| if c == ' ' { '-' } else { c }).collect();
            let n = seen.entry(s.clone()).and_modify(|n| *n += 1).or_insert(0);
            if *n > 0 { format!("{s}-{n}") } else { s }
        })
        .collect()
}
/// (text, destination) of every link; with `images`, those too.
pub fn links(b: &[Block], images: bool) -> Vec<(String, String)> {
    fn inl(v: &[Inl], images: bool, out: &mut Vec<(String, String)>) {
        let mut open = false;
        for i in v {
            match i {
                Inl::Text(t, s) => match &s.link {
                    Some(l) if open && out.last().is_some_and(|o| *o.1 == **l) => out.last_mut().unwrap().0 += t,
                    Some(l) if !l.is_empty() => {
                        out.push((t.clone(), l.to_string()));
                        open = true;
                    }
                    _ => open = false,
                },
                Inl::Img { src, alt, .. } if images => out.push((alt.clone(), src.clone())),
                _ => open = false,
            }
        }
    }
    let mut out = vec![];
    for b in b {
        match b {
            Block::Para(i, _) | Block::Head(_, i, _) => inl(i, images, &mut out),
            Block::Quote(_, b) | Block::Foot(_, b) => out.extend(links(b, images)),
            Block::List(_, it, _) => it.iter().for_each(|i| out.extend(links(&i.1, images))),
            Block::Table(_, r) => r.iter().flatten().for_each(|c| inl(c, images, &mut out)),
            Block::Def(t, d) => {
                inl(t, images, &mut out);
                d.iter().for_each(|b| out.extend(links(b, images)));
            }
            Block::Code(..) | Block::Rule => {}
        }
    }
    out
}

pub fn is_md(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["md", "markdown", "mdown", "mkd", "mdx"].contains(&e.to_ascii_lowercase().as_str()))
}
pub fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["png", "apng", "jpg", "jpeg", "gif", "webp", "bmp", "svg"].contains(&e.to_ascii_lowercase().as_str()))
}
/// Markdown files under a directory, READMEs first. Symlinked directories are not entered, so there are no loops.
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut todo = vec![(dir.to_path_buf(), 0)];
    let mut looked = 0;
    while let Some((d, depth)) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            looked += 1;
            let (name, Ok(t)) = (e.file_name().to_string_lossy().to_string(), e.file_type()) else { continue };
            if looked > 200_000 || out.len() >= 5000 {
                break;
            }
            if t.is_dir() && depth < 8 && !name.starts_with('.') && !["node_modules", "target", "vendor", "__pycache__"].contains(&name.as_str()) {
                todo.push((e.path(), depth + 1));
            } else if t.is_file() && is_md(&e.path()) {
                out.push(e.path());
            }
        }
    }
    out.sort_by_key(|p| {
        let readme = p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("readme"));
        (p.components().count(), !readme, p.clone())
    });
    out
}

/// `github:owner/repo`, and GitHub pages for files and repos, to the raw markdown. Other URLs as they are.
pub fn raw_url(s: &str) -> Option<String> {
    let gh = s.strip_prefix("github:").or_else(|| s.strip_prefix("https://github.com/"));
    if let Some(r) = gh {
        let v: Vec<&str> = r.split(['?', '#']).next()?.trim_end_matches('/').split('/').collect();
        match v[..] {
            [o, r] => return Some(format!("https://raw.githubusercontent.com/{o}/{}/HEAD/README.md", r.trim_end_matches(".git"))),
            [o, r, "blob", at, ref path @ ..] if !path.is_empty() => return Some(format!("https://raw.githubusercontent.com/{o}/{r}/{at}/{}", path.join("/"))),
            _ => {}
        }
    }
    (s.starts_with("http://") || s.starts_with("https://")).then(|| s.to_string())
}
/// Resolve a relative link against the URL of the page it's on.
pub fn join(base: &str, rel: &str) -> String {
    if rel.contains("://") {
        return rel.into();
    }
    let host = base.find("://").and_then(|i| base[i + 3..].find('/').map(|j| i + 3 + j)).unwrap_or(base.len());
    let mut v: Vec<&str> = if rel.starts_with('/') { vec![] } else { base[host..].split(['?', '#']).next().unwrap_or("").split('/').filter(|s| !s.is_empty()).collect() };
    if !rel.starts_with('/') {
        v.pop();
    }
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => drop(v.pop()),
            p => v.push(p),
        }
    }
    format!("{}/{}", &base[..host], v.join("/"))
}

/// Local links and images that lead nowhere. Never touches the network.
pub fn broken(file: &Path, blocks: &[Block]) -> Vec<String> {
    let mine = slugs(&heads(blocks));
    let dir = file.parent().unwrap_or(Path::new(""));
    let mut out = vec![];
    for (text, l) in links(blocks, true) {
        if l.contains("://") || l.starts_with("mailto:") || l.starts_with("data:") || l.starts_with("//") {
            continue;
        }
        let (p, a) = l.split_once('#').unwrap_or((&l, ""));
        let p = String::from_utf8_lossy(&crate::pics::unescape(p.split('?').next().unwrap())).to_string();
        let to = dir.join(&p);
        let ok = if p.is_empty() {
            a.is_empty() || mine.contains(&a.to_lowercase())
        } else if !a.is_empty() && is_md(&to) && to.is_file() {
            std::fs::read(&to).is_ok_and(|t| slugs(&heads(&crate::parse::parse(&String::from_utf8_lossy(&t)))).contains(&a.to_lowercase()))
        } else {
            to.exists()
        };
        if !ok {
            out.push(format!("{}: {} ({})", clip(&file.display().to_string(), 500), clip(&l, 500), clip(&text, 60)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_and_anchors() {
        let b = crate::parse::parse("# Hi There!\n\n## Two\n\n## Two\n\n[a **b**](x.md) and [c](#two-1) ![i](p.png) [h](http://x)");
        let h = heads(&b);
        assert_eq!(slugs(&h), ["hi-there", "two", "two-1"]);
        assert_eq!(links(&b, false), [("a b".into(), "x.md".into()), ("c".into(), "#two-1".into()), ("h".into(), "http://x".into())]);
        assert_eq!(broken(Path::new("/nope/a.md"), &b).len(), 2);
    }
    #[test]
    fn urls() {
        assert_eq!(raw_url("github:a/b").unwrap(), "https://raw.githubusercontent.com/a/b/HEAD/README.md");
        assert_eq!(raw_url("https://github.com/a/b/blob/main/docs/x.md").unwrap(), "https://raw.githubusercontent.com/a/b/main/docs/x.md");
        assert_eq!(raw_url("notes.md"), None);
        assert_eq!(join("https://h/a/b/c.md", "../x.png"), "https://h/a/x.png");
        assert_eq!(join("https://h/a/b/c.md", "/x.png"), "https://h/x.png");
        assert_eq!(join("https://h/a.md", "../../../x"), "https://h/x");
    }
    #[test]
    fn picking() {
        let mut p = Pick::new("t", vec![("one".into(), Go::Row(1)), ("two\x1b[2J".into(), Go::Row(2))], 0);
        assert_eq!(p.key(b"w", 10), None);
        assert!(!p.lines(80, 20).join("").contains("\x1b[2J"));
        assert_eq!(p.key(b"\r", 10), Some(Some(Go::Row(2))));
    }
}
