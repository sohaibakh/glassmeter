//! Fonts by family name (FontFace=), from the system or from files a skin
//! brings along (LocalFont=). One text engine per family, with fallback
//! fonts for other scripts and emoji.

use crate::text::{FontSet, TextEngine};
use rustybuzz::ttf_parser::{name_id, Face};
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Style {
    Regular,
    Bold,
    Semibold,
    Light,
}

pub type FontData = (&'static [u8], u32);

/// Where installed fonts come from (the Windows font folder, or test fonts).
pub trait FontSource {
    fn find(&mut self, family: &str, style: Style) -> Option<FontData>;
    fn fallbacks(&mut self) -> Vec<FontData>;
    fn default_family(&self) -> String;
}

struct Local {
    family: String,
    sub: String,
    data: FontData,
}

pub struct Fonts {
    src: Box<dyn FontSource>,
    local: Vec<Local>,
    loaded_paths: Vec<std::path::PathBuf>,
    engines: HashMap<String, TextEngine>,
    fallbacks: Option<Vec<FontData>>,
}

fn names(face: &Face, id: u16) -> Vec<String> {
    face.names().into_iter().filter(|n| n.name_id == id).filter_map(|n| n.to_string()).collect()
}

impl Fonts {
    pub fn new(src: Box<dyn FontSource>) -> Fonts {
        Fonts { src, local: Vec::new(), loaded_paths: Vec::new(), engines: HashMap::new(), fallbacks: None }
    }

    /// Adds a font file a skin ships. Its family name comes from the file.
    pub fn add_local(&mut self, path: &Path) -> bool {
        if self.loaded_paths.iter().any(|p| p == path) {
            return true;
        }
        let Ok(bytes) = std::fs::read(path) else { return false };
        let data: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        let count = rustybuzz::ttf_parser::fonts_in_collection(data).unwrap_or(1);
        let mut any = false;
        for i in 0..count {
            let Ok(face) = Face::parse(data, i) else { continue };
            let fam = names(&face, name_id::TYPOGRAPHIC_FAMILY).into_iter().chain(names(&face, name_id::FAMILY)).collect::<Vec<_>>();
            let sub = names(&face, name_id::TYPOGRAPHIC_SUBFAMILY).into_iter().chain(names(&face, name_id::SUBFAMILY)).next().unwrap_or_default();
            for f in fam {
                self.local.push(Local { family: f.to_ascii_lowercase(), sub: sub.to_ascii_lowercase(), data: (data, i) });
            }
            // The full name works too ("Inter Light").
            for f in names(&face, name_id::FULL_NAME) {
                self.local.push(Local { family: f.to_ascii_lowercase(), sub: "regular".into(), data: (data, i) });
            }
            any = true;
        }
        if any {
            self.loaded_paths.push(path.to_path_buf());
            self.engines.clear();
        }
        any
    }

    fn local_find(&self, family: &str, style: Style) -> Option<FontData> {
        let fam = family.to_ascii_lowercase();
        let want: &[&str] = match style {
            Style::Regular => &["regular", "normal", "book", "roman"],
            Style::Bold => &["bold"],
            Style::Semibold => &["semibold", "semi bold", "demibold", "medium"],
            Style::Light => &["light", "extralight", "thin"],
        };
        self.local.iter().find(|l| l.family == fam && want.contains(&l.sub.as_str())).map(|l| l.data).or_else(|| {
            if style == Style::Regular {
                self.local.iter().find(|l| l.family == fam).map(|l| l.data)
            } else {
                None
            }
        })
    }

    fn find(&mut self, family: &str, style: Style) -> Option<FontData> {
        self.local_find(family, style).or_else(|| self.src.find(family, style))
    }

    /// The text engine for a family; unknown families use the default one.
    pub fn engine(&mut self, family: &str) -> &mut TextEngine {
        let key = family.trim().to_ascii_lowercase();
        if !self.engines.contains_key(&key) {
            let fb = match &self.fallbacks {
                Some(f) => f.clone(),
                None => {
                    let f = self.src.fallbacks();
                    self.fallbacks = Some(f.clone());
                    f
                }
            };
            let def = self.src.default_family();
            let regular = self.find(family, Style::Regular).or_else(|| self.find(&def, Style::Regular));
            let bold = self
                .find(family, Style::Bold)
                .or_else(|| self.find(family, Style::Semibold))
                .or_else(|| if regular.is_some() && self.find(family, Style::Regular).is_some() { None } else { self.find(&def, Style::Bold) });
            let light = self.find(family, Style::Light);
            let mut reg: Vec<FontData> = regular.into_iter().collect();
            reg.extend(fb.iter().copied());
            let set = FontSet::from_static(reg, bold.into_iter().collect(), light.into_iter().collect());
            self.engines.insert(key.clone(), TextEngine::new(set));
        }
        self.engines.get_mut(&key).unwrap()
    }

    /// Drops cached text images, after a refresh.
    pub fn forget(&mut self) {
        self.engines.clear();
    }
}

/// Fonts from a list of files, for the preview and tests.
pub struct FileFonts {
    pub families: Vec<(String, Style, String)>,
    pub fallback_files: Vec<String>,
    pub default: String,
}

impl FontSource for FileFonts {
    fn find(&mut self, family: &str, style: Style) -> Option<FontData> {
        let (_, _, path) = self.families.iter().find(|(f, s, _)| f.eq_ignore_ascii_case(family) && *s == style)?;
        let bytes = std::fs::read(path).ok()?;
        Some((Box::leak(bytes.into_boxed_slice()), 0))
    }

    fn fallbacks(&mut self) -> Vec<FontData> {
        self.fallback_files.iter().filter_map(|p| std::fs::read(p).ok()).map(|b| (&*Box::leak(b.into_boxed_slice()), 0)).collect()
    }

    fn default_family(&self) -> String {
        self.default.clone()
    }
}
