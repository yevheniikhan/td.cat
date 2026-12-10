//! Font discovery and measurement for overlay typesetting.
//!
//! Strategy from the concept, layer 7: (1) use the original family if a full version is
//! installed; (2) otherwise a metrically compatible face with Cyrillic coverage
//! (Liberation/Tinos/Arimo for Times/Arial, DejaVu, Noto, PT); (3) report every character
//! the chosen face cannot render.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use tdcat_ir::Style;

#[derive(Clone, Debug)]
pub struct Face {
    /// File stem, used as the cache key.
    pub key: String,
    pub path: PathBuf,
    pub bytes: Arc<Vec<u8>>,
    pub serif: bool,
    pub mono: bool,
    pub bold: bool,
    pub italic: bool,
}

impl Face {
    pub fn from_file(path: &Path) -> Option<Face> {
        let bytes = std::fs::read(path).ok()?;
        ttf_parser::Face::parse(&bytes, 0).ok()?;
        let stem = path.file_stem()?.to_string_lossy().to_string();
        let l = stem.to_lowercase();
        Some(Face {
            key: stem,
            path: path.to_path_buf(),
            serif: ["times", "serif", "georgia", "cambria", "garamond", "tinos", "pt_serif", "ptserif", "noto serif", "notoserif"]
                .iter()
                .any(|k| l.contains(k))
                && !l.contains("sans"),
            mono: ["mono", "cour", "consola", "cousine"].iter().any(|k| l.contains(k)),
            bold: l.contains("bold")
                || ["arialbd", "arialbi", "timesbd", "timesbi", "calibrib", "calibriz", "segoeuib", "courbd", "courbi"].contains(&l.as_str()),
            italic: l.contains("italic")
                || l.contains("oblique")
                || ["ariali", "arialbi", "timesi", "timesbi", "calibrii", "calibriz", "couri", "courbi"].contains(&l.as_str()),
            bytes: Arc::new(bytes),
        })
    }

    fn with<R>(&self, f: impl FnOnce(&ttf_parser::Face) -> R) -> R {
        let face = ttf_parser::Face::parse(&self.bytes, 0).expect("validated at load");
        f(&face)
    }

    /// Advance width of `text` at `size` pt.
    pub fn measure(&self, text: &str, size: f32) -> f32 {
        self.with(|f| {
            let upem = f.units_per_em() as f32;
            let notdef = f.glyph_hor_advance(ttf_parser::GlyphId(0)).unwrap_or(500) as f32;
            text.chars().map(|c| f.glyph_index(c).and_then(|g| f.glyph_hor_advance(g)).map(|a| a as f32).unwrap_or(notdef)).sum::<f32>() * size / upem
        })
    }

    /// Characters the face has no glyph for (whitespace and controls ignored).
    pub fn missing_glyphs(&self, text: &str) -> Vec<char> {
        self.with(|f| {
            let mut v: Vec<char> = text.chars().filter(|c| !c.is_whitespace() && !c.is_control() && f.glyph_index(*c).is_none()).collect();
            v.sort_unstable();
            v.dedup();
            v
        })
    }
}

/// The faces available for typesetting.
#[derive(Clone, Debug, Default)]
pub struct FontSet {
    pub faces: Vec<Face>,
    /// A user-forced face (always used when set).
    pub forced: Option<Face>,
}

/// Font directories of the current platform plus `fonts/` next to the executable.
pub fn font_dirs() -> Vec<PathBuf> {
    let mut v = vec![];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            v.push(d.join("fonts"));
        }
    }
    if let Ok(w) = std::env::var("WINDIR") {
        v.push(PathBuf::from(w).join("Fonts"));
    }
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        v.push(PathBuf::from(l).join("Microsoft").join("Windows").join("Fonts"));
    }
    v.push(PathBuf::from("C:\\Windows\\Fonts"));
    for d in [
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/truetype/liberation",
        "/usr/share/fonts/truetype/liberation2",
        "/usr/share/fonts/truetype/crosextra",
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/TTF",
        "/usr/share/fonts/dejavu",
        "/System/Library/Fonts/Supplemental",
        "/Library/Fonts",
    ] {
        v.push(PathBuf::from(d));
    }
    v
}

/// Preferred files, best first. All of them cover Cyrillic.
const PREFERRED: &[&str] = &[
    // Windows (metric originals)
    "arial.ttf",
    "arialbd.ttf",
    "ariali.ttf",
    "arialbi.ttf",
    "times.ttf",
    "timesbd.ttf",
    "timesi.ttf",
    "timesbi.ttf",
    "calibri.ttf",
    "calibrib.ttf",
    "calibrii.ttf",
    "cambria.ttc",
    "segoeui.ttf",
    "segoeuib.ttf",
    "cour.ttf",
    "courbd.ttf",
    // Metric-compatible open fonts
    "LiberationSans-Regular.ttf",
    "LiberationSans-Bold.ttf",
    "LiberationSans-Italic.ttf",
    "LiberationSans-BoldItalic.ttf",
    "LiberationSerif-Regular.ttf",
    "LiberationSerif-Bold.ttf",
    "LiberationSerif-Italic.ttf",
    "LiberationSerif-BoldItalic.ttf",
    "LiberationMono-Regular.ttf",
    "Arimo-Regular.ttf",
    "Arimo-Bold.ttf",
    "Tinos-Regular.ttf",
    "Tinos-Bold.ttf",
    "DejaVuSans.ttf",
    "DejaVuSans-Bold.ttf",
    "DejaVuSans-Oblique.ttf",
    "DejaVuSans-BoldOblique.ttf",
    "DejaVuSerif.ttf",
    "DejaVuSerif-Bold.ttf",
    "DejaVuSerif-Italic.ttf",
    "DejaVuSerif-BoldItalic.ttf",
    "DejaVuSansMono.ttf",
    "NotoSans-Regular.ttf",
    "NotoSans-Bold.ttf",
    "NotoSerif-Regular.ttf",
    "NotoSerif-Bold.ttf",
    "Arial.ttf",
    "Arial Bold.ttf",
    "Times New Roman.ttf",
    "Times New Roman Bold.ttf",
];

impl FontSet {
    /// Discover usable faces. `forced` overrides everything (e.g. a corporate font).
    pub fn discover(forced: Option<&Path>) -> FontSet {
        let mut faces = vec![];
        let mut seen = std::collections::HashSet::new();
        for d in font_dirs() {
            for name in PREFERRED {
                let p = d.join(name);
                if p.exists() && seen.insert(name.to_lowercase()) {
                    if let Some(f) = Face::from_file(&p) {
                        faces.push(f);
                    }
                }
            }
            // Any other TTF in the app-local fonts dir.
            if d.ends_with("fonts") {
                if let Ok(rd) = std::fs::read_dir(&d) {
                    for e in rd.flatten() {
                        let p = e.path();
                        if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("ttf") || x.eq_ignore_ascii_case("otf")) {
                            if let Some(f) = Face::from_file(&p) {
                                if seen.insert(f.key.to_lowercase()) {
                                    faces.push(f);
                                }
                            }
                        }
                    }
                }
            }
        }
        FontSet { faces, forced: forced.and_then(Face::from_file) }
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty() && self.forced.is_none()
    }

    /// Choose the face for a style: forced → same family installed → serif/sans/mono class,
    /// matching weight and slant where available.
    pub fn pick(&self, st: &Style) -> &Face {
        if let Some(f) = &self.forced {
            return f;
        }
        let fam = st.font_family.as_deref().unwrap_or("").split('+').last().unwrap_or("").to_lowercase().replace(['-', ' ', ','], "");
        let serif = ["times", "serif", "roman", "georgia", "cambria", "garamond", "minion", "palatino", "tinos", "book"].iter().any(|k| fam.contains(k))
            && !fam.contains("sans");
        let mono = ["courier", "mono", "consol"].iter().any(|k| fam.contains(k));
        let bold = st.bold || fam.contains("bold") || fam.contains("black") || fam.contains("heavy");
        let italic = st.italic || fam.contains("italic") || fam.contains("oblique");
        // Same family installed (e.g. Calibri on Windows).
        let base = fam.split("bold").next().unwrap_or("").split("italic").next().unwrap_or("").trim_end_matches("mt").trim_end_matches("ps").to_string();
        if base.len() >= 4 {
            if let Some(f) = self
                .faces
                .iter()
                .filter(|f| f.key.to_lowercase().replace(['-', ' '], "").starts_with(&base[..base.len().min(5)]))
                .min_by_key(|f| (f.bold != bold) as u8 * 2 + (f.italic != italic) as u8)
            {
                return f;
            }
        }
        // Metric-compatible preference within a class (Arial ≈ Helvetica, Times, Courier).
        let rank = |f: &Face| -> u8 {
            let k = f.key.to_lowercase().replace(['-', ' ', '_'], "");
            let order: &[&str] = if mono {
                &["cour", "liberationmono", "cousine", "dejavusansmono"]
            } else if serif {
                &["times", "liberationserif", "tinos", "dejavuserif", "notoserif"]
            } else {
                &["arial", "liberationsans", "arimo", "dejavusans", "notosans", "segoeui", "calibri"]
            };
            order.iter().position(|o| k.starts_with(o)).map(|p| p as u8).unwrap_or(9)
        };
        self.faces
            .iter()
            .min_by_key(|f| {
                ((f.mono != mono) as u16 * 8 + (f.serif != serif) as u16 * 4 + (f.bold != bold) as u16 * 2 + (f.italic != italic) as u16) * 16 + rank(f) as u16
            })
            .expect("FontSet::pick on an empty set; check FontSet::is_empty first")
    }
}
