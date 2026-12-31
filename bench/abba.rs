// Ferro ABBA Parity-Before-Timing Benchmark Runner (zero third-party crates).
// Runs interleaved A-B-B-A rounds, gating EVERY sample on exact 64-bit golden checksum parity
// before printing any timing or speedup ratio.

use std::env;
use std::process::{Command, ExitCode};
use std::time::Instant;

struct Sample {
    checksum: u64,
    ns: u64,
}

fn run_one(cmd_str: &str) -> Result<Sample, String> {
    let mut parts = cmd_str.split_whitespace();
    let prog = parts.next().ok_or_else(|| "empty command".to_owned())?;
    let args: Vec<&str> = parts.collect();
    let t0 = Instant::now();
    let out = Command::new(prog)
        .args(&args)
        .output()
        .map_err(|e| format!("failed to spawn `{prog}`: {e}"))?;
    let wall_ns = t0.elapsed().as_nanos() as u64;
    if !out.status.success() {
        return Err(format!(
            "`{cmd_str}` exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    // Expect either `ROW <name> <checksum> <ns>` or bare `<checksum>` on stdout.
    for line in stdout.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("ROW ") {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.len() >= 3 {
                let ck = toks[1].parse::<u64>().map_err(|e| format!("bad checksum: {e}"))?;
                let ns = toks[2].parse::<u64>().unwrap_or(wall_ns);
                return Ok(Sample { checksum: ck, ns });
            }
        } else if let Ok(ck) = t.parse::<u64>() {
            return Ok(Sample { checksum: ck, ns: wall_ns });
        }
    }
    Err(format!("could not parse checksum from stdout of `{cmd_str}`: {stdout:?}"))
}

fn stats(mut xs: Vec<u64>) -> (u64, u64, u64, u64) {
    xs.sort_unstable();
    let n = xs.len();
    (xs[0], xs[n / 4], xs[n / 2], xs[(n * 3) / 4])
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (mut a_name, mut b_name) = ("A".to_owned(), "B".to_owned());
    let (mut a_cmd, mut b_cmd) = (String::new(), String::new());
    let mut expected: Option<u64> = None;
    let mut rounds: usize = 3;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--a-name" => { i += 1; a_name = args.get(i).cloned().unwrap_or_default(); }
            "--b-name" => { i += 1; b_name = args.get(i).cloned().unwrap_or_default(); }
            "--a-cmd" => { i += 1; a_cmd = args.get(i).cloned().unwrap_or_default(); }
            "--b-cmd" => { i += 1; b_cmd = args.get(i).cloned().unwrap_or_default(); }
            "--expected" => { i += 1; expected = args.get(i).and_then(|s| s.parse().ok()); }
            "--rounds" => { i += 1; rounds = args.get(i).and_then(|s| s.parse().ok()).unwrap_or(3); }
            _ => { eprintln!("unknown arg: {}", args[i]); return ExitCode::from(2); }
        }
        i += 1;
    }
    if a_cmd.is_empty() || b_cmd.is_empty() {
        eprintln!("usage: abba --a-name NAME --a-cmd CMD --b-name NAME --b-cmd CMD [--expected U64] [--rounds N]");
        return ExitCode::from(2);
    }

    let mut a_ns = Vec::with_capacity(rounds * 2);
    let mut b_ns = Vec::with_capacity(rounds * 2);
    let mut locked_ck = expected;

    for r in 0..rounds {
        let order: [(&str, &str, bool); 4] = [
            (&a_name, &a_cmd, true),
            (&b_name, &b_cmd, false),
            (&b_name, &b_cmd, false),
            (&a_name, &a_cmd, true),
        ];
        for (label, cmd, is_a) in order {
            match run_one(cmd) {
                Ok(s) => {
                    match locked_ck {
                        None => locked_ck = Some(s.checksum),
                        Some(exp) if exp != s.checksum => {
                            eprintln!(
                                "PARITY GATE FAILED (round {r}, {label}): checksum {} != expected {exp}",
                                s.checksum
                            );
                            return ExitCode::from(1);
                        }
                        _ => {}
                    }
                    if is_a { a_ns.push(s.ns); } else { b_ns.push(s.ns); }
                }
                Err(err) => {
                    eprintln!("EXEC ERROR (round {r}, {label}): {err}");
                    return ExitCode::from(1);
                }
            }
        }
    }

    let (a_min, a_p25, a_med, a_p75) = stats(a_ns);
    let (b_min, b_p25, b_med, b_p75) = stats(b_ns);
    let ratio = if a_med > 0 { b_med as f64 / a_med as f64 } else { 0.0 };
    println!(
        "ABBA PARITY=OK checksum={} | {a_name}: med={a_med}ns (min={a_min}, iqr={a_p25}..{a_p75}) | {b_name}: med={b_med}ns (min={b_min}, iqr={b_p25}..{b_p75}) | speedup({a_name}/{b_name})={ratio:.3}x",
        locked_ck.unwrap_or(0)
    );
    ExitCode::SUCCESS
}
