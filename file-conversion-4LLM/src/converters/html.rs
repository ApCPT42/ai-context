use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::converters::{Converted, OutputFile, artifact, markdown_table, warning};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

const MAX_HTML_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// Convert one HTML document into Markdown. The parser is tolerant; it never
/// loads scripts, remote images, or files outside the HTML folder. Local
/// relative images are copied into the package.
pub(crate) fn convert(
    _source_stem: &str,
    text: &str,
    base_dir: Option<&Path>,
) -> Result<Converted, ConvertError> {
    let rendered = render_with(text, base_dir);

    let mut warnings = Vec::new();
    if rendered.images_not_extracted > 0 {
        warnings.push(warning(
            "IMAGES_NOT_EXTRACTED",
            &format!(
                "{} image reference(s) stay as links; remote, unsafe, or unreadable HTML images are not copied.",
                rendered.images_not_extracted
            ),
        ));
    }
    if rendered.remote_urls > 0 {
        warnings.push(warning(
            "REMOTE_URLS_NOT_FETCHED",
            "Remote links were kept as text. The converter did not access the network.",
        ));
    }
    if rendered.scripts > 0 {
        warnings.push(warning(
            "SCRIPTS_SKIPPED",
            &format!(
                "{} script or style block(s) were skipped.",
                rendered.scripts
            ),
        ));
    }

    let content = if rendered.blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", rendered.blocks.join("\n\n"))
    };
    if content.trim().is_empty() {
        warnings.push(warning("NO_TEXT", "No narrative text was found in the page."));
    }

    let copied = rendered.image_paths.len();
    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(rendered.image_files);
    let mut artifacts = vec![artifact("content", "content.md")];
    for path in &rendered.image_paths {
        artifacts.push(artifact("image", path));
    }

    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary: vec![format!(
            "HTML: {} blocks, {} image reference(s) ({} copied locally), {} tables.",
            rendered.blocks.len(),
            rendered.images,
            copied,
            rendered.tables
        )],
    })
}

struct Rendered {
    blocks: Vec<String>,
    images: usize,
    images_not_extracted: usize,
    image_files: Vec<OutputFile>,
    image_paths: Vec<String>,
    remote_urls: usize,
    scripts: usize,
    tables: usize,
}

#[derive(Debug)]
enum Token {
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    End {
        name: String,
    },
    Text(String),
}

#[cfg(test)]
fn render(html: &str) -> Rendered {
    render_with(html, None)
}

fn render_with(html: &str, base_dir: Option<&Path>) -> Rendered {
    let tokens = tokenize(html);
    let mut renderer = Renderer {
        base_dir,
        ..Renderer::default()
    };
    for token in tokens {
        renderer.token(token);
    }
    renderer.finish()
}

#[derive(Default)]
struct ListState {
    ordered: bool,
    next: usize,
}

struct TableState {
    rows: Vec<Vec<String>>,
}

#[derive(Default)]
struct Renderer<'a> {
    blocks: Vec<String>,
    current: String,
    quote_depth: usize,
    lists: Vec<ListState>,
    table: Option<TableState>,
    pre: Option<String>,
    pre_language: Option<String>,
    link: Option<String>,
    formats: Vec<(String, &'static str)>,
    images: usize,
    images_not_extracted: usize,
    remote_urls: usize,
    scripts: usize,
    tables: usize,
    base_dir: Option<&'a Path>,
    image_cache: HashMap<String, String>,
    used_image_names: HashSet<String>,
    image_files: Vec<OutputFile>,
    image_paths: Vec<String>,
}

impl Renderer<'_> {
    fn token(&mut self, token: Token) {
        match token {
            Token::Text(text) => self.text(&text),
            Token::Start {
                name,
                attrs,
                self_closing,
            } => self.start(&name, &attrs, self_closing),
            Token::End { name } => self.end(&name),
        }
    }

    fn text(&mut self, raw: &str) {
        let decoded = decode_entities(raw);
        if let Some(pre) = self.pre.as_mut() {
            pre.push_str(&decoded);
            return;
        }

        let mut pending_space = false;
        for character in decoded.chars() {
            if character.is_whitespace() {
                pending_space = true;
                continue;
            }
            if pending_space && !self.current.is_empty() && !self.current.ends_with(' ') {
                self.current.push(' ');
            }
            pending_space = false;
            self.current.push(character);
        }
        if pending_space
            && !self.current.is_empty()
            && !self.current.ends_with(' ')
            && !self.current.ends_with('\n')
        {
            self.current.push(' ');
        }
    }

    fn start(&mut self, name: &str, attrs: &[(String, String)], self_closing: bool) {
        let attr = |key: &str| {
            attrs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };

        match name {
            "script" | "style" | "head" | "noscript" | "template" | "svg" => {
                if name == "script" || name == "style" {
                    self.scripts += 1;
                }
                let _ = self_closing;
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                let level = name[1..].parse::<usize>().unwrap_or(1);
                self.current.push_str(&"#".repeat(level));
                self.current.push(' ');
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            | "form" | "figure" | "figcaption" | "fieldset" | "dl" | "dt" | "dd" | "address" => {
                if self.table.is_some() {
                    if !self.current.is_empty() && !self.current.ends_with(' ') {
                        self.current.push(' ');
                    }
                } else {
                    self.flush();
                }
            }
            "br" => {
                if self.table.is_some() {
                    self.current.push(' ');
                } else {
                    self.flush();
                }
            }
            "hr" => {
                self.flush();
                self.blocks.push("---".to_string());
            }
            "ul" | "ol" => {
                self.flush();
                self.lists.push(ListState {
                    ordered: name == "ol",
                    next: 1,
                });
            }
            "li" => {
                self.flush();
                let depth = self.lists.len().saturating_sub(1);
                let marker = match self.lists.last_mut() {
                    Some(list) if list.ordered => {
                        let value = list.next;
                        list.next += 1;
                        format!("{value}.")
                    }
                    _ => "-".to_string(),
                };
                self.current.push_str(&"  ".repeat(depth));
                self.current.push_str(&marker);
                self.current.push(' ');
            }
            "blockquote" => {
                self.flush();
                self.quote_depth += 1;
            }
            "pre" => {
                self.flush();
                self.pre = Some(String::new());
                self.pre_language = attr("class")
                    .and_then(language_from_class)
                    .map(str::to_string);
            }
            "code" => {
                if self.pre.is_some() {
                    if self.pre_language.is_none() {
                        self.pre_language = attr("class")
                            .and_then(language_from_class)
                            .map(str::to_string);
                    }
                } else {
                    self.push_marker("code", "`");
                }
            }
            "strong" | "b" => self.push_marker(name, "**"),
            "em" | "i" => self.push_marker(name, "*"),
            "del" | "s" | "strike" => self.push_marker(name, "~~"),
            "a" => {
                if let Some(href) = attr("href") {
                    if href.starts_with("http://") || href.starts_with("https://") {
                        self.remote_urls += 1;
                    }
                    self.current.push('[');
                    self.link = Some(href.to_string());
                }
            }
            "img" => {
                let src = attr("src").unwrap_or_default();
                if src.is_empty() {
                    return;
                }
                let alt = attr("alt").unwrap_or_default();
                self.images += 1;
                let trimmed = src.trim();
                if trimmed.starts_with("http://")
                    || trimmed.starts_with("https://")
                    || trimmed.starts_with("//")
                {
                    self.remote_urls += 1;
                    self.images_not_extracted += 1;
                    self.current.push_str(&format!("![{alt}]({src})"));
                    return;
                }
                if let Some(path) = self.local_image(&src) {
                    self.current
                        .push_str(&format!("![{alt}]({})", link_path(&path)));
                } else {
                    self.images_not_extracted += 1;
                    self.current.push_str(&format!("![{alt}]({src})"));
                }
            }
            "table" => {
                self.flush();
                self.table = Some(TableState { rows: Vec::new() });
            }
            "tr" => {
                if let Some(table) = self.table.as_mut() {
                    table.rows.push(Vec::new());
                }
            }
            "td" | "th" | "caption" => {
                if let Some(table) = self.table.as_mut() {
                    if table.rows.is_empty() {
                        table.rows.push(Vec::new());
                    }
                    self.current.clear();
                }
            }
            _ => {
                let _ = self_closing;
            }
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" | "section" | "article"
            | "header" | "footer" | "main" | "aside" | "form" | "figure" | "figcaption"
            | "fieldset" | "dl" | "dt" | "dd" | "address" => self.flush(),
            "li" => self.flush(),
            "ul" | "ol" => {
                self.flush();
                self.lists.pop();
            }
            "blockquote" => {
                self.flush();
                self.quote_depth = self.quote_depth.saturating_sub(1);
            }
            "pre" => {
                if let Some(code) = self.pre.take() {
                    let code = code.trim_end_matches(['\r', '\n']);
                    if !code.trim().is_empty() {
                        let language = self.pre_language.take().unwrap_or_default();
                        self.blocks
                            .push(format!("```{language}\n{code}\n```"));
                    } else {
                        self.pre_language = None;
                    }
                }
            }
            "code" | "strong" | "b" | "em" | "i" | "del" | "s" | "strike" => {
                if name == "code" && self.pre.is_some() {
                    return;
                }
                self.close_marker(name);
            }
            "a" => {
                if let Some(href) = self.link.take() {
                    self.current.push_str(&format!("]({href})"));
                }
            }
            "table" => {
                if let Some(table) = self.table.take() {
                    self.tables += 1;
                    let table_md = markdown_table(&table.rows);
                    if !table_md.is_empty() {
                        self.blocks.push(table_md);
                    }
                }
            }
            "td" | "th" | "caption" => {
                if let Some(table) = self.table.as_mut() {
                    let cell = self.current.trim().to_string();
                    self.current.clear();
                    if let Some(row) = table.rows.last_mut() {
                        row.push(cell);
                    }
                }
            }
            _ => {}
        }
    }

    fn push_marker(&mut self, tag: &str, marker: &'static str) {
        self.formats.push((tag.to_string(), marker));
        self.current.push_str(marker);
    }

    fn close_marker(&mut self, tag: &str) {
        if let Some(index) = self.formats.iter().rposition(|(name, _)| name == tag) {
            let (_, marker) = self.formats.remove(index);
            if self.current.ends_with(marker) {
                self.current.truncate(self.current.len() - marker.len());
            } else {
                self.current.push_str(marker);
            }
        }
    }

    fn flush(&mut self) {
        if self.table.is_some() {
            if !self.current.is_empty() && !self.current.ends_with(' ') {
                self.current.push(' ');
            }
            return;
        }
        let text = self.current.trim().to_string();
        self.current.clear();
        if text.is_empty() {
            return;
        }
        let text = if self.quote_depth > 0 {
            text.lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            text
        };
        self.blocks.push(text);
    }

    fn local_image(&mut self, src: &str) -> Option<String> {
        if let Some(path) = self.image_cache.get(src) {
            return Some(path.clone());
        }
        let base_dir = self.base_dir?;
        let relative = local_relative_path(src)?;
        let file_name = relative.last()?.clone();
        let (stem, extension) = file_name.rsplit_once('.')?;
        let extension = extension.to_ascii_lowercase();
        if !matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
        ) {
            return None;
        }

        let base_canonical = fs::canonicalize(base_dir).ok()?;
        let mut candidate = base_canonical.clone();
        for segment in &relative {
            candidate.push(segment);
        }
        let canonical = fs::canonicalize(&candidate).ok()?;
        if !canonical.starts_with(&base_canonical) {
            return None;
        }
        let metadata = fs::metadata(&canonical).ok()?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > MAX_HTML_IMAGE_BYTES
        {
            return None;
        }
        let bytes = fs::read(&canonical).ok()?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_HTML_IMAGE_BYTES {
            return None;
        }

        let extension = if extension == "jpeg" {
            "jpg".to_string()
        } else {
            extension
        };
        if !image_matches(&bytes, &extension) {
            return None;
        }

        let base = sanitize_stem(stem);
        let mut name = format!("{base}.{extension}");
        let mut attempt = 2;
        while self.used_image_names.contains(&name) {
            name = format!("{base}-{attempt}.{extension}");
            attempt += 1;
        }
        self.used_image_names.insert(name.clone());

        let path = format!("images/{name}");
        self.image_files.push(OutputFile {
            path: path.clone(),
            bytes,
        });
        self.image_paths.push(path.clone());
        self.image_cache.insert(src.to_string(), path.clone());
        Some(path)
    }

    fn finish(mut self) -> Rendered {
        self.flush();
        Rendered {
            blocks: self.blocks,
            images: self.images,
            images_not_extracted: self.images_not_extracted,
            image_files: self.image_files,
            image_paths: self.image_paths,
            remote_urls: self.remote_urls,
            scripts: self.scripts,
            tables: self.tables,
        }
    }
}

/// Turn a relative `src` into safe path segments. Absolute paths, URLs, drive
/// letters, and `..` segments return `None`.
fn local_relative_path(src: &str) -> Option<Vec<String>> {
    let trimmed = src.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
    {
        return None;
    }
    let without_suffix = trimmed.split(['?', '#']).next().unwrap_or_default();
    if without_suffix.is_empty() {
        return None;
    }
    let decoded = percent_decode(without_suffix)?;
    let normalized = decoded.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => return None,
            other => segments.push(other.to_string()),
        }
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments)
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_digit(bytes[index + 1])?;
            let low = hex_digit(bytes[index + 2])?;
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn image_matches(bytes: &[u8], extension: &str) -> bool {
    match extension {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "webp" => {
            bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
        }
        "bmp" => bytes.starts_with(b"BM"),
        "svg" => {
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_ascii_lowercase();
            head.contains("<svg")
        }
        _ => false,
    }
}

/// Percent-encode spaces and other reserved characters in a Markdown link.
fn link_path(path: &str) -> String {
    let mut target = String::with_capacity(path.len());
    for byte in path.bytes() {
        let plain = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/');
        if plain {
            target.push(char::from(byte));
        } else {
            target.push_str(&format!("%{byte:02X}"));
        }
    }
    target
}

fn language_from_class(class: &str) -> Option<&str> {
    class
        .split_whitespace()
        .find_map(|value| value.strip_prefix("language-"))
}

fn tokenize(html: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = html;

    while !rest.is_empty() {
        let Some(position) = rest.find('<') else {
            tokens.push(Token::Text(rest.to_string()));
            break;
        };
        if position > 0 {
            tokens.push(Token::Text(rest[..position].to_string()));
        }

        let after = &rest[position..];
        if after.starts_with("<!--") {
            match after.find("-->") {
                Some(end) => rest = &after[end + 3..],
                None => break,
            }
            continue;
        }
        if after.starts_with("<!") || after.starts_with("<?") {
            match after.find('>') {
                Some(end) => rest = &after[end + 1..],
                None => break,
            }
            continue;
        }

        let Some(end) = tag_end(after) else {
            tokens.push(Token::Text(after.to_string()));
            break;
        };
        let inner = after[1..end].trim();
        rest = &after[end + 1..];
        if inner.is_empty() {
            continue;
        }
        if let Some(name) = inner.strip_prefix('/') {
            tokens.push(Token::End {
                name: name.trim().to_ascii_lowercase(),
            });
            continue;
        }

        let self_closing = inner.ends_with('/');
        let inner = inner.trim_end_matches('/').trim_end();
        let (name, attrs) = parse_tag(inner);
        if name.is_empty() {
            continue;
        }

        if name == "pre" && !self_closing {
            tokens.push(Token::Start {
                name: name.clone(),
                attrs,
                self_closing,
            });
            let lower = rest.to_ascii_lowercase();
            if let Some(index) = lower.find("</pre") {
                let raw = &rest[..index];
                let tail = &rest[index..];
                let length = tail.find('>').map(|value| value + 1).unwrap_or(tail.len());
                let (inner, code_attrs) = strip_code_wrapper(raw);
                let has_code = code_attrs.is_some();
                if let Some(code_attrs) = code_attrs {
                    tokens.push(Token::Start {
                        name: "code".to_string(),
                        attrs: code_attrs,
                        self_closing: false,
                    });
                }
                tokens.push(Token::Text(inner.to_string()));
                if has_code {
                    tokens.push(Token::End {
                        name: "code".to_string(),
                    });
                }
                tokens.push(Token::End {
                    name: "pre".to_string(),
                });
                rest = &tail[length..];
            } else {
                tokens.push(Token::Text(rest.to_string()));
                tokens.push(Token::End {
                    name: "pre".to_string(),
                });
                rest = "";
            }
            continue;
        }

        let raw = matches!(
            name.as_str(),
            "script" | "style" | "title" | "noscript" | "template" | "svg"
        );
        tokens.push(Token::Start {
            name: name.clone(),
            attrs,
            self_closing,
        });

        if raw && !self_closing {
            let closing = format!("</{name}");
            let lower = rest.to_ascii_lowercase();
            if let Some(index) = lower.find(&closing) {
                let tail = &rest[index..];
                let length = tail.find('>').map(|value| value + 1).unwrap_or(tail.len());
                rest = &tail[length..];
                tokens.push(Token::End { name });
            } else {
                rest = "";
            }
        }
    }

    tokens
}

/// Find the `>` that closes a tag, ignoring `>` inside quoted values.
fn tag_end(input: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, character) in input.char_indices().skip(1) {
        match quote {
            Some(active) if character == active => quote = None,
            Some(_) => {}
            None if character == '"' || character == '\'' => quote = Some(character),
            None if character == '>' => return Some(index),
            None => {}
        }
    }
    None
}

/// Remove one outer `<code>` element from a `<pre>` body. The text between
/// the tags is returned unchanged, so literal `<` and `>` stay as written.
fn strip_code_wrapper(raw: &str) -> (&str, Option<Vec<(String, String)>>) {
    let trimmed = raw.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("<code")
        || !matches!(
            trimmed.as_bytes().get(5),
            Some(byte) if byte.is_ascii_whitespace() || *byte == b'>' || *byte == b'/'
        )
    {
        return (raw, None);
    }

    let Some(end) = tag_end(trimmed) else {
        return (raw, None);
    };
    let tag = trimmed[1..end].trim().trim_end_matches('/').trim_end();
    let (name, attrs) = parse_tag(tag);
    if name != "code" {
        return (raw, None);
    }

    let mut inner = &trimmed[end + 1..];
    let trimmed_inner = inner.trim_end();
    if trimmed_inner.to_ascii_lowercase().ends_with("</code>") {
        inner = &trimmed_inner[..trimmed_inner.len() - "</code>".len()];
    }
    (inner, Some(attrs))
}

fn parse_tag(inner: &str) -> (String, Vec<(String, String)>) {
    let bytes = inner.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() && bytes[cursor] != b'/' {
        cursor += 1;
    }
    let name = inner[..cursor].to_ascii_lowercase();
    let mut attrs = Vec::new();
    while cursor < bytes.len() {
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] == b'/' {
            break;
        }
        let start = cursor;
        while cursor < bytes.len()
            && !bytes[cursor].is_ascii_whitespace()
            && bytes[cursor] != b'='
            && bytes[cursor] != b'/'
        {
            cursor += 1;
        }
        let key = inner[start..cursor].to_ascii_lowercase();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'=' {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < bytes.len() && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
                let quote = bytes[cursor];
                cursor += 1;
                let start = cursor;
                while cursor < bytes.len() && bytes[cursor] != quote {
                    cursor += 1;
                }
                attrs.push((key, decode_entities(&inner[start..cursor])));
                if cursor < bytes.len() {
                    cursor += 1;
                }
            } else {
                let start = cursor;
                while cursor < bytes.len()
                    && !bytes[cursor].is_ascii_whitespace()
                    && bytes[cursor] != b'/'
                {
                    cursor += 1;
                }
                attrs.push((key, decode_entities(&inner[start..cursor])));
            }
        } else if !key.is_empty() {
            attrs.push((key, String::new()));
        }
    }
    (name, attrs)
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        let after = &rest[position..];
        if let Some(end) = after.find(';')
            && end <= 12
            && let Some(character) = entity_char(&after[1..end])
        {
            out.push(character);
            rest = &after[end + 1..];
            continue;
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

fn entity_char(entity: &str) -> Option<char> {
    if let Some(number) = entity.strip_prefix('#') {
        let value = if let Some(hex) = number.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            number.parse::<u32>().ok()?
        };
        return char::from_u32(value);
    }
    Some(match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "laquo" => '«',
        "raquo" => '»',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "times" => '×',
        "divide" => '÷',
        "deg" => '°',
        "euro" => '€',
        "pound" => '£',
        "yen" => '¥',
        "sect" => '§',
        "para" => '¶',
        "middot" => '·',
        "bull" => '•',
        "larr" => '←',
        "rarr" => '→',
        "uarr" => '↑',
        "darr" => '↓',
        "check" => '✓',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_headings_paragraphs_lists_and_links() {
        let converted = render(
            "<html><head><title>Halo</title><style>p{color:red}</style></head><body><h1>Judul</h1><p>Halo <strong>dunia</strong> &amp; <a href=\"https://example.com\">tautan</a>.</p><ul><li>satu</li><li>dua</li></ul></body></html>",
        );
        let markdown = converted.blocks.join("\n\n");
        assert!(markdown.contains("# Judul"), "{markdown}");
        assert!(markdown.contains("Halo **dunia** & [tautan](https://example.com)."), "{markdown}");
        assert!(markdown.contains("- satu"), "{markdown}");
        assert!(!markdown.contains("color:red"), "{markdown}");
        assert_eq!(converted.scripts, 1);
        assert_eq!(converted.remote_urls, 1);
    }

    #[test]
    fn renders_tables_and_image_links() {
        let converted = render(
            "<table><tr><th>Nama</th><th>Nilai</th></tr><tr><td>A</td><td>1</td></tr></table><img src=\"https://example.com/a.png\" alt=\"grafik\">",
        );
        let markdown = converted.blocks.join("\n\n");
        assert!(markdown.contains("| Nama | Nilai |"), "{markdown}");
        assert!(markdown.contains("![grafik](https://example.com/a.png)"), "{markdown}");
        assert_eq!(converted.tables, 1);
        assert_eq!(converted.images, 1);
    }

    #[test]
    fn keeps_code_blocks_verbatim() {
        let converted = render("<pre><code class=\"language-rust\">fn main() {\n  println!(\"a &amp; b\");\n}</code></pre>");
        let markdown = converted.blocks.join("\n\n");
        assert!(markdown.starts_with("```rust\n"), "{markdown}");
        assert!(markdown.contains("println!(\"a & b\");"), "{markdown}");
    }

    #[test]
    fn keeps_literal_angle_brackets_in_pre() {
        let converted = render(
            "<p>Before</p><pre><code class=\"language-rust\">let ok = a &lt; b &amp;&amp; c &gt; d;\nlet tag = \"<div>$(x)</div>\";\nif a < b { x(); }</code></pre><p>After</p>",
        );
        let markdown = converted.blocks.join("\n\n");
        assert!(markdown.contains("```rust\n"), "{markdown}");
        assert!(markdown.contains("let ok = a < b && c > d;"), "{markdown}");
        assert!(
            markdown.contains("let tag = \"<div>$(x)</div>\";"),
            "{markdown}"
        );
        assert!(markdown.contains("if a < b { x(); }"), "{markdown}");
        assert!(markdown.contains("Before"), "{markdown}");
        assert!(markdown.contains("After"), "{markdown}");
    }
}
