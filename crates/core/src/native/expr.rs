//! Bounded, typed parameter expressions. No code execution, I/O or unbounded
//! expansion: a document may only reference its own declared parameters.
//!
//! Values are unit-aware: lengths resolve to millimetres and angles to radians
//! internally, and plans emit millimetres and degrees. Lists (for example
//! `range(0, 180, 30deg)`) are bounded, homogeneous in dimension and never
//! empty; a single-value slot rejects a list, and non-finite results, mixed
//! dimensions, empty arrays and division by zero are rejected everywhere.
use crate::{Error, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_EXPRESSION_BYTES: usize = 1024;
pub const MAX_PARAMETERS: usize = 256;
pub const MAX_EVAL_DEPTH: usize = 64;
pub const MAX_EVAL_STEPS: usize = 4096;
/// Upper bound on a list produced by `range`, `repeat` or a literal list.
pub const MAX_LIST_LEN: usize = 256;
/// Upper bound on an integer count accepted by `count` and `repeat`.
pub const MAX_COUNT: f64 = 4096.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dim {
    Length,
    Angle,
    Scalar,
}

impl Dim {
    pub fn from_unit(unit: &str) -> Option<(Self, f64)> {
        // (dimension, multiplication factor to the internal base unit)
        match unit.trim().to_ascii_lowercase().as_str() {
            "mm" | "millimetre" | "millimeter" => Some((Self::Length, 1.0)),
            "cm" => Some((Self::Length, 10.0)),
            "m" => Some((Self::Length, 1000.0)),
            "in" | "inch" => Some((Self::Length, 25.4)),
            "deg" | "degree" => Some((Self::Angle, std::f64::consts::PI / 180.0)),
            "rad" | "radian" => Some((Self::Angle, 1.0)),
            "scalar" | "unitless" | "" => Some((Self::Scalar, 1.0)),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::Angle => "angle",
            Self::Scalar => "scalar",
        }
    }
    /// Unit used by the worker plan: millimetres and degrees.
    pub fn plan_value(self, base: f64) -> f64 {
        match self {
            Self::Angle => base.to_degrees(),
            _ => base,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typed {
    pub value: f64,
    pub dim: Dim,
}

impl Typed {
    pub fn new(value: f64, dim: Dim) -> Result<Self> {
        if !value.is_finite() {
            return Err(invalid("Expression produced a non-finite value"));
        }
        Ok(Self { value, dim })
    }
    fn expect(self, dim: Dim, context: &str) -> Result<Self> {
        if self.dim == dim {
            Ok(self)
        } else {
            Err(Error::domain(
                "INVALID_EXPRESSION",
                format!(
                    "{context}: expected {}, found {}",
                    dim.label(),
                    self.dim.label()
                ),
            ))
        }
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::domain("INVALID_EXPRESSION", message)
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Number(f64),
    /// A number written with a unit suffix, e.g. `10mm` or `45deg`.
    Quantity(f64, Dim),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
}

fn tokenize(text: &str) -> Result<Vec<Token>> {
    if text.len() > MAX_EXPRESSION_BYTES {
        return Err(invalid(format!(
            "Expression exceeds {MAX_EXPRESSION_BYTES} bytes"
        )));
    }
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        match byte {
            b'+' => tokens.push(Token::Plus),
            b'-' => tokens.push(Token::Minus),
            b'*' => tokens.push(Token::Star),
            b'/' => tokens.push(Token::Slash),
            b'^' => tokens.push(Token::Caret),
            b'(' => tokens.push(Token::LParen),
            b')' => tokens.push(Token::RParen),
            b'[' => tokens.push(Token::LBracket),
            b']' => tokens.push(Token::RBracket),
            b',' => tokens.push(Token::Comma),
            b'0'..=b'9' | b'.' => {
                let start = index;
                let mut seen_exp = false;
                index += 1;
                while index < bytes.len() {
                    match bytes[index] {
                        b'0'..=b'9' | b'.' => index += 1,
                        b'e' | b'E' if !seen_exp => {
                            seen_exp = true;
                            index += 1;
                            if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
                                index += 1;
                            }
                        }
                        _ => break,
                    }
                }
                let number: f64 = text[start..index]
                    .parse()
                    .map_err(|_| invalid(format!("Invalid number `{}`", &text[start..index])))?;
                if !number.is_finite() {
                    return Err(invalid("Numbers must be finite"));
                }
                // A unit suffix directly after the number, e.g. 10mm or 45deg.
                let suffix_start = index;
                while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
                    index += 1;
                }
                if index > suffix_start {
                    let suffix = &text[suffix_start..index];
                    let (dim, factor) = Dim::from_unit(suffix)
                        .ok_or_else(|| invalid(format!("Unknown unit suffix `{suffix}`")))?;
                    let value = number * factor;
                    Typed::new(value, dim)?;
                    tokens.push(Token::Quantity(value, dim));
                } else {
                    tokens.push(Token::Number(number));
                }
                continue;
            }
            _ if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric()
                        || bytes[index] == b'_'
                        || bytes[index] == b'.')
                {
                    index += 1;
                }
                tokens.push(Token::Ident(text[start..index].to_owned()));
                continue;
            }
            _ => {
                return Err(invalid(format!(
                    "Unexpected character `{}` in expression",
                    char::from(byte)
                )));
            }
        }
        index += 1;
    }
    if tokens.len() > 4096 {
        return Err(invalid("Expression is too complex"));
    }
    Ok(tokens)
}

pub struct Scope<'a> {
    pub values: &'a BTreeMap<String, Typed>,
}

/// Intermediate expression value: a scalar with a dimension, or a bounded
/// homogeneous list.
#[derive(Clone, Debug, PartialEq)]
enum Ev {
    Scalar(Typed),
    List(Vec<Typed>),
}

impl Ev {
    fn scalar(self, context: &str) -> Result<Typed> {
        match self {
            Self::Scalar(typed) => Ok(typed),
            Self::List(_) => Err(invalid(format!("{context} needs a single value, not a list"))),
        }
    }
    fn list(self, context: &str) -> Result<Vec<Typed>> {
        match self {
            Self::List(items) => Ok(items),
            Self::Scalar(_) => Err(invalid(format!("{context} needs a list"))),
        }
    }
}

fn list_value(items: Vec<Typed>, context: &str) -> Result<Ev> {
    list_checked(items, context).map(Ev::List)
}

fn list_checked(items: Vec<Typed>, context: &str) -> Result<Vec<Typed>> {
    if items.is_empty() {
        return Err(invalid(format!("{context} produced an empty list")));
    }
    if items.len() > MAX_LIST_LEN {
        return Err(invalid(format!(
            "{context} exceeds {MAX_LIST_LEN} values"
        )));
    }
    let dim = items[0].dim;
    for item in &items {
        if item.dim != dim {
            return Err(invalid(format!(
                "{context} mixes {} and {} values",
                dim.label(),
                item.dim.label()
            )));
        }
    }
    Ok(items)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    scope: Scope<'a>,
    steps: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }
    fn take(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        self.at += 1;
        token
    }
    fn step(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps > MAX_EVAL_STEPS {
            return Err(invalid("Expression exceeds the evaluation step budget"));
        }
        Ok(())
    }
    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            return Err(invalid(format!(
                "Expression nesting exceeds {MAX_EVAL_DEPTH}"
            )));
        }
        Ok(())
    }
    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
    fn parse_expression(&mut self) -> Result<Ev> {
        self.enter()?;
        let mut left = self.parse_term()?;
        loop {
            self.step()?;
            let sign = match self.peek() {
                Some(Token::Plus) => 1.0,
                Some(Token::Minus) => -1.0,
                _ => break,
            };
            self.take();
            let right = self.parse_term()?;
            left = match (left, right) {
                // `+` concatenates two lists of the same dimension.
                (Ev::List(a), Ev::List(b)) if sign > 0.0 => {
                    let mut items = a;
                    items.extend(b);
                    list_value(items, "list concatenation")?
                }
                (Ev::List(_), Ev::List(_)) => {
                    return Err(invalid("Cannot subtract one list from another"));
                }
                (left, right) => {
                    let left = left.scalar("Arithmetic")?;
                    let right = right.scalar("Arithmetic")?;
                    Ev::Scalar(add(left, right, sign)?)
                }
            };
        }
        self.leave();
        Ok(left)
    }
    fn parse_term(&mut self) -> Result<Ev> {
        self.enter()?;
        let mut left = self.parse_power()?;
        loop {
            self.step()?;
            let op = match self.peek() {
                Some(Token::Star) => "*",
                Some(Token::Slash) => "/",
                _ => break,
            };
            self.take();
            let right = self.parse_power()?;
            let a = left.scalar("Multiplication")?;
            let b = right.scalar("Multiplication")?;
            left = Ev::Scalar(if op == "*" {
                multiply(a, b)?
            } else {
                divide(a, b)?
            });
        }
        self.leave();
        Ok(left)
    }
    fn parse_power(&mut self) -> Result<Ev> {
        self.enter()?;
        let base = self.parse_unary()?;
        let result = if matches!(self.peek(), Some(Token::Caret)) {
            self.take();
            let exponent = self.parse_power()?;
            Ev::Scalar(power(base.scalar("Power")?, exponent.scalar("Power")?)?)
        } else {
            base
        };
        self.leave();
        Ok(result)
    }
    fn parse_unary(&mut self) -> Result<Ev> {
        self.step()?;
        match self.peek() {
            Some(Token::Minus) => {
                self.take();
                self.enter()?;
                let value = self.parse_unary()?;
                self.leave();
                match value {
                    Ev::Scalar(value) => Ok(Ev::Scalar(Typed::new(-value.value, value.dim)?)),
                    Ev::List(items) => Ok(Ev::List(
                        items
                            .into_iter()
                            .map(|item| Typed::new(-item.value, item.dim))
                            .collect::<Result<Vec<_>>>()?,
                    )),
                }
            }
            Some(Token::Plus) => {
                self.take();
                self.parse_unary()
            }
            _ => self.parse_atom(),
        }
    }
    fn parse_atom(&mut self) -> Result<Ev> {
        self.step()?;
        match self.take() {
            Some(Token::Number(value)) => Ok(Ev::Scalar(Typed::new(value, Dim::Scalar)?)),
            Some(Token::Quantity(value, dim)) => Ok(Ev::Scalar(Typed::new(value, dim)?)),
            Some(Token::LBracket) => {
                // A literal list, e.g. `[0, 90deg, 180deg]`.
                self.enter()?;
                let items = self.list_items(Token::RBracket)?;
                self.leave();
                list_value(items, "List literal")
            }
            Some(Token::LParen) => {
                self.enter()?;
                let value = self.parse_expression()?;
                self.leave();
                if !matches!(self.take(), Some(Token::RParen)) {
                    return Err(invalid("Expected `)`"));
                }
                Ok(value)
            }
            Some(Token::Ident(name)) => {
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.take();
                    return self.call(&name);
                }
                let value = self
                    .scope
                    .values
                    .get(&name)
                    .copied()
                    .ok_or_else(|| invalid(format!("Unknown parameter `{name}`")))?;
                Ok(Ev::Scalar(value))
            }
            Some(other) => Err(invalid(format!("Unexpected token {other:?}"))),
            None => Err(invalid("Unexpected end of expression")),
        }
    }
    fn list_items(&mut self, end: Token) -> Result<Vec<Typed>> {
        let mut items = Vec::new();
        if self.peek() == Some(&end) {
            self.take();
            return Ok(items);
        }
        loop {
            self.step()?;
            let item = self.parse_expression()?.scalar("List item")?;
            items.push(item);
            if items.len() > MAX_LIST_LEN {
                return Err(invalid(format!(
                    "List exceeds {MAX_LIST_LEN} values"
                )));
            }
            match self.take() {
                Some(Token::Comma) => continue,
                Some(token) if token == end => return Ok(items),
                _ => return Err(invalid("Expected `,` or `]` in list")),
            }
        }
    }
    fn args(&mut self) -> Result<Vec<Ev>> {
        let mut args = Vec::new();
        if matches!(self.peek(), Some(Token::RParen)) {
            self.take();
            return Ok(args);
        }
        loop {
            args.push(self.parse_expression()?);
            match self.take() {
                Some(Token::Comma) => continue,
                Some(Token::RParen) => return Ok(args),
                _ => return Err(invalid("Expected `,` or `)` in function call")),
            }
        }
    }
    fn call(&mut self, name: &str) -> Result<Ev> {
        let args = self.args()?;
        let arity = |count: usize| -> Result<()> {
            if args.len() != count {
                return Err(invalid(format!(
                    "{name} requires {count} argument{}",
                    if count == 1 { "" } else { "s" }
                )));
            }
            Ok(())
        };
        let scalar = |index: usize, context: &str| -> Result<Typed> {
            args.get(index)
                .cloned()
                .ok_or_else(|| invalid(format!("{context} is missing an argument")))?
                .scalar(context)
        };
        match name {
            "min" | "max" => {
                if args.is_empty() {
                    return Err(invalid(format!("{name} requires at least one argument")));
                }
                // `min(list)` reduces one list; `min(a, b, ...)` compares scalars.
                let items = if args.len() == 1 {
                    args[0].clone().list(name)?
                } else {
                    args.iter()
                        .cloned()
                        .map(|arg| arg.scalar(name))
                        .collect::<Result<Vec<_>>>()?
                };
                list_checked(items.clone(), name)?;
                let dim = items[0].dim;
                let mut value = items[0].value;
                for item in &items[1..] {
                    item.expect(dim, name)?;
                    value = if name == "min" {
                        value.min(item.value)
                    } else {
                        value.max(item.value)
                    };
                }
                Ok(Ev::Scalar(Typed::new(value, dim)?))
            }
            "sum" | "mean" => {
                arity(1)?;
                let items = list_checked(args[0].clone().list(name)?, name)?;
                let dim = items[0].dim;
                let total = items.iter().map(|item| item.value).sum::<f64>();
                let value = if name == "sum" {
                    total
                } else {
                    total / items.len() as f64
                };
                Ok(Ev::Scalar(Typed::new(value, dim)?))
            }
            "len" => {
                arity(1)?;
                let items = args[0].clone().list(name)?;
                Ok(Ev::Scalar(Typed::new(items.len() as f64, Dim::Scalar)?))
            }
            "reverse" => {
                arity(1)?;
                let mut items = args[0].clone().list(name)?;
                items.reverse();
                list_value(items, name)
            }
            "at" => {
                arity(2)?;
                let items = list_checked(args[0].clone().list(name)?, name)?;
                let index = args[1].clone().scalar(name)?;
                if index.dim != Dim::Scalar || index.value.fract() != 0.0 || index.value < 0.0 {
                    return Err(invalid("at needs a non-negative integer index"));
                }
                let index = index.value as usize;
                items
                    .get(index)
                    .copied()
                    .map(Ev::Scalar)
                    .ok_or_else(|| invalid("at index is outside the list"))
            }
            "range" => {
                if args.len() != 2 && args.len() != 3 {
                    return Err(invalid("range requires start, end and an optional step"));
                }
                let raw_start = scalar(0, "range")?;
                let raw_end = scalar(1, "range")?;
                let raw_step = if args.len() == 3 {
                    Some(scalar(2, "range")?)
                } else {
                    None
                };
                // A scalar bound next to a dimensioned bound is written in the
                // dimensioned argument's slot unit (degrees for angles).
                let dim = [Some(raw_start), Some(raw_end), raw_step]
                    .into_iter()
                    .flatten()
                    .find(|item| item.dim != Dim::Scalar)
                    .map(|item| item.dim);
                let coerce = |item: Typed| -> Result<Typed> {
                    match dim {
                        Some(dim) if item.dim == Dim::Scalar => {
                            Typed::new(item.value * slot_scale(dim), dim)
                        }
                        _ => Ok(item),
                    }
                };
                let start = coerce(raw_start)?;
                let end = coerce(raw_end)?.expect(start.dim, "range")?;
                let unit_step = dim.map(slot_scale).unwrap_or(1.0);
                let step = if let Some(raw) = raw_step {
                    coerce(raw)?.expect(start.dim, "range")?
                } else if end.value >= start.value {
                    Typed::new(unit_step, start.dim)?
                } else {
                    Typed::new(-unit_step, start.dim)?
                };
                if step.value == 0.0 {
                    return Err(invalid("range step must not be zero"));
                }
                if (end.value - start.value) / step.value <= 0.0 {
                    return Err(invalid("range needs an end beyond its start"));
                }
                let span = (end.value - start.value) / step.value;
                let count = span.ceil();
                if !count.is_finite() || count > MAX_LIST_LEN as f64 {
                    return Err(invalid(format!(
                        "range exceeds {MAX_LIST_LEN} values"
                    )));
                }
                let count = count as usize;
                let mut items = Vec::with_capacity(count);
                for index in 0..count {
                    items.push(Typed::new(
                        start.value + step.value * index as f64,
                        start.dim,
                    )?);
                }
                list_value(items, "range")
            }
            "repeat" => {
                arity(2)?;
                let count = scalar(0, "repeat")?;
                let value = scalar(1, "repeat")?;
                let count = bounded_count(count, "repeat")?;
                if count == 0 {
                    return Err(invalid("repeat needs a positive count"));
                }
                let items = vec![value; count];
                list_value(items, "repeat")
            }
            "count" => {
                arity(1)?;
                let count = match &args[0] {
                    Ev::List(items) => {
                        list_checked(items.clone(), "count")?;
                        items.len() as f64
                    }
                    Ev::Scalar(typed) => bounded_count(*typed, "count")? as f64,
                };
                Ok(Ev::Scalar(Typed::new(count, Dim::Scalar)?))
            }
            "abs" | "floor" | "ceil" | "round" | "sign" => {
                arity(1)?;
                let value = scalar(0, name)?;
                let out = match name {
                    "abs" => value.value.abs(),
                    "floor" => value.value.floor(),
                    "ceil" => value.value.ceil(),
                    "round" => value.value.round(),
                    _ => value.value.signum(),
                };
                Ok(Ev::Scalar(Typed::new(out, value.dim)?))
            }
            "sqrt" => {
                arity(1)?;
                let value = scalar(0, "sqrt")?;
                if value.value < 0.0 {
                    return Err(invalid("sqrt of a negative number"));
                }
                Ok(Ev::Scalar(Typed::new(value.value.sqrt(), Dim::Scalar)?))
            }
            "hypot" => {
                arity(2)?;
                let a = scalar(0, "hypot")?;
                let b = scalar(1, "hypot")?.expect(a.dim, "hypot")?;
                Ok(Ev::Scalar(Typed::new(a.value.hypot(b.value), a.dim)?))
            }
            "clamp" => {
                arity(3)?;
                let value = scalar(0, "clamp")?;
                let low = scalar(1, "clamp")?.expect(value.dim, "clamp")?;
                let high = scalar(2, "clamp")?.expect(value.dim, "clamp")?;
                if low.value > high.value {
                    return Err(invalid("clamp minimum exceeds maximum"));
                }
                Ok(Ev::Scalar(Typed::new(
                    value.value.clamp(low.value, high.value),
                    value.dim,
                )?))
            }
            "lerp" => {
                arity(3)?;
                let a = scalar(0, "lerp")?;
                let b = scalar(1, "lerp")?.expect(a.dim, "lerp")?;
                let t = scalar(2, "lerp")?.expect(Dim::Scalar, "lerp")?;
                Ok(Ev::Scalar(Typed::new(
                    a.value + (b.value - a.value) * t.value,
                    a.dim,
                )?))
            }
            "mod" => {
                arity(2)?;
                let a = scalar(0, "mod")?;
                let b = scalar(1, "mod")?.expect(a.dim, "mod")?;
                if b.value == 0.0 {
                    return Err(invalid("Division by zero"));
                }
                Ok(Ev::Scalar(Typed::new(
                    a.value - b.value * (a.value / b.value).floor(),
                    a.dim,
                )?))
            }
            "sin" | "cos" | "tan" => {
                arity(1)?;
                // Angles are explicit: the argument is an angle value (`30deg`).
                let value = scalar(0, name)?.expect(Dim::Angle, name)?;
                let out = match name {
                    "sin" => value.value.sin(),
                    "cos" => value.value.cos(),
                    _ => value.value.tan(),
                };
                Ok(Ev::Scalar(Typed::new(out, Dim::Scalar)?))
            }
            "asin" | "acos" | "atan" => {
                arity(1)?;
                let value = scalar(0, name)?.expect(Dim::Scalar, name)?;
                let out = match name {
                    "asin" => value.value.asin(),
                    "acos" => value.value.acos(),
                    _ => value.value.atan(),
                };
                Ok(Ev::Scalar(Typed::new(out, Dim::Angle)?))
            }
            "atan2" => {
                arity(2)?;
                // Both arguments share one dimension: scalar ratios or lengths.
                let y = scalar(0, "atan2")?;
                let x = scalar(1, "atan2")?.expect(y.dim, "atan2")?;
                Ok(Ev::Scalar(Typed::new(y.value.atan2(x.value), Dim::Angle)?))
            }
            "pi" => {
                arity(0)?;
                Ok(Ev::Scalar(Typed::new(std::f64::consts::PI, Dim::Scalar)?))
            }
            // Unit-aware constructors: explicit conversion into a dimension.
            "mm" | "cm" | "m" | "inch" => {
                arity(1)?;
                let value = scalar(0, name)?.expect(Dim::Scalar, name)?;
                let factor = match name {
                    "mm" => 1.0,
                    "cm" => 10.0,
                    "m" => 1000.0,
                    _ => 25.4,
                };
                Ok(Ev::Scalar(Typed::new(value.value * factor, Dim::Length)?))
            }
            "deg" | "rad" => {
                arity(1)?;
                let value = scalar(0, name)?.expect(Dim::Scalar, name)?;
                let factor = if name == "deg" {
                    std::f64::consts::PI / 180.0
                } else {
                    1.0
                };
                Ok(Ev::Scalar(Typed::new(value.value * factor, Dim::Angle)?))
            }
            // Unit-aware conversions out of a dimension.
            "in_degrees" => {
                arity(1)?;
                let value = scalar(0, "in_degrees")?.expect(Dim::Angle, "in_degrees")?;
                Ok(Ev::Scalar(Typed::new(value.value.to_degrees(), Dim::Scalar)?))
            }
            "in_radians" => {
                arity(1)?;
                let value = scalar(0, "in_radians")?.expect(Dim::Angle, "in_radians")?;
                Ok(Ev::Scalar(Typed::new(value.value, Dim::Scalar)?))
            }
            "in_mm" => {
                arity(1)?;
                let value = scalar(0, "in_mm")?.expect(Dim::Length, "in_mm")?;
                Ok(Ev::Scalar(Typed::new(value.value, Dim::Scalar)?))
            }
            other => Err(invalid(format!("Unknown function `{other}`"))),
        }
    }
}

/// Bounded integer count: finite, whole, non-negative and within `MAX_COUNT`.
fn bounded_count(value: Typed, context: &str) -> Result<usize> {
    if value.dim != Dim::Scalar {
        return Err(invalid(format!(
            "{context} needs a unitless count, found {}",
            value.dim.label()
        )));
    }
    if !value.value.is_finite() || value.value.fract() != 0.0 {
        return Err(invalid(format!("{context} needs a whole number")));
    }
    if value.value < 0.0 || value.value > MAX_COUNT {
        return Err(invalid(format!(
            "{context} must be between 0 and {MAX_COUNT}"
        )));
    }
    Ok(value.value as usize)
}

fn add(left: Typed, right: Typed, sign: f64) -> Result<Typed> {
    if left.dim != right.dim {
        return Err(Error::domain(
            "INVALID_EXPRESSION",
            format!(
                "Cannot combine {} and {}",
                left.dim.label(),
                right.dim.label()
            ),
        ));
    }
    Typed::new(left.value + sign * right.value, left.dim)
}

fn multiply(left: Typed, right: Typed) -> Result<Typed> {
    match (left.dim, right.dim) {
        (Dim::Scalar, dim) => Typed::new(left.value * right.value, dim),
        (dim, Dim::Scalar) => Typed::new(left.value * right.value, dim),
        _ => Err(invalid("Only a scalar can multiply a dimensioned value")),
    }
}

fn divide(left: Typed, right: Typed) -> Result<Typed> {
    if right.value == 0.0 {
        return Err(invalid("Division by zero"));
    }
    match (left.dim, right.dim) {
        (dim, Dim::Scalar) => Typed::new(left.value / right.value, dim),
        (a, b) if a == b => Typed::new(left.value / right.value, Dim::Scalar),
        _ => Err(invalid(
            "Cannot divide dimensioned values with different units",
        )),
    }
}

fn power(base: Typed, exponent: Typed) -> Result<Typed> {
    if exponent.dim != Dim::Scalar {
        return Err(invalid("Exponent must be dimensionless"));
    }
    if base.dim != Dim::Scalar {
        if exponent.value.fract() != 0.0 {
            return Err(invalid("Dimensioned powers need an integer exponent"));
        }
        if exponent.value.abs() > 8.0 {
            return Err(invalid("Exponent is outside the supported range"));
        }
    }
    Typed::new(base.value.powf(exponent.value), base.dim)
}

/// Evaluate one expression in the scope of already-resolved parameters. A
/// list-valued expression is rejected here; use [`evaluate_list`] instead.
pub fn evaluate(
    text: &str,
    expected: Option<Dim>,
    values: &BTreeMap<String, Typed>,
) -> Result<Typed> {
    let tokens = tokenize(text)?;
    let mut parser = Parser {
        tokens,
        at: 0,
        scope: Scope { values },
        steps: 0,
        depth: 0,
    };
    let result = parser.parse_expression()?.scalar("Expression")?;
    if parser.at != parser.tokens.len() {
        return Err(invalid(format!(
            "Unexpected trailing token {:?}",
            parser.tokens.get(parser.at)
        )));
    }
    // A scalar expression in a dimensioned slot is written in that slot's
    // default unit (mm for lengths, degrees for angles); arithmetic between
    // dimensioned operands still follows their declared dimensions.
    if let Some(expected) = expected
        && expected != Dim::Scalar
        && result.dim == Dim::Scalar
    {
        return Typed::new(result.value * slot_scale(expected), expected);
    }
    Ok(result)
}

/// Default public unit of a dimension converted to the internal base unit.
fn slot_scale(dim: Dim) -> f64 {
    match dim {
        Dim::Angle => std::f64::consts::PI / 180.0,
        Dim::Length | Dim::Scalar => 1.0,
    }
}

/// Evaluate one list-valued expression, for example `range(0, 180, 30deg)` or
/// `[0, 90deg, 180deg]`. Empty lists, mixed dimensions, non-finite values and
/// lists longer than `MAX_LIST_LEN` are rejected. When `expected` is given,
/// scalar items are taken in that slot's unit and dimensioned items must match.
pub fn evaluate_list(
    text: &str,
    expected: Option<Dim>,
    values: &BTreeMap<String, Typed>,
) -> Result<Vec<Typed>> {
    let tokens = tokenize(text)?;
    let mut parser = Parser {
        tokens,
        at: 0,
        scope: Scope { values },
        steps: 0,
        depth: 0,
    };
    let items = parser.parse_expression()?.list("Expression")?;
    if parser.at != parser.tokens.len() {
        return Err(invalid(format!(
            "Unexpected trailing token {:?}",
            parser.tokens.get(parser.at)
        )));
    }
    let mut checked = list_checked(items, "Expression")?;
    if let Some(expected) = expected {
        if checked[0].dim == Dim::Scalar {
            let factor = slot_scale(expected);
            checked = checked
                .into_iter()
                .map(|item| Typed::new(item.value * factor, expected))
                .collect::<Result<Vec<_>>>()?;
        } else if checked[0].dim != expected {
            return Err(invalid(format!(
                "List is {} but the slot needs {}",
                checked[0].dim.label(),
                expected.label()
            )));
        }
    }
    Ok(checked)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ExprValue {
    Number(f64),
    Text(String),
}

impl ExprValue {
    pub fn text(&self) -> String {
        match self {
            Self::Number(value) => {
                if value.fract() == 0.0 && value.abs() < 1e15 {
                    format!("{value:.0}")
                } else {
                    value.to_string()
                }
            }
            Self::Text(text) => text.clone(),
        }
    }
    /// Identifier tokens that name parameters: function-call names (an
    /// identifier directly followed by `(`) and unit literals are not
    /// references.
    pub fn references(&self) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        if let Self::Text(text) = self
            && let Ok(tokens) = tokenize(text)
        {
            for (index, token) in tokens.iter().enumerate() {
                if let Token::Ident(name) = token
                    && !matches!(tokens.get(index + 1), Some(Token::LParen))
                    && !name.starts_with("__unit_")
                {
                    found.insert(name.clone());
                }
            }
        }
        found
    }
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Number(value) => value.is_finite(),
            Self::Text(_) => true,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<ExprValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<ExprValue>,
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}
fn default_unit() -> String {
    "mm".into()
}

impl Parameter {
    pub fn source(&self) -> Option<&ExprValue> {
        self.expression.as_ref().or(self.value.as_ref())
    }
    pub fn dim(&self) -> Result<(Dim, f64)> {
        Dim::from_unit(&self.unit).ok_or_else(|| {
            Error::domain(
                "INVALID_PARAMETER",
                format!("Unsupported parameter unit `{}`", self.unit),
            )
        })
    }
}

/// Resolve every parameter, detecting cycles with the full failing path.
pub fn resolve_parameters(
    parameters: &BTreeMap<String, Parameter>,
) -> Result<BTreeMap<String, Typed>> {
    if parameters.len() > MAX_PARAMETERS {
        return Err(Error::domain(
            "INVALID_PARAMETER",
            format!("A document may declare at most {MAX_PARAMETERS} parameters"),
        ));
    }
    let mut resolved: BTreeMap<String, Typed> = BTreeMap::new();
    let mut visiting: Vec<String> = Vec::new();
    let mut done: BTreeSet<String> = BTreeSet::new();
    for name in parameters.keys() {
        resolve_one(name, parameters, &mut resolved, &mut visiting, &mut done)?;
    }
    Ok(resolved)
}

fn resolve_one(
    name: &str,
    parameters: &BTreeMap<String, Parameter>,
    resolved: &mut BTreeMap<String, Typed>,
    visiting: &mut Vec<String>,
    done: &mut BTreeSet<String>,
) -> Result<()> {
    if done.contains(name) {
        return Ok(());
    }
    if let Some(index) = visiting.iter().position(|item| item == name) {
        let mut path = visiting[index..].to_vec();
        path.push(name.to_owned());
        return Err(Error::domain(
            "DEPENDENCY_CYCLE",
            format!("Parameter cycle: {}", path.join(" -> ")),
        )
        .with_details(json!({"path": path})));
    }
    let parameter = parameters
        .get(name)
        .ok_or_else(|| Error::domain("UNKNOWN_REFERENCE", format!("Unknown parameter `{name}`")))?;
    let (dim, factor) = parameter.dim()?;
    let source = parameter.source().ok_or_else(|| {
        Error::domain(
            "INVALID_PARAMETER",
            format!("Parameter `{name}` needs a value or expression"),
        )
    })?;
    visiting.push(name.to_owned());
    let mut refs = source.references();
    refs.remove(name);
    for dependency in &refs {
        if !parameters.contains_key(dependency) {
            return Err(Error::domain(
                "UNKNOWN_REFERENCE",
                format!("Parameter `{name}` references unknown `{dependency}`"),
            )
            .with_details(json!({"parameter":name,"dependency":dependency})));
        }
        resolve_one(dependency, parameters, resolved, visiting, done)?;
    }
    let scope: BTreeMap<String, Typed> = resolved.clone();
    let value = match source {
        ExprValue::Number(value) => {
            if !value.is_finite() {
                return Err(invalid(format!("Parameter `{name}` is not finite")));
            }
            Typed::new(value * factor, dim)?
        }
        ExprValue::Text(text) => {
            // A parameter expression is written in its declared unit unless it
            // carries explicit unit suffixes.
            let value = evaluate(text, Some(dim), &scope)?;
            if value.dim != dim {
                return Err(Error::domain(
                    "INVALID_PARAMETER",
                    format!(
                        "Parameter `{name}` declares {} but its expression is {}",
                        dim.label(),
                        value.dim.label()
                    ),
                ));
            }
            value
        }
    };
    if let Some(minimum) = parameter.minimum
        && value.value < minimum * factor - 1e-12
    {
        return Err(Error::domain(
            "PARAMETER_OUT_OF_RANGE",
            format!(
                "Parameter `{name}` is below its minimum {minimum} {}",
                parameter.unit
            ),
        )
        .with_details(json!({"parameter":name,"value":value.value / factor,"minimum":minimum})));
    }
    if let Some(maximum) = parameter.maximum
        && value.value > maximum * factor + 1e-12
    {
        return Err(Error::domain(
            "PARAMETER_OUT_OF_RANGE",
            format!(
                "Parameter `{name}` is above its maximum {maximum} {}",
                parameter.unit
            ),
        )
        .with_details(json!({"parameter":name,"value":value.value / factor,"maximum":maximum})));
    }
    visiting.pop();
    done.insert(name.to_owned());
    resolved.insert(name.to_owned(), value);
    Ok(())
}

pub fn json_number(value: f64) -> Value {
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(pairs: &[(&str, f64, Dim)]) -> BTreeMap<String, Typed> {
        pairs
            .iter()
            .map(|(name, value, dim)| (name.to_string(), Typed::new(*value, *dim).unwrap()))
            .collect()
    }

    fn parameter(expression: &str, unit: &str) -> Parameter {
        Parameter {
            value: None,
            expression: Some(ExprValue::Text(expression.into())),
            unit: unit.into(),
            minimum: None,
            maximum: None,
            description: None,
        }
    }

    #[test]
    fn evaluates_units_and_parameters() {
        let values = scope(&[("width", 100.0, Dim::Length)]);
        let value = evaluate("width / 2 + 10mm", Some(Dim::Length), &values).unwrap();
        assert!((value.value - 60.0).abs() < 1e-9);
        let inch = evaluate("2in", Some(Dim::Length), &BTreeMap::new()).unwrap();
        assert!((inch.value - 50.8).abs() < 1e-9);
        let angle = evaluate("90deg", Some(Dim::Angle), &BTreeMap::new()).unwrap();
        assert!((angle.value - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        // Unit constructors and conversions agree with suffixes.
        assert!((evaluate("mm(2) + cm(1)", Some(Dim::Length), &BTreeMap::new()).unwrap().value - 12.0).abs() < 1e-9);
        assert!((evaluate("inch(1)", Some(Dim::Length), &BTreeMap::new()).unwrap().value - 25.4).abs() < 1e-9);
        assert!((evaluate("deg(90)", Some(Dim::Angle), &BTreeMap::new()).unwrap().value - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        assert!((evaluate("in_degrees(180deg)", Some(Dim::Scalar), &BTreeMap::new()).unwrap().value - 180.0).abs() < 1e-9);
        assert!((evaluate("in_mm(1in)", Some(Dim::Scalar), &BTreeMap::new()).unwrap().value - 25.4).abs() < 1e-9);
        // Angle conventions: trig takes an angle, inverse trig returns one.
        assert!((evaluate("sin(30deg)", Some(Dim::Scalar), &BTreeMap::new()).unwrap().value - 0.5).abs() < 1e-9);
        let angle = evaluate("asin(0.5)", Some(Dim::Angle), &BTreeMap::new()).unwrap();
        assert!((angle.value.to_degrees() - 30.0).abs() < 1e-9);
        let fold = evaluate("-180deg + atan2(0mm, -1mm)", Some(Dim::Angle), &BTreeMap::new()).unwrap();
        assert!(fold.dim == Dim::Angle);
    }

    #[test]
    fn evaluates_bounded_ranges_lists_and_counts() {
        let values = scope(&[("count_input", 4.0, Dim::Scalar)]);
        let items = evaluate_list("range(0, 180, 30deg)", Some(Dim::Angle), &BTreeMap::new()).unwrap();
        assert_eq!(items.len(), 6);
        assert!((items[1].value.to_degrees() - 30.0).abs() < 1e-9);
        // A scalar range in a length slot takes the slot's unit.
        let steps = evaluate_list("range(0, 4)", Some(Dim::Length), &BTreeMap::new()).unwrap();
        assert_eq!(steps.len(), 4);
        assert!(steps.iter().all(|item| item.dim == Dim::Length));
        // Lists are values: literal lists, indexing, reducing, concatenation.
        let literal = evaluate_list("[0deg, 90deg, 180deg]", Some(Dim::Angle), &BTreeMap::new()).unwrap();
        assert_eq!(literal.len(), 3);
        let total = evaluate("sum(range(0, 4))", Some(Dim::Scalar), &BTreeMap::new()).unwrap();
        assert!((total.value - 6.0).abs() < 1e-9);
        let second = evaluate("at([10mm, 20mm, 30mm], 1)", Some(Dim::Length), &BTreeMap::new()).unwrap();
        assert!((second.value - 20.0).abs() < 1e-9);
        let joined = evaluate_list("range(0, 2) + range(2, 4)", Some(Dim::Scalar), &BTreeMap::new()).unwrap();
        assert_eq!(joined.len(), 4);
        // Bounded integer counts.
        assert_eq!(evaluate("count(range(0, 5))", Some(Dim::Scalar), &BTreeMap::new()).unwrap().value, 5.0);
        assert_eq!(evaluate("count(count_input)", Some(Dim::Scalar), &values).unwrap().value, 4.0);
        assert_eq!(evaluate("len(repeat(3, 10mm))", Some(Dim::Scalar), &BTreeMap::new()).unwrap().value, 3.0);
    }

    #[test]
    fn rejects_bad_lists_counts_dims_and_zero_division() {
        // Empty lists, zero-length ranges and non-finite counts are rejected.
        assert!(evaluate_list("repeat(0, 1mm)", Some(Dim::Length), &BTreeMap::new()).is_err());
        assert!(evaluate_list("range(4, 4)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate_list("range(0, 10, 0)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate_list("range(4, 0, 1)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate_list("range(0, 1000)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate_list("[]", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        // Mixed dimensions in one list or range are rejected.
        assert!(evaluate_list("[1mm, 10deg]", None, &BTreeMap::new()).is_err());
        assert!(evaluate_list("range(0mm, 4deg)", None, &BTreeMap::new()).is_err());
        // A single-value slot rejects a list.
        assert!(evaluate("range(0, 4)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        // Counts must be whole, bounded and unitless.
        assert!(evaluate("count(1.5)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate("count(5000)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate("count(10mm)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        // Division and modulo by zero, and mixed dimensions.
        assert!(evaluate("1 / 0", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        assert!(evaluate("mod(10mm, 0mm)", Some(Dim::Length), &BTreeMap::new()).is_err());
        assert!(evaluate("1mm + 1", Some(Dim::Length), &BTreeMap::new()).is_err());
        assert!(evaluate("sin(30)", Some(Dim::Scalar), &BTreeMap::new()).is_err());
    }

    #[test]
    fn parameter_references_skip_function_names() {
        let references = ExprValue::Text("clamp(width, 1mm, 20mm) + height".into()).references();
        assert_eq!(
            references,
            BTreeSet::from(["width".to_owned(), "height".to_owned()])
        );
        // A parameter named like a function still counts when it is not called.
        let references = ExprValue::Text("sum + min".into()).references();
        assert_eq!(
            references,
            BTreeSet::from(["sum".to_owned(), "min".to_owned()])
        );
    }

    #[test]
    fn rejects_mixed_dimensions_zero_division_and_cycles() {
        assert!(evaluate("1mm + 1", Some(Dim::Length), &BTreeMap::new()).is_err());
        assert!(evaluate("1 / 0", Some(Dim::Scalar), &BTreeMap::new()).is_err());
        let params = BTreeMap::from([
            ("a".to_string(), parameter("b + 1", "mm")),
            ("b".to_string(), parameter("a + 1", "mm")),
        ]);
        let error = resolve_parameters(&params).unwrap_err();
        assert_eq!(error.code(), "DEPENDENCY_CYCLE");
        // A list expression cannot resolve into a single-value parameter.
        let params = BTreeMap::from([("n".to_string(), parameter("range(0, 3)", "mm"))]);
        assert!(resolve_parameters(&params).is_err());
    }

    #[test]
    fn rejects_nonfinite_and_out_of_range() {
        let params = BTreeMap::from([(
            "x".to_string(),
            Parameter {
                value: Some(ExprValue::Number(f64::NAN)),
                expression: None,
                unit: "mm".into(),
                minimum: None,
                maximum: None,
                description: None,
            },
        )]);
        assert!(resolve_parameters(&params).is_err());
        let params = BTreeMap::from([(
            "x".to_string(),
            Parameter {
                value: Some(ExprValue::Number(30.0)),
                expression: None,
                unit: "mm".into(),
                minimum: Some(1.0),
                maximum: Some(10.0),
                description: None,
            },
        )]);
        assert_eq!(
            resolve_parameters(&params).unwrap_err().code(),
            "PARAMETER_OUT_OF_RANGE"
        );
    }
}
