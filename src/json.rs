//! A small, strict JSON reader for what the app reads: Riot's RiotClientInstalls.json, the Riot and
//! League clients' and Riot's own answers about ranks, and GitHub's lists of releases. Rejects
//! anything malformed, duplicate keys, nesting deeper than 32 and input over 1 MiB.

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// The number as written, checked against JSON's grammar.
    Number(String),
    Str(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn array(&self) -> &[Value] {
        match self {
            Value::Array(items) => items,
            _ => &[],
        }
    }
    /// A whole, non-negative number that fits in a u64.
    pub fn u64(&self) -> Option<u64> {
        match self {
            Value::Number(n) if n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok(),
            _ => None,
        }
    }
}

/// A JSON string at the start of `text` (it begins with the opening quote); what follows it is
/// ignored. Riot's YAML quotes values the same way.
pub fn string_at(text: &str) -> Option<String> {
    Parser { s: text.as_bytes(), pos: 0 }.string()
}

pub fn parse(text: &str) -> Option<Value> {
    if text.len() > 1024 * 1024 {
        return None;
    }
    let mut p = Parser { s: text.as_bytes(), pos: 0 };
    let v = p.value(0)?;
    p.space();
    (p.pos == p.s.len()).then_some(v)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
            self.pos += 1;
        }
    }
    fn take(&mut self, c: u8) -> bool {
        let hit = self.s.get(self.pos) == Some(&c);
        self.pos += hit as usize;
        hit
    }
    fn digits(&mut self) -> usize {
        let start = self.pos;
        while self.s.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        self.pos - start
    }
    fn value(&mut self, depth: u32) -> Option<Value> {
        if depth > 32 {
            return None;
        }
        self.space();
        match *self.s.get(self.pos)? {
            b'{' => {
                self.pos += 1;
                let mut fields: Vec<(String, Value)> = Vec::new();
                self.space();
                if self.take(b'}') {
                    return Some(Value::Object(fields));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    self.space();
                    if !self.take(b':') || fields.iter().any(|(k, _)| *k == key) {
                        return None;
                    }
                    let v = self.value(depth + 1)?;
                    fields.push((key, v));
                    self.space();
                    if self.take(b'}') {
                        return Some(Value::Object(fields));
                    }
                    if !self.take(b',') {
                        return None;
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                self.space();
                if self.take(b']') {
                    return Some(Value::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if self.take(b']') {
                        return Some(Value::Array(items));
                    }
                    if !self.take(b',') {
                        return None;
                    }
                }
            }
            b'"' => self.string().map(Value::Str),
            b't' | b'f' | b'n' => {
                for (word, v) in [("true", Value::Bool(true)), ("false", Value::Bool(false)), ("null", Value::Null)] {
                    if self.s[self.pos..].starts_with(word.as_bytes()) {
                        self.pos += word.len();
                        return Some(v);
                    }
                }
                None
            }
            _ => {
                let start = self.pos;
                self.take(b'-');
                if !self.take(b'0') && self.digits() == 0 {
                    return None;
                }
                if self.take(b'.') && self.digits() == 0 {
                    return None;
                }
                if (self.take(b'e') || self.take(b'E')) && {
                    let _ = self.take(b'+') || self.take(b'-');
                    self.digits() == 0
                } {
                    return None;
                }
                Some(Value::Number(std::str::from_utf8(&self.s[start..self.pos]).ok()?.to_string()))
            }
        }
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = self.s.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok().filter(|_| h.iter().all(u8::is_ascii_hexdigit))
    }
    fn string(&mut self) -> Option<String> {
        if !self.take(b'"') {
            return None;
        }
        // Sized to the quoted text first (escapes only shrink it), so a token in it is never left
        // behind in a smaller buffer that was outgrown.
        let mut end = self.pos;
        while let Some(&b) = self.s.get(end).filter(|b| **b != b'"') {
            end += if b == b'\\' { 2 } else { 1 };
        }
        let mut out = String::with_capacity(end.min(self.s.len()) - self.pos);
        loop {
            let c = *self.s.get(self.pos)?;
            self.pos += 1;
            match c {
                b'"' => return Some(out),
                0..=0x1F => return None,
                b'\\' => {
                    let e = *self.s.get(self.pos)?;
                    self.pos += 1;
                    match e {
                        b'"' | b'\\' | b'/' => out.push(e as char),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut n = self.hex4()?;
                            if (0xD800..0xDC00).contains(&n) {
                                if !(self.take(b'\\') && self.take(b'u')) {
                                    return None;
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    return None;
                                }
                                n = 0x10000 + ((n - 0xD800) << 10) + (low - 0xDC00);
                            }
                            out.push(char::from_u32(n)?);
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // Copy one whole UTF-8 character; the input is a &str, so it is valid.
                    let start = self.pos - 1;
                    let len = match c {
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        0xF0..=0xF7 => 4,
                        _ => 1,
                    };
                    let end = start + len;
                    out.push_str(std::str::from_utf8(self.s.get(start..end)?).ok()?);
                    self.pos = end;
                }
            }
        }
    }
}
