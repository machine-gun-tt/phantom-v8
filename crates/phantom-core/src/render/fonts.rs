//! OS-isolated font registry backed by `fontdb`.
//! Strictly forbids `load_system_fonts()` to guarantee identical rendering on Windows & Linux.

use std::path::{Path, PathBuf};

use fontdb::Database;

use crate::profile::OsKind;

/// Isolated font database loaded exclusively from `assets/fonts/{win11,win10,macos}/`.
pub struct FontRegistry {
    db: Database,
    os_dir_name: &'static str,
}

impl FontRegistry {
    /// Creates an empty `FontRegistry` for `os` and loads fonts only from `base_assets_dir/<os_subdir>`.
    /// Never calls `Database::load_system_fonts()`.
    pub fn load_isolated(base_assets_dir: &Path, os: OsKind) -> Self {
        let os_dir_name = match os {
            OsKind::Windows => "win11",
            OsKind::MacOS => "macos",
            OsKind::Linux | OsKind::Android | OsKind::IOS => "win10",
        };
        let mut db = Database::new();
        let target_dir: PathBuf = base_assets_dir.join(os_dir_name);
        if target_dir.is_dir() {
            db.load_fonts_dir(&target_dir);
        }
        Self { db, os_dir_name }
    }

    /// Returns the OS font subdirectory name.
    pub fn os_dir_name(&self) -> &'static str {
        self.os_dir_name
    }

    /// Number of loaded font faces.
    pub fn face_count(&self) -> usize {
        self.db.faces().count()
    }

    /// Returns whether a font family is available in this isolated registry.
    pub fn has_family(&self, family: &str) -> bool {
        self.db.faces().any(|f| {
            f.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(family))
        })
    }
}
