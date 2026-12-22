//! The `chatterino.json` module, ported from `api/JSON.cpp`,
//! `api/JSONParse.cpp` and `api/JSONStringify.cpp`.
//!
//! `json.null` is a null light userdata, so `null` survives a round trip.
//! Strings are bytes on both sides: invalid UTF-8 passes through.

use mlua::{LightUserData, Lua, MultiValue, Table, Value, Variadic};

use crate::limits::Steps;
use crate::sandbox::function;
use crate::state::{Plugin, type_name};

/// `SaxHandler::MAX_NESTING` and `ENCODE_MAX_DEPTH`.
const MAX_DEPTH: usize = 256;
/// `ENCODE_MAX_TABLE_LENGTH`: about a million.
const ENCODE_MAX_TABLE_LENGTH: usize = 1 << 20;
/// The longest text `stringify` makes. It isn't in the memory Lua counts,
/// and a small table that refers to itself a few times has no end.
const MAX_OUTPUT: usize = 64 << 20;
/// The widest indentation, or a small table would make a huge text.
const MAX_INDENT: usize = 64;

/// `loadJson`: the module table.
pub(super) fn load(lua: &Lua, _: &Plugin, _: MultiValue) -> mlua::Result<Table> {
    // `tostring(json.null)` is "null". Light userdata share one metatable.
    let metatable = lua.create_table()?;
    metatable.raw_set(
        "__tostring",
        lua.create_function(|_, value: LightUserData| {
            Ok(if value.0.is_null() {
                "null".to_owned()
            } else {
                format!("{:p}", value.0)
            })
        })?,
    )?;
    lua.set_type_metatable::<LightUserData>(Some(metatable));

    let module = lua.create_table()?;
    module.set("parse", function(lua, parse)?)?;
    module.set("stringify", function(lua, stringify)?)?;
    module.set("null", Value::NULL)?;
    Ok(module)
}

/// `tbl->get_or(key, ...)`: `nil` for a missing option, and also where there
/// are no options.
fn option(options: Option<&Value>, key: &str) -> mlua::Result<Value> {
    match options {
        Some(Value::Table(table)) => table.get(key),
        _ => Ok(Value::Nil),
    }
}

/// Anything but a boolean is the default, which is `false`.
fn flag(options: Option<&Value>, key: &str) -> mlua::Result<bool> {
    Ok(option(options, key)?.as_boolean().unwrap_or(false))
}

// ---------------------------------------------------------------------------
// Parsing

/// `jsonParse`: `json.parse(string[, options])`.
fn parse(lua: &Lua, plugin: &Plugin, args: Variadic<Value>) -> mlua::Result<Value> {
    let text = match args.first() {
        Some(text @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => {
            lua.coerce_string(text.clone())?
        }
        Some(other) => {
            return fail(format!(
                "bad argument #1 to 'parse' (string expected, got {})",
                type_name(other)
            ));
        }
        None => None,
    };
    let Some(text) = text else {
        return fail("bad argument #1 to 'parse' (expected at least one argument)");
    };
    let options = args.get(1);
    let bytes = text.as_bytes();
    let mut parser = Parser {
        lua,
        input: &bytes,
        pos: 0,
        allow_comments: flag(options, "allow_comments")?,
        allow_trailing_commas: flag(options, "allow_trailing_commas")?,
        steps: Steps::new(plugin),
    };
    let fail = |message: String, pos: usize| {
        mlua::Error::runtime(format!("Failed to parse JSON: {message} pos: {pos}"))
    };
    let value = match parser.document() {
        Ok(value) => value,
        Err(Failure::Json(message)) => return Err(fail(message.to_owned(), parser.pos)),
        Err(Failure::Lua(err)) => return Err(err),
    };
    if parser.pos != bytes.len() {
        return Err(mlua::Error::runtime("Failed to parse JSON: trailing junk"));
    }
    Ok(value)
}

enum Failure {
    Json(&'static str),
    Lua(mlua::Error),
}

impl From<mlua::Error> for Failure {
    fn from(err: mlua::Error) -> Self {
        Failure::Lua(err)
    }
}

type Parsed<T> = Result<T, Failure>;

struct Parser<'a> {
    lua: &'a Lua,
    input: &'a [u8],
    pos: usize,
    allow_comments: bool,
    allow_trailing_commas: bool,
    steps: Steps<'a>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    /// Skips whitespace and, if allowed, comments.
    fn skip_whitespace(&mut self) -> Parsed<()> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'/') if self.allow_comments => match self.input.get(self.pos + 1) {
                    Some(b'/') => {
                        let rest = &self.input[self.pos..];
                        self.pos += rest
                            .iter()
                            .position(|&b| b == b'\n')
                            .map_or(rest.len(), |at| at + 1);
                    }
                    Some(b'*') => {
                        let rest = &self.input[self.pos + 2..];
                        let Some(end) = rest.windows(2).position(|w| w == b"*/") else {
                            self.pos = self.input.len();
                            return Err(Failure::Json("incomplete JSON"));
                        };
                        self.pos += 2 + end + 2;
                    }
                    _ => return Err(Failure::Json("syntax error")),
                },
                _ => return Ok(()),
            }
        }
    }

    /// One value with whitespace around it. Whatever follows is the
    /// caller's "trailing junk".
    fn document(&mut self) -> Parsed<Value> {
        self.skip_whitespace()?;
        let value = self.value(0)?;
        self.skip_whitespace()?;
        Ok(value)
    }

    fn literal(&mut self, word: &[u8], value: Value) -> Parsed<Value> {
        if self.input[self.pos..].starts_with(word) {
            self.pos += word.len();
            Ok(value)
        } else if word.starts_with(&self.input[self.pos..]) {
            Err(Failure::Json("incomplete JSON"))
        } else {
            Err(Failure::Json("syntax error"))
        }
    }

    fn value(&mut self, depth: usize) -> Parsed<Value> {
        self.steps.step()?;
        match self.peek() {
            None => Err(Failure::Json("incomplete JSON")),
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => {
                let bytes = self.string()?;
                Ok(Value::String(self.lua.create_string(bytes)?))
            }
            Some(b't') => self.literal(b"true", Value::Boolean(true)),
            Some(b'f') => self.literal(b"false", Value::Boolean(false)),
            Some(b'n') => self.literal(b"null", Value::NULL),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(Failure::Json("syntax error")),
        }
    }

    /// After a value in a container: `true` to go on with the next one.
    fn separator(&mut self, close: u8) -> Parsed<bool> {
        self.skip_whitespace()?;
        match self.peek() {
            Some(b',') => {
                self.pos += 1;
                self.skip_whitespace()?;
                if self.allow_trailing_commas && self.peek() == Some(close) {
                    self.pos += 1;
                    return Ok(false);
                }
                Ok(true)
            }
            Some(b) if b == close => {
                self.pos += 1;
                Ok(false)
            }
            None => Err(Failure::Json("incomplete JSON")),
            Some(_) => Err(Failure::Json("syntax error")),
        }
    }

    fn object(&mut self, depth: usize) -> Parsed<Value> {
        if depth > MAX_DEPTH {
            return Err(Failure::Json("too deep"));
        }
        self.pos += 1;
        let table = self.lua.create_table()?;
        self.skip_whitespace()?;
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Table(table));
        }
        loop {
            match self.peek() {
                Some(b'"') => {}
                None => return Err(Failure::Json("incomplete JSON")),
                Some(_) => return Err(Failure::Json("syntax error")),
            }
            let key = self.string()?;
            self.skip_whitespace()?;
            match self.peek() {
                Some(b':') => self.pos += 1,
                None => return Err(Failure::Json("incomplete JSON")),
                Some(_) => return Err(Failure::Json("syntax error")),
            }
            self.skip_whitespace()?;
            let value = self.value(depth)?;
            table.raw_set(self.lua.create_string(key)?, value)?;
            if !self.separator(b'}')? {
                return Ok(Value::Table(table));
            }
        }
    }

    fn array(&mut self, depth: usize) -> Parsed<Value> {
        if depth > MAX_DEPTH {
            return Err(Failure::Json("too deep"));
        }
        self.pos += 1;
        let table = self.lua.create_table()?;
        self.skip_whitespace()?;
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Table(table));
        }
        let mut index = 0;
        loop {
            let value = self.value(depth)?;
            index += 1;
            table.raw_seti(index, value)?;
            if !self.separator(b']')? {
                return Ok(Value::Table(table));
            }
        }
    }

    fn hex4(&mut self) -> Parsed<u32> {
        let digits = self
            .input
            .get(self.pos..self.pos + 4)
            .ok_or(Failure::Json("incomplete JSON"))?;
        let mut value = 0;
        for &digit in digits {
            let digit = (digit as char)
                .to_digit(16)
                .ok_or(Failure::Json("expected hex digit"))?;
            value = value * 16 + digit;
        }
        self.pos += 4;
        Ok(value)
    }

    /// A string's bytes; the cursor is on the opening quote.
    fn string(&mut self) -> Parsed<Vec<u8>> {
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(Failure::Json("incomplete JSON"));
            };
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(escape) = self.peek() else {
                        return Err(Failure::Json("incomplete JSON"));
                    };
                    self.pos += 1;
                    match escape {
                        b'"' | b'\\' | b'/' => out.push(escape),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut code = self.hex4()?;
                            if (0xD800..0xDC00).contains(&code)
                                && self.input[self.pos..].starts_with(b"\\u")
                            {
                                // A surrogate pair, if the low half follows.
                                let saved = self.pos;
                                self.pos += 2;
                                let low = self.hex4()?;
                                if (0xDC00..0xE000).contains(&low) {
                                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                } else {
                                    self.pos = saved;
                                }
                            }
                            // Lone surrogates become U+FFFD
                            // (`allow_invalid_utf16`).
                            let ch = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
                            out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                        _ => return Err(Failure::Json("syntax error")),
                    }
                }
                0..=0x1f => return Err(Failure::Json("illegal control character")),
                _ => out.push(byte),
            }
        }
    }

    /// Integers that fit are Lua integers, everything else is a float.
    fn number(&mut self) -> Parsed<Value> {
        let start = self.pos;
        let digits = |parser: &mut Self| {
            let from = parser.pos;
            while matches!(parser.peek(), Some(b'0'..=b'9')) {
                parser.pos += 1;
            }
            parser.pos - from
        };
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                digits(self);
            }
            None => return Err(Failure::Json("incomplete JSON")),
            Some(_) => return Err(Failure::Json("syntax error")),
        }
        let mut float = false;
        if self.peek() == Some(b'.') {
            self.pos += 1;
            float = true;
            if digits(self) == 0 {
                return Err(Failure::Json(if self.peek().is_none() {
                    "incomplete JSON"
                } else {
                    "syntax error"
                }));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            float = true;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if digits(self) == 0 {
                return Err(Failure::Json(if self.peek().is_none() {
                    "incomplete JSON"
                } else {
                    "syntax error"
                }));
            }
        }
        // Only ASCII digits and punctuation got through.
        let text = std::str::from_utf8(&self.input[start..self.pos]).unwrap_or("0");
        if !float && let Ok(integer) = text.parse::<i64>() {
            return Ok(Value::Integer(integer));
        }
        text.parse::<f64>()
            .map(Value::Number)
            .map_err(|_| Failure::Json("syntax error"))
    }
}

// ---------------------------------------------------------------------------
// Stringifying

/// `jsonStringify`: `json.stringify(value[, options])`.
fn stringify(lua: &Lua, plugin: &Plugin, args: Variadic<Value>) -> mlua::Result<mlua::LuaString> {
    let Some(value) = args.first() else {
        return fail("bad argument #1 to 'stringify' (expected at at least one argument)");
    };
    let options = args.get(1);
    let pretty = flag(options, "pretty")?;
    // `get_or<char>`: the first byte.
    let indent_char = match option(options, "indent_char")? {
        Value::String(text) => text.as_bytes().first().copied(),
        _ => None,
    };
    let indent_size = match option(options, "indent_size")? {
        size @ (Value::Integer(_) | Value::Number(_)) => lua.coerce_integer(size)?,
        _ => None,
    };
    let indent_size = indent_size
        .and_then(|size| usize::try_from(size).ok())
        .unwrap_or(4);
    let mut writer = Writer {
        out: Vec::new(),
        indent: pretty.then(|| vec![indent_char.unwrap_or(b' '); indent_size.min(MAX_INDENT)]),
        steps: Steps::new(plugin),
    };
    writer.value(value, 0)?;
    lua.create_string(&writer.out)
}

struct Writer<'a> {
    out: Vec<u8>,
    /// One level of indentation when pretty printing.
    indent: Option<Vec<u8>>,
    steps: Steps<'a>,
}

fn fail<T>(message: impl Into<String>) -> mlua::Result<T> {
    Err(mlua::Error::runtime(message.into()))
}

/// `inferArraySize`: a table is an array if all its keys are positive
/// integers. An empty table is an object; `{ [0] = json.null }` is the
/// empty array. Arrays may have holes, so the size is the largest index.
fn infer_array_size(table: &Table, steps: &mut Steps) -> mlua::Result<Option<usize>> {
    let mut max = 0usize;
    let mut has_null = false;
    for pair in table.pairs::<Value, Value>() {
        steps.step()?;
        let (key, value) = pair?;
        let Value::Integer(key) = key else {
            return Ok(None); // not an array
        };
        if key <= 0 {
            // special empty table indicator
            if key == 0 && value.is_null() {
                has_null = true;
            } else {
                return fail("Table keys can't be negative integers");
            }
        } else {
            max = max.max(usize::try_from(key).unwrap_or(usize::MAX));
        }
    }
    if max > ENCODE_MAX_TABLE_LENGTH {
        return fail("Table is too big");
    }
    if max == 0 && !has_null {
        return Ok(None); // empty tables are objects
    }
    Ok(Some(max))
}

/// rapidjson's `Writer::Double`: the shortest digits that round-trip,
/// laid out by its `Prettify`.
fn format_double(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value == 0.0 {
        return Some(format!("{sign}0.0"));
    }
    // `{:e}` gives the shortest digits: `d.ddde[-]x`.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e')?;
    let digits = mantissa.replace('.', "");
    let length = digits.len() as i32;
    // The decimal point goes after `kk` digits.
    let kk = exponent.parse::<i32>().ok()? + 1;
    let k = kk - length;
    let body = if (0..=21).contains(&kk) && k >= 0 {
        // 1234e7 -> 12340000000.0
        format!("{digits}{}.0", "0".repeat(k as usize))
    } else if 0 < kk && kk <= 21 {
        // 1234e-2 -> 12.34
        let (whole, fraction) = digits.split_at(kk as usize);
        format!("{whole}.{fraction}")
    } else if -6 < kk && kk <= 0 {
        // 1234e-6 -> 0.001234
        format!("0.{}{digits}", "0".repeat((-kk) as usize))
    } else if length == 1 {
        // 1e30
        format!("{digits}e{}", kk - 1)
    } else {
        // 1234e30 -> 1.234e33
        format!("{}.{}e{}", &digits[..1], &digits[1..], kk - 1)
    };
    Some(format!("{sign}{body}"))
}

impl Writer<'_> {
    fn newline(&mut self, depth: usize) {
        if let Some(indent) = &self.indent {
            self.out.push(b'\n');
            for _ in 0..depth {
                self.out.extend_from_slice(indent);
            }
        }
    }

    /// rapidjson's `WriteString`.
    fn string(&mut self, bytes: &[u8]) {
        self.out.push(b'"');
        for &byte in bytes {
            match byte {
                b'"' => self.out.extend_from_slice(b"\\\""),
                b'\\' => self.out.extend_from_slice(b"\\\\"),
                0x08 => self.out.extend_from_slice(b"\\b"),
                0x0c => self.out.extend_from_slice(b"\\f"),
                b'\n' => self.out.extend_from_slice(b"\\n"),
                b'\r' => self.out.extend_from_slice(b"\\r"),
                b'\t' => self.out.extend_from_slice(b"\\t"),
                0..=0x1f => self
                    .out
                    .extend_from_slice(format!("\\u{byte:04X}").as_bytes()),
                _ => self.out.push(byte),
            }
        }
        self.out.push(b'"');
    }

    fn value(&mut self, value: &Value, depth: usize) -> mlua::Result<()> {
        self.steps.step()?;
        if self.out.len() > MAX_OUTPUT {
            return fail("Output is too large");
        }
        match value {
            Value::Nil => self.out.extend_from_slice(b"null"),
            Value::Boolean(b) => self
                .out
                .extend_from_slice(if *b { b"true" } else { b"false" }),
            Value::Integer(i) => self.out.extend_from_slice(i.to_string().as_bytes()),
            Value::Number(n) => match format_double(*n) {
                Some(number) => self.out.extend_from_slice(number.as_bytes()),
                // NaN and infinity.
                None => return fail("Failed to format number"),
            },
            Value::String(s) => self.string(&s.as_bytes()),
            Value::Table(table) => {
                if depth >= MAX_DEPTH {
                    return fail("Too deep");
                }
                match infer_array_size(table, &mut self.steps)? {
                    Some(length) => self.array(table, length, depth + 1)?,
                    None => self.object(table, depth + 1)?,
                }
            }
            Value::LightUserData(pointer) if pointer.0.is_null() => {
                self.out.extend_from_slice(b"null");
            }
            other => return fail(format!("Unsupported type: {}", type_name(other))),
        }
        Ok(())
    }

    fn array(&mut self, table: &Table, length: usize, depth: usize) -> mlua::Result<()> {
        self.out.push(b'[');
        for index in 1..=length {
            if index > 1 {
                self.out.push(b',');
            }
            self.newline(depth);
            self.value(&table.raw_get::<Value>(index)?, depth)?;
        }
        if length > 0 {
            self.newline(depth - 1);
        }
        self.out.push(b']');
        Ok(())
    }

    fn object(&mut self, table: &Table, depth: usize) -> mlua::Result<()> {
        self.out.push(b'{');
        let mut items = 0usize;
        for pair in table.pairs::<Value, Value>() {
            let (key, value) = pair?;
            items += 1;
            if items > ENCODE_MAX_TABLE_LENGTH {
                return fail("Too many items in table");
            }
            let Value::String(key) = key else {
                return fail(format!(
                    "Object key was not a string, got {}",
                    type_name(&key)
                ));
            };
            if items > 1 {
                self.out.push(b',');
            }
            self.newline(depth);
            self.string(&key.as_bytes());
            self.out.push(b':');
            if self.indent.is_some() {
                self.out.push(b' ');
            }
            self.value(&value, depth)?;
        }
        if items > 0 {
            self.newline(depth - 1);
        }
        self.out.push(b'}');
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::format_double;

    #[test]
    fn doubles_like_rapidjson() {
        for (value, text) in [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (-2.5, "-2.5"),
            (0.1, "0.1"),
            (123456.789, "123456.789"),
            (1e20, "100000000000000000000.0"),
            (1e21, "1e21"),
            (1.5e22, "1.5e22"),
            (1e100, "1e100"),
            (0.000001, "0.000001"),
            (1e-7, "1e-7"),
            (1.25e-9, "1.25e-9"),
            (f64::MAX, "1.7976931348623157e308"),
        ] {
            assert_eq!(format_double(value).as_deref(), Some(text));
        }
        assert_eq!(format_double(f64::NAN), None);
        assert_eq!(format_double(f64::INFINITY), None);
    }
}
