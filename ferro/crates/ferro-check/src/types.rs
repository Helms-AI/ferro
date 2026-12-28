use ferro_core::intern::{DefId, Sym};
use ferro_syntax::ast::PassMode;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct TyId(pub u32);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Unit,
    Never,
    Bool,
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    Str,
    Slice {
        is_mut: bool,
        elem: TyId,
    },
    Array {
        elem: TyId,
        len: u64,
    },
    View(TyId),
    Tuple(Vec<TyId>),
    Nominal {
        def: DefId,
        name: String,
        args: Vec<TyId>,
    },
    Fn {
        params: Vec<(PassMode, TyId)>,
        ret: TyId,
        fails: Vec<TyId>,
    },
    Param(Sym),
    InferVar(u32),
    InferInt(u32),
    InferFloat(u32),
    Unknown,
}

impl Ty {
    pub fn is_unsigned_int(&self) -> bool {
        matches!(self, Self::U8 | Self::U16 | Self::U32 | Self::U64)
    }

    pub fn is_signed_int(&self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }

    pub fn is_int(&self) -> bool {
        self.is_unsigned_int() || self.is_signed_int() || matches!(self, Self::InferInt(_))
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Self::F32 | Self::F64 | Self::InferFloat(_))
    }

    pub fn int_bits(&self) -> Option<u32> {
        Some(match self {
            Self::U8 | Self::I8 => 8,
            Self::U16 | Self::I16 => 16,
            Self::U32 | Self::I32 => 32,
            Self::U64 | Self::I64 => 64,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
struct TrailEntry {
    var_idx: usize,
    prev: Option<TyId>,
}

#[derive(Clone, Debug)]
pub struct TypeTable {
    tys: Vec<Ty>,
    var_bindings: Vec<Option<TyId>>,
    trail: Vec<TrailEntry>,
}

impl Default for TypeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeTable {
    pub const UNIT: TyId = TyId(0);
    pub const NEVER: TyId = TyId(1);
    pub const BOOL: TyId = TyId(2);
    pub const U8: TyId = TyId(3);
    pub const U16: TyId = TyId(4);
    pub const U32: TyId = TyId(5);
    pub const U64: TyId = TyId(6);
    pub const I8: TyId = TyId(7);
    pub const I16: TyId = TyId(8);
    pub const I32: TyId = TyId(9);
    pub const I64: TyId = TyId(10);
    pub const F32: TyId = TyId(11);
    pub const F64: TyId = TyId(12);
    pub const STR: TyId = TyId(13);
    pub const UNKNOWN: TyId = TyId(14);

    pub fn new() -> Self {
        let tys = vec![
            Ty::Unit,
            Ty::Never,
            Ty::Bool,
            Ty::U8,
            Ty::U16,
            Ty::U32,
            Ty::U64,
            Ty::I8,
            Ty::I16,
            Ty::I32,
            Ty::I64,
            Ty::F32,
            Ty::F64,
            Ty::Str,
            Ty::Unknown,
        ];
        Self {
            tys,
            var_bindings: Vec::new(),
            trail: Vec::new(),
        }
    }

    pub fn intern(&mut self, ty: Ty) -> TyId {
        if let Some(pos) = self.tys.iter().position(|t| t == &ty) {
            return TyId(pos as u32);
        }
        let id = TyId(self.tys.len() as u32);
        self.tys.push(ty);
        id
    }

    pub fn fresh_var(&mut self) -> TyId {
        let vid = self.var_bindings.len() as u32;
        self.var_bindings.push(None);
        self.intern(Ty::InferVar(vid))
    }

    pub fn fresh_int_var(&mut self) -> TyId {
        let vid = self.var_bindings.len() as u32;
        self.var_bindings.push(None);
        self.intern(Ty::InferInt(vid))
    }

    pub fn fresh_float_var(&mut self) -> TyId {
        let vid = self.var_bindings.len() as u32;
        self.var_bindings.push(None);
        self.intern(Ty::InferFloat(vid))
    }

    #[inline]
    pub fn snapshot(&self) -> usize {
        self.trail.len()
    }

    pub fn rollback(&mut self, snap: usize) {
        while self.trail.len() > snap {
            let entry = self.trail.pop().unwrap();
            self.var_bindings[entry.var_idx] = entry.prev;
        }
    }

    pub fn get(&self, id: TyId) -> &Ty {
        &self.tys[id.0 as usize]
    }

    pub fn shallow_resolve(&self, mut id: TyId) -> TyId {
        loop {
            match self.get(id) {
                Ty::InferVar(v) | Ty::InferInt(v) | Ty::InferFloat(v) => {
                    if let Some(next) = self.var_bindings[*v as usize] {
                        id = next;
                    } else {
                        return id;
                    }
                }
                _ => return id,
            }
        }
    }

    /// Deeply resolves inference variables, defaulting unconstrained `InferInt -> u64` and `InferFloat -> f64`.
    pub fn normalize(&mut self, id: TyId) -> TyId {
        let resolved = self.shallow_resolve(id);
        match self.get(resolved).clone() {
            Ty::InferInt(v) => {
                self.bind_var(v, Self::U64);
                Self::U64
            }
            Ty::InferFloat(v) => {
                self.bind_var(v, Self::F64);
                Self::F64
            }
            Ty::Slice { is_mut, elem } => {
                let e = self.normalize(elem);
                self.intern(Ty::Slice { is_mut, elem: e })
            }
            Ty::Array { elem, len } => {
                let e = self.normalize(elem);
                self.intern(Ty::Array { elem: e, len })
            }
            Ty::View(inner) => {
                let i = self.normalize(inner);
                self.intern(Ty::View(i))
            }
            Ty::Tuple(elems) => {
                let es = elems.into_iter().map(|e| self.normalize(e)).collect();
                self.intern(Ty::Tuple(es))
            }
            Ty::Nominal { def, name, args } => {
                let as_norm = args.into_iter().map(|a| self.normalize(a)).collect();
                self.intern(Ty::Nominal {
                    def,
                    name,
                    args: as_norm,
                })
            }
            Ty::Fn { params, ret, fails } => {
                let ps = params
                    .into_iter()
                    .map(|(m, t)| (m, self.normalize(t)))
                    .collect();
                let r = self.normalize(ret);
                let fs = fails.into_iter().map(|f| self.normalize(f)).collect();
                self.intern(Ty::Fn {
                    params: ps,
                    ret: r,
                    fails: fs,
                })
            }
            _ => resolved,
        }
    }

    fn bind_var(&mut self, var: u32, target: TyId) {
        let idx = var as usize;
        let prev = self.var_bindings[idx];
        self.trail.push(TrailEntry { var_idx: idx, prev });
        self.var_bindings[idx] = Some(target);
    }

    pub fn unify(&mut self, a: TyId, b: TyId) -> bool {
        let a = self.shallow_resolve(a);
        let b = self.shallow_resolve(b);
        if a == b {
            return true;
        }
        let ta = self.get(a).clone();
        let tb = self.get(b).clone();

        if matches!(ta, Ty::Unknown | Ty::Never) || matches!(tb, Ty::Unknown | Ty::Never) {
            return true;
        }

        match (&ta, &tb) {
            (Ty::InferVar(v), _) => {
                self.bind_var(*v, b);
                true
            }
            (_, Ty::InferVar(v)) => {
                self.bind_var(*v, a);
                true
            }
            (Ty::InferInt(v), other) if other.is_int() => {
                self.bind_var(*v, b);
                true
            }
            (other, Ty::InferInt(v)) if other.is_int() => {
                self.bind_var(*v, a);
                true
            }
            (Ty::InferFloat(v), other) if other.is_float() => {
                self.bind_var(*v, b);
                true
            }
            (other, Ty::InferFloat(v)) if other.is_float() => {
                self.bind_var(*v, a);
                true
            }
            (
                Ty::Slice {
                    is_mut: ma,
                    elem: ea,
                },
                Ty::Slice {
                    is_mut: mb,
                    elem: eb,
                },
            ) => (*ma == *mb || (*ma && !*mb)) && self.unify(*ea, *eb),
            (Ty::Array { elem: ea, len: la }, Ty::Array { elem: eb, len: lb }) => {
                la == lb && self.unify(*ea, *eb)
            }
            (Ty::View(ia), Ty::View(ib)) => self.unify(*ia, *ib),
            (Ty::View(ia), _) => self.unify(*ia, b),
            (_, Ty::View(ib)) => self.unify(a, *ib),
            // Blood auto-borrow rules: `[T; N]`, `Vec<T>`, `Bytes`, `str` auto-borrow to `[T]`/`[u8]`
            (Ty::Array { elem: ea, .. }, Ty::Slice { elem: eb, .. })
            | (Ty::Slice { elem: eb, .. }, Ty::Array { elem: ea, .. }) => self.unify(*ea, *eb),
            (Ty::Nominal { name, args, .. }, Ty::Slice { is_mut: false, elem })
                if name == "Vec" && args.len() == 1 =>
            {
                self.unify(args[0], *elem)
            }
            (Ty::Nominal { name, .. }, Ty::Slice { is_mut: false, elem }) if name == "Bytes" => {
                self.unify(Self::U8, *elem)
            }
            (Ty::Str, Ty::Slice { is_mut: false, elem }) => self.unify(Self::U8, *elem),
            (Ty::Array { elem, .. }, Ty::Nominal { name, args, .. })
                if name == "Vec" && args.len() == 1 =>
            {
                self.unify(*elem, args[0])
            }
            (Ty::Tuple(as_), Ty::Tuple(bs)) if as_.len() == bs.len() => {
                let snap = self.snapshot();
                for (&x, &y) in as_.iter().zip(bs.iter()) {
                    if !self.unify(x, y) {
                        self.rollback(snap);
                        return false;
                    }
                }
                true
            }
            (
                Ty::Nominal {
                    def: da, args: aa, ..
                },
                Ty::Nominal {
                    def: db, args: ab, ..
                },
            ) if da == db && aa.len() == ab.len() => {
                let snap = self.snapshot();
                for (&x, &y) in aa.iter().zip(ab.iter()) {
                    if !self.unify(x, y) {
                        self.rollback(snap);
                        return false;
                    }
                }
                true
            }
            (
                Ty::Fn {
                    params: pa, ret: ra, ..
                },
                Ty::Fn {
                    params: pb, ret: rb, ..
                },
            ) if pa.len() == pb.len() => {
                let snap = self.snapshot();
                for ((_, xa), (_, xb)) in pa.iter().zip(pb.iter()) {
                    if !self.unify(*xa, *xb) {
                        self.rollback(snap);
                        return false;
                    }
                }
                if !self.unify(*ra, *rb) {
                    self.rollback(snap);
                    return false;
                }
                true
            }
            _ => false,
        }
    }

    pub fn display(&self, id: TyId) -> String {
        let resolved = self.shallow_resolve(id);
        match self.get(resolved) {
            Ty::Unit => "()".to_owned(),
            Ty::Never => "!".to_owned(),
            Ty::Bool => "bool".to_owned(),
            Ty::U8 => "u8".to_owned(),
            Ty::U16 => "u16".to_owned(),
            Ty::U32 => "u32".to_owned(),
            Ty::U64 => "u64".to_owned(),
            Ty::I8 => "i8".to_owned(),
            Ty::I16 => "i16".to_owned(),
            Ty::I32 => "i32".to_owned(),
            Ty::I64 => "i64".to_owned(),
            Ty::F32 => "f32".to_owned(),
            Ty::F64 => "f64".to_owned(),
            Ty::Str => "str".to_owned(),
            Ty::Slice { is_mut, elem } => {
                if *is_mut {
                    format!("mut [{}]", self.display(*elem))
                } else {
                    format!("[{}]", self.display(*elem))
                }
            }
            Ty::Array { elem, len } => format!("[{}; {len}]", self.display(*elem)),
            Ty::View(i) => format!("view {}", self.display(*i)),
            Ty::Tuple(es) => {
                let parts: Vec<String> = es.iter().map(|&e| self.display(e)).collect();
                format!("({})", parts.join(", "))
            }
            Ty::Nominal { name, args, .. } => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let parts: Vec<String> = args.iter().map(|&a| self.display(a)).collect();
                    format!("{name}<{}>", parts.join(", "))
                }
            }
            Ty::Fn { params, ret, .. } => {
                let ps: Vec<String> = params.iter().map(|(_, t)| self.display(*t)).collect();
                format!("({}) -> {}", ps.join(", "), self.display(*ret))
            }
            Ty::Param(_) => "T".to_owned(),
            Ty::InferInt(_) => "{int}".to_owned(),
            Ty::InferFloat(_) => "{float}".to_owned(),
            Ty::InferVar(_) | Ty::Unknown => "_".to_owned(),
        }
    }
}
