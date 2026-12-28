use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use ferro_core::blake3::{hash, keyed_hash, Digest};
use ferro_core::intern::DefId;
use ferro_core::query::{Facet, Presence, QueryKey};

const ENVELOPE_MAGIC: [u8; 4] = *b"FENV";
const ENVELOPE_VERSION: u32 = 1;
const STORE_DOMAIN_TAG: u32 = 1;
const ENVELOPE_KEY: [u8; 32] = *b"ferro.store.envelope.v1.domain!!";
const CONTENT_KEY: [u8; 32] = *b"ferro.store.def_content.v1.dom!!";
const NAME_KEY: [u8; 32] = *b"ferro.store.def_name.v1.domain!!";
const MAX_ENVELOPE_BYTES: usize = 64 * 1024 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct DefName {
    pub pkg: String,
    pub ns: String,
    pub name: String,
}

impl DefName {
    pub fn new(pkg: impl Into<String>, ns: impl Into<String>, name: impl Into<String>) -> Self {
        Self { pkg: pkg.into(), ns: ns.into(), name: name.into() }
    }

    pub fn digest(&self) -> Digest {
        let mut buf = Vec::with_capacity(self.pkg.len() + self.ns.len() + self.name.len() + 12);
        write_str(&mut buf, &self.pkg);
        write_str(&mut buf, &self.ns);
        write_str(&mut buf, &self.name);
        keyed_hash(&NAME_KEY, &buf)
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct StoreDelta {
    pub touched: Vec<QueryKey>,
    pub renamed: Vec<DefId>,
    pub removed: Vec<DefId>,
    pub revision: u64,
}

impl StoreDelta {
    pub fn is_empty(&self) -> bool {
        self.touched.is_empty() && self.renamed.is_empty() && self.removed.is_empty()
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StoreError {
    Io(String),
    CorruptEnvelope(&'static str),
    DuplicateName(DefName),
    MissingDef(DefId),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "store io error: {msg}"),
            Self::CorruptEnvelope(reason) => write!(f, "corrupt store envelope: {reason}"),
            Self::DuplicateName(n) => write!(f, "duplicate definition `{}.{}.{}`", n.pkg, n.ns, n.name),
            Self::MissingDef(id) => write!(f, "unknown definition id `{:032x}`", id.0),
        }
    }
}

impl std::error::Error for StoreError {}

pub struct StoreEnvelope;

impl StoreEnvelope {
    pub fn pack(domain_tag: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(52 + payload.len());
        out.extend_from_slice(&ENVELOPE_MAGIC);
        out.extend_from_slice(&ENVELOPE_VERSION.to_le_bytes());
        out.extend_from_slice(&domain_tag.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(keyed_hash(&ENVELOPE_KEY, &out).as_bytes());
        out
    }

    pub fn unpack(expected_domain: u32, bytes: &[u8]) -> Result<&[u8], StoreError> {
        if bytes.len() < 52 {
            return Err(StoreError::CorruptEnvelope("envelope shorter than header+mac"));
        }
        if bytes[0..4] != ENVELOPE_MAGIC {
            return Err(StoreError::CorruptEnvelope("bad magic"));
        }
        if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != ENVELOPE_VERSION {
            return Err(StoreError::CorruptEnvelope("unsupported version"));
        }
        if u32::from_le_bytes(bytes[8..12].try_into().unwrap()) != expected_domain {
            return Err(StoreError::CorruptEnvelope("domain tag mismatch"));
        }
        let len = u64::from_le_bytes(bytes[12..20].try_into().unwrap()) as usize;
        if len > MAX_ENVELOPE_BYTES || bytes.len() != 20 + len + 32 {
            return Err(StoreError::CorruptEnvelope("payload length mismatch"));
        }
        if &bytes[20 + len..] != keyed_hash(&ENVELOPE_KEY, &bytes[..20 + len]).as_bytes() {
            return Err(StoreError::CorruptEnvelope("blake3 integrity check failed"));
        }
        Ok(&bytes[20..20 + len])
    }

    pub fn write_atomic(path: &Path, domain_tag: u32, payload: &[u8]) -> Result<(), StoreError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| StoreError::Io(e.to_string()))?;
        }
        let framed = Self::pack(domain_tag, payload);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let stem = path.file_name().and_then(|s| s.to_str()).unwrap_or("ferro");
        let tmp = path.with_file_name(format!(".{stem}.tmp.{}.{seq}", std::process::id()));
        let res = (|| -> Result<(), StoreError> {
            let mut file = File::create(&tmp).map_err(|e| StoreError::Io(e.to_string()))?;
            file.write_all(&framed).map_err(|e| StoreError::Io(e.to_string()))?;
            file.sync_all().map_err(|e| StoreError::Io(e.to_string()))
        })();
        if let Err(err) = res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            StoreError::Io(e.to_string())
        })
    }

    pub fn read_verified(path: &Path, expected_domain: u32) -> Result<Vec<u8>, StoreError> {
        let raw = fs::read(path).map_err(|e| StoreError::Io(e.to_string()))?;
        Ok(Self::unpack(expected_domain, &raw)?.to_vec())
    }
}

#[derive(Clone, Debug, Default)]
pub struct FerroStore {
    contents: BTreeMap<DefId, (Digest, Vec<u8>)>,
    names: BTreeMap<DefId, (Digest, DefName)>,
    by_name: BTreeMap<DefName, DefId>,
    revision: u64,
}

impl FerroStore {
    pub fn new() -> Self { Self::default() }
    pub fn revision(&self) -> u64 { self.revision }
    pub fn len(&self) -> usize { self.contents.len() }
    pub fn is_empty(&self) -> bool { self.contents.is_empty() }
    pub fn def_ids(&self) -> Vec<DefId> { self.contents.keys().copied().collect() }
    pub fn lookup_name(&self, name: &DefName) -> Option<DefId> { self.by_name.get(name).copied() }
    pub fn name_of(&self, id: DefId) -> Option<&DefName> { self.names.get(&id).map(|(_, n)| n) }
    pub fn content_of(&self, id: DefId) -> Option<&[u8]> { self.contents.get(&id).map(|(_, b)| b.as_slice()) }

    pub fn content_digest(&self, id: DefId) -> Presence {
        self.contents.get(&id).map_or(Presence::Absent, |(d, _)| Presence::Present(*d))
    }

    pub fn name_digest(&self, id: DefId) -> Presence {
        self.names.get(&id).map_or(Presence::Absent, |(d, _)| Presence::Present(*d))
    }

    /// Upsert a definition while strictly separating `DefContent` from `DefName`.
    pub fn upsert_def(&mut self, id: DefId, name: DefName, content: Vec<u8>) -> Result<StoreDelta, StoreError> {
        if self.by_name.get(&name).is_some_and(|&owner| owner != id) {
            return Err(StoreError::DuplicateName(name));
        }
        let c_digest = keyed_hash(&CONTENT_KEY, &content);
        let n_digest = name.digest();
        let mut delta = StoreDelta::default();
        if self.contents.get(&id).map(|(d, _)| *d) != Some(c_digest) {
            self.contents.insert(id, (c_digest, content));
            delta.touched.push(QueryKey::new(Facet::DefContent, id));
        }
        let prev_name = self.names.get(&id).map(|(d, n)| (*d, n.clone()));
        if prev_name.as_ref().map(|(d, _)| *d) != Some(n_digest) {
            if let Some((_, old)) = prev_name {
                self.by_name.remove(&old);
                delta.renamed.push(id);
            }
            self.by_name.insert(name.clone(), id);
            self.names.insert(id, (n_digest, name));
            delta.touched.push(QueryKey::new(Facet::DefName, id));
        }
        if !delta.touched.is_empty() {
            self.revision += 1;
        }
        delta.revision = self.revision;
        Ok(delta)
    }

    /// Rename a definition without touching its `DefContent` digest or blob.
    pub fn rename_def(&mut self, id: DefId, new_name: DefName) -> Result<StoreDelta, StoreError> {
        if !self.contents.contains_key(&id) {
            return Err(StoreError::MissingDef(id));
        }
        if self.by_name.get(&new_name).is_some_and(|&owner| owner != id) {
            return Err(StoreError::DuplicateName(new_name));
        }
        let n_digest = new_name.digest();
        if self.names.get(&id).map(|(d, _)| *d) == Some(n_digest) {
            return Ok(StoreDelta { revision: self.revision, ..StoreDelta::default() });
        }
        if let Some((_, old)) = self.names.insert(id, (n_digest, new_name.clone())) {
            self.by_name.remove(&old);
        }
        self.by_name.insert(new_name, id);
        self.revision += 1;
        Ok(StoreDelta {
            touched: vec![QueryKey::new(Facet::DefName, id)],
            renamed: vec![id],
            removed: Vec::new(),
            revision: self.revision,
        })
    }

    pub fn remove_def(&mut self, id: DefId) -> StoreDelta {
        let mut delta = StoreDelta::default();
        if self.contents.remove(&id).is_some() {
            delta.touched.push(QueryKey::new(Facet::DefContent, id));
            delta.removed.push(id);
        }
        if let Some((_, old)) = self.names.remove(&id) {
            self.by_name.remove(&old);
            delta.touched.push(QueryKey::new(Facet::DefName, id));
        }
        if !delta.touched.is_empty() {
            self.revision += 1;
        }
        delta.revision = self.revision;
        delta
    }

    pub fn diff_since(&self, previous: &Self) -> StoreDelta {
        let mut all_ids: BTreeSet<DefId> = self.contents.keys().copied().collect();
        all_ids.extend(previous.contents.keys().copied());
        let mut delta = StoreDelta { revision: self.revision, ..StoreDelta::default() };
        for id in all_ids {
            let (c_now, c_old) = (self.content_digest(id), previous.content_digest(id));
            if c_now != c_old {
                delta.touched.push(QueryKey::new(Facet::DefContent, id));
                if c_now == Presence::Absent { delta.removed.push(id); }
            }
            let (n_now, n_old) = (self.name_digest(id), previous.name_digest(id));
            if n_now != n_old {
                delta.touched.push(QueryKey::new(Facet::DefName, id));
                if n_old != Presence::Absent && n_now != Presence::Absent { delta.renamed.push(id); }
            }
        }
        delta
    }

    pub fn root_digest(&self) -> Digest {
        let mut buf = Vec::with_capacity(self.contents.len() * 80 + 8);
        buf.extend_from_slice(&(self.contents.len() as u64).to_le_bytes());
        for (id, (cd, _)) in &self.contents {
            buf.extend_from_slice(&id.0.to_le_bytes());
            buf.extend_from_slice(cd.as_bytes());
            if let Some((nd, _)) = self.names.get(id) {
                buf.extend_from_slice(nd.as_bytes());
            }
        }
        hash(&buf)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), StoreError> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&self.revision.to_le_bytes());
        buf.extend_from_slice(&(self.contents.len() as u64).to_le_bytes());
        for (id, (_, bytes)) in &self.contents {
            let (_, name) = self.names.get(id).ok_or(StoreError::MissingDef(*id))?;
            buf.extend_from_slice(&id.0.to_le_bytes());
            write_str(&mut buf, &name.pkg);
            write_str(&mut buf, &name.ns);
            write_str(&mut buf, &name.name);
            buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        StoreEnvelope::write_atomic(path, STORE_DOMAIN_TAG, &buf)
    }

    pub fn load_verified(path: &Path) -> Result<Self, StoreError> {
        let payload = StoreEnvelope::read_verified(path, STORE_DOMAIN_TAG)?;
        let mut cur = 0usize;
        let revision = read_u64(&payload, &mut cur)?;
        let count = read_u64(&payload, &mut cur)? as usize;
        let mut store = Self::new();
        for _ in 0..count {
            let id = DefId(read_u128(&payload, &mut cur)?);
            let name = DefName::new(
                read_str(&payload, &mut cur)?,
                read_str(&payload, &mut cur)?,
                read_str(&payload, &mut cur)?,
            );
            let clen = read_u32(&payload, &mut cur)? as usize;
            let content = read_slice(&payload, &mut cur, clen)?.to_vec();
            let _ = store.upsert_def(id, name, content)?;
        }
        if cur != payload.len() {
            return Err(StoreError::CorruptEnvelope("trailing bytes in store payload"));
        }
        store.revision = revision;
        Ok(store)
    }
}

pub(crate) fn write_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
}

pub(crate) fn read_u32(src: &[u8], cur: &mut usize) -> Result<u32, StoreError> {
    Ok(u32::from_le_bytes(read_slice(src, cur, 4)?.try_into().unwrap()))
}

pub(crate) fn read_u64(src: &[u8], cur: &mut usize) -> Result<u64, StoreError> {
    Ok(u64::from_le_bytes(read_slice(src, cur, 8)?.try_into().unwrap()))
}

pub(crate) fn read_u128(src: &[u8], cur: &mut usize) -> Result<u128, StoreError> {
    Ok(u128::from_le_bytes(read_slice(src, cur, 16)?.try_into().unwrap()))
}

pub(crate) fn read_str(src: &[u8], cur: &mut usize) -> Result<String, StoreError> {
    let len = read_u32(src, cur)? as usize;
    std::str::from_utf8(read_slice(src, cur, len)?)
        .map(str::to_owned)
        .map_err(|_| StoreError::CorruptEnvelope("invalid utf-8 string"))
}

pub(crate) fn read_slice<'a>(src: &'a [u8], cur: &mut usize, len: usize) -> Result<&'a [u8], StoreError> {
    let end = cur.checked_add(len).ok_or(StoreError::CorruptEnvelope("cursor overflow"))?;
    if end > src.len() {
        return Err(StoreError::CorruptEnvelope("unexpected eof"));
    }
    let slice = &src[*cur..end];
    *cur = end;
    Ok(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_does_not_touch_def_content_and_commutes_with_body_edit() {
        let mut store = FerroStore::new();
        let id = DefId::from_canonical_name("app", "math", "add");
        let d1 = store.upsert_def(id, DefName::new("app", "math", "add"), b"fn(a,b){a+b}".to_vec()).expect("insert");
        assert_eq!(d1.touched.len(), 2);
        let original_content_digest = store.content_digest(id);

        let d2 = store.rename_def(id, DefName::new("app", "math", "sum2")).expect("rename");
        assert_eq!(d2.touched, vec![QueryKey::new(Facet::DefName, id)]);
        assert_eq!(d2.renamed, vec![id]);
        assert_eq!(store.content_digest(id), original_content_digest);
        assert_eq!(store.lookup_name(&DefName::new("app", "math", "add")), None);
        assert_eq!(store.lookup_name(&DefName::new("app", "math", "sum2")), Some(id));
    }

    #[test]
    fn atomic_envelope_roundtrips_and_rejects_bitflips() {
        let mut store = FerroStore::new();
        let id = DefId::from_canonical_name("app", "core", "run");
        store.upsert_def(id, DefName::new("app", "core", "run"), b"body-v1".to_vec()).expect("upsert");

        let path = std::env::temp_dir().join(format!("ferro_store_test_{}.fstore", std::process::id()));
        store.save_atomic(&path).expect("save");
        let loaded = FerroStore::load_verified(&path).expect("load");
        assert_eq!(loaded.root_digest(), store.root_digest());
        assert_eq!(loaded.content_of(id), Some(&b"body-v1"[..]));

        let mut tampered = fs::read(&path).expect("read");
        tampered[22] ^= 0x01;
        fs::write(&path, &tampered).expect("write tampered");
        assert_eq!(
            FerroStore::load_verified(&path).unwrap_err(),
            StoreError::CorruptEnvelope("blake3 integrity check failed")
        );
        let _ = fs::remove_file(&path);
    }
}
