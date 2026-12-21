//! Document formats. Everything that depends on the format of a project lives behind
//! [`Toolchain`]: which files belong to it, what a new project and a new file contain, which
//! program builds it and how that program's output becomes readable diagnostics.
//!
//! The rest of the Model (queue, revisions, live editing, sharing, storage) never looks at the
//! format. A project's toolchain is chosen by the extension of its main document, so adding a
//! format means implementing [`Toolchain`] and listing it in [`TOOLCHAINS`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::build::NewDiagnostic;
use super::compiler::CompilerConfig;

pub mod latex;

/// Every available toolchain. The first one sets up new projects.
pub static TOOLCHAINS: &[&dyn Toolchain] = &[&latex::Latex];

/// Extensions accepted in every project, whatever its format.
pub const COMMON_EXTENSIONS: &[&str] = &["txt", "md"];

/// One document format and the compiler that builds it.
pub trait Toolchain: Sync {
    /// Name shown to people, such as `LaTeX`.
    fn name(&self) -> &'static str;
    /// Extension of a main document this toolchain builds, without the dot.
    fn main_extension(&self) -> &'static str;
    /// Extensions of this format's source files, the main extension included.
    fn source_extensions(&self) -> &'static [&'static str];
    /// Syntax mode the browser editor uses for these sources.
    fn editor_mode(&self) -> &'static str;
    /// Files of a new project as `(path, text)`; the first one is the main document.
    fn starter(&self) -> &'static [(&'static str, &'static str)];
    /// Initial text of a new source file.
    fn new_file_text(&self) -> &'static str;
    /// The compiler run for `job`. Time and output limits are added by the build executor.
    fn invocation(&self, job: &Job<'_>) -> Invocation;
    /// Where a successful run leaves the PDF.
    fn output(&self, job: &Job<'_>) -> PathBuf;
    /// The compiler's own log file, with the heading it gets in the stored build log.
    fn log_file(&self, job: &Job<'_>) -> Option<(&'static str, PathBuf)>;
    /// Readable diagnostics from the compiler's console output and the frozen sources
    /// (`(path, text)` of every source file of this format).
    fn diagnostics(&self, console: &str, sources: &[(String, String)]) -> Vec<NewDiagnostic>;
}

/// One build as a toolchain sees it.
#[derive(Debug, Clone, Copy)]
pub struct Job<'a> {
    /// The main document inside the build's temporary workspace.
    pub main: &'a Path,
    /// Directory the compiler writes into.
    pub out_dir: &'a Path,
    /// Programs and limits from the configuration.
    pub config: &'a CompilerConfig,
}

impl Job<'_> {
    /// File name of the main document without its extension.
    #[must_use]
    pub fn stem(&self) -> String {
        self.main
            .file_stem()
            .map_or_else(|| "main".to_owned(), |s| s.to_string_lossy().into_owned())
    }
}

/// A program and its exact arguments; never interpreted by a shell.
#[derive(Debug, Clone)]
pub struct Invocation {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
}

fn extension(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
}

/// The toolchain that builds a project whose main document is `path`.
#[must_use]
pub fn for_main(path: &str) -> Option<&'static dyn Toolchain> {
    let ext = extension(path)?;
    TOOLCHAINS
        .iter()
        .copied()
        .find(|t| t.main_extension() == ext)
}

/// The toolchain whose sources include `path`.
#[must_use]
pub fn for_source(path: &str) -> Option<&'static dyn Toolchain> {
    let ext = extension(path)?;
    TOOLCHAINS
        .iter()
        .copied()
        .find(|t| t.source_extensions().contains(&ext.as_str()))
}

/// The toolchain new projects use.
#[must_use]
pub fn default_toolchain() -> &'static dyn Toolchain {
    TOOLCHAINS[0]
}

/// Whether `path` has an extension some project may contain.
#[must_use]
pub fn is_allowed_file(path: &str) -> bool {
    extension(path).is_some_and(|ext| allowed_extensions().any(|e| e == ext))
}

/// Every accepted extension: those of each toolchain, then the common ones.
pub fn allowed_extensions() -> impl Iterator<Item = &'static str> {
    TOOLCHAINS
        .iter()
        .flat_map(|t| t.source_extensions().iter().copied())
        .chain(COMMON_EXTENSIONS.iter().copied())
}

/// Main-document extensions as a readable list, such as `.tex`.
#[must_use]
pub fn main_extensions_label() -> String {
    TOOLCHAINS
        .iter()
        .map(|t| format!(".{}", t.main_extension()))
        .collect::<Vec<_>>()
        .join(" or ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_document_picks_the_toolchain() {
        assert_eq!(for_main("main.tex").map(|t| t.name()), Some("LaTeX"));
        assert_eq!(
            for_main("chapters/Thesis.TEX").map(|t| t.name()),
            Some("LaTeX")
        );
        assert!(
            for_main("refs.bib").is_none(),
            "a bibliography is not a main document"
        );
        assert!(for_main("notes.md").is_none());
        assert!(for_main("Makefile").is_none());
    }

    #[test]
    fn sources_and_common_files_are_allowed() {
        assert_eq!(for_source("refs.bib").map(|t| t.name()), Some("LaTeX"));
        assert!(for_source("notes.md").is_none());
        assert!(is_allowed_file("notes.md"));
        assert!(is_allowed_file("style/my.sty"));
        assert!(!is_allowed_file("image.png"));
        assert!(!is_allowed_file("sections.d/README"));
    }
}
