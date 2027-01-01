//! The language of the custom G-code of Orca Slicer and Bambu Studio:
//! `[name]` and `{name}` give a setting, `{expression}` computes, and
//! `{if}`, `{elsif}`, `{else}`, `{endif}` choose.
//!
//! Translated from `src/libslic3r/PlaceholderParser.cpp` of Orca Slicer,
//! commit `4d70f355868d1b7c2b5e4e191efd9369b4664bee`
//! (Copyright the authors of PrusaSlicer, Bambu Studio and Orca Slicer,
//! AGPL-3.0): the grammar, the types and how values are compared and
//! printed. Not translated: writing to the settings, `filament_change` and
//! the line widths given in percent.

use std::collections::BTreeMap;
use std::fmt;

/// A value an expression computes with.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `true` or `false`.
    Bool(bool),
    /// A whole number; dividing two of them drops the rest.
    Int(i64),
    /// A number with a fraction.
    Float(f64),
    /// A text.
    Str(String),
    /// A setting that is not set.
    Nil,
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(i) => write!(f, "{i}"),
            Self::Float(x) => f.write_str(&general(*x)),
            Self::Str(s) => f.write_str(s),
            Self::Nil => f.write_str("nil"),
        }
    }
}

/// A number as C++ writes it to a stream: six significant digits, no
/// trailing zeros.
fn general(x: f64) -> String {
    if x == 0.0 || !x.is_finite() {
        return format!("{x}");
    }
    let scientific = format!("{x:.5e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let trim = |text: &str| -> String {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text.to_owned()
        }
    };
    if (-4..6).contains(&exponent) {
        let decimals = usize::try_from(5 - exponent).unwrap_or(0);
        trim(&format!("{x:.decimals$}"))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exponent.abs())
    }
}

/// One entry of a setting: what it is worth and how `[name]` writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// What an expression computes with.
    pub value: Value,
    /// What the setting reads as.
    pub text: String,
}

impl From<Value> for Item {
    fn from(value: Value) -> Self {
        let text = match &value {
            Value::Bool(b) => u8::from(*b).to_string(),
            other => other.to_string(),
        };
        Self { value, text }
    }
}

/// A setting or variable.
#[derive(Debug, Clone, PartialEq)]
pub enum Variable {
    /// A single value.
    Scalar(Item),
    /// One value per extruder, filament or the like.
    Vector(Vec<Item>),
}

impl Variable {
    /// A single value.
    #[must_use]
    pub fn scalar(value: Value) -> Self {
        Self::Scalar(value.into())
    }

    /// A list of values.
    #[must_use]
    pub fn vector(values: impl IntoIterator<Item = Value>) -> Self {
        Self::Vector(values.into_iter().map(Item::from).collect())
    }
}

/// Why custom G-code could not be filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    /// Line of the template, counted from 1.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for TemplateError {}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    /// `[name]` or `[name[index_variable]]`.
    Legacy(usize, String, Option<String>),
    /// An expression whose value is written.
    Print(Expr),
    /// `local`, `global` or an assignment.
    Set {
        declare: bool,
        global: bool,
        name: String,
        index: Option<Box<Expr>>,
        value: Init,
    },
    If(Vec<(Expr, Vec<Node>)>, Vec<Node>),
}

#[derive(Debug, Clone)]
enum Init {
    One(Expr),
    List(Vec<Expr>),
    Repeat(Expr, Expr),
}

#[derive(Debug, Clone)]
struct Expr {
    line: usize,
    kind: Box<Kind>,
}

#[derive(Debug, Clone)]
enum Kind {
    Literal(Value),
    Variable(String, Option<Expr>),
    Not(Expr),
    Minus(Expr),
    Binary(&'static str, Expr, Expr),
    Ternary(Expr, Expr, Expr),
    Matches(Expr, String, bool),
    Call(String, Vec<Expr>),
    /// `is_nil`, `empty` or `size` of a setting.
    About(String, String, Option<Expr>),
    OneOf(Expr, Vec<Pattern>),
}

#[derive(Debug, Clone)]
enum Pattern {
    Value(Expr),
    Regex(String),
}

const KEYWORDS: &[&str] = &[
    "and",
    "digits",
    "zdigits",
    "empty",
    "if",
    "int",
    "is_nil",
    "local",
    "elsif",
    "endif",
    "else",
    "false",
    "global",
    "interpolate_table",
    "min",
    "max",
    "not",
    "one_of",
    "or",
    "random",
    "filament_change",
    "repeat",
    "round",
    "floor",
    "ceil",
    "regex_replace",
    "size",
    "then",
    "true",
];

struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn line(&self) -> usize {
        1 + self.text[..self.at].bytes().filter(|&b| b == b'\n').count()
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T, TemplateError> {
        Err(TemplateError {
            line: self.line(),
            message: message.into(),
        })
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn space(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start().len();
    }

    /// Takes `token` if it is next.
    fn take(&mut self, token: &str) -> bool {
        self.space();
        let found = self.rest().starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn expect(&mut self, token: &str) -> Result<(), TemplateError> {
        if self.take(token) {
            Ok(())
        } else {
            let found: String = self.rest().chars().take(20).collect();
            self.error(format!("'{token}' expected before '{found}'"))
        }
    }

    fn word(&mut self) -> Option<&'a str> {
        self.space();
        let rest = self.rest();
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        if end == 0 || rest.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        Some(&rest[..end])
    }

    fn keyword(&mut self, keyword: &str) -> bool {
        let found = self.word() == Some(keyword);
        if found {
            self.at += keyword.len();
        }
        found
    }

    fn name(&mut self) -> Result<String, TemplateError> {
        match self.word() {
            Some(word) if !KEYWORDS.contains(&word) => {
                self.at += word.len();
                Ok(word.to_owned())
            }
            _ => self.error("a name expected"),
        }
    }

    fn end_of_block(&mut self) -> bool {
        matches!(self.word(), Some("elsif" | "else" | "endif"))
    }

    /// Free text with `{…}` and `[…]`, up to the end or to the `{` of an
    /// `elsif`, `else` or `endif`.
    fn text_block(&mut self) -> Result<Vec<Node>, TemplateError> {
        self.depth += 1;
        if self.depth > 100 {
            return self.error("blocks nested too deeply");
        }
        let mut nodes = Vec::new();
        loop {
            let rest = self.rest();
            let next = rest.find(['{', '[']).unwrap_or(rest.len());
            if next > 0 {
                nodes.push(Node::Text(rest[..next].to_owned()));
                self.at += next;
            }
            if self.rest().is_empty() {
                break;
            }
            if self.rest().starts_with('[') {
                self.at += 1;
                let line = self.line();
                let name = self.name()?;
                let index = if self.take("[") {
                    let index = self.name()?;
                    self.expect("]")?;
                    Some(index)
                } else {
                    None
                };
                self.expect("]")?;
                nodes.push(Node::Legacy(line, name, index));
                continue;
            }
            let brace = self.at;
            self.at += 1;
            if self.end_of_block() {
                self.at = brace;
                break;
            }
            self.statements(&mut nodes)?;
            self.expect("}")?;
        }
        self.depth -= 1;
        Ok(nodes)
    }

    /// What stands between braces: statements separated by `;`, up to `}`
    /// or to an `elsif`, `else` or `endif`.
    fn statements(&mut self, nodes: &mut Vec<Node>) -> Result<(), TemplateError> {
        loop {
            while self.take(";") {}
            if self.rest().is_empty() || self.rest().starts_with('}') || self.end_of_block() {
                return Ok(());
            }
            if self.keyword("if") {
                nodes.push(self.condition()?);
                continue;
            }
            nodes.push(self.statement()?);
            self.space();
            if !(self.rest().starts_with([';', '}']) || self.end_of_block()) {
                return self.error("';' or '}' expected");
            }
        }
    }

    /// The body of a branch: free text after `}`, or statements after the
    /// condition (`then` is optional, as in `else`).
    fn branch(&mut self) -> Result<Vec<Node>, TemplateError> {
        if self.take("}") {
            let nodes = self.text_block()?;
            self.expect("{")?;
            Ok(nodes)
        } else {
            self.keyword("then");
            let mut nodes = Vec::new();
            self.statements(&mut nodes)?;
            Ok(nodes)
        }
    }

    fn condition(&mut self) -> Result<Node, TemplateError> {
        self.depth += 1;
        if self.depth > 100 {
            return self.error("blocks nested too deeply");
        }
        let mut branches = Vec::new();
        let condition = self.expression()?;
        branches.push((condition, self.branch()?));
        let mut otherwise = Vec::new();
        loop {
            if self.keyword("elsif") {
                let condition = self.expression()?;
                branches.push((condition, self.branch()?));
            } else if self.keyword("else") {
                otherwise = self.branch()?;
            } else if self.keyword("endif") {
                break;
            } else {
                return self.error("'elsif', 'else' or 'endif' expected");
            }
        }
        self.depth -= 1;
        Ok(Node::If(branches, otherwise))
    }

    fn statement(&mut self) -> Result<Node, TemplateError> {
        let start = self.at;
        let global = self.keyword("global");
        if global || self.keyword("local") {
            let name = self.name()?;
            self.expect("=")?;
            return Ok(Node::Set {
                declare: true,
                global,
                name,
                index: None,
                value: self.init()?,
            });
        }
        // An assignment is a name, maybe with an index, and a single '='.
        if self.word().is_some_and(|word| !KEYWORDS.contains(&word)) {
            let name = self.name()?;
            let index = if self.take("[") {
                let index = self.expression()?;
                self.expect("]")?;
                Some(Box::new(index))
            } else {
                None
            };
            self.space();
            let rest = self.rest();
            if rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=~") {
                self.at += 1;
                return Ok(Node::Set {
                    declare: false,
                    global: false,
                    name,
                    index,
                    value: self.init()?,
                });
            }
        }
        self.at = start;
        Ok(Node::Print(self.expression()?))
    }

    fn init(&mut self) -> Result<Init, TemplateError> {
        if self.keyword("repeat") {
            self.expect("(")?;
            let count = self.expression()?;
            self.expect(",")?;
            let value = self.expression()?;
            self.expect(")")?;
            return Ok(Init::Repeat(count, value));
        }
        let start = self.at;
        if self.take("(") {
            let mut list = vec![self.expression()?];
            while self.take(",") {
                list.push(self.expression()?);
            }
            if list.len() > 1 {
                self.expect(")")?;
                return Ok(Init::List(list));
            }
            self.at = start;
        }
        Ok(Init::One(self.expression()?))
    }

    fn make(&self, kind: Kind) -> Expr {
        Expr {
            line: self.line(),
            kind: Box::new(kind),
        }
    }

    fn expression(&mut self) -> Result<Expr, TemplateError> {
        self.depth += 1;
        if self.depth > 100 {
            return self.error("expression nested too deeply");
        }
        let mut value = self.binary(0)?;
        if self.take("?") {
            let yes = self.expression()?;
            self.expect(":")?;
            let no = self.expression()?;
            value = self.make(Kind::Ternary(value, yes, no));
        }
        self.depth -= 1;
        Ok(value)
    }

    /// The operators of one precedence, loosest first.
    fn binary(&mut self, level: usize) -> Result<Expr, TemplateError> {
        const LEVELS: &[&[(&str, &str)]] = &[
            &[("||", "or"), ("or", "or")],
            &[("&&", "and"), ("and", "and")],
            &[
                ("==", "=="),
                ("!=", "!="),
                ("<>", "!="),
                ("=~", "=~"),
                ("!~", "!~"),
            ],
            &[("<=", "<="), (">=", ">="), ("<", "<"), (">", ">")],
            &[("+", "+"), ("-", "-")],
            &[("*", "*"), ("/", "/"), ("%", "%")],
        ];
        let Some(operators) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        'more: loop {
            for &(token, operator) in *operators {
                let word = token.starts_with(|c: char| c.is_ascii_alphabetic());
                let found = if word {
                    self.keyword(token)
                } else {
                    // "<>" is not "<".
                    self.space();
                    !(token == "<" && self.rest().starts_with("<>")) && self.take(token)
                };
                if !found {
                    continue;
                }
                left = if operator == "=~" || operator == "!~" {
                    let pattern = self.regex()?;
                    self.make(Kind::Matches(left, pattern, operator == "!~"))
                } else {
                    let right = self.binary(level + 1)?;
                    self.make(Kind::Binary(operator, left, right))
                };
                continue 'more;
            }
            return Ok(left);
        }
    }

    fn regex(&mut self) -> Result<String, TemplateError> {
        self.expect("/")?;
        let mut pattern = String::new();
        let mut chars = self.rest().char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '/' => {
                    self.at += at + 1;
                    return Ok(pattern);
                }
                '\\' => {
                    let Some((_, next)) = chars.next() else { break };
                    if next != '/' {
                        pattern.push('\\');
                    }
                    pattern.push(next);
                }
                c => pattern.push(c),
            }
        }
        self.error("regular expression not closed with '/'")
    }

    fn unary(&mut self) -> Result<Expr, TemplateError> {
        self.depth += 1;
        if self.depth > 100 {
            return self.error("expression nested too deeply");
        }
        let value = if self.take("-") {
            let inner = self.unary()?;
            self.make(Kind::Minus(inner))
        } else if self.take("+") {
            self.unary()?
        } else if self.take("!") || self.keyword("not") {
            let inner = self.unary()?;
            self.make(Kind::Not(inner))
        } else {
            self.primary()?
        };
        self.depth -= 1;
        Ok(value)
    }

    fn primary(&mut self) -> Result<Expr, TemplateError> {
        if self.take("(") {
            let inner = self.expression()?;
            self.expect(")")?;
            return Ok(inner);
        }
        self.space();
        if self.rest().starts_with('"') {
            let text = self.string()?;
            return Ok(self.make(Kind::Literal(Value::Str(text))));
        }
        if self
            .rest()
            .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        {
            return self.number();
        }
        let Some(word) = self.word() else {
            let found: String = self.rest().chars().take(20).collect();
            return self.error(format!("a value expected before '{found}'"));
        };
        if !KEYWORDS.contains(&word) {
            let name = self.name()?;
            let index = if self.take("[") {
                let index = self.expression()?;
                self.expect("]")?;
                Some(index)
            } else {
                None
            };
            return Ok(self.make(Kind::Variable(name, index)));
        }
        self.at += word.len();
        match word {
            "true" | "false" => Ok(self.make(Kind::Literal(Value::Bool(word == "true")))),
            "is_nil" | "empty" | "size" => {
                self.expect("(")?;
                let name = self.name()?;
                let index = if self.take("[") {
                    let index = self.expression()?;
                    self.expect("]")?;
                    Some(index)
                } else {
                    None
                };
                self.expect(")")?;
                Ok(self.make(Kind::About(word.to_owned(), name, index)))
            }
            "one_of" => {
                self.expect("(")?;
                let subject = self.expression()?;
                let mut patterns = Vec::new();
                while self.take(",") {
                    self.space();
                    patterns.push(if self.take("~") {
                        let text = self.expression()?;
                        Pattern::Value(self.make(Kind::Call("~".to_owned(), vec![text])))
                    } else if self.rest().starts_with('/') {
                        Pattern::Regex(self.regex()?)
                    } else {
                        Pattern::Value(self.expression()?)
                    });
                }
                self.expect(")")?;
                Ok(self.make(Kind::OneOf(subject, patterns)))
            }
            "min" | "max" | "random" | "digits" | "zdigits" | "int" | "round" | "floor"
            | "ceil" | "interpolate_table" | "regex_replace" => {
                self.expect("(")?;
                let mut arguments = Vec::new();
                loop {
                    if word == "interpolate_table" && !arguments.is_empty() {
                        self.expect("(")?;
                        arguments.push(self.expression()?);
                        self.expect(",")?;
                        arguments.push(self.expression()?);
                        self.expect(")")?;
                    } else if word == "regex_replace" && arguments.len() == 1 {
                        let pattern = self.regex()?;
                        arguments.push(self.make(Kind::Literal(Value::Str(pattern))));
                    } else {
                        arguments.push(self.expression()?);
                    }
                    if !self.take(",") {
                        break;
                    }
                }
                self.expect(")")?;
                Ok(self.make(Kind::Call(word.to_owned(), arguments)))
            }
            _ => self.error(format!("'{word}' is not expected here")),
        }
    }

    fn string(&mut self) -> Result<String, TemplateError> {
        let mut out = String::new();
        let mut chars = self.rest().char_indices().skip(1);
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    self.at += at + 1;
                    return Ok(out);
                }
                '\\' => match chars.next() {
                    Some((_, 'n')) => out.push('\n'),
                    Some((_, 'r')) => out.push('\r'),
                    Some((_, c @ ('"' | '\\'))) => out.push(c),
                    _ => return self.error("invalid escape sequence"),
                },
                c => out.push(c),
            }
        }
        self.error("text not closed with '\"'")
    }

    fn number(&mut self) -> Result<Expr, TemplateError> {
        let bytes = self.rest().as_bytes();
        let digits = |from: usize| {
            from + bytes[from..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count()
        };
        let mut end = digits(0);
        let mut whole = true;
        if bytes.get(end) == Some(&b'.') {
            end = digits(end + 1);
            whole = false;
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
            let after = end + 1 + sign;
            if bytes.get(after).is_some_and(u8::is_ascii_digit) {
                end = digits(after);
                whole = false;
            }
        }
        let text = &self.rest()[..end];
        let value = if whole {
            text.parse().map(Value::Int).ok()
        } else {
            text.parse().map(Value::Float).ok()
        };
        let Some(value) = value else {
            return self.error(format!("'{text}' is not a number"));
        };
        self.at += end;
        Ok(self.make(Kind::Literal(value)))
    }
}

/// A template read once, to be filled in often.
#[derive(Debug, Clone)]
pub struct Template(Vec<Node>);

impl Template {
    /// Reads a template.
    ///
    /// # Errors
    ///
    /// A [`TemplateError`] for text that is not of the language.
    pub fn parse(text: &str) -> Result<Self, TemplateError> {
        let mut parser = Parser {
            text,
            at: 0,
            depth: 0,
        };
        let nodes = parser.text_block()?;
        if !parser.rest().is_empty() {
            return parser.error("'elsif', 'else' or 'endif' without 'if'");
        }
        Ok(Self(nodes))
    }
}

/// What a template is filled in with.
pub struct Context<'a> {
    /// The settings and the variables of the print, by name.
    pub lookup: &'a dyn Fn(&str) -> Option<Variable>,
    /// The `global` variables, kept from one template of a print to the
    /// next.
    pub globals: &'a mut BTreeMap<String, Variable>,
    /// The extruder in use, whose entry `[name]` of a list gives.
    pub extruder: usize,
}

struct Run<'a, 'b> {
    context: &'b mut Context<'a>,
    locals: BTreeMap<String, Variable>,
    line: usize,
    random: u64,
}

impl Run<'_, '_> {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, TemplateError> {
        Err(TemplateError {
            line: self.line,
            message: message.into(),
        })
    }

    fn variable(&self, name: &str) -> Option<Variable> {
        (self.locals.get(name))
            .or_else(|| self.context.globals.get(name))
            .cloned()
            .or_else(|| (self.context.lookup)(name))
    }

    /// The entry `index` of a list, or of a single value the value.
    fn item(&self, name: &str, index: Option<i64>) -> Result<Item, TemplateError> {
        match (self.variable(name), index) {
            (None, _) => self.error(format!("unknown variable '{name}'")),
            (Some(Variable::Scalar(item)), _) => Ok(item),
            (Some(Variable::Vector(items)), None) => {
                // As Bambu Studio: a list of numbers without an index gives
                // the value of the extruder in use.
                let floats = items.iter().all(|i| matches!(i.value, Value::Float(_)));
                match items.get(self.context.extruder).or_else(|| items.first()) {
                    Some(item) if floats => Ok(item.clone()),
                    _ => self.error(format!("'{name}' is a list and needs an index")),
                }
            }
            (Some(Variable::Vector(items)), Some(index)) => {
                // As Orca and Bambu Studio: out of range takes the first.
                let index = usize::try_from(index).unwrap_or(0);
                match items.get(index).or_else(|| items.first()) {
                    Some(item) => Ok(item.clone()),
                    None => self.error(format!("'{name}' is an empty list")),
                }
            }
        }
    }

    fn whole(&mut self, expr: &Expr) -> Result<i64, TemplateError> {
        match self.value(expr)? {
            Value::Int(i) => Ok(i),
            Value::Float(x) => Ok(x as i64),
            other => self.error(format!("'{other}' is not a number")),
        }
    }

    fn truth(&mut self, expr: &Expr) -> Result<bool, TemplateError> {
        match self.value(expr)? {
            Value::Bool(b) => Ok(b),
            other => self.error(format!("'{other}' is not true or false")),
        }
    }

    fn number(&self, value: &Value) -> Result<f64, TemplateError> {
        match value {
            Value::Int(i) => Ok(*i as f64),
            Value::Float(x) => Ok(*x),
            other => self.error(format!("'{other}' is not a number")),
        }
    }

    fn matches(&self, text: &str, pattern: &str) -> Result<bool, TemplateError> {
        // The whole text has to match.
        match regex_lite::Regex::new(&format!("^(?:{pattern})$")) {
            Ok(regex) => Ok(regex.is_match(text)),
            Err(error) => self.error(format!("invalid regular expression: {error}")),
        }
    }

    fn value(&mut self, expr: &Expr) -> Result<Value, TemplateError> {
        self.line = expr.line;
        match &*expr.kind {
            Kind::Literal(value) => Ok(value.clone()),
            Kind::Variable(name, index) => {
                let index = match index {
                    Some(index) => Some(self.whole(index)?),
                    None => None,
                };
                match self.item(name, index)?.value {
                    Value::Nil => self.error(format!("'{name}' is not set")),
                    value => Ok(value),
                }
            }
            Kind::Not(inner) => Ok(Value::Bool(!self.truth(inner)?)),
            Kind::Minus(inner) => match self.value(inner)? {
                Value::Int(i) => Ok(Value::Int(i.saturating_neg())),
                Value::Float(x) => Ok(Value::Float(-x)),
                other => self.error(format!("'{other}' is not a number")),
            },
            Kind::Ternary(condition, yes, no) => {
                if self.truth(condition)? {
                    self.value(yes)
                } else {
                    self.value(no)
                }
            }
            // The right side only where it decides, as Orca skips it.
            Kind::Binary("and", a, b) => Ok(Value::Bool(self.truth(a)? && self.truth(b)?)),
            Kind::Binary("or", a, b) => Ok(Value::Bool(self.truth(a)? || self.truth(b)?)),
            Kind::Binary(operator, a, b) => {
                let a = self.value(a)?;
                let b = self.value(b)?;
                self.line = expr.line;
                self.operate(operator, &a, &b)
            }
            Kind::Matches(subject, pattern, negate) => {
                let text = self.value(subject)?.to_string();
                Ok(Value::Bool(self.matches(&text, pattern)? != *negate))
            }
            Kind::OneOf(subject, patterns) => {
                let subject = self.value(subject)?;
                for pattern in patterns {
                    let found = match pattern {
                        Pattern::Regex(pattern) => self.matches(&subject.to_string(), pattern)?,
                        Pattern::Value(expr) => match &*expr.kind {
                            Kind::Call(name, inner) if name == "~" => {
                                let pattern = self.value(&inner[0])?.to_string();
                                self.matches(&subject.to_string(), &pattern)?
                            }
                            _ => {
                                let value = self.value(expr)?;
                                self.operate("==", &subject, &value)? == Value::Bool(true)
                            }
                        },
                    };
                    if found {
                        return Ok(Value::Bool(true));
                    }
                }
                Ok(Value::Bool(false))
            }
            Kind::About(what, name, index) => {
                let index = match index {
                    Some(index) => Some(self.whole(index)?),
                    None => None,
                };
                if what == "is_nil" {
                    return Ok(Value::Bool(self.item(name, index)?.value == Value::Nil));
                }
                match self.variable(name) {
                    Some(Variable::Vector(items)) if what == "empty" => {
                        Ok(Value::Bool(items.is_empty()))
                    }
                    Some(Variable::Vector(items)) => {
                        Ok(Value::Int(i64::try_from(items.len()).unwrap_or(i64::MAX)))
                    }
                    _ => self.error(format!("'{name}' is not a list")),
                }
            }
            Kind::Call(name, arguments) => {
                let values = arguments
                    .iter()
                    .map(|argument| self.value(argument))
                    .collect::<Result<Vec<_>, _>>()?;
                self.line = expr.line;
                self.call(name, &values)
            }
        }
    }

    fn operate(&self, operator: &str, a: &Value, b: &Value) -> Result<Value, TemplateError> {
        use Value::{Bool, Float, Int, Str};
        if operator == "+" && (matches!(a, Str(_)) || matches!(b, Str(_))) {
            return Ok(Str(format!("{a}{b}")));
        }
        if matches!(operator, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            let order = match (a, b) {
                (Int(a), Int(b)) => a.cmp(b),
                (Int(_) | Float(_), Int(_) | Float(_)) => {
                    let (a, b) = (self.number(a)?, self.number(b)?);
                    if (a - b).abs() < 1e-8 && matches!(operator, "==" | "!=") {
                        std::cmp::Ordering::Equal
                    } else {
                        a.total_cmp(&b)
                    }
                }
                (Bool(a), Bool(b)) if matches!(operator, "==" | "!=") => a.cmp(b),
                (Str(_), _) | (_, Str(_)) => a.to_string().cmp(&b.to_string()),
                _ => return self.error(format!("cannot compare '{a}' and '{b}'")),
            };
            return Ok(Bool(match operator {
                "==" => order.is_eq(),
                "!=" => order.is_ne(),
                "<" => order.is_lt(),
                ">" => order.is_gt(),
                "<=" => order.is_le(),
                _ => order.is_ge(),
            }));
        }
        if let (Int(a), Int(b)) = (a, b) {
            let result = match operator {
                "+" => a.checked_add(*b),
                "-" => a.checked_sub(*b),
                "*" => a.checked_mul(*b),
                "/" => a.checked_div(*b),
                _ => a.checked_rem(*b),
            };
            return match result {
                Some(value) => Ok(Int(value)),
                None => self.error("division by zero or number too large"),
            };
        }
        let (a, b) = (self.number(a)?, self.number(b)?);
        if matches!(operator, "/" | "%") && b == 0.0 {
            return self.error("division by zero");
        }
        Ok(Float(match operator {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "/" => a / b,
            _ => a % b,
        }))
    }

    fn call(&mut self, name: &str, values: &[Value]) -> Result<Value, TemplateError> {
        use Value::{Float, Int, Str};
        match (name, values) {
            ("min" | "max", [a, b]) => {
                let smaller = name == "min";
                if let (Int(a), Int(b)) = (a, b) {
                    return Ok(Int(if smaller { *a.min(b) } else { *a.max(b) }));
                }
                let (a, b) = (self.number(a)?, self.number(b)?);
                Ok(Float(if smaller { a.min(b) } else { a.max(b) }))
            }
            // ponytail: the same numbers on every run, so the same input
            // gives the same file; Orca seeds from the clock.
            ("random", [a, b]) => {
                self.random = (self.random.wrapping_mul(6_364_136_223_846_793_005)).wrapping_add(1);
                let unit = (self.random >> 11) as f64 / (1_u64 << 53) as f64;
                if let (Int(a), Int(b)) = (a, b) {
                    let span = (b.saturating_sub(*a).max(0) + 1) as f64;
                    return Ok(Int(a + (unit * span) as i64));
                }
                let (a, b) = (self.number(a)?, self.number(b)?);
                Ok(Float(a + unit * (b - a)))
            }
            ("digits" | "zdigits", [x, Int(width), rest @ ..]) => {
                let x = self.number(x)?;
                let width = usize::try_from((*width).clamp(0, 64)).unwrap_or(0);
                let zero = name == "zdigits";
                Ok(Str(match rest {
                    [] if zero => format!("{:0width$}", x.round() as i64),
                    [] => format!("{:width$}", x.round() as i64),
                    [Int(decimals)] => {
                        let decimals = usize::try_from((*decimals).clamp(0, 64)).unwrap_or(0);
                        if zero {
                            format!("{x:0width$.decimals$}")
                        } else {
                            format!("{x:width$.decimals$}")
                        }
                    }
                    _ => return self.error("digits: the third argument is a whole number"),
                }))
            }
            ("int" | "round" | "floor" | "ceil", [x]) => match x {
                Int(i) => Ok(Int(*i)),
                Float(x) => Ok(Int(match name {
                    "int" => x.trunc(),
                    "round" => x.round(),
                    "floor" => x.floor(),
                    _ => x.ceil(),
                } as i64)),
                other => self.error(format!("'{other}' is not a number")),
            },
            ("interpolate_table", [x, points @ ..]) => {
                let x = self.number(x)?;
                let points = points
                    .iter()
                    .map(|value| self.number(value))
                    .collect::<Result<Vec<_>, _>>()?;
                let (pairs, _) = points.as_chunks::<2>();
                for pair in pairs.windows(2) {
                    let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
                    if x0 > x1 {
                        return self.error("the table's x values must rise");
                    }
                    if x >= x0 && x <= x1 {
                        let t = if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.5 };
                        return Ok(Float(y0 + t * (y1 - y0)));
                    }
                }
                self.error(format!("{x} is outside the table"))
            }
            ("regex_replace", [text, Str(pattern), with]) => {
                match regex_lite::Regex::new(pattern) {
                    Ok(regex) => Ok(Str(regex
                        .replace_all(&text.to_string(), with.to_string().as_str())
                        .into_owned())),
                    Err(error) => self.error(format!("invalid regular expression: {error}")),
                }
            }
            _ => self.error(format!("wrong arguments for '{name}'")),
        }
    }

    fn nodes(&mut self, nodes: &[Node], out: &mut String) -> Result<(), TemplateError> {
        for node in nodes {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Legacy(line, name, index) => {
                    self.line = *line;
                    let text = self.legacy(name, index.as_deref())?;
                    out.push_str(&text);
                }
                // A setting written by its name alone reads as it is set.
                Node::Print(expr) => match &*expr.kind {
                    Kind::Variable(name, index) => {
                        self.line = expr.line;
                        let index = match index {
                            Some(index) => Some(self.whole(index)?),
                            None => None,
                        };
                        match self.item(name, index)? {
                            Item {
                                value: Value::Nil, ..
                            } => return self.error(format!("'{name}' is not set")),
                            Item {
                                value: Value::Float(x),
                                ..
                            } => out.push_str(&general(x)),
                            Item { value, .. } => out.push_str(&value.to_string()),
                        }
                    }
                    _ => {
                        let value = self.value(expr)?;
                        out.push_str(&value.to_string());
                    }
                },
                Node::Set {
                    declare,
                    global,
                    name,
                    index,
                    value,
                } => self.set(*declare, *global, name, index.as_deref(), value)?,
                Node::If(branches, otherwise) => {
                    let mut taken = false;
                    for (condition, body) in branches {
                        if self.truth(condition)? {
                            self.nodes(body, out)?;
                            taken = true;
                            break;
                        }
                    }
                    if !taken {
                        self.nodes(otherwise, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// `[name]`, `[name_2]` or `[name[index]]`.
    fn legacy(&self, name: &str, index: Option<&str>) -> Result<String, TemplateError> {
        let extruder = i64::try_from(self.context.extruder).unwrap_or(0);
        let item = if let Some(index) = index {
            let at = match self.item(index, Some(extruder))?.value {
                Value::Int(i) if i >= 0 => i,
                _ => return self.error(format!("'{index}' is not an index")),
            };
            let name = if self.variable(name).is_some() {
                name
            } else {
                name.trim_end_matches('_')
            };
            self.item(name, Some(at))?
        } else if self.variable(name).is_some() {
            self.item(name, Some(extruder))?
        } else {
            match (name.rsplit_once('_')).and_then(|(base, at)| Some((base, at.parse().ok()?))) {
                Some((base, at)) => self.item(base, Some(at))?,
                None => return self.error(format!("unknown variable '{name}'")),
            }
        };
        if item.value == Value::Nil {
            return self.error(format!("'{name}' is not set"));
        }
        Ok(item.text)
    }

    fn set(
        &mut self,
        declare: bool,
        global: bool,
        name: &str,
        index: Option<&Expr>,
        value: &Init,
    ) -> Result<(), TemplateError> {
        let new = match value {
            Init::One(expr) => match &*expr.kind {
                // A list copied as it is.
                Kind::Variable(source, None)
                    if matches!(self.variable(source), Some(Variable::Vector(_))) =>
                {
                    match self.variable(source) {
                        Some(list) => list,
                        None => return self.error(format!("unknown variable '{source}'")),
                    }
                }
                _ => Variable::scalar(self.value(expr)?),
            },
            Init::List(list) => Variable::vector(
                list.iter()
                    .map(|expr| self.value(expr))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Init::Repeat(count, expr) => {
                let count = usize::try_from(self.whole(count)?.clamp(0, 1024)).unwrap_or(0);
                Variable::vector(vec![self.value(expr)?; count])
            }
        };
        if declare {
            if global {
                self.context.globals.insert(name.to_owned(), new);
            } else {
                self.locals.insert(name.to_owned(), new);
            }
            return Ok(());
        }
        let new = match index {
            None => new,
            Some(index) => {
                let at = usize::try_from(self.whole(index)?).unwrap_or(usize::MAX);
                let (Some(Variable::Vector(mut items)), Variable::Scalar(item)) =
                    (self.variable(name), new)
                else {
                    return self.error(format!("'{name}' is not a list"));
                };
                let Some(slot) = items.get_mut(at) else {
                    return self.error(format!("'{name}' has no entry {at}"));
                };
                *slot = item;
                Variable::Vector(items)
            }
        };
        if let Some(slot) = self.context.globals.get_mut(name) {
            *slot = new;
        } else if self.variable(name).is_some() {
            // A variable of the print, such as `position`: the template
            // keeps its own copy, the print does not read it back.
            self.locals.insert(name.to_owned(), new);
        } else {
            return self.error(format!("unknown variable '{name}'"));
        }
        Ok(())
    }
}

impl Template {
    /// The template with everything in braces and brackets filled in.
    ///
    /// # Errors
    ///
    /// A [`TemplateError`] for an unknown name or a value that does not fit.
    pub fn expand(&self, context: &mut Context) -> Result<String, TemplateError> {
        let mut run = Run {
            context,
            locals: BTreeMap::new(),
            line: 1,
            random: 0x5045_4147,
        };
        let mut out = String::new();
        run.nodes(&self.0, &mut out)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn fill(template: &str) -> Result<String, TemplateError> {
        let lookup = |name: &str| {
            Some(match name {
                "temp" => Variable::vector([Value::Int(220), Value::Int(240)]),
                "layer_z" => Variable::scalar(Value::Float(0.2)),
                "extruder" => Variable::scalar(Value::Int(1)),
                "kind" => Variable::scalar(Value::Str("PLA-CF".to_owned())),
                "none" => Variable::scalar(Value::Nil),
                _ => return None,
            })
        };
        let mut globals = BTreeMap::new();
        Template::parse(template)?.expand(&mut Context {
            lookup: &lookup,
            globals: &mut globals,
            extruder: 0,
        })
    }

    #[test]
    fn values_and_arithmetic() {
        for (template, filled) in [
            ("M104 S[temp]", "M104 S220"),
            ("M104 S[temp_1]", "M104 S240"),
            ("[temp[extruder]]", "240"),
            ("{temp[extruder] - 20}", "220"),
            ("{temp[7]}", "220"),
            ("{7 / 2} {7.0 / 2} {7 % 3}", "3 3.5 1"),
            ("{layer_z + 0.4}", "0.6"),
            ("{1.0 / 3}", "0.333333"),
            ("{2.5 * 4}", "10"),
            ("{min(layer_z, 1)} {max(3, 4)}", "0.2 4"),
            (
                "{int(3.9)} {round(3.5)} {floor(-1.5)} {ceil(1.2)}",
                "3 4 -2 2",
            ),
            ("{digits(3.14159, 6, 2)}|{zdigits(7, 3)}", "  3.14|007"),
            ("{\"T\" + extruder}", "T1"),
            ("{layer_z > 0.1 ? 1 : 2}", "1"),
            ("{interpolate_table(5, (0, 0), (10, 100))}", "50"),
            ("{is_nil(none)} {size(temp)} {empty(temp)}", "true 2 false"),
        ] {
            assert_eq!(fill(template).unwrap(), filled, "{template}");
        }
    }

    #[test]
    fn conditions_in_both_forms() {
        let text = "a\n{if layer_z > 1}\nhigh\n{elsif kind =~ /PLA.*/}\npla [temp]\n{else}\nother\n{endif}\nz";
        assert_eq!(fill(text).unwrap(), "a\n\npla 220\n\nz");
        assert_eq!(fill("{if false then 1 else 2 endif}").unwrap(), "2");
        assert_eq!(fill("{if kind == \"PLA\"}x{endif}").unwrap(), "");
        assert_eq!(
            fill("{if one_of(kind, \"ABS\", /PLA.*/) and !false}y{endif}").unwrap(),
            "y"
        );
        // A branch not taken is not evaluated.
        assert_eq!(fill("{if false}{unknown}{endif}").unwrap(), "");
    }

    #[test]
    fn variables() {
        let text = "{local a = 2; local v = (1, 2, 3)}{v[1] = a * 10}{v[1]} {a = a + 1; a}";
        assert_eq!(fill(text).unwrap(), "20 3");
        assert_eq!(fill("{global g = repeat(3, 1); size(g)}").unwrap(), "3");
    }

    #[test]
    fn mistakes_are_named() {
        for template in [
            "{unknown}",
            "{if}",
            "{if true}",
            "{1 +}",
            "{temp}",
            "{1/0}",
            "{none}",
        ] {
            assert!(fill(template).is_err(), "{template}");
        }
        assert_eq!(fill("a\nb {missing}").unwrap_err().line, 2);
    }
}
