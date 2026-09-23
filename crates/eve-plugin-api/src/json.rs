//! Small bounded JSON reader for protocol objects; no numeric conversion needed.
use crate::FrameError;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    String(String),
    Number(String),
    Object(BTreeMap<String, Value>),
    Bool(bool),
    Null,
    /// Arrays: length and items are irrelevant to the readers that use
    /// this type (framing ignores them; schema validation rejects them
    /// for typed fields without inspecting contents).
    Ignored,
}

pub(crate) fn parse(text: &str) -> Result<Value, FrameError> {
    let mut reader = Reader { text, pos: 0 };
    let value = reader.value(0)?;
    reader.ws();
    if reader.pos != text.len() {
        return Err(FrameError::Malformed);
    }
    Ok(value)
}

struct Reader<'a> {
    text: &'a str,
    pos: usize,
}
impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r')) {
            self.pos += 1;
        }
    }
    fn take(&mut self, byte: u8) -> bool {
        self.ws();
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, byte: u8) -> Result<(), FrameError> {
        if self.take(byte) {
            Ok(())
        } else {
            Err(FrameError::Malformed)
        }
    }
    fn hex(&mut self) -> Result<u16, FrameError> {
        let text = self
            .text
            .get(self.pos..self.pos + 4)
            .ok_or(FrameError::Malformed)?;
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(FrameError::Malformed);
        }
        self.pos += 4;
        u16::from_str_radix(text, 16).map_err(|_| FrameError::Malformed)
    }
    fn string(&mut self) -> Result<String, FrameError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.peek().ok_or(FrameError::Malformed)? {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.peek().ok_or(FrameError::Malformed)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex()?;
                            let code = if (0xd800..=0xdbff).contains(&first) {
                                // No whitespace is permitted within a surrogate pair.
                                if !self.text[self.pos..].starts_with("\\u") {
                                    return Err(FrameError::Malformed);
                                }
                                self.pos += 2;
                                let low = self.hex()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err(FrameError::Malformed);
                                }
                                0x10000 + ((u32::from(first) - 0xd800) << 10) + u32::from(low)
                                    - 0xdc00
                            } else {
                                u32::from(first)
                            };
                            out.push(char::from_u32(code).ok_or(FrameError::Malformed)?);
                        }
                        _ => return Err(FrameError::Malformed),
                    }
                }
                0..=31 => return Err(FrameError::Malformed),
                _ => {
                    let ch = self.text[self.pos..]
                        .chars()
                        .next()
                        .ok_or(FrameError::Malformed)?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }
    fn digits(&mut self) -> Result<(), FrameError> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if start == self.pos {
            Err(FrameError::Malformed)
        } else {
            Ok(())
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, FrameError> {
        if depth >= 32 {
            return Err(FrameError::InvalidValue("nesting_limit"));
        }
        self.ws();
        match self.peek() {
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b'{') => {
                self.pos += 1;
                let mut members = BTreeMap::new();
                if self.take(b'}') {
                    return Ok(Value::Object(members));
                }
                loop {
                    let key = self.string()?;
                    self.expect(b':')?;
                    let value = self.value(depth + 1)?;
                    if members.insert(key, value).is_some() {
                        return Err(FrameError::Malformed);
                    }
                    if self.take(b'}') {
                        return Ok(Value::Object(members));
                    }
                    self.expect(b',')?;
                }
            }
            Some(b'[') => {
                self.pos += 1;
                if self.take(b']') {
                    return Ok(Value::Ignored);
                }
                loop {
                    self.value(depth + 1)?;
                    if self.take(b']') {
                        return Ok(Value::Ignored);
                    }
                    self.expect(b',')?;
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let start = self.pos;
                if self.peek() == Some(b'-') {
                    self.pos += 1;
                }
                if self.peek() == Some(b'0') {
                    self.pos += 1;
                } else {
                    self.digits()?;
                }
                if self.peek() == Some(b'.') {
                    self.pos += 1;
                    self.digits()?;
                }
                if matches!(self.peek(), Some(b'e' | b'E')) {
                    self.pos += 1;
                    if matches!(self.peek(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                    self.digits()?;
                }
                Ok(Value::Number(self.text[start..self.pos].to_owned()))
            }
            _ => {
                for (literal, value) in [
                    ("true", Value::Bool(true)),
                    ("false", Value::Bool(false)),
                    ("null", Value::Null),
                ] {
                    if self.text[self.pos..].starts_with(literal) {
                        self.pos += literal.len();
                        return Ok(value);
                    }
                }
                Err(FrameError::Malformed)
            }
        }
    }
}
