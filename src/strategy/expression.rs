//! A bounded arithmetic language. There is no host-language evaluation or member access.
//! A qualified name (e.g. prev.ema_fast) is resolved to a slot during compilation.
use anyhow::{Result, bail, ensure};

#[derive(Debug)]
pub(super) enum Expr {
    Number(f64),
    Name(String),
    Call(String, Vec<Expr>),
}

impl Expr {
    pub fn number(&self, min: f64, max: f64) -> Result<f64> {
        match self {
            Self::Number(v) if (min..=max).contains(v) => Ok(*v),
            _ => bail!("参数须为 {min} 至 {max} 的数字常量"),
        }
    }

    pub fn int(&self, min: usize, max: usize) -> Result<usize> {
        let n = self.number(min as f64, max as f64)?;
        ensure!(n.fract() == 0., "周期或开关须为整数");
        Ok(n as usize)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Math {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Le,
    Eq,
    Ne,
    Gt,
    Ge,
    Min,
    Max,
    Neg,
    Abs,
    Tanh,
    Softsign,
    If,
    And,
    Or,
    Not,
}

impl Math {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "/" => Self::Div,
            "<" => Self::Lt,
            "<=" => Self::Le,
            "==" => Self::Eq,
            "!=" => Self::Ne,
            ">" => Self::Gt,
            ">=" => Self::Ge,
            "MIN" => Self::Min,
            "MAX" => Self::Max,
            "NEG" => Self::Neg,
            "ABS" => Self::Abs,
            "TANH" => Self::Tanh,
            "SOFTSIGN" => Self::Softsign,
            "IF" => Self::If,
            "AND" => Self::And,
            "OR" => Self::Or,
            "NOT" => Self::Not,
            _ => return None,
        })
    }

    pub fn arity(self) -> usize {
        match self {
            Self::If => 3,
            Self::Neg | Self::Tanh | Self::Softsign | Self::Abs | Self::Not => 1,
            _ => 2,
        }
    }

    // Missing values propagate, except through the unselected arm of IF.
    pub fn apply(self, values: &[Option<f64>]) -> Option<f64> {
        let a = values[0]?;
        let b = || values[1];
        let v = match self {
            Self::Add => a + b()?,
            Self::Sub => a - b()?,
            Self::Mul => a * b()?,
            Self::Div => a / b()?,
            Self::Lt => (a < b()?) as u8 as f64,
            Self::Le => (a <= b()?) as u8 as f64,
            Self::Eq => (a == b()?) as u8 as f64,
            Self::Ne => (a != b()?) as u8 as f64,
            Self::Gt => (a > b()?) as u8 as f64,
            Self::Ge => (a >= b()?) as u8 as f64,
            Self::Min => a.min(b()?),
            Self::Max => a.max(b()?),
            Self::Abs => a.abs(),
            Self::Softsign => a / (1. + a.abs()),
            Self::Tanh => a.tanh(),
            Self::Neg => -a,
            Self::If => return values[if a != 0. { 1 } else { 2 }],
            Self::And => ((a != 0.) & (b()? != 0.)) as u8 as f64,
            Self::Or => ((a != 0.) | (b()? != 0.)) as u8 as f64,
            Self::Not => (a == 0.) as u8 as f64,
        };
        v.is_finite().then_some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token<'a> {
    Number(f64),
    Name(&'a str),
    Symbol(&'a str),
    End,
}

struct Parser<'a> {
    rest: &'a str,
    token: Token<'a>,
    budget: usize,
}

pub(super) fn parse(input: &str) -> Result<Expr> {
    ensure!(
        input.is_ascii() && (1..=512).contains(&input.trim().len()) && input.len() <= 512,
        "公式长度须为 1–512 个 ASCII 字符"
    );
    let mut parser = Parser {
        rest: input,
        token: Token::End,
        budget: 96,
    };
    parser.advance()?;
    let expr = parser.expr(0, 0)?;
    ensure!(parser.token == Token::End, "公式尾部有多余内容");
    Ok(expr)
}

impl<'a> Parser<'a> {
    fn advance(&mut self) -> Result<Token<'a>> {
        let old = self.token;
        let s = self.rest.trim_start();
        let bytes = s.as_bytes();
        let Some(&c) = bytes.first() else {
            self.token = Token::End;
            return Ok(old);
        };
        let mut n = 1;
        self.token = if c.is_ascii_alphabetic() {
            while bytes
                .get(n)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.')
            {
                n += 1;
            }
            let name = &s[..n];
            ensure!(
                name.split('.').count() <= 2 && !name.ends_with('.'),
                "无效字段 {name}"
            );
            Token::Name(name)
        } else if c.is_ascii_digit() || c == b'.' {
            while bytes.get(n).is_some_and(u8::is_ascii_digit) {
                n += 1;
            }
            if c != b'.' && bytes.get(n) == Some(&b'.') {
                n += 1;
                while bytes.get(n).is_some_and(u8::is_ascii_digit) {
                    n += 1;
                }
            }
            if matches!(bytes.get(n), Some(b'e' | b'E')) {
                n += 1;
                if matches!(bytes.get(n), Some(b'+' | b'-')) {
                    n += 1;
                }
                while bytes.get(n).is_some_and(u8::is_ascii_digit) {
                    n += 1;
                }
            }
            let v: f64 = s[..n].parse()?;
            ensure!(v.is_finite() && v <= 1e12, "数值过大");
            Token::Number(v)
        } else {
            if matches!(s.get(..2), Some(">=" | "<=" | "==" | "!=")) {
                n = 2;
            } else {
                ensure!(b"()+-*/<>,".contains(&c), "公式含不允许的字符");
            }
            Token::Symbol(&s[..n])
        };
        self.rest = &s[n..];
        Ok(old)
    }

    fn expr(&mut self, min_power: usize, depth: usize) -> Result<Expr> {
        ensure!(depth < 24 && self.budget > 0, "公式层级或长度超限");
        self.budget -= 1;
        let mut lhs = match self.advance()? {
            Token::Number(v) => Expr::Number(v),
            Token::Name(s) if self.token == Token::Symbol("(") => {
                self.advance()?;
                let mut args = Vec::new();
                if self.token != Token::Symbol(")") {
                    loop {
                        ensure!(args.len() < 4, "函数参数过多");
                        args.push(self.expr(0, depth + 1)?);
                        if self.token != Token::Symbol(",") {
                            break;
                        }
                        self.advance()?;
                    }
                }
                ensure!(self.advance()? == Token::Symbol(")"), "缺少右括号");
                Expr::Call(s.to_ascii_uppercase(), args)
            }
            Token::Name(s) => Expr::Name(s.to_ascii_uppercase()),
            Token::Symbol("(") => {
                let item = self.expr(0, depth + 1)?;
                ensure!(self.advance()? == Token::Symbol(")"), "缺少右括号");
                item
            }
            Token::Symbol("-") => Expr::Call("NEG".into(), vec![self.expr(4, depth + 1)?]),
            Token::Symbol("+") => self.expr(4, depth + 1)?,
            _ => bail!("需要数字、字段、函数或括号"),
        };
        let mut comparison = false;
        while let Token::Symbol(op) = self.token {
            let power = match op {
                "<" | ">" | "==" | "!=" | "<=" | ">=" => 1,
                "+" | "-" => 2,
                "*" | "/" => 3,
                _ => break,
            };
            if power < min_power {
                break;
            }
            ensure!(!comparison || power != 1, "请将连续比较拆成多个条件");
            comparison |= power == 1;
            self.advance()?;
            let rhs = self.expr(power + 1, depth + 1)?;
            lhs = Expr::Call(op.to_owned(), vec![lhs, rhs]);
        }
        Ok(lhs)
    }
}
