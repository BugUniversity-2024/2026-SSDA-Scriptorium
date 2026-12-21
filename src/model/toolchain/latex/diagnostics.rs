//! Turns compiler console output into readable diagnostics.
//!
//! Tectonic reports problems as `error: <file>:<line>: <message>` or `warning: ...`, where the
//! file may lack its `.tex` extension. Engine boilerplate lines are dropped; recognized messages
//! get a hint that says what to do.

use crate::model::build::NewDiagnostic;

const MAX_DIAGNOSTICS: usize = 50;

const NOISE: &[&str] = &[
    "something bad happened inside",
    "the XeTeX engine had an unrecoverable error",
    "halted on potentially-recoverable error",
    "its output follows",
];

/// Parses compiler console output.
#[must_use]
pub fn parse(output: &str) -> Vec<NewDiagnostic> {
    let mut out: Vec<NewDiagnostic> = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        let (severity, rest) = if let Some(rest) = line.strip_prefix("error: ") {
            ("error", rest)
        } else if let Some(rest) = line.strip_prefix("warning: ") {
            ("warning", rest)
        } else {
            continue;
        };
        if NOISE.iter().any(|noise| rest.contains(noise)) {
            continue;
        }
        let (file, line_no, message) = split_location(rest);
        let message = message.trim_start_matches("! ").trim().to_owned();
        if message.is_empty() {
            continue;
        }
        let diagnostic = NewDiagnostic {
            severity,
            hint: hint_for(&message),
            file,
            line: line_no,
            message,
        };
        if !out.contains(&diagnostic) {
            out.push(diagnostic);
        }
        if out.len() >= MAX_DIAGNOSTICS {
            break;
        }
    }
    out
}

/// Points missing-package diagnostics at the `\\usepackage` line that requests the package.
///
/// LaTeX reports a missing package where it notices the problem, which is often a later line;
/// the frozen sources say where the package was actually requested.
pub fn locate_missing_packages<'a>(
    diagnostics: &mut [NewDiagnostic],
    sources: impl IntoIterator<Item = (&'a str, &'a str)> + Clone,
) {
    for diagnostic in diagnostics.iter_mut() {
        let Some(name) = missing_file(&diagnostic.message) else {
            continue;
        };
        let Some(package) = name.strip_suffix(".sty") else {
            continue;
        };
        let found = sources.clone().into_iter().find_map(|(path, content)| {
            content.lines().enumerate().find_map(|(index, line)| {
                let code = line.split('%').next().unwrap_or_default();
                (code.contains("\\usepackage") || code.contains("\\RequirePackage"))
                    .then(|| requested_packages(code))
                    .filter(|names| names.contains(&package))
                    .map(|_| {
                        (
                            path.to_owned(),
                            i64::try_from(index + 1).unwrap_or(i64::MAX),
                        )
                    })
            })
        });
        if let Some((file, line)) = found {
            diagnostic.file = Some(file);
            diagnostic.line = Some(line);
        }
    }
}

/// Package names inside the braces of `\\usepackage[...]{a,b}`.
fn requested_packages(code: &str) -> Vec<&str> {
    code.split('{')
        .skip(1)
        .filter_map(|part| part.split('}').next())
        .flat_map(|list| list.split(','))
        .map(str::trim)
        .collect()
}

/// Splits `file:line: message` / `file: message` / `message`.
fn split_location(rest: &str) -> (Option<String>, Option<i64>, &str) {
    let mut parts = rest.splitn(3, ':');
    let first = parts.next().unwrap_or_default();
    let second = parts.next();
    let third = parts.next();
    if looks_like_file(first) {
        if let (Some(line), Some(message)) = (second, third)
            && let Ok(number) = line.trim().parse::<i64>()
        {
            return (Some(normalize_file(first)), Some(number), message.trim());
        }
        if let Some(message) = rest.strip_prefix(first).and_then(|r| r.strip_prefix(':')) {
            return (Some(normalize_file(first)), None, message.trim());
        }
    }
    (None, None, rest)
}

fn looks_like_file(candidate: &str) -> bool {
    !candidate.is_empty()
        && !candidate.contains(' ')
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
}

fn normalize_file(file: &str) -> String {
    let file = file.trim_start_matches("./");
    if file
        .rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.'))
    {
        file.to_owned()
    } else {
        format!("{file}.tex")
    }
}

fn hint_for(message: &str) -> Option<String> {
    if let Some(name) = missing_file(message) {
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        return Some(match ext {
            "sty" => format!(
                "The package `{stem}` is not installed in the build environment. Check the \
                 spelling in \\usepackage, or remove the line."
            ),
            "cls" => format!(
                "The document class `{stem}` is not available. Check \\documentclass, or use \
                 a standard class such as article or report."
            ),
            _ => format!(
                "The file `{name}` was not found. Check the path in \\input or \\include; \
                 paths are relative to the project root."
            ),
        });
    }
    if message.contains("Undefined control sequence") {
        return Some(
            "A command is misspelled, or the package that defines it is not loaded.".to_owned(),
        );
    }
    if message.contains("Missing $ inserted") {
        return Some("A math symbol was used outside math mode; wrap it in $...$.".to_owned());
    }
    if message.contains("Emergency stop") || message.contains("File ended while scanning") {
        return Some("A brace or environment is not closed.".to_owned());
    }
    None
}

/// Extracts `name` from "File `name' not found".
fn missing_file(message: &str) -> Option<&str> {
    if !message.contains("not found") {
        return None;
    }
    let start = message.find("File `")? + "File `".len();
    let rest = &message[start..];
    let end = rest.find('\'')?;
    Some(&rest[..end])
}

#[cfg(test)]
mod tests {
    use super::parse;

    const UNDEFINED: &str = "note: Running TeX ...
error: sections/intro:2: Undefined control sequence
note: Writing `/tmp/out/main.log` (4.0 KiB)
error: something bad happened inside XeTeX; its output follows:
! Undefined control sequence.
error: the XeTeX engine had an unrecoverable error
caused by: halted on potentially-recoverable error as specified";

    const MISSING_PACKAGE: &str = "note: Running TeX ...
error: main.tex:3: ! LaTeX Error: File `nosuchpackagexyz.sty' not found.
error: the XeTeX engine had an unrecoverable error";

    #[test]
    fn locates_undefined_control_sequence_in_extensionless_input() {
        let diagnostics = parse(UNDEFINED);
        assert_eq!(diagnostics.len(), 1);
        let d = &diagnostics[0];
        assert_eq!(d.severity, "error");
        assert_eq!(d.file.as_deref(), Some("sections/intro.tex"));
        assert_eq!(d.line, Some(2));
        assert_eq!(d.message, "Undefined control sequence");
        assert!(d.hint.as_deref().unwrap().contains("misspelled"));
    }

    #[test]
    fn names_the_missing_package() {
        let diagnostics = parse(MISSING_PACKAGE);
        assert_eq!(diagnostics.len(), 1);
        let d = &diagnostics[0];
        assert_eq!(d.file.as_deref(), Some("main.tex"));
        assert_eq!(d.line, Some(3));
        assert_eq!(
            d.message,
            "LaTeX Error: File `nosuchpackagexyz.sty' not found."
        );
        assert!(d.hint.as_deref().unwrap().contains("`nosuchpackagexyz`"));
    }

    #[test]
    fn keeps_unlocated_messages_and_warnings() {
        let diagnostics = parse(
            "warning: main.tex: LaTeX Warning: Reference `x' undefined\nerror: failed to execute the engine",
        );
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].severity, "warning");
        assert_eq!(diagnostics[0].file.as_deref(), Some("main.tex"));
        assert_eq!(diagnostics[0].line, None);
        assert_eq!(diagnostics[1].file, None);
        assert_eq!(diagnostics[1].message, "failed to execute the engine");
    }

    #[test]
    fn moves_missing_package_errors_to_the_usepackage_line() {
        let mut diagnostics = parse(MISSING_PACKAGE);
        let main = "\\documentclass{article}\n% \\usepackage{nosuchpackagexyz}\n\\usepackage[x]{amsmath, nosuchpackagexyz}\n\\begin{document}";
        super::locate_missing_packages(
            &mut diagnostics,
            [("intro.tex", "text"), ("main.tex", main)],
        );
        assert_eq!(diagnostics[0].file.as_deref(), Some("main.tex"));
        assert_eq!(
            diagnostics[0].line,
            Some(3),
            "commented-out requests are ignored"
        );

        let mut untouched = parse(UNDEFINED);
        super::locate_missing_packages(&mut untouched, [("main.tex", main)]);
        assert_eq!(untouched[0].line, Some(2));
    }

    #[test]
    fn deduplicates_and_bounds_output() {
        let repeated = "error: main.tex:1: Undefined control sequence\n".repeat(3);
        assert_eq!(parse(&repeated).len(), 1);
        let many: String = (1..=80)
            .map(|i| format!("error: main.tex:{i}: Undefined control sequence\n"))
            .collect();
        assert_eq!(parse(&many).len(), 50);
    }
}
