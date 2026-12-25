//! The calculator behind the search box: sums, percentages, units and currencies.

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i] == b' ' {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        let ok = self.s.get(self.i) == Some(&c);
        self.i += ok as usize;
        ok
    }
    fn word(&mut self, w: &str) -> bool {
        self.ws();
        let ok = self.s[self.i..].starts_with(w.as_bytes()) && !self.s.get(self.i + w.len()).is_some_and(|c| c.is_ascii_alphabetic());
        if ok {
            self.i += w.len();
        }
        ok
    }
    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        loop {
            let sign = if self.eat(b'+') {
                1.0
            } else if self.eat(b'-') {
                -1.0
            } else {
                return Some(v);
            };
            let start = self.i;
            let r = self.product()?;
            // "200 + 10%" means ten percent of 200, the way a pocket calculator reads it.
            let tail = std::str::from_utf8(&self.s[start..self.i]).ok()?.trim();
            let lone = tail.strip_suffix('%').is_some_and(|t| t.trim().parse::<f64>().is_ok());
            v += sign * if lone { v * r } else { r };
        }
    }
    fn product(&mut self) -> Option<f64> {
        let mut v = self.power()?;
        loop {
            if self.eat(b'*') || self.word("x") || self.word("of") {
                v *= self.power()?;
            } else if self.eat(b'/') {
                v /= self.power()?;
            } else if self.word("mod") {
                v %= self.power()?;
            } else {
                return Some(v);
            }
        }
    }
    fn power(&mut self) -> Option<f64> {
        if self.eat(b'-') {
            return Some(-self.power()?);
        }
        let b = self.atom()?;
        if self.eat(b'^') {
            return Some(b.powf(self.power()?));
        }
        Some(b)
    }
    fn atom(&mut self) -> Option<f64> {
        self.ws();
        let mut v = if self.eat(b'(') {
            let v = self.sum()?;
            if !self.eat(b')') {
                return None;
            }
            v
        } else if self.s.get(self.i)?.is_ascii_alphabetic() {
            self.name()?
        } else {
            let st = self.i;
            while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.' || *c == b',') {
                self.i += 1;
            }
            std::str::from_utf8(&self.s[st..self.i]).ok()?.replace(',', "").parse().ok()?
        };
        while self.eat(b'!') {
            if !(0.0..=170.0).contains(&v) || v.fract() != 0.0 {
                return None;
            }
            v = (1..=v as u32).map(f64::from).product();
        }
        if self.eat(b'%') {
            v /= 100.0;
        }
        Some(v)
    }
    fn name(&mut self) -> Option<f64> {
        if self.word("pi") {
            return Some(std::f64::consts::PI);
        }
        if self.word("e") {
            return Some(std::f64::consts::E);
        }
        const F: [(&str, fn(f64) -> f64); 14] = [
            ("sqrt", f64::sqrt), ("cbrt", f64::cbrt), ("sin", |d| d.to_radians().sin()), ("cos", |d| d.to_radians().cos()), ("tan", |d| d.to_radians().tan()),
            ("asin", |v| v.asin().to_degrees()), ("acos", |v| v.acos().to_degrees()), ("atan", |v| v.atan().to_degrees()), ("ln", f64::ln), ("log", f64::log10),
            ("abs", f64::abs), ("round", f64::round), ("floor", f64::floor), ("ceil", f64::ceil),
        ];
        for (n, f) in F {
            if self.word(n) {
                return Some(f(self.atom()?));
            }
        }
        None
    }
}

/// None for anything that isn't a sum, including a bare number.
pub fn eval(s: &str) -> Option<f64> {
    let t = s.trim().trim_end_matches('=').to_lowercase().replace('×', "*").replace('÷', "/").replace('−', "-").replace("**", "^");
    let t = t.trim();
    if t.is_empty() || t.replace(',', "").parse::<f64>().is_ok() || ["e", "pi"].contains(&t) && t == "e" {
        return None;
    }
    // "20% off 50"
    if let Some((a, b)) = t.split_once("% off ") {
        let (a, b) = (a.trim().parse::<f64>().ok()?, eval_full(b)?);
        return Some(b * (1.0 - a / 100.0));
    }
    eval_full(t)
}

fn eval_full(t: &str) -> Option<f64> {
    let mut p = P { s: t.as_bytes(), i: 0 };
    let v = p.sum()?;
    p.ws();
    (p.i == p.s.len() && v.is_finite()).then_some(v)
}

pub fn show(v: f64) -> String {
    if v != 0.0 && (v.abs() >= 1e15 || v.abs() < 1e-6) {
        return format!("{v:.6e}");
    }
    let digits = (9 - v.abs().max(1.0).log10() as i32).clamp(0, 9) as usize;
    let s = format!("{v:.digits$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    let (sign, body) = s.strip_prefix('-').map_or(("", s.as_str()), |b| ("-", b));
    let (int, frac) = body.split_once('.').map_or((body, None), |(a, b)| (a, Some(b)));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    let sign = if out == "0" && frac.is_none() { "" } else { sign };
    match frac {
        Some(f) => format!("{sign}{out}.{f}"),
        None => format!("{sign}{out}"),
    }
}

/// name, spellings, family, factor to the family's base unit
const UNITS: &[(&str, &str, u8, f64)] = &[
    ("mm", "mm millimeter millimeters millimetre millimetres", 0, 0.001),
    ("cm", "cm centimeter centimeters centimetre centimetres", 0, 0.01),
    ("m", "m meter meters metre metres", 0, 1.0),
    ("km", "km kilometer kilometers kilometre kilometres kms", 0, 1000.0),
    ("in", "in inch inches", 0, 0.0254),
    ("ft", "ft foot feet", 0, 0.3048),
    ("yd", "yd yard yards", 0, 0.9144),
    ("mi", "mi mile miles", 0, 1609.344),
    ("nmi", "nmi", 0, 1852.0),
    ("ly", "ly lightyear lightyears", 0, 9.4607e15),
    ("mg", "mg milligram milligrams", 1, 1e-6),
    ("g", "g gram grams gm", 1, 0.001),
    ("kg", "kg kilogram kilograms kilo kilos kgs", 1, 1.0),
    ("t", "t tonne tonnes ton tons", 1, 1000.0),
    ("oz", "oz ounce ounces", 1, 0.028349523125),
    ("lb", "lb lbs pound pounds", 1, 0.45359237),
    ("st", "st stone", 1, 6.35029318),
    ("tola", "tola tolas", 1, 0.0116638038),
    ("ml", "ml milliliter milliliters millilitre millilitres", 2, 0.001),
    ("L", "l liter liters litre litres", 2, 1.0),
    ("tsp", "tsp teaspoon teaspoons", 2, 0.00492892159375),
    ("tbsp", "tbsp tablespoon tablespoons", 2, 0.01478676478125),
    ("cup", "cup cups", 2, 0.2365882365),
    ("fl oz", "floz", 2, 0.0295735295625),
    ("pt", "pt pint pints", 2, 0.473176473),
    ("gal", "gal gallon gallons", 2, 3.785411784),
    ("m/s", "m/s mps", 3, 1.0),
    ("km/h", "km/h kmh kph", 3, 1.0 / 3.6),
    ("mph", "mph", 3, 0.44704),
    ("kn", "kn knot knots", 3, 0.514444444),
    ("B", "b byte bytes", 4, 1.0),
    ("KB", "kb", 4, 1e3),
    ("MB", "mb", 4, 1e6),
    ("GB", "gb", 4, 1e9),
    ("TB", "tb", 4, 1e12),
    ("KiB", "kib", 4, 1024.0),
    ("MiB", "mib", 4, 1048576.0),
    ("GiB", "gib", 4, 1073741824.0),
    ("TiB", "tib", 4, 1099511627776.0),
    ("ms", "ms millisecond milliseconds", 5, 0.001),
    ("s", "s sec secs second seconds", 5, 1.0),
    ("min", "min mins minute minutes", 5, 60.0),
    ("h", "h hr hrs hour hours", 5, 3600.0),
    ("days", "d day days", 5, 86400.0),
    ("weeks", "wk week weeks", 5, 604800.0),
    ("years", "yr year years", 5, 31557600.0),
    ("m²", "m2 sqm", 6, 1.0),
    ("ft²", "ft2 sqft", 6, 0.09290304),
    ("km²", "km2 sqkm", 6, 1e6),
    ("acres", "acre acres ac", 6, 4046.8564224),
    ("ha", "ha hectare hectares", 6, 1e4),
    ("J", "j joule joules", 7, 1.0),
    ("kJ", "kj", 7, 1e3),
    ("cal", "cal calorie calories", 7, 4.184),
    ("kcal", "kcal", 7, 4184.0),
    ("kWh", "kwh", 7, 3.6e6),
    ("Pa", "pa", 8, 1.0),
    ("bar", "bar", 8, 1e5),
    ("psi", "psi", 8, 6894.757293),
    ("atm", "atm", 8, 101325.0),
    ("W", "w watt watts", 9, 1.0),
    ("kW", "kw", 9, 1e3),
    ("hp", "hp horsepower", 9, 745.699872),
    ("°C", "c celsius", 10, 0.0),
    ("°F", "f fahrenheit", 10, 0.0),
    ("K", "k kelvin", 10, 0.0),
    ("°", "deg degree degrees", 11, std::f64::consts::PI / 180.0),
    ("rad", "rad radian radians", 11, 1.0),
];

fn unit(s: &str) -> Option<&'static (&'static str, &'static str, u8, f64)> {
    let s = s.trim().trim_start_matches('°').to_lowercase().replace("square ", "sq").replace("sq ", "sq").replace("fl oz", "floz");
    let s = match s.as_str() {
        "sqfeet" | "sqfoot" => "sqft",
        "sqmeters" | "sqmetres" | "sqmeter" | "sqm" => "sqm",
        s => s,
    };
    UNITS.iter().find(|u| u.1.split(' ').any(|a| a == s))
}

#[derive(Debug, PartialEq)]
pub enum Convert {
    Unit(f64, String),
    /// amount, from, to
    Money(f64, String, String),
}

fn money(s: &str) -> Option<String> {
    let t = s.trim().to_lowercase();
    let c = match t.as_str() {
        "$" | "dollar" | "dollars" | "usd" => "USD",
        "€" | "euro" | "euros" => "EUR",
        "£" | "quid" | "gbp" => "GBP",
        "₹" | "rs" | "rupee" | "rupees" | "inr" => "INR",
        "¥" | "yen" => "JPY",
        "yuan" | "rmb" => "CNY",
        _ => {
            const C: &str = "AUD BRL CAD CHF CNY CZK DKK EUR GBP HKD HUF IDR ILS INR ISK JPY KRW MXN MYR NOK NZD PHP PLN RON SEK SGD THB TRY USD ZAR";
            let up = t.to_uppercase();
            return (up.len() == 3 && C.split(' ').any(|c| c == up)).then_some(up);
        }
    };
    Some(c.into())
}

pub fn convert(q: &str) -> Option<Convert> {
    let q = q.trim();
    // Case-folding can change byte lengths, so only fold ASCII here.
    let low = q.to_ascii_lowercase();
    let (a, b) = [" to ", " in ", " as ", " into ", "->", "=>"].iter().find_map(|sep| low.rfind(sep).map(|i| (&q[..i], &q[i + sep.len()..])))?;
    let (a, b) = (a.trim(), b.trim());
    if let Some(c) = a.chars().next().filter(|c| "$€£₹¥".contains(*c)) {
        let n = a[c.len_utf8()..].trim();
        let n = n.replace(',', "").parse().ok().or_else(|| eval_full(n))?;
        return Some(Convert::Money(n, money(&c.to_string())?, money(b)?));
    }
    let cut = a.rfind(|c: char| c.is_ascii_digit() || c == ')' || c == '.').map_or(0, |i| i + 1);
    let (num, name) = (a[..cut].trim(), a[cut..].trim());
    // "m2" and friends end in a digit that belongs to the unit.
    let (num, name) = if name.is_empty() {
        let i = a.find(|c: char| c.is_ascii_alphabetic())?;
        (a[..i].trim(), &a[i..])
    } else {
        (num, name)
    };
    let n = if num.is_empty() { 1.0 } else { eval_full(&num.to_lowercase())? };
    if let (Some(f), Some(t)) = (unit(name), unit(b)) {
        if f.2 == t.2 {
            let v = if f.2 == 10 {
                let k = match f.0 {
                    "°C" => n + 273.15,
                    "°F" => (n - 32.0) / 1.8 + 273.15,
                    _ => n,
                };
                match t.0 {
                    "°C" => k - 273.15,
                    "°F" => (k - 273.15) * 1.8 + 32.0,
                    _ => k,
                }
            } else {
                n * f.3 / t.3
            };
            // Hide the last binary digits of a temperature round trip.
            return Some(Convert::Unit((v * 1e9).round() / 1e9 + if v.abs() < 1e-9 { v } else { 0.0 }, t.0.into()));
        }
    }
    Some(Convert::Money(n, money(name)?, money(b)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn e(s: &str) -> String {
        eval(s).map(show).unwrap_or("-".into())
    }
    #[test]
    fn sums() {
        for (q, a) in [
            ("2+3*4", "14"), ("(2+3)*4", "20"), ("15% of 80", "12"), ("200+10%", "220"), ("200 - 10%", "180"), ("20% off 50", "40"), ("2^3^2", "512"),
            ("-2^2", "-4"), ("sqrt(16)+1", "5"), ("5!", "120"), ("1,000*3", "3,000"), ("0.1+0.2", "0.3"), ("10/4", "2.5"), ("7 x 6", "42"), ("sin(30)", "0.5"),
            ("1/0", "-"), ("hello", "-"), ("42", "-"), ("2+", "-"), ("1234567.891*1", "1,234,567.891"), ("(1+2", "-"), ("pi*2", "6.283185307"), ("10 mod 3", "1"),
        ] {
            assert_eq!(e(q), a, "{q}");
        }
    }
    #[test]
    fn units() {
        for (q, a, u) in [
            ("5 km to mi", "3.106855961", "mi"), ("5km in miles", "3.106855961", "mi"), ("72 f to c", "22.222222222", "°C"), ("0 c to f", "32", "°F"), ("100 c to k", "373.15", "K"),
            ("2 gb to mb", "2,000", "MB"), ("1 gib to mib", "1,024", "MiB"), ("10 in to cm", "25.4", "cm"), ("90 min to h", "1.5", "h"), ("100 m2 to sqft", "1,076.39104", "ft²"),
            ("-40 c to f", "-40", "°F"), ("km to m", "1,000", "m"), ("(2+3) kg to lb", "11.02311311", "lb"),
        ] {
            match convert(q) {
                Some(Convert::Unit(v, n)) => assert_eq!((show(v).chars().take(11).collect::<String>(), n.as_str()), (a.chars().take(11).collect(), u), "{q}"),
                o => panic!("{q}: {o:?}"),
            }
        }
    }
    #[test]
    fn currency_and_nonsense() {
        assert_eq!(convert("100 usd to inr"), Some(Convert::Money(100.0, "USD".into(), "INR".into())));
        assert_eq!(convert("$20 to rupees"), Some(Convert::Money(20.0, "USD".into(), "INR".into())));
        assert_eq!(convert("₹1,500 in usd"), Some(Convert::Money(1500.0, "INR".into(), "USD".into())));
        assert_eq!(convert("5 km to kg"), None);
        assert_eq!(convert("welcome to jungle"), None);
        assert_eq!(convert("İ to é"), None);
    }
}
