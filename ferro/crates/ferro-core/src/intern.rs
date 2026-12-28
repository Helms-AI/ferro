use std::collections::HashMap;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Sym(pub u32);

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct DefId(pub u128);

impl DefId {
    pub fn from_canonical_name(pkg: &str, ns: &str, name: &str) -> Self {
        let mut buf = Vec::with_capacity(pkg.len() + ns.len() + name.len() + 4);
        buf.extend_from_slice(pkg.as_bytes());
        buf.push(b':');
        buf.extend_from_slice(ns.as_bytes());
        buf.push(b':');
        buf.extend_from_slice(name.as_bytes());
        let digest = crate::blake3::hash(&buf);
        let mut low16 = [0u8; 16];
        low16.copy_from_slice(&digest.as_bytes()[..16]);
        Self(u128::from_le_bytes(low16))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Interner {
    strings: Vec<String>,
    lookup: HashMap<String, Sym>,
}

impl Interner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, text: &str) -> Sym {
        if let Some(&existing) = self.lookup.get(text) {
            return existing;
        }
        let id = Sym(u32::try_from(self.strings.len()).expect("interner overflow"));
        let owned = text.to_owned();
        self.strings.push(owned.clone());
        self.lookup.insert(owned, id);
        id
    }

    #[inline]
    pub fn resolve(&self, sym: Sym) -> &str {
        &self.strings[sym.0 as usize]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interner_deduplicates_and_resolves() {
        let mut interner = Interner::new();
        let s1 = interner.intern("std.sys.Stdio");
        let s2 = interner.intern("std.sys.Stdio");
        let s3 = interner.intern("std.Vec");
        assert_eq!(s1, s2);
        assert_ne!(s1, s3);
        assert_eq!(interner.resolve(s1), "std.sys.Stdio");
        assert_eq!(interner.len(), 2);
    }
}
