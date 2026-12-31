//! `cargo xtask guest-web`: the page a guest joins a meeting on (docs/MEETINGS.md, task T370l), as the folder that the
//! guest entrance serves.
//!
//! The program is `apps/crewcraft-guest-web`, compiled for WebAssembly. `wasm-bindgen` writes the JavaScript that a
//! browser needs around it, from the functions of the browser that the program names; none of it is written by hand or
//! kept in this repository.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use crewcraft_theme::{COLOR_TOKENS, DEFAULT_THEME_ID, Palette, Variant, builtin_themes};
use wasm_bindgen_cli_support::Bindgen;

use crate::{Context, Error, Result, archive, dist, notices};

pub const USAGE: &str = "\
usage: cargo xtask guest-web --out <folder>

Builds the page on which guests join a meeting in their browser, for `page` in the server's guest-lab.toml
(docs/MEETINGS.md). It needs clang and Rust's wasm32-unknown-unknown target.";

const PACKAGE: &str = "crewcraft-guest-web";
const TARGET: &str = "wasm32-unknown-unknown";
/// The program's name on the page, which `page/index.html` loads.
const APP: &str = "app";

/// The colours of CrewCraft's own theme, for a page that follows the device unless a person chose.
pub fn theme_css() -> Result<String> {
    let themes = builtin_themes();
    let theme = themes.iter().find(|theme| theme.id == DEFAULT_THEME_ID).ok_or_else(|| Error::new("there is no theme to take the colors from"))?;
    let colors = |palette: &Palette| {
        COLOR_TOKENS.iter().filter_map(|token| Some((token, palette.get(token)?))).fold(String::new(), |mut out, (token, color)| {
            let _ = write!(out, " --{token}: {};", color.to_hex());
            out
        })
    };
    let (light, dark) = (colors(theme.palette(Variant::Light)), colors(theme.palette(Variant::Dark)));
    Ok(format!(
        ":root {{ color-scheme: light;{light} }}\n\
         :root[data-theme=\"dark\"] {{ color-scheme: dark;{dark} }}\n\
         @media (prefers-color-scheme: dark) {{ :root:not([data-theme=\"light\"]) {{ color-scheme: dark;{dark} }} }}\n"
    ))
}

fn build(root: &Path) -> Result<PathBuf> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .current_dir(root)
        .args(["build", "--release", "--locked", "-p", PACKAGE, "--target", TARGET])
        // A visitor waits for it.
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "s")
        .env("CARGO_PROFILE_RELEASE_LTO", "fat")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
        .status()
        .context(|| "running cargo build".to_string())?;
    if !status.success() {
        return Err(Error::new(format!("cargo build of {PACKAGE} failed ({status})")));
    }
    Ok(dist::target_dir(root).join(TARGET).join("release").join(format!("{PACKAGE}.wasm")))
}

/// Everything the browser loads, by name.
fn files(root: &Path) -> Result<Vec<(&'static str, Vec<u8>)>> {
    let program = build(root)?;
    let binding = |error| Error::new(format!("binding {} to the browser: {error:#}", program.display()));
    let mut output = Bindgen::new()
        .input_path(&program)
        .out_name(APP)
        .web(true)
        .map_err(binding)?
        .omit_default_module_path(false)
        .typescript(false)
        .remove_name_section(true)
        .remove_producers_section(true)
        .generate_output()
        .map_err(binding)?;
    // What it writes waits to be started by a page's own script. This page has none.
    let glue = format!("{}\n__wbg_init();\n", output.js());
    let page = root.join("apps").join(PACKAGE).join("page");
    Ok(vec![
        ("app.js", glue.into_bytes()),
        ("app_bg.wasm", output.wasm_mut().emit_wasm()),
        ("theme.css", theme_css()?.into_bytes()),
        ("style.css", dist::read(&page.join("style.css"))?),
        ("licenses.txt", notices::for_targets(root, PACKAGE, &[TARGET])?),
        ("rust-library-licenses.html", notices::rust_library(root)?),
    ])
}

/// Runs `cargo xtask guest-web`.
pub fn run(args: &[String]) -> Result<()> {
    let [flag, out] = args else { return Err(Error::new(USAGE)) };
    if flag != "--out" {
        return Err(Error::new(USAGE));
    }
    let root = dist::workspace_root()?;
    let (out, files) = (PathBuf::from(out), files(&root)?);
    let folder = out.join(APP);
    fs::create_dir_all(&folder).context(|| format!("making {}", folder.display()))?;
    let write = |path: PathBuf, bytes: &[u8]| {
        println!("{:>9} {}", bytes.len(), path.display());
        fs::write(&path, bytes).context(|| format!("writing {}", path.display()))
    };
    for (name, bytes) in files {
        write(folder.join(format!("{name}.gz")), &archive::gzip(&bytes)?)?;
    }
    write(out.join("index.html"), &dist::read(&root.join("apps").join(PACKAGE).join("page/index.html"))?)
}
