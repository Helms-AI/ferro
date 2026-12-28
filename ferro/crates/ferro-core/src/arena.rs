use std::fmt;
use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

pub trait ArenaId: Copy + Eq + Ord + std::hash::Hash + fmt::Debug {
    fn from_raw(raw: u32) -> Self;
    fn as_raw(self) -> u32;
}

#[macro_export]
macro_rules! define_arena_id {
    ($vis:vis struct $name:ident;) => {
        #[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        $vis struct $name(pub u32);

        impl $crate::arena::ArenaId for $name {
            #[inline]
            fn from_raw(raw: u32) -> Self {
                Self(raw)
            }
            #[inline]
            fn as_raw(self) -> u32 {
                self.0
            }
        }
    };
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Arena<Id: ArenaId, T> {
    items: Vec<T>,
    _marker: PhantomData<fn() -> Id>,
}

impl<Id: ArenaId, T> Default for Arena<Id, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id: ArenaId, T> Arena<Id, T> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            _marker: PhantomData,
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            items: Vec::with_capacity(cap),
            _marker: PhantomData,
        }
    }

    #[inline]
    pub fn alloc(&mut self, value: T) -> Id {
        let raw = u32::try_from(self.items.len()).expect("arena exceeded u32::MAX items");
        self.items.push(value);
        Id::from_raw(raw)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[inline]
    pub fn get(&self, id: Id) -> Option<&T> {
        self.items.get(id.as_raw() as usize)
    }

    #[inline]
    pub fn get_mut(&mut self, id: Id) -> Option<&mut T> {
        self.items.get_mut(id.as_raw() as usize)
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        &self.items
    }

    pub fn iter(&self) -> impl Iterator<Item = (Id, &T)> {
        self.items
            .iter()
            .enumerate()
            .map(|(idx, item)| (Id::from_raw(idx as u32), item))
    }
}

impl<Id: ArenaId, T> Index<Id> for Arena<Id, T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Id) -> &Self::Output {
        &self.items[index.as_raw() as usize]
    }
}

impl<Id: ArenaId, T> IndexMut<Id> for Arena<Id, T> {
    #[inline]
    fn index_mut(&mut self, index: Id) -> &mut Self::Output {
        &mut self.items[index.as_raw() as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    define_arena_id!(pub struct TestNodeId;);

    #[test]
    fn typed_arena_roundtrips_and_iterates() {
        let mut arena: Arena<TestNodeId, &'static str> = Arena::with_capacity(4);
        assert!(arena.is_empty());
        let a = arena.alloc("alpha");
        let b = arena.alloc("beta");
        assert_eq!(arena.len(), 2);
        assert_eq!(arena[a], "alpha");
        assert_eq!(arena[b], "beta");
        arena[a] = "alpha_updated";
        assert_eq!(arena.get(a), Some(&"alpha_updated"));
    }
}
