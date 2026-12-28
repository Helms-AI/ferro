use crate::blake3::{keyed_hash, Digest};
use crate::intern::DefId;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Facet {
    DefContent = 1,
    DefName = 2,
    Signature = 3,
    Fields = 4,
    Effects = 5,
    ControlFlowLoan = 6,
    CheckedMir = 7,
    ObjectShard = 8,
    TestVerdict = 9,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct QueryKey {
    pub facet: Facet,
    pub def_id: DefId,
}

impl QueryKey {
    pub const fn new(facet: Facet, def_id: DefId) -> Self {
        Self { facet, def_id }
    }

    pub fn to_selector_bytes(&self) -> [u8; 17] {
        let mut out = [0u8; 17];
        out[0] = self.facet as u8;
        out[1..17].copy_from_slice(&self.def_id.0.to_le_bytes());
        out
    }
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Presence {
    Present(Digest),
    Absent,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ObservedRead {
    pub key: QueryKey,
    pub presence: Presence,
}

pub trait Reads {
    fn read_digest(&mut self, key: QueryKey) -> Presence;
}

pub trait Stage<R: Reads> {
    type Output;
    fn execute(&self, reads: &mut R, target: DefId) -> Self::Output;
}

const CACHE_KEY_DOMAIN: [u8; 32] = *b"ferro.query.cache_key.v1.domain!";

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct CacheKey(pub Digest);

impl CacheKey {
    /// Deterministic order-independent keyed BLAKE3 digest over sorted `ObservedRead`s.
    pub fn from_reads(facet: Facet, target: DefId, reads: &[ObservedRead]) -> Self {
        let mut sorted = reads.to_vec();
        sorted.sort_unstable_by_key(|r| r.key.to_selector_bytes());
        sorted.dedup_by_key(|r| r.key);

        let mut buf = Vec::with_capacity(17 + sorted.len() * 50);
        buf.extend_from_slice(&QueryKey::new(facet, target).to_selector_bytes());
        for obs in &sorted {
            buf.extend_from_slice(&obs.key.to_selector_bytes());
            match obs.presence {
                Presence::Absent => buf.push(0),
                Presence::Present(d) => {
                    buf.push(1);
                    buf.extend_from_slice(d.as_bytes());
                }
            }
        }
        Self(keyed_hash(&CACHE_KEY_DOMAIN, &buf))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blake3::hash;

    #[test]
    fn cache_key_is_order_independent_and_distinguishes_negative_reads() {
        let target = DefId::from_canonical_name("app", "math", "sum");
        let dep_a = QueryKey::new(Facet::Signature, DefId::from_canonical_name("app", "math", "a"));
        let dep_b = QueryKey::new(Facet::Effects, DefId::from_canonical_name("app", "math", "b"));

        let r1 = ObservedRead {
            key: dep_a,
            presence: Presence::Present(hash(b"sig_a_v1")),
        };
        let r2 = ObservedRead {
            key: dep_b,
            presence: Presence::Absent,
        };

        let k_ab = CacheKey::from_reads(Facet::CheckedMir, target, &[r1, r2]);
        let k_ba = CacheKey::from_reads(Facet::CheckedMir, target, &[r2, r1]);
        assert_eq!(k_ab, k_ba);

        let r2_present = ObservedRead {
            key: dep_b,
            presence: Presence::Present(hash(b"eff_b_v1")),
        };
        let k_present = CacheKey::from_reads(Facet::CheckedMir, target, &[r1, r2_present]);
        assert_ne!(k_ab, k_present);
    }
}
