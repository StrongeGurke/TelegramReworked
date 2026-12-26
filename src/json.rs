//! Just enough JSON for animated stickers and GitHub's list of releases.

pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Text(String),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
}

/// Files come from strangers: refuse nesting that would exhaust the stack.
const DEEP: usize = 64;

impl Json {
    pub fn parse(text: &str) -> Option<Json> {
        let mut p = Parser { b: text.as_bytes(), at: 0 };
        let v = p.value(0)?;
        p.space();
        (p.at == p.b.len()).then_some(v)
    }

    pub fn get(&self, name: &str) -> &Json {
        match self {
            Json::Map(m) => m.iter().find(|(k, _)| k == name).map_or(&Json::Null, |(_, v)| v),
            _ => &Json::Null,
        }
    }

    pub fn list(&self) -> &[Json] {
        if let Json::List(l) = self { l } else { &[] }
    }

    pub fn num(&self) -> Option<f32> {
        match self {
            Json::Num(n) => Some(*n as f32),
            Json::Bool(b) => Some(*b as u8 as f32),
            _ => None,
        }
    }

    pub fn text(&self) -> &str {
        if let Json::Text(t) = self { t } else { "" }
    }

    /// `true`, or any number but zero.
    pub fn yes(&self) -> bool {
        self.num().is_some_and(|n| n != 0.0)
    }
}

struct Parser<'a> {
    b: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.b.get(self.at).is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    fn next(&mut self) -> Option<u8> {
        self.space();
        self.b.get(self.at).copied()
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        (self.next()? == c).then(|| self.at += 1)
    }

    fn word(&mut self, w: &str, v: Json) -> Option<Json> {
        self.b[self.at..].starts_with(w.as_bytes()).then(|| {
            self.at += w.len();
            v
        })
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > DEEP {
            return None;
        }
        match self.next()? {
            b'{' => {
                self.at += 1;
                let mut m = Vec::new();
                if self.next()? != b'}' {
                    loop {
                        self.space();
                        let k = self.string()?;
                        self.eat(b':')?;
                        m.push((k, self.value(depth + 1)?));
                        if self.next()? != b',' {
                            break;
                        }
                        self.at += 1;
                    }
                }
                self.eat(b'}')?;
                Some(Json::Map(m))
            }
            b'[' => {
                self.at += 1;
                let mut l = Vec::new();
                if self.next()? != b']' {
                    loop {
                        l.push(self.value(depth + 1)?);
                        if self.next()? != b',' {
                            break;
                        }
                        self.at += 1;
                    }
                }
                self.eat(b']')?;
                Some(Json::List(l))
            }
            b'"' => self.string().map(Json::Text),
            b't' => self.word("true", Json::Bool(true)),
            b'f' => self.word("false", Json::Bool(false)),
            b'n' => self.word("null", Json::Null),
            _ => {
                let from = self.at;
                while self.b.get(self.at).is_some_and(|c| matches!(c, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E')) {
                    self.at += 1;
                }
                let n: f64 = std::str::from_utf8(&self.b[from..self.at]).ok()?.parse().ok()?;
                n.is_finite().then_some(Json::Num(n))
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.b.get(self.at) != Some(&b'"') {
            return None;
        }
        self.at += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.b.get(self.at)?;
            self.at += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.b.get(self.at)?;
                    self.at += 1;
                    let c = match e {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'b' | b'f' => ' ',
                        b'u' => {
                            let first = self.hex()?;
                            let pair = (0xd800..0xdc00).contains(&first) && self.b[self.at..].starts_with(b"\\u");
                            let code = if pair {
                                self.at += 2;
                                0x10000 + ((first - 0xd800) << 10) + self.hex()?.wrapping_sub(0xdc00) % 0x400
                            } else {
                                first
                            };
                            char::from_u32(code).unwrap_or('\u{fffd}')
                        }
                        c => c as char,
                    };
                    out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                c => out.push(c),
            }
        }
    }

    fn hex(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.b.get(self.at..self.at + 4)?).ok()?;
        self.at += 4;
        u32::from_str_radix(h, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_needs() {
        let j = Json::parse(r#" {"a": [1, -2.5e1, true], "b": {"c": "x\"\u00e9\ud83d\ude00"}, "d": null} "#).unwrap();
        let n: Vec<_> = j.get("a").list().iter().filter_map(Json::num).collect();
        assert_eq!(n, [1.0, -25.0, 1.0]);
        assert_eq!(j.get("b").get("c").text(), "x\"é😀");
        assert!(!j.get("d").yes() && !j.get("nothing").yes() && j.get("a").list()[2].yes());
    }

    #[test]
    fn garbage_is_refused() {
        for bad in ["", "{", "[1,", "{\"a\"}", "nul", "1 2", "\"abc", "\"\\u12\"", "[1e999]", &"[".repeat(5000)] {
            assert!(Json::parse(bad).is_none(), "{}", &bad[..bad.len().min(20)]);
        }
    }
}
