//! JSON as the launcher needs it: text into a tree of values (RFC 8259, nothing looser), typed
//! reads from that tree which fail on anything missing or of another type, and writing.

use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::PathBuf;

/// Lists and objects nested deeper than this are refused: the reader calls itself once per level,
/// and text from the network mustn't be able to exhaust the stack.
const MAX_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    /// A whole number below zero.
    Int(i64),
    /// A whole number from zero up.
    Uint(u64),
    /// A number with a fraction or an exponent, or a whole one that doesn't fit 64 bits.
    Float(f64),
    String(String),
    Array(Vec<Value>),
    Object(Object),
}

/// An object's members in the order they were read or added. Of members with the same name, the
/// first one counts.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Object(Vec<(String, Value)>);

/// A type read from a JSON value.
pub trait FromJson: Sized {
    fn from_json(value: &Value) -> Result<Self>;
}

/// A type written as a JSON value.
pub trait ToJson {
    fn to_json(&self) -> Value;
}

/// Reads JSON text.
pub fn parse(text: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(text).context("the JSON isn't valid UTF-8")?;
    let mut reader = Reader { text: text.as_bytes(), pos: 0 };
    let value = reader.value(0)?;
    reader.skip_space();

    if reader.pos != reader.text.len() {
        return reader.fail("unexpected text after the JSON value");
    }

    Ok(value)
}

/// Reads JSON text as a `T`.
pub fn from_slice<T: FromJson>(text: &[u8]) -> Result<T> {
    T::from_json(&parse(text)?)
}

/// Reads JSON text as a `T`.
pub fn from_str<T: FromJson>(text: &str) -> Result<T> {
    from_slice(text.as_bytes())
}

/// An object with these members.
pub fn object<K: Into<String>>(members: impl IntoIterator<Item = (K, Value)>) -> Value {
    Value::Object(Object(members.into_iter().map(|(k, v)| (k.into(), v)).collect()))
}

/// A list of these items.
pub fn array<T: Into<Value>>(items: impl IntoIterator<Item = T>) -> Value {
    Value::Array(items.into_iter().map(Into::into).collect())
}

struct Reader<'a> {
    text: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    /// An error naming the line and column the reader is at.
    fn fail<T>(&self, what: &str) -> Result<T> {
        let before = &self.text[..self.pos.min(self.text.len())];
        let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
        let column = before.iter().rev().take_while(|&&b| b != b'\n').count() + 1;
        bail!("{what} at line {line} column {column}")
    }

    fn word(&mut self, word: &[u8], value: Value) -> Result<Value> {
        if !self.text[self.pos..].starts_with(word) {
            return self.fail("unexpected text");
        }

        self.pos += word.len();
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        self.skip_space();

        match self.peek() {
            None => self.fail("the JSON ends where a value should be"),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b't') => self.word(b"true", Value::Bool(true)),
            Some(b'f') => self.word(b"false", Value::Bool(false)),
            Some(b'n') => self.word(b"null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => self.fail("unexpected character"),
        }
    }

    /// Steps into a list or object, past its opening bracket.
    fn open(&mut self, depth: usize) -> Result<()> {
        if depth >= MAX_DEPTH {
            return self.fail("nested too deep");
        }

        self.pos += 1;
        self.skip_space();
        Ok(())
    }

    /// After an item: steps past a comma (true) or the closing bracket (false).
    fn more(&mut self, close: u8) -> Result<bool> {
        self.skip_space();

        match self.peek() {
            Some(b',') => {
                self.pos += 1;
                Ok(true)
            }
            Some(c) if c == close => {
                self.pos += 1;
                Ok(false)
            }
            _ => self.fail("expected a comma or the closing bracket"),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value> {
        self.open(depth)?;
        let mut items = Vec::new();

        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Array(items));
        }

        loop {
            items.push(self.value(depth + 1)?);

            if !self.more(b']')? {
                return Ok(Value::Array(items));
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value> {
        self.open(depth)?;
        let mut members = Vec::new();

        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Object(Object(members)));
        }

        loop {
            self.skip_space();

            if self.peek() != Some(b'"') {
                return self.fail("expected a member name in quotes");
            }

            let name = self.string()?;
            self.skip_space();

            if self.peek() != Some(b':') {
                return self.fail("expected a colon after the member name");
            }

            self.pos += 1;
            members.push((name, self.value(depth + 1)?));

            if !self.more(b'}')? {
                return Ok(Value::Object(Object(members)));
            }
        }
    }

    /// The string starting at the opening quote the reader is on.
    fn string(&mut self) -> Result<String> {
        self.pos += 1;
        let mut out = String::new();

        loop {
            let start = self.pos;

            while !matches!(self.peek(), None | Some(b'"' | b'\\' | 0..=0x1F)) {
                self.pos += 1;
            }

            // The text is valid UTF-8 and the piece ends before an ASCII byte, so it is too.
            out.push_str(std::str::from_utf8(&self.text[start..self.pos]).context("the JSON isn't valid UTF-8")?);

            match self.peek() {
                None => return self.fail("the JSON ends inside a string"),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    out.push(self.escape()?);
                }
                Some(_) => return self.fail("a control character inside a string"),
            }
        }
    }

    /// The character an escape stands for; the reader is past the backslash.
    fn escape(&mut self) -> Result<char> {
        let Some(kind) = self.peek() else {
            return self.fail("the JSON ends inside a string");
        };
        self.pos += 1;

        Ok(match kind {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.unicode_escape(),
            _ => return self.fail("an unknown escape in a string"),
        })
    }

    /// `\uXXXX`, the reader being past the `u`. A character outside the basic plane is written as
    /// two of them (a surrogate pair); half a pair is refused.
    fn unicode_escape(&mut self) -> Result<char> {
        let first = self.hex4()?;

        let code = match first {
            0xD800..=0xDBFF => {
                if !self.text[self.pos..].starts_with(b"\\u") {
                    return self.fail("half a surrogate pair in a string");
                }

                self.pos += 2;
                let second = self.hex4()?;

                if !(0xDC00..=0xDFFF).contains(&second) {
                    return self.fail("half a surrogate pair in a string");
                }

                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
            }
            0xDC00..=0xDFFF => return self.fail("half a surrogate pair in a string"),
            other => other,
        };

        match char::from_u32(code) {
            Some(c) => Ok(c),
            None => self.fail("an invalid character escape in a string"),
        }
    }

    fn hex4(&mut self) -> Result<u32> {
        let mut value = 0;

        for _ in 0..4 {
            let digit = match self.peek().and_then(|b| (b as char).to_digit(16)) {
                Some(d) => d,
                None => return self.fail("expected four hex digits after \\u"),
            };
            value = value * 16 + digit;
            self.pos += 1;
        }

        Ok(value)
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;

        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }

        self.pos - start
    }

    fn number(&mut self) -> Result<Value> {
        let start = self.pos;
        let negative = self.peek() == Some(b'-');

        if negative {
            self.pos += 1;
        }

        let leading_zero = self.peek() == Some(b'0');
        let whole = self.digits();

        if whole == 0 || (leading_zero && whole > 1) {
            return self.fail("a malformed number");
        }

        let mut integer = true;

        if self.peek() == Some(b'.') {
            self.pos += 1;
            integer = false;

            if self.digits() == 0 {
                return self.fail("a malformed number");
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            integer = false;

            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }

            if self.digits() == 0 {
                return self.fail("a malformed number");
            }
        }

        let text = std::str::from_utf8(&self.text[start..self.pos]).context("the JSON isn't valid UTF-8")?;

        if integer && !negative && let Ok(n) = text.parse::<u64>() {
            return Ok(Value::Uint(n));
        }

        // "-0" stays a float: it is minus zero, which no whole number is.
        if integer && negative && let Ok(n) = text.parse::<i64>() && n != 0 {
            return Ok(Value::Int(n));
        }

        match text.parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(Value::Float(n)),
            _ => self.fail("a number out of range"),
        }
    }
}

impl Value {
    /// What kind of value this is, for error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "true or false",
            Value::Int(_) | Value::Uint(_) | Value::Float(_) => "a number",
            Value::String(_) => "a string",
            Value::Array(_) => "a list",
            Value::Object(_) => "an object",
        }
    }

    fn expected<T>(&self, wanted: &str) -> Result<T> {
        bail!("expected {wanted}, found {}", self.kind())
    }

    /// This value as an object, or an error saying what it is instead.
    pub fn object(&self) -> Result<&Object> {
        match self {
            Value::Object(o) => Ok(o),
            other => other.expected("an object"),
        }
    }

    /// This value as a list, or an error saying what it is instead.
    pub fn array(&self) -> Result<&[Value]> {
        match self {
            Value::Array(items) => Ok(items),
            other => other.expected("a list"),
        }
    }

    /// The member `name` when this is an object that has it.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.as_object()?.get(name)
    }

    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value>> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Uint(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            Value::Uint(n) => i64::try_from(*n).ok(),
            _ => None,
        }
    }
}

impl Object {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Value> {
        self.0.iter_mut().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Sets the member `name`, adding it at the end when there is none.
    pub fn set(&mut self, name: &str, value: Value) {
        match self.get_mut(name) {
            Some(member) => *member = value,
            None => self.0.push((name.to_string(), value)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(n, v)| (n.as_str(), v))
    }

    fn read<T: FromJson>(name: &str, value: &Value) -> Result<T> {
        T::from_json(value).with_context(|| format!("\"{name}\""))
    }

    /// A member that must be there.
    pub fn field<T: FromJson>(&self, name: &str) -> Result<T> {
        match self.get(name) {
            Some(value) => Self::read(name, value),
            None => bail!("\"{name}\" is missing"),
        }
    }

    /// A member that may be missing or null.
    pub fn optional<T: FromJson>(&self, name: &str) -> Result<Option<T>> {
        match self.get(name) {
            Some(value) => Self::read(name, value),
            None => Ok(None),
        }
    }

    /// A member that may be missing, `fallback` standing in for it. A null one is still an error
    /// unless `T` takes null.
    pub fn or<T: FromJson>(&self, name: &str, fallback: T) -> Result<T> {
        match self.get(name) {
            Some(value) => Self::read(name, value),
            None => Ok(fallback),
        }
    }

    /// A member that may be missing, the type's default standing in for it.
    pub fn or_default<T: FromJson + Default>(&self, name: &str) -> Result<T> {
        self.or(name, T::default())
    }
}

impl FromJson for Value {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(value.clone())
    }
}

impl FromJson for String {
    fn from_json(value: &Value) -> Result<Self> {
        match value {
            Value::String(s) => Ok(s.clone()),
            other => other.expected("a string"),
        }
    }
}

impl FromJson for PathBuf {
    fn from_json(value: &Value) -> Result<Self> {
        String::from_json(value).map(PathBuf::from)
    }
}

impl FromJson for bool {
    fn from_json(value: &Value) -> Result<Self> {
        match value {
            Value::Bool(b) => Ok(*b),
            other => other.expected("true or false"),
        }
    }
}

impl FromJson for u64 {
    fn from_json(value: &Value) -> Result<Self> {
        match value {
            Value::Uint(n) => Ok(*n),
            Value::Int(n) => bail!("expected a whole number from zero up, found {n}"),
            Value::Float(n) => bail!("expected a whole number, found {n}"),
            other => other.expected("a number"),
        }
    }
}

impl FromJson for i64 {
    fn from_json(value: &Value) -> Result<Self> {
        match value {
            Value::Int(n) => Ok(*n),
            Value::Uint(n) => i64::try_from(*n).with_context(|| format!("{n} is too large")),
            Value::Float(n) => bail!("expected a whole number, found {n}"),
            other => other.expected("a number"),
        }
    }
}

impl FromJson for u32 {
    fn from_json(value: &Value) -> Result<Self> {
        let n = u64::from_json(value)?;
        u32::try_from(n).with_context(|| format!("{n} is too large"))
    }
}

impl FromJson for i32 {
    fn from_json(value: &Value) -> Result<Self> {
        let n = i64::from_json(value)?;
        i32::try_from(n).with_context(|| format!("{n} is out of range"))
    }
}

impl FromJson for f32 {
    fn from_json(value: &Value) -> Result<Self> {
        match value {
            Value::Float(n) => Ok(*n as f32),
            Value::Uint(n) => Ok(*n as f32),
            Value::Int(n) => Ok(*n as f32),
            other => other.expected("a number"),
        }
    }
}

impl<T: FromJson> FromJson for Option<T> {
    fn from_json(value: &Value) -> Result<Self> {
        match value {
            Value::Null => Ok(None),
            other => T::from_json(other).map(Some),
        }
    }
}

impl<T: FromJson> FromJson for Vec<T> {
    fn from_json(value: &Value) -> Result<Self> {
        value
            .array()?
            .iter()
            .enumerate()
            .map(|(i, item)| T::from_json(item).with_context(|| format!("item {}", i + 1)))
            .collect()
    }
}

impl<T: FromJson> FromJson for HashMap<String, T> {
    fn from_json(value: &Value) -> Result<Self> {
        value.object()?.iter().map(|(name, v)| Ok((name.to_string(), Object::read(name, v)?))).collect()
    }
}

impl<T: FromJson> FromJson for BTreeMap<String, T> {
    fn from_json(value: &Value) -> Result<Self> {
        value.object()?.iter().map(|(name, v)| Ok((name.to_string(), Object::read(name, v)?))).collect()
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::String(s.to_string())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::String(s)
    }
}

impl From<&String> for Value {
    fn from(s: &String) -> Self {
        Value::String(s.clone())
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}

impl From<u64> for Value {
    fn from(n: u64) -> Self {
        Value::Uint(n)
    }
}

impl From<u32> for Value {
    fn from(n: u32) -> Self {
        Value::Uint(n.into())
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Self {
        match u64::try_from(n) {
            Ok(n) => Value::Uint(n),
            Err(_) => Value::Int(n),
        }
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Self {
        i64::from(n).into()
    }
}

impl From<f32> for Value {
    /// Through the shortest text that gives the same `f32` back, so 0.1 is written as 0.1 and not
    /// as the 0.10000000149011612 it is when widened.
    fn from(n: f32) -> Self {
        match format!("{n:?}").parse::<f64>() {
            Ok(n) if n.is_finite() => Value::Float(n),
            _ => Value::Null,
        }
    }
}

impl ToJson for String {
    fn to_json(&self) -> Value {
        self.into()
    }
}

impl ToJson for PathBuf {
    fn to_json(&self) -> Value {
        self.to_string_lossy().as_ref().into()
    }
}

impl ToJson for bool {
    fn to_json(&self) -> Value {
        (*self).into()
    }
}

impl ToJson for u32 {
    fn to_json(&self) -> Value {
        (*self).into()
    }
}

impl ToJson for i32 {
    fn to_json(&self) -> Value {
        (*self).into()
    }
}

impl ToJson for i64 {
    fn to_json(&self) -> Value {
        (*self).into()
    }
}

impl ToJson for f32 {
    fn to_json(&self) -> Value {
        (*self).into()
    }
}

impl<T: ToJson> ToJson for Option<T> {
    fn to_json(&self) -> Value {
        match self {
            Some(value) => value.to_json(),
            None => Value::Null,
        }
    }
}

impl<T: ToJson> ToJson for Vec<T> {
    fn to_json(&self) -> Value {
        Value::Array(self.iter().map(ToJson::to_json).collect())
    }
}

impl<T: ToJson> ToJson for BTreeMap<String, T> {
    fn to_json(&self) -> Value {
        object(self.iter().map(|(name, value)| (name.as_str(), value.to_json())))
    }
}

/// On one line, without spaces.
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::new();
        write_value(&mut out, self, None);
        f.write_str(&out)
    }
}

/// With a member or item per line, indented by two spaces.
pub fn pretty(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, Some(0));
    out
}

/// `indent` is how deep this value sits when writing one member per line, None for one line.
fn write_value(out: &mut String, value: &Value, indent: Option<usize>) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(n) => write!(out, "{n}").expect("writing to a string works"),
        Value::Uint(n) => write!(out, "{n}").expect("writing to a string works"),
        // Debug gives the shortest text that reads back as the same number, with a ".0" on whole
        // ones so they stay floats. JSON has no infinity or NaN.
        Value::Float(n) if n.is_finite() => write!(out, "{n:?}").expect("writing to a string works"),
        Value::Float(_) => out.push_str("null"),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => write_items(out, '[', ']', items.len(), indent, |out, i, inner| write_value(out, &items[i], inner)),
        Value::Object(Object(members)) => write_items(out, '{', '}', members.len(), indent, |out, i, inner| {
            write_string(out, &members[i].0);
            out.push_str(if inner.is_some() { ": " } else { ":" });
            write_value(out, &members[i].1, inner);
        }),
    }
}

fn write_items(out: &mut String, open: char, close: char, count: usize, indent: Option<usize>, item: impl Fn(&mut String, usize, Option<usize>)) {
    out.push(open);
    let inner = indent.map(|level| level + 1);

    for i in 0..count {
        if i > 0 {
            out.push(',');
        }

        if let Some(level) = inner {
            out.push('\n');
            out.push_str(&"  ".repeat(level));
        }

        item(out, i, inner);
    }

    if let Some(level) = indent
        && count > 0
    {
        out.push('\n');
        out.push_str(&"  ".repeat(level));
    }

    out.push(close);
}

fn write_string(out: &mut String, s: &str) {
    out.push('"');

    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).expect("writing to a string works"),
            c => out.push(c),
        }
    }

    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(json: &str) -> Result<Value> {
        parse(json.as_bytes())
    }

    #[test]
    fn reads_every_kind_of_value() {
        let v = text(r#" { "s": "a\"b\\c\/d\b\f\n\r\t\u00e9\ud83d\ude00", "n": [0, -1, 18446744073709551615, -9223372036854775808, 1.5, -0, 1e3, 2E-2, 18446744073709551616],
            "t": true, "f": false, "z": null, "o": {}, "a": [] } "#)
        .unwrap();
        assert_eq!(v.get("s").unwrap().as_str(), Some("a\"b\\c/d\u{8}\u{c}\n\r\t\u{e9}\u{1F600}"));
        assert_eq!(
            v.get("n").unwrap().as_array().unwrap(),
            [
                Value::Uint(0),
                Value::Int(-1),
                Value::Uint(u64::MAX),
                Value::Int(i64::MIN),
                Value::Float(1.5),
                Value::Float(-0.0),
                Value::Float(1000.0),
                Value::Float(0.02),
                Value::Float(18446744073709551616.0),
            ]
        );
        assert_eq!(v.get("t"), Some(&Value::Bool(true)));
        assert_eq!(v.get("f"), Some(&Value::Bool(false)));
        assert_eq!(v.get("z"), Some(&Value::Null));
        assert_eq!(v.get("o"), Some(&object::<&str>([])));
        assert_eq!(v.get("a"), Some(&Value::Array(Vec::new())));
        assert_eq!(text("\"plain \u{e9}\u{1F600}\"").unwrap().as_str(), Some("plain \u{e9}\u{1F600}"));
        assert_eq!(text(" 7 ").unwrap(), Value::Uint(7));
    }

    #[test]
    fn refuses_what_isnt_json() {
        for bad in [
            "",
            " ",
            "{",
            "[",
            "[1,]",
            "[1 2]",
            "{\"a\":1,}",
            "{\"a\" 1}",
            "{a:1}",
            "{'a':1}",
            "{\"a\":1}x",
            "[1] []",
            "tru",
            "True",
            "nul",
            "01",
            "-",
            "-a",
            "1.",
            ".5",
            "1e",
            "1e+",
            "+1",
            "0x10",
            "1e999",
            "NaN",
            "Infinity",
            "\"abc",
            "\"a\nb\"",
            "\"a\tb\"",
            "\"\\x\"",
            "\"\\u12\"",
            "\"\\u12g4\"",
            "\"\\ud800\"",
            "\"\\ud800\\n\"",
            "\"\\ud800\\u0041\"",
            "\"\\udc00\"",
            "// comment\n1",
            "[1] // comment",
            "\u{feff}1",
        ] {
            assert!(text(bad).is_err(), "{bad:?} was accepted");
        }
        assert!(parse(b"\"\xff\"").is_err(), "invalid UTF-8 was accepted");
        assert!(parse(b"\xef\xbb\xbf{}").is_err(), "a byte order mark was accepted");
    }

    #[test]
    fn nesting_has_a_limit() {
        let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(text(&nested(MAX_DEPTH)).is_ok());
        assert!(text(&nested(MAX_DEPTH + 1)).is_err());
        let objects = |depth: usize| format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
        assert!(text(&objects(MAX_DEPTH)).is_ok());
        assert!(text(&objects(MAX_DEPTH + 1)).is_err());
        // Far deeper than the stack could take without the limit.
        assert!(text(&"[".repeat(1_000_000)).is_err());
    }

    #[test]
    fn errors_name_the_place() {
        let e = text("{\n  \"a\": 1,\n  \"b\": tru\n}").unwrap_err();
        assert_eq!(e.to_string(), "unexpected text at line 3 column 8");
        let e = from_str::<Vec<HashMap<String, u32>>>(r#"[{"a":1},{"a":1,"b":"x"}]"#).unwrap_err();
        assert_eq!(format!("{e:#}"), "item 2: \"b\": expected a number, found a string");
    }

    #[test]
    fn typed_reads_are_strict() {
        let v = text(r#"{"name":"x","size":3,"neg":-3,"frac":1.5,"none":null,"list":["a","b"],"big":4294967296}"#).unwrap();
        let o = v.object().unwrap();
        assert_eq!(o.field::<String>("name").unwrap(), "x");
        assert_eq!(o.field::<u64>("size").unwrap(), 3);
        assert_eq!(o.field::<i64>("neg").unwrap(), -3);
        assert_eq!(o.field::<i32>("neg").unwrap(), -3);
        assert_eq!(o.field::<f32>("frac").unwrap(), 1.5);
        assert_eq!(o.field::<f32>("size").unwrap(), 3.0);
        assert_eq!(o.field::<Vec<String>>("list").unwrap(), ["a", "b"]);
        assert_eq!(o.field::<u64>("big").unwrap(), 4294967296);
        assert!(o.field::<String>("missing").is_err());
        assert!(o.field::<String>("size").is_err());
        assert!(o.field::<String>("none").is_err(), "null isn't a string");
        assert!(o.field::<u64>("neg").is_err());
        assert!(o.field::<u64>("frac").is_err());
        assert!(o.field::<i64>("frac").is_err());
        assert!(o.field::<u32>("big").is_err());
        assert!(o.field::<bool>("size").is_err());
        assert!(o.field::<Vec<u64>>("list").is_err());
        assert_eq!(o.optional::<String>("missing").unwrap(), None);
        assert_eq!(o.optional::<String>("none").unwrap(), None);
        assert_eq!(o.optional::<String>("name").unwrap().as_deref(), Some("x"));
        assert!(o.optional::<String>("size").is_err());
        assert_eq!(o.or_default::<String>("missing").unwrap(), "");
        assert_eq!(o.or("missing", 7u32).unwrap(), 7);
        assert_eq!(o.or("size", 7u32).unwrap(), 3);
        assert!(o.or_default::<String>("none").is_err(), "a null member isn't a missing one");
        assert!(v.array().is_err());
        assert!(text("[]").unwrap().object().is_err());
        // The first of two members with one name counts.
        assert_eq!(text(r#"{"a":1,"a":2}"#).unwrap().get("a"), Some(&Value::Uint(1)));
    }

    #[test]
    fn writes_what_it_reads() {
        // A character outside the basic plane goes in by its number: the icon font test reads the
        // sources and takes a literal one for an icon.
        let source = r#"{"s":"q\"\\\n\r\t\b\f\u0001éEMOJI/","n":[0,-1,18446744073709551615,1.5,100.0,1e300,-0.0],"t":true,"f":false,"z":null,"o":{},"a":[]}"#
            .replace("EMOJI", "\u{1F600}");
        let v = text(&source).unwrap();
        assert_eq!(v.to_string(), source);
        assert_eq!(text(&v.to_string()).unwrap(), v);
        assert_eq!(text(&pretty(&v)).unwrap(), v);
        let small = object([("name", "x".into()), ("list", array([1u32, 2])), ("empty", array::<Value>([])), ("inner", object([("on", true.into())]))]);
        assert_eq!(
            pretty(&small),
            "{\n  \"name\": \"x\",\n  \"list\": [\n    1,\n    2\n  ],\n  \"empty\": [],\n  \"inner\": {\n    \"on\": true\n  }\n}"
        );
        assert_eq!(Value::from(0.1f32).to_string(), "0.1");
        assert_eq!(Value::from(187.5f32).to_string(), "187.5");
        assert_eq!(Value::from(200.0f32).to_string(), "200.0");
        assert_eq!(f32::from_json(&text("0.1").unwrap()).unwrap(), 0.1f32);
        assert_eq!(Value::from(-5i64), Value::Int(-5));
        assert_eq!(Value::from(5i64), Value::Uint(5));
        assert_eq!(Value::Float(f64::NAN).to_string(), "null");
    }

    #[test]
    fn members_can_be_changed() {
        let mut v = text(r#"{"a":{"b":1},"list":[{"x":1}]}"#).unwrap();
        v.as_object_mut().unwrap().get_mut("a").unwrap().as_object_mut().unwrap().set("b", 2u32.into());
        v.as_object_mut().unwrap().get_mut("a").unwrap().as_object_mut().unwrap().set("c", "new".into());
        v.as_object_mut().unwrap().get_mut("list").unwrap().as_array_mut().unwrap()[0].as_object_mut().unwrap().set("x", Value::Null);
        assert_eq!(v.to_string(), r#"{"a":{"b":2,"c":"new"},"list":[{"x":null}]}"#);
    }
}
