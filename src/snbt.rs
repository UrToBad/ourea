//! NBT written as text, as in commands: `{id:"minecraft:armor_stand",Small:1b,Pos:[0.5d,64d,0.5d]}`.

use std::collections::HashMap;

use anyhow::{Result, bail, ensure};

use crate::nbt::Tag;

/// Guards against texts nesting forever.
const MAX_DEPTH: usize = 512;

pub fn parse(text: &str) -> Result<Tag> {
    let mut reader = Reader { text, pos: 0 };
    let tag = reader.value(0)?;
    reader.skip_spaces();
    ensure!(reader.pos == text.len(), "more text after the end, at {}", reader.pos);
    Ok(tag)
}

struct Reader<'a> {
    text: &'a str,
    pos: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let letter = self.peek()?;
        self.pos += letter.len_utf8();
        Some(letter)
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.next();
        }
    }

    /// Passes over `wanted` if it comes next.
    fn takes(&mut self, wanted: char) -> bool {
        self.skip_spaces();
        let is_next = self.peek() == Some(wanted);
        if is_next {
            self.next();
        }
        is_next
    }

    fn expect(&mut self, wanted: char) -> Result<()> {
        ensure!(self.takes(wanted), "expected {wanted:?} at {}", self.pos);
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Result<Tag> {
        ensure!(depth <= MAX_DEPTH, "nested too deeply");
        self.skip_spaces();
        match self.peek() {
            Some('{') => self.compound(depth),
            Some('[') => self.list(depth),
            Some('"' | '\'') => Ok(Tag::String(self.quoted()?)),
            Some(_) => {
                let word = self.word();
                ensure!(!word.is_empty(), "expected a value at {}", self.pos);
                Ok(tag_of_word(word))
            }
            None => bail!("the text is cut short"),
        }
    }

    fn compound(&mut self, depth: usize) -> Result<Tag> {
        self.expect('{')?;
        let mut entries = HashMap::new();
        while !self.takes('}') {
            self.skip_spaces();
            let key = match self.peek() {
                Some('"' | '\'') => self.quoted()?,
                _ => self.word().to_owned(),
            };
            self.expect(':')?;
            entries.insert(key, self.value(depth + 1)?);
            if !self.takes(',') {
                self.expect('}')?;
                break;
            }
        }
        Ok(Tag::Compound(entries))
    }

    fn list(&mut self, depth: usize) -> Result<Tag> {
        self.expect('[')?;
        let kind = ['B', 'I', 'L'].into_iter().find(|kind| self.text[self.pos..].starts_with(&format!("{kind};")));
        self.pos += if kind.is_some() { 2 } else { 0 };
        let mut values = Vec::new();
        while !self.takes(']') {
            values.push(self.value(depth + 1)?);
            if !self.takes(',') {
                self.expect(']')?;
                break;
            }
        }
        let numbers = || values.iter().filter_map(Tag::as_i64);
        Ok(match kind {
            Some('B') => Tag::ByteArray(numbers().map(|n| n as i8).collect()),
            Some('I') => Tag::IntArray(numbers().map(|n| n as i32).collect()),
            Some(_) => Tag::LongArray(numbers().collect()),
            None => Tag::List(values),
        })
    }

    fn quoted(&mut self) -> Result<String> {
        let quote = self.next();
        let mut out = String::new();
        loop {
            match self.next() {
                None => bail!("a text without its closing quote"),
                letter if letter == quote => return Ok(out),
                Some('\\') => match self.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('s') => out.push(' '),
                    Some(kind @ ('x' | 'u' | 'U')) => {
                        let length = match kind {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        let code: String = (0..length).filter_map(|_| self.next()).collect();
                        // Half of a pair, for what is beyond 16 bits, does not show.
                        out.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                    }
                    Some(letter) => out.push(letter),
                    None => {}
                },
                Some(letter) => out.push(letter),
            }
        }
    }

    fn word(&mut self) -> &str {
        let start = self.pos;
        while self.peek().is_some_and(|letter| letter.is_alphanumeric() || "_-.+".contains(letter)) {
            self.next();
        }
        &self.text[start..self.pos]
    }
}

/// A number, by its suffix, `true` or `false`, or a text without quotes.
fn tag_of_word(word: &str) -> Tag {
    let text = || Tag::String(word.to_owned());
    match word {
        "true" => return Tag::Byte(1),
        "false" => return Tag::Byte(0),
        _ => {}
    }
    // Neither `infinity` nor `nan`, which Rust would read.
    if !word.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c)) || word.contains(['i', 'n']) {
        return text();
    }
    let (digits, suffix) = match word.char_indices().last() {
        Some((at, suffix)) if suffix.is_ascii_alphabetic() => (&word[..at], suffix.to_ascii_lowercase()),
        _ => (word, ' '),
    };
    let read = match suffix {
        'b' => digits.parse().ok().map(Tag::Byte),
        's' => digits.parse().ok().map(Tag::Short),
        'l' => digits.parse().ok().map(Tag::Long),
        'f' => digits.parse().ok().map(Tag::Float),
        'd' => digits.parse().ok().map(Tag::Double),
        ' ' => digits.parse().ok().map(Tag::Int).or_else(|| digits.parse().ok().map(Tag::Double)),
        _ => None,
    };
    read.unwrap_or_else(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_are_read() {
        let tag = parse(
            r#"{id: "minecraft:armor_stand", Small:1b, NoBasePlate:true, Pose:{Head:[10.0f,-2.5E1f,0f]}, "minecraft:a b":'it\'s "me"',
                equipment:{head:{id:"minecraft:iron_helmet",count:1}}, UUID:[I;1,-2,3,4], long:[L;5L], Tags:[], x:-12, y:1.5d, name:stone}"#,
        )
        .unwrap();
        assert_eq!(tag.get("id").and_then(Tag::as_str), Some("minecraft:armor_stand"));
        assert_eq!(tag.get("Small"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("NoBasePlate"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("Pose").unwrap().get("Head"), Some(&Tag::List(vec![Tag::Float(10.0), Tag::Float(-25.0), Tag::Float(0.0)])));
        assert_eq!(tag.get("minecraft:a b").and_then(Tag::as_str), Some("it's \"me\""));
        assert_eq!(tag.get("equipment").unwrap().get("head").unwrap().get("count"), Some(&Tag::Int(1)));
        assert_eq!(tag.get("UUID"), Some(&Tag::IntArray(vec![1, -2, 3, 4])));
        assert_eq!(tag.get("long"), Some(&Tag::LongArray(vec![5])));
        assert_eq!(tag.get("Tags"), Some(&Tag::List(vec![])));
        assert_eq!(tag.get("x"), Some(&Tag::Int(-12)));
        assert_eq!(tag.get("y"), Some(&Tag::Double(1.5)));
        assert_eq!(tag.get("name").and_then(Tag::as_str), Some("stone"));
    }

    #[test]
    fn wrong_texts_are_refused() {
        for wrong in ["", "{", "{a:1", "{a 1}", "[1,2", "\"open", "{a:1} b", "{a:}"] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }
}
