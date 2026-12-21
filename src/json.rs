//! A small JSON reader, enough for the game's block models and blockstates.

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    /// Keys keep their order: the first blockstate variant matters.
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(entries) => Some(entries),
            _ => None,
        }
    }
}

pub fn parse(text: &str) -> Result<Value> {
    let mut parser = Parser { bytes: text.as_bytes(), i: 0 };
    let value = parser.value(0)?;
    parser.skip_whitespace();
    if parser.i != parser.bytes.len() {
        bail!("JSON: trailing text at position {}", parser.i);
    }
    Ok(value)
}

const MAX_DEPTH: usize = 128;

struct Parser<'a> {
    bytes: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            bail!("JSON nested too deeply");
        }
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => bail!("JSON: value expected at position {}", self.i),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value> {
        self.i += 1;
        let mut entries = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Value::Object(entries));
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.expect(b':')?;
            entries.push((key, self.value(depth + 1)?));
            self.skip_whitespace();
            match self.next() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Value::Object(entries)),
                _ => bail!("JSON: ',' or '}}' expected at position {}", self.i),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value> {
        self.i += 1;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_whitespace();
            match self.next() {
                Some(b',') => continue,
                Some(b']') => return Ok(Value::Array(items)),
                _ => bail!("JSON: ',' or ']' expected at position {}", self.i),
            }
        }
    }

    fn string(&mut self) -> Result<String> {
        if self.next() != Some(b'"') {
            bail!("JSON: string expected at position {}", self.i);
        }
        let mut bytes = Vec::new();
        loop {
            match self.next() {
                Some(b'"') => break,
                Some(b'\\') => match self.next() {
                    Some(b'n') => bytes.push(b'\n'),
                    Some(b't') => bytes.push(b'\t'),
                    Some(b'r') => bytes.push(b'\r'),
                    Some(b'b') => bytes.push(8),
                    Some(b'f') => bytes.push(12),
                    Some(b'u') => {
                        let code = self.hex4()?;
                        // A surrogate pair encodes characters beyond the basic plane.
                        let character = if (0xD800..0xDC00).contains(&code) && self.bytes[self.i..].starts_with(b"\\u") {
                            self.i += 2;
                            let low = self.hex4()?;
                            char::from_u32(0x10000 + ((code - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF))
                        } else {
                            char::from_u32(code)
                        };
                        let mut buffer = [0u8; 4];
                        bytes.extend_from_slice(character.unwrap_or('\u{FFFD}').encode_utf8(&mut buffer).as_bytes());
                    }
                    Some(other) => bytes.push(other),
                    None => bail!("JSON: unterminated string"),
                },
                Some(byte) => bytes.push(byte),
                None => bail!("JSON: unterminated string"),
            }
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn hex4(&mut self) -> Result<u32> {
        let digits = self.bytes.get(self.i..self.i + 4).and_then(|d| std::str::from_utf8(d).ok());
        let code = digits.and_then(|d| u32::from_str_radix(d, 16).ok());
        let Some(code) = code else { bail!("JSON: invalid \\u escape at position {}", self.i) };
        self.i += 4;
        Ok(code)
    }

    fn number(&mut self) -> Result<Value> {
        let start = self.i;
        while matches!(self.peek(), Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
            self.i += 1;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.i])?;
        match text.parse() {
            Ok(n) => Ok(Value::Number(n)),
            Err(_) => bail!("JSON: invalid number '{text}'"),
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> Result<Value> {
        if !self.bytes[self.i..].starts_with(word.as_bytes()) {
            bail!("JSON: '{word}' expected at position {}", self.i);
        }
        self.i += word.len();
        Ok(value)
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        self.skip_whitespace();
        if self.next() != Some(byte) {
            bail!("JSON: '{}' expected at position {}", byte as char, self.i);
        }
        Ok(())
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.i).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let byte = self.peek();
        self.i += 1;
        byte
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_model_is_parsed() {
        let model = parse(r#"{ "parent": "block/cube_all", "textures": { "all": "block/stone" }, "x": 90, "ok": [true, null] }"#)
            .unwrap();
        assert_eq!(model.get("parent").and_then(Value::as_str), Some("block/cube_all"));
        assert_eq!(model.get("textures").and_then(|t| t.get("all")).and_then(Value::as_str), Some("block/stone"));
        assert_eq!(model.get("x").and_then(Value::as_f64), Some(90.0));
        assert_eq!(model.get("ok").and_then(Value::as_array).map(<[Value]>::len), Some(2));
    }

    #[test]
    fn escapes_are_decoded() {
        assert_eq!(parse(r#""a\"b\u00e9""#).unwrap(), Value::String("a\"bé".to_owned()));
    }

    #[test]
    fn malformed_json_is_rejected() {
        assert!(parse("{ \"a\": }").is_err());
        assert!(parse("[1, 2").is_err());
    }
}
