//! The `io` library plugins get, ported from `api/IOWrapper.cpp`.
//!
//! C++ wraps Lua's own `io` and checks paths first. Here the files are
//! Rust's: the real library is never loaded, and paths with non-ASCII
//! characters work on Windows (C `fopen` takes the ANSI code page). Files
//! are always binary, there is no `\r\n` translation.
//!
//! Plugins can only open files in their data directory, with the
//! `FilesystemRead` or `FilesystemWrite` permission. There is no `stdin`,
//! `stdout` or `stderr`.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use mlua::{
    AnyUserData, IntoLuaMulti, Lua, MultiValue, UserData, UserDataMethods, Value, Variadic,
};

use crate::limits::{Limits, NO_MEMORY};
use crate::meta::Permission;
use crate::paths::{canonicalize, names_files};
use crate::sandbox::function;
use crate::state::{Plugin, plugin_of, type_name};

const ENOENT: i64 = 2;
const EACCES: i64 = 13;
const EEXIST: i64 = 17;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;

/// How many files a plugin can have open, as many as C allows a program on
/// Windows. Their buffers aren't in the memory Lua counts.
const MAX_FILES: usize = 512;

/// `LuaFileMode`: parsing and then serializing the mode ensures we
/// understand it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileMode {
    /// `r`, `w` or `a`.
    major: u8,
    /// `+`
    update: bool,
    /// `b`
    binary: bool,
}

impl FileMode {
    fn parse(mode: &str) -> Result<Self, &'static str> {
        let bytes = mode.as_bytes();
        let Some(&major) = bytes.first() else {
            return Err("Empty mode given, use one matching /[rwa][+]?b?/.");
        };
        if !matches!(major, b'r' | b'w' | b'a') {
            return Err(
                "Invalid mode, use one matching /[rwa][+]?b?/. Parsing failed at 1st character.",
            );
        }
        let mut parsed = FileMode {
            major,
            update: false,
            binary: false,
        };
        match bytes.get(1) {
            None => {}
            Some(b'+') => parsed.update = true,
            Some(b'b') => parsed.binary = true,
            Some(_) => {
                return Err(
                    "Invalid mode, use one matching /[rwa][+]?b?/. Parsing failed at 2nd character.",
                );
            }
        }
        match bytes.get(2) {
            None => {}
            Some(b'b') => parsed.binary = true,
            Some(_) => {
                return Err(
                    "Invalid mode, use one matching /[rwa][+]?b?/. Parsing failed at 3rd character.",
                );
            }
        }
        Ok(parsed)
    }

    fn writes(self) -> bool {
        self.update || self.major != b'r'
    }

    fn options(self) -> OpenOptions {
        let mut options = OpenOptions::new();
        match (self.major, self.update) {
            (b'r', false) => options.read(true),
            (b'r', true) => options.read(true).write(true),
            (b'w', false) => options.write(true).create(true).truncate(true),
            (b'w', true) => options.read(true).write(true).create(true).truncate(true),
            (_, false) => options.append(true).create(true),
            (_, true) => options.read(true).append(true).create(true),
        };
        options
    }
}

/// `QDir::cleanPath`: `.` and `..` resolved without touching the disk.
fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// `dataDirectory().filePath(filename)` if `Plugin::hasFSPermissionFor`
/// allows it: the file has to be in the data directory, and the plugin
/// needs the permission.
fn permitted_path(plugin: &Plugin, filename: &str, write: bool) -> Option<PathBuf> {
    let path = clean_path(&plugin.data_dir.join(filename));
    let inside = path.strip_prefix(&plugin.data_dir).ok()?.to_str()?;
    if inside.is_empty() || !names_files(inside) {
        return None;
    }
    // A link in the data directory must not lead out of it.
    if let Some(parent) = path.parent()
        && let Ok(real) = canonicalize(parent)
        && !real.starts_with(&plugin.data_dir)
    {
        return None;
    }
    match canonicalize(&path) {
        Ok(real) if !real.starts_with(&plugin.data_dir) => return None,
        // A link to a file that doesn't exist yet would make it.
        Err(_) if path.is_symlink() => return None,
        _ => {}
    }
    let permission = if write {
        Permission::FilesystemWrite
    } else {
        Permission::FilesystemRead
    };
    plugin.has_permission(permission).then_some(path)
}

/// What Lua's `io` functions return on failure: `nil`, a message and the
/// error number.
struct Failure {
    message: String,
    code: i64,
}

impl Failure {
    fn new(message: &str, code: i64) -> Self {
        Self {
            message: message.to_owned(),
            code,
        }
    }

    /// With the texts and numbers of C, which plugins may look for. Windows
    /// has its own.
    fn of(err: &std::io::Error) -> Self {
        match err.kind() {
            ErrorKind::NotFound => Self::new("No such file or directory", ENOENT),
            ErrorKind::PermissionDenied => Self::new("Permission denied", EACCES),
            ErrorKind::AlreadyExists => Self::new("File exists", EEXIST),
            _ => {
                let text = err.to_string();
                let text = text.rsplit_once(" (os error ").map_or(&*text, |(t, _)| t);
                Self::new(text, i64::from(err.raw_os_error().unwrap_or(0)))
            }
        }
    }

    fn returned(self, lua: &Lua) -> mlua::Result<MultiValue> {
        (Value::Nil, self.message, self.code).into_lua_multi(lua)
    }
}

/// A read that didn't work: the plugin gets a [`Failure`] back, or an error
/// is raised.
enum ReadError {
    File(std::io::Error),
    Lua(mlua::Error),
}

impl From<std::io::Error> for ReadError {
    fn from(err: std::io::Error) -> Self {
        Self::File(err)
    }
}

impl From<mlua::Error> for ReadError {
    fn from(err: mlua::Error) -> Self {
        Self::Lua(err)
    }
}

/// A Lua file handle.
struct LuaFile {
    /// `None` once closed.
    open: Option<OpenFile>,
}

struct OpenFile {
    reader: BufReader<File>,
    /// Counts with [`crate::state::PluginState::files`].
    _count: Rc<()>,
}

fn closed() -> mlua::Error {
    mlua::Error::runtime("attempt to use a closed file")
}

fn bad_argument(index: usize, function: &str, problem: &str) -> mlua::Error {
    mlua::Error::runtime(format!("bad argument #{index} to '{function}' ({problem})"))
}

/// One `read` format.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Number,
    Line { keep_newline: bool },
    All,
    Count(u64),
}

fn formats(lua: &Lua, args: &[Value], function: &str) -> mlua::Result<Vec<Format>> {
    if args.is_empty() {
        return Ok(vec![Format::Line {
            keep_newline: false,
        }]);
    }
    let parse = |(index, arg): (usize, &Value)| {
        let fail = |problem: &str| Err(bad_argument(index + 1, function, problem));
        match arg {
            Value::Integer(_) | Value::Number(_) => {
                let Some(count) = lua.coerce_integer(arg.clone())? else {
                    return fail("number has no integer representation");
                };
                match u64::try_from(count) {
                    Ok(count) => Ok(Format::Count(count)),
                    Err(_) => fail("invalid count"),
                }
            }
            Value::String(format) => {
                let format = format.as_bytes();
                // skip optional '*' (for compatibility)
                let format = format.strip_prefix(b"*").unwrap_or(&format);
                match format.first() {
                    Some(b'n') => Ok(Format::Number),
                    Some(b'l') => Ok(Format::Line {
                        keep_newline: false,
                    }),
                    Some(b'L') => Ok(Format::Line { keep_newline: true }),
                    Some(b'a') => Ok(Format::All),
                    _ => fail("invalid format"),
                }
            }
            other => fail(&format!("string expected, got {}", type_name(other))),
        }
    };
    args.iter().enumerate().map(parse).collect()
}

/// `RN`: the numeral `l_read_number` is reading.
struct Numeral<'a, R> {
    reader: &'a mut R,
    text: Vec<u8>,
    /// `L_MAXLENNUM` was reached.
    too_long: bool,
}

impl<R: BufRead> Numeral<'_, R> {
    /// `nextc` after a look at the character: takes it if it is wanted.
    fn take(&mut self, wanted: impl Fn(u8) -> bool) -> std::io::Result<bool> {
        let next = self.reader.fill_buf()?.first().copied();
        let Some(byte) = next.filter(|byte| !self.too_long && wanted(*byte)) else {
            return Ok(false);
        };
        if self.text.len() >= 200 {
            self.too_long = true;
            return Ok(false);
        }
        self.text.push(byte);
        self.reader.consume(1);
        Ok(true)
    }

    fn take_digits(&mut self, hex: bool) -> std::io::Result<usize> {
        let mut count = 0;
        while self.take(|b| b.is_ascii_digit() || hex && b.is_ascii_hexdigit())? {
            count += 1;
        }
        Ok(count)
    }

    /// `l_read_number`. Whether it is an integer, or `None` for no number.
    fn read(&mut self) -> std::io::Result<Option<bool>> {
        loop {
            let next = self.reader.fill_buf()?.first().copied();
            if !next.is_some_and(|b| b.is_ascii_whitespace() || b == 0x0b) {
                break;
            }
            self.reader.consume(1);
        }
        let mut count = 0;
        let mut hex = false;
        self.take(|b| matches!(b, b'-' | b'+'))?;
        if self.take(|b| b == b'0')? {
            if self.take(|b| matches!(b, b'x' | b'X'))? {
                hex = true;
            } else {
                count = 1;
            }
        }
        count += self.take_digits(hex)?;
        let mut integer = true;
        if self.take(|b| b == b'.')? {
            integer = false;
            count += self.take_digits(hex)?;
        }
        let exponent = if hex { *b"pP" } else { *b"eE" };
        if count > 0 && self.take(|b| exponent.contains(&b))? {
            integer = false;
            self.take(|b| matches!(b, b'-' | b'+'))?;
            self.take_digits(false)?;
        }
        Ok((count > 0 && !self.too_long).then_some(integer))
    }
}

fn read_number(lua: &Lua, reader: &mut impl BufRead) -> Result<Value, ReadError> {
    let mut numeral = Numeral {
        reader,
        text: Vec::new(),
        too_long: false,
    };
    let Some(integer) = numeral.read()? else {
        return Ok(Value::Nil);
    };
    let text = Value::String(lua.create_string(&numeral.text)?);
    // Lua turns "1.0" into an integer here too, but a float is wanted.
    if integer && let Some(number) = lua.coerce_integer(text.clone())? {
        return Ok(Value::Integer(number));
    }
    Ok(lua.coerce_number(text)?.map_or(Value::Nil, Value::Number))
}

/// Reads up to `most` bytes with `read`. More than a plugin's memory is the
/// error Lua itself would raise.
fn read_bytes<R: BufRead>(
    reader: &mut R,
    most: Option<u64>,
    read: impl FnOnce(&mut std::io::Take<&mut R>, &mut Vec<u8>) -> std::io::Result<usize>,
) -> Result<Vec<u8>, ReadError> {
    let limit = Limits::default().memory as u64;
    let mut bytes = Vec::new();
    let mut reader = reader.take(most.unwrap_or(u64::MAX).min(limit + 1));
    read(&mut reader, &mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(mlua::Error::MemoryError(NO_MEMORY.to_owned()).into());
    }
    Ok(bytes)
}

/// One value of `g_read`; `nil` if there is none.
fn read_one(lua: &Lua, reader: &mut impl BufRead, format: Format) -> Result<Value, ReadError> {
    let bytes = match format {
        Format::Number => return read_number(lua, reader),
        Format::Line { keep_newline } => {
            let mut line = read_bytes(reader, None, |r, line| r.read_until(b'\n', line))?;
            if line.is_empty() {
                return Ok(Value::Nil);
            }
            if !keep_newline && line.last() == Some(&b'\n') {
                line.pop();
            }
            line
        }
        Format::All => read_bytes(reader, None, |r, all| r.read_to_end(all))?,
        // Tests for the end of the file.
        Format::Count(0) => {
            if reader.fill_buf()?.is_empty() {
                return Ok(Value::Nil);
            }
            Vec::new()
        }
        Format::Count(count) => {
            let bytes = read_bytes(reader, Some(count), |r, all| r.read_to_end(all))?;
            if bytes.is_empty() {
                return Ok(Value::Nil);
            }
            bytes
        }
    };
    Ok(Value::String(lua.create_string(bytes)?))
}

impl LuaFile {
    /// `tofile`.
    fn reader(&mut self) -> mlua::Result<&mut BufReader<File>> {
        self.open
            .as_mut()
            .map(|open| &mut open.reader)
            .ok_or_else(closed)
    }

    /// `f_close`.
    fn close(&mut self) -> mlua::Result<bool> {
        self.reader()?;
        self.open = None;
        Ok(true)
    }

    /// `g_read`: a value per format, stopping at the first that fails.
    fn read(&mut self, lua: &Lua, formats: &[Format]) -> mlua::Result<Result<Vec<Value>, Failure>> {
        let reader = self.reader()?;
        let mut values = Vec::with_capacity(formats.len());
        for format in formats {
            match read_one(lua, reader, *format) {
                Ok(value) => {
                    let failed = value.is_nil();
                    values.push(value);
                    if failed {
                        break;
                    }
                }
                Err(ReadError::File(err)) => return Ok(Err(Failure::of(&err))),
                Err(ReadError::Lua(err)) => return Err(err),
            }
        }
        Ok(Ok(values))
    }

    fn read_args(&mut self, lua: &Lua, args: &[Value]) -> mlua::Result<MultiValue> {
        self.reader()?;
        let formats = formats(lua, args, "read")?;
        match self.read(lua, &formats)? {
            Ok(values) => Ok(MultiValue::from_vec(values)),
            Err(failure) => failure.returned(lua),
        }
    }

    /// `g_write`. `Ok(None)` when everything was written.
    fn write(&mut self, lua: &Lua, args: &[Value]) -> mlua::Result<Option<Failure>> {
        let reader = self.reader()?;
        // What was read ahead is given back, so the write lands where the
        // plugin thinks the file is.
        if !reader.buffer().is_empty()
            && let Err(err) = reader
                .stream_position()
                .and_then(|position| reader.seek(SeekFrom::Start(position)))
        {
            return Ok(Some(Failure::of(&err)));
        }
        for (index, arg) in args.iter().enumerate() {
            let text = match arg {
                Value::String(_) | Value::Integer(_) | Value::Number(_) => {
                    lua.coerce_string(arg.clone())?
                }
                _ => None,
            };
            let Some(text) = text else {
                let problem = format!("string expected, got {}", type_name(arg));
                return Err(bad_argument(index + 1, "write", &problem));
            };
            if let Err(err) = reader.get_mut().write_all(&text.as_bytes()) {
                return Ok(Some(Failure::of(&err)));
            }
        }
        Ok(None)
    }
}

fn write(lua: &Lua, file: AnyUserData, args: &[Value]) -> mlua::Result<MultiValue> {
    let failure = file.borrow_mut::<LuaFile>()?.write(lua, args)?;
    match failure {
        None => file.into_lua_multi(lua),
        Some(failure) => failure.returned(lua),
    }
}

/// `file:lines(...)` and `io.lines(...)`: an iterator reading with the
/// formats. `close_at_end` is `io.lines(filename)`.
fn lines_iterator(
    lua: &Lua,
    file: AnyUserData,
    args: &[Value],
    close_at_end: bool,
) -> mlua::Result<mlua::Function> {
    let formats = formats(lua, args, "lines")?;
    function(lua, move |lua, _, _: MultiValue| {
        let mut this = file.borrow_mut::<LuaFile>()?;
        if this.open.is_none() {
            return Err(mlua::Error::runtime("file is already closed"));
        }
        let values = this
            .read(lua, &formats)?
            .map_err(|failure| mlua::Error::runtime(failure.message))?;
        if values.first().is_none_or(Value::is_nil) {
            if close_at_end {
                this.open = None;
            }
            return Ok(MultiValue::new());
        }
        Ok(MultiValue::from_vec(values))
    })
}

/// Fails once the plugin's time is up, like [`function`].
fn check(lua: &Lua) -> mlua::Result<()> {
    plugin_of(lua)?.check()
}

impl UserData for LuaFile {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(match &this.open {
                Some(open) => format!("file ({:p})", open),
                None => "file (closed)".to_owned(),
            })
        });
        methods.add_meta_method_mut(mlua::MetaMethod::Close, |_, this, _: MultiValue| {
            this.open = None;
            Ok(())
        });
        methods.add_method_mut("close", |_, this, ()| this.close());
        methods.add_method_mut("flush", |_, this, ()| {
            // Writes aren't buffered.
            this.reader()?;
            Ok(true)
        });
        methods.add_method_mut("setvbuf", |_, this, _: MultiValue| {
            this.reader()?;
            Ok(true)
        });
        methods.add_method_mut("read", |lua, this, args: Variadic<Value>| {
            check(lua)?;
            this.read_args(lua, &args)
        });
        methods.add_function(
            "write",
            |lua, (file, args): (AnyUserData, Variadic<Value>)| {
                check(lua)?;
                write(lua, file, &args)
            },
        );
        methods.add_function(
            "lines",
            |lua, (file, args): (AnyUserData, Variadic<Value>)| {
                file.borrow_mut::<LuaFile>()?.reader()?;
                lines_iterator(lua, file, &args, false)
            },
        );
        methods.add_method_mut(
            "seek",
            |lua, this, (whence, offset): (Option<String>, Option<i64>)| {
                check(lua)?;
                let reader = this.reader()?;
                let offset = offset.unwrap_or(0);
                let target = match whence.as_deref().unwrap_or("cur") {
                    "set" => u64::try_from(offset).ok().map(SeekFrom::Start),
                    "cur" => Some(SeekFrom::Current(offset)),
                    "end" => Some(SeekFrom::End(offset)),
                    other => {
                        let problem = format!("invalid option '{other}'");
                        return Err(bad_argument(1, "seek", &problem));
                    }
                };
                match target.and_then(|target| reader.seek(target).ok()) {
                    Some(position) => (position as i64).into_lua_multi(lua),
                    None => Failure::new("Invalid argument", EINVAL).returned(lua),
                }
            },
        );
    }
}

/// A place among the plugin's open files.
fn count_file(lua: &Lua, plugin: &Plugin) -> mlua::Result<Option<Rc<()>>> {
    let count = || {
        let files = &plugin.state.borrow().files;
        (Rc::strong_count(files) <= MAX_FILES).then(|| Rc::clone(files))
    };
    if let Some(count) = count() {
        return Ok(Some(count));
    }
    // Files a plugin forgot to close go with the garbage.
    lua.gc_collect()?;
    Ok(count())
}

/// `io_open`. `Err` is what C++ throws, `Ok` what it returns.
fn open(
    lua: &Lua,
    plugin: &Plugin,
    filename: &str,
    mode: &str,
) -> mlua::Result<Result<AnyUserData, Failure>> {
    let mode = FileMode::parse(mode).map_err(mlua::Error::runtime)?;
    tracing::debug!(
        "[{}:{}] Plugin is opening file {filename} with mode {mode:?}",
        plugin.id,
        plugin.meta.name
    );
    let Some(path) = permitted_path(plugin, filename, mode.writes()) else {
        return Ok(Err(Failure::new(NO_PERMISSION, EACCES)));
    };
    let fail = |failure: Failure| {
        Ok(Err(Failure {
            message: format!("{filename}: {}", failure.message),
            ..failure
        }))
    };
    let Some(count) = count_file(lua, plugin)? else {
        return fail(Failure::new("Too many open files", EMFILE));
    };
    match mode.options().open(&path) {
        Ok(file) => Ok(Ok(lua.create_userdata(LuaFile {
            open: Some(OpenFile {
                reader: BufReader::new(file),
                _count: count,
            }),
        })?)),
        Err(err) => fail(Failure::of(&err)),
    }
}

const NO_PERMISSION: &str = "Plugin does not have permissions to access given file.";

/// `io_input_name` and `io_output_name`: a failure to open is an error.
fn open_or_throw(
    lua: &Lua,
    plugin: &Plugin,
    filename: &str,
    mode: &str,
) -> mlua::Result<AnyUserData> {
    open(lua, plugin, filename, mode)?.map_err(|failure| mlua::Error::runtime(failure.message))
}

fn expect_file(value: Value) -> mlua::Result<AnyUserData> {
    match value {
        Value::UserData(file) if file.is::<LuaFile>() => Ok(file),
        _ => Err(mlua::Error::runtime("a file must be a userdata.")),
    }
}

/// `io.input` and `io.output`: without an argument the current file, with
/// a file or a name the new one.
fn default_file(
    lua: &Lua,
    plugin: &Plugin,
    arg: Option<Value>,
    output: bool,
) -> mlua::Result<Option<AnyUserData>> {
    let file = match arg {
        None | Some(Value::Nil) => {
            let state = plugin.state.borrow();
            return Ok(if output {
                state.io_output.clone()
            } else {
                state.io_input.clone()
            });
        }
        Some(Value::String(name)) => {
            let mode = if output { "w" } else { "r" };
            open_or_throw(lua, plugin, &name.to_str()?, mode)?
        }
        Some(other) => expect_file(other)?,
    };
    let mut state = plugin.state.borrow_mut();
    if output {
        state.io_output = Some(file.clone());
    } else {
        state.io_input = Some(file.clone());
    }
    Ok(Some(file))
}

fn current_input(plugin: &Plugin) -> mlua::Result<AnyUserData> {
    let file = plugin.state.borrow().io_input.clone();
    file.ok_or_else(|| mlua::Error::runtime("Input not set to a file"))
}

fn current_output(plugin: &Plugin) -> mlua::Result<AnyUserData> {
    let file = plugin.state.borrow().io_output.clone();
    file.ok_or_else(|| mlua::Error::runtime("Output not set to a file"))
}

/// The argument of `io.close` and `io.flush`.
fn file_or_output(plugin: &Plugin, arg: Option<Value>) -> mlua::Result<AnyUserData> {
    match arg {
        None | Some(Value::Nil) => current_output(plugin),
        Some(file) => expect_file(file),
    }
}

/// `io.lines`: with a name four values, the last one for a `for` loop to
/// close the file with when it is left early.
fn lines(lua: &Lua, plugin: &Plugin, args: Variadic<Value>) -> mlua::Result<MultiValue> {
    let formats = args.get(1..).unwrap_or_default();
    let filename = match args.first() {
        // The default input, which stays open.
        None | Some(Value::Nil) => {
            let input = current_input(plugin)?;
            input.borrow_mut::<LuaFile>()?.reader()?;
            return lines_iterator(lua, input, formats, false)?.into_lua_multi(lua);
        }
        Some(Value::String(filename)) => filename.to_str()?,
        Some(other) => {
            let problem = format!("string expected, got {}", type_name(other));
            return Err(bad_argument(1, "lines", &problem));
        }
    };
    let file = open_or_throw(lua, plugin, &filename, "r")?;
    let iterator = lines_iterator(lua, file.clone(), formats, true)?;
    (iterator, Value::Nil, Value::Nil, file).into_lua_multi(lua)
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let io = lua.create_table()?;
    io.set(
        "open",
        function(
            lua,
            |lua, plugin, (filename, mode): (String, Option<String>)| match open(
                lua,
                plugin,
                &filename,
                mode.as_deref().unwrap_or("r"),
            )? {
                Ok(file) => file.into_lua_multi(lua),
                Err(failure) => failure.returned(lua),
            },
        )?,
    )?;
    io.set("lines", function(lua, lines)?)?;
    io.set(
        "input",
        function(lua, |lua, plugin, arg| {
            default_file(lua, plugin, arg, false)
        })?,
    )?;
    io.set(
        "output",
        function(lua, |lua, plugin, arg| default_file(lua, plugin, arg, true))?,
    )?;
    io.set(
        "close",
        function(lua, |_, plugin, arg| {
            let file = file_or_output(plugin, arg)?;
            file.borrow_mut::<LuaFile>()?.close()
        })?,
    )?;
    io.set(
        "flush",
        function(lua, |_, plugin, arg| {
            let file = file_or_output(plugin, arg)?;
            file.borrow_mut::<LuaFile>()?.reader()?;
            Ok(())
        })?,
    )?;
    io.set(
        "read",
        function(lua, |lua, plugin, args: Variadic<Value>| {
            let file = current_input(plugin)?;
            file.borrow_mut::<LuaFile>()?.read_args(lua, &args)
        })?,
    )?;
    io.set(
        "write",
        function(lua, |lua, plugin, args: Variadic<Value>| {
            write(lua, current_output(plugin)?, &args)
        })?,
    )?;
    io.set(
        "type",
        lua.create_function(|_, value: Value| {
            let Value::UserData(file) = value else {
                return Ok(None);
            };
            Ok(file.borrow::<LuaFile>().ok().map(|file| {
                if file.open.is_some() {
                    "file"
                } else {
                    "closed file"
                }
            }))
        })?,
    )?;
    for name in ["popen", "tmpfile"] {
        io.set(
            name,
            lua.create_function(move |_, _: MultiValue| -> mlua::Result<()> {
                Err(mlua::Error::runtime(format!(
                    "io.{name}: This function is a stub!"
                )))
            })?,
        )?;
    }

    lua.globals().set("io", &io)?;
    // `require("io")` gives the same table.
    lua.register_module("io", io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_match_the_cpp_parser() {
        assert_eq!(
            FileMode::parse("r"),
            Ok(FileMode {
                major: b'r',
                update: false,
                binary: false
            })
        );
        assert!(FileMode::parse("w+b").is_ok_and(|m| m.update && m.binary && m.writes()));
        assert!(FileMode::parse("ab").is_ok_and(|m| !m.update && m.binary && m.writes()));
        assert!(FileMode::parse("r+").is_ok_and(FileMode::writes));
        assert!(!FileMode::parse("rb").unwrap().writes());
        assert_eq!(
            FileMode::parse(""),
            Err("Empty mode given, use one matching /[rwa][+]?b?/.")
        );
        assert!(
            FileMode::parse("x")
                .unwrap_err()
                .ends_with("1st character.")
        );
        assert!(
            FileMode::parse("rw")
                .unwrap_err()
                .ends_with("2nd character.")
        );
        assert!(
            FileMode::parse("r+x")
                .unwrap_err()
                .ends_with("3rd character.")
        );
    }

    #[test]
    fn cleans_paths_without_the_disk() {
        let base = Path::new("plugin").join("data");
        assert_eq!(
            clean_path(&base.join("a/./b/../c.txt")),
            base.join("a/c.txt")
        );
        assert_eq!(
            clean_path(&base.join("../init.lua")),
            Path::new("plugin").join("init.lua")
        );
    }

    fn number(text: &str) -> (Option<bool>, String, String) {
        let mut rest = text.as_bytes();
        let mut numeral = Numeral {
            reader: &mut rest,
            text: Vec::new(),
            too_long: false,
        };
        let read = numeral.read().unwrap();
        let text = String::from_utf8(numeral.text).unwrap();
        (read, text, String::from_utf8(rest.to_vec()).unwrap())
    }

    #[test]
    fn reads_numerals_like_lua() {
        for (input, integer, text, rest) in [
            (" \t\n\x0b12 34", Some(true), "12", " 34"),
            ("-0x1Fg", Some(true), "-0x1F", "g"),
            ("+3.25e-2,", Some(false), "+3.25e-2", ","),
            (".5", Some(false), ".5", ""),
            ("0x.8p1 ", Some(false), "0x.8p1", " "),
            // Not one long run of characters a number may have.
            ("12-34", Some(true), "12", "-34"),
            ("1ef", Some(false), "1e", "f"),
            ("12abc", Some(true), "12", "abc"),
            ("abc", None, "", "abc"),
            ("-", None, "-", ""),
            ("", None, "", ""),
        ] {
            assert_eq!(
                number(input),
                (integer, text.to_owned(), rest.to_owned()),
                "{input:?}"
            );
        }
        assert_eq!(number(&"1".repeat(201)).0, None);
        assert_eq!(number(&"1".repeat(200)).0, Some(true));
    }

    #[test]
    fn errors_like_c() {
        let failure = |kind: ErrorKind| {
            let failure = Failure::of(&std::io::Error::from(kind));
            (failure.message, failure.code)
        };
        assert_eq!(
            failure(ErrorKind::NotFound),
            ("No such file or directory".to_owned(), 2)
        );
        assert_eq!(
            failure(ErrorKind::PermissionDenied),
            ("Permission denied".to_owned(), 13)
        );
        let other = Failure::of(&std::io::Error::from_raw_os_error(28));
        assert!(!other.message.contains("os error"));
        assert_eq!(other.code, 28);
    }
}
