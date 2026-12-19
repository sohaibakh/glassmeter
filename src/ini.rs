//! Reading skin files: plain INI text, the same shape Rainmeter uses.
//!
//! Section and key names ignore case. Lines starting with `;` are comments.
//! A value wrapped in double quotes loses them. Files may be UTF-8 (with or
//! without a BOM) or UTF-16 LE, which is what Notepad saved for years.

#[derive(Clone, Debug, Default)]
pub struct Section {
    pub name: String,
    pub keys: Vec<(String, String)>,
}

impl Section {
    /// The last value for a key (a later line wins, as in Rainmeter).
    pub fn get(&self, key: &str) -> Option<&str> {
        self.keys.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: &str) {
        if let Some(e) = self.keys.iter_mut().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            e.1 = value.to_string();
        } else {
            self.keys.push((key.to_string(), value.to_string()));
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Ini {
    pub sections: Vec<Section>,
}

impl Ini {
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name.eq_ignore_ascii_case(name))
    }

    fn section_mut(&mut self, name: &str) -> &mut Section {
        if let Some(i) = self.sections.iter().position(|s| s.name.eq_ignore_ascii_case(name)) {
            &mut self.sections[i]
        } else {
            self.sections.push(Section { name: name.to_string(), keys: Vec::new() });
            self.sections.last_mut().unwrap()
        }
    }

    /// Adds an @Included file's sections. Keys go in front of the keys a
    /// section already has, so the skin's own values win over the include.
    pub fn merge(&mut self, other: Ini) {
        for s in other.sections {
            let dst = self.section_mut(&s.name);
            let mut keys = s.keys;
            keys.append(&mut dst.keys);
            dst.keys = keys;
        }
    }
}

/// Text from file bytes: UTF-16 LE or BE with a BOM, UTF-8 with or without
/// one, and otherwise Windows-1252 (old skins), byte for byte.
pub fn decode(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| cp1252(c)).collect(),
    }
}

fn cp1252(b: u8) -> char {
    const HI: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F,
        0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    if (0x80..0xA0).contains(&b) {
        char::from_u32(HI[(b - 0x80) as usize] as u32).unwrap_or('?')
    } else {
        b as char
    }
}

pub fn parse(text: &str) -> Ini {
    let mut ini = Ini::default();
    let mut cur: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && !line.contains('=') {
            let name = line[1..line.len() - 1].trim().to_string();
            if let Some(i) = ini.sections.iter().position(|s| s.name.eq_ignore_ascii_case(&name)) {
                cur = Some(i);
            } else {
                ini.sections.push(Section { name, keys: Vec::new() });
                cur = Some(ini.sections.len() - 1);
            }
            continue;
        }
        let Some(eq) = line.find('=') else { continue };
        let key = line[..eq].trim();
        if key.is_empty() {
            continue;
        }
        let mut value = line[eq + 1..].trim();
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') && !value[1..value.len() - 1].contains('"') {
            value = &value[1..value.len() - 1];
        }
        let idx = match cur {
            Some(i) => i,
            None => {
                // Keys before any section go into a nameless one, like Windows does.
                ini.sections.push(Section { name: String::new(), keys: Vec::new() });
                let i = ini.sections.len() - 1;
                cur = Some(i);
                i
            }
        };
        ini.sections[idx].keys.push((key.to_string(), value.to_string()));
    }
    ini
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keys_and_comments() {
        let ini = parse("; hello\n[Skin]\nUpdate = 500\n\n[MeasureCPU]\nMeasure=CPU\nText=\"  spaced  \"\n[skin]\nupdate=250\n");
        assert_eq!(ini.sections.len(), 2);
        assert_eq!(ini.section("SKIN").unwrap().get("Update"), Some("250"));
        assert_eq!(ini.section("MeasureCPU").unwrap().get("text"), Some("  spaced  "));
    }

    #[test]
    fn utf16_and_bom() {
        let s = "[A]\nk=ü";
        let mut b = vec![0xFF, 0xFE];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(parse(&decode(&b)).section("a").unwrap().get("K"), Some("ü"));
        let mut b8 = vec![0xEF, 0xBB, 0xBF];
        b8.extend_from_slice(s.as_bytes());
        assert_eq!(decode(&b8), s);
        assert_eq!(decode(&[b'a', 0x93, b'b', 0x94]), "a\u{201C}b\u{201D}");
    }

    #[test]
    fn values_with_equals_and_actions() {
        let ini = parse("[M]\nFormula=(1+2)=3\nLeftMouseUpAction=[\"C:\\x.exe\"]\n");
        let s = ini.section("m").unwrap();
        assert_eq!(s.get("formula"), Some("(1+2)=3"));
        assert_eq!(s.get("LeftMouseUpAction"), Some("[\"C:\\x.exe\"]"));
    }
}
