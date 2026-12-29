//! Syntax highlighting with bat's own grammars, in the terminal's own 16 colours.
use crate::parse::Style;
use sixels::vt::Col;
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::SyntaxSet;

pub fn highlight(lang: &str, src: &str) -> Vec<Vec<(String, Style)>> {
    static SETS: OnceLock<(SyntaxSet, Theme)> = OnceLock::new();
    let plain = || src.lines().map(|l| vec![(l.to_string(), Style::default())]).collect();
    if lang.is_empty() || src.len() > 400_000 {
        return plain();
    }
    let (ss, theme) = SETS.get_or_init(|| {
        (two_face::syntax::extra_newlines(), two_face::theme::extra().get(two_face::theme::EmbeddedThemeName::Base16).clone())
    });
    let Some(syn) = ss.find_syntax_by_token(lang) else { return plain() };
    let mut h = HighlightLines::new(syn, theme);
    let mut out = vec![];
    for line in src.split_inclusive('\n') {
        let Ok(v) = h.highlight_line(line, ss) else { return plain() };
        out.push(
            v.into_iter()
                .map(|(s, t)| {
                    let c = s.foreground;
                    // bat's convention: alpha 0 means "palette entry r", alpha 1 means "default"
                    let fg = match c.a {
                        0 => Some(Col::Idx(c.r)),
                        1 => None,
                        _ => Some(Col::Rgb(c.r, c.g, c.b)),
                    };
                    let st = Style {
                        fg,
                        bold: s.font_style.contains(FontStyle::BOLD),
                        italic: s.font_style.contains(FontStyle::ITALIC),
                        ..Default::default()
                    };
                    (t.trim_end_matches(['\n', '\r']).to_string(), st)
                })
                .collect(),
        );
    }
    out
}
