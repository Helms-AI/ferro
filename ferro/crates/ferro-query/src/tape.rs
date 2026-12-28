use std::fmt;

pub const MAX_TAPE_DRAWS: usize = 1_048_576;
pub const DEFAULT_SHRINK_PROBES: usize = 256;
const BOUNDARY_EDGES: [u64; 12] = [0, 1, 2, 7, 15, 31, 63, 127, 128, 255, 256, 65_535];

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum TapeMode {
    Explore { seed: u64, biased: bool },
    ShrinkCandidate,
    StrictReplay,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct StepSpan {
    pub len_slot: Option<usize>,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TapeError {
    Drift { at: usize, width: u64 },
    UnexpectedTail { consumed: usize, total: usize },
    MalformedToken(String),
    TooManyDraws(usize),
}

impl fmt::Display for TapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Drift { at, width } => write!(f, "tape replay drift at draw {at} (max={width})"),
            Self::UnexpectedTail { consumed, total } => write!(f, "tape unread tail: {consumed}/{total}"),
            Self::MalformedToken(msg) => write!(f, "malformed bt1 replay token: {msg}"),
            Self::TooManyDraws(n) => write!(f, "tape draw count {n} exceeds limit {MAX_TAPE_DRAWS}"),
        }
    }
}

impl std::error::Error for TapeError {}

#[inline]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[derive(Clone, Debug)]
pub struct Tape {
    mode: TapeMode,
    rng: u64,
    draws: Vec<u64>,
    cursor: usize,
    spans: Vec<StepSpan>,
}

impl Tape {
    fn with_mode(mode: TapeMode, rng: u64, draws: Vec<u64>) -> Self {
        Self { mode, rng, draws, cursor: 0, spans: Vec::new() }
    }

    pub fn fresh(seed: u64) -> Self { Self::with_mode(TapeMode::Explore { seed, biased: false }, seed, Vec::new()) }
    pub fn fresh_biased(seed: u64) -> Self { Self::with_mode(TapeMode::Explore { seed, biased: true }, seed, Vec::new()) }
    pub fn zeros() -> Self { Self::with_mode(TapeMode::ShrinkCandidate, 0, Vec::new()) }
    pub fn shrink_candidate(draws: Vec<u64>) -> Self { Self::with_mode(TapeMode::ShrinkCandidate, 0, draws) }
    pub fn replaying_strict(draws: Vec<u64>) -> Self { Self::with_mode(TapeMode::StrictReplay, 0, draws) }
    pub fn draws(&self) -> &[u64] { &self.draws[..self.cursor.min(self.draws.len())] }
    pub fn spans(&self) -> &[StepSpan] { &self.spans }

    pub fn begin_span(&mut self, len_slot: Option<usize>) -> usize {
        let idx = self.spans.len();
        self.spans.push(StepSpan { len_slot, start: self.cursor, end: self.cursor });
        idx
    }

    pub fn end_span(&mut self, span_id: usize) {
        if let Some(span) = self.spans.get_mut(span_id) { span.end = self.cursor; }
    }

    pub fn draw_u64(&mut self, max_inclusive: u64) -> Result<u64, TapeError> {
        if self.cursor >= MAX_TAPE_DRAWS { return Err(TapeError::TooManyDraws(self.cursor + 1)); }
        let val = match self.mode {
            TapeMode::Explore { biased, .. } => {
                let raw = splitmix64(&mut self.rng);
                let chosen = if max_inclusive == u64::MAX {
                    raw
                } else if biased && (raw & 7) == 0 {
                    BOUNDARY_EDGES[((raw >> 3) as usize) % BOUNDARY_EDGES.len()].min(max_inclusive)
                } else {
                    raw % (max_inclusive + 1)
                };
                self.draws.push(chosen);
                chosen
            }
            TapeMode::ShrinkCandidate => {
                let chosen = if self.cursor < self.draws.len() {
                    let v = self.draws[self.cursor];
                    if v <= max_inclusive { v } else { 0 }
                } else {
                    self.draws.push(0);
                    0
                };
                self.draws[self.cursor] = chosen;
                chosen
            }
            TapeMode::StrictReplay => {
                let v = *self.draws.get(self.cursor).ok_or(TapeError::Drift { at: self.cursor, width: max_inclusive })?;
                if v > max_inclusive { return Err(TapeError::Drift { at: self.cursor, width: max_inclusive }); }
                v
            }
        };
        self.cursor += 1;
        Ok(val)
    }

    pub fn draw_bool(&mut self) -> Result<bool, TapeError> { Ok(self.draw_u64(1)? != 0) }

    pub fn check_exact(&self) -> Result<(), TapeError> {
        if self.mode == TapeMode::StrictReplay && self.cursor != self.draws.len() {
            return Err(TapeError::UnexpectedTail { consumed: self.cursor, total: self.draws.len() });
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReplayToken {
    pub suite: String,
    pub seed: u64,
    pub draws: Vec<u64>,
}

/// Canonical ASCII RLE replay token: `bt1_<suite_byte_len>_<suite>_<seed>[_<draw|z<k>>...]`.
pub fn encode_bt1(suite: &str, seed: u64, draws: &[u64]) -> String {
    let mut out = format!("bt1_{}_{}_{}", suite.len(), suite, seed);
    let mut i = 0usize;
    while i < draws.len() {
        if draws[i] == 0 {
            let start = i;
            while i < draws.len() && draws[i] == 0 { i += 1; }
            if i - start == 1 { out.push_str("_0"); } else { out.push_str(&format!("_z{}", i - start)); }
        } else {
            out.push_str(&format!("_{}", draws[i]));
            i += 1;
        }
    }
    out
}

pub fn decode_bt1(token: &str) -> Result<ReplayToken, TapeError> {
    let bad = |m: &str| TapeError::MalformedToken(m.to_owned());
    let rest = token.strip_prefix("bt1_").ok_or_else(|| bad("missing `bt1_` prefix"))?;
    let (len_str, after) = rest.split_once('_').ok_or_else(|| bad("missing suite length"))?;
    let slen: usize = len_str.parse().map_err(|_| bad("invalid suite length"))?;
    if after.len() < slen + 1 || after.as_bytes()[slen] != b'_' {
        return Err(bad("suite length out of bounds"));
    }
    let suite = after[..slen].to_owned();
    let mut parts = after[slen + 1..].split('_');
    let seed: u64 = parts.next().ok_or_else(|| bad("missing seed"))?.parse().map_err(|_| bad("invalid seed"))?;

    let mut draws = Vec::new();
    let mut prev_zero = false;
    for tok in parts {
        if tok.is_empty() { return Err(bad("empty segment")); }
        if let Some(zs) = tok.strip_prefix('z') {
            if prev_zero { return Err(bad("non-canonical adjacent zero run")); }
            let k: usize = zs.parse().map_err(|_| bad("invalid zero run length"))?;
            if k < 2 { return Err(bad("zero run must have k >= 2")); }
            if draws.len().saturating_add(k) > MAX_TAPE_DRAWS {
                return Err(TapeError::TooManyDraws(draws.len().saturating_add(k)));
            }
            draws.resize(draws.len() + k, 0);
            prev_zero = true;
        } else {
            let v: u64 = tok.parse().map_err(|_| bad("invalid draw"))?;
            if v == 0 && prev_zero { return Err(bad("non-canonical `_0_0` sequence")); }
            prev_zero = v == 0;
            if draws.len() >= MAX_TAPE_DRAWS { return Err(TapeError::TooManyDraws(draws.len() + 1)); }
            draws.push(v);
        }
    }
    Ok(ReplayToken { suite, seed, draws })
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum ShrinkPhase {
    Spans { idx: usize },
    Ddmin { chunk: usize, pos: usize },
    Zero { idx: usize },
    Halve { idx: usize, lo: u64, hi: u64 },
    Swap { idx: usize },
    Done,
}

/// Closure-free pull-based ShortLex shrinker strictly descending in `(len, lexicographic)`.
#[derive(Clone, Debug)]
pub struct ShrinkCursor {
    best: Vec<u64>,
    spans: Vec<StepSpan>,
    candidate: Vec<u64>,
    phase: ShrinkPhase,
    probes: usize,
    max_probes: usize,
    waiting_report: bool,
}

impl ShrinkCursor {
    pub fn new(initial: Vec<u64>, spans: Vec<StepSpan>, max_probes: usize) -> Self {
        let phase = if !spans.is_empty() {
            ShrinkPhase::Spans { idx: 0 }
        } else if initial.len() > 1 {
            ShrinkPhase::Ddmin { chunk: (initial.len() / 2).max(1), pos: 0 }
        } else {
            ShrinkPhase::Zero { idx: 0 }
        };
        Self { best: initial, spans, candidate: Vec::new(), phase, probes: 0, max_probes, waiting_report: false }
    }

    pub fn best(&self) -> &[u64] { &self.best }
    pub fn probes_used(&self) -> usize { self.probes }

    pub fn next_candidate(&mut self) -> Option<&[u64]> {
        if self.waiting_report || self.probes >= self.max_probes { return None; }
        loop {
            match self.phase {
                ShrinkPhase::Spans { idx } => {
                    if idx >= self.spans.len() {
                        self.phase = if self.best.len() > 1 {
                            ShrinkPhase::Ddmin { chunk: (self.best.len() / 2).max(1), pos: 0 }
                        } else {
                            ShrinkPhase::Zero { idx: 0 }
                        };
                        continue;
                    }
                    let sp = self.spans[idx];
                    self.phase = ShrinkPhase::Spans { idx: idx + 1 };
                    if sp.start < sp.end && sp.end <= self.best.len() {
                        let mut cand = Vec::with_capacity(self.best.len() - (sp.end - sp.start));
                        cand.extend_from_slice(&self.best[..sp.start]);
                        cand.extend_from_slice(&self.best[sp.end..]);
                        if let Some(ls) = sp.len_slot.filter(|&l| l < cand.len() && cand[l] > 0) {
                            cand[ls] -= 1;
                        }
                        if is_shortlex_smaller(&cand, &self.best) { return self.emit(cand); }
                    }
                }
                ShrinkPhase::Ddmin { chunk, pos } => {
                    if self.best.is_empty() || chunk == 0 {
                        self.phase = ShrinkPhase::Zero { idx: 0 };
                        continue;
                    }
                    if pos >= self.best.len() {
                        self.phase = if chunk <= 1 { ShrinkPhase::Zero { idx: 0 } }
                        else { ShrinkPhase::Ddmin { chunk: chunk / 2, pos: 0 } };
                        continue;
                    }
                    let end = (pos + chunk).min(self.best.len());
                    let mut cand = Vec::with_capacity(self.best.len() - (end - pos));
                    cand.extend_from_slice(&self.best[..pos]);
                    cand.extend_from_slice(&self.best[end..]);
                    self.phase = ShrinkPhase::Ddmin { chunk, pos: pos + chunk };
                    if is_shortlex_smaller(&cand, &self.best) { return self.emit(cand); }
                }
                ShrinkPhase::Zero { idx } => {
                    if idx >= self.best.len() {
                        self.phase = ShrinkPhase::Halve { idx: 0, lo: 0, hi: 0 };
                        continue;
                    }
                    self.phase = ShrinkPhase::Zero { idx: idx + 1 };
                    if self.best[idx] > 0 {
                        let mut cand = self.best.clone();
                        cand[idx] = 0;
                        return self.emit(cand);
                    }
                }
                ShrinkPhase::Halve { idx, lo, hi } => {
                    if idx >= self.best.len() {
                        self.phase = ShrinkPhase::Swap { idx: 0 };
                        continue;
                    }
                    let cur = self.best[idx];
                    let eff_hi = if hi == 0 || hi > cur { cur } else { hi };
                    if cur <= 1 || lo + 1 >= eff_hi {
                        self.phase = ShrinkPhase::Halve { idx: idx + 1, lo: 0, hi: 0 };
                        continue;
                    }
                    let mut cand = self.best.clone();
                    cand[idx] = lo + (eff_hi - lo) / 2;
                    self.phase = ShrinkPhase::Halve { idx, lo, hi: eff_hi };
                    return self.emit(cand);
                }
                ShrinkPhase::Swap { idx } => {
                    if idx + 1 >= self.best.len() {
                        self.phase = ShrinkPhase::Done;
                        return None;
                    }
                    self.phase = ShrinkPhase::Swap { idx: idx + 1 };
                    if self.best[idx] > self.best[idx + 1] {
                        let mut cand = self.best.clone();
                        cand.swap(idx, idx + 1);
                        return self.emit(cand);
                    }
                }
                ShrinkPhase::Done => return None,
            }
        }
    }

    pub fn report(&mut self, still_fails: bool) {
        if !self.waiting_report { return; }
        self.waiting_report = false;
        if still_fails && is_shortlex_smaller(&self.candidate, &self.best) {
            let (new_len, old_len) = (self.candidate.len(), self.best.len());
            self.best = self.candidate.clone();
            match self.phase {
                ShrinkPhase::Spans { .. } if new_len < old_len => {
                    self.spans.clear();
                    self.phase = ShrinkPhase::Ddmin { chunk: (new_len / 2).max(1), pos: 0 };
                }
                ShrinkPhase::Ddmin { chunk, pos } if new_len < old_len => {
                    self.phase = ShrinkPhase::Ddmin {
                        chunk: chunk.min(new_len.max(1)),
                        pos: pos.saturating_sub(chunk).min(new_len),
                    };
                }
                ShrinkPhase::Halve { idx, lo, .. } if idx < self.best.len() => {
                    self.phase = ShrinkPhase::Halve { idx, lo, hi: self.best[idx] };
                }
                _ => {}
            }
        } else if let ShrinkPhase::Halve { idx, hi, .. } = self.phase {
            if let Some(&tried) = self.candidate.get(idx) {
                self.phase = ShrinkPhase::Halve { idx, lo: tried, hi };
            }
        }
    }

    fn emit(&mut self, cand: Vec<u64>) -> Option<&[u64]> {
        self.candidate = cand;
        self.probes += 1;
        self.waiting_report = true;
        Some(&self.candidate)
    }
}

#[inline]
pub fn is_shortlex_smaller(a: &[u64], b: &[u64]) -> bool {
    a.len() < b.len() || (a.len() == b.len() && a < b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bt1_rle_roundtrips_and_rejects_non_canonical_zero_runs() {
        let draws = vec![0, 0, 0, 5, 0, 12, 0, 0];
        let tok = encode_bt1("pagination_bug", 7, &draws);
        assert_eq!(tok, "bt1_14_pagination_bug_7_z3_5_0_12_z2");
        let parsed = decode_bt1(&tok).expect("decode");
        assert_eq!((parsed.suite.as_str(), parsed.seed, parsed.draws), ("pagination_bug", 7, draws));
        assert!(decode_bt1("bt1_3_foo_0_0_0").is_err());
        assert!(decode_bt1("bt1_3_foo_0_0_z2").is_err());
        assert!(decode_bt1("bt1_3_foo_0_z2_z3").is_err());
        assert!(decode_bt1("bt1_3_foo_0_z1").is_err());
    }

    #[test]
    fn shortlex_shrinker_reduces_pagination_bug_to_1_row() {
        let (seed, tape) = (0u64..16)
            .find_map(|s| {
                let mut t = Tape::fresh(s);
                let rows = t.draw_u64(1000).expect("draw");
                (rows > 1 && (rows / 25) * 25 < rows).then_some((s, t))
            })
            .expect("must find failing seed");
        let mut cursor = ShrinkCursor::new(tape.draws().to_vec(), Vec::new(), DEFAULT_SHRINK_PROBES);
        while let Some(cand) = cursor.next_candidate() {
            let mut t = Tape::shrink_candidate(cand.to_vec());
            let r = t.draw_u64(1000).unwrap_or(0);
            cursor.report((r / 25) * 25 < r);
        }
        assert_eq!(cursor.best(), &[1]);
        let decoded = decode_bt1(&encode_bt1("pagination", seed, cursor.best())).expect("decode");
        let mut replay = Tape::replaying_strict(decoded.draws);
        assert_eq!(replay.draw_u64(1000).expect("replay"), 1);
        replay.check_exact().expect("exact");
    }

    #[test]
    fn shortlex_shrinker_deletes_irrelevant_spans_and_minimizes_multi_draw_bug() {
        let mut tape = Tape::fresh(42);
        let _ = tape.draw_u64(10).expect("len slot");
        for i in 0..6 {
            let sp = tape.begin_span(Some(0));
            let _ = tape.draw_u64(100).expect("elem");
            if i == 3 { let _ = tape.draw_u64(100).expect("aux"); }
            tape.end_span(sp);
        }
        let mut initial = tape.draws().to_vec();
        initial[0] = 6;
        initial[4] = 77;
        let mut cursor = ShrinkCursor::new(initial, tape.spans().to_vec(), DEFAULT_SHRINK_PROBES);
        while let Some(cand) = cursor.next_candidate() {
            let fails = cand.iter().skip(1).any(|&v| v >= 10);
            cursor.report(fails);
        }
        assert_eq!(cursor.best(), &[0, 10]);
    }
}
