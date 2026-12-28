use ferro_check::types::TyId;
use ferro_core::diag::Span;
use ferro_core::intern::{DefId, Sym};
use ferro_syntax::ast::{BinOp, UnaryOp};

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LocalId(pub u32);

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct BlockId(pub u32);

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum OwnershipClass {
    Copy,
    Affine,
    Linear,
    ForkCell,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MirLocal {
    pub id: LocalId,
    pub name: Option<Sym>,
    pub ty: TyId,
    pub class: OwnershipClass,
    pub is_param: bool,
    pub is_mut_ref: bool,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Projection {
    Field(u32, String),
    Index(LocalId),
    Deref,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Place {
    pub local: LocalId,
    pub proj: Vec<Projection>,
}

impl Place {
    pub const fn local(id: LocalId) -> Self {
        Self {
            local: id,
            proj: Vec::new(),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Operand {
    Copy(Place),
    Move(Place),
    MutAddr(Place),
    ConstInt(i128, TyId),
    ConstFloat(f64, TyId),
    ConstBool(bool),
    ConstStr(String),
    ConstBytes(Vec<u8>),
    Unit,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LoanKind {
    Shared,
    Mut,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LoanOrigin {
    Local(LocalId),
    Arena(u32),
}

#[derive(Clone, PartialEq, Debug)]
pub enum MirRvalue {
    Use(Operand),
    Borrow {
        kind: LoanKind,
        place: Place,
        origin: LoanOrigin,
    },
    Unary {
        op: UnaryOp,
        operand: Operand,
    },
    Binary {
        op: BinOp,
        lhs: Operand,
        rhs: Operand,
        checked: bool,
        proven_no_overflow: bool,
    },
    AggregateStruct {
        def: Option<DefId>,
        name: String,
        fields: Vec<Operand>,
    },
    AggregateEnum {
        def: Option<DefId>,
        enum_name: String,
        variant: String,
        discriminant: u32,
        fields: Vec<Operand>,
    },
    AggregateTuple(Vec<Operand>),
    AggregateArray(Vec<Operand>),
    Len(Place),
    EnumTag(Place),
    EnumPayload {
        place: Place,
        variant: String,
        field_idx: u32,
    },
    Cast {
        operand: Operand,
        target_ty: TyId,
    },
    ArenaSliceAlloc {
        region: u32,
        elem_ty: TyId,
        len: Operand,
        fill: Operand,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub enum MirStmt {
    Assign {
        dst: Place,
        rvalue: MirRvalue,
        span: Span,
    },
    BoundsCheck {
        index: Operand,
        len: Operand,
        proven_safe: bool,
        span: Span,
    },
    Call {
        dst: Option<Place>,
        failable: Option<(LocalId, LocalId)>,
        callee: MirCallee,
        args: Vec<Operand>,
        span: Span,
    },
    ArenaEnter {
        region: u32,
        span: Span,
    },
    ArenaLeave {
        region: u32,
        span: Span,
    },
    /// Explicit typed linear ForkCell allocation (closes Blood's raw-pointer fork pattern-matching fragility).
    ForkCellAlloc {
        cell: LocalId,
        payload: Operand,
        span: Span,
    },
    /// Explicit typed linear ForkCell join+drop obligation (enforced unconditionally, even in single-unit builds).
    ForkCellJoinDrop {
        cell: LocalId,
        span: Span,
    },
    Assert {
        cond: Operand,
        msg: &'static str,
        span: Span,
    },
    Drop {
        local: LocalId,
        span: Span,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MirCallee {
    Direct {
        def: Option<DefId>,
        symbol: String,
    },
    StaticLayerOp {
        layer: String,
        op: String,
        state_args: Vec<LocalId>,
    },
    Intrinsic(String),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: Operand,
        then_bb: BlockId,
        else_bb: BlockId,
        span: Span,
    },
    SwitchInt {
        discr: Operand,
        targets: Vec<(i128, BlockId)>,
        otherwise: BlockId,
        span: Span,
    },
    Return {
        value: Operand,
        span: Span,
    },
    Fail {
        error: Operand,
        span: Span,
    },
    Unreachable,
}

#[derive(Clone, PartialEq, Debug)]
pub struct BasicBlock {
    pub id: BlockId,
    pub stmts: Vec<MirStmt>,
    pub term: Terminator,
}

#[derive(Clone, PartialEq, Debug)]
pub struct MirFn {
    pub def_id: Option<DefId>,
    pub symbol: String,
    pub is_export: bool,
    pub is_test: bool,
    pub wrap_overflow: bool,
    pub param_count: usize,
    pub ret_ty: TyId,
    pub fail_ty: Option<TyId>,
    pub locals: Vec<MirLocal>,
    pub blocks: Vec<BasicBlock>,
    pub span: Span,
}

impl MirFn {
    pub fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(BasicBlock {
            id,
            stmts: Vec::new(),
            term: Terminator::Unreachable,
        });
        id
    }

    pub fn new_local(
        &mut self,
        name: Option<Sym>,
        ty: TyId,
        class: OwnershipClass,
        is_param: bool,
        is_mut_ref: bool,
        span: Span,
    ) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(MirLocal {
            id,
            name,
            ty,
            class,
            is_param,
            is_mut_ref,
            span,
        });
        id
    }
}

#[derive(Clone, Default, Debug)]
pub struct MirModule {
    pub pkg_name: String,
    pub functions: Vec<MirFn>,
}
