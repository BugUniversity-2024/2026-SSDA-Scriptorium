//! LaTeX, built by Tectonic.
//!
//! Tectonic runs in `--untrusted` mode, so documents cannot run shell commands, and downloads
//! only the packages a document uses. With `[compiler] only_cached` it never downloads.

use std::path::PathBuf;

use super::{Invocation, Job, Toolchain};
use crate::model::build::NewDiagnostic;

pub mod diagnostics;

/// Name of the Tectonic program in `[compiler]` settings and on `PATH`.
pub const TECTONIC: &str = "tectonic";

const STARTER_MAIN: &str = r"\documentclass[11pt]{article}
\usepackage{amsmath}
\usepackage{booktabs}

\title{A Scriptorium Document}
\author{Your Team}
\date{\today}

\begin{document}
\maketitle

\input{sections/introduction}

\section{Results}
The relation between the measured quantities is
\begin{equation}
  E = mc^2 .
\end{equation}

\begin{table}[h]
  \centering
  \begin{tabular}{lr}
    \toprule
    Item & Value \\
    \midrule
    Builds & 3 \\
    Pages  & 1 \\
    \bottomrule
  \end{tabular}
  \caption{A small table.}
\end{table}

\end{document}
";

const STARTER_INTRODUCTION: &str = r"\section{Introduction}
This project is split into several files. Edit any file, save it, and press
\emph{Build} to typeset the whole document.
";

/// The LaTeX toolchain.
#[derive(Debug, Clone, Copy)]
pub struct Latex;

impl Toolchain for Latex {
    fn name(&self) -> &'static str {
        "LaTeX"
    }

    fn main_extension(&self) -> &'static str {
        "tex"
    }

    fn source_extensions(&self) -> &'static [&'static str] {
        &["tex", "bib", "sty", "cls", "bst"]
    }

    fn editor_mode(&self) -> &'static str {
        "stex"
    }

    fn starter(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("main.tex", STARTER_MAIN),
            ("sections/introduction.tex", STARTER_INTRODUCTION),
        ]
    }

    fn new_file_text(&self) -> &'static str {
        "% New file. Include it from the main file with \\input{...}.\n"
    }

    fn invocation(&self, job: &Job<'_>) -> Invocation {
        let mut args = vec![
            "--untrusted".into(),
            "--keep-logs".into(),
            "--outdir".into(),
            job.out_dir.as_os_str().to_owned(),
        ];
        if job.config.offline {
            args.push("--only-cached".into());
        }
        args.push(job.main.as_os_str().to_owned());
        Invocation {
            program: job.config.program(TECTONIC),
            args,
        }
    }

    fn output(&self, job: &Job<'_>) -> PathBuf {
        job.out_dir.join(format!("{}.pdf", job.stem()))
    }

    fn log_file(&self, job: &Job<'_>) -> Option<(&'static str, PathBuf)> {
        Some(("TeX log", job.out_dir.join(format!("{}.log", job.stem()))))
    }

    fn diagnostics(&self, console: &str, sources: &[(String, String)]) -> Vec<NewDiagnostic> {
        let mut found = diagnostics::parse(console);
        diagnostics::locate_missing_packages(
            &mut found,
            sources
                .iter()
                .map(|(path, text)| (path.as_str(), text.as_str())),
        );
        found
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::*;
    use crate::model::compiler::CompilerConfig;

    #[test]
    fn tectonic_runs_untrusted_and_offline_on_request() {
        let mut config = CompilerConfig::new(Duration::from_secs(10));
        config
            .programs
            .insert(TECTONIC.to_owned(), PathBuf::from("/opt/tectonic"));
        let job = Job {
            main: Path::new("/w/src/thesis.tex"),
            out_dir: Path::new("/w/out"),
            config: &config,
        };
        let run = Latex.invocation(&job);
        assert_eq!(run.program, PathBuf::from("/opt/tectonic"));
        assert_eq!(
            run.args.first().map(|a| a.to_str()),
            Some(Some("--untrusted"))
        );
        assert!(!run.args.iter().any(|a| a == "--only-cached"));
        assert_eq!(Latex.output(&job), PathBuf::from("/w/out/thesis.pdf"));

        let mut offline = config.clone();
        offline.offline = true;
        let job = Job {
            config: &offline,
            ..job
        };
        assert!(
            Latex
                .invocation(&job)
                .args
                .iter()
                .any(|a| a == "--only-cached")
        );
    }

    #[test]
    fn the_starter_opens_with_its_main_document() {
        let (main, _) = Latex.starter()[0];
        assert_eq!(
            super::super::for_main(main).map(|t| t.name()),
            Some("LaTeX")
        );
        for (path, _) in Latex.starter() {
            assert!(super::super::is_allowed_file(path), "{path}");
        }
    }
}
