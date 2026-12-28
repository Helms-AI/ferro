use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use ferro_core::blake3::{keyed_hash, Digest};
use ferro_core::intern::DefId;

use crate::store::{read_str, read_u128, read_u32, read_u64, write_str, StoreEnvelope, StoreError};

const VERDICT_DOMAIN_TAG: u32 = 2;
const WITNESS_DOMAIN_TAG: u32 = 3;
const PURE_KEY_DOMAIN: [u8; 32] = *b"ferro.verdict.pure.v1.domain!!!!";
const TARGET_KEY_DOMAIN: [u8; 32] = *b"ferro.verdict.target.v1.domain!!";
const REVOCATION_DOMAIN: [u8; 32] = *b"ferro.verdict.revoke.v1.domain!!";
const MAX_WITNESSES_PER_KEY: usize = 4;

/// Compiler-proven 5-tier test purity classification (mirroring Blood's `TestTier`).
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum TestTier {
    Pure = 0,
    TargetPure = 1,
    Sandboxed = 2,
    RunDependent = 3,
    HostEffectful = 4,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub struct TestEffectFacts {
    pub deterministic: bool,
    pub reads_target_layout: bool,
    pub uses_sandboxed_virtual_io: bool,
    pub ambient_caps_mask: u32,
    pub uses_ffi: bool,
    pub observes_runtime_alloc_or_steps: bool,
}

impl TestTier {
    pub fn classify(facts: &TestEffectFacts) -> Self {
        if facts.uses_ffi || facts.ambient_caps_mask != 0 { Self::HostEffectful }
        else if !facts.deterministic || facts.observes_runtime_alloc_or_steps { Self::RunDependent }
        else if facts.uses_sandboxed_virtual_io { Self::Sandboxed }
        else if facts.reads_target_layout { Self::TargetPure }
        else { Self::Pure }
    }

    #[inline]
    pub const fn is_cacheable(self) -> bool {
        matches!(self, Self::Pure | Self::TargetPure | Self::Sandboxed)
    }

    pub fn from_u8(raw: u8) -> Result<Self, StoreError> {
        match raw {
            0 => Ok(Self::Pure),
            1 => Ok(Self::TargetPure),
            2 => Ok(Self::Sandboxed),
            3 => Ok(Self::RunDependent),
            4 => Ok(Self::HostEffectful),
            _ => Err(StoreError::CorruptEnvelope("invalid TestTier ordinal")),
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct VerdictKey(pub Digest);

impl VerdictKey {
    /// Target- and C-compiler-independent cache key for `TestTier::Pure` tests.
    pub fn for_pure(compiler: Digest, std_d: Digest, test_def: DefId, cone: Digest, plan: Digest) -> Self {
        let mut buf = Vec::with_capacity(144);
        buf.extend_from_slice(compiler.as_bytes());
        buf.extend_from_slice(std_d.as_bytes());
        buf.extend_from_slice(&test_def.0.to_le_bytes());
        buf.extend_from_slice(cone.as_bytes());
        buf.extend_from_slice(plan.as_bytes());
        Self(keyed_hash(&PURE_KEY_DOMAIN, &buf))
    }

    /// Target- and toolchain-scoped cache key for `TargetPure` and `Sandboxed` tests.
    pub fn for_target(
        compiler: Digest,
        std_d: Digest,
        target: &str,
        cc: Digest,
        test_def: DefId,
        cone: Digest,
        plan: Digest,
    ) -> Self {
        let mut buf = Vec::with_capacity(180 + target.len());
        buf.extend_from_slice(compiler.as_bytes());
        buf.extend_from_slice(std_d.as_bytes());
        write_str(&mut buf, target);
        buf.extend_from_slice(cc.as_bytes());
        buf.extend_from_slice(&test_def.0.to_le_bytes());
        buf.extend_from_slice(cone.as_bytes());
        buf.extend_from_slice(plan.as_bytes());
        Self(keyed_hash(&TARGET_KEY_DOMAIN, &buf))
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VerdictRecord {
    pub test_def: DefId,
    pub tier: TestTier,
    pub duration_ns: u64,
    pub cone_digest: Digest,
}

/// Body-hash-free counterexample witness: keyed strictly by `(test_def, target)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FailureWitness {
    pub test_def: DefId,
    pub target: String,
    pub seed: u64,
    pub draws: Vec<u64>,
    pub token: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VerdictLookup {
    Hit(VerdictRecord),
    BlockedByWitness(Vec<FailureWitness>),
    Miss,
    Uncacheable(TestTier),
}

#[derive(Clone, Debug)]
pub struct VerdictCache {
    root: Option<PathBuf>,
    verdicts: HashMap<VerdictKey, VerdictRecord>,
    witnesses: BTreeMap<(DefId, String), Vec<FailureWitness>>,
    revocation_nonce: Digest,
    revocation_seq: u64,
}

impl Default for VerdictCache {
    fn default() -> Self { Self::in_memory() }
}

impl VerdictCache {
    pub fn in_memory() -> Self {
        Self {
            root: None,
            verdicts: HashMap::new(),
            witnesses: BTreeMap::new(),
            revocation_nonce: Digest::ZERO,
            revocation_seq: 0,
        }
    }

    pub fn open_disk(root: impl AsRef<Path>) -> Result<Self, StoreError> {
        let root_path = root.as_ref().to_path_buf();
        fs::create_dir_all(root_path.join("verdicts")).map_err(|e| StoreError::Io(e.to_string()))?;
        fs::create_dir_all(root_path.join("witnesses")).map_err(|e| StoreError::Io(e.to_string()))?;
        Ok(Self { root: Some(root_path), ..Self::in_memory() })
    }

    pub fn revocation_nonce(&self) -> Digest { self.revocation_nonce }

    pub fn lookup(&mut self, tier: TestTier, key: VerdictKey, test_def: DefId, target: &str) -> VerdictLookup {
        if !tier.is_cacheable() { return VerdictLookup::Uncacheable(tier); }
        let ws = self.load_witnesses(test_def, target);
        if !ws.is_empty() { return VerdictLookup::BlockedByWitness(ws); }
        if let Some(rec) = self.verdicts.get(&key) { return VerdictLookup::Hit(rec.clone()); }
        if let Some(path) = self.verdict_path(key).filter(|p| p.exists()) {
            if let Ok(rec) = Self::read_verdict_file(&path) {
                self.verdicts.insert(key, rec.clone());
                return VerdictLookup::Hit(rec);
            }
        }
        VerdictLookup::Miss
    }

    pub fn record_pass(&mut self, key: VerdictKey, record: VerdictRecord, target: &str) -> Result<bool, StoreError> {
        if !record.tier.is_cacheable() { return Ok(false); }
        self.clear_witnesses(record.test_def, target);
        if let Some(path) = self.verdict_path(key) {
            let mut buf = Vec::with_capacity(57);
            buf.extend_from_slice(&record.test_def.0.to_le_bytes());
            buf.push(record.tier as u8);
            buf.extend_from_slice(&record.duration_ns.to_le_bytes());
            buf.extend_from_slice(record.cone_digest.as_bytes());
            StoreEnvelope::write_atomic(&path, VERDICT_DOMAIN_TAG, &buf)?;
        }
        self.verdicts.insert(key, record);
        Ok(true)
    }

    /// Fail-closed revocation: evict cached pass, rotate nonce, persist body-hash-free witness.
    pub fn record_failure(&mut self, key: VerdictKey, witness: FailureWitness) -> Result<(), StoreError> {
        self.verdicts.remove(&key);
        if let Some(path) = self.verdict_path(key) { let _ = fs::remove_file(path); }
        self.revocation_seq += 1;
        let mut rbuf = Vec::with_capacity(56);
        rbuf.extend_from_slice(self.revocation_nonce.as_bytes());
        rbuf.extend_from_slice(&self.revocation_seq.to_le_bytes());
        rbuf.extend_from_slice(&witness.test_def.0.to_le_bytes());
        self.revocation_nonce = keyed_hash(&REVOCATION_DOMAIN, &rbuf);

        let wkey = (witness.test_def, witness.target.clone());
        let list = self.witnesses.entry(wkey.clone()).or_default();
        if !list.iter().any(|w| w.token == witness.token) {
            if list.len() >= MAX_WITNESSES_PER_KEY { list.remove(0); }
            list.push(witness);
        }
        if let Some(path) = self.witness_path(wkey.0, &wkey.1) {
            let snap = self.witnesses.get(&wkey).cloned().unwrap_or_default();
            Self::write_witness_file(&path, &snap)?;
        }
        Ok(())
    }

    pub fn load_witnesses(&mut self, test_def: DefId, target: &str) -> Vec<FailureWitness> {
        let wkey = (test_def, target.to_owned());
        if let Some(mem) = self.witnesses.get(&wkey) { return mem.clone(); }
        if let Some(path) = self.witness_path(test_def, target).filter(|p| p.exists()) {
            if let Ok(loaded) = Self::read_witness_file(&path) {
                self.witnesses.insert(wkey, loaded.clone());
                return loaded;
            }
        }
        Vec::new()
    }

    pub fn clear_witnesses(&mut self, test_def: DefId, target: &str) {
        self.witnesses.remove(&(test_def, target.to_owned()));
        if let Some(path) = self.witness_path(test_def, target) { let _ = fs::remove_file(path); }
    }

    fn verdict_path(&self, key: VerdictKey) -> Option<PathBuf> {
        let hex = key.0.to_hex();
        self.root.as_ref().map(|r| r.join("verdicts").join(&hex[..2]).join(format!("{hex}.fv1")))
    }

    fn witness_path(&self, test_def: DefId, target: &str) -> Option<PathBuf> {
        let mut kbuf = Vec::with_capacity(20 + target.len());
        kbuf.extend_from_slice(&test_def.0.to_le_bytes());
        write_str(&mut kbuf, target);
        let hex = keyed_hash(&REVOCATION_DOMAIN, &kbuf).to_hex();
        self.root.as_ref().map(|r| r.join("witnesses").join(&hex[..2]).join(format!("{hex}.fw1")))
    }

    fn read_verdict_file(path: &Path) -> Result<VerdictRecord, StoreError> {
        let p = StoreEnvelope::read_verified(path, VERDICT_DOMAIN_TAG)?;
        if p.len() != 57 { return Err(StoreError::CorruptEnvelope("bad verdict length")); }
        Ok(VerdictRecord {
            test_def: DefId(u128::from_le_bytes(p[0..16].try_into().unwrap())),
            tier: TestTier::from_u8(p[16])?,
            duration_ns: u64::from_le_bytes(p[17..25].try_into().unwrap()),
            cone_digest: Digest::from_bytes(p[25..57].try_into().unwrap()),
        })
    }

    fn write_witness_file(path: &Path, list: &[FailureWitness]) -> Result<(), StoreError> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(list.len() as u32).to_le_bytes());
        for w in list {
            buf.extend_from_slice(&w.test_def.0.to_le_bytes());
            write_str(&mut buf, &w.target);
            buf.extend_from_slice(&w.seed.to_le_bytes());
            write_str(&mut buf, &w.token);
            buf.extend_from_slice(&(w.draws.len() as u32).to_le_bytes());
            for &d in &w.draws { buf.extend_from_slice(&d.to_le_bytes()); }
        }
        StoreEnvelope::write_atomic(path, WITNESS_DOMAIN_TAG, &buf)
    }

    fn read_witness_file(path: &Path) -> Result<Vec<FailureWitness>, StoreError> {
        let p = StoreEnvelope::read_verified(path, WITNESS_DOMAIN_TAG)?;
        let mut cur = 0usize;
        let count = read_u32(&p, &mut cur)? as usize;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let test_def = DefId(read_u128(&p, &mut cur)?);
            let target = read_str(&p, &mut cur)?;
            let seed = read_u64(&p, &mut cur)?;
            let token = read_str(&p, &mut cur)?;
            let dlen = read_u32(&p, &mut cur)? as usize;
            let mut draws = Vec::with_capacity(dlen);
            for _ in 0..dlen { draws.push(read_u64(&p, &mut cur)?); }
            out.push(FailureWitness { test_def, target, seed, draws, token });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_core::blake3::hash;

    #[test]
    fn five_tier_classification_and_target_independent_pure_cache() {
        let pure = TestTier::classify(&TestEffectFacts { deterministic: true, ..Default::default() });
        assert_eq!(pure, TestTier::Pure);
        assert!(pure.is_cacheable());
        let effectful = TestTier::classify(&TestEffectFacts { deterministic: true, ambient_caps_mask: 1, ..Default::default() });
        assert_eq!(effectful, TestTier::HostEffectful);
        assert!(!effectful.is_cacheable());

        let dir = std::env::temp_dir().join(format!("ferro_verdicts_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut cache = VerdictCache::open_disk(&dir).expect("open");
        let test_def = DefId::from_canonical_name("app", "t", "pure_math");
        let key = VerdictKey::for_pure(hash(b"c"), hash(b"std"), test_def, hash(b"cone"), hash(b"plan"));

        assert_eq!(cache.lookup(TestTier::Pure, key, test_def, "arm64-darwin"), VerdictLookup::Miss);
        let rec = VerdictRecord { test_def, tier: TestTier::Pure, duration_ns: 1200, cone_digest: hash(b"cone") };
        assert!(cache.record_pass(key, rec.clone(), "arm64-darwin").expect("record"));

        let mut reopened = VerdictCache::open_disk(&dir).expect("reopen");
        assert_eq!(reopened.lookup(TestTier::Pure, key, test_def, "x86_64-linux"), VerdictLookup::Hit(rec));

        let old_nonce = reopened.revocation_nonce();
        reopened.record_failure(
            key,
            FailureWitness {
                test_def,
                target: "arm64-darwin".to_owned(),
                seed: 5,
                draws: vec![0, 0, 42],
                token: "bt1_9_pure_math_5_z2_42".to_owned(),
            },
        ).expect("revoke");
        assert_ne!(reopened.revocation_nonce(), old_nonce);

        let new_key = VerdictKey::for_pure(hash(b"c"), hash(b"std"), test_def, hash(b"cone_v2"), hash(b"plan"));
        match reopened.lookup(TestTier::Pure, new_key, test_def, "arm64-darwin") {
            VerdictLookup::BlockedByWitness(ws) => assert_eq!(ws[0].draws, vec![0, 0, 42]),
            other => panic!("expected BlockedByWitness, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
