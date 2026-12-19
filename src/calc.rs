//! A small formula evaluator for Calc measures and for numbers written as
//! `(#Width# / 2)`. Supports + - * / % ** (or ^), comparisons, && ||, the
//! `a ? b : c` choice, and common functions (abs, round, floor, ceil, min,
//! max, clamp, sqrt, sin, cos, tan, atan, log, ln, exp, sgn, frac, trunc).
//! Names that aren't functions or PI/E are looked up with the given closure
//! (measure names, in a skin).

pub fn eval(src: &str, lookup: &dyn Fn(&str) -> Option<f64>) -> Option<f64> {
    let toks = lex(src)?;
    let mut p = Parser { t: &toks, i: 0, lookup };
    let v = p.ternary()?;
    if p.i != toks.len() {
        return None;
    }
    Some(v)
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Id(String),
    Op(&'static str),
}

fn lex(s: &str) -> Option<Vec<Tok>> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    const OPS: [&str; 22] = ["**", "<=", ">=", "==", "!=", "<>", "&&", "||", "+", "-", "*", "/", "%", "^", "(", ")", "<", ">", "=", "?", ":", "!"];
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == ',' {
            out.push(Tok::Op(","));
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() || (ch == '.' && i + 1 < c.len() && c[i + 1].is_ascii_digit()) {
            if ch == '0' && i + 1 < c.len() && (c[i + 1] == 'x' || c[i + 1] == 'X') {
                let st = i + 2;
                let mut j = st;
                while j < c.len() && c[j].is_ascii_hexdigit() {
                    j += 1;
                }
                let h: String = c[st..j].iter().collect();
                out.push(Tok::Num(u64::from_str_radix(&h, 16).ok()? as f64));
                i = j;
                continue;
            }
            let st = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                let mut j = i + 1;
                if j < c.len() && (c[j] == '+' || c[j] == '-') {
                    j += 1;
                }
                if j < c.len() && c[j].is_ascii_digit() {
                    i = j;
                    while i < c.len() && c[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let n: String = c[st..i].iter().collect();
            out.push(Tok::Num(n.parse().ok()?));
            continue;
        }
        if ch.is_alphabetic() || ch == '_' || ch == '@' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '@' || c[i] == '.') {
                i += 1;
            }
            out.push(Tok::Id(c[st..i].iter().collect()));
            continue;
        }
        let rest: String = c[i..(i + 2).min(c.len())].iter().collect();
        let op = OPS.iter().find(|o| rest.starts_with(**o))?;
        out.push(Tok::Op(op));
        i += op.chars().count();
    }
    Some(out)
}

struct Parser<'a> {
    t: &'a [Tok],
    i: usize,
    lookup: &'a dyn Fn(&str) -> Option<f64>,
}

impl Parser<'_> {
    fn peek_op(&self, op: &str) -> bool {
        matches!(self.t.get(self.i), Some(Tok::Op(o)) if *o == op)
    }

    fn eat(&mut self, op: &str) -> bool {
        if self.peek_op(op) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn ternary(&mut self) -> Option<f64> {
        let c = self.or()?;
        if self.eat("?") {
            let a = self.ternary()?;
            if !self.eat(":") {
                return None;
            }
            let b = self.ternary()?;
            return Some(if c != 0.0 { a } else { b });
        }
        Some(c)
    }

    fn or(&mut self) -> Option<f64> {
        let mut v = self.and()?;
        while self.eat("||") {
            let r = self.and()?;
            v = ((v != 0.0) || (r != 0.0)) as i32 as f64;
        }
        Some(v)
    }

    fn and(&mut self) -> Option<f64> {
        let mut v = self.cmp()?;
        while self.eat("&&") {
            let r = self.cmp()?;
            v = ((v != 0.0) && (r != 0.0)) as i32 as f64;
        }
        Some(v)
    }

    fn cmp(&mut self) -> Option<f64> {
        let mut v = self.add()?;
        loop {
            let op = match self.t.get(self.i) {
                Some(Tok::Op(o)) if matches!(*o, "<" | ">" | "<=" | ">=" | "=" | "==" | "!=" | "<>") => *o,
                _ => break,
            };
            self.i += 1;
            let r = self.add()?;
            let b = match op {
                "<" => v < r,
                ">" => v > r,
                "<=" => v <= r,
                ">=" => v >= r,
                "=" | "==" => (v - r).abs() < 1e-9,
                _ => (v - r).abs() >= 1e-9,
            };
            v = b as i32 as f64;
        }
        Some(v)
    }

    fn add(&mut self) -> Option<f64> {
        let mut v = self.mul()?;
        loop {
            if self.eat("+") {
                v += self.mul()?;
            } else if self.eat("-") {
                v -= self.mul()?;
            } else {
                return Some(v);
            }
        }
    }

    fn mul(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat("*") {
                v *= self.unary()?;
            } else if self.eat("/") {
                let d = self.unary()?;
                v = if d == 0.0 { 0.0 } else { v / d };
            } else if self.eat("%") {
                let d = self.unary()?;
                v = if d == 0.0 { 0.0 } else { v % d };
            } else {
                return Some(v);
            }
        }
    }

    fn unary(&mut self) -> Option<f64> {
        if self.eat("-") {
            return Some(-self.unary()?);
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Some((self.unary()? == 0.0) as i32 as f64);
        }
        self.pow()
    }

    fn pow(&mut self) -> Option<f64> {
        let b = self.atom()?;
        if self.eat("**") || self.eat("^") {
            let e = self.unary()?;
            return Some(b.powf(e));
        }
        Some(b)
    }

    fn atom(&mut self) -> Option<f64> {
        match self.t.get(self.i)?.clone() {
            Tok::Num(n) => {
                self.i += 1;
                Some(n)
            }
            Tok::Op("(") => {
                self.i += 1;
                let v = self.ternary()?;
                if !self.eat(")") {
                    return None;
                }
                Some(v)
            }
            Tok::Id(name) => {
                self.i += 1;
                if self.peek_op("(") {
                    self.i += 1;
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.ternary()?);
                            if self.eat(")") {
                                break;
                            }
                            if !self.eat(",") {
                                return None;
                            }
                        }
                    }
                    return func(&name.to_ascii_lowercase(), &args);
                }
                match name.to_ascii_lowercase().as_str() {
                    "pi" => Some(std::f64::consts::PI),
                    "e" => Some(std::f64::consts::E),
                    _ => (self.lookup)(&name),
                }
            }
            _ => None,
        }
    }
}

fn func(name: &str, a: &[f64]) -> Option<f64> {
    let x = a.first().copied();
    Some(match (name, a.len()) {
        ("abs", 1) => x?.abs(),
        ("round", 1) => x?.round(),
        ("round", 2) => {
            let k = 10f64.powi(a[1] as i32);
            (a[0] * k).round() / k
        }
        ("floor", 1) => x?.floor(),
        ("ceil", 1) => x?.ceil(),
        ("trunc", 1) => x?.trunc(),
        ("frac", 1) => x?.fract(),
        ("sqrt", 1) => x?.max(0.0).sqrt(),
        ("sin", 1) => x?.sin(),
        ("cos", 1) => x?.cos(),
        ("tan", 1) => x?.tan(),
        ("asin", 1) => x?.asin(),
        ("acos", 1) => x?.acos(),
        ("atan", 1) => x?.atan(),
        ("atan2", 2) => a[0].atan2(a[1]),
        ("log", 1) => x?.log10(),
        ("ln", 1) => x?.ln(),
        ("exp", 1) => x?.exp(),
        ("sgn", 1) => x?.signum() * (x? != 0.0) as i32 as f64,
        ("min", n) if n >= 1 => a.iter().copied().fold(f64::INFINITY, f64::min),
        ("max", n) if n >= 1 => a.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ("clamp", 3) => a[0].max(a[1]).min(a[2]),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(s: &str) -> Option<f64> {
        eval(s, &|n| match n.to_ascii_lowercase().as_str() {
            "measurecpu" => Some(40.0),
            _ => None,
        })
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(e("1 + 2 * 3"), Some(7.0));
        assert_eq!(e("(1 + 2) * 3"), Some(9.0));
        assert_eq!(e("-2 ** 2"), Some(-4.0));
        assert_eq!(e("2 ** 3 ** 2"), Some(512.0));
        assert_eq!(e("10 % 4"), Some(2.0));
        assert_eq!(e("1 / 0"), Some(0.0));
        assert_eq!(e("0x10 + 1.5e1"), Some(31.0));
    }

    #[test]
    fn names_functions_and_choices() {
        assert_eq!(e("MeasureCPU / 100"), Some(0.4));
        assert_eq!(e("MeasureCPU > 50 ? 1 : 2"), Some(2.0));
        assert_eq!(e("round(3.14159, 2)"), Some(3.14));
        assert_eq!(e("max(1, 5, 3) + min(4, 2)"), Some(7.0));
        assert_eq!(e("clamp(150, 0, 100)"), Some(100.0));
        assert!((e("sin(PI / 2)").unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(e("1 < 2 && 3 >= 3"), Some(1.0));
        assert_eq!(e("unknown + 1"), None);
        assert_eq!(e("1 +"), None);
        assert_eq!(e("(1"), None);
    }
}
