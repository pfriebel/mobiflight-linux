//! Small expression evaluator compatible with the subset of MobiFlight's
//! expression language used by real configs: `$`, `@`, arithmetic,
//! comparisons, `&&`/`||`, strings and common functions (`if`, `Round`, ...).

use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Num(f64),
    Str(String),
}

impl Value {
    pub fn num(&self) -> f64 {
        match self {
            Value::Num(n) => *n,
            Value::Str(s) => s.trim().parse().unwrap_or(0.0),
        }
    }

    pub fn truthy(&self) -> bool {
        self.num() != 0.0
    }
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Str(s) => f.write_str(s),
            Value::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => write!(f, "{}", *n as i64),
            Value::Num(n) => write!(f, "{n}"),
        }
    }
}

pub type Vars = HashMap<char, Value>;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Var(char),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
}

fn lex(src: &str) -> Result<Vec<Tok>> {
    const OPS: [&str; 17] =
        ["&&", "||", "==", "!=", "<>", "<=", ">=", "=", "<", ">", "+", "-", "*", "/", "%", "!", "^"];
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let s = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let text: String = chars[s..i].iter().collect();
            out.push(Tok::Num(text.parse().map_err(|_| anyhow!("bad number '{text}'"))?));
        } else if c.is_alphabetic() || c == '_' {
            let s = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(chars[s..i].iter().collect()));
        } else if c == '"' || c == '\'' {
            let s = i + 1;
            i = s;
            while i < chars.len() && chars[i] != c {
                i += 1;
            }
            if i >= chars.len() {
                bail!("unterminated string");
            }
            out.push(Tok::Str(chars[s..i].iter().collect()));
            i += 1;
        } else if c == '$' || c == '@' || c == '#' {
            out.push(Tok::Var(c));
            i += 1;
        } else if c == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if c == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if c == ',' {
            out.push(Tok::Comma);
            i += 1;
        } else {
            let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
            let op = OPS.iter().find(|o| rest.starts_with(**o)).ok_or_else(|| anyhow!("unexpected '{c}'"))?;
            out.push(Tok::Op(op));
            i += op.len();
        }
    }
    Ok(out)
}

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    vars: &'a Vars,
}

impl Parser<'_> {
    fn peek_op(&self, ops: &[&str]) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(Tok::Op(o)) if ops.contains(o) => Some(o),
            _ => None,
        }
    }

    fn or(&mut self) -> Result<Value> {
        let mut l = self.and()?;
        while self.peek_op(&["||"]).is_some() {
            self.pos += 1;
            let r = self.and()?;
            l = bool_val(l.truthy() || r.truthy());
        }
        Ok(l)
    }

    fn and(&mut self) -> Result<Value> {
        let mut l = self.cmp()?;
        while self.peek_op(&["&&"]).is_some() {
            self.pos += 1;
            let r = self.cmp()?;
            l = bool_val(l.truthy() && r.truthy());
        }
        Ok(l)
    }

    fn cmp(&mut self) -> Result<Value> {
        let l = self.add()?;
        if let Some(op) = self.peek_op(&["==", "=", "!=", "<>", "<=", ">=", "<", ">"]) {
            self.pos += 1;
            let r = self.add()?;
            let ord = match (&l, &r) {
                (Value::Str(a), Value::Str(b)) => a.partial_cmp(b),
                _ => l.num().partial_cmp(&r.num()),
            };
            use std::cmp::Ordering::*;
            let res = match op {
                "==" | "=" => ord == Some(Equal),
                "!=" | "<>" => ord != Some(Equal),
                "<" => ord == Some(Less),
                "<=" => matches!(ord, Some(Less | Equal)),
                ">" => ord == Some(Greater),
                _ => matches!(ord, Some(Greater | Equal)),
            };
            return Ok(bool_val(res));
        }
        Ok(l)
    }

    fn add(&mut self) -> Result<Value> {
        let mut l = self.mul()?;
        while let Some(op) = self.peek_op(&["+", "-"]) {
            self.pos += 1;
            let r = self.mul()?;
            l = match (op, &l, &r) {
                ("+", Value::Str(_), _) | ("+", _, Value::Str(_)) => Value::Str(format!("{l}{r}")),
                ("+", _, _) => Value::Num(l.num() + r.num()),
                _ => Value::Num(l.num() - r.num()),
            };
        }
        Ok(l)
    }

    fn mul(&mut self) -> Result<Value> {
        let mut l = self.unary()?;
        while let Some(op) = self.peek_op(&["*", "/", "%"]) {
            self.pos += 1;
            let r = self.unary()?.num();
            let a = l.num();
            l = Value::Num(match op {
                "*" => a * r,
                "/" if r == 0.0 => 0.0,
                "/" => a / r,
                _ if r == 0.0 => 0.0,
                _ => a % r,
            });
        }
        Ok(l)
    }

    fn unary(&mut self) -> Result<Value> {
        if self.peek_op(&["-"]).is_some() {
            self.pos += 1;
            return Ok(Value::Num(-self.unary()?.num()));
        }
        if self.peek_op(&["!"]).is_some() {
            self.pos += 1;
            return Ok(bool_val(!self.unary()?.truthy()));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Value> {
        let tok = self.toks.get(self.pos).cloned().ok_or_else(|| anyhow!("unexpected end of expression"))?;
        self.pos += 1;
        match tok {
            Tok::Num(n) => Ok(Value::Num(n)),
            Tok::Str(s) => Ok(Value::Str(s)),
            Tok::Var(c) => Ok(self.vars.get(&c).cloned().unwrap_or(Value::Num(0.0))),
            Tok::LParen => {
                let v = self.or()?;
                self.expect_rparen()?;
                Ok(v)
            }
            Tok::Ident(name) => {
                if self.toks.get(self.pos) != Some(&Tok::LParen) {
                    return match name.to_lowercase().as_str() {
                        "pi" => Ok(Value::Num(std::f64::consts::PI)),
                        _ => bail!("unknown identifier '{name}'"),
                    };
                }
                self.pos += 1;
                let mut args = Vec::new();
                if self.toks.get(self.pos) != Some(&Tok::RParen) {
                    loop {
                        args.push(self.or()?);
                        if self.toks.get(self.pos) == Some(&Tok::Comma) {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                }
                self.expect_rparen()?;
                call(&name, &args)
            }
            t => bail!("unexpected token {t:?}"),
        }
    }

    fn expect_rparen(&mut self) -> Result<()> {
        if self.toks.get(self.pos) == Some(&Tok::RParen) {
            self.pos += 1;
            Ok(())
        } else {
            bail!("expected ')'")
        }
    }
}

fn bool_val(b: bool) -> Value {
    Value::Num(if b { 1.0 } else { 0.0 })
}

fn call(name: &str, a: &[Value]) -> Result<Value> {
    let arg = |i: usize| a.get(i).ok_or_else(|| anyhow!("{name}: missing argument {}", i + 1));
    let n = |i: usize| arg(i).map(Value::num);
    Ok(match name.to_lowercase().as_str() {
        "if" => {
            if arg(0)?.truthy() {
                arg(1)?.clone()
            } else {
                arg(2)?.clone()
            }
        }
        "round" => {
            let scale = 10f64.powi(a.get(1).map_or(0, |d| d.num() as i32));
            Value::Num((n(0)? * scale).round() / scale)
        }
        "abs" => Value::Num(n(0)?.abs()),
        "floor" => Value::Num(n(0)?.floor()),
        "ceil" | "ceiling" => Value::Num(n(0)?.ceil()),
        "sqrt" => Value::Num(n(0)?.sqrt()),
        "sin" => Value::Num(n(0)?.sin()),
        "cos" => Value::Num(n(0)?.cos()),
        "min" => Value::Num(n(0)?.min(n(1)?)),
        "max" => Value::Num(n(0)?.max(n(1)?)),
        "clamp" => Value::Num(n(0)?.clamp(n(1)?, n(2)?)),
        _ => bail!("unknown function '{name}'"),
    })
}

pub fn eval(src: &str, vars: &Vars) -> Result<Value> {
    let toks = lex(src)?;
    if toks.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let mut p = Parser { toks, pos: 0, vars };
    let v = p.or()?;
    if p.pos != p.toks.len() {
        bail!("trailing input in expression '{src}'");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, dollar: f64) -> String {
        let vars: Vars = [('$', Value::Num(dollar))].into();
        eval(src, &vars).unwrap().to_string()
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(run("$ * 255 * 1.9", 1.0), "484.5");
        assert_eq!(run("1 + 2 * 3", 0.0), "7");
        assert_eq!(run("Abs($-1)", 0.0), "1");
        assert_eq!(run("-(2+3)", 0.0), "-5");
    }

    #[test]
    fn real_world_expression() {
        let e = "Round(if($ > 0.98, 0, if($ < 0.05, 0.05, $ + 0.02)), 2)";
        assert_eq!(run(e, 0.5), "0.52");
        assert_eq!(run(e, 0.99), "0");
        assert_eq!(run(e, 0.0), "0.05");
    }

    #[test]
    fn comparison_logic_strings() {
        assert_eq!(run("$ = 1 && $ != 2", 1.0), "1");
        assert_eq!(run("$ > 5 || $ < 0", 3.0), "0");
        assert_eq!(run("'A' + $", 3.0), "A3");
        assert_eq!(run("", 3.0), "");
    }

    #[test]
    fn errors() {
        let v = Vars::new();
        assert!(eval("1 +", &v).is_err());
        assert!(eval("foo(1)", &v).is_err());
        assert!(eval("(1", &v).is_err());
    }
}
