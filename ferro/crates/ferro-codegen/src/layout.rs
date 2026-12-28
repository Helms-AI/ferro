use ferro_check::types::{Ty, TyId};
use ferro_check::TypedProgram;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PtrWidth {
    B64,
    B32,
}

impl PtrWidth {
    pub const fn ptr_bytes(self) -> usize {
        match self {
            Self::B64 => 8,
            Self::B32 => 4,
        }
    }
}

/// Blood's exact zero-GC capacity/niche constants on 64-bit targets.
pub const CAP_LIMIT_64: u64 = 1u64 << 48;
pub const STR_SSO_TAG_MSB: u64 = 0x8000_0000_0000_0000;
pub const STR_SSO_MAX_BYTES: usize = 23;
pub const STR_VIEW_CAP: u64 = 0xB000_0000_0000_0000;
pub const STR_NICHE_NONE_CAP: u64 = 0xC000_0000_0000_0000;
pub const BOX_RETAINED_TAG: u64 = 1;
pub const BOX_NICHE_LIMIT: u64 = 16;
pub const BUF_TRAILING_GUARD_BYTES: usize = 8;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NicheKind {
    None,
    /// `Option<str>` / `Result<str, E>` (with `sizeof(E) <= 16`) packs into 24 bytes via `cap >= 0xC000_...`!
    StrCapNiche,
    /// `Option<Vec<T>>` / `Option<Bytes>` packs into 24 bytes via `cap >= 2^48`!
    BufCapNiche,
    /// `Option<Box<T>>` packs into 8 bytes (4B on wasm32) via pointer niche `0..16`!
    BoxPtrNiche,
    /// `Option<bool>` packs into 1 byte (`2` = `None`).
    BoolNiche,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TypeLayout {
    pub size: usize,
    pub align: usize,
    pub llvm_ty: String,
    pub niche: NicheKind,
}

#[inline]
const fn align_up(offset: usize, align: usize) -> usize {
    if align <= 1 {
        offset
    } else {
        (offset + align - 1) & !(align - 1)
    }
}

/// Computes Blood's exact zero-GC value layout and LLVM IR type string for `ty`.
pub fn layout_of(prog: &TypedProgram, ty: TyId, width: PtrWidth) -> TypeLayout {
    let resolved = prog.types.shallow_resolve(ty);
    let ptr_sz = width.ptr_bytes();
    let word_ty = if width == PtrWidth::B64 { "i64" } else { "i32" };

    match prog.types.get(resolved) {
        Ty::Unit | Ty::Never => TypeLayout {
            size: 0,
            align: 1,
            llvm_ty: "void".to_owned(),
            niche: NicheKind::None,
        },
        Ty::Bool => TypeLayout {
            size: 1,
            align: 1,
            llvm_ty: "i1".to_owned(),
            niche: NicheKind::BoolNiche,
        },
        Ty::U8 | Ty::I8 => TypeLayout {
            size: 1,
            align: 1,
            llvm_ty: "i8".to_owned(),
            niche: NicheKind::None,
        },
        Ty::U16 | Ty::I16 => TypeLayout {
            size: 2,
            align: 2,
            llvm_ty: "i16".to_owned(),
            niche: NicheKind::None,
        },
        Ty::U32 | Ty::I32 => TypeLayout {
            size: 4,
            align: 4,
            llvm_ty: "i32".to_owned(),
            niche: NicheKind::None,
        },
        Ty::U64 | Ty::I64 | Ty::InferInt(_) => TypeLayout {
            size: 8,
            align: 8,
            llvm_ty: "i64".to_owned(),
            niche: NicheKind::None,
        },
        Ty::F32 => TypeLayout {
            size: 4,
            align: 4,
            llvm_ty: "float".to_owned(),
            niche: NicheKind::None,
        },
        Ty::F64 | Ty::InferFloat(_) => TypeLayout {
            size: 8,
            align: 8,
            llvm_ty: "double".to_owned(),
            niche: NicheKind::None,
        },
        // 24B SSO `str`: `{ ptr, i64 len, i64 cap }` (23B inline SSO, signed-cap niches)
        Ty::Str => TypeLayout {
            size: 24,
            align: 8,
            llvm_ty: "{ ptr, i64, i64 }".to_owned(),
            niche: NicheKind::StrCapNiche,
        },
        // Slices `[T]` / `[u8]`: 16B `{ ptr, i64 }` on 64-bit, 8B `{ ptr, i32 }` on WASM32!
        Ty::Slice { .. } => TypeLayout {
            size: ptr_sz * 2,
            align: ptr_sz,
            llvm_ty: format!("{{ ptr, {word_ty} }}"),
            niche: NicheKind::None,
        },
        Ty::View(inner) => {
            let il = layout_of(prog, *inner, width);
            if il.size <= ptr_sz * 2 {
                il
            } else {
                TypeLayout {
                    size: ptr_sz,
                    align: ptr_sz,
                    llvm_ty: "ptr".to_owned(),
                    niche: NicheKind::BoxPtrNiche,
                }
            }
        }
        Ty::Array { elem, len } => {
            let el = layout_of(prog, *elem, width);
            let stride = align_up(el.size, el.align);
            TypeLayout {
                size: stride * (*len as usize),
                align: el.align,
                llvm_ty: format!("[{len} x {}]", el.llvm_ty),
                niche: NicheKind::None,
            }
        }
        Ty::Tuple(elems) => layout_product(prog, elems, width),
        Ty::Fn { .. } => TypeLayout {
            size: ptr_sz,
            align: ptr_sz,
            llvm_ty: "ptr".to_owned(),
            niche: NicheKind::BoxPtrNiche,
        },
        Ty::Nominal { def, name, args } => {
            // 24B headerless `buf<T>` / `Vec<T>` / `Bytes` (+8 trailing guard bytes on heap alloc)
            if name == "Vec" || name == "Bytes" || name == "buf" {
                return TypeLayout {
                    size: 24,
                    align: 8,
                    llvm_ty: "{ ptr, i64, i64 }".to_owned(),
                    niche: NicheKind::BufCapNiche,
                };
            }
            // 8B tagged `Box<T>` (`4B` on WASM32): bit 0 marks retained backing cell; niche `0..16`
            if name == "Box" {
                return TypeLayout {
                    size: ptr_sz,
                    align: ptr_sz,
                    llvm_ty: "ptr".to_owned(),
                    niche: NicheKind::BoxPtrNiche,
                };
            }
            // Niche-optimized `Option<T>`!
            if name == "Option" && args.len() == 1 {
                let inner = layout_of(prog, args[0], width);
                return match inner.niche {
                    NicheKind::StrCapNiche | NicheKind::BufCapNiche | NicheKind::BoxPtrNiche => {
                        TypeLayout {
                            size: inner.size,
                            align: inner.align,
                            llvm_ty: inner.llvm_ty,
                            niche: NicheKind::None,
                        }
                    }
                    NicheKind::BoolNiche => TypeLayout {
                        size: 1,
                        align: 1,
                        llvm_ty: "i8".to_owned(),
                        niche: NicheKind::None,
                    },
                    NicheKind::None => {
                        let align = inner.align.max(1);
                        let payload_off = align_up(1, align);
                        let total = align_up(payload_off + inner.size, align);
                        TypeLayout {
                            size: total,
                            align,
                            llvm_ty: if inner.size == 0 {
                                "i8".to_owned()
                            } else {
                                format!("{{ i8, {} }}", inner.llvm_ty)
                            },
                            niche: NicheKind::None,
                        }
                    }
                };
            }
            // Blood's `shared_niche_layout`: `Result<str, E>` packs into 24 bytes when `sizeof(E) <= 16`!
            if name == "Result" && args.len() == 2 {
                let ok_l = layout_of(prog, args[0], width);
                let err_l = layout_of(prog, args[1], width);
                if ok_l.niche == NicheKind::StrCapNiche && err_l.size <= 16 && err_l.align <= 8 {
                    return TypeLayout {
                        size: 24,
                        align: 8,
                        llvm_ty: "{ ptr, i64, i64 }".to_owned(),
                        niche: NicheKind::None,
                    };
                }
                let max_sz = ok_l.size.max(err_l.size);
                let max_al = ok_l.align.max(err_l.align).max(8);
                let words = max_sz.div_ceil(8).max(1);
                return TypeLayout {
                    size: align_up(8 + max_sz, max_al),
                    align: max_al,
                    llvm_ty: format!("{{ i32, [{words} x i64] }}"),
                    niche: NicheKind::None,
                };
            }

            if let Some(fields) = prog.struct_fields.get(def) {
                let ftys: Vec<TyId> = fields.iter().map(|&(_, t)| t).collect();
                return layout_product(prog, &ftys, width);
            }

            if let Some(variants) = prog.enum_variants.get(def) {
                let all_unit = variants.iter().all(|(_, fs)| fs.is_empty());
                if all_unit {
                    return TypeLayout {
                        size: 4,
                        align: 4,
                        llvm_ty: "i32".to_owned(),
                        niche: NicheKind::None,
                    };
                }
                let mut max_payload_sz = 0usize;
                let mut max_align = 4usize;
                for (_, fs) in variants {
                    let ftys: Vec<TyId> = fs.iter().map(|&(_, t)| t).collect();
                    let pl = layout_product(prog, &ftys, width);
                    max_payload_sz = max_payload_sz.max(pl.size);
                    max_align = max_align.max(pl.align);
                }
                let payload_off = align_up(4, max_align);
                let total = align_up(payload_off + max_payload_sz, max_align);
                let words = max_payload_sz.div_ceil(8).max(1);
                return TypeLayout {
                    size: total,
                    align: max_align,
                    llvm_ty: format!("{{ i32, [{words} x i64] }}"),
                    niche: NicheKind::None,
                };
            }

            TypeLayout {
                size: 8,
                align: 8,
                llvm_ty: "i64".to_owned(),
                niche: NicheKind::None,
            }
        }
        _ => TypeLayout {
            size: 8,
            align: 8,
            llvm_ty: "i64".to_owned(),
            niche: NicheKind::None,
        },
    }
}

fn layout_product(prog: &TypedProgram, elems: &[TyId], width: PtrWidth) -> TypeLayout {
    if elems.is_empty() {
        return TypeLayout {
            size: 0,
            align: 1,
            llvm_ty: "{}".to_owned(),
            niche: NicheKind::None,
        };
    }
    let mut offset = 0usize;
    let mut max_align = 1usize;
    let mut llvm_parts = Vec::with_capacity(elems.len());
    for &e in elems {
        let el = layout_of(prog, e, width);
        if el.size == 0 {
            continue;
        }
        max_align = max_align.max(el.align);
        offset = align_up(offset, el.align);
        offset += el.size;
        llvm_parts.push(el.llvm_ty);
    }
    let total = align_up(offset, max_align);
    let llvm_ty = if llvm_parts.is_empty() {
        "{}".to_owned()
    } else {
        format!("{{ {} }}", llvm_parts.join(", "))
    };
    TypeLayout {
        size: total,
        align: max_align,
        llvm_ty,
        niche: NicheKind::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_check::types::TypeTable;
    use ferro_check::TypeChecker;
    use ferro_core::diag::FileId;
    use ferro_core::intern::Interner;
    use ferro_resolve::SymbolIndex;
    use ferro_syntax::ast::AstArena;
    use ferro_syntax::parse_source_into;

    #[test]
    fn verifies_exact_blood_24b_sso_niche_and_box_layouts() {
        let mut arena = AstArena::new();
        let mut interner = Interner::new();
        let items = parse_source_into(
            FileId(0),
            "namespace t\n@derive(Copy)\npub struct SmallErr { pub code: u64 }\n",
            &mut arena,
            &mut interner,
        )
        .unwrap();
        let mut index = SymbolIndex::new();
        index.index_package("t", &arena, &interner, &items).unwrap();
        let mut prog = TypeChecker::new("t", &arena, &interner, &index)
            .check_items(&items)
            .unwrap();

        let str_l = layout_of(&prog, TypeTable::STR, PtrWidth::B64);
        assert_eq!(str_l.size, 24);
        assert_eq!(str_l.align, 8);

        let opt_def = index.prelude["Option"];
        let opt_str = prog.types.intern(Ty::Nominal {
            def: opt_def,
            name: "Option".to_owned(),
            args: vec![TypeTable::STR],
        });
        assert_eq!(
            layout_of(&prog, opt_str, PtrWidth::B64).size,
            24,
            "Option<str> must pack into 24B via signed-cap niche"
        );

        let res_def = index.prelude["Result"];
        let small_err_def = *prog.struct_fields.keys().next().unwrap();
        let small_err_ty = prog.types.intern(Ty::Nominal {
            def: small_err_def,
            name: "SmallErr".to_owned(),
            args: Vec::new(),
        });
        let res_str = prog.types.intern(Ty::Nominal {
            def: res_def,
            name: "Result".to_owned(),
            args: vec![TypeTable::STR, small_err_ty],
        });
        assert_eq!(
            layout_of(&prog, res_str, PtrWidth::B64).size,
            24,
            "Result<str, SmallErr> (sizeof(SmallErr)=8<=16) must pack into 24B via shared_niche_layout"
        );

        let vec_def = index.prelude["Vec"];
        let vec_u64 = prog.types.intern(Ty::Nominal {
            def: vec_def,
            name: "Vec".to_owned(),
            args: vec![TypeTable::U64],
        });
        let opt_vec = prog.types.intern(Ty::Nominal {
            def: opt_def,
            name: "Option".to_owned(),
            args: vec![vec_u64],
        });
        assert_eq!(layout_of(&prog, vec_u64, PtrWidth::B64).size, 24);
        assert_eq!(layout_of(&prog, opt_vec, PtrWidth::B64).size, 24);

        let box_def = index.prelude["Box"];
        let box_u64 = prog.types.intern(Ty::Nominal {
            def: box_def,
            name: "Box".to_owned(),
            args: vec![TypeTable::U64],
        });
        let opt_box = prog.types.intern(Ty::Nominal {
            def: opt_def,
            name: "Option".to_owned(),
            args: vec![box_u64],
        });
        assert_eq!(layout_of(&prog, box_u64, PtrWidth::B64).size, 8);
        assert_eq!(layout_of(&prog, opt_box, PtrWidth::B64).size, 8);
        assert_eq!(layout_of(&prog, box_u64, PtrWidth::B32).size, 4);
        assert_eq!(layout_of(&prog, opt_box, PtrWidth::B32).size, 4);

        let slice_u8 = prog.types.intern(Ty::Slice {
            is_mut: false,
            elem: TypeTable::U8,
        });
        assert_eq!(layout_of(&prog, slice_u8, PtrWidth::B64).size, 16);
        assert_eq!(layout_of(&prog, slice_u8, PtrWidth::B32).size, 8);
    }
}
