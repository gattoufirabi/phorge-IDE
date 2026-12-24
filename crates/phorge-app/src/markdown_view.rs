//! Markdown preview: a small CommonMark-style parser (headings, paragraphs,
//! emphasis, code spans and fenced code with syntax colours, lists and task
//! lists, block quotes, tables, rules, links and images) drawn with egui.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use egui::text::LayoutJob;
use egui::{Color32, FontId, RichText, Stroke, TextFormat, Ui};
use phorge_config::Theme;
use phorge_syntax::{HighlightSpan, Lang, SyntaxTree};
use regex::Regex;

use crate::theme::c32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading(usize, String),
    Paragraph(String),
    Code(String, String),
    Quote(Vec<Block>),
    List(Vec<Item>),
    Table(Vec<Vec<String>>),
    Rule,
    Html(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub indent: usize,
    /// `•` or `3.`
    pub marker: String,
    pub task: Option<bool>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Strong(String),
    Em(String),
    StrongEm(String),
    Strike(String),
    Code(String),
    Link(String, String),
    Image(String, String),
    Break,
}

fn fence_of(t: &str) -> Option<(char, usize)> {
    let c = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|x| *x == c).count();
    (n >= 3).then_some((c, n))
}

fn is_rule(t: &str) -> bool {
    let compact: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|m| compact.iter().all(|c| c == m))
}

/// `- x`, `* x`, `+ x`, `1. x`, `1) x` → (indent, marker, rest).
fn list_marker(line: &str) -> Option<(usize, String, &str)> {
    let t = line.trim_start();
    let indent = line.len() - t.len();
    if let Some(rest) = t.strip_prefix(['-', '*', '+'])
        && (rest.starts_with(' ') || rest.is_empty())
    {
        return Some((indent, "•".into(), rest.trim_start()));
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if (1..10).contains(&digits)
        && matches!(t.as_bytes().get(digits), Some(b'.' | b')'))
        && matches!(t.as_bytes().get(digits + 1), Some(b' ') | None)
    {
        return Some((
            indent,
            format!("{}.", &t[..digits]),
            t[digits + 1..].trim_start(),
        ));
    }
    None
}

fn table_row(line: &str) -> Vec<String> {
    let t = line.trim().trim_start_matches('|');
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut cur).trim().to_owned()),
            _ => cur.push(c),
        }
    }
    cells.push(cur.trim().to_owned());
    cells
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    t.contains('-')
        && t.contains('|')
        && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// Parses Markdown into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    // YAML front matter.
    if lines.first() == Some(&"---")
        && let Some(end) = lines
            .iter()
            .skip(1)
            .position(|l| *l == "---" || *l == "...")
    {
        out.push(Block::Code("yaml".into(), lines[1..=end].join("\n")));
        i = end + 2;
    }
    let mut para: Vec<String> = Vec::new();
    let flush = |para: &mut Vec<String>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Paragraph(para.join("\n")));
            para.clear();
        }
    };
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if t.is_empty() {
            flush(&mut para, &mut out);
            i += 1;
            continue;
        }
        if let Some((c, n)) = fence_of(t) {
            flush(&mut para, &mut out);
            let lang = t[n..].split_whitespace().next().unwrap_or("").to_owned();
            let mut body = Vec::new();
            i += 1;
            while i < lines.len() {
                let l = lines[i].trim_start();
                if fence_of(l).is_some_and(|(c2, n2)| c2 == c && n2 >= n)
                    && l.trim_end().chars().all(|x| x == c)
                {
                    break;
                }
                // Strip the fence's own indentation.
                let strip = lines[i].len() - lines[i].trim_start().len();
                body.push(&lines[i][strip.min(indent)..]);
                i += 1;
            }
            out.push(Block::Code(lang, body.join("\n")));
            i += 1;
            continue;
        }
        // Setext headings.
        if !para.is_empty() && !t.is_empty() && t.chars().all(|c| c == '=') {
            let title = para.join(" ");
            para.clear();
            out.push(Block::Heading(1, title));
            i += 1;
            continue;
        }
        if !para.is_empty() && t.len() >= 2 && t.chars().all(|c| c == '-') {
            let title = para.join(" ");
            para.clear();
            out.push(Block::Heading(2, title));
            i += 1;
            continue;
        }
        if t.starts_with('#') {
            let level = t.bytes().take_while(|&c| c == b'#').count();
            if level <= 6 && t.as_bytes().get(level).is_none_or(|c| *c == b' ') && indent < 4 {
                flush(&mut para, &mut out);
                let title = t[level..].trim().trim_end_matches('#').trim().to_owned();
                out.push(Block::Heading(level, title));
                i += 1;
                continue;
            }
        }
        if indent < 4 && is_rule(t) {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
            i += 1;
            continue;
        }
        if t.starts_with('>') {
            flush(&mut para, &mut out);
            let mut inner = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let l = lines[i].trim_start()[1..]
                    .strip_prefix(' ')
                    .unwrap_or(&lines[i].trim_start()[1..]);
                inner.push(l);
                i += 1;
            }
            out.push(Block::Quote(parse(&inner.join("\n"))));
            continue;
        }
        if t.starts_with('|') && lines.get(i + 1).is_some_and(|l| is_table_separator(l)) {
            flush(&mut para, &mut out);
            let mut rows = vec![table_row(t)];
            i += 2;
            while i < lines.len() && lines[i].trim_start().starts_with('|') {
                rows.push(table_row(lines[i]));
                i += 1;
            }
            out.push(Block::Table(rows));
            continue;
        }
        if list_marker(line).is_some() && (para.is_empty() || indent < 4) {
            flush(&mut para, &mut out);
            let mut items: Vec<Item> = Vec::new();
            while i < lines.len() {
                let l = lines[i];
                if let Some((ind, marker, rest)) = list_marker(l) {
                    let (task, rest) = if let Some(r) = rest.strip_prefix("[ ] ") {
                        (Some(false), r)
                    } else if let Some(r) = rest
                        .strip_prefix("[x] ")
                        .or_else(|| rest.strip_prefix("[X] "))
                    {
                        (Some(true), r)
                    } else {
                        (None, rest)
                    };
                    items.push(Item {
                        indent: ind,
                        marker,
                        task,
                        text: rest.to_owned(),
                    });
                    i += 1;
                } else if !l.trim().is_empty()
                    && (l.starts_with(' ') || l.starts_with('\t'))
                    && let Some(last) = items.last_mut()
                {
                    // A continuation line of the item.
                    last.text.push(' ');
                    last.text.push_str(l.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(Block::List(items));
            continue;
        }
        if indent >= 4 && para.is_empty() {
            let mut body = Vec::new();
            while i < lines.len() && (lines[i].starts_with("    ") || lines[i].trim().is_empty()) {
                body.push(lines[i].get(4..).unwrap_or(""));
                i += 1;
            }
            while body.last().is_some_and(|l| l.trim().is_empty()) {
                body.pop();
            }
            out.push(Block::Code(String::new(), body.join("\n")));
            continue;
        }
        if t.starts_with('<') && para.is_empty() {
            let mut body = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() {
                body.push(lines[i]);
                i += 1;
            }
            out.push(Block::Html(body.join("\n")));
            continue;
        }
        // Hard line breaks: two trailing spaces or a backslash.
        let hard = line.ends_with("  ") || line.ends_with('\\');
        let content = t.trim_end().trim_end_matches('\\').to_owned();
        para.push(if hard {
            format!("{content}\u{2028}")
        } else {
            content
        });
        i += 1;
    }
    flush(&mut para, &mut out);
    out
}

/// Splits a paragraph into styled runs.
pub fn inline(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let flush = |buf: &mut String, out: &mut Vec<Inline>| {
        if !buf.is_empty() {
            out.push(Inline::Text(std::mem::take(buf)));
        }
    };
    let find = |from: usize, pat: &[char]| -> Option<usize> {
        (from..chars.len().saturating_sub(pat.len() - 1)).find(|&k| chars[k..].starts_with(pat))
    };
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' if i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() => {
                buf.push(chars[i + 1]);
                i += 2;
            }
            '\u{2028}' => {
                flush(&mut buf, &mut out);
                out.push(Inline::Break);
                i += 1;
            }
            '\n' => {
                buf.push(' ');
                i += 1;
            }
            '`' => {
                let n = chars[i..].iter().take_while(|&&x| x == '`').count();
                let fence = vec!['`'; n];
                if let Some(end) = find(i + n, &fence) {
                    flush(&mut buf, &mut out);
                    let code: String = chars[i + n..end].iter().collect();
                    out.push(Inline::Code(code.trim().to_owned()));
                    i = end + n;
                } else {
                    buf.extend(&chars[i..i + n]);
                    i += n;
                }
            }
            '*' | '_' | '~' => {
                let n = chars[i..].iter().take_while(|&&x| x == c).count().min(3);
                let left_ok = c != '_' || i == 0 || !chars[i - 1].is_alphanumeric();
                let opens = chars.get(i + n).is_some_and(|x| !x.is_whitespace()) && left_ok;
                let fence = vec![c; n];
                let close = if opens && (c != '~' || n == 2) {
                    find(i + n + 1, &fence).filter(|&e| !chars[e - 1].is_whitespace())
                } else {
                    None
                };
                if let Some(end) = close {
                    flush(&mut buf, &mut out);
                    let inner: String = chars[i + n..end].iter().collect();
                    out.push(match (c, n) {
                        ('~', _) => Inline::Strike(inner),
                        (_, 1) => Inline::Em(inner),
                        (_, 2) => Inline::Strong(inner),
                        _ => Inline::StrongEm(inner),
                    });
                    i = end + n;
                } else {
                    buf.extend(&chars[i..i + n]);
                    i += n;
                }
            }
            '!' | '[' => {
                let open = if c == '!' { i + 1 } else { i };
                if chars.get(open) != Some(&'[') {
                    buf.push(c);
                    i += 1;
                    continue;
                }
                // [text](url "title")
                // The text may hold brackets of its own, as a linked image does.
                let mut depth = 0;
                let close = (open..chars.len()).find(|&k| {
                    match chars[k] {
                        '[' => depth += 1,
                        ']' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                });
                let parsed = close.and_then(|cl| {
                    (chars.get(cl + 1) == Some(&'(')).then_some(cl)?;
                    let end = find(cl + 2, &[')'])?;
                    let label: String = chars[open + 1..cl].iter().collect();
                    let target: String = chars[cl + 2..end].iter().collect();
                    let url = target
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_matches(['<', '>']);
                    Some((label, url.to_owned(), end))
                });
                if let Some((label, url, end)) = parsed {
                    flush(&mut buf, &mut out);
                    out.push(if c == '!' {
                        Inline::Image(label, url)
                    } else {
                        Inline::Link(label, url)
                    });
                    i = end + 1;
                } else {
                    buf.push(c);
                    i += 1;
                }
            }
            '<' => {
                // <https://autolink>, inline HTML tags are dropped.
                if let Some(end) = find(i + 1, &['>']) {
                    let inner: String = chars[i + 1..end].iter().collect();
                    if inner.starts_with("http://")
                        || inner.starts_with("https://")
                        || inner.starts_with("mailto:")
                    {
                        flush(&mut buf, &mut out);
                        out.push(Inline::Link(inner.clone(), inner));
                        i = end + 1;
                        continue;
                    }
                    if inner
                        .chars()
                        .next()
                        .is_some_and(|x| x.is_ascii_alphabetic() || x == '/')
                        && (!inner.contains(' ') || inner.contains('='))
                    {
                        if inner.trim_start_matches('/').starts_with("br") {
                            flush(&mut buf, &mut out);
                            out.push(Inline::Break);
                        }
                        i = end + 1;
                        continue;
                    }
                }
                buf.push(c);
                i += 1;
            }
            _ => {
                buf.push(c);
                i += 1;
            }
        }
    }
    flush(&mut buf, &mut out);
    out
}

/// Spans for a fenced code block of `lang`.
fn code_spans(lang: &str, code: &str) -> Vec<HighlightSpan> {
    let l = lang.to_ascii_lowercase();
    let file = match l.as_str() {
        "rust" | "rs" => "x.rs".to_owned(),
        "javascript" | "js" | "node" => "x.js".into(),
        "typescript" | "ts" => "x.ts".into(),
        "python" | "py" => "x.py".into(),
        "golang" | "go" => "x.go".into(),
        "bash" | "sh" | "shell" | "zsh" | "console" | "shell-session" => "x.sh".into(),
        "powershell" | "pwsh" | "ps" | "ps1" => "x.ps1".into(),
        "yml" | "yaml" => "x.yaml".into(),
        "dockerfile" | "docker" => "Dockerfile".into(),
        "markdown" | "md" => "x.md".into(),
        "ini" | "dotenv" | "env" => "x.ini".into(),
        "nginx" | "apache" | "conf" => "x.conf".into(),
        "html" | "xml" | "svg" | "vue" => "x.html".into(),
        "" => return Vec::new(),
        other => format!("x.{other}"),
    };
    if let Some(lang) = Lang::from_file_name(&file) {
        // PHP snippets often have no `<?php`.
        if lang == Lang::Php && !code.trim_start().starts_with("<?") {
            let wrapped = format!("<?php {code}");
            return SyntaxTree::new(lang, &wrapped)
                .highlights()
                .into_iter()
                .filter(|s| s.start >= 6)
                .map(|s| HighlightSpan {
                    start: s.start - 6,
                    end: s.end - 6,
                    kind: s.kind,
                })
                .collect();
        }
        return SyntaxTree::new(lang, code).highlights();
    }
    phorge_syntax::highlight_by_name(&file, code).unwrap_or_default()
}

/// A code block as a coloured layout (the editor's first-span rule).
pub(crate) fn code_job(lang: &str, code: &str, theme: &Theme, font: FontId) -> LayoutJob {
    let mut spans = code_spans(lang, code);
    spans.sort_by_key(|s| s.start);
    let default = c32(theme.ui.text);
    let mut cuts: Vec<usize> = vec![0, code.len()];
    for s in &spans {
        cuts.push(s.start.min(code.len()));
        cuts.push(s.end.min(code.len()));
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = LayoutJob::default();
    let mut si = 0;
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if !code.is_char_boundary(a) || !code.is_char_boundary(b) {
            continue;
        }
        while si < spans.len() && spans[si].end <= a {
            si += 1;
        }
        let color = spans
            .get(si)
            .filter(|s| s.start <= a)
            .map_or(default, |s| c32(theme.syntax_color(s.kind.key())));
        job.append(
            &code[a..b],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    }
    job
}

/// What the user clicked in the preview.
pub enum Clicked {
    /// A link to a file of the project.
    File(PathBuf),
}

struct Ctx<'a> {
    theme: &'a Theme,
    base: Option<&'a Path>,
    clicked: Option<Clicked>,
    size: f32,
    /// Numbers grids and scroll areas so equal-looking blocks get their own ids.
    next_id: usize,
}

impl Ctx<'_> {
    fn take_id(&mut self) -> usize {
        self.next_id += 1;
        self.next_id
    }

    fn code_bg(&self) -> Color32 {
        let t = c32(self.theme.ui.text);
        Color32::from_rgba_unmultiplied(t.r(), t.g(), t.b(), 18)
    }

    fn link(&mut self, ui: &mut Ui, label: &str, url: &str) {
        let shown = if label.is_empty() { url } else { label };
        if url.contains("://") || url.starts_with("mailto:") {
            ui.hyperlink_to(RichText::new(shown).size(self.size), url)
                .on_hover_text(url);
        } else if url.starts_with('#') {
            ui.label(
                RichText::new(shown)
                    .size(self.size)
                    .color(c32(self.theme.ui.accent)),
            );
        } else if ui
            .link(RichText::new(shown).size(self.size))
            .on_hover_text(url)
            .clicked()
            && let Some(base) = self.base
        {
            let path = url.split('#').next().unwrap_or(url);
            self.clicked = Some(Clicked::File(base.join(path)));
        }
    }

    /// The file of an image of the project; others are shown as links.
    fn image_file(&self, url: &str) -> Option<PathBuf> {
        crate::images::local_file(self.base?, url)
            .filter(|p| crate::images::is_raster(p) || crate::images::is_svg(p))
    }

    /// Draws an image that opens `target` (else itself) when clicked.
    fn image(&mut self, ui: &mut Ui, img: &ImgTag, target: Option<&str>) {
        let alt = if img.alt.is_empty() {
            &img.url
        } else {
            &img.alt
        };
        let label = format!("🖼 {alt}");
        let Some(path) = self.image_file(&img.url) else {
            return self.link(ui, &label, target.unwrap_or(&img.url));
        };
        let shown = crate::images::file(ui.ctx(), &path);
        let Some(p) = shown.picture else {
            match shown.error {
                Some(e) => {
                    let text = RichText::new(label)
                        .size(self.size)
                        .color(c32(self.theme.ui.error));
                    ui.label(text).on_hover_text(e);
                }
                None => {
                    ui.weak(label);
                }
            }
            return;
        };
        let own = p.points();
        let mut size = match img.width {
            Some(w) => own * (w / own.x),
            None => own,
        };
        let room = ui.max_rect().width().clamp(16.0, 860.0);
        if size.x > room {
            size *= room / size.x;
        }
        let texture = egui::load::SizedTexture::new(p.texture(ui.ctx()).id(), size);
        let r = ui
            .add(
                egui::Image::new(texture)
                    .alt_text(alt)
                    .sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(target.map_or_else(|| alt.clone(), str::to_owned));
        if !r.clicked() {
            return;
        }
        match target {
            Some(u) if u.contains("://") || u.starts_with("mailto:") => {
                ui.ctx().open_url(egui::OpenUrl::new_tab(u));
            }
            Some(u) if u.starts_with('#') => {}
            Some(u) => {
                let u = u.split('#').next().unwrap_or(u);
                self.clicked = self.base.map(|b| Clicked::File(b.join(u)));
            }
            None => self.clicked = Some(Clicked::File(path)),
        }
    }

    fn inlines(&mut self, ui: &mut Ui, text: &str, size: f32, strong: bool) {
        let old = self.size;
        self.size = size;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 2.0);
            for run in inline(text) {
                let rt = |s: &str| {
                    let r = RichText::new(s).size(size);
                    if strong { r.strong() } else { r }
                };
                match run {
                    Inline::Text(s) => {
                        ui.label(rt(&s));
                    }
                    Inline::Strong(s) => {
                        ui.label(rt(&s).strong());
                    }
                    Inline::Em(s) => {
                        ui.label(rt(&s).italics());
                    }
                    Inline::StrongEm(s) => {
                        ui.label(rt(&s).strong().italics());
                    }
                    Inline::Strike(s) => {
                        ui.label(rt(&s).strikethrough());
                    }
                    Inline::Code(s) => {
                        ui.label(
                            RichText::new(format!(" {s} "))
                                .monospace()
                                .size(size * 0.9)
                                .background_color(self.code_bg()),
                        );
                    }
                    Inline::Link(label, url) => {
                        // A badge or a picture that is a link.
                        if let [Inline::Image(alt, src)] = inline(&label).as_slice() {
                            self.image(ui, &ImgTag::new(alt, src), Some(&url));
                            continue;
                        }
                        // Links may hold emphasis or code: show their text plainly.
                        let plain: String = inline(&label)
                            .into_iter()
                            .map(|r| match r {
                                Inline::Text(s)
                                | Inline::Strong(s)
                                | Inline::Em(s)
                                | Inline::StrongEm(s)
                                | Inline::Strike(s)
                                | Inline::Code(s) => s,
                                Inline::Image(alt, _) => alt,
                                Inline::Link(l, _) => l,
                                Inline::Break => String::new(),
                            })
                            .collect();
                        self.link(ui, &plain, &url);
                    }
                    Inline::Image(alt, url) => {
                        self.image(ui, &ImgTag::new(&alt, &url), None);
                    }
                    Inline::Break => {
                        ui.end_row();
                    }
                }
            }
        });
        self.size = old;
    }

    fn blocks(&mut self, ui: &mut Ui, blocks: &[Block]) {
        let body = self.size;
        for b in blocks {
            match b {
                Block::Heading(level, text) => {
                    ui.add_space(if *level <= 2 { 10.0 } else { 6.0 });
                    let size = match level {
                        1 => body * 1.8,
                        2 => body * 1.45,
                        3 => body * 1.2,
                        _ => body * 1.05,
                    };
                    self.inlines(ui, text, size, true);
                    if *level <= 2 {
                        ui.separator();
                    }
                    ui.add_space(2.0);
                }
                Block::Paragraph(text) => {
                    self.inlines(ui, text, body, false);
                    ui.add_space(6.0);
                }
                Block::Code(lang, code) => {
                    let job = code_job(lang, code, self.theme, FontId::monospace(body * 0.9));
                    egui::Frame::new()
                        .fill(self.code_bg())
                        .corner_radius(4.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            egui::ScrollArea::horizontal()
                                .id_salt(("md-code", self.take_id()))
                                .show(ui, |ui| {
                                    ui.add(egui::Label::new(job).extend());
                                });
                        });
                    ui.add_space(6.0);
                }
                Block::Quote(inner) => {
                    let r = egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: 12,
                            right: 0,
                            top: 2,
                            bottom: 2,
                        })
                        .show(ui, |ui| {
                            ui.visuals_mut().override_text_color =
                                Some(c32(self.theme.ui.text_muted));
                            self.blocks(ui, inner);
                        });
                    let rect = r.response.rect;
                    ui.painter().line_segment(
                        [rect.left_top(), rect.left_bottom()],
                        Stroke::new(3.0_f32, c32(self.theme.ui.border)),
                    );
                    ui.add_space(6.0);
                }
                Block::List(items) => {
                    let base = items.iter().map(|i| i.indent).min().unwrap_or(0);
                    for item in items {
                        ui.horizontal_top(|ui| {
                            ui.add_space(8.0 + (item.indent.saturating_sub(base) as f32) * 7.0);
                            let marker = match item.task {
                                Some(true) => "☑".to_owned(),
                                Some(false) => "☐".to_owned(),
                                None => item.marker.clone(),
                            };
                            ui.add_sized(
                                [18.0, body + 4.0],
                                egui::Label::new(RichText::new(marker).size(body)),
                            );
                            ui.vertical(|ui| self.inlines(ui, &item.text, body, false));
                        });
                    }
                    ui.add_space(6.0);
                }
                Block::Table(rows) => {
                    egui::Grid::new(("md-table", self.take_id()))
                        .striped(true)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for (r, row) in rows.iter().enumerate() {
                                for cell in row {
                                    ui.vertical(|ui| {
                                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                        self.inlines(ui, cell, body, r == 0);
                                    });
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(8.0);
                }
                Block::Rule => {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                }
                Block::Html(html) if !img_tags(html).is_empty() => {
                    ui.horizontal_wrapped(|ui| {
                        for img in img_tags(html) {
                            self.image(ui, &img, None);
                        }
                    });
                    ui.add_space(6.0);
                }
                Block::Html(html) => {
                    ui.label(
                        RichText::new(html)
                            .monospace()
                            .size(body * 0.85)
                            .color(c32(self.theme.ui.text_muted)),
                    );
                    ui.add_space(6.0);
                }
            }
        }
    }
}

/// An image and, from HTML, the width asked for.
#[derive(Debug, Clone, PartialEq)]
struct ImgTag {
    url: String,
    alt: String,
    width: Option<f32>,
}

impl ImgTag {
    fn new(alt: &str, url: &str) -> Self {
        Self {
            url: url.to_owned(),
            alt: alt.to_owned(),
            width: None,
        }
    }
}

/// The `<img>` tags of a piece of HTML, as READMEs use to centre a logo.
fn img_tags(html: &str) -> Vec<ImgTag> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)<img\s(?:[^>"']|"[^"]*"|'[^']*')*>"#).expect("a valid pattern")
    });
    static ATTR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)\s(src|alt|width)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#)
            .expect("a valid pattern")
    });
    TAG.find_iter(html)
        .filter_map(|tag| {
            let mut img = ImgTag::new("", "");
            for a in ATTR.captures_iter(tag.as_str()) {
                let value = (2..=4).find_map(|i| a.get(i)).map_or("", |m| m.as_str());
                match a[1].to_ascii_lowercase().as_str() {
                    "src" => img.url = value.to_owned(),
                    "alt" => img.alt = value.to_owned(),
                    // Percentages are left out: the image's own size is used.
                    _ => {
                        img.width = value
                            .trim_end_matches("px")
                            .parse()
                            .ok()
                            .filter(|w| (1.0..10_000.0).contains(w));
                    }
                }
            }
            (!img.url.is_empty()).then_some(img)
        })
        .collect()
}

/// Like [`show`], in the flow of the page: no scroll area or margin.
pub fn show_inline(ui: &mut Ui, text: &str, theme: &Theme, base: Option<&Path>) -> Option<Clicked> {
    let blocks = parse(text);
    let mut cx = Ctx {
        theme,
        base,
        clicked: None,
        next_id: 0,
        size: 13.0,
    };
    cx.blocks(ui, &blocks);
    cx.clicked
}

/// Draws `text` as rendered Markdown; links to project files are returned.
pub fn show(
    ui: &mut Ui,
    text: &str,
    theme: &Theme,
    base: Option<&Path>,
    id: egui::Id,
) -> Option<Clicked> {
    let blocks = parse(text);
    let mut cx = Ctx {
        theme,
        base,
        clicked: None,
        next_id: 0,
        size: 14.0,
    };
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new().inner_margin(16.0).show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(860.0));
                ui.visuals_mut().override_text_color = Some(c32(theme.ui.text));
                cx.blocks(ui, &blocks);
            });
        });
    cx.clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks() {
        let md = "---\ntitle: x\n---\n# Phorge\n\nA *fast* IDE\nfor PHP.\n\nSetext\n===\n\n- one\n  more\n- [x] two\n  1. nested\n\n> quoted **text**\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|:-:|\n| 1 | x \\| y |\n\n---\n\n    indented\n\n<p align=\"center\">hi</p>\n";
        let b = parse(md);
        assert_eq!(b[0], Block::Code("yaml".into(), "title: x".into()));
        assert_eq!(b[1], Block::Heading(1, "Phorge".into()));
        assert_eq!(b[2], Block::Paragraph("A *fast* IDE\nfor PHP.".into()));
        assert_eq!(b[3], Block::Heading(1, "Setext".into()));
        let Block::List(items) = &b[4] else {
            panic!("{:?}", b[4])
        };
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].text, "one more");
        assert_eq!(items[1].task, Some(true));
        assert_eq!((items[2].indent, items[2].marker.as_str()), (2, "1."));
        assert_eq!(
            b[5],
            Block::Quote(vec![Block::Paragraph("quoted **text**".into())])
        );
        assert_eq!(b[6], Block::Code("rust".into(), "fn main() {}".into()));
        assert_eq!(
            b[7],
            Block::Table(vec![
                vec!["a".into(), "b".into()],
                vec!["1".into(), "x | y".into()]
            ])
        );
        assert_eq!(b[8], Block::Rule);
        assert_eq!(b[9], Block::Code(String::new(), "indented".into()));
        assert!(matches!(&b[10], Block::Html(h) if h.contains("align")));
        assert_eq!(b.len(), 11);
    }

    #[test]
    fn inlines() {
        use Inline::*;
        assert_eq!(
            inline("Use **cargo** and `fmt`, see [docs](https://x.y \"t\") or ![logo](a.png)."),
            vec![
                Text("Use ".into()),
                Strong("cargo".into()),
                Text(" and ".into()),
                Code("fmt".into()),
                Text(", see ".into()),
                Link("docs".into(), "https://x.y".into()),
                Text(" or ".into()),
                Image("logo".into(), "a.png".into()),
                Text(".".into()),
            ]
        );
        assert_eq!(
            inline("snake_case_name 2 * 3 * 4"),
            vec![Text("snake_case_name 2 * 3 * 4".into())]
        );
        assert_eq!(
            inline("_em_ ~~old~~ ***both*** \\*not\\*"),
            vec![
                Em("em".into()),
                Text(" ".into()),
                Strike("old".into()),
                Text(" ".into()),
                StrongEm("both".into()),
                Text(" *not*".into()),
            ]
        );
        assert_eq!(
            inline("<https://a.b> <b>x</b>"),
            vec![
                Link("https://a.b".into(), "https://a.b".into()),
                Text(" x".into())
            ]
        );
    }

    #[test]
    fn linked_images() {
        assert_eq!(
            inline("[![CI](ci.svg)](https://x.test) [a [b] c](d) [open"),
            vec![
                Inline::Link("![CI](ci.svg)".into(), "https://x.test".into()),
                Inline::Text(" ".into()),
                Inline::Link("a [b] c".into(), "d".into()),
                Inline::Text(" [open".into()),
            ]
        );
    }

    #[test]
    fn html_images() {
        let html = "<p align=\"center\">\n<img alt='a > b' src=\"docs/a.png\" width=\"120\">\n<IMG src=b.svg width=50%/></p>";
        let imgs = img_tags(html);
        assert_eq!(imgs.len(), 2);
        assert_eq!(
            (imgs[0].url.as_str(), imgs[0].width),
            ("docs/a.png", Some(120.0))
        );
        assert_eq!(imgs[0].alt, "a > b");
        assert_eq!((imgs[1].url.as_str(), imgs[1].width), ("b.svg", None));
        assert!(img_tags("<p>text</p><img alt='x'>").is_empty());
    }

    #[test]
    fn code_blocks_are_coloured() {
        let theme = phorge_config::builtin_themes().remove(0);
        for (lang, code) in [
            ("php", "$a = 1;"),
            ("bash", "echo $HOME"),
            ("toml", "a = 1"),
            ("json", "{\"a\": 1}"),
        ] {
            let job = code_job(lang, code, &theme, FontId::monospace(12.0));
            assert_eq!(job.text, code);
            let colours: std::collections::HashSet<_> =
                job.sections.iter().map(|s| s.format.color).collect();
            assert!(colours.len() > 1, "{lang} has colours");
        }
    }
}
