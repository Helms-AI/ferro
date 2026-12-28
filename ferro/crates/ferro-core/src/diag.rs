use std::path::{Path, PathBuf};

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct FileId(pub u32);

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            file: self.file,
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub span: Option<Span>,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            severity: Severity::Error,
            code,
            message: message.into(),
            span: Some(span),
            hint: None,
        }
    }

    pub fn warning(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            severity: Severity::Warning,
            code,
            message: message.into(),
            span: Some(span),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

#[derive(Clone, Debug)]
pub struct SourceFile {
    pub id: FileId,
    pub path: PathBuf,
    pub src: String,
    line_starts: Vec<u32>,
}

impl SourceFile {
    pub fn new(id: FileId, path: PathBuf, src: String) -> Self {
        let mut line_starts = vec![0];
        for (idx, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self {
            id,
            path,
            src,
            line_starts,
        }
    }

    /// Returns 1-indexed `(line, col)` and the source line text for byte offset `offset`.
    pub fn line_col(&self, offset: u32) -> (usize, usize, &str) {
        let clamped = (offset as usize).min(self.src.len()) as u32;
        let line_idx = match self.line_starts.binary_search(&clamped) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx] as usize;
        let line_end = self
            .line_starts
            .get(line_idx + 1)
            .map(|&n| (n as usize).saturating_sub(1))
            .unwrap_or(self.src.len());
        let line_text = self.src[line_start..line_end].trim_end_matches('\r');
        let col = (clamped as usize - line_start) + 1;
        (line_idx + 1, col, line_text)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&mut self, path: impl AsRef<Path>, src: impl Into<String>) -> FileId {
        let id = FileId(u32::try_from(self.files.len()).expect("source map overflow"));
        self.files
            .push(SourceFile::new(id, path.as_ref().to_path_buf(), src.into()));
        id
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    pub fn render_diagnostic(&self, diag: &Diagnostic, color: bool) -> String {
        let (sev_label, sev_ansi, reset, bold, blue) = match (diag.severity, color) {
            (Severity::Error, true) => ("error", "\x1b[1;31m", "\x1b[0m", "\x1b[1m", "\x1b[1;34m"),
            (Severity::Warning, true) => (
                "warning",
                "\x1b[1;33m",
                "\x1b[0m",
                "\x1b[1m",
                "\x1b[1;34m",
            ),
            (Severity::Error, false) => ("error", "", "", "", ""),
            (Severity::Warning, false) => ("warning", "", "", "", ""),
        };
        let mut out = format!(
            "{sev_ansi}{sev_label}[{}]{reset}: {bold}{}{reset}\n",
            diag.code, diag.message
        );
        if let Some(span) = diag.span {
            let file = self.file(span.file);
            let (line, col, text) = file.line_col(span.start);
            let width = ((span.end.saturating_sub(span.start)) as usize).max(1);
            let gutter = line.to_string();
            let pad = " ".repeat(gutter.len());
            out.push_str(&format!(
                " {pad}{blue}-->{reset} {}:{line}:{col}\n",
                file.path.display()
            ));
            out.push_str(&format!(" {pad} {blue}|{reset}\n"));
            out.push_str(&format!(" {blue}{gutter} |{reset} {text}\n"));
            let caret_pad = " ".repeat(col.saturating_sub(1));
            let carets = "^".repeat(width.min(text.len().saturating_sub(col - 1).max(1)));
            out.push_str(&format!(
                " {pad} {blue}|{reset} {caret_pad}{sev_ansi}{carets}{reset}\n"
            ));
        }
        if let Some(hint) = &diag.hint {
            out.push_str(&format!("  {blue}= help:{reset} {hint}\n"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_span_diagnostic_with_exact_line_and_caret() {
        let mut sm = SourceMap::new();
        let fid = sm.add_file("src/main.blood", "namespace app\nfn bad() -> u64 {\n    let mut x = 1\n}\n");
        let diag = Diagnostic::error("old_syntax", "`let` bindings are mutable by default; omit `mut`", Span::new(fid, 36, 43))
            .with_hint("write `let x = 1` instead");
        let rendered = sm.render_diagnostic(&diag, false);
        assert!(rendered.contains("error[old_syntax]"));
        assert!(rendered.contains("src/main.blood:3:5"));
        assert!(rendered.contains("^^^^^^^"));
        assert!(rendered.contains("write `let x = 1` instead"));
    }
}
