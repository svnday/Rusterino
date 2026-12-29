//! The filter language, used by channel filters, filter highlights and the
//! Filters settings page.
//!
//! Ported from `controllers/filters/lang/*`: `Tokenizer`, `FilterParser`,
//! `Filter`, `Types` and `expressions/*`. Values follow the `QVariant`
//! conversions the C++ code relies on: strings compare case-insensitively,
//! Ints are 32-bit, and operands are converted between types the way
//! `QVariant::convert` does.

use std::fmt;
use std::sync::LazyLock;

use fancy_regex::{Regex, RegexBuilder};

use crate::highlights::Rgba;
use crate::platform::{Platform, names_of};

/// `TokenType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    And,
    Or,
    Lp,
    Rp,
    ListStart,
    ListEnd,
    Comma,
    Eq,
    Neq,
    Lt,
    Gt,
    Lte,
    Gte,
    Contains,
    StartsWith,
    EndsWith,
    Match,
    Not,
    Plus,
    Minus,
    Multiply,
    Divide,
    Mod,
    String,
    Int,
    Identifier,
    RegularExpression,
    None,
}

impl TokenType {
    fn is_binary_op(self) -> bool {
        use TokenType::*;
        matches!(
            self,
            Eq | Neq | Lt | Gt | Lte | Gte | Contains | StartsWith | EndsWith | Match
        )
    }

    fn is_unary_op(self) -> bool {
        self == TokenType::Not
    }

    fn is_math_op(self) -> bool {
        use TokenType::*;
        matches!(self, Plus | Minus | Multiply | Divide | Mod)
    }

    fn is_op(self) -> bool {
        self.is_binary_op()
            || self.is_unary_op()
            || self.is_math_op()
            || self == TokenType::And
            || self == TokenType::Or
    }

    /// `tokenTypeToInfoString`.
    pub fn info(self) -> &'static str {
        use TokenType::*;
        match self {
            And => "And",
            Or => "Or",
            Lp => "<left parenthesis>",
            Rp => "<right parenthesis>",
            ListStart => "<list start>",
            ListEnd => "<list end>",
            Comma => "<comma>",
            Plus => "Plus",
            Minus => "Minus",
            Multiply => "Multiply",
            Divide => "Divide",
            Mod => "Mod",
            Eq => "Eq",
            Neq => "NotEq",
            Lt => "LessThan",
            Gt => "GreaterThan",
            Lte => "LessThanEq",
            Gte => "GreaterThanEq",
            Contains => "Contains",
            StartsWith => "StartsWith",
            EndsWith => "EndsWith",
            Match => "Match",
            Not => "Not",
            String => "<string>",
            Int => "<int>",
            Identifier => "<identifier>",
            RegularExpression | None => "<unknown>",
        }
    }

    fn op_text(self) -> &'static str {
        use TokenType::*;
        match self {
            And => "&&",
            Or => "||",
            Plus => "+",
            Minus => "-",
            Multiply => "*",
            Divide => "/",
            Mod => "%",
            Eq => "==",
            Neq => "!=",
            Lt => "<",
            Gt => ">",
            Lte => "<=",
            Gte => ">=",
            Contains => "contains",
            StartsWith => "startswith",
            EndsWith => "endswith",
            Match => "match",
            Not => "!",
            _ => "",
        }
    }
}

/// The type of a filter value (`filters::Type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    String,
    Int,
    Bool,
    Color,
    RegularExpression,
    List,
    /// A list of only strings.
    StringList,
    /// A two-element `{RegularExpression, Int}` list.
    MatchingSpecifier,
}

impl Type {
    fn is_list(self) -> bool {
        matches!(
            self,
            Type::List | Type::StringList | Type::MatchingSpecifier
        )
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Type::String => "String",
            Type::Int => "Int",
            Type::Bool => "Bool",
            Type::Color => "Color",
            Type::RegularExpression => "RegularExpression",
            Type::List => "List",
            Type::StringList => "StringList",
            Type::MatchingSpecifier => "MatchingSpecifier",
        };
        f.write_str(s)
    }
}

/// Identifiers and their descriptions (`VALID_IDENTIFIERS_MAP`), with the
/// type `accessorMap` gives each, in the map's (sorted) order.
pub const IDENTIFIERS: &[(&str, &str, Type)] = &[
    ("author.badges", "author badges", Type::StringList),
    ("author.color", "author color", Type::Color),
    (
        "author.external_badges",
        "author external badges",
        Type::StringList,
    ),
    // Rusterino's own: the account name, where `author.name` is the
    // display name.
    ("author.login", "author login name", Type::String),
    ("author.name", "author name", Type::String),
    ("author.no_color", "author has no color?", Type::Bool),
    // Rusterino's own.
    ("author.self", "your own message?", Type::Bool),
    ("author.sub_length", "author sub length", Type::Int),
    ("author.subbed", "author subscribed?", Type::Bool),
    ("author.user_id", "author user id", Type::String),
    ("bits.amount", "bits cheered", Type::Int),
    ("channel.live", "channel live?", Type::Bool),
    ("channel.name", "channel name", Type::String),
    ("channel.watching", "/watching channel?", Type::Bool),
    ("flags.action", "action/me message?", Type::Bool),
    ("flags.announcement", "announcement message?", Type::Bool),
    ("flags.automod", "automod message?", Type::Bool),
    ("flags.cheer_message", "cheer message?", Type::Bool),
    ("flags.elevated_message", "deprecated", Type::Bool),
    ("flags.first_message", "first message?", Type::Bool),
    ("flags.highlighted", "highlighted?", Type::Bool),
    ("flags.hype_chat", "deprecated", Type::Bool),
    ("flags.monitored", "monitored message?", Type::Bool),
    ("flags.points_redeemed", "redeemed points?", Type::Bool),
    ("flags.reply", "reply message?", Type::Bool),
    ("flags.restricted", "restricted message?", Type::Bool),
    (
        "flags.reward_message",
        "channel point reward message?",
        Type::Bool,
    ),
    ("flags.shared", "shared message?", Type::Bool),
    (
        "flags.similar",
        "unique chat (r9k) filtered message?",
        Type::Bool,
    ),
    ("flags.sub_message", "sub/resub message?", Type::Bool),
    ("flags.system_message", "system message?", Type::Bool),
    ("flags.watch_streak", "watch streak message?", Type::Bool),
    (
        "flags.webchat_detected",
        "legacy webchat detected",
        Type::Bool,
    ),
    ("flags.whisper", "whisper message?", Type::Bool),
    ("message.content", "message text", Type::String),
    ("message.length", "message length", Type::Int),
    ("reward.cost", "point reward cost", Type::Int),
    ("reward.id", "point reward id", Type::String),
    ("reward.title", "point reward title", Type::String),
    (
        "technorino.client_detection",
        "client detection status (Unknown, Webchat, Android, IOS, Abnormal)",
        Type::String,
    ),
];

fn identifier_type(name: &str) -> Option<Type> {
    IDENTIFIERS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, _, t)| *t)
}

/// A runtime value (`QVariant` holding one of the filter types).
#[derive(Debug, Clone)]
pub enum Value {
    Str(String),
    Int(i32),
    Bool(bool),
    /// `None` is an invalid `QColor` (no color).
    Color(Option<Rgba>),
    /// `None` for a pattern that failed to compile (never matches).
    Regex(Option<Box<Regex>>),
    List(Vec<Value>),
    StringList(Vec<String>),
    /// The key of a chat on another site, which goes by its name there too:
    /// `kick:xqc` is also `xqc`.
    Chat(String),
}

impl Value {
    /// The chat with this key, as `channel.name`.
    pub fn chat(key: &str) -> Self {
        match Platform::of(key) {
            Platform::Twitch => Self::Str(key.to_owned()),
            _ => Self::Chat(key.to_owned()),
        }
    }

    /// `QVariant::convert(QMetaType::Int)`.
    fn to_int(&self) -> Option<i32> {
        match self {
            Value::Int(i) => Some(*i),
            Value::Bool(b) => Some(i32::from(*b)),
            Value::Str(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// `QVariant::convert(QMetaType::Bool)`.
    fn to_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::Int(i) => Some(*i != 0),
            Value::Str(s) => {
                let s = s.trim();
                Some(!(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false")))
            }
            _ => None,
        }
    }

    /// `QVariant::canConvert<QString>()` + `toString()`.
    fn to_str(&self) -> Option<String> {
        match self {
            Value::Str(s) => Some(s.clone()),
            Value::Int(i) => Some(i.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Color(c) => Some(c.map(color_name).unwrap_or_default()),
            Value::StringList(l) if l.len() <= 1 => Some(l.first().cloned().unwrap_or_default()),
            _ => None,
        }
    }

    /// Converts to the variant type of `like`.
    fn convert_like(&self, like: &Value) -> Option<Value> {
        match like {
            Value::Str(_) => self.to_str().map(Value::Str),
            Value::Int(_) => self.to_int().map(Value::Int),
            Value::Bool(_) => self.to_bool().map(Value::Bool),
            Value::Color(_) => match self {
                Value::Color(c) => Some(Value::Color(*c)),
                Value::Str(s) => Some(Value::Color(Rgba::parse(s))),
                _ => None,
            },
            _ => None,
        }
    }

    /// Strict `QVariant::operator==` for values of the same type.
    fn same_type_eq(&self, other: &Value) -> Option<bool> {
        Some(match (self, other) {
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Color(a), Value::Color(b)) => a == b,
            (Value::StringList(a), Value::StringList(b)) => a == b,
            (Value::List(a), Value::List(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.variant_eq(y))
            }
            (Value::Regex(a), Value::Regex(b)) => {
                a.as_ref().map(|r| r.as_str()) == b.as_ref().map(|r| r.as_str())
            }
            _ => return None,
        })
    }

    /// `QVariant::operator==`, which converts numeric types.
    fn variant_eq(&self, other: &Value) -> bool {
        if let Some(eq) = self.same_type_eq(other) {
            return eq;
        }
        match (self, other) {
            (Value::Int(_) | Value::Bool(_), Value::Int(_) | Value::Bool(_)) => {
                self.to_int() == other.to_int()
            }
            _ => false,
        }
    }

    /// `looselyCompareVariants`.
    fn loosely_eq(&self, other: &Value) -> bool {
        if let Some(eq) = self.same_type_eq(other) {
            return eq;
        }
        if let Some(converted) = other.convert_like(self) {
            return self.same_type_eq(&converted).unwrap_or(false);
        }
        match self.convert_like(other) {
            Some(converted) => other.same_type_eq(&converted).unwrap_or(false),
            None => false,
        }
    }

    pub fn as_bool(&self) -> bool {
        self.to_bool().unwrap_or(false)
    }
}

/// `QColor::name()`: `#rrggbb`.
fn color_name(c: Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// What an expression can read from the message being filtered
/// (`RunContext`): the value of each identifier in [`IDENTIFIERS`].
pub trait Context {
    fn identifier(&self, name: &str) -> Value;
}

#[derive(Debug)]
enum Expr {
    Value(Value, TokenType),
    Regex {
        pattern: String,
        case_insensitive: bool,
        regex: Option<Box<Regex>>,
    },
    Identifier(String, Option<Type>),
    List(Vec<Expr>),
    Unary(TokenType, Box<Expr>),
    Binary(TokenType, Box<Expr>, Box<Expr>),
}

/// A type error, with the `filterString` of the expression it came from.
struct IllTyped {
    expr: String,
    message: String,
}

fn ill(expr: &Expr, message: impl Into<String>) -> Result<Type, IllTyped> {
    Err(IllTyped {
        expr: expr.filter_string(),
        message: message.into(),
    })
}

impl Expr {
    fn synthesize_type(&self) -> Result<Type, IllTyped> {
        match self {
            Expr::Value(_, TokenType::Int) => Ok(Type::Int),
            Expr::Value(_, TokenType::String) => Ok(Type::String),
            Expr::Value(..) => ill(self, "Invalid value type"),
            Expr::Regex { .. } => Ok(Type::RegularExpression),
            Expr::Identifier(name, ty) => match ty {
                Some(t) => Ok(*t),
                None => ill(self, format!("Invalid access: {name}")),
            },
            Expr::List(items) => {
                let mut types = Vec::with_capacity(items.len());
                for item in items {
                    types.push(item.synthesize_type()?);
                }
                if types == [Type::RegularExpression, Type::Int] {
                    return Ok(Type::MatchingSpecifier);
                }
                if types.iter().all(|t| *t == Type::String) {
                    Ok(Type::StringList)
                } else {
                    Ok(Type::List)
                }
            }
            Expr::Unary(op, right) => {
                let right = right.synthesize_type()?;
                match op {
                    TokenType::Not if right == Type::Bool => Ok(Type::Bool),
                    TokenType::Not => ill(self, "Can only negate boolean values"),
                    _ => ill(self, "Not implemented"),
                }
            }
            Expr::Binary(op, left, right) => {
                let left = left.synthesize_type()?;
                let right = right.synthesize_type()?;
                use TokenType::*;
                match op {
                    Plus => {
                        if left == Type::String {
                            Ok(Type::String)
                        } else if left == Type::Int && right == Type::Int {
                            Ok(Type::Int)
                        } else {
                            ill(self, "Can only add Ints or concatenate a String")
                        }
                    }
                    Minus | Multiply | Divide | Mod => {
                        if left == Type::Int && right == Type::Int {
                            Ok(Type::Int)
                        } else {
                            ill(self, "Can only perform operation with Ints")
                        }
                    }
                    Or | And => {
                        if left == Type::Bool && right == Type::Bool {
                            Ok(Type::Bool)
                        } else {
                            ill(self, "Can only perform logical operations with Bools")
                        }
                    }
                    Eq | Neq => Ok(Type::Bool),
                    Lt | Gt | Lte | Gte => {
                        if left == Type::Int && right == Type::Int {
                            Ok(Type::Bool)
                        } else {
                            ill(self, "Can only perform comparisons with Ints")
                        }
                    }
                    StartsWith | EndsWith => {
                        if left.is_list() || (left == Type::String && right == Type::String) {
                            Ok(Type::Bool)
                        } else {
                            ill(
                                self,
                                "Can only perform starts/ends with a List or two Strings",
                            )
                        }
                    }
                    Contains => {
                        if left.is_list() || (left == Type::String && right == Type::String) {
                            Ok(Type::Bool)
                        } else {
                            ill(self, "Can only perform contains with a List or two Strings")
                        }
                    }
                    Match => {
                        if left != Type::String {
                            ill(self, "Left argument of match must be a String")
                        } else if right == Type::RegularExpression {
                            Ok(Type::Bool)
                        } else if right == Type::MatchingSpecifier {
                            Ok(Type::String)
                        } else {
                            ill(
                                self,
                                "Can only match on a RegularExpression or a MatchingSpecifier",
                            )
                        }
                    }
                    _ => ill(self, "Not implemented"),
                }
            }
        }
    }

    fn execute(&self, ctx: &dyn Context) -> Value {
        match self {
            Expr::Value(v, _) => v.clone(),
            Expr::Regex { regex, .. } => Value::Regex(regex.clone()),
            Expr::Identifier(name, ty) => match ty {
                Some(_) => ctx.identifier(name),
                None => Value::Bool(false),
            },
            Expr::List(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    match item.execute(ctx) {
                        Value::Chat(key) => {
                            values.extend(names_of(&key).into_iter().map(Value::Str));
                        }
                        value => values.push(value),
                    }
                }
                if values.iter().all(|v| matches!(v, Value::Str(_))) {
                    Value::StringList(
                        values
                            .into_iter()
                            .map(|v| match v {
                                Value::Str(s) => s,
                                _ => unreachable!(),
                            })
                            .collect(),
                    )
                } else {
                    Value::List(values)
                }
            }
            Expr::Unary(op, right) => {
                let right = right.execute(ctx);
                match op {
                    TokenType::Not => Value::Bool(right.to_bool().is_some_and(|b| !b)),
                    _ => Value::Bool(false),
                }
            }
            Expr::Binary(op, left, right) => binary(*op, left.execute(ctx), right.execute(ctx)),
        }
    }

    fn filter_string(&self) -> String {
        match self {
            Expr::Value(Value::Int(i), _) => i.to_string(),
            Expr::Value(Value::Str(s), _) => format!("\"{}\"", s.replace('"', "\\\"")),
            Expr::Value(..) => String::new(),
            Expr::Regex {
                pattern,
                case_insensitive,
                ..
            } => format!(
                "{}\"{}\"",
                if *case_insensitive { "ri" } else { "r" },
                pattern.replace('"', "\\\"")
            ),
            Expr::Identifier(name, _) => name.clone(),
            Expr::List(items) => format!(
                "{{{}}}",
                items
                    .iter()
                    .map(Expr::filter_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Expr::Unary(op, right) => format!("({}{})", op.op_text(), right.filter_string()),
            Expr::Binary(op, left, right) => format!(
                "({} {} {})",
                left.filter_string(),
                op.op_text(),
                right.filter_string()
            ),
        }
    }
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn int_op(
    left: &Value,
    right: &Value,
    f: impl FnOnce(i32, i32) -> Value,
    fallback: Value,
) -> Value {
    match (left.to_int(), right.to_int()) {
        (Some(a), Some(b)) => f(a, b),
        _ => fallback,
    }
}

/// The result of `op` for a chat that goes by its key and by its name: the
/// one for its name only if its key finds nothing.
fn either_name(op: TokenType, key: &str, result: impl Fn(Value) -> Value) -> Value {
    let found = |value: &Value| match (value, op) {
        // Another chat is one that has none of the names.
        (_, TokenType::Neq) => !value.as_bool(),
        (Value::Str(text), _) => !text.is_empty(),
        _ => value.as_bool(),
    };
    let mut last = Value::Bool(false);
    for name in names_of(key) {
        last = result(Value::Str(name));
        if found(&last) {
            break;
        }
    }
    last
}

/// `BinaryOperation::execute`.
fn binary(op: TokenType, left: Value, right: Value) -> Value {
    use TokenType::*;
    if let Value::Chat(key) = &left {
        return either_name(op, key, |name| binary(op, name, right.clone()));
    }
    if let Value::Chat(key) = &right {
        return either_name(op, key, |name| binary(op, left.clone(), name));
    }
    let zero = Value::Int(0);
    let no = Value::Bool(false);
    match op {
        Plus => {
            if let (Value::Str(l), Some(r)) = (&left, right.to_str()) {
                return Value::Str(format!("{l}{r}"));
            }
            int_op(&left, &right, |a, b| Value::Int(a.wrapping_add(b)), zero)
        }
        Minus => int_op(&left, &right, |a, b| Value::Int(a.wrapping_sub(b)), zero),
        Multiply => int_op(&left, &right, |a, b| Value::Int(a.wrapping_mul(b)), zero),
        Divide => int_op(
            &left,
            &right,
            |a, b| Value::Int(a.checked_div(b).unwrap_or(0)),
            zero,
        ),
        Mod => int_op(
            &left,
            &right,
            |a, b| Value::Int(a.checked_rem(b).unwrap_or(0)),
            zero,
        ),
        Or | And => match (left.to_bool(), right.to_bool()) {
            (Some(a), Some(b)) => Value::Bool(if op == Or { a || b } else { a && b }),
            _ => no,
        },
        Eq | Neq => {
            let eq = match (&left, &right) {
                (Value::Str(a), Value::Str(b)) => eq_ci(a, b),
                _ => left.loosely_eq(&right),
            };
            Value::Bool(if op == Eq { eq } else { !eq })
        }
        Lt => int_op(&left, &right, |a, b| Value::Bool(a < b), no),
        Gt => int_op(&left, &right, |a, b| Value::Bool(a > b), no),
        Lte => int_op(&left, &right, |a, b| Value::Bool(a <= b), no),
        Gte => int_op(&left, &right, |a, b| Value::Bool(a >= b), no),
        Contains => Value::Bool(match (&left, &right) {
            (Value::StringList(list), r) if r.to_str().is_some() => {
                let r = r.to_str().unwrap_or_default();
                list.iter().any(|s| eq_ci(s, &r))
            }
            (Value::List(list), r) => list.iter().any(|v| v.variant_eq(r)),
            (l, r) => match (l.to_str(), r.to_str()) {
                (Some(l), Some(r)) => contains_ci(&l, &r),
                _ => false,
            },
        }),
        StartsWith | EndsWith => {
            let first = op == StartsWith;
            Value::Bool(match (&left, &right) {
                (Value::StringList(list), r) if r.to_str().is_some() => {
                    let r = r.to_str().unwrap_or_default();
                    let item = if first { list.first() } else { list.last() };
                    item.is_some_and(|s| eq_ci(s, &r))
                }
                (Value::List(list), r) => {
                    let item = if first { list.first() } else { list.last() };
                    item.is_some_and(|v| v.variant_eq(r))
                }
                (l, r) => match (l.to_str(), r.to_str()) {
                    (Some(l), Some(r)) => {
                        let (l, r) = (l.to_lowercase(), r.to_lowercase());
                        if first {
                            l.starts_with(&r)
                        } else {
                            l.ends_with(&r)
                        }
                    }
                    _ => false,
                },
            })
        }
        Match => {
            let Some(text) = left.to_str() else {
                return no;
            };
            match right {
                Value::Regex(regex) => {
                    Value::Bool(regex.is_some_and(|r| r.is_match(&text).unwrap_or(false)))
                }
                Value::List(list) => match list.as_slice() {
                    [Value::Regex(regex), Value::Int(group)] => {
                        let captured = regex.as_ref().and_then(|r| {
                            let caps = r.captures(&text).ok().flatten()?;
                            let group = usize::try_from(*group).ok()?;
                            Some(caps.get(group).map_or("", |m| m.as_str()).to_owned())
                        });
                        Value::Str(captured.unwrap_or_default())
                    }
                    _ => no,
                },
                _ => no,
            }
        }
        _ => no,
    }
}

static TOKEN_REGEX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r#"((r|ri)?")((\\")|[^"])*"|"#,
        r"(?-u:[\w\.])+|",
        r"(<=?|>=?|!=?|==|\|\||&&|\+|-|\*|/|%)+|",
        r"[\(\)]|",
        r"[{},]",
    ))
    .expect("valid token regex")
});

/// `Tokenizer::tokenize`.
fn token_type(text: &str) -> TokenType {
    use TokenType::*;
    match text {
        "&&" => And,
        "||" => Or,
        "(" => Lp,
        ")" => Rp,
        "{" => ListStart,
        "}" => ListEnd,
        "," => Comma,
        "+" => Plus,
        "-" => Minus,
        "*" => Multiply,
        "/" => Divide,
        "==" => Eq,
        "!=" => Neq,
        "%" => Mod,
        "<" => Lt,
        ">" => Gt,
        "<=" => Lte,
        ">=" => Gte,
        "contains" => Contains,
        "startswith" => StartsWith,
        "endswith" => EndsWith,
        "match" => Match,
        "!" => Not,
        _ => {
            if (text.starts_with("r\"") || text.starts_with("ri\"")) && text.ends_with('"') {
                RegularExpression
            } else if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
                String
            } else if identifier_type(text).is_some() {
                Identifier
            } else if text.parse::<i32>().is_ok() {
                Int
            } else {
                None
            }
        }
    }
}

struct Tokenizer {
    tokens: Vec<(String, TokenType)>,
    i: usize,
}

impl Tokenizer {
    fn new(text: &str) -> Self {
        let tokens = TOKEN_REGEX
            .find_iter(text)
            .map(|m| (m.as_str().to_owned(), token_type(m.as_str())))
            .collect();
        Self { tokens, i: 0 }
    }

    fn has_next(&self) -> bool {
        self.i < self.tokens.len()
    }

    fn next(&mut self) -> String {
        self.i += 1;
        self.tokens[self.i - 1].0.clone()
    }

    fn current(&self) -> &str {
        &self.tokens[self.i - 1].0
    }

    fn preview(&self) -> &str {
        self.tokens.get(self.i).map_or("", |t| t.0.as_str())
    }

    fn next_type(&self) -> TokenType {
        self.tokens[self.i].1
    }

    fn token_type(&self) -> TokenType {
        self.tokens[self.i - 1].1
    }

    fn next_is(&self, t: TokenType) -> bool {
        self.has_next() && self.next_type() == t
    }
}

/// `FilterParser`.
struct Parser {
    tokenizer: Tokenizer,
    errors: Vec<String>,
}

impl Parser {
    fn error(&mut self, text: String) {
        if self.errors.is_empty() {
            self.errors.push(text);
        }
    }

    fn parse_expression(&mut self, top: bool) -> Expr {
        let mut e = self.parse_and();
        while self.tokenizer.next_is(TokenType::Or) {
            self.tokenizer.next();
            let next = self.parse_and();
            e = Expr::Binary(TokenType::Or, Box::new(e), Box::new(next));
        }
        if self.tokenizer.has_next() && top {
            let token = self.tokenizer.preview().to_owned();
            self.error(format!("Unexpected token at end: {token}"));
        }
        e
    }

    fn parse_and(&mut self) -> Expr {
        let mut e = self.parse_unary();
        while self.tokenizer.next_is(TokenType::And) {
            self.tokenizer.next();
            let next = self.parse_unary();
            e = Expr::Binary(TokenType::And, Box::new(e), Box::new(next));
        }
        e
    }

    fn parse_unary(&mut self) -> Expr {
        if self.tokenizer.has_next() && self.tokenizer.next_type().is_unary_op() {
            self.tokenizer.next();
            let op = self.tokenizer.token_type();
            let next = self.parse_condition();
            Expr::Unary(op, Box::new(next))
        } else {
            self.parse_condition()
        }
    }

    fn parse_parentheses(&mut self) -> Expr {
        self.tokenizer.next();
        let e = self.parse_expression(false);
        if self.tokenizer.next_is(TokenType::Rp) {
            self.tokenizer.next();
        } else {
            let message = if self.tokenizer.has_next() {
                format!(
                    "Missing closing parentheses: got {}",
                    self.tokenizer.preview()
                )
            } else {
                "Missing closing parentheses at end of statement".to_owned()
            };
            self.error(message);
        }
        e
    }

    fn parse_condition(&mut self) -> Expr {
        let mut value = if self.tokenizer.next_is(TokenType::Lp) {
            self.parse_parentheses()
        } else {
            self.parse_value()
        };
        while self.tokenizer.has_next() {
            let next = self.tokenizer.next_type();
            if next.is_binary_op() {
                self.tokenizer.next();
                let op = self.tokenizer.token_type();
                let right = self.parse_value();
                return Expr::Binary(op, Box::new(value), Box::new(right));
            } else if next.is_math_op() {
                self.tokenizer.next();
                let op = self.tokenizer.token_type();
                let right = self.parse_value();
                value = Expr::Binary(op, Box::new(value), Box::new(right));
            } else if next == TokenType::Rp {
                break;
            } else if !next.is_op() {
                let message = format!(
                    "Expected an operator but got {} {}",
                    self.tokenizer.preview(),
                    next.info()
                );
                self.error(message);
                break;
            } else {
                break;
            }
        }
        value
    }

    fn parse_value(&mut self) -> Expr {
        if !self.tokenizer.has_next() {
            self.error("Unexpected end of statement".to_owned());
            return Expr::Value(Value::Int(0), TokenType::Int);
        }
        match self.tokenizer.next_type() {
            TokenType::Int => {
                let v = self.tokenizer.next().parse().unwrap_or(0);
                Expr::Value(Value::Int(v), TokenType::Int)
            }
            TokenType::String => {
                let before = self.tokenizer.next();
                let val = before[1..before.len() - 1].replace("\\\"", "\"");
                Expr::Value(Value::Str(val), TokenType::String)
            }
            TokenType::Identifier => {
                let name = self.tokenizer.next();
                let ty = identifier_type(&name);
                Expr::Identifier(name, ty)
            }
            TokenType::RegularExpression => {
                let before = self.tokenizer.next();
                let case_insensitive = before.starts_with("ri");
                let start = if case_insensitive { 3 } else { 2 };
                let pattern = before[start..before.len() - 1].replace("\\\"", "\"");
                let regex = RegexBuilder::new(&pattern)
                    .case_insensitive(case_insensitive)
                    .build()
                    .ok()
                    .map(Box::new);
                Expr::Regex {
                    pattern,
                    case_insensitive,
                    regex,
                }
            }
            TokenType::Lp => self.parse_parentheses(),
            TokenType::ListStart => self.parse_list(),
            other => {
                self.tokenizer.next();
                let message = format!(
                    "Expected value but got {} {}",
                    self.tokenizer.current(),
                    other.info()
                );
                self.error(message);
                Expr::Value(Value::Int(0), TokenType::Int)
            }
        }
    }

    fn parse_list(&mut self) -> Expr {
        self.tokenizer.next();
        let mut list = Vec::new();
        let mut first = true;
        while self.tokenizer.has_next() {
            let next = self.tokenizer.next_type();
            if next == TokenType::ListEnd {
                self.tokenizer.next();
                return Expr::List(list);
            } else if next == TokenType::Comma && !first {
                self.tokenizer.next();
                list.push(self.parse_value());
            } else if first {
                list.push(self.parse_value());
                first = false;
            } else {
                break;
            }
        }
        let message = if self.tokenizer.has_next() {
            format!(
                "Missing closing list braces: got {}",
                self.tokenizer.preview()
            )
        } else {
            "Missing closing list braces at end of statement".to_owned()
        };
        self.error(message);
        Expr::List(Vec::new())
    }
}

/// A parsed, type-checked filter (`filters::Filter`).
#[derive(Debug)]
pub struct Filter {
    expression: Expr,
    return_type: Type,
}

impl Filter {
    /// `Filter::fromString`: the filter, or the parse/type error text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parser = Parser {
            tokenizer: Tokenizer::new(text),
            errors: Vec::new(),
        };
        let expression = parser.parse_expression(true);
        if !parser.errors.is_empty() {
            return Err(parser.errors.join("\n"));
        }
        match expression.synthesize_type() {
            Ok(return_type) => Ok(Self {
                expression,
                return_type,
            }),
            Err(e) => Err(format!(
                "{}\n\nProblem occurred here:\n{}",
                e.message, e.expr
            )),
        }
    }

    pub fn return_type(&self) -> Type {
        self.return_type
    }

    pub fn execute(&self, ctx: &dyn Context) -> Value {
        self.expression.execute(ctx)
    }

    /// The filter as normalized text, fully parenthesized.
    pub fn filter_string(&self) -> String {
        self.expression.filter_string()
    }
}

/// A saved filter (`FilterRecord`), one entry of `/filtering/filters`.
#[derive(Debug)]
pub struct FilterRecord {
    pub name: String,
    pub filter_text: String,
    /// A UUID without braces.
    pub id: String,
    /// `None` when the text doesn't parse or doesn't return a Bool.
    filter: Option<Filter>,
}

impl Clone for FilterRecord {
    fn clone(&self) -> Self {
        Self::with_id(&self.name, &self.filter_text, &self.id)
    }
}

impl PartialEq for FilterRecord {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.filter_text == other.filter_text && self.id == other.id
    }
}

impl FilterRecord {
    /// A new filter with a fresh ID.
    pub fn new(name: &str, filter_text: &str) -> Self {
        Self::with_id(name, filter_text, &crate::highlights::generate_id())
    }

    pub fn with_id(name: &str, filter_text: &str, id: &str) -> Self {
        // buildFilter: only filters that return a Bool are usable.
        let filter = Filter::parse(filter_text)
            .ok()
            .filter(|f| f.return_type() == Type::Bool);
        Self {
            name: name.to_owned(),
            filter_text: filter_text.to_owned(),
            id: id.trim_matches(['{', '}']).to_lowercase(),
            filter,
        }
    }

    pub fn valid(&self) -> bool {
        self.filter.is_some()
    }

    /// `FilterRecord::filter`.
    pub fn matches(&self, ctx: &dyn Context) -> bool {
        self.filter
            .as_ref()
            .is_some_and(|f| f.execute(ctx).as_bool())
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "name": self.name, "filter": self.filter_text, "id": self.id })
    }

    pub fn from_json(v: &serde_json::Value) -> Self {
        let s = |k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
        };
        Self::with_id(s("name"), s("filter"), s("id"))
    }
}

/// The `/filtering/filters` setting path.
pub const FILTERS_PATH: &str = "/filtering/filters";

/// Reads `/filtering/filters`.
pub fn records_from_json(v: Option<&serde_json::Value>) -> Vec<FilterRecord> {
    v.and_then(serde_json::Value::as_array)
        .map(|a| a.iter().map(FilterRecord::from_json).collect())
        .unwrap_or_default()
}

pub fn records_to_json(records: &[FilterRecord]) -> serde_json::Value {
    serde_json::Value::Array(records.iter().map(FilterRecord::to_json).collect())
}

/// `FilterSet::filter`: a split's filters, by ID. A message shows when
/// every selected filter that still exists is valid and matches; with no
/// filters selected everything shows.
pub fn filter_set_passes(records: &[FilterRecord], ids: &[String], ctx: &dyn Context) -> bool {
    ids.iter()
        .filter_map(|id| records.iter().find(|r| r.id.eq_ignore_ascii_case(id)))
        .all(|r| r.valid() && r.matches(ctx))
}

/// The [`Context`] for a chat message (`RunContext` with
/// `accessorMap`).
pub struct MessageContext<'a> {
    pub message: &'a crate::message::Message,
    /// `TwitchChannel::isLive` for the message's channel.
    pub channel_live: bool,
    /// The `/watching` channel, if any.
    pub watching: Option<&'a str>,
    /// Whether the user wrote it.
    pub own: bool,
}

impl Context for MessageContext<'_> {
    fn identifier(&self, name: &str) -> Value {
        let m = self.message;
        let t = &m.traits;
        let badge_info = |key: &str| {
            m.badge_info
                .iter()
                .find(|b| b.name == key)
                .and_then(|b| b.version.parse().ok())
        };
        let reward = m.rare.header.as_ref().and_then(|h| h.reward.as_deref());
        match name {
            "author.badges" => Value::StringList(m.badges.iter().map(|b| b.name.clone()).collect()),
            "author.external_badges" => Value::StringList(m.external_badge_names()),
            "author.color" => Value::Color(m.author_color.map(|[r, g, b]| Rgba::new(r, g, b, 255))),
            "author.login" => Value::Str(m.sender.login.clone().unwrap_or_default().to_string()),
            "author.name" => Value::Str(m.sender.display_name.to_string()),
            "author.user_id" => {
                Value::Str(m.sender.user_id.clone().unwrap_or_default().to_string())
            }
            "author.no_color" => Value::Bool(m.author_color.is_none()),
            "author.self" => Value::Bool(self.own),
            "author.subbed" => Value::Bool(
                m.badges
                    .iter()
                    .any(|b| b.name == "subscriber" || b.name == "founder"),
            ),
            "author.sub_length" => Value::Int(
                badge_info("subscriber")
                    .or_else(|| badge_info("founder"))
                    .unwrap_or(0),
            ),
            "bits.amount" => Value::Int(m.rare.bits),
            "channel.live" => Value::Bool(self.channel_live),
            "channel.name" => Value::chat(&m.channel),
            "channel.watching" => Value::Bool(
                self.watching
                    .is_some_and(|w| !w.is_empty() && w.eq_ignore_ascii_case(&m.channel)),
            ),
            "flags.action" => Value::Bool(m.is_action),
            "flags.highlighted" => Value::Bool(m.highlighted),
            "flags.points_redeemed" => Value::Bool(t.redeemed && m.rare.reward_id.is_none()),
            "flags.sub_message" => Value::Bool(t.subscription),
            "flags.system_message" => Value::Bool(
                m.kind == crate::message::MessageKind::System && !m.is_redemption_line(),
            ),
            "flags.reward_message" => Value::Bool(m.rare.reward_id.is_some()),
            "flags.first_message" => Value::Bool(t.first_message),
            // Twitch removed these in 2023.
            "flags.elevated_message" | "flags.hype_chat" => Value::Bool(false),
            "flags.cheer_message" => Value::Bool(m.rare.bits > 0),
            "flags.whisper" => Value::Bool(t.received_whisper || m.rare.whisper_to.is_some()),
            "flags.reply" => Value::Bool(m.reply.is_some()),
            "flags.automod" => Value::Bool(t.automod),
            // `MessageFlag::RestrictedMessage`.
            "flags.restricted" => Value::Bool(t.restricted),
            "flags.monitored" => Value::Bool(t.low_trust),
            "flags.shared" => Value::Bool(false),
            "flags.similar" => Value::Bool(m.similar),
            "flags.watch_streak" => Value::Bool(t.watch_streak),
            "flags.announcement" => Value::Bool(t.announcement),
            "message.content" => Value::Str(m.text.to_string()),
            "message.length" => {
                Value::Int(i32::try_from(m.text.encode_utf16().count()).unwrap_or(i32::MAX))
            }
            // `Message::reward`: set once the reward is known.
            "reward.cost" => Value::Int(reward.map_or(-1, |r| r.cost)),
            "reward.id" => Value::Str(reward.map(|r| r.id.clone()).unwrap_or_default()),
            "reward.title" => Value::Str(reward.map(|r| r.title.clone()).unwrap_or_default()),
            // Technorino's client detection.
            "flags.webchat_detected" => {
                Value::Bool(m.client == crate::client_detection::Client::Webchat)
            }
            "technorino.client_detection" => Value::Str(m.client.name().to_owned()),
            _ => Value::Bool(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Ctx(HashMap<&'static str, Value>);

    impl Context for Ctx {
        fn identifier(&self, name: &str) -> Value {
            self.0.get(name).cloned().unwrap_or(Value::Bool(false))
        }
    }

    fn ctx() -> Ctx {
        Ctx(HashMap::from([
            (
                "message.content",
                Value::Str("Hello world FeelsGoodMan".into()),
            ),
            ("message.length", Value::Int(24)),
            ("author.name", Value::Str("Forsen".into())),
            (
                "author.badges",
                Value::StringList(vec!["moderator".into(), "subscriber".into()]),
            ),
            ("author.subbed", Value::Bool(true)),
            (
                "author.color",
                Value::Color(Some(Rgba::new(255, 0, 0, 255))),
            ),
            ("flags.highlighted", Value::Bool(false)),
            ("channel.name", Value::Str("pajlada".into())),
            ("bits.amount", Value::Int(0)),
        ]))
    }

    fn run(text: &str) -> Value {
        Filter::parse(text)
            .unwrap_or_else(|e| panic!("{text}: {e}"))
            .execute(&ctx())
    }

    fn truthy(text: &str) -> bool {
        run(text).as_bool()
    }

    #[test]
    fn restricted_flag_is_restricted_message() {
        let mut message = crate::message::Message::system("hi");
        let flag = |m: &crate::message::Message, name: &str| {
            MessageContext {
                message: m,
                channel_live: false,
                watching: None,
                own: false,
            }
            .identifier(name)
            .as_bool()
        };
        assert!(!flag(&message, "flags.restricted"));
        message.traits.restricted = true;
        assert!(flag(&message, "flags.restricted"));
        assert!(!flag(&message, "flags.monitored"));
    }

    #[test]
    fn knows_who_wrote_a_message() {
        let mut message = crate::message::Message::system("hi");
        message.set_sender(Some("hanryang"), "한량", None);
        let passes = |own: bool, text: &str| {
            let context = MessageContext {
                message: &message,
                channel_live: false,
                watching: None,
                own,
            };
            let filter = Filter::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            filter.execute(&context).as_bool()
        };
        assert!(passes(false, r#"author.login match r"^hanryang$""#));
        assert!(!passes(false, r#"author.name match r"^hanryang$""#));
        assert!(passes(true, "author.self") && !passes(false, "author.self"));
    }

    /// A Kick chat goes by its plain name, as in Chatterino7, and by the key
    /// it has here.
    #[test]
    fn chats_of_other_sites_have_two_names() {
        let passes = |channel: &str, text: &str| {
            let mut message = crate::message::Message::system("hi");
            message.channel = channel.into();
            let context = MessageContext {
                message: &message,
                channel_live: false,
                watching: None,
                own: false,
            };
            let filter = Filter::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            filter.execute(&context).as_bool()
        };
        for yes in [
            r#"channel.name == "XQC""#,
            r#"channel.name == "kick:xqc""#,
            r#""xqc" == channel.name"#,
            r#"channel.name != "forsen""#,
            r#"{"forsen", "xqc"} contains channel.name"#,
            r#"{"forsen", "kick:xqc"} contains channel.name"#,
            r#"{channel.name, author.name} contains "xqc""#,
            r#"channel.name startswith "xq""#,
            r#"channel.name startswith "kick:""#,
            r#"channel.name match r"^xqc$""#,
            r#"channel.name match r"^kick:""#,
            r#"(channel.name match {r"^(x)qc$", 1}) == "x""#,
        ] {
            assert!(passes("kick:xqc", yes), "{yes}");
        }
        for no in [
            r#"channel.name != "xqc""#,
            r#"channel.name != "kick:xqc""#,
            r#"!(channel.name == "xqc")"#,
            r#"channel.name == "youtube:xqc""#,
            r#"{"forsen", "youtube:xqc"} contains channel.name"#,
            r#"channel.name match r"^forsen$""#,
        ] {
            assert!(!passes("kick:xqc", no), "{no}");
        }
        // The name on Kick is "Some_Name", its link has a "-".
        for key in ["kick:some-name", "kick:some_name"] {
            for yes in [
                r#"channel.name == "Some_Name""#,
                r#"channel.name == "some-name""#,
                r#"channel.name == "kick:some_name""#,
                r#"{"forsen", "some_name"} contains channel.name"#,
                r#"{channel.name, author.name} contains "some_name""#,
                r#"channel.name match r"^some_name$""#,
                r#"channel.name != "somename""#,
            ] {
                assert!(passes(key, yes), "{key}: {yes}");
            }
            assert!(!passes(key, r#"channel.name != "some_name""#));
            let name = crate::platform::short_name(key);
            for its_own in [
                format!(r#"{{author.name, channel.name}} endswith "{name}""#),
                format!(r#"{{channel.name, author.name}} startswith "{key}""#),
            ] {
                assert!(passes(key, &its_own), "{key}: {its_own}");
            }
        }
        assert!(!passes("some_name", r#"channel.name == "some-name""#));
        assert!(!passes("youtube:@a-b", r#"channel.name == "@a_b""#));
        assert!(passes("xqc", r#"channel.name == "xqc""#));
        assert!(!passes("xqc", r#"channel.name == "kick:xqc""#));
        assert!(!passes("xqc", r#"channel.name contains ":""#));
    }

    #[test]
    fn tokenizes_like_cpp() {
        let t = Tokenizer::new(r#"message.content contains "a \"b\"" && !(1+2>=3) || ri"x""#);
        let types: Vec<_> = t.tokens.iter().map(|t| t.1).collect();
        use TokenType::*;
        assert_eq!(
            types,
            [
                Identifier,
                Contains,
                String,
                And,
                Not,
                Lp,
                Int,
                Plus,
                Int,
                Gte,
                Int,
                Rp,
                Or,
                RegularExpression
            ]
        );
    }

    #[test]
    fn evaluates_conditions() {
        assert!(truthy(r#"message.content contains "feelsgoodman""#));
        assert!(truthy(r#"author.name == "forsen""#));
        assert!(!truthy(r#"author.name != "FORSEN""#));
        assert!(truthy(r#"author.badges contains "Moderator""#));
        assert!(truthy(r#"author.badges startswith "moderator""#));
        assert!(truthy(r#"author.badges endswith "subscriber""#));
        assert!(truthy("message.length > 10 && author.subbed"));
        assert!(truthy("!flags.highlighted"));
        assert!(truthy(r#"message.content match r"world""#));
        assert!(!truthy(r#"message.content match r"WORLD""#));
        assert!(truthy(r#"message.content match ri"WORLD""#));
        assert!(truthy(r#"channel.name == "PAJLADA" || bits.amount > 100"#));
        assert!(truthy(r#"{"a", "b"} contains "B""#));
        assert!(truthy(r##"author.color == "#ff0000""##));
        assert!(truthy("message.length == \"24\""));
    }

    #[test]
    fn math_and_captures() {
        assert!(matches!(run("1 + 2 * 3"), Value::Int(9)), "left to right");
        assert!(matches!(run("7 % 4"), Value::Int(3)));
        assert!(matches!(run("5 / 0"), Value::Int(0)));
        match run(r#"message.content match {r"(\w+) world", 1}"#) {
            Value::Str(s) => assert_eq!(s, "Hello"),
            v => panic!("{v:?}"),
        }
        match run(r#""a" + 1"#) {
            Value::Str(s) => assert_eq!(s, "a1"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn reports_errors() {
        assert_eq!(
            Filter::parse("message.content contains").unwrap_err(),
            "Unexpected end of statement"
        );
        assert_eq!(
            Filter::parse("(author.subbed").unwrap_err(),
            "Missing closing parentheses at end of statement"
        );
        assert_eq!(
            Filter::parse("author.subbed author.subbed").unwrap_err(),
            "Expected an operator but got author.subbed <identifier>"
        );
        assert_eq!(
            Filter::parse("author.name && author.subbed").unwrap_err(),
            "Can only perform logical operations with Bools\n\nProblem occurred here:\n\
             (author.name && author.subbed)"
        );
        assert_eq!(
            Filter::parse("author.bogus").unwrap_err(),
            "Expected value but got author.bogus <unknown>"
        );
        assert_eq!(
            Filter::parse("{\"a\", \"b\"").unwrap_err(),
            "Missing closing list braces at end of statement"
        );
    }

    #[test]
    fn filter_records_and_sets() {
        let good = FilterRecord::new("subs", "author.subbed");
        let not_bool = FilterRecord::new("len", "message.length");
        let off = FilterRecord::new("off", "flags.highlighted");
        assert!(good.valid() && !not_bool.valid());
        let records = vec![good.clone(), not_bool.clone(), off.clone()];
        let json = records_to_json(&records);
        assert_eq!(records_from_json(Some(&json)), records);
        let c = ctx();
        assert!(filter_set_passes(&records, &[], &c));
        assert!(filter_set_passes(
            &records,
            std::slice::from_ref(&good.id),
            &c
        ));
        assert!(filter_set_passes(&records, &["gone".into()], &c));
        assert!(!filter_set_passes(
            &records,
            std::slice::from_ref(&not_bool.id),
            &c
        ));
        assert!(!filter_set_passes(
            &records,
            &[good.id.clone(), off.id.clone()],
            &c
        ));
    }

    #[test]
    fn filter_string_round_trips() {
        let f = Filter::parse(r#"a.b"#);
        assert!(f.is_err());
        let f = Filter::parse(r#"message.length>3&& !(author.name=="x \"y\"")"#).unwrap();
        assert_eq!(
            f.filter_string(),
            r#"((message.length > 3) && (!(author.name == "x \"y\"")))"#
        );
        assert_eq!(f.return_type(), Type::Bool);
        assert_eq!(Filter::parse("1 + 1").unwrap().return_type(), Type::Int);
    }
}
