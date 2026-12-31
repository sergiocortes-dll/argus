// Scanning every system font costs ~1 s on Windows; a curated set is loaded first.

use glyphon::FontSystem;
use glyphon::fontdb::Database;

#[cfg(windows)]
const MONOSPACE: &[&str] = &["Cascadia Mono", "Consolas", "Courier New"];
#[cfg(target_os = "macos")]
const MONOSPACE: &[&str] = &["SF Mono", "Menlo", "Monaco"];
#[cfg(not(any(windows, target_os = "macos")))]
const MONOSPACE: &[&str] = &["DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono"];

#[cfg(windows)]
const SANS: &[&str] = &["Segoe UI", "Arial"];
#[cfg(target_os = "macos")]
const SANS: &[&str] = &["SF Pro Text", "Helvetica Neue", "Helvetica", "Arial"];
#[cfg(not(any(windows, target_os = "macos")))]
const SANS: &[&str] = &["Inter", "Noto Sans", "DejaVu Sans", "Liberation Sans"];

#[cfg(windows)]
const CURATED: &[&str] = &[
    "CascadiaMono.ttf",
    "consola.ttf",
    "consolab.ttf",
    "consolai.ttf",
    "consolaz.ttf",
    "segoeui.ttf",
    "segoeuib.ttf",
    "seguiemj.ttf",
    "seguisym.ttf",
    "seguihis.ttf",
    "YuGothM.ttc",
    "malgun.ttf",
    "msyh.ttc",
    "Nirmala.ttc",
];

pub(crate) fn font_system(family: Option<&str>) -> (FontSystem, bool) {
    let mut db = Database::new();
    load_curated(&mut db);
    let missing = match family {
        Some(name) => !has_family(&db, name),
        None => !MONOSPACE.iter().any(|f| has_family(&db, f)),
    };
    if missing {
        db.load_system_fonts();
    }
    if let Some(mono) = MONOSPACE.iter().find(|f| has_family(&db, f)) {
        db.set_monospace_family(*mono);
    }
    if let Some(sans) = SANS.iter().find(|f| has_family(&db, f)) {
        db.set_sans_serif_family(*sans);
    }
    log::info!("fonts loaded: {} faces", db.len());
    let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_owned());
    (FontSystem::new_with_locale_and_db(locale, db), missing)
}

pub(crate) fn ensure_family(fonts: &mut FontSystem, family: &str, all_loaded: &mut bool) {
    if has_family(fonts.db(), family) {
        return;
    }
    if !*all_loaded {
        *all_loaded = true;
        fonts.db_mut().load_system_fonts();
        log::info!("fonts loaded: {} faces", fonts.db().len());
    }
    if !has_family(fonts.db(), family) {
        log::warn!("font family {family:?} not found, using fallback");
    }
}

fn has_family(db: &Database, name: &str) -> bool {
    db.faces().any(|face| {
        face.families
            .iter()
            .any(|(f, _)| f.eq_ignore_ascii_case(name))
    })
}

#[cfg(windows)]
fn load_curated(db: &mut Database) {
    let Some(windir) = std::env::var_os("WINDIR") else {
        return;
    };
    let dir = std::path::Path::new(&windir).join("Fonts");
    for file in CURATED {
        let path = dir.join(file);
        if path.is_file()
            && let Err(e) = db.load_font_file(&path)
        {
            log::warn!("load font {}: {e}", path.display());
        }
    }
}

#[cfg(not(windows))]
fn load_curated(_db: &mut Database) {}
