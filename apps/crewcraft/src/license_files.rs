//! Finds the license files this app's package came with (T471): `cargo xtask dist` puts them into every package
//! (docs/RELEASE.md, "License files"), each kind in its own place beside the program.
//!
//! Called by `app::DesktopApp` for the About dialog and by `main.rs` for `crewcraft licenses`. On Android they are inside the
//! package itself, and the app there reads them its own way.

use std::path::{Path, PathBuf};

/// Where the packages keep the files, for a program in `dir`.
fn folders(dir: &Path) -> [PathBuf; 6] {
    [
        // The .deb, and the AppImage with the runtime's own beside it.
        dir.join("../share/doc/crewcraft"),
        dir.join("usr/share/doc/crewcraft"),
        dir.join("usr/share/licenses"),
        // CrewCraft.app on a Mac and on an iPhone.
        dir.join("../Resources/licenses"),
        dir.join("licenses"),
        // The Windows installer: beside the program.
        dir.to_path_buf(),
    ]
}

/// The file called `name` in the package of the program in `dir`.
pub fn read_beside(dir: &Path, name: &str) -> Option<String> {
    let there = folders(dir).into_iter().flat_map(|folder| [folder.join(name), folder.join(format!("{name}.txt"))]);
    there.into_iter().find_map(|path| std::fs::read(path).ok()).map(|data| String::from_utf8_lossy(&data).into_owned())
}

/// The file called `name` in this program's own package.
pub fn read(name: &str) -> Option<String> {
    read_beside(std::env::current_exe().ok()?.parent()?, name)
}
