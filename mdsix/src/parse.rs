//! Markdown (GFM, math, and the HTML that READMEs really use) to a small block tree.
use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use sixels::vt::Col;
use std::iter::Peekable;
use std::rc::Rc;

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Style {
    pub fg: Option<Col>,
    pub bg: Option<Col>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<Rc<str>>,
}

#[derive(Clone, Debug)]
pub enum Inl {
    Text(String, Style),
    Img { src: String, alt: String, w: Option<f32> },
    Math(String, bool),
    Break,
}

#[derive(Debug)]
pub enum Block {
    Para(Vec<Inl>, bool), // centred
    Head(u8, Vec<Inl>, bool),
    Code(String, String),
    Quote(Option<&'static str>, Vec<Block>),
    List(Option<u64>, Vec<(Option<bool>, Vec<Block>)>, bool), // tight
    Table(Vec<Alignment>, Vec<Vec<Vec<Inl>>>),
    Def(Vec<Inl>, Vec<Vec<Block>>),
    Foot(String, Vec<Block>),
    Rule,
}

type Evs<'a> = Peekable<Parser<'a>>;

#[derive(Default)]
struct Ctx {
    bold: u32,
    italic: u32,
    strike: u32,
    code: u32,
    under: u32,
    links: Vec<Rc<str>>,
    center: Vec<(String, bool)>, // open html containers, and whether they centre
    skip: Option<String>,        // inside <script>, <style>
    head: u32,                   // inside an html heading
    depth: usize,
}
/// Quotes in lists in quotes... Beyond this, text is kept but structure isn't: every level costs stack.
const DEEP: usize = 40;

pub fn parse(src: &str) -> Vec<Block> {
    let o = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM | Options::ENABLE_MATH | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS | Options::ENABLE_DEFINITION_LIST;
    let mut e = Parser::new_ext(src, o).peekable();
    let mut c = Ctx::default();
    let mut out = vec![];
    while e.peek().is_some() {
        out.extend(c.blocks(&mut e));
        e.next(); // a stray end tag; never seen in practice, but don't spin on it
    }
    out
}

impl Ctx {
    fn style(&self) -> Style {
        Style {
            bold: self.bold + self.head > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code: self.code > 0,
            under: self.under > 0,
            link: self.links.last().cloned(),
            ..Default::default()
        }
    }
    fn centred(&self) -> bool {
        self.center.iter().any(|c| c.1)
    }

    /// Blocks up to (not including) the end tag of whatever contains them.
    fn blocks(&mut self, e: &mut Evs) -> Vec<Block> {
        if self.depth >= DEEP {
            let (mut n, mut t) = (0usize, String::new());
            while let Some(x) = e.next_if(|x| n > 0 || !matches!(x, Event::End(_))) {
                match x {
                    Event::Start(_) => n += 1,
                    Event::End(_) => {
                        n -= 1;
                        if !t.ends_with(' ') {
                            t.push(' ');
                        }
                    }
                    Event::Text(x) | Event::Code(x) | Event::Html(x) | Event::InlineHtml(x) | Event::InlineMath(x) | Event::DisplayMath(x) => t += &x,
                    _ => t.push(' '),
                }
            }
            return vec![Block::Para(vec![Inl::Text(t.trim().into(), self.style())], false)];
        }
        self.depth += 1;
        let b = self.shallow(e);
        self.depth -= 1;
        b
    }
    fn shallow(&mut self, e: &mut Evs) -> Vec<Block> {
        let mut out = vec![];
        loop {
            match e.peek() {
                None | Some(Event::End(_)) => return out,
                Some(Event::Start(t)) if !inline_tag(t) => {
                    let Some(Event::Start(t)) = e.next() else { unreachable!() };
                    self.block(t, e, &mut out);
                    e.next(); // its end tag
                }
                Some(Event::Rule) => {
                    e.next();
                    out.push(Block::Rule);
                }
                Some(_) => {
                    // tight list items hold bare inlines
                    let i = self.inlines(e);
                    out.push(Block::Para(i, self.centred()));
                }
            }
        }
    }
    fn block(&mut self, t: Tag, e: &mut Evs, out: &mut Vec<Block>) {
        match t {
            Tag::Paragraph => {
                let i = self.inlines(e);
                out.push(Block::Para(i, self.centred()));
            }
            Tag::Heading { level, .. } => {
                let i = self.inlines(e);
                out.push(Block::Head(level_n(level), i, self.centred()));
            }
            Tag::CodeBlock(k) => {
                let lang = match &k {
                    CodeBlockKind::Fenced(l) => l.split([' ', ',', '{']).next().unwrap_or("").to_string(),
                    _ => String::new(),
                };
                let mut s = String::new();
                while let Some(Event::Text(t)) = e.next_if(|x| matches!(x, Event::Text(_))) {
                    s += &t;
                }
                out.push(Block::Code(lang, s));
            }
            Tag::MetadataBlock(_) => {
                let mut s = String::new();
                while let Some(Event::Text(t)) = e.next_if(|x| matches!(x, Event::Text(_))) {
                    s += &t;
                }
                out.push(Block::Code("yaml".into(), s));
            }
            Tag::BlockQuote(k) => {
                let k = k.map(|k| match k {
                    BlockQuoteKind::Note => "Note",
                    BlockQuoteKind::Tip => "Tip",
                    BlockQuoteKind::Important => "Important",
                    BlockQuoteKind::Warning => "Warning",
                    BlockQuoteKind::Caution => "Caution",
                });
                let b = self.blocks(e);
                out.push(Block::Quote(k, b));
            }
            Tag::List(start) => {
                let mut items = vec![];
                let mut tight = true;
                while let Some(Event::Start(Tag::Item)) = e.peek() {
                    e.next();
                    let task = match e.peek() {
                        Some(Event::TaskListMarker(b)) => Some(*b),
                        _ => None,
                    };
                    if task.is_some() {
                        e.next();
                    }
                    if let Some(Event::Start(Tag::Paragraph)) = e.peek() {
                        tight = false;
                    }
                    let mut b = self.blocks(e);
                    // in loose lists the marker is inside the paragraph
                    let task = task.or_else(|| match b.first_mut() {
                        Some(Block::Para(i, _)) => match i.first() {
                            Some(Inl::Text(t, _)) if t == "\u{1}x" || t == "\u{1} " => {
                                let done = t == "\u{1}x";
                                i.remove(0);
                                Some(done)
                            }
                            _ => None,
                        },
                        _ => None,
                    });
                    items.push((task, b));
                    e.next();
                }
                out.push(Block::List(start, items, tight));
            }
            Tag::Table(al) => {
                let mut rows = vec![];
                while let Some(Event::Start(Tag::TableHead | Tag::TableRow)) = e.peek() {
                    e.next();
                    let mut row = vec![];
                    while let Some(Event::Start(Tag::TableCell)) = e.peek() {
                        e.next();
                        row.push(self.inlines(e));
                        e.next();
                    }
                    rows.push(row);
                    e.next();
                }
                out.push(Block::Table(al, rows));
            }
            Tag::HtmlBlock => {
                let mut s = String::new();
                while let Some(x) = e.next_if(|x| !matches!(x, Event::End(_))) {
                    if let Event::Html(t) | Event::Text(t) = x {
                        s += &t;
                    }
                }
                let was = self.centred();
                let mut i = vec![];
                self.html(&s, &mut i);
                let c = was || self.centred() || s.contains("\"center\"") || s.contains("<center");
                if i.iter().any(|x| !matches!(x, Inl::Break)) {
                    out.push(Block::Para(i, c));
                }
            }
            Tag::FootnoteDefinition(n) => {
                let b = self.blocks(e);
                out.push(Block::Foot(n.to_string(), b));
            }
            Tag::DefinitionList => {
                while let Some(Event::Start(Tag::DefinitionListTitle)) = e.peek() {
                    e.next();
                    let t = self.inlines(e);
                    e.next();
                    let mut defs = vec![];
                    while let Some(Event::Start(Tag::DefinitionListDefinition)) = e.peek() {
                        e.next();
                        defs.push(self.blocks(e));
                        e.next();
                    }
                    out.push(Block::Def(t, defs));
                }
            }
            _ => out.extend(self.blocks(e)),
        }
    }

    fn inlines(&mut self, e: &mut Evs) -> Vec<Inl> {
        let mut out = vec![];
        loop {
            match e.peek() {
                None => return out,
                Some(Event::End(t)) if !inline_end(t) => return out,
                Some(Event::Start(t)) if !inline_tag(t) => return out,
                Some(Event::Rule) => return out,
                _ => {}
            }
            match e.next().unwrap() {
                Event::Text(t) => {
                    if self.skip.is_none() {
                        out.push(Inl::Text(t.to_string(), self.style()))
                    }
                }
                Event::Code(t) => out.push(Inl::Text(t.to_string(), Style { code: true, ..self.style() })),
                Event::InlineMath(t) => out.push(Inl::Math(t.to_string(), false)),
                Event::DisplayMath(t) => out.push(Inl::Math(t.to_string(), true)),
                Event::Html(t) | Event::InlineHtml(t) => self.html(&t, &mut out),
                Event::FootnoteReference(n) => {
                    out.push(Inl::Text(format!("[{n}]"), Style { fg: Some(Col::Idx(4)), ..self.style() }))
                }
                Event::SoftBreak => out.push(Inl::Text(" ".into(), self.style())),
                Event::HardBreak => out.push(Inl::Break),
                Event::TaskListMarker(b) => out.push(Inl::Text(if b { "\u{1}x" } else { "\u{1} " }.into(), Style::default())),
                Event::Rule => {}
                Event::Start(Tag::Image { dest_url, .. }) => {
                    let mut alt = String::new();
                    let mut depth = 1;
                    for x in e.by_ref() {
                        match x {
                            Event::Start(_) => depth += 1,
                            Event::End(_) => depth -= 1,
                            Event::Text(t) | Event::Code(t) => alt += &t,
                            Event::SoftBreak => alt.push(' '),
                            _ => {}
                        }
                        if depth == 0 {
                            break;
                        }
                    }
                    out.push(Inl::Img { src: dest_url.to_string(), alt, w: None });
                }
                Event::Start(t) => match t {
                    Tag::Emphasis => self.italic += 1,
                    Tag::Strong => self.bold += 1,
                    Tag::Strikethrough => self.strike += 1,
                    Tag::Link { dest_url, .. } => self.links.push(dest_url.as_ref().into()),
                    _ => {}
                },
                Event::End(t) => match t {
                    TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
                    TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
                    TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
                    TagEnd::Link => {
                        self.links.pop();
                    }
                    _ => {}
                },
            }
        }
    }

    /// Enough HTML for READMEs: images, line breaks, emphasis, links, headings, centring. Unknown tags vanish,
    /// their text stays.
    fn html(&mut self, s: &str, out: &mut Vec<Inl>) {
        let mut rest = s;
        while !rest.is_empty() {
            if let Some(t) = &self.skip {
                match rest.to_ascii_lowercase().find(&format!("</{t}")) {
                    Some(i) => {
                        rest = &rest[i..];
                        self.skip = None;
                    }
                    None => return,
                }
            }
            let Some(i) = rest.find('<') else {
                self.html_text(rest, out);
                return;
            };
            self.html_text(&rest[..i], out);
            rest = &rest[i..];
            if rest.starts_with("<!--") {
                rest = rest.find("-->").map_or("", |j| &rest[j + 3..]);
                continue;
            }
            let Some(j) = rest.find('>') else { return };
            let tag = rest[1..j].trim_end_matches('/').trim();
            rest = &rest[j + 1..];
            let close = tag.starts_with('/');
            let tag = tag.trim_start_matches('/');
            let name = tag.split(|c: char| c.is_whitespace()).next().unwrap_or("").to_ascii_lowercase();
            let bump = |n: &mut u32| *n = if close { n.saturating_sub(1) } else { *n + 1 };
            match name.as_str() {
                "b" | "strong" | "th" => bump(&mut self.bold),
                "i" | "em" => bump(&mut self.italic),
                "s" | "del" | "strike" => bump(&mut self.strike),
                "u" | "ins" => bump(&mut self.under),
                "code" | "kbd" | "tt" | "samp" => bump(&mut self.code),
                "a" => {
                    if close {
                        self.links.pop();
                    } else {
                        self.links.push(attr(tag, "href").unwrap_or_default().into());
                    }
                }
                "img" => {
                    if let Some(src) = attr(tag, "src") {
                        let w = attr(tag, "width").and_then(|w| w.trim_end_matches("px").parse().ok());
                        out.push(Inl::Img { src, alt: attr(tag, "alt").unwrap_or_default(), w });
                    }
                }
                "br" => out.push(Inl::Break),
                "script" | "style" if !close => self.skip = Some(name),
                "summary" => {
                    bump(&mut self.bold);
                    out.push(if close { Inl::Break } else { Inl::Text("▾ ".into(), self.style()) });
                }
                "td" if close => out.push(Inl::Text("  ".into(), self.style())),
                "li" if !close => {
                    out.push(Inl::Break);
                    out.push(Inl::Text("• ".into(), self.style()));
                }
                "p" | "div" | "center" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" => {
                    out.push(Inl::Break);
                    if name.starts_with('h') {
                        bump(&mut self.head);
                    }
                    if close {
                        if let Some(i) = self.center.iter().rposition(|c| c.0 == name) {
                            self.center.truncate(i);
                        }
                    } else {
                        let c = name == "center" || attr(tag, "align").is_some_and(|a| a.eq_ignore_ascii_case("center"));
                        self.center.push((name, c));
                    }
                }
                _ => {}
            }
        }
    }
    fn html_text(&self, s: &str, out: &mut Vec<Inl>) {
        let mut t = String::new();
        for (i, w) in s.split_ascii_whitespace().enumerate() {
            if i > 0 || s.starts_with(|c: char| c.is_ascii_whitespace()) {
                t.push(' ');
            }
            t += w;
        }
        if s.ends_with(|c: char| c.is_ascii_whitespace()) {
            t.push(' ');
        }
        if !t.is_empty() {
            for (a, b) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&nbsp;", "\u{a0}"), ("&copy;", "©"), ("&amp;", "&")] {
                t = t.replace(a, b);
            }
            out.push(Inl::Text(t, self.style()));
        }
    }
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let i = from + low.get(from..)?.find(name)?;
        from = i + name.len();
        let before = low[..i].chars().last();
        let after = low[from..].trim_start();
        if !before.is_some_and(|c| c.is_whitespace()) || !after.starts_with('=') {
            continue;
        }
        let v = tag[from..].trim_start()[1..].trim_start();
        return Some(match v.chars().next()? {
            q @ ('"' | '\'') => v[1..].split(q).next()?.to_string(),
            _ => v.split(|c: char| c.is_whitespace()).next()?.to_string(),
        });
    }
}

fn level_n(l: HeadingLevel) -> u8 {
    l as u8
}
fn inline_tag(t: &Tag) -> bool {
    matches!(t, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. } | Tag::Superscript | Tag::Subscript)
}
fn inline_end(t: &TagEnd) -> bool {
    matches!(t, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image | TagEnd::Superscript | TagEnd::Subscript)
}
