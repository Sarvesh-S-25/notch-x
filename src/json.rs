//! A small JSON reader and writer that keeps the order of everything, for editing the settings
//! files of other programs without disturbing what is already in them.

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// Numbers, true, false and null, exactly as they were written.
    Raw(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn gap(&mut self) -> Option<u8> {
        while self.b.get(self.at).is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
        self.b.get(self.at).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        let hit = self.gap() == Some(c);
        self.at += hit as usize;
        hit
    }
    fn hex(&mut self) -> Option<u32> {
        let s = std::str::from_utf8(self.b.get(self.at..self.at + 4)?).ok()?;
        self.at += 4;
        u32::from_str_radix(s, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out: Vec<u8> = vec![];
        loop {
            let c = *self.b.get(self.at)?;
            self.at += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.b.get(self.at)?;
                    self.at += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let mut v = self.hex()?;
                            if (0xD800..0xDC00).contains(&v) && self.b.get(self.at..self.at + 2) == Some(b"\\u") {
                                self.at += 2;
                                v = 0x10000 + ((v - 0xD800) << 10) + (self.hex()?.wrapping_sub(0xDC00) & 0x3ff);
                            }
                            let mut b = [0; 4];
                            out.extend(char::from_u32(v).unwrap_or('\u{fffd}').encode_utf8(&mut b).bytes());
                        }
                        b'"' | b'\\' | b'/' => out.push(e),
                        _ => return None,
                    }
                }
                c => out.push(c),
            }
        }
    }
    fn value(&mut self, deep: u32) -> Option<Json> {
        if deep > 100 {
            return None;
        }
        match self.gap()? {
            b'"' => self.string().map(Json::Str),
            b'[' => {
                self.at += 1;
                let mut v = vec![];
                if self.eat(b']') {
                    return Some(Json::Arr(v));
                }
                loop {
                    v.push(self.value(deep + 1)?);
                    if self.eat(b']') {
                        return Some(Json::Arr(v));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'{' => {
                self.at += 1;
                let mut v = vec![];
                if self.eat(b'}') {
                    return Some(Json::Obj(v));
                }
                loop {
                    let k = self.string()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    v.push((k, self.value(deep + 1)?));
                    if self.eat(b'}') {
                        return Some(Json::Obj(v));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            _ => {
                let s = self.at;
                while self.b.get(self.at).is_some_and(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c)) {
                    self.at += 1;
                }
                let t = std::str::from_utf8(&self.b[s..self.at]).ok()?;
                (["true", "false", "null"].contains(&t) || t.parse::<f64>().is_ok()).then(|| Json::Raw(t.into()))
            }
        }
    }
}

impl Json {
    /// None for anything that isn't plain JSON, comments included.
    pub fn parse(s: &str) -> Option<Json> {
        let mut r = Reader { b: s.trim_start_matches('\u{feff}').as_bytes(), at: 0 };
        let v = r.value(0)?;
        r.gap().is_none().then_some(v)
    }
    pub fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|x| x.0 == k).map(|x| &x.1),
            _ => None,
        }
    }
    pub fn text(&self, k: &str) -> Option<&str> {
        match self.get(k) {
            Some(Json::Str(s)) => Some(s),
            _ => None,
        }
    }
    pub fn list(&self) -> &[Json] {
        match self {
            Json::Arr(v) => v,
            _ => &[],
        }
    }
    /// The value under a key, created if it isn't there.
    pub fn slot(&mut self, k: &str, new: Json) -> Option<&mut Json> {
        let Json::Obj(v) = self else { return None };
        let i = v.iter().position(|x| x.0 == k).unwrap_or_else(|| {
            v.push((k.into(), new));
            v.len() - 1
        });
        Some(&mut v[i].1)
    }
    fn put(&self, o: &mut String, pad: usize) {
        let line = |o: &mut String, n: usize| {
            o.push('\n');
            o.extend(std::iter::repeat_n(' ', n * 2));
        };
        match self {
            Json::Raw(s) => o.push_str(s),
            Json::Str(s) => quote(s, o),
            Json::Arr(v) if v.is_empty() => o.push_str("[]"),
            Json::Obj(v) if v.is_empty() => o.push_str("{}"),
            Json::Arr(v) => {
                o.push('[');
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        o.push(',');
                    }
                    line(o, pad + 1);
                    x.put(o, pad + 1);
                }
                line(o, pad);
                o.push(']');
            }
            Json::Obj(v) => {
                o.push('{');
                for (i, (k, x)) in v.iter().enumerate() {
                    if i > 0 {
                        o.push(',');
                    }
                    line(o, pad + 1);
                    quote(k, o);
                    o.push_str(": ");
                    x.put(o, pad + 1);
                }
                line(o, pad);
                o.push('}');
            }
        }
    }
    pub fn print(&self) -> String {
        let mut o = String::new();
        self.put(&mut o, 0);
        o.push('\n');
        o
    }
}

pub fn quoted(s: &str) -> String {
    let mut o = String::new();
    quote(s, &mut o);
    o
}

fn quote(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 32 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_it_reads() {
        let t = "{\n  \"z\": 1.50,\n  \"a\": [\n    true,\n    null,\n    \"é \\\"x\\\" \\\\ \\n 🎵\"\n  ],\n  \"e\": {},\n  \"n\": -2e9\n}\n";
        let j = Json::parse(t).unwrap();
        assert_eq!(j.print(), t);
        assert_eq!(Json::parse("\"\\ud83c\\udfb5\\u00e9\\/\""), Some(Json::Str("🎵é/".into())));
        assert_eq!(Json::parse("\u{feff}{}"), Some(Json::Obj(vec![])));
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        for bad in ["", "{", "{\"a\":1,}", "[1 2]", "// note\n{}", "{\"a\":1} x", "{a:1}", "\"open", "nope", "[\"\\x\"]"] {
            assert_eq!(Json::parse(bad), None, "{bad}");
        }
        assert_eq!(Json::parse(&"[".repeat(5000)), None);
    }
}
