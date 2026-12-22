//! Shared KeyValues / VDF lexer and block helpers used across schema,
//! localization, gems, visuals, and catalog generation parsers.

/// Token yielded by [`Lexer`].
#[derive(Debug, PartialEq, Eq)]
pub enum Tok<'a> {
    Str(&'a str),
    Open,
    Close,
}

/// Streaming zero-allocation KeyValues / VDF lexer for UTF-8 text.
/// Handles UTF-8 BOM, `//` line comments, quoted strings with `\"` escapes,
/// and unquoted tokens.
pub struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(text: &'a str) -> Self {
        let bytes = text.as_bytes();
        let pos = if bytes.starts_with(b"\xEF\xBB\xBF") {
            3
        } else {
            0
        };
        Self { bytes, pos }
    }

    fn skip_ws(&mut self) {
        loop {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos >= self.bytes.len() {
                return;
            }
            if self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos] == b'/'
                && self.bytes[self.pos + 1] == b'/'
            {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else if self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos] == b'/'
                && self.bytes[self.pos + 1] == b'*'
            {
                self.pos += 2;
                if let Some(end) = crate::s2res::find_bytes(&self.bytes[self.pos..], b"*/") {
                    self.pos += end + 2;
                } else {
                    self.pos = self.bytes.len();
                }
            } else if is_kv1_directive(&self.bytes[self.pos..]) {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else if self.bytes.get(self.pos) == Some(&b'[') {
                // Skip Valve KV1 conditional tags such as `[$WIN32]` or `[!OSX]`.
                self.pos += 1;
                while self.pos < self.bytes.len()
                    && self.bytes[self.pos] != b']'
                    && self.bytes[self.pos] != b'\n'
                {
                    self.pos += 1;
                }
                if self.bytes.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                }
            } else {
                return;
            }
        }
    }

    pub fn next(&mut self) -> Option<Tok<'a>> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return None;
        }
        match self.bytes[self.pos] {
            b'{' => {
                self.pos += 1;
                Some(Tok::Open)
            }
            b'}' => {
                self.pos += 1;
                Some(Tok::Close)
            }
            b'"' => {
                self.pos += 1;
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    match self.bytes[self.pos] {
                        b'\\' => {
                            if self.pos + 1 < self.bytes.len()
                                && self.bytes[self.pos + 1].is_ascii()
                            {
                                self.pos += 2;
                            } else {
                                self.pos += 1;
                            }
                        }
                        b'"' => break,
                        _ => self.pos += 1,
                    }
                }
                let slice = &self.bytes[start..self.pos.min(self.bytes.len())];
                self.pos = (self.pos + 1).min(self.bytes.len());
                std::str::from_utf8(slice).ok().map(Tok::Str)
            }
            _ => {
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    let c = self.bytes[self.pos];
                    if c.is_ascii_whitespace()
                        || matches!(c, b'{' | b'}' | b'"' | b'[')
                        || (c == b'/'
                            && self
                                .bytes
                                .get(self.pos + 1)
                                .is_some_and(|&n| n == b'/' || n == b'*'))
                    {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    self.pos += 1;
                    return self.next();
                }
                let slice = &self.bytes[start..self.pos];
                std::str::from_utf8(slice).ok().map(Tok::Str)
            }
        }
    }
}

fn is_kv1_directive(rest: &[u8]) -> bool {
    for kw in [b"#base".as_slice(), b"#include".as_slice()] {
        if rest.starts_with(kw)
            && rest
                .get(kw.len())
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'"')
        {
            return true;
        }
    }
    false
}

/// Parses the first root `{ ... }` block of a Valve KeyValues1 (VDF) document into
/// a [`crate::kv3::Kv3::Obj`] tree, skipping BOM, `//`/`/* */` comments, `#base`/`#include`,
/// and conditional tags such as `[$WIN32]`.
pub fn parse_kv1_root(text: &str) -> Option<crate::kv3::Kv3> {
    let mut lex = Lexer::new(text);
    loop {
        match lex.next()? {
            Tok::Open => break,
            Tok::Close => return None,
            Tok::Str(_) => {}
        }
    }
    parse_kv1_object(&mut lex, 0)
}

fn parse_kv1_object(lex: &mut Lexer<'_>, depth: usize) -> Option<crate::kv3::Kv3> {
    if depth >= 64 {
        return None;
    }
    let mut entries = Vec::new();
    while let Some(tok) = lex.next() {
        match tok {
            Tok::Close => return Some(crate::kv3::Kv3::Obj(entries)),
            Tok::Open => {
                // Skip stray anonymous nested blocks safely.
                let _ = parse_kv1_object(lex, depth + 1)?;
            }
            Tok::Str(key) => {
                let val = match lex.next()? {
                    Tok::Open => parse_kv1_object(lex, depth + 1)?,
                    Tok::Str(v) => crate::kv3::Kv3::Str(v.to_string()),
                    Tok::Close => return None,
                };
                entries.push((key.to_string(), val));
            }
        }
    }
    None
}

/// Streams raw KeyValues bytes as quoted string slices and `{`/`}` tokens without
/// allocating an intermediate token vector. Strips a leading UTF-8 BOM and skips
/// `//` comments and `#base`/`#include` directives.
pub fn for_each_token<'a>(text: &'a [u8], mut on_tok: impl FnMut(&'a [u8])) {
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'"' => {
                let start = i + 1;
                let mut j = start;
                while j < text.len() && text[j] != b'"' {
                    if text[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                on_tok(&text[start..j.min(text.len())]);
                i = j + 1;
            }
            b'{' | b'}' => {
                on_tok(&text[i..i + 1]);
                i += 1;
            }
            b'/' if text.get(i + 1) == Some(&b'/') => {
                while i < text.len() && text[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if text.get(i + 1) == Some(&b'*') => {
                i += 2;
                if let Some(end) = crate::s2res::find_bytes(&text[i..], b"*/") {
                    i += end + 2;
                } else {
                    i = text.len();
                }
            }
            b'#' if is_kv1_directive(&text[i..]) => {
                while i < text.len() && text[i] != b'\n' {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
}

/// Walks `"lang" { "Tokens" { "key" "value" } }` entries in a localization VDF,
/// reporting `(depth, key, value)` for every entry at `depth >= 2`.
pub fn parse_loc_tokens_with_depth<'a>(
    bytes: &'a [u8],
    mut on_entry: impl FnMut(usize, &'a [u8], &'a [u8]),
) {
    let mut depth: usize = 0;
    let mut key: Option<&'a [u8]> = None;
    for_each_token(bytes, |tok| match tok {
        b"{" => {
            depth += 1;
            key = None;
        }
        b"}" => {
            depth = depth.saturating_sub(1);
            key = None;
        }
        _ => match key.take() {
            None => key = Some(tok),
            Some(k) if depth >= 2 => on_entry(depth, k, tok),
            Some(_) => {}
        },
    });
}

/// Walks `"lang" { "Tokens" { "key" "value" } }` entries in a localization VDF,
/// surviving leading UTF-8 BOM and stray `}` tokens.
pub fn parse_loc_tokens<'a>(
    bytes: &'a [u8],
    exact_depth: bool,
    mut on_entry: impl FnMut(&'a [u8], &'a [u8]),
) {
    parse_loc_tokens_with_depth(bytes, |depth, k, v| {
        if !exact_depth || depth == 2 {
            on_entry(k, v);
        }
    });
}

/// Index of the next `{` in `text[from..end]`, ignoring braces inside quoted strings
/// (handling `\"` escapes) and `//` line comments.
pub fn next_open_brace(text: &[u8], from: usize, end: usize) -> Option<usize> {
    let limit = end.min(text.len());
    let mut i = from;
    let mut in_quote = false;
    while i < limit {
        let c = text[i];
        if in_quote {
            if c == b'\\' && i + 1 < limit {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if c == b'"' {
            in_quote = true;
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < limit && text[i + 1] == b'/' {
            i += 2;
            while i < limit && text[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < limit && text[i + 1] == b'*' {
            i += 2;
            if let Some(end) = crate::s2res::find_bytes(&text[i..limit], b"*/") {
                i += end + 2;
            } else {
                break;
            }
            continue;
        }
        if c == b'{' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Index of the `}` that closes the `{` at `open`, ignoring braces inside
/// quoted strings and `//` line comments.
pub fn block_end(text: &[u8], open: usize) -> Option<usize> {
    if text.get(open) != Some(&b'{') {
        return None;
    }
    let mut depth = 0i64;
    let mut in_quote = false;
    let mut i = open;
    while i < text.len() {
        let c = text[i];
        if in_quote {
            if c == b'\\' && i + 1 < text.len() {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if c == b'"' {
            in_quote = true;
            i += 1;
            continue;
        }
        if c == b'/' && text.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < text.len() && text[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && text.get(i + 1) == Some(&b'*') {
            i += 2;
            if let Some(end) = crate::s2res::find_bytes(&text[i..], b"*/") {
                i += end + 2;
            } else {
                break;
            }
            continue;
        }
        if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexer_handles_bom_comments_and_utf8_escapes() {
        let src = "\u{FEFF}// header comment\n\"root\" { \"k\" \"v\\\"1\" // trailing\n bare \"Привет\" }";
        let mut lex = Lexer::new(src);
        assert_eq!(lex.next(), Some(Tok::Str("root")));
        assert_eq!(lex.next(), Some(Tok::Open));
        assert_eq!(lex.next(), Some(Tok::Str("k")));
        assert_eq!(lex.next(), Some(Tok::Str("v\\\"1")));
        assert_eq!(lex.next(), Some(Tok::Str("bare")));
        assert_eq!(lex.next(), Some(Tok::Str("Привет")));
        assert_eq!(lex.next(), Some(Tok::Close));
        assert_eq!(lex.next(), None);
    }

    #[test]
    fn lexer_handles_block_comments_inline_comments_and_conditionals() {
        let src = "/* { ignored } */ \"root\" { \"a\" 1// { comment\n \"b\" 2/* } */ \"c\" \"v\" [$WIN32] \"d\" 3[!OSX] }";
        let mut lex = Lexer::new(src);
        let mut toks = Vec::new();
        while let Some(t) = lex.next() {
            toks.push(t);
        }
        assert_eq!(
            toks,
            vec![
                Tok::Str("root"),
                Tok::Open,
                Tok::Str("a"),
                Tok::Str("1"),
                Tok::Str("b"),
                Tok::Str("2"),
                Tok::Str("c"),
                Tok::Str("v"),
                Tok::Str("d"),
                Tok::Str("3"),
                Tok::Close,
            ]
        );
    }

    #[test]
    fn block_end_ignores_quoted_and_commented_braces() {
        let s = b"{ \"a\" \"}\" // }\n /* } { */ \"b\" \"\\\"}\" } tail";
        assert_eq!(block_end(s, 0), Some(s.len() - 6));
        let q = b"\"k\" \"has { brace\" // { comment\n/* { block } */ \"real\" { }";
        let open = next_open_brace(q, 0, q.len()).unwrap();
        assert_eq!(&q[open..], b"{ }");
    }

    #[test]
    fn parse_loc_tokens_handles_bom_and_stray_braces() {
        let raw = b"\xEF\xBB\xBF#base \"base.txt\"\n} \"lang\" { \"Tokens\" { \"k1\" \"v1\" } } }";
        let mut pairs = Vec::new();
        parse_loc_tokens(raw, true, |k, v| {
            pairs.push((
                String::from_utf8_lossy(k).into_owned(),
                String::from_utf8_lossy(v).into_owned(),
            ));
        });
        assert_eq!(pairs, vec![("k1".to_string(), "v1".to_string())]);
    }

    #[test]
    fn lexer_handles_unterminated_quote_at_eof() {
        let mut lex = Lexer::new("\"a\" \"unterminated");
        assert_eq!(lex.next(), Some(Tok::Str("a")));
        assert_eq!(lex.next(), Some(Tok::Str("unterminated")));
        assert_eq!(lex.next(), None);
        assert_eq!(lex.next(), None);

        let mut esc = Lexer::new("\"trail\\");
        assert_eq!(esc.next(), Some(Tok::Str("trail\\")));
        assert_eq!(esc.next(), None);
    }

    #[test]
    fn parse_kv1_root_skips_header_comments_and_parses_nested_blocks() {
        let src = "// { ignored header brace\n#base \"base.txt\"\n\"Portraits\"\n{\n\t\"PreviewWidth\" \"1920\" [$WIN32]\n\t\"hero_x\" { \"ModelScale\" \"1.2\" }\n}\n";
        let root = parse_kv1_root(src).expect("valid KV1 root");
        assert_eq!(
            root.get("PreviewWidth").and_then(|v| v.as_str()),
            Some("1920")
        );
        assert_eq!(
            root.get("hero_x")
                .and_then(|h| h.get("ModelScale"))
                .and_then(|v| v.as_str()),
            Some("1.2")
        );
    }
}
