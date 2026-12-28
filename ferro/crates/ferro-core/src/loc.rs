use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModuleLocRow {
    pub module: String,
    pub files: usize,
    pub prod_lines: usize,
    pub test_lines: usize,
    pub budget: usize,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LocReport {
    pub rows: Vec<ModuleLocRow>,
    pub total_prod_lines: usize,
    pub total_test_lines: usize,
    pub total_budget: usize,
}

impl LocReport {
    pub fn within_budget(&self) -> bool {
        self.total_prod_lines <= self.total_budget
            && self.rows.iter().all(|r| r.prod_lines <= r.budget)
    }

    pub fn format_table(&self) -> String {
        let mut out = String::new();
        out.push_str("Module                 Files   Prod LOC   Test LOC     Budget   Util%\n");
        out.push_str("---------------------------------------------------------------------\n");
        for row in &self.rows {
            let pct = if row.budget == 0 {
                0.0
            } else {
                (row.prod_lines as f64 / row.budget as f64) * 100.0
            };
            out.push_str(&format!(
                "{:<20} {:>7} {:>10} {:>10} {:>10} {:>6.1}%\n",
                row.module, row.files, row.prod_lines, row.test_lines, row.budget, pct
            ));
        }
        out.push_str("---------------------------------------------------------------------\n");
        let total_pct = (self.total_prod_lines as f64 / self.total_budget as f64) * 100.0;
        let total_files: usize = self.rows.iter().map(|r| r.files).sum();
        out.push_str(&format!(
            "{:<20} {:>7} {:>10} {:>10} {:>10} {:>6.1}%\n",
            "TOTAL (vs 1.02M Blood)",
            total_files,
            self.total_prod_lines,
            self.total_test_lines,
            self.total_budget,
            total_pct
        ));
        out
    }
}

pub const MODULE_BUDGETS: &[(&str, &str, usize)] = &[
    ("ferro-core", "crates/ferro-core/src", 900),
    ("ferro-syntax", "crates/ferro-syntax/src", 2400),
    ("ferro-resolve", "crates/ferro-resolve/src", 900),
    ("ferro-check", "crates/ferro-check/src", 2600),
    ("ferro-mir", "crates/ferro-mir/src", 2000),
    ("ferro-codegen", "crates/ferro-codegen/src", 2800),
    ("ferro-query", "crates/ferro-query/src", 1600),
    ("ferro-cli", "crates/ferro-cli/src", 1500),
    ("rt+std", "rt", 1000),
];

pub fn count_source_text(text: &str, force_test_file: bool) -> (usize, usize) {
    let mut prod = 0usize;
    let mut test = 0usize;
    let mut in_cfg_test = force_test_file;
    let mut brace_depth_at_test: Option<i32> = None;
    let mut brace_depth: i32 = 0;

    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with(';') {
            continue;
        }
        if !in_cfg_test && trimmed.starts_with("#[cfg(test)]") {
            in_cfg_test = true;
            brace_depth_at_test = Some(brace_depth);
        }
        if in_cfg_test {
            test += 1;
        } else {
            prod += 1;
        }
        for ch in trimmed.chars() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
            }
        }
        if let Some(target_depth) = brace_depth_at_test {
            if brace_depth <= target_depth && trimmed.ends_with('}') {
                in_cfg_test = force_test_file;
                brace_depth_at_test = None;
            }
        }
    }
    (prod, test)
}

fn walk_dir_counts(dir: &Path, files: &mut usize, prod: &mut usize, test: &mut usize) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            walk_dir_counts(&path, files, prod, test)?;
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if matches!(ext, "rs" | "c" | "h" | "ll" | "blood") {
                *files += 1;
                let text = fs::read_to_string(&path)?;
                let is_test = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.ends_with("_tests") || s == "tests");
                let (p, t) = count_source_text(&text, is_test);
                *prod += p;
                *test += t;
            }
        }
    }
    Ok(())
}

pub fn measure_ferro_workspace(ferro_root: &Path) -> io::Result<LocReport> {
    let mut rows = Vec::with_capacity(MODULE_BUDGETS.len());
    let mut total_prod_lines = 0usize;
    let mut total_test_lines = 0usize;
    let mut total_budget = 0usize;

    for &(module, rel, budget) in MODULE_BUDGETS {
        let mut files = 0usize;
        let mut prod_lines = 0usize;
        let mut test_lines = 0usize;
        walk_dir_counts(&ferro_root.join(rel), &mut files, &mut prod_lines, &mut test_lines)?;
        if module == "rt+std" {
            walk_dir_counts(
                &ferro_root.join("std"),
                &mut files,
                &mut prod_lines,
                &mut test_lines,
            )?;
        }
        total_prod_lines += prod_lines;
        total_test_lines += test_lines;
        total_budget += budget;
        rows.push(ModuleLocRow {
            module: module.to_owned(),
            files,
            prod_lines,
            test_lines,
            budget,
        });
    }

    Ok(LocReport {
        rows,
        total_prod_lines,
        total_test_lines,
        total_budget,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_production_and_cfg_test_lines_accurately() {
        let sample = r#"
// comment
pub fn add(a: u64, b: u64) -> u64 {
    a + b
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_works() {
        assert_eq!(super::add(1, 2), 3);
    }
}
"#;
        let (prod, test) = count_source_text(sample, false);
        assert_eq!(prod, 3);
        assert_eq!(test, 7);
    }
}
