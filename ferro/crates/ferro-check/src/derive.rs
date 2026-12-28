use crate::types::TyId;
use ferro_core::intern::DefId;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum BuiltinDerive {
    Copy,
    Eq,
    Ord,
    Hash,
    Show,
    Default,
}

impl BuiltinDerive {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Copy" | "std.Copy" => Self::Copy,
            "Eq" | "std.Eq" => Self::Eq,
            "Ord" | "std.Ord" => Self::Ord,
            "Hash" | "std.Hash" => Self::Hash,
            "Show" | "std.Show" => Self::Show,
            "Default" | "std.Default" => Self::Default,
            _ => return None,
        })
    }
}

/// Sealed reflection schema passed to Ferro's typed `@derive` comptime expander (`Schema -> DerivePlan`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TypeSchema {
    Struct {
        def: DefId,
        name: String,
        fields: Vec<(String, TyId)>,
    },
    Enum {
        def: DefId,
        name: String,
        variants: Vec<(String, Vec<TyId>)>,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DerivedOpPlan {
    pub target_def: DefId,
    pub trait_kind: BuiltinDerive,
    pub method_name: &'static str,
    /// Structural field/variant plan consumed directly by MIR/Codegen without token reparsing.
    pub schema: TypeSchema,
}

#[derive(Clone, Default, Debug)]
pub struct DerivePlan {
    pub ops: Vec<DerivedOpPlan>,
}

/// Pure typed `Schema -> DerivePlan` comptime expander (zero token-stream macros).
pub fn expand_derives(schema: &TypeSchema, derives: &[String]) -> DerivePlan {
    let mut plan = DerivePlan::default();
    let target_def = match schema {
        TypeSchema::Struct { def, .. } | TypeSchema::Enum { def, .. } => *def,
    };

    for raw in derives {
        let Some(kind) = BuiltinDerive::from_name(raw) else {
            continue;
        };
        let method_name = match kind {
            BuiltinDerive::Copy => continue, // Structural marker trait
            BuiltinDerive::Eq => "eq",
            BuiltinDerive::Ord => "cmp",
            BuiltinDerive::Hash => "hash",
            BuiltinDerive::Show => "show",
            BuiltinDerive::Default => "default",
        };
        plan.ops.push(DerivedOpPlan {
            target_def,
            trait_kind: kind,
            method_name,
            schema: schema.clone(),
        });
    }
    plan
}
