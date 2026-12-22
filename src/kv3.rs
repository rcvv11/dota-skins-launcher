//! Source 2 KeyValues3 (`Kv3`) value model and text parser.

use crate::s2res::find_bytes;

#[derive(Debug, Clone)]
pub enum Kv3 {
    Obj(Vec<(String, Kv3)>),
    Arr(Vec<Kv3>),
    Str(String),
    Num(f64),
    Int(i64),
    UInt(u64),
    Bool(bool),
    Blob(Vec<u8>),
    Null,
}

const MAX_KV3_DEPTH: usize = 64;

impl Kv3 {
    pub fn parse(src: &str) -> Option<Self> {
        let mut p = Parser {
            b: src.as_bytes(),
            i: 0,
            depth: 0,
        };
        p.skip();
        p.value()
    }

    pub fn get(&self, key: &str) -> Option<&Kv3> {
        let Kv3::Obj(entries) = self else { return None };
        entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Kv3::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Kv3::Num(n) => Some(*n as f32),
            Kv3::Int(n) => Some(*n as f32),
            Kv3::UInt(n) => Some(*n as f32),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Kv3::Num(n) => Some(*n as i32),
            Kv3::Int(n) => Some(*n as i32),
            Kv3::UInt(n) => Some(*n as i32),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Kv3::UInt(n) => Some(*n),
            Kv3::Int(n) => u64::try_from(*n).ok(),
            Kv3::Num(n) if n.is_finite() && *n >= 0.0 => Some(*n as u64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Kv3::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[Kv3]> {
        match self {
            Kv3::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_blob(&self) -> Option<&[u8]> {
        match self {
            Kv3::Blob(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_vec3(&self) -> Option<[f32; 3]> {
        if let Some(a) = self.as_arr() {
            if a.len() < 3 {
                return None;
            }
            return Some([a[0].as_f32()?, a[1].as_f32()?, a[2].as_f32()?]);
        }
        // Source 2 BehaviorVersion 12 CParticleCollectionVecInput literal objects.
        if matches!(
            self.get("m_nType").and_then(Kv3::as_str),
            None | Some("PVEC_TYPE_LITERAL")
        ) {
            let a = self.get("m_vLiteralValue")?.as_arr()?;
            if a.len() >= 3 {
                return Some([a[0].as_f32()?, a[1].as_f32()?, a[2].as_f32()?]);
            }
        }
        None
    }

    pub fn as_vec4(&self) -> Option<[f32; 4]> {
        let a = self.as_arr()?;
        if a.len() < 4 {
            return None;
        }
        Some([
            a[0].as_f32()?,
            a[1].as_f32()?,
            a[2].as_f32()?,
            a[3].as_f32()?,
        ])
    }

    pub fn as_color(&self) -> Option<[f32; 4]> {
        let a = self.as_arr()?;
        if a.len() < 3 {
            return None;
        }
        let r = a[0].as_f32()? / 255.0;
        let g = a[1].as_f32()? / 255.0;
        let b = a[2].as_f32()? / 255.0;
        let al = a.get(3).and_then(Kv3::as_f32).unwrap_or(255.0) / 255.0;
        Some([
            r.clamp(0.0, 1.0),
            g.clamp(0.0, 1.0),
            b.clamp(0.0, 1.0),
            al.clamp(0.0, 1.0),
        ])
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn skip(&mut self) {
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_whitespace() || c == b',' {
                self.i += 1;
            } else if self.b[self.i..].starts_with(b"<!--") {
                if let Some(end) = find_bytes(&self.b[self.i..], b"-->") {
                    self.i += end + 3;
                } else {
                    self.i = self.b.len();
                }
            } else if self.b[self.i..].starts_with(b"//") {
                while self.i < self.b.len() && self.b[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if self.b[self.i..].starts_with(b"/*") {
                if let Some(end) = find_bytes(&self.b[self.i + 2..], b"*/") {
                    self.i += 2 + end + 2;
                } else {
                    self.i = self.b.len();
                }
            } else {
                break;
            }
        }
    }

    fn value(&mut self) -> Option<Kv3> {
        if self.depth >= MAX_KV3_DEPTH {
            return None;
        }
        self.skip();
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Some(Kv3::Str(self.quoted()?)),
            b'#' if self.b[self.i..].starts_with(b"#[") => {
                if let Some(end) = find_bytes(&self.b[self.i..], b"]") {
                    self.i += end + 1;
                } else {
                    self.i = self.b.len();
                }
                Some(Kv3::Null)
            }
            _ => {
                let tok = self.bare_token();
                if tok.is_empty() {
                    return None;
                }
                if self.peek() == Some(b':') {
                    self.i += 1;
                    self.depth += 1;
                    let v = self.value();
                    self.depth -= 1;
                    return v;
                }
                match tok.as_str() {
                    "true" => Some(Kv3::Bool(true)),
                    "false" => Some(Kv3::Bool(false)),
                    "null" => Some(Kv3::Null),
                    _ => {
                        if let Some(n) = tok.parse::<f64>().ok().filter(|n| n.is_finite()) {
                            Some(Kv3::Num(n))
                        } else {
                            Some(Kv3::Str(tok))
                        }
                    }
                }
            }
        }
    }

    fn object(&mut self) -> Option<Kv3> {
        if self.depth >= MAX_KV3_DEPTH {
            return None;
        }
        self.depth += 1;
        self.i += 1;
        let mut entries = Vec::new();
        loop {
            self.skip();
            match self.peek() {
                None | Some(b'}') => {
                    if self.peek() == Some(b'}') {
                        self.i += 1;
                    }
                    break;
                }
                _ => {}
            }
            let key = if self.peek() == Some(b'"') {
                match self.quoted() {
                    Some(k) => k,
                    None => {
                        self.depth -= 1;
                        return None;
                    }
                }
            } else {
                self.bare_token()
            };
            if key.is_empty() {
                break;
            }
            self.skip();
            if self.peek() == Some(b'=') {
                self.i += 1;
            }
            let Some(val) = self.value() else {
                self.depth -= 1;
                return None;
            };
            entries.push((key, val));
        }
        self.depth -= 1;
        Some(Kv3::Obj(entries))
    }

    fn array(&mut self) -> Option<Kv3> {
        if self.depth >= MAX_KV3_DEPTH {
            return None;
        }
        self.depth += 1;
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.skip();
            match self.peek() {
                None | Some(b']') => {
                    if self.peek() == Some(b']') {
                        self.i += 1;
                    }
                    break;
                }
                _ => {}
            }
            let Some(val) = self.value() else {
                self.depth -= 1;
                return None;
            };
            items.push(val);
        }
        self.depth -= 1;
        Some(Kv3::Arr(items))
    }

    fn quoted(&mut self) -> Option<String> {
        if self.b[self.i..].starts_with(b"\"\"\"") {
            self.i += 3;
            let start = self.i;
            if let Some(end) = find_bytes(&self.b[self.i..], b"\"\"\"") {
                let s = String::from_utf8_lossy(&self.b[start..start + end]).into_owned();
                self.i += end + 3;
                return Some(s);
            }
            self.i = self.b.len();
            return Some(String::new());
        }
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Some(String::from_utf8_lossy(&out).into_owned());
            }
            if c == b'\\' && self.i < self.b.len() {
                let next = self.b[self.i];
                self.i += 1;
                match next {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    other => out.push(other),
                }
            } else {
                out.push(c);
            }
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    fn bare_token(&mut self) -> String {
        let start = self.i;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_whitespace()
                || matches!(c, b'=' | b'{' | b'}' | b'[' | b']' | b',' | b':' | b'"')
                || (c == b'/' && matches!(self.b.get(self.i + 1), Some(b'/' | b'*')))
            {
                break;
            }
            self.i += 1;
        }
        String::from_utf8_lossy(&self.b[start..self.i]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::Kv3;

    #[test]
    fn parses_kv3_and_helpers() {
        let src = r#"
        <!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} -->
        {
            m_hSnapshot = resource:"particles/test.vsnap"
            m_vecOffset = [ 1.0, 2.5, -3.0 ]
            m_Color = [ 255, 128, 0 ]
            m_bFlag = true
            m_materialGroups = [
                {
                    m_name = "default"
                    m_materials = [ resource:"materials/a.vmat" ]
                }
            ]
        }
        "#;
        let root = Kv3::parse(src).unwrap();
        assert_eq!(
            root.get("m_hSnapshot").and_then(Kv3::as_str),
            Some("particles/test.vsnap")
        );
        assert_eq!(
            root.get("m_vecOffset").and_then(Kv3::as_vec3),
            Some([1.0, 2.5, -3.0])
        );
        assert_eq!(root.get("m_bFlag").and_then(Kv3::as_bool), Some(true));
        let col = root.get("m_Color").and_then(Kv3::as_color).unwrap();
        assert!((col[0] - 1.0).abs() < 1e-5 && (col[2]).abs() < 1e-5);

        let groups = crate::skins::parse_groups_kv3(&root);
        assert_eq!(groups, vec![vec!["materials/a.vmat".to_string()]]);

        // UTF-8 preservation inside quoted strings and recursion depth cap.
        let utf8 = Kv3::parse(r#"{ name = "Клинок Хаоса 🔥" }"#).unwrap();
        assert_eq!(
            utf8.get("name").and_then(Kv3::as_str),
            Some("Клинок Хаоса 🔥")
        );

        let deep = "[".repeat(128) + &"]".repeat(128);
        assert!(Kv3::parse(&deep).is_none());

        // Negative Int must not wrap in as_u64, non-finite float tokens stay strings,
        // and bare tokens stop at inline comments.
        assert_eq!(Kv3::Int(-1).as_u64(), None);
        assert_eq!(Kv3::Int(42).as_u64(), Some(42));
        let edge = Kv3::parse("{ a = nan b = inf c = foo//bar\n d = baz/*comment*/ }").unwrap();
        assert_eq!(edge.get("a").and_then(Kv3::as_str), Some("nan"));
        assert_eq!(edge.get("b").and_then(Kv3::as_str), Some("inf"));
        assert_eq!(edge.get("c").and_then(Kv3::as_str), Some("foo"));
        assert_eq!(edge.get("d").and_then(Kv3::as_str), Some("baz"));
    }
}
