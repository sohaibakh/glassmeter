//! A loaded skin: its file, variables, measures (what is read) and the raw
//! options of its meters (what is drawn). Drawing is in `render`.

use crate::calc;
use crate::ini::{self, Ini, Section};
use crate::sysdata::{norm_drive, Needs, SysData};
use crate::util::{self, clock_span, format_span, format_time, truthy, DateTime, Names};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

/// Where a skin lives and what the screen looks like, for built-in variables.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub skins_dir: PathBuf,
    /// Folder of the skin, relative to `skins_dir`, with `\` between parts.
    pub config: String,
    pub file: String,
    pub program_dir: PathBuf,
    pub settings_dir: PathBuf,
    pub screen: (i32, i32),
    pub work: (i32, i32, i32, i32),
}

impl Context {
    pub fn skin_dir(&self) -> PathBuf {
        let mut p = self.skins_dir.clone();
        for part in self.config.split(['\\', '/']).filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    }

    pub fn root_dir(&self) -> PathBuf {
        let root = self.config.split(['\\', '/']).find(|s| !s.is_empty()).unwrap_or("");
        self.skins_dir.join(root)
    }
}

fn dir_str(p: &Path) -> String {
    let mut s = p.display().to_string();
    if !s.ends_with('\\') && !s.ends_with('/') {
        s.push(if cfg!(windows) { '\\' } else { '/' });
    }
    s
}

#[derive(Clone, Debug, PartialEq)]
pub enum MemKind {
    Physical,
    Commit,
    Swap,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PowerWhat {
    Percent,
    Plugged,
    Charging,
    TimeLeft,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MediaWhat {
    Title,
    Artist,
    Player,
    Progress,
    Position,
    Duration,
    State,
    Cover,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Cpu,
    Memory { kind: MemKind, total: bool },
    Disk { drive: String, total: bool },
    NetIn,
    NetOut,
    NetTotal,
    Power(PowerWhat),
    Time { format: Option<String>, zone: Option<f64> },
    Uptime { format: String },
    Calc { formula: String },
    Str { text: String },
    Media(MediaWhat),
    /// A kind this app can't read (plugins, scripts, web). Reads 0.
    Unsupported(String),
}

#[derive(Clone, Debug)]
pub struct MeasureSpec {
    pub name: String,
    pub kind: Kind,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub invert: bool,
    pub average: usize,
    pub divider: u32,
    pub disabled: bool,
    pub substitute: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct MeasureState {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub text: Option<String>,
    avg: VecDeque<f64>,
    peak: f64,
}

impl MeasureState {
    pub fn fraction(&self) -> f64 {
        let r = self.max - self.min;
        if r.abs() < 1e-12 {
            0.0
        } else {
            ((self.value - self.min) / r).clamp(0.0, 1.0)
        }
    }
}

/// Something a click or a hover asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Bang {
    /// Open a program, file or web address: (target, arguments).
    Run(String, String),
    Refresh,
    RefreshApp,
    Unload,
    Redraw,
    ShowMeter(String),
    HideMeter(String),
    ToggleMeter(String),
    SetVariable(String, String),
    SetOption(String, String, String),
    Media(String),
    ActivateConfig(String, Option<String>),
    DeactivateConfig(Option<String>),
    ToggleConfig(String, Option<String>),
    Move(f64, f64),
    Unknown(String),
}

pub struct Engine {
    pub ctx: Context,
    pub ini: Ini,
    /// Variables in the order they were read, later ones win.
    pub vars: Vec<(String, String)>,
    pub overrides: HashMap<(String, String), String>,
    pub measures: Vec<MeasureSpec>,
    pub states: Vec<MeasureState>,
    /// Names of meter sections in file order.
    pub meters: Vec<String>,
    pub hidden: HashMap<String, bool>,
    /// History for Line and Histogram meters: meter name -> one list per line.
    pub history: HashMap<String, Vec<VecDeque<f64>>>,
    pub errors: Vec<String>,
    pub names: Names,
    tick: u64,
}

const RESERVED: [&str; 3] = ["rainmeter", "skin", "variables"];

impl Engine {
    /// Reads a skin file (and anything it @Includes).
    pub fn load(ctx: Context, names: Names) -> Result<Engine, String> {
        let path = ctx.skin_dir().join(&ctx.file);
        let bytes = std::fs::read(&path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
        let ini = ini::parse(&ini::decode(&bytes));
        Ok(Engine::from_ini(ctx, ini, names))
    }

    pub fn from_ini(ctx: Context, mut ini: Ini, names: Names) -> Engine {
        let mut e = Engine {
            ctx,
            ini: Ini::default(),
            vars: Vec::new(),
            overrides: HashMap::new(),
            measures: Vec::new(),
            states: Vec::new(),
            meters: Vec::new(),
            hidden: HashMap::new(),
            history: HashMap::new(),
            errors: Vec::new(),
            names,
            tick: 0,
        };
        e.builtin_vars();
        // @Include lines (in any section), one level deep, after variables are known.
        let mut seen = 0;
        loop {
            e.read_vars(&ini);
            let inc: Vec<String> = ini
                .sections
                .iter()
                .flat_map(|s| s.keys.iter())
                .filter(|(k, _)| k.to_ascii_lowercase().starts_with("@include"))
                .map(|(_, v)| v.clone())
                .collect();
            if inc.len() <= seen || seen > 16 {
                break;
            }
            for v in &inc[seen..] {
                let p = e.subst(v);
                let mut path = PathBuf::from(&p);
                if path.is_relative() {
                    path = e.ctx.skin_dir().join(path);
                }
                match std::fs::read(&path) {
                    Ok(b) => ini.merge(ini::parse(&ini::decode(&b))),
                    Err(_) => e.errors.push(format!("Couldn't include {}", path.display())),
                }
            }
            seen = inc.len();
        }
        e.ini = ini;
        e.read_vars(&e.ini.clone());
        e.build_measures();
        e.meters = e
            .ini
            .sections
            .iter()
            .filter(|s| s.get("Meter").is_some() && !RESERVED.contains(&s.name.to_ascii_lowercase().as_str()))
            .map(|s| s.name.clone())
            .collect();
        for m in e.meters.clone() {
            if let Some(h) = e.ini.section(&m).and_then(|s| s.get("Hidden")) {
                let h = e.subst(h);
                e.hidden.insert(m.to_ascii_lowercase(), truthy(&h));
            }
        }
        e
    }

    fn builtin_vars(&mut self) {
        let c = &self.ctx;
        let v = vec![
            ("CURRENTPATH", dir_str(&c.skin_dir())),
            ("@", dir_str(&c.root_dir().join("@Resources"))),
            ("SKINSPATH", dir_str(&c.skins_dir)),
            ("ROOTCONFIGPATH", dir_str(&c.root_dir())),
            ("CURRENTCONFIG", c.config.clone()),
            ("ROOTCONFIG", c.config.split(['\\', '/']).next().unwrap_or("").to_string()),
            ("CURRENTFILE", c.file.clone()),
            ("PROGRAMPATH", dir_str(&c.program_dir)),
            ("SETTINGSPATH", dir_str(&c.settings_dir)),
            ("CRLF", "\n".to_string()),
            ("SCREENAREAWIDTH", c.screen.0.to_string()),
            ("SCREENAREAHEIGHT", c.screen.1.to_string()),
            ("WORKAREAX", c.work.0.to_string()),
            ("WORKAREAY", c.work.1.to_string()),
            ("WORKAREAWIDTH", c.work.2.to_string()),
            ("WORKAREAHEIGHT", c.work.3.to_string()),
        ];
        for (k, val) in v {
            self.vars.push((k.to_string(), val));
        }
    }

    fn read_vars(&mut self, ini: &Ini) {
        if let Some(s) = ini.section("Variables") {
            for (k, v) in &s.keys {
                if !k.to_ascii_lowercase().starts_with("@include") {
                    self.set_var(k, v);
                }
            }
        }
    }

    pub fn set_var(&mut self, k: &str, v: &str) {
        if let Some(e) = self.vars.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(k)) {
            e.1 = v.to_string();
        } else {
            self.vars.push((k.to_string(), v.to_string()));
        }
    }

    pub fn var(&self, k: &str) -> Option<&str> {
        self.vars.iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }

    /// Replaces #Name# with variable values (a few passes, so variables can
    /// use other variables). Unknown names stay as written.
    pub fn subst(&self, s: &str) -> String {
        let mut cur = s.to_string();
        for _ in 0..5 {
            if !cur.contains('#') {
                break;
            }
            let mut out = String::with_capacity(cur.len());
            let mut rest = cur.as_str();
            let mut changed = false;
            while let Some(a) = rest.find('#') {
                out.push_str(&rest[..a]);
                let after = &rest[a + 1..];
                match after.find('#') {
                    Some(b) if b > 0 && !after[..b].contains(char::is_whitespace) => {
                        let name = &after[..b];
                        if let Some(v) = self.var(name) {
                            out.push_str(v);
                            changed = true;
                        } else {
                            out.push('#');
                            out.push_str(name);
                            out.push('#');
                        }
                        rest = &after[b + 1..];
                    }
                    _ => {
                        out.push('#');
                        rest = after;
                    }
                }
            }
            out.push_str(rest);
            cur = out;
            if !changed {
                break;
            }
        }
        cur
    }

    /// The [Skin] section (or [Rainmeter], as in Rainmeter skins).
    pub fn skin_section(&self) -> Section {
        let mut s = Section::default();
        for name in ["Rainmeter", "Skin"] {
            if let Some(sec) = self.ini.section(name) {
                for (k, v) in &sec.keys {
                    s.keys.push((k.clone(), v.clone()));
                }
            }
        }
        s
    }

    pub fn skin_opt(&self, key: &str) -> Option<String> {
        if let Some(v) = self.overrides.get(&("rainmeter".into(), key.to_ascii_lowercase())) {
            return Some(self.subst(v));
        }
        self.skin_section().get(key).map(|v| self.subst(v))
    }

    pub fn update_ms(&self) -> u32 {
        self.skin_opt("Update").and_then(|v| self.num(&v)).map(|v| v as i64).map(|v| if v <= 0 { 0 } else { v.clamp(16, 3_600_000) as u32 }).unwrap_or(1000)
    }

    /// Fonts the skin brings along (LocalFont, LocalFont2, ...).
    pub fn local_fonts(&self) -> Vec<PathBuf> {
        let s = self.skin_section();
        s.keys
            .iter()
            .filter(|(k, _)| k.to_ascii_lowercase().starts_with("localfont"))
            .map(|(_, v)| {
                let p = PathBuf::from(self.subst(v));
                if p.is_relative() {
                    self.ctx.skin_dir().join(p)
                } else {
                    p
                }
            })
            .collect()
    }

    pub fn section_opt(&self, section: &str, key: &str) -> Option<String> {
        if let Some(v) = self.overrides.get(&(section.to_ascii_lowercase(), key.to_ascii_lowercase())) {
            return Some(v.clone());
        }
        self.ini.section(section).and_then(|s| s.get(key)).map(|v| v.to_string())
    }

    /// A number: plain, or a formula in parentheses using variables and
    /// measure values.
    pub fn num(&self, s: &str) -> Option<f64> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        if let Ok(v) = s.parse::<f64>() {
            return Some(v);
        }
        calc::eval(s, &|n| self.measure_value(n))
    }

    pub fn measure_index(&self, name: &str) -> Option<usize> {
        self.measures.iter().position(|m| m.name.eq_ignore_ascii_case(name))
    }

    pub fn measure_value(&self, name: &str) -> Option<f64> {
        self.measure_index(name).map(|i| self.states[i].value)
    }

    pub fn build_measures(&mut self) {
        let old: HashMap<String, MeasureState> =
            self.measures.iter().zip(self.states.drain(..)).map(|(m, s)| (m.name.to_ascii_lowercase(), s)).collect();
        self.measures.clear();
        let sections: Vec<Section> = self.ini.sections.iter().filter(|s| s.get("Measure").is_some()).cloned().collect();
        let mut errors = Vec::new();
        for s in sections {
            if RESERVED.contains(&s.name.to_ascii_lowercase().as_str()) {
                continue;
            }
            let g = |k: &str| self.section_opt(&s.name, k).map(|v| self.subst(&v));
            let kind_name = g("Measure").unwrap_or_default();
            let kind = self.parse_kind(&kind_name, &g);
            if let Kind::Unsupported(n) = &kind {
                errors.push(format!("[{}] Measure={} isn't supported in Glassmeter; it reads 0.", s.name, n));
            }
            let num = |k: &str| g(k).and_then(|v| v.trim().parse::<f64>().ok());
            let spec = MeasureSpec {
                name: s.name.clone(),
                kind,
                min: num("MinValue"),
                max: num("MaxValue"),
                invert: g("InvertMeasure").map(|v| truthy(&v)).unwrap_or(false),
                average: num("AverageSize").map(|v| v.max(1.0) as usize).unwrap_or(1),
                divider: num("UpdateDivider").map(|v| v.max(1.0) as u32).unwrap_or(1),
                disabled: g("Disabled").map(|v| truthy(&v)).unwrap_or(false),
                substitute: g("Substitute").map(|v| parse_substitute(&v)).unwrap_or_default(),
            };
            let st = old.get(&s.name.to_ascii_lowercase()).cloned().unwrap_or_default();
            self.measures.push(spec);
            self.states.push(st);
        }
        for e in errors {
            if !self.errors.contains(&e) {
                self.errors.push(e);
            }
        }
    }

    fn parse_kind(&self, kind: &str, g: &dyn Fn(&str) -> Option<String>) -> Kind {
        let lower = kind.trim().to_ascii_lowercase();
        let total = g("Total").map(|v| truthy(&v)).unwrap_or(false);
        match lower.as_str() {
            "cpu" => Kind::Cpu,
            "physicalmemory" => Kind::Memory { kind: MemKind::Physical, total },
            "memory" => Kind::Memory { kind: MemKind::Commit, total },
            "swapmemory" => Kind::Memory { kind: MemKind::Swap, total },
            "freediskspace" | "disk" => Kind::Disk { drive: norm_drive(&g("Drive").unwrap_or_else(|| "C:".into())), total },
            "netin" => Kind::NetIn,
            "netout" => Kind::NetOut,
            "nettotal" => Kind::NetTotal,
            "time" => Kind::Time { format: g("Format"), zone: g("TimeZone").and_then(|z| z.trim().parse().ok()) },
            "uptime" => Kind::Uptime { format: g("Format").unwrap_or_else(|| "%d days %H:%M".into()) },
            "calc" => Kind::Calc { formula: g("Formula").unwrap_or_default() },
            "string" => Kind::Str { text: g("String").unwrap_or_default() },
            "battery" | "power" => Kind::Power(power_what(&g("BatteryInfo").or_else(|| g("PowerState")).unwrap_or_default())),
            "nowplaying" | "media" => Kind::Media(media_what(&g("PlayerType").unwrap_or_default())),
            "plugin" => {
                let p = g("Plugin").unwrap_or_default().to_ascii_lowercase();
                let p = p.trim_end_matches(".dll").rsplit(['\\', '/']).next().unwrap_or("").to_string();
                match p.as_str() {
                    "powerplugin" => Kind::Power(power_what(&g("PowerState").unwrap_or_default())),
                    "nowplaying" | "webnowplaying" | "spotifyplugin" => Kind::Media(media_what(&g("PlayerType").unwrap_or_default())),
                    _ => Kind::Unsupported(format!("Plugin ({p})")),
                }
            }
            "" => Kind::Unsupported("(empty)".into()),
            _ => Kind::Unsupported(kind.trim().to_string()),
        }
    }

    pub fn needs(&self) -> Needs {
        let mut n = Needs::default();
        for m in self.measures.iter().filter(|m| !m.disabled) {
            match &m.kind {
                Kind::Cpu => n.cpu = true,
                Kind::Memory { .. } => n.mem = true,
                Kind::Disk { drive, .. } => {
                    if !n.disks.contains(drive) {
                        n.disks.push(drive.clone())
                    }
                }
                Kind::NetIn | Kind::NetOut | Kind::NetTotal => n.net = true,
                Kind::Power(_) => n.battery = true,
                Kind::Media(_) => n.media = true,
                _ => {}
            }
        }
        n
    }

    pub fn uses_media(&self) -> bool {
        self.measures.iter().any(|m| matches!(m.kind, Kind::Media(_)) && !m.disabled)
    }

    /// Reads every measure that is due this tick.
    pub fn update(&mut self, sys: &SysData) {
        for i in 0..self.measures.len() {
            let spec = &self.measures[i];
            if spec.disabled || self.tick % spec.divider as u64 != 0 {
                continue;
            }
            let (raw, auto_min, auto_max, text) = self.read(i, sys);
            let spec = self.measures[i].clone();
            let st = &mut self.states[i];
            let mut v = raw;
            if spec.average > 1 {
                st.avg.push_back(v);
                while st.avg.len() > spec.average {
                    st.avg.pop_front();
                }
                v = st.avg.iter().sum::<f64>() / st.avg.len() as f64;
            }
            st.min = spec.min.unwrap_or(auto_min);
            st.max = spec.max.unwrap_or(auto_max);
            if spec.invert {
                v = st.max - (v - st.min);
            }
            st.value = v;
            st.text = text.map(|t| apply_substitute(&t, &spec.substitute));
        }
        self.tick += 1;
    }

    /// (value, natural min, natural max, text if the measure is text).
    fn read(&mut self, i: usize, sys: &SysData) -> (f64, f64, f64, Option<String>) {
        let kind = self.measures[i].kind.clone();
        match kind {
            Kind::Cpu => (sys.cpu, 0.0, 100.0, None),
            Kind::Memory { kind, total } => {
                let (u, t) = match kind {
                    MemKind::Physical => (sys.mem_used, sys.mem_total),
                    MemKind::Commit => (sys.commit_used, sys.commit_total),
                    MemKind::Swap => (sys.swap_used, sys.swap_total),
                };
                (if total { t } else { u }, 0.0, t.max(1.0), None)
            }
            Kind::Disk { drive, total } => {
                let d = sys.disk(&drive).cloned().unwrap_or_default();
                (if total { d.total } else { d.free }, 0.0, d.total.max(1.0), None)
            }
            Kind::NetIn | Kind::NetOut | Kind::NetTotal => {
                let v = match kind {
                    Kind::NetIn => sys.net_in,
                    Kind::NetOut => sys.net_out,
                    _ => sys.net_in + sys.net_out,
                };
                // No MaxValue: scale to the recent peak, which slowly falls.
                let st = &mut self.states[i];
                st.peak = (st.peak * 0.995).max(v).max(64.0 * 1024.0);
                (v, 0.0, st.peak, None)
            }
            Kind::Power(w) => {
                let b = sys.battery.clone();
                match w {
                    PowerWhat::Percent => (b.as_ref().map(|b| b.percent).unwrap_or(100.0), 0.0, 100.0, None),
                    PowerWhat::Plugged => (b.as_ref().map(|b| b.plugged as i32 as f64).unwrap_or(1.0), 0.0, 1.0, None),
                    PowerWhat::Charging => (b.as_ref().map(|b| b.charging as i32 as f64).unwrap_or(0.0), 0.0, 1.0, None),
                    PowerWhat::TimeLeft => {
                        let s = b.as_ref().and_then(|b| b.secs_left);
                        (s.unwrap_or(0) as f64, 0.0, 86400.0, Some(s.map(|s| format_span("%#h:%M", s)).unwrap_or_default()))
                    }
                }
            }
            Kind::Time { format, zone } => {
                let t = match zone {
                    Some(z) => shift(sys.now, ((z * 60.0).round() as i64 - sys.utc_offset_min as i64) * 60),
                    None => sys.now,
                };
                let txt = format.map(|f| format_time(&f, &t, &self.names));
                (t.seconds_of_day(), 0.0, 86400.0, Some(txt.unwrap_or_else(|| format_time("%H:%M:%S", &t, &self.names))))
            }
            Kind::Uptime { format } => (sys.uptime as f64, 0.0, 86400.0, Some(format_span(&format, sys.uptime))),
            Kind::Calc { formula } => {
                let v = calc::eval(&formula, &|n| self.measure_value(n)).unwrap_or(0.0);
                (v, 0.0, 1.0f64.max(v.abs()), None)
            }
            Kind::Str { text } => {
                let t = self.measure_refs(&text);
                (t.trim().parse().unwrap_or(0.0), 0.0, 1.0, Some(t))
            }
            Kind::Media(w) => {
                let m = sys.media.as_ref();
                match w {
                    MediaWhat::Title => (0.0, 0.0, 1.0, Some(m.map(|m| m.title.clone()).unwrap_or_default())),
                    MediaWhat::Artist => (0.0, 0.0, 1.0, Some(m.map(|m| m.artist.clone()).unwrap_or_default())),
                    MediaWhat::Player => (0.0, 0.0, 1.0, Some(m.map(|m| m.player.clone()).unwrap_or_default())),
                    MediaWhat::Progress => {
                        let p = m.filter(|m| m.duration > 0.0).map(|m| (m.position / m.duration * 100.0).clamp(0.0, 100.0)).unwrap_or(0.0);
                        (p, 0.0, 100.0, None)
                    }
                    MediaWhat::Position => {
                        let p = m.map(|m| m.position).unwrap_or(0.0);
                        (p, 0.0, m.map(|m| m.duration).unwrap_or(1.0).max(1.0), Some(if m.is_some() { clock_span(p) } else { String::new() }))
                    }
                    MediaWhat::Duration => {
                        let d = m.map(|m| m.duration).unwrap_or(0.0);
                        (d, 0.0, d.max(1.0), Some(if m.is_some() && d > 0.0 { clock_span(d) } else { String::new() }))
                    }
                    MediaWhat::State => (m.map(|m| if m.playing { 1.0 } else { 2.0 }).unwrap_or(0.0), 0.0, 2.0, None),
                    MediaWhat::Cover => (0.0, 0.0, 1.0, Some(if m.and_then(|m| m.art.as_ref()).is_some() { COVER.into() } else { String::new() })),
                }
            }
            Kind::Unsupported(_) => (0.0, 0.0, 1.0, None),
        }
    }

    /// The text a measure shows in a meter: its string, or its number
    /// formatted with the meter's options.
    pub fn measure_text(&self, i: usize, f: &NumFormat) -> String {
        let st = &self.states[i];
        if let Some(t) = &st.text {
            if !f.force_number {
                return t.clone();
            }
        }
        let v = if f.percentual { st.fraction() * 100.0 } else { st.value };
        format_number(v / f.scale, f.autoscale, f.decimals)
    }

    /// Replaces [MeasureName] (and [MeasureName:2], [MeasureName:%],
    /// [MeasureName:/1024,1]) with measure values. Other brackets stay.
    pub fn measure_refs(&self, s: &str) -> String {
        if !s.contains('[') {
            return s.to_string();
        }
        let mut out = String::new();
        let mut rest = s;
        while let Some(a) = rest.find('[') {
            out.push_str(&rest[..a]);
            let after = &rest[a + 1..];
            let Some(b) = after.find(']') else {
                out.push('[');
                rest = after;
                continue;
            };
            let inner = &after[..b];
            let (name, mods) = match inner.find(':') {
                Some(c) => (&inner[..c], Some(&inner[c + 1..])),
                None => (inner, None),
            };
            match self.measure_index(name.trim().trim_start_matches('&')) {
                Some(i) => {
                    let mut f = NumFormat { scale: 1.0, decimals: None, ..Default::default() };
                    if let Some(m) = mods {
                        f.force_number = true;
                        for part in m.split(',') {
                            let p = part.trim();
                            if p == "%" {
                                f.percentual = true;
                            } else if let Some(d) = p.strip_prefix('/') {
                                f.scale = d.parse().unwrap_or(1.0);
                            } else if let Ok(n) = p.parse::<usize>() {
                                f.decimals = Some(n);
                            }
                        }
                        if f.decimals.is_none() {
                            f.decimals = Some(0);
                        }
                    } else if self.states[i].text.is_none() {
                        // Bare [Measure] gives the plain number, as Rainmeter does.
                        let v = self.states[i].value;
                        out.push_str(&trim_float(v));
                        rest = &after[b + 1..];
                        continue;
                    }
                    out.push_str(&self.measure_text(i, &f));
                }
                None => {
                    out.push('[');
                    out.push_str(inner);
                    out.push(']');
                }
            }
            rest = &after[b + 1..];
        }
        out.push_str(rest);
        out
    }

    /// A meter's option after variables and measure references.
    pub fn opt(&self, meter: &str, key: &str) -> Option<String> {
        let v = self.section_opt(meter, key).or_else(|| {
            // MeterStyle: options from other sections, when the meter doesn't set them.
            let styles = self.section_opt(meter, "MeterStyle")?;
            styles.split('|').map(|s| self.subst(s.trim())).find_map(|st| self.section_opt(&st, key))
        })?;
        Some(self.measure_refs(&self.subst(&v)))
    }

    pub fn is_hidden(&self, meter: &str) -> bool {
        self.hidden.get(&meter.to_ascii_lowercase()).copied().unwrap_or(false)
    }

    /// Applies bangs that only change this skin. Returns the ones the app
    /// must handle, and whether anything changed on screen.
    pub fn apply(&mut self, bangs: Vec<Bang>) -> (Vec<Bang>, bool) {
        let mut rest = Vec::new();
        let mut changed = false;
        for b in bangs {
            match b {
                Bang::ShowMeter(m) | Bang::HideMeter(m) | Bang::ToggleMeter(m) if m == "*" => {
                    let _ = m;
                }
                Bang::ShowMeter(m) => {
                    self.hidden.insert(m.to_ascii_lowercase(), false);
                    changed = true;
                }
                Bang::HideMeter(m) => {
                    self.hidden.insert(m.to_ascii_lowercase(), true);
                    changed = true;
                }
                Bang::ToggleMeter(m) => {
                    let h = self.is_hidden(&m);
                    self.hidden.insert(m.to_ascii_lowercase(), !h);
                    changed = true;
                }
                Bang::SetVariable(k, v) => {
                    let v = self.subst(&v);
                    self.set_var(&k, &v);
                    self.build_measures();
                    changed = true;
                }
                Bang::SetOption(sec, k, v) => {
                    let sec_l = if sec.eq_ignore_ascii_case("skin") { "rainmeter".to_string() } else { sec.to_ascii_lowercase() };
                    self.overrides.insert((sec_l, k.to_ascii_lowercase()), v);
                    if self.measure_index(&sec).is_some() {
                        self.build_measures();
                    }
                    if k.eq_ignore_ascii_case("hidden") {
                        let h = self.opt(&sec, "Hidden").map(|v| truthy(&v)).unwrap_or(false);
                        self.hidden.insert(sec.to_ascii_lowercase(), h);
                    }
                    changed = true;
                }
                Bang::Redraw => changed = true,
                other => rest.push(other),
            }
        }
        (rest, changed)
    }
}

pub const COVER: &str = "::cover::";

fn power_what(s: &str) -> PowerWhat {
    match s.trim().to_ascii_lowercase().as_str() {
        "acline" | "plugged" => PowerWhat::Plugged,
        "status" | "charging" => PowerWhat::Charging,
        "lifetime" | "timeleft" => PowerWhat::TimeLeft,
        _ => PowerWhat::Percent,
    }
}

fn media_what(s: &str) -> MediaWhat {
    match s.trim().to_ascii_lowercase().as_str() {
        "artist" => MediaWhat::Artist,
        "player" | "app" => MediaWhat::Player,
        "progress" => MediaWhat::Progress,
        "position" => MediaWhat::Position,
        "duration" => MediaWhat::Duration,
        "state" | "status" => MediaWhat::State,
        "cover" | "albumart" => MediaWhat::Cover,
        _ => MediaWhat::Title,
    }
}

/// Substitute="a":"b","c":"d"
fn parse_substitute(s: &str) -> Vec<(String, String)> {
    let mut q = Vec::new();
    let mut cur = String::new();
    let mut inq = false;
    for c in s.chars() {
        match c {
            '"' | '\'' => {
                if inq {
                    q.push(std::mem::take(&mut cur));
                }
                inq = !inq;
            }
            _ if inq => cur.push(c),
            _ => {}
        }
    }
    q.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].clone(), c[1].clone())).collect()
}

fn apply_substitute(t: &str, subs: &[(String, String)]) -> String {
    let mut s = t.to_string();
    for (a, b) in subs {
        if a.is_empty() {
            if s.is_empty() {
                s = b.clone();
            }
        } else {
            s = s.replace(a.as_str(), b);
        }
    }
    s
}

#[derive(Clone, Debug, Default)]
pub struct NumFormat {
    pub percentual: bool,
    /// 0 off, 1 binary (1024), 2 decimal (1000).
    pub autoscale: u32,
    pub decimals: Option<usize>,
    pub scale: f64,
    pub force_number: bool,
}

fn trim_float(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.5}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Rainmeter-style numbers: AutoScale adds " k", " M", " G", " T" (or a
/// space for small values), so "%1B/s" reads "1.4 MB/s".
pub fn format_number(v: f64, autoscale: u32, decimals: Option<usize>) -> String {
    if autoscale == 0 {
        let d = decimals.unwrap_or(0);
        return format!("{v:.d$}");
    }
    let base = if autoscale == 2 { 1000.0 } else { 1024.0 };
    let units = ["", "k", "M", "G", "T"];
    let mut x = v;
    let mut u = 0;
    while x.abs() >= base && u < units.len() - 1 {
        x /= base;
        u += 1;
    }
    let d = decimals.unwrap_or(1);
    format!("{x:.d$} {}", units[u])
}

/// Splits an action like `[!SetOption A B "C D"][!Redraw]` or `["C:\x.exe"]`.
pub fn parse_bangs(s: &str) -> Vec<Bang> {
    let s = s.trim();
    let mut groups = Vec::new();
    if s.starts_with('[') {
        let mut depth = 0;
        let mut start = 0;
        let mut inq = false;
        for (i, c) in s.char_indices() {
            match c {
                '"' => inq = !inq,
                '[' if !inq => {
                    if depth == 0 {
                        start = i + 1;
                    }
                    depth += 1;
                }
                ']' if !inq => {
                    depth -= 1;
                    if depth == 0 {
                        groups.push(s[start..i].to_string());
                    }
                }
                _ => {}
            }
        }
    } else if !s.is_empty() {
        groups.push(s.to_string());
    }
    groups.into_iter().filter_map(|g| one_bang(g.trim())).collect()
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inq = false;
    let mut had = false;
    for c in s.chars() {
        match c {
            '"' => {
                inq = !inq;
                had = true;
            }
            c if c.is_whitespace() && !inq => {
                if had || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    had = false;
                }
            }
            c => cur.push(c),
        }
    }
    if had || !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn one_bang(g: &str) -> Option<Bang> {
    if g.is_empty() {
        return None;
    }
    if !g.starts_with('!') {
        // A program, file or address, maybe with arguments.
        let a = split_args(g);
        let target = a.first()?.clone();
        let rest = if g.starts_with('"') {
            let close = g[1..].find('"').map(|i| i + 2).unwrap_or(g.len());
            g[close..].trim().to_string()
        } else {
            g[target.len()..].trim().to_string()
        };
        return Some(Bang::Run(target, rest));
    }
    let a = split_args(&g[1..]);
    let name = a.first()?.to_ascii_lowercase();
    let arg = |i: usize| a.get(i).cloned().unwrap_or_default();
    let opt = |i: usize| a.get(i).cloned().filter(|s| !s.is_empty());
    Some(match name.as_str() {
        "refresh" => Bang::Refresh,
        "refreshapp" => Bang::RefreshApp,
        "unload" | "deactivateconfig" if a.len() <= 1 => Bang::Unload,
        "deactivateconfig" => Bang::DeactivateConfig(opt(1)),
        "activateconfig" => Bang::ActivateConfig(arg(1), opt(2)),
        "toggleconfig" => Bang::ToggleConfig(arg(1), opt(2)),
        "redraw" | "update" | "updatemeter" | "updatemeasure" | "updatemetergroup" => Bang::Redraw,
        "showmeter" => Bang::ShowMeter(arg(1)),
        "hidemeter" => Bang::HideMeter(arg(1)),
        "togglemeter" => Bang::ToggleMeter(arg(1)),
        "setvariable" => Bang::SetVariable(arg(1), arg(2)),
        "setoption" => Bang::SetOption(arg(1), arg(2), arg(3)),
        "commandmeasure" => Bang::Media(arg(2).to_ascii_lowercase()),
        "move" => Bang::Move(arg(1).parse().unwrap_or(0.0), arg(2).parse().unwrap_or(0.0)),
        "execute" => return parse_bangs(&g[8..]).into_iter().next(),
        _ => Bang::Unknown(name),
    })
}

/// Moves a date by whole seconds (for TimeZone=).
pub fn shift(t: DateTime, secs: i64) -> DateTime {
    let days = days_from_civil(t.year, t.month, t.day);
    let total = days * 86400 + t.seconds_of_day() as i64 + secs;
    let d = total.div_euclid(86400);
    let s = total.rem_euclid(86400);
    let (y, m, dd) = civil_from_days(d);
    DateTime {
        year: y,
        month: m,
        day: dd,
        weekday: ((d + 4).rem_euclid(7)) as u32,
        hour: (s / 3600) as u32,
        minute: ((s / 60) % 60) as u32,
        second: (s % 60) as u32,
    }
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

/// Turns `util::color` into an option lookup that keeps working with
/// variables already replaced.
pub fn opt_color(e: &Engine, meter: &str, key: &str) -> Option<util::Rgba> {
    e.opt(meter, key).and_then(|v| util::color(&v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysdata::{Disk, Media};

    fn engine(text: &str) -> Engine {
        let ctx = Context { config: "Test".into(), file: "Test.ini".into(), screen: (1920, 1080), ..Default::default() };
        Engine::from_ini(ctx, ini::parse(text), Names::default())
    }

    fn sys() -> SysData {
        SysData {
            cpu: 37.0,
            mem_total: 16.0 * 1073741824.0,
            mem_used: 9.0 * 1073741824.0,
            disks: vec![("C:".into(), Disk { total: 500e9, free: 125e9 })],
            net_in: 1.5 * 1048576.0,
            now: DateTime { year: 2026, month: 12, day: 19, weekday: 6, hour: 21, minute: 4, second: 9 },
            utc_offset_min: 300,
            media: Some(Media { title: "Song".into(), artist: "Band".into(), playing: true, position: 61.0, duration: 200.0, ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn variables_nest_and_builtins() {
        let e = engine("[Variables]\nA=1\nB=#A#2\nColor=#B#,#A#\n");
        assert_eq!(e.subst("x#Color#y"), "x12,1y");
        assert_eq!(e.subst("#Missing# # #A#"), "#Missing# # 1");
        assert_eq!(e.subst("#SCREENAREAWIDTH#"), "1920");
        assert_eq!(e.subst("a#CRLF#b"), "a\nb");
    }

    #[test]
    fn measures_read_and_format() {
        let mut e = engine(
            "[MeasureCPU]\nMeasure=CPU\n[MeasureRAM]\nMeasure=PhysicalMemory\n[MeasureDisk]\nMeasure=FreeDiskSpace\nDrive=C:\nInvertMeasure=1\n\
             [MeasureNet]\nMeasure=NetIn\n[MeasureTime]\nMeasure=Time\nFormat=%H:%M\n[MeasureCalc]\nMeasure=Calc\nFormula=MeasureCPU * 2\n\
             [MeasureSong]\nMeasure=Plugin\nPlugin=NowPlaying\nPlayerType=TITLE\n[MeasureProg]\nMeasure=NowPlaying\nPlayerType=Progress\n\
             [MeasureTokyo]\nMeasure=Time\nFormat=%H:%M %a\nTimeZone=9\n[MeasureWeb]\nMeasure=WebParser\n",
        );
        e.update(&sys());
        let pct = NumFormat { percentual: true, scale: 1.0, ..Default::default() };
        let plain = NumFormat { scale: 1.0, ..Default::default() };
        let auto = NumFormat { autoscale: 1, scale: 1.0, ..Default::default() };
        assert_eq!(e.measure_text(e.measure_index("MeasureCPU").unwrap(), &plain), "37");
        assert_eq!(e.measure_text(e.measure_index("measureram").unwrap(), &pct), "56");
        assert_eq!(e.measure_text(e.measure_index("MeasureDisk").unwrap(), &pct), "75");
        assert_eq!(e.measure_text(e.measure_index("MeasureNet").unwrap(), &auto), "1.5 M");
        assert_eq!(e.measure_text(e.measure_index("MeasureTime").unwrap(), &plain), "21:04");
        assert_eq!(e.measure_value("MeasureCalc"), Some(74.0));
        assert_eq!(e.measure_text(e.measure_index("MeasureSong").unwrap(), &plain), "Song");
        assert!((e.measure_value("MeasureProg").unwrap() - 30.5).abs() < 0.01);
        assert_eq!(e.measure_text(e.measure_index("MeasureTokyo").unwrap(), &plain), "01:04 Sun");
        assert_eq!(e.errors.len(), 1);
        assert!(e.needs().cpu && e.needs().media && e.needs().disks == vec!["C:".to_string()]);
    }

    #[test]
    fn measure_references_in_text() {
        let mut e = engine("[MeasureCPU]\nMeasure=CPU\n[M]\nMeter=String\nText=CPU [MeasureCPU]% ([MeasureCPU:1]) [Nope]\n");
        e.update(&sys());
        assert_eq!(e.opt("M", "Text").unwrap(), "CPU 37% (37.0) [Nope]");
    }

    #[test]
    fn meter_styles_and_overrides() {
        let mut e = engine("[Style]\nFontColor=1,2,3\nFontSize=20\n[M]\nMeter=String\nMeterStyle=Style\nFontSize=12\n");
        assert_eq!(e.opt("M", "FontColor").unwrap(), "1,2,3");
        assert_eq!(e.opt("M", "FontSize").unwrap(), "12");
        let (rest, changed) = e.apply(parse_bangs("[!SetOption M FontSize 30][!HideMeter M][!Refresh]"));
        assert!(changed);
        assert_eq!(rest, vec![Bang::Refresh]);
        assert_eq!(e.opt("M", "FontSize").unwrap(), "30");
        assert!(e.is_hidden("m"));
        e.apply(vec![Bang::ToggleMeter("M".into())]);
        assert!(!e.is_hidden("M"));
    }

    #[test]
    fn bang_parsing() {
        assert_eq!(parse_bangs("[\"C:\\Program Files\\x.exe\" -a]"), vec![Bang::Run("C:\\Program Files\\x.exe".into(), "-a".into())]);
        assert_eq!(parse_bangs("[https://example.com]"), vec![Bang::Run("https://example.com".into(), String::new())]);
        assert_eq!(
            parse_bangs("[!SetVariable Name \"two words\"][!CommandMeasure MeasureNP \"PlayPause\"]"),
            vec![Bang::SetVariable("Name".into(), "two words".into()), Bang::Media("playpause".into())]
        );
        assert_eq!(parse_bangs("!Refresh"), vec![Bang::Refresh]);
        assert_eq!(parse_bangs("[!ActivateConfig \"Glass\\Clock\" \"Clock.ini\"]"), vec![Bang::ActivateConfig("Glass\\Clock".into(), Some("Clock.ini".into()))]);
    }

    #[test]
    fn numbers_and_dates() {
        assert_eq!(format_number(1536.0, 1, None), "1.5 k");
        assert_eq!(format_number(512.0, 1, Some(0)), "512 ");
        assert_eq!(format_number(2.5e9, 2, Some(2)), "2.50 G");
        assert_eq!(format_number(3.14159, 0, Some(2)), "3.14");
        let t = DateTime { year: 2024, month: 2, day: 28, weekday: 3, hour: 23, minute: 0, second: 0 };
        let s = shift(t, 3600 * 26);
        assert_eq!((s.year, s.month, s.day, s.hour, s.weekday), (2024, 3, 1, 1, 5));
        assert_eq!(apply_substitute("Spotify", &parse_substitute("\"Spotify\":\"Music\",\"\":\"Nothing\"")), "Music");
        assert_eq!(apply_substitute("", &parse_substitute("\"\":\"Nothing playing\"")), "Nothing playing");
    }
}

#[cfg(test)]
mod subst_tests {
    use super::*;
    #[test]
    fn empty_title_gets_substitute() {
        let ctx = Context { config: "T".into(), file: "T.ini".into(), ..Default::default() };
        let mut e = Engine::from_ini(ctx, ini::parse("[M]\nMeasure=NowPlaying\nPlayerType=Title\nSubstitute=\"\":\"Nothing playing\"\n[T]\nMeter=String\nMeasureName=M\n"), Names::default());
        e.update(&SysData::default());
        assert_eq!(e.states[0].text.as_deref(), Some("Nothing playing"), "{:?}", e.measures[0].substitute);
    }
}
