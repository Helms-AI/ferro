use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use crate::loc::count_source_text;
use crate::oracle::BloodOracle;

pub const ONE_BRC_GOLDEN_CHECKSUM: u64 = 871_757_694_058_025_460;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SourceArea {
    Std,
    Compiler,
    Pkg,
    Apps,
    Tools,
}

impl SourceArea {
    pub const ALL: [Self; 5] = [
        Self::Std,
        Self::Compiler,
        Self::Pkg,
        Self::Apps,
        Self::Tools,
    ];

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Std => "std",
            Self::Compiler => "compiler",
            Self::Pkg => "pkg",
            Self::Apps => "apps",
            Self::Tools => "tools",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModuleGateStatus {
    Complete,
    Missing,
    Untested,
    OverHalfLoc,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModuleParityRow {
    pub area: SourceArea,
    pub name: String,
    pub blood_prod_loc: usize,
    pub ferro_prod_loc: usize,
    pub half_loc_limit: usize,
    pub ferro_tests: usize,
    pub status: ModuleGateStatus,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BenchGateStatus {
    FasterAndVerified,
    SlowerThanBaseline,
    Uncovered,
}

#[derive(Clone, PartialEq, Debug)]
pub struct BenchReceipt {
    pub name: String,
    pub is_wasm: bool,
    pub checksum: u64,
    pub ferro_ns: u64,
    pub baseline_ns: u64,
    pub baseline_source: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct BenchParityRow {
    pub name: String,
    pub is_wasm: bool,
    pub expected_checksum: u64,
    pub kernel_exists: bool,
    pub ferro_ns: Option<u64>,
    pub baseline_ns: Option<u64>,
    pub baseline_source: String,
    pub speedup: Option<f64>,
    pub status: BenchGateStatus,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AreaSummary {
    pub area: SourceArea,
    pub total_units: usize,
    pub complete_units: usize,
    pub over_half_loc_units: usize,
    pub blood_prod_loc: usize,
    pub ferro_prod_loc: usize,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RatchetVelocity {
    pub campaign_found: bool,
    pub baseline_debt: usize,
    pub current_ceiling: usize,
    pub completed_slices: usize,
    pub total_planned_slices: usize,
    pub elapsed_minutes: f64,
    pub units_per_hour: f64,
    pub est_hours_remaining: f64,
    pub used_calibrated_prior: bool,
    pub next_slice_title: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ParityAuditReport {
    pub areas: Vec<AreaSummary>,
    pub modules: Vec<ModuleParityRow>,
    pub benchmarks: Vec<BenchParityRow>,
    pub bootstrap_non_ferro_files: Vec<String>,
    pub module_debt: usize,
    pub half_loc_penalty_debt: usize,
    pub bench_uncovered_debt: usize,
    pub bench_speed_debt: usize,
    pub bootstrap_file_debt: usize,
    pub total_debt: usize,
    pub velocity: RatchetVelocity,
}

impl ParityAuditReport {
    pub fn render_where_are_we_report(&self, next_limit: usize) -> String {
        let mut out = String::with_capacity(4096);
        let baseline = self.velocity.baseline_debt.max(self.total_debt).max(1);
        let burned = baseline.saturating_sub(self.total_debt);
        let pct = (burned as f64 / baseline as f64) * 100.0;

        let total_mod: usize = self.areas.iter().map(|a| a.total_units).sum();
        let done_mod: usize = self.areas.iter().map(|a| a.complete_units).sum();
        let over_half: usize = self.areas.iter().map(|a| a.over_half_loc_units).sum();
        let total_blood_loc: usize = self.areas.iter().map(|a| a.blood_prod_loc).sum();
        let covered_blood_loc: usize = self
            .modules
            .iter()
            .filter(|m| m.ferro_prod_loc > 0)
            .map(|m| m.blood_prod_loc)
            .sum();
        let covered_ferro_loc: usize = self.modules.iter().map(|m| m.ferro_prod_loc).sum();

        let total_bench = self.benchmarks.len();
        let faster_bench = self
            .benchmarks
            .iter()
            .filter(|b| b.status == BenchGateStatus::FasterAndVerified)
            .count();
        let verified_bench = self
            .benchmarks
            .iter()
            .filter(|b| b.status != BenchGateStatus::Uncovered)
            .count();

        let mut log_sum = 0.0f64;
        let mut speed_n = 0usize;
        for b in &self.benchmarks {
            if let Some(sp) = b.speedup {
                if sp > 0.0 {
                    log_sum += sp.ln();
                    speed_n += 1;
                }
            }
        }
        let geomean_speedup = if speed_n > 0 {
            (log_sum / speed_n as f64).exp()
        } else {
            0.0
        };

        out.push_str("================================================================================\n");
        out.push_str("  FERRO MONOTONIC RATCHET — WHERE ARE WE & HOW LONG TO COMPLETION\n");
        out.push_str("================================================================================\n");
        out.push_str(&format!(
            "  Monotonic Debt Remaining : {} / {} units ({:.1}% complete, -{} burned)\n",
            self.total_debt, baseline, pct, burned
        ));
        out.push_str(&format!(
            "  Debt Breakdown           : modules={} | >50%-LOC-penalties={} | bench-uncovered={} | bench-slower={} | non-ferro-files={}\n",
            self.module_debt,
            self.half_loc_penalty_debt,
            self.bench_uncovered_debt,
            self.bench_speed_debt.saturating_sub(self.bench_uncovered_debt),
            self.bootstrap_file_debt
        ));
        out.push_str("--------------------------------------------------------------------------------\n");
        out.push_str("  1. DIFFERENTIAL SOURCE COVERAGE & <= 50% HALF-LOC GATE (blood/ vs ferro/)\n");
        out.push_str("  Area          Complete / Total   Original LOC   Ferro .blood LOC   Ratio   >50% Viol\n");
        for a in &self.areas {
            let ratio = if a.blood_prod_loc == 0 {
                0.0
            } else {
                (a.ferro_prod_loc as f64 / a.blood_prod_loc as f64) * 100.0
            };
            out.push_str(&format!(
                "  {:<12} {:>7} / {:<7} {:>14} {:>18} {:>6.1}% {:>11}\n",
                a.area.dir_name(),
                a.complete_units,
                a.total_units,
                a.blood_prod_loc,
                a.ferro_prod_loc,
                ratio,
                a.over_half_loc_units
            ));
        }
        let cov_ratio = if covered_blood_loc == 0 {
            0.0
        } else {
            (covered_ferro_loc as f64 / covered_blood_loc as f64) * 100.0
        };
        out.push_str(&format!(
            "  TOTAL MODS   {:>7} / {:<7} {:>14} {:>18} {:>6.1}% {:>11}\n",
            done_mod, total_mod, total_blood_loc, covered_ferro_loc, cov_ratio, over_half
        ));
        out.push_str("--------------------------------------------------------------------------------\n");
        out.push_str("  2. SPEED & GOLDEN PARITY GATE (Ferro vs Blood 0.0.25 / Reference Twins)\n");
        out.push_str(&format!(
            "  Golden Parity Verified : {} / {} workloads   |   Strictly Faster (>1.00x) : {} / {}   |   Geomean : {:.3}x\n",
            verified_bench, total_bench, faster_bench, total_bench, geomean_speedup
        ));
        out.push_str(&format!(
            "  Pure-Ferro Gate        : {} non-Ferro bootstrap (.rs/.c/.h/.ll) files remaining (target: 0)\n",
            self.bootstrap_file_debt
        ));
        out.push_str("--------------------------------------------------------------------------------\n");
        out.push_str("  3. HOW LONG TO COMPLETION (LIVE VELOCITY & ETA)\n");
        let vel_note = if self.velocity.used_calibrated_prior {
            "calibrated prior (switches to live rolling velocity after Slice 1)"
        } else {
            "live rolling campaign velocity"
        };
        let rem_hours = self.velocity.est_hours_remaining;
        let rem_h_whole = rem_hours.floor() as u64;
        let rem_mins = ((rem_hours - rem_h_whole as f64) * 60.0).round() as u64;
        out.push_str(&format!(
            "  Slices Merged          : {} / {} planned   |   Elapsed : {:.1} min\n",
            self.velocity.completed_slices,
            self.velocity.total_planned_slices,
            self.velocity.elapsed_minutes
        ));
        out.push_str(&format!(
            "  Burndown Velocity      : {:.1} debt units/hr ({})\n",
            self.velocity.units_per_hour, vel_note
        ));
        out.push_str(&format!(
            "  Estimated Completion   : ~{}h {:02}m remaining to reach 0 debt (100% pure Ferro, faster, <=50% LOC)\n",
            rem_h_whole, rem_mins
        ));
        if let Some(next_title) = &self.velocity.next_slice_title {
            out.push_str(&format!("  Active / Next Slice    : {next_title}\n"));
        }

        if next_limit > 0 {
            out.push_str("--------------------------------------------------------------------------------\n");
            out.push_str("  4. NEXT PRIORITY GAPS (Slower Benchmarks & Uncovered Modules)\n");
            let mut shown = 0usize;
            for b in &self.benchmarks {
                if shown >= next_limit {
                    break;
                }
                if b.status == BenchGateStatus::SlowerThanBaseline {
                    out.push_str(&format!(
                        "  [SPEED <1.00x] bench.{:<20} {:.3}x vs {} (ferro={}ns, base={}ns)\n",
                        b.name,
                        b.speedup.unwrap_or(0.0),
                        b.baseline_source,
                        b.ferro_ns.unwrap_or(0),
                        b.baseline_ns.unwrap_or(0)
                    ));
                    shown += 1;
                }
            }
            for b in &self.benchmarks {
                if shown >= next_limit {
                    break;
                }
                if b.status == BenchGateStatus::Uncovered {
                    out.push_str(&format!(
                        "  [UNCOVERED]    bench.{:<20} ({})\n",
                        b.name,
                        if b.is_wasm { "wasm32" } else { "native bvr" }
                    ));
                    shown += 1;
                }
            }
            for m in &self.modules {
                if shown >= next_limit {
                    break;
                }
                if m.status != ModuleGateStatus::Complete {
                    out.push_str(&format!(
                        "  [{:?}] {:<4}.{:<22} blood={} LOC -> ferro budget <={} LOC (cur={} LOC, tests={})\n",
                        m.status,
                        m.area.dir_name(),
                        m.name,
                        m.blood_prod_loc,
                        m.half_loc_limit,
                        m.ferro_prod_loc,
                        m.ferro_tests
                    ));
                    shown += 1;
                }
            }
        }
        out.push_str("================================================================================\n");
        out
    }
}

pub fn load_bench_receipts(path: &Path) -> BTreeMap<String, BenchReceipt> {
    let mut out = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(path) else {
        return out;
    };
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = t.split('\t').collect();
        if parts.len() < 6 {
            continue;
        }
        let Ok(checksum) = parts[2].parse::<u64>() else { continue };
        let Ok(ferro_ns) = parts[3].parse::<u64>() else { continue };
        let Ok(baseline_ns) = parts[4].parse::<u64>() else { continue };
        out.insert(
            parts[0].to_owned(),
            BenchReceipt {
                name: parts[0].to_owned(),
                is_wasm: parts[1] == "wasm32",
                checksum,
                ferro_ns,
                baseline_ns,
                baseline_source: parts[5].to_owned(),
            },
        );
    }
    out
}

pub fn save_bench_receipts(path: &Path, receipts: &BTreeMap<String, BenchReceipt>) -> io::Result<()> {
    let mut buf = String::from("# kernel\ttarget\tchecksum\tferro_ns\tbaseline_ns\tbaseline_source\n");
    for r in receipts.values() {
        let target = if r.is_wasm { "wasm32" } else { "native" };
        buf.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            r.name, target, r.checksum, r.ferro_ns, r.baseline_ns, r.baseline_source
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, buf)
}

pub fn audit_blood_vs_ferro(repo_root: &Path) -> io::Result<ParityAuditReport> {
    let blood_root = repo_root.join("blood");
    let ferro_root = repo_root.join("ferro");

    let mut areas = Vec::with_capacity(SourceArea::ALL.len());
    let mut modules = Vec::new();
    let mut module_debt = 0usize;
    let mut half_loc_penalty_debt = 0usize;

    for area in SourceArea::ALL {
        let b_dir = blood_root.join(area.dir_name());
        let f_dir = ferro_root.join(area.dir_name());
        let unit_names = discover_canonical_units(&b_dir)?;

        let mut area_total = 0usize;
        let mut area_complete = 0usize;
        let mut area_over_half = 0usize;
        let mut area_blood_loc = 0usize;
        let mut area_ferro_loc = 0usize;

        for uname in unit_names {
            let (b_prod, _) = measure_unit_blood_files(&b_dir, &uname)?;
            if b_prod == 0 {
                continue;
            }
            let (f_prod, f_tests) = measure_unit_blood_files(&f_dir, &uname)?;
            let half_limit = (b_prod / 2).max(1);
            let status = if f_prod == 0 {
                module_debt += 1;
                ModuleGateStatus::Missing
            } else if f_prod > half_limit {
                module_debt += 1;
                half_loc_penalty_debt += 1;
                area_over_half += 1;
                ModuleGateStatus::OverHalfLoc
            } else if f_tests == 0 {
                module_debt += 1;
                ModuleGateStatus::Untested
            } else {
                area_complete += 1;
                ModuleGateStatus::Complete
            };

            area_total += 1;
            area_blood_loc += b_prod;
            area_ferro_loc += f_prod;
            modules.push(ModuleParityRow {
                area,
                name: uname,
                blood_prod_loc: b_prod,
                ferro_prod_loc: f_prod,
                half_loc_limit: half_limit,
                ferro_tests: f_tests,
                status,
            });
        }

        areas.push(AreaSummary {
            area,
            total_units: area_total,
            complete_units: area_complete,
            over_half_loc_units: area_over_half,
            blood_prod_loc: area_blood_loc,
            ferro_prod_loc: area_ferro_loc,
        });
    }

    // 2. Audit all 48 golden benchmarks (41 BVR + 6 WASM + 1 1BRC)
    let oracle = BloodOracle::load_from_blood_root(&blood_root).unwrap_or_else(|_| BloodOracle {
        bvr_sums: BTreeMap::new(),
        wasm_expected: BTreeMap::new(),
    });
    let receipts = load_bench_receipts(&ferro_root.join("bench/receipts.tsv"));
    let mut benchmarks = Vec::new();
    let mut bench_uncovered_debt = 0usize;
    let mut bench_speed_debt = 0usize;

    let mut native_targets: Vec<(String, u64)> = oracle
        .bvr_sums
        .iter()
        .map(|(k, &v)| (k.clone(), v))
        .collect();
    if !oracle.bvr_sums.is_empty() {
        native_targets.push(("one_brc_1m".to_owned(), ONE_BRC_GOLDEN_CHECKSUM));
    }

    for (kname, exp_ck) in native_targets {
        let kpath = ferro_root.join(format!("bench/kernels/{kname}.blood"));
        let kexists = kpath.exists();
        let row = evaluate_bench_row(&kname, false, exp_ck, kexists, receipts.get(&kname));
        match row.status {
            BenchGateStatus::Uncovered => {
                bench_uncovered_debt += 1;
                bench_speed_debt += 1;
            }
            BenchGateStatus::SlowerThanBaseline => bench_speed_debt += 1,
            BenchGateStatus::FasterAndVerified => {}
        }
        benchmarks.push(row);
    }

    for (wname, wexp) in &oracle.wasm_expected {
        let kpath = ferro_root.join(format!("bench/kernels/wasm_{wname}.blood"));
        let kexists = kpath.exists();
        let row = evaluate_bench_row(
            wname,
            true,
            wexp.payload_checksum,
            kexists,
            receipts.get(wname),
        );
        match row.status {
            BenchGateStatus::Uncovered => {
                bench_uncovered_debt += 1;
                bench_speed_debt += 1;
            }
            BenchGateStatus::SlowerThanBaseline => bench_speed_debt += 1,
            BenchGateStatus::FasterAndVerified => {}
        }
        benchmarks.push(row);
    }

    // 3. Count non-Ferro bootstrap files (.rs, .c, .h, .ll) under ferro/crates and ferro/rt
    let mut bootstrap_non_ferro_files = Vec::new();
    collect_non_ferro_files(&ferro_root, &ferro_root.join("crates"), &mut bootstrap_non_ferro_files)?;
    collect_non_ferro_files(&ferro_root, &ferro_root.join("rt"), &mut bootstrap_non_ferro_files)?;
    bootstrap_non_ferro_files.sort();
    let bootstrap_file_debt = bootstrap_non_ferro_files.len();

    let total_debt = module_debt
        + half_loc_penalty_debt
        + bench_uncovered_debt
        + bench_speed_debt
        + bootstrap_file_debt;

    let velocity = compute_velocity(&repo_root.join(".ratchet/ferro-full-parity.json"), total_debt);

    Ok(ParityAuditReport {
        areas,
        modules,
        benchmarks,
        bootstrap_non_ferro_files,
        module_debt,
        half_loc_penalty_debt,
        bench_uncovered_debt,
        bench_speed_debt,
        bootstrap_file_debt,
        total_debt,
        velocity,
    })
}

fn evaluate_bench_row(
    name: &str,
    is_wasm: bool,
    expected_checksum: u64,
    kernel_exists: bool,
    receipt: Option<&BenchReceipt>,
) -> BenchParityRow {
    if let Some(r) = receipt {
        if kernel_exists && r.checksum == expected_checksum && r.ferro_ns > 0 && r.baseline_ns > 0 {
            let sp = r.baseline_ns as f64 / r.ferro_ns as f64;
            let status = if r.ferro_ns < r.baseline_ns {
                BenchGateStatus::FasterAndVerified
            } else {
                BenchGateStatus::SlowerThanBaseline
            };
            return BenchParityRow {
                name: name.to_owned(),
                is_wasm,
                expected_checksum,
                kernel_exists,
                ferro_ns: Some(r.ferro_ns),
                baseline_ns: Some(r.baseline_ns),
                baseline_source: r.baseline_source.clone(),
                speedup: Some(sp),
                status,
            };
        }
    }
    BenchParityRow {
        name: name.to_owned(),
        is_wasm,
        expected_checksum,
        kernel_exists,
        ferro_ns: None,
        baseline_ns: None,
        baseline_source: "unverified".to_owned(),
        speedup: None,
        status: BenchGateStatus::Uncovered,
    }
}

fn discover_canonical_units(area_dir: &Path) -> io::Result<Vec<String>> {
    if !area_dir.exists() {
        return Ok(Vec::new());
    }
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(area_dir)? {
        let entry = entry?;
        let fname = entry.file_name();
        let s = fname.to_string_lossy();
        if s.starts_with('.') || s == "README.md" || s == "package.blood" || s.ends_with("_tests.blood") {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            names.insert(s.into_owned());
        } else if let Some(stem) = s.strip_suffix(".blood") {
            names.insert(stem.to_owned());
        }
    }
    Ok(names.into_iter().collect())
}

fn measure_unit_blood_files(area_dir: &Path, unit: &str) -> io::Result<(usize, usize)> {
    if !area_dir.exists() {
        return Ok((0, 0));
    }
    let mut prod_loc = 0usize;
    let mut test_count = 0usize;

    let root_file = area_dir.join(format!("{unit}.blood"));
    if root_file.is_file() {
        let text = fs::read_to_string(&root_file)?;
        prod_loc += count_source_text(&text, false).0;
        test_count += count_blood_tests(&text);
    }
    let sibling_test = area_dir.join(format!("{unit}_tests.blood"));
    if sibling_test.is_file() {
        let text = fs::read_to_string(&sibling_test)?;
        test_count += count_blood_tests(&text);
    }
    let sub_dir = area_dir.join(unit);
    if sub_dir.is_dir() {
        walk_blood_unit_dir(&sub_dir, &mut prod_loc, &mut test_count)?;
    }
    Ok((prod_loc, test_count))
}

fn walk_blood_unit_dir(dir: &Path, prod_loc: &mut usize, test_count: &mut usize) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let fname = entry.file_name();
        let s = fname.to_string_lossy();
        if s.starts_with('.') || s == "target" {
            continue;
        }
        if path.is_dir() {
            walk_blood_unit_dir(&path, prod_loc, test_count)?;
        } else if s.ends_with(".blood") && s != "package.blood" {
            let text = fs::read_to_string(&path)?;
            *test_count += count_blood_tests(&text);
            if !s.ends_with("_tests.blood") {
                *prod_loc += count_source_text(&text, false).0;
            }
        }
    }
    Ok(())
}

fn count_blood_tests(src: &str) -> usize {
    src.lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("test \"") || t.starts_with("pub test \"")
        })
        .count()
}

fn collect_non_ferro_files(base: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let fname = entry.file_name();
        let s = fname.to_string_lossy();
        if s.starts_with('.') || s == "target" || s == "tests" {
            continue;
        }
        if path.is_dir() {
            collect_non_ferro_files(base, &path, out)?;
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if matches!(ext, "rs" | "c" | "h" | "ll") && !s.contains("_tests.") {
                if let Ok(rel) = path.strip_prefix(base) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    Ok(())
}

fn compute_velocity(campaign_json: &Path, current_debt: usize) -> RatchetVelocity {
    const PRIOR_UNITS_PER_HOUR: f64 = 30.0;
    let Ok(raw) = fs::read_to_string(campaign_json) else {
        return RatchetVelocity {
            campaign_found: false,
            baseline_debt: current_debt,
            current_ceiling: current_debt,
            completed_slices: 0,
            total_planned_slices: 0,
            elapsed_minutes: 0.0,
            units_per_hour: PRIOR_UNITS_PER_HOUR,
            est_hours_remaining: current_debt as f64 / PRIOR_UNITS_PER_HOUR,
            used_calibrated_prior: true,
            next_slice_title: None,
        };
    };

    let baseline = extract_json_int(&raw, "\"baseline\"").unwrap_or(current_debt);
    let ceiling = extract_json_int(&raw, "\"currentCeiling\"").unwrap_or(current_debt);
    let created_ts = extract_json_str(&raw, "\"createdAt\"").and_then(|s| parse_rfc3339_secs(&s));
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let elapsed_minutes = created_ts
        .and_then(|c| now_secs.checked_sub(c))
        .map(|d| d as f64 / 60.0)
        .unwrap_or(0.0);

    let completed_slices = raw.matches("\"status\": \"merged\"").count()
        + raw.matches("\"status\":\"merged\"").count();
    let pending_slices = raw.matches("\"status\": \"pending\"").count()
        + raw.matches("\"status\":\"pending\"").count()
        + raw.matches("\"status\": \"in_progress\"").count()
        + raw.matches("\"status\":\"in_progress\"").count();
    let total_planned_slices = completed_slices + pending_slices;
    let next_slice_title = extract_next_pending_slice_title(&raw);

    let burned = baseline.saturating_sub(current_debt);
    let (units_per_hour, used_prior) = if burned > 0 && elapsed_minutes >= 0.25 {
        ((burned as f64) / (elapsed_minutes / 60.0), false)
    } else {
        (PRIOR_UNITS_PER_HOUR, true)
    };
    let est_hours_remaining = if units_per_hour > 0.0 {
        current_debt as f64 / units_per_hour
    } else {
        0.0
    };

    RatchetVelocity {
        campaign_found: true,
        baseline_debt: baseline,
        current_ceiling: ceiling,
        completed_slices,
        total_planned_slices,
        elapsed_minutes,
        units_per_hour,
        est_hours_remaining,
        used_calibrated_prior: used_prior,
        next_slice_title,
    }
}

fn extract_json_int(raw: &str, key: &str) -> Option<usize> {
    let idx = raw.find(key)?;
    let after = &raw[idx + key.len()..];
    let colon = after.find(':')?;
    let digits: String = after[colon + 1..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn extract_json_str(raw: &str, key: &str) -> Option<String> {
    let idx = raw.find(key)?;
    let after = &raw[idx + key.len()..];
    let colon = after.find(':')?;
    let rest = after[colon + 1..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut chars = rest[1..].chars();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\x08'),
                'f' => out.push('\x0c'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    if let Some(decoded) = char::from_u32(code) {
                        out.push(decoded);
                    }
                }
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_next_pending_slice_title(raw: &str) -> Option<String> {
    let slices_pos = raw.find("\"slices\"")?;
    let mut rest = &raw[slices_pos..];
    while let Some(id_pos) = rest.find("\"id\"") {
        let chunk = &rest[id_pos..];
        let next_chunk = chunk[4..].find("\"id\"").map(|p| p + 4).unwrap_or(chunk.len());
        let block = &chunk[..next_chunk];
        if block.contains("\"in_progress\"") || block.contains("\"pending\"") {
            let sid = extract_json_str(block, "\"id\"").unwrap_or_default();
            let stitle = extract_json_str(block, "\"title\"").unwrap_or_default();
            return Some(format!("{sid}: {stitle}"));
        }
        rest = &chunk[next_chunk..];
    }
    None
}

fn parse_rfc3339_secs(s: &str) -> Option<u64> {
    if s.len() < 19 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: u64 = s.get(11..13)?.parse().ok()?;
    let min: u64 = s.get(14..16)?.parse().ok()?;
    let sec: u64 = s.get(17..19)?.parse().ok()?;
    // Howard Hinnant civil-from-days inverse (UTC epoch days)
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = (if month > 2 { month - 3 } else { month + 9 }) as u64;
    let doy = (153 * mp + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3600 + min * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_coverage_half_loc_speed_and_pure_ferro_self_hosting_gates() {
        let tmp = std::env::temp_dir().join(format!("ferro_ratchet_ut_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("blood/std")).unwrap();
        fs::create_dir_all(tmp.join("blood/bench/bvr")).unwrap();
        fs::create_dir_all(tmp.join("blood/bench/wasm")).unwrap();
        fs::create_dir_all(tmp.join("ferro/std")).unwrap();
        fs::create_dir_all(tmp.join("ferro/bench/kernels")).unwrap();
        fs::create_dir_all(tmp.join("ferro/crates/demo/src")).unwrap();

        // 1. `std.good`: 10 LOC in blood -> 4 LOC + test in ferro (<= 50% LOC -> Complete, 0 debt!)
        fs::write(
            tmp.join("blood/std/good.blood"),
            "namespace std.good\npub fn a() -> u64 {\n1\n}\npub fn b() -> u64 {\n2\n}\npub fn c() -> u64 {\n3\n}\npub fn d() -> u64 { 4 }\npub fn e() -> u64 { 5 }\n",
        )
        .unwrap();
        fs::write(
            tmp.join("ferro/std/good.blood"),
            "namespace std.good\npub fn a() -> u64 { 1 }\ntest \"ok\" {\nassert a() == 1\n}\n",
        )
        .unwrap();

        // 2. `std.bloated`: 4 LOC in blood -> 4 LOC in ferro (> 50% limit=2 -> OverHalfLoc, 2 debt!)
        fs::write(
            tmp.join("blood/std/bloated.blood"),
            "namespace std.bloated\npub fn x() -> u64 {\n1\n}\n",
        )
        .unwrap();
        fs::write(
            tmp.join("ferro/std/bloated.blood"),
            "namespace std.bloated\npub fn x() -> u64 {\n1\n}\ntest \"t\" { assert x() == 1 }\n",
        )
        .unwrap();

        // 3. `std.missing`: 6 LOC in blood -> missing in ferro (Missing, 1 debt!)
        fs::write(
            tmp.join("blood/std/missing.blood"),
            "namespace std.missing\npub fn m1() -> u64 {\n1\n}\npub fn m2() -> u64 {\n2\n}\n",
        )
        .unwrap();

        // 4. Golden benchmarks: `fast_k` (faster -> 0 debt), `slow_k` (slower -> 1 debt), `wasm_k` (uncovered -> 2 debt)
        fs::write(
            tmp.join("blood/bench/bvr/sums.tsv"),
            "fast_k\t111\nslow_k\t222\n",
        )
        .unwrap();
        fs::write(tmp.join("blood/bench/wasm/expected.tsv"), "wasm_k\t333\t1024\n").unwrap();
        fs::write(tmp.join("ferro/bench/kernels/fast_k.blood"), "pub fn run() -> u64 { 111 }\n").unwrap();
        fs::write(tmp.join("ferro/bench/kernels/slow_k.blood"), "pub fn run() -> u64 { 222 }\n").unwrap();
        fs::write(
            tmp.join("ferro/bench/receipts.tsv"),
            "# kernel\ttarget\tchecksum\tferro_ns\tbaseline_ns\tbaseline_source\n\
             fast_k\tnative\t111\t500\t1000\tblood-0.0.25\n\
             slow_k\tnative\t222\t1500\t1000\tblood-0.0.25\n",
        )
        .unwrap();

        // 5. 1 non-Ferro `.rs` file -> 1 bootstrap debt
        fs::write(tmp.join("ferro/crates/demo/src/lib.rs"), "pub fn boot() {}\n").unwrap();

        let report = audit_blood_vs_ferro(&tmp).unwrap();
        // Modules: good=0, bloated=2 (1 module + 1 half_loc_penalty), missing=1 => 3
        assert_eq!(report.module_debt, 2);
        assert_eq!(report.half_loc_penalty_debt, 1);
        // Benchmarks: fast_k=0, slow_k=1, one_brc_1m=2, wasm_k=2 => uncovered=2, speed=5
        assert_eq!(report.bench_uncovered_debt, 2);
        assert_eq!(report.bench_speed_debt, 3);
        assert_eq!(report.bootstrap_file_debt, 1);
        assert_eq!(report.total_debt, 9);

        let rendered = report.render_where_are_we_report(5);
        assert!(rendered.contains("WHERE ARE WE & HOW LONG TO COMPLETION"));
        assert!(rendered.contains("Estimated Completion"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_json_str_unescapes_unicode_and_quotes() {
        let raw = r#"{"slices":[{"id":"s08-self-host","title":"Self-host frontend \u0026 delete \"old\" crates","status":"pending"}]}"#;
        let title = extract_next_pending_slice_title(raw).expect("pending slice title");
        assert_eq!(title, "s08-self-host: Self-host frontend & delete \"old\" crates");
    }
}
