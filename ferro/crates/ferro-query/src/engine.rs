use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use ferro_core::blake3::{keyed_hash, Digest};
use ferro_core::intern::DefId;
use ferro_core::query::{CacheKey, Facet, ObservedRead, Presence, QueryKey, Reads, Stage};

use crate::bloom::ForeignBloom;
use crate::store::{FerroStore, StoreDelta};

const OUTPUT_DOMAIN: [u8; 32] = *b"ferro.query.facet_out.v1.domain!";
const PAGE_TARGET_MEMOS: usize = 64;
const DERIVED_FACETS: [Facet; 7] = [
    Facet::Signature,
    Facet::Fields,
    Facet::Effects,
    Facet::ControlFlowLoan,
    Facet::CheckedMir,
    Facet::ObjectShard,
    Facet::TestVerdict,
];

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RewindArc {
    pub from_rank: u32,
    pub to_rank: u32,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WaveStats {
    pub executed: usize,
    pub early_cutoffs: usize,
    pub clean_prefix_skips: usize,
    pub bloom_page_skips: usize,
    pub verified_clean: usize,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug)]
pub struct MemoEntry {
    pub key: QueryKey,
    pub cache_key: CacheKey,
    pub output_digest: Digest,
    pub payload: Vec<u8>,
    pub reads: Vec<ObservedRead>,
    pub rank: u32,
    pub verified_rev: u64,
}

#[derive(Clone, Debug)]
struct MemoPage {
    members: Vec<QueryKey>,
    bloom: ForeignBloom,
    max_rank: u32,
}

impl MemoPage {
    fn from_memos(memos: &[&MemoEntry]) -> Self {
        let mut members = Vec::with_capacity(memos.len());
        let mut foreign_reads = Vec::new();
        let mut max_rank = 0u32;
        for m in memos {
            members.push(m.key);
            max_rank = max_rank.max(m.rank);
            for obs in &m.reads {
                if obs.key.def_id != m.key.def_id {
                    foreign_reads.push(obs.key);
                }
            }
        }
        Self { members, bloom: ForeignBloom::from_foreign_keys(&foreign_reads), max_rank }
    }
}

/// Strategy trait implementing Blood's 3 early-cutoff firewalls via `Facet`:
/// 1. `Signature` (nominal shell with stable `DefId` handles — never foreign sig hashes),
/// 2. `Fields` / `Effects` split from `Signature`,
/// 3. `ControlFlowLoan` split from `CheckedMir`.
pub trait QueryProvider {
    fn compute(&self, reads: &mut dyn Reads, key: QueryKey) -> Vec<u8>;
}

pub struct RecordingReads<'a> {
    engine: &'a QueryEngine,
    owner: DefId,
    reads: Vec<ObservedRead>,
    max_dep_rank: u32,
    seen: HashMap<QueryKey, Presence>,
}

impl<'a> RecordingReads<'a> {
    fn new(engine: &'a QueryEngine, owner: DefId) -> Self {
        Self { engine, owner, reads: Vec::new(), max_dep_rank: 0, seen: HashMap::new() }
    }

    pub fn store(&self) -> &FerroStore { &self.engine.store }
    pub fn owner(&self) -> DefId { self.owner }
    pub fn recorded_reads(&self) -> &[ObservedRead] { &self.reads }
    pub fn derived_rank(&self) -> u32 { self.max_dep_rank.saturating_add(1) }

    pub fn read_payload(&mut self, key: QueryKey) -> Option<&'a [u8]> {
        let _ = self.read_digest(key);
        match key.facet {
            Facet::DefContent => self.engine.store.content_of(key.def_id),
            Facet::DefName => None,
            _ => self.engine.memos.get(&key).map(|m| m.payload.as_slice()),
        }
    }
}

impl Reads for RecordingReads<'_> {
    fn read_digest(&mut self, key: QueryKey) -> Presence {
        if let Some(&prev) = self.seen.get(&key) {
            return prev;
        }
        let (presence, dep_rank) = self.engine.observe_current(key);
        self.max_dep_rank = self.max_dep_rank.max(dep_rank);
        self.seen.insert(key, presence);
        self.reads.push(ObservedRead { key, presence });
        presence
    }
}

#[derive(Clone, Debug, Default)]
pub struct QueryEngine {
    pub store: FerroStore,
    memos: HashMap<QueryKey, MemoEntry>,
    pages: Vec<MemoPage>,
    pages_dirty: bool,
    rewinds: Vec<RewindArc>,
    invalidated: HashSet<QueryKey>,
    unsettled_ranks: BTreeMap<u32, usize>,
    revision: u64,
    last_wave: WaveStats,
}

impl QueryEngine {
    pub fn new(store: FerroStore) -> Self {
        Self { store, pages_dirty: true, ..Self::default() }
    }

    pub fn memo(&self, key: QueryKey) -> Option<&MemoEntry> { self.memos.get(&key) }
    pub fn memo_count(&self) -> usize { self.memos.len() }
    pub fn last_wave(&self) -> &WaveStats { &self.last_wave }
    pub fn page_count(&self) -> usize { self.pages.len() }
    pub fn max_page_rank(&self) -> u32 { self.pages.iter().map(|p| p.max_rank).max().unwrap_or(0) }

    pub fn record_rewind(&mut self, from_rank: u32, to_rank: u32) {
        let arc = RewindArc { from_rank, to_rank };
        if to_rank < from_rank && !self.rewinds.contains(&arc) {
            self.rewinds.push(arc);
        }
    }

    /// Computes `min(rank of unsettled invalidated memos)` closed downward over `rewinds`.
    /// Any memo with `rank < clean_prefix()` is provably clean in O(1).
    pub fn clean_prefix(&self) -> u32 {
        let Some((&mut_min, _)) = self.unsettled_ranks.iter().next() else {
            return u32::MAX;
        };
        let mut prefix = mut_min;
        loop {
            let mut lowered = false;
            for arc in &self.rewinds {
                if arc.from_rank >= prefix && arc.to_rank < prefix {
                    prefix = arc.to_rank;
                    lowered = true;
                }
            }
            if !lowered { break; }
        }
        prefix
    }

    /// Applies a `StoreDelta` using 32-band foreign-only Bloom pages to invalidate ONLY
    /// directly touched definitions and candidate foreign readers (never full-repo scan).
    pub fn apply_delta(&mut self, delta: &StoreDelta) -> usize {
        if delta.is_empty() {
            return 0;
        }
        self.revision += 1;
        if self.pages_dirty {
            self.rebuild_pages();
        }
        let mut stats = WaveStats::default();
        let marked = self.mark_readers_of(&delta.touched, &mut stats);
        self.last_wave.bloom_page_skips += stats.bloom_page_skips;
        marked
    }

    pub fn run_stage<S>(&mut self, facet: Facet, targets: &[DefId], stage: &S) -> WaveStats
    where
        for<'a> S: Stage<RecordingReads<'a>, Output = Vec<u8>>,
    {
        let start = Instant::now();
        let mut stats = WaveStats { bloom_page_skips: self.last_wave.bloom_page_skips, ..WaveStats::default() };
        self.revision += 1;
        let rev = self.revision;
        for &target in targets {
            let qk = QueryKey::new(facet, target);
            if self.try_skip_clean(qk, rev, &mut stats) { continue; }
            let (payload, reads, rank) = {
                let mut rec = RecordingReads::new(self, target);
                let out = stage.execute(&mut rec, target);
                let rank = rec.derived_rank(); (out, rec.reads, rank)
            };
            let _ = self.commit_memo(qk, payload, reads, rank, rev, &mut stats);
        }
        self.rebuild_pages();
        stats.elapsed_us = start.elapsed().as_micros() as u64;
        self.last_wave = stats.clone();
        stats
    }

    /// Executes an ordered incremental wave across topological `(rank, QueryKey)` frontiers
    /// using Blood's 3 early-cutoff firewalls and O(1) `clean_prefix` skipping.
    pub fn run_pipeline<P: QueryProvider>(&mut self, roots: &[QueryKey], provider: &P) -> WaveStats {
        let start = Instant::now();
        let mut stats = WaveStats { bloom_page_skips: self.last_wave.bloom_page_skips, ..WaveStats::default() };
        self.revision += 1;
        let rev = self.revision;

        while let Some((&min_rank, _)) = self.unsettled_ranks.iter().next() {
            let batch: Vec<QueryKey> = self
                .invalidated
                .iter()
                .copied()
                .filter(|k| self.memos.get(k).map(|m| m.rank) == Some(min_rank))
                .collect();
            if batch.is_empty() {
                self.unsettled_ranks.remove(&min_rank);
                continue;
            }
            for qk in batch {
                self.settle_query(qk, rev, provider, &mut stats);
            }
        }

        for &root in roots {
            if !self.try_skip_clean(root, rev, &mut stats) {
                self.settle_query(root, rev, provider, &mut stats);
            }
        }
        if self.pages_dirty {
            self.rebuild_pages();
        }
        stats.elapsed_us = start.elapsed().as_micros() as u64;
        self.last_wave = stats.clone();
        stats
    }

    fn settle_query<P: QueryProvider>(&mut self, qk: QueryKey, rev: u64, provider: &P, stats: &mut WaveStats) {
        self.clear_invalidated(qk);
        if let Some(existing) = self.memos.get(&qk) {
            if existing.verified_rev == rev { return; }
            if existing.reads.iter().all(|obs| self.observe_current(obs.key).0 == obs.presence) {
                if let Some(m) = self.memos.get_mut(&qk) { m.verified_rev = rev; }
                stats.verified_clean += 1;
                return;
            }
        }
        let (payload, reads, rank) = {
            let mut rec = RecordingReads::new(self, qk.def_id);
            let out = provider.compute(&mut rec, qk);
            let rank = rec.derived_rank(); (out, rec.reads, rank)
        };
        let (changed, was_existing) = self.commit_memo(qk, payload, reads, rank, rev, stats);
        if changed && was_existing {
            let _ = self.mark_readers_of(&[qk], stats);
        }
    }

    fn try_skip_clean(&mut self, qk: QueryKey, rev: u64, stats: &mut WaveStats) -> bool {
        if self.invalidated.contains(&qk) { return false; }
        let prefix = self.clean_prefix();
        if let Some(m) = self.memos.get_mut(&qk) {
            if m.verified_rev == rev { return true; }
            if m.rank < prefix {
                m.verified_rev = rev;
                stats.clean_prefix_skips += 1;
                return true;
            }
        }
        false
    }

    fn commit_memo(
        &mut self,
        qk: QueryKey,
        payload: Vec<u8>,
        reads: Vec<ObservedRead>,
        rank: u32,
        rev: u64,
        stats: &mut WaveStats,
    ) -> (bool, bool) {
        stats.executed += 1;
        let output_digest = keyed_hash(&OUTPUT_DOMAIN, &payload);
        let cache_key = CacheKey::from_reads(qk.facet, qk.def_id, &reads);
        let prev = self.memos.get(&qk).map(|m| (m.output_digest, m.rank));
        if let Some((_, old_r)) = prev {
            if rank < old_r { self.record_rewind(old_r, rank); }
        }
        let unchanged = prev.map(|(d, _)| d) == Some(output_digest);
        if unchanged { stats.early_cutoffs += 1; }
        self.memos.insert(
            qk,
            MemoEntry { key: qk, cache_key, output_digest, payload, reads, rank, verified_rev: rev },
        );
        self.pages_dirty = true;
        (!unchanged, prev.is_some())
    }

    fn mark_readers_of(&mut self, changed: &[QueryKey], stats: &mut WaveStats) -> usize {
        let changed_set: HashSet<QueryKey> = changed.iter().copied().collect();
        let changed_defs: HashSet<DefId> = changed.iter().map(|k| k.def_id).collect();
        let mut to_mark = Vec::new();
        for &def in &changed_defs {
            for facet in DERIVED_FACETS {
                let qk = QueryKey::new(facet, def);
                if !changed_set.contains(&qk)
                    && self.memos.get(&qk).is_some_and(|m| m.reads.iter().any(|r| changed_set.contains(&r.key)))
                {
                    to_mark.push(qk);
                }
            }
        }
        for page in &self.pages {
            if !changed.iter().any(|&tk| page.bloom.may_contain(tk)) {
                stats.bloom_page_skips += 1;
                continue;
            }
            for &mk in &page.members {
                if self.memos.get(&mk).is_some_and(|m| m.reads.iter().any(|r| changed_set.contains(&r.key))) {
                    to_mark.push(mk);
                }
            }
        }
        to_mark.into_iter().filter(|&mk| self.mark_invalidated(mk)).count()
    }

    fn observe_current(&self, key: QueryKey) -> (Presence, u32) {
        match key.facet {
            Facet::DefContent => (self.store.content_digest(key.def_id), 0),
            Facet::DefName => (self.store.name_digest(key.def_id), 0),
            _ => self.memos.get(&key).map_or((Presence::Absent, 0), |m| (Presence::Present(m.output_digest), m.rank)),
        }
    }

    fn mark_invalidated(&mut self, qk: QueryKey) -> bool {
        if !self.invalidated.insert(qk) { return false; }
        if let Some(m) = self.memos.get(&qk) {
            *self.unsettled_ranks.entry(m.rank).or_insert(0) += 1;
        }
        true
    }

    fn clear_invalidated(&mut self, qk: QueryKey) {
        if self.invalidated.remove(&qk) {
            if let Some(rank) = self.memos.get(&qk).map(|m| m.rank) {
                if let Some(cnt) = self.unsettled_ranks.get_mut(&rank) {
                    if *cnt <= 1 { self.unsettled_ranks.remove(&rank); } else { *cnt -= 1; }
                }
            }
        }
    }

    fn rebuild_pages(&mut self) {
        let mut ordered: Vec<&MemoEntry> = self.memos.values().collect();
        ordered.sort_unstable_by_key(|m| (m.rank, m.key.to_selector_bytes()));
        self.pages = ordered.chunks(PAGE_TARGET_MEMOS).map(MemoPage::from_memos).collect();
        self.pages_dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::DefName;

    struct FirewallPipeline {
        callees: HashMap<DefId, Vec<DefId>>,
        contents: HashMap<DefId, String>,
    }

    impl FirewallPipeline {
        fn field<'a>(raw: &'a str, prefix: &str) -> &'a str {
            raw.split('|').find_map(|p| p.strip_prefix(prefix)).unwrap_or("")
        }
    }

    impl QueryProvider for FirewallPipeline {
        fn compute(&self, reads: &mut dyn Reads, key: QueryKey) -> Vec<u8> {
            let _ = reads.read_digest(QueryKey::new(Facet::DefContent, key.def_id));
            let raw = self.contents.get(&key.def_id).map(String::as_str).unwrap_or("");
            match key.facet {
                Facet::Signature => {
                    let mut out = format!("sig:{}", Self::field(raw, "sig:"));
                    if let Some(cs) = self.callees.get(&key.def_id) {
                        for c in cs { out.push_str(&format!(",ref:{:x}", c.0)); }
                    }
                    out.into_bytes()
                }
                Facet::Fields => format!("fields:{}", Self::field(raw, "fields:")).into_bytes(),
                Facet::Effects => format!("eff:{}", Self::field(raw, "eff:")).into_bytes(),
                Facet::ControlFlowLoan => {
                    let _ = reads.read_digest(QueryKey::new(Facet::Signature, key.def_id));
                    let _ = reads.read_digest(QueryKey::new(Facet::Effects, key.def_id));
                    let mut out = format!("loan:{}", Self::field(raw, "loan:"));
                    if let Some(cs) = self.callees.get(&key.def_id) {
                        for &c in cs {
                            if let Presence::Present(d) = reads.read_digest(QueryKey::new(Facet::ControlFlowLoan, c)) {
                                out.push_str(&d.to_hex()[..8]);
                            }
                        }
                    }
                    out.into_bytes()
                }
                Facet::CheckedMir => {
                    let _ = reads.read_digest(QueryKey::new(Facet::Signature, key.def_id));
                    let _ = reads.read_digest(QueryKey::new(Facet::Effects, key.def_id));
                    let _ = reads.read_digest(QueryKey::new(Facet::ControlFlowLoan, key.def_id));
                    if let Some(cs) = self.callees.get(&key.def_id) {
                        for &c in cs {
                            let _ = reads.read_digest(QueryKey::new(Facet::Signature, c));
                            let _ = reads.read_digest(QueryKey::new(Facet::ControlFlowLoan, c));
                        }
                    }
                    format!("mir:{}", Self::field(raw, "body:")).into_bytes()
                }
                _ => Vec::new(),
            }
        }
    }

    #[test]
    fn three_early_cutoff_firewalls_isolate_body_edits_and_run_under_200ms_at_5000_defs() {
        const N: usize = 5_000;
        let mut store = FerroStore::new();
        let mut ids = Vec::with_capacity(N);
        let mut callees: HashMap<DefId, Vec<DefId>> = HashMap::new();
        let mut contents: HashMap<DefId, String> = HashMap::new();
        for i in 0..N {
            let name = DefName::new("app", "mod", format!("f_{i}"));
            let id = DefId::from_canonical_name("app", "mod", &name.name);
            let text = format!("sig:u64->u64|fields:x:u64|eff:pure|loan:none|body:return_{i}");
            store.upsert_def(id, name, text.as_bytes().to_vec()).expect("upsert");
            ids.push(id);
            contents.insert(id, text);
            if i > 0 {
                let mut deps = vec![ids[i - 1]];
                if i >= 7 { deps.push(ids[i / 2]); }
                callees.insert(id, deps);
            }
        }
        let mut engine = QueryEngine::new(store);
        let mut pipeline = FirewallPipeline { callees, contents };
        let mut all_roots = Vec::with_capacity(N * 5);
        for &id in &ids {
            for f in [Facet::Signature, Facet::Fields, Facet::Effects, Facet::ControlFlowLoan, Facet::CheckedMir] {
                all_roots.push(QueryKey::new(f, id));
            }
        }
        assert_eq!(engine.run_pipeline(&all_roots, &pipeline).executed, N * 5);

        let edited_id = ids[0];
        let edited_text = "sig:u64->u64|fields:x:u64|eff:pure|loan:none|body:return_0_plus_1".to_owned();
        pipeline.contents.insert(edited_id, edited_text.clone());
        let delta = engine.store.upsert_def(edited_id, DefName::new("app", "mod", "f_0"), edited_text.into_bytes()).expect("edit");
        let _ = engine.apply_delta(&delta);

        let warm = engine.run_pipeline(&all_roots, &pipeline);
        assert_eq!(warm.executed, 5);
        assert_eq!(warm.early_cutoffs, 4);
        assert_eq!(warm.clean_prefix_skips, (N - 1) * 5);
        assert!(warm.elapsed_us < 200_000, "took {} us", warm.elapsed_us);
    }

    #[test]
    fn clean_prefix_respects_rewind_arcs_conservatively() {
        let mut store = FerroStore::new();
        let a = DefId::from_canonical_name("p", "m", "a");
        let b = DefId::from_canonical_name("p", "m", "b");
        store.upsert_def(a, DefName::new("p", "m", "a"), b"a".to_vec()).expect("a");
        store.upsert_def(b, DefName::new("p", "m", "b"), b"b".to_vec()).expect("b");
        struct ConstStage;
        impl<'a> Stage<RecordingReads<'a>> for ConstStage {
            type Output = Vec<u8>;
            fn execute(&self, reads: &mut RecordingReads<'a>, target: DefId) -> Vec<u8> {
                let _ = reads.read_digest(QueryKey::new(Facet::DefContent, target));
                vec![1]
            }
        }
        let mut engine = QueryEngine::new(store);
        let _ = engine.run_stage(Facet::Signature, &[a, b], &ConstStage);
        engine.record_rewind(5, 1);
        engine.unsettled_ranks.insert(6, 1);
        assert_eq!(engine.clean_prefix(), 6);
        engine.record_rewind(7, 1);
        assert_eq!(engine.clean_prefix(), 1);
    }
}
