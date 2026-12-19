//! Small parsers shared by the skin code: colours, numbers, dates.

pub type Rgba = [u8; 4];

/// A colour written as `R,G,B`, `R,G,B,A`, `RRGGBB`, `RRGGBBAA` or with a
/// leading `#`. Alpha 255 when left out.
pub fn color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if s.contains(',') {
        let p: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().ok()?;
        if p.len() < 3 || p.len() > 4 {
            return None;
        }
        let c = |v: f64| v.round().clamp(0.0, 255.0) as u8;
        return Some([c(p[0]), c(p[1]), c(p[2]), if p.len() == 4 { c(p[3]) } else { 255 }]);
    }
    let h = s.trim_start_matches('#');
    if (h.len() == 6 || h.len() == 8) && h.chars().all(|c| c.is_ascii_hexdigit()) {
        let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
        return Some([b(0), b(2), b(4), if h.len() == 8 { b(6) } else { 255 }]);
    }
    None
}

pub fn with_alpha(c: Rgba, k: f32) -> Rgba {
    [c[0], c[1], c[2], (c[3] as f32 * k).round().clamp(0.0, 255.0) as u8]
}

pub fn truthy(s: &str) -> bool {
    let s = s.trim();
    !(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false") || s.eq_ignore_ascii_case("no") || s.eq_ignore_ascii_case("off"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    /// 0 = Sunday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl DateTime {
    pub fn day_of_year(&self) -> u32 {
        const CUM: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let leap = (self.year % 4 == 0 && self.year % 100 != 0) || self.year % 400 == 0;
        let m = self.month.clamp(1, 12) as usize - 1;
        CUM[m] + self.day + if leap && m >= 2 { 1 } else { 0 }
    }

    /// Seconds since the start of the day, for a value of a Time measure.
    pub fn seconds_of_day(&self) -> f64 {
        (self.hour * 3600 + self.minute * 60 + self.second) as f64
    }
}

#[derive(Clone, Debug)]
pub struct Names {
    pub days: [String; 7],
    pub days_short: [String; 7],
    pub months: [String; 12],
    pub months_short: [String; 12],
    pub am: String,
    pub pm: String,
}

impl Default for Names {
    fn default() -> Names {
        let d = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
        let m = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        Names {
            days: d.map(String::from),
            days_short: d.map(|x| x[..3].to_string()),
            months: m.map(String::from),
            months_short: m.map(|x| x[..3].to_string()),
            am: "AM".into(),
            pm: "PM".into(),
        }
    }
}

/// strftime-style dates: %a %A %b %B %d %e %H %I %j %m %M %p %S %y %Y %%,
/// with `#` or `-` after `%` to drop a leading zero (`%#I`, `%-d`).
pub fn format_time(fmt: &str, t: &DateTime, n: &Names) -> String {
    let mut out = String::new();
    let mut it = fmt.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut nopad = false;
        if matches!(it.peek(), Some('#') | Some('-')) {
            nopad = true;
            it.next();
        }
        let Some(code) = it.next() else {
            out.push('%');
            break;
        };
        let num = |v: u32, w: usize| if nopad { v.to_string() } else { format!("{v:0w$}") };
        let h12 = if t.hour % 12 == 0 { 12 } else { t.hour % 12 };
        match code {
            'a' => out.push_str(&n.days_short[t.weekday as usize % 7]),
            'A' => out.push_str(&n.days[t.weekday as usize % 7]),
            'b' | 'h' => out.push_str(&n.months_short[(t.month.clamp(1, 12) - 1) as usize]),
            'B' => out.push_str(&n.months[(t.month.clamp(1, 12) - 1) as usize]),
            'd' => out.push_str(&num(t.day, 2)),
            'e' => out.push_str(&format!("{:>2}", t.day)),
            'H' => out.push_str(&num(t.hour, 2)),
            'I' => out.push_str(&num(h12, 2)),
            'j' => out.push_str(&num(t.day_of_year(), 3)),
            'm' => out.push_str(&num(t.month, 2)),
            'M' => out.push_str(&num(t.minute, 2)),
            'S' => out.push_str(&num(t.second, 2)),
            'p' => out.push_str(if t.hour < 12 { &n.am } else { &n.pm }),
            'y' => out.push_str(&num((t.year % 100) as u32, 2)),
            'Y' => out.push_str(&t.year.to_string()),
            'n' => out.push('\n'),
            '%' => out.push('%'),
            other => {
                out.push('%');
                out.push(other);
            }
        }
    }
    out
}

/// Time spans for Uptime: %d days, %H hours (0-23), %h total hours, %M
/// minutes, %S seconds. `#`/`-` drop leading zeros as for dates.
pub fn format_span(fmt: &str, secs: u64) -> String {
    let (d, h, m, s) = (secs / 86400, (secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    let mut out = String::new();
    let mut it = fmt.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut nopad = false;
        if matches!(it.peek(), Some('#') | Some('-')) {
            nopad = true;
            it.next();
        }
        let num = |v: u64| if nopad { v.to_string() } else { format!("{v:02}") };
        match it.next() {
            Some('d') => out.push_str(&d.to_string()),
            Some('H') => out.push_str(&num(h)),
            Some('h') => out.push_str(&(secs / 3600).to_string()),
            Some('M') => out.push_str(&num(m)),
            Some('S') => out.push_str(&num(s)),
            Some('%') => out.push('%'),
            Some(o) => {
                out.push('%');
                out.push(o);
            }
            None => out.push('%'),
        }
    }
    out
}

/// Minutes and seconds, or hours too when long: 3:07, 1:02:05.
pub fn clock_span(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(color("255, 128, 0"), Some([255, 128, 0, 255]));
        assert_eq!(color("10,20,30,40"), Some([10, 20, 30, 40]));
        assert_eq!(color("FF8000"), Some([255, 128, 0, 255]));
        assert_eq!(color("#ff800080"), Some([255, 128, 0, 128]));
        assert_eq!(color("1,2"), None);
        assert_eq!(color("nope"), None);
    }

    #[test]
    fn dates() {
        let t = DateTime { year: 2026, month: 12, day: 9, weekday: 3, hour: 0, minute: 5, second: 7 };
        let n = Names::default();
        assert_eq!(format_time("%A, %#d %B %Y", &t, &n), "Wednesday, 9 December 2026");
        assert_eq!(format_time("%I:%M %p", &t, &n), "12:05 AM");
        assert_eq!(format_time("%H:%M:%S %a %b %j %y %%", &t, &n), "00:05:07 Wed Dec 343 26 %");
    }

    #[test]
    fn spans() {
        assert_eq!(format_span("%d days %H:%M", 2 * 86400 + 3 * 3600 + 4 * 60), "2 days 03:04");
        assert_eq!(format_span("%hh %#Mm", 7500), "2h 5m");
        assert_eq!(clock_span(187.0), "3:07");
        assert_eq!(clock_span(3725.0), "1:02:05");
    }
}
