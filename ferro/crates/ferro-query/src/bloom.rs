use ferro_core::blake3::keyed_hash;
use ferro_core::intern::DefId;
use ferro_core::query::QueryKey;

pub const BLOOM_BANDS: usize = 32;
pub const BLOOM_PROBES: usize = 9;
pub const BLOOM_BITS_PER_KEY: usize = 24;
const MIN_BAND_WORDS: usize = 4;
const BLOOM_DOMAIN: [u8; 32] = *b"ferro.query.bloom32.v1.domain!!!";

/// 32-band foreign-only Bloom filter (~24 bits/key, 9 probes, ~0.003% FP rate).
/// Same-member observations (`dep.def_id == owner`) are intentionally excluded.
#[derive(Clone, Debug)]
pub struct ForeignBloom {
    bands: Vec<Vec<u64>>,
    band_bits: [usize; BLOOM_BANDS],
    foreign_keys: usize,
}

impl Default for ForeignBloom {
    fn default() -> Self {
        Self::with_expected_keys(64)
    }
}

impl ForeignBloom {
    pub fn with_expected_keys(expected_foreign_keys: usize) -> Self {
        let per_band_keys = expected_foreign_keys.div_ceil(BLOOM_BANDS).max(1);
        let bits = (per_band_keys * BLOOM_BITS_PER_KEY).max(MIN_BAND_WORDS * 64);
        let words = bits.div_ceil(64);
        let exact_bits = words * 64;
        Self {
            bands: vec![vec![0u64; words]; BLOOM_BANDS],
            band_bits: [exact_bits; BLOOM_BANDS],
            foreign_keys: 0,
        }
    }

    pub fn from_foreign_keys(keys: &[QueryKey]) -> Self {
        let mut bloom = Self::with_expected_keys(keys.len().max(1));
        for &k in keys {
            bloom.insert_raw(k);
        }
        bloom
    }

    #[inline]
    pub fn foreign_count(&self) -> usize {
        self.foreign_keys
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.foreign_keys == 0
    }

    /// Inserts `dep` only when `dep.def_id != owner` (foreign observation).
    /// Returns `true` if the dependency was foreign and recorded.
    pub fn insert_foreign(&mut self, owner: DefId, dep: QueryKey) -> bool {
        if dep.def_id == owner {
            return false;
        }
        self.insert_raw(dep);
        true
    }

    pub fn insert_raw(&mut self, dep: QueryKey) {
        let (band, h1, h2) = hash_key(dep);
        let bits = self.band_bits[band];
        let words = &mut self.bands[band];
        for i in 0..BLOOM_PROBES {
            let bit = (h1.wrapping_add((i as u64).wrapping_mul(h2)) as usize) % bits;
            words[bit >> 6] |= 1u64 << (bit & 63);
        }
        self.foreign_keys += 1;
    }

    /// Checks only 1 of the 32 bands (O(1), 9 bit tests).
    pub fn may_contain(&self, dep: QueryKey) -> bool {
        if self.foreign_keys == 0 {
            return false;
        }
        let (band, h1, h2) = hash_key(dep);
        let bits = self.band_bits[band];
        let words = &self.bands[band];
        for i in 0..BLOOM_PROBES {
            let bit = (h1.wrapping_add((i as u64).wrapping_mul(h2)) as usize) % bits;
            if (words[bit >> 6] & (1u64 << (bit & 63))) == 0 {
                return false;
            }
        }
        true
    }

    pub fn clear(&mut self) {
        for band in &mut self.bands {
            band.fill(0);
        }
        self.foreign_keys = 0;
    }
}

#[inline]
fn hash_key(dep: QueryKey) -> (usize, u64, u64) {
    let d = keyed_hash(&BLOOM_DOMAIN, &dep.to_selector_bytes());
    let b = d.as_bytes();
    let w0 = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    let w1 = u64::from_le_bytes([b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]]);
    let w2 = u64::from_le_bytes([b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23]]);
    let band = (w0 as usize) & (BLOOM_BANDS - 1);
    (band, w1, w2 | 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_core::query::Facet;

    #[test]
    fn skips_same_member_reads_and_maintains_ultra_low_false_positive_rate() {
        let mut bloom = ForeignBloom::with_expected_keys(2_000);
        let owner = DefId::from_canonical_name("app", "m", "owner");
        assert!(!bloom.insert_foreign(owner, QueryKey::new(Facet::Signature, owner)));
        assert_eq!(bloom.foreign_count(), 0);

        for i in 0..2_000u64 {
            let dep = DefId::from_canonical_name("app", "m", &format!("dep_{i}"));
            assert!(bloom.insert_foreign(owner, QueryKey::new(Facet::Signature, dep)));
        }
        for i in 0..2_000u64 {
            let dep = DefId::from_canonical_name("app", "m", &format!("dep_{i}"));
            assert!(bloom.may_contain(QueryKey::new(Facet::Signature, dep)));
        }

        let mut false_positives = 0usize;
        for i in 0..10_000u64 {
            let probe = DefId::from_canonical_name("app", "m", &format!("absent_{i}"));
            if bloom.may_contain(QueryKey::new(Facet::Signature, probe)) {
                false_positives += 1;
            }
        }
        // Expected ~0.003% (<1 in 10,000); assert < 0.2% generously to stay rock-solid.
        assert!(
            false_positives < 20,
            "unexpectedly high FP count: {false_positives}/10000"
        );
    }
}
