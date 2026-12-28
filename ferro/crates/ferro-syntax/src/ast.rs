use ferro_core::arena::Arena;
use ferro_core::define_arena_id;
use ferro_core::diag::Span;
use ferro_core::intern::Sym;

define_arena_id!(pub struct ExprId;);
define_arena_id!(pub struct StmtId;);
define_arena_id!(pub struct TypeId;);
define_arena_id!(pub struct PatId;);
define_arena_id!(pub struct ItemId;);

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum Visibility {
    Pub,
    Priv,
    Bare,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum PassMode {
    Borrow,
    Mut,
    Move,
    View,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Attr {
    pub path: Vec<Sym>,
    pub args: Vec<AttrArg>,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AttrArg {
    Path(Vec<Sym>),
    KeyValue { key: Sym, value: ExprId },
    Str(String),
    Int(u64),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GenericParam {
    pub name: Sym,
    pub bounds: Vec<Vec<Sym>>,
    pub maybe_discard: bool,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TypeRef {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TypeKind {
    Unit,
    Never,
    Path {
        segments: Vec<Sym>,
        args: Vec<TypeId>,
    },
    Slice {
        is_mut: bool,
        elem: TypeId,
    },
    Array {
        elem: TypeId,
        len: u64,
    },
    View(TypeId),
    Tuple(Vec<TypeId>),
    Fn {
        params: Vec<(PassMode, TypeId)>,
        ret: TypeId,
        is_fn_ptr: bool,
        fails: Option<Vec<TypeId>>,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pattern {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FieldPat {
    pub name: Sym,
    pub pat: Option<PatId>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PatKind {
    Wildcard,
    Bind {
        mode: PassMode,
        name: Sym,
    },
    LitInt(i128),
    LitBool(bool),
    LitChar(u8),
    LitStr(String),
    Tuple(Vec<PatId>),
    Variant {
        ty_path: Vec<Sym>,
        variant: Sym,
        positional: Vec<PatId>,
        named: Vec<FieldPat>,
        has_rest: bool,
    },
    Struct {
        path: Vec<Sym>,
        fields: Vec<FieldPat>,
        has_rest: bool,
    },
    Or(Vec<PatId>),
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Coalesce,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
    BitOrAssign,
    BitAndAssign,
    BitXorAssign,
    ShlAssign,
    ShrAssign,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StringSegment {
    Literal(String),
    Expr(ExprId),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CallArg {
    pub label: Option<Sym>,
    pub mode: PassMode,
    pub expr: ExprId,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MatchArm {
    pub pat: PatId,
    pub guard: Option<ExprId>,
    pub body: ExprId,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LoopBinding {
    pub name: Sym,
    pub ty: Option<TypeId>,
    pub init: ExprId,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClosureParam {
    pub mode: PassMode,
    pub name: Sym,
    pub ty: Option<TypeId>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProvideBinding {
    pub service: Option<Vec<Sym>>,
    pub layer: Vec<Sym>,
    pub args: Vec<CallArg>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ExprKind {
    Unit,
    Int {
        value: u128,
        suffix: Option<Sym>,
    },
    Float {
        value: f64,
        suffix: Option<Sym>,
    },
    Bool(bool),
    Char(u8),
    ByteStr(Vec<u8>),
    Str(String),
    InterpStr(Vec<StringSegment>),
    Path {
        segments: Vec<Sym>,
        type_args: Vec<TypeId>,
    },
    LeadingDotVariant {
        variant: Sym,
        args: Vec<CallArg>,
        named: Vec<(Sym, Option<ExprId>)>,
    },
    StructLit {
        path: Vec<Sym>,
        type_args: Vec<TypeId>,
        fields: Vec<(Sym, Option<ExprId>)>,
        spread: Option<ExprId>,
    },
    Tuple(Vec<ExprId>),
    ArrayLit(Vec<ExprId>),
    ArrayRepeat {
        elem: ExprId,
        count: ExprId,
    },
    Field {
        base: ExprId,
        field: Sym,
    },
    TupleIndex {
        base: ExprId,
        index: u32,
    },
    Index {
        base: ExprId,
        index: ExprId,
    },
    Slice {
        base: ExprId,
        start: Option<ExprId>,
        end: Option<ExprId>,
    },
    Call {
        callee: ExprId,
        type_args: Vec<TypeId>,
        args: Vec<CallArg>,
    },
    MethodCall {
        receiver: ExprId,
        method: Sym,
        type_args: Vec<TypeId>,
        args: Vec<CallArg>,
    },
    Unary {
        op: UnaryOp,
        expr: ExprId,
    },
    Binary {
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
    },
    Range {
        start: Option<ExprId>,
        end: Option<ExprId>,
        inclusive: bool,
    },
    Assign {
        op: AssignOp,
        target: ExprId,
        value: ExprId,
    },
    Is {
        expr: ExprId,
        pat: PatId,
    },
    TryPropagate(ExprId),
    TryExpr(ExprId),
    Catch {
        expr: ExprId,
        arms: Vec<MatchArm>,
    },
    Fail(ExprId),
    Block {
        stmts: Vec<StmtId>,
        tail: Option<ExprId>,
    },
    If {
        cond: ExprId,
        then_branch: ExprId,
        else_branch: Option<ExprId>,
    },
    Match {
        scrutinee: ExprId,
        arms: Vec<MatchArm>,
    },
    While {
        cond: ExprId,
        body: ExprId,
    },
    For {
        mode: PassMode,
        var: Sym,
        var_ty: Option<TypeId>,
        iter: ExprId,
        body: ExprId,
        else_branch: Option<ExprId>,
    },
    Loop {
        bindings: Vec<LoopBinding>,
        body: ExprId,
    },
    Provide {
        bindings: Vec<ProvideBinding>,
        body: ExprId,
    },
    Closure {
        params: Vec<ClosureParam>,
        ret_ty: Option<TypeId>,
        body: ExprId,
    },
    Return(Option<ExprId>),
    Break(Option<ExprId>),
    Continue(Vec<ExprId>),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StmtKind {
    Let {
        pat: PatId,
        ty: Option<TypeId>,
        init: ExprId,
        else_block: Option<ExprId>,
    },
    Defer {
        is_errdefer: bool,
        expr: ExprId,
    },
    Assert {
        cond: ExprId,
        msg: Option<ExprId>,
    },
    Expr(ExprId),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FnParam {
    pub mode: PassMode,
    pub name: Sym,
    pub ty: TypeId,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FieldDecl {
    pub vis: Visibility,
    pub name: Sym,
    pub ty: TypeId,
    pub default: Option<ExprId>,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VariantDecl {
    pub name: Sym,
    pub positional: Vec<TypeId>,
    pub named: Vec<FieldDecl>,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FnSig {
    pub vis: Visibility,
    pub companion: Option<Sym>,
    pub name: Sym,
    pub generics: Vec<GenericParam>,
    pub params: Vec<FnParam>,
    pub ret_ty: Option<TypeId>,
    pub needs: Vec<TypeId>,
    pub fails: Vec<TypeId>,
    pub requires: Option<ExprId>,
    pub ensures: Option<(Sym, ExprId)>,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FnDecl {
    pub attrs: Vec<Attr>,
    pub docs: String,
    pub sig: FnSig,
    pub body: Option<ExprId>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Item {
    pub namespace: Vec<Sym>,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ItemKind {
    Struct {
        attrs: Vec<Attr>,
        docs: String,
        vis: Visibility,
        is_linear: bool,
        name: Sym,
        generics: Vec<GenericParam>,
        fields: Vec<FieldDecl>,
    },
    Enum {
        attrs: Vec<Attr>,
        docs: String,
        vis: Visibility,
        is_linear: bool,
        name: Sym,
        generics: Vec<GenericParam>,
        variants: Vec<VariantDecl>,
    },
    TypeAlias {
        attrs: Vec<Attr>,
        vis: Visibility,
        name: Sym,
        generics: Vec<GenericParam>,
        target: TypeId,
        refinement: Option<ExprId>,
    },
    Const {
        attrs: Vec<Attr>,
        vis: Visibility,
        name: Sym,
        ty: TypeId,
        value: ExprId,
    },
    Fn(FnDecl),
    Trait {
        attrs: Vec<Attr>,
        vis: Visibility,
        name: Sym,
        generics: Vec<GenericParam>,
        methods: Vec<FnDecl>,
    },
    Impl {
        attrs: Vec<Attr>,
        generics: Vec<GenericParam>,
        trait_ref: Option<TypeId>,
        target_ty: TypeId,
        methods: Vec<FnDecl>,
    },
    Service {
        attrs: Vec<Attr>,
        vis: Visibility,
        name: Sym,
        default_layer: Option<Vec<Sym>>,
        ops: Vec<FnDecl>,
    },
    Layer {
        attrs: Vec<Attr>,
        vis: Visibility,
        name: Vec<Sym>,
        params: Vec<FnParam>,
        services: Vec<TypeId>,
        needs: Vec<TypeId>,
        fails: Vec<TypeId>,
        lets: Vec<(Sym, Option<TypeId>, ExprId)>,
        defers: Vec<(bool, ExprId)>,
        ops: Vec<FnDecl>,
        forwards_rest: bool,
    },
    Bundle {
        vis: Visibility,
        name: Sym,
        members: Vec<Vec<Sym>>,
    },
    Test {
        attrs: Vec<Attr>,
        title: String,
        body: ExprId,
    },
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PackageManifest {
    pub name: String,
    pub entry: Option<String>,
    pub caps: Vec<String>,
    pub test_caps: Vec<String>,
    pub deps: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WorkspaceManifest {
    pub members: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AstArena {
    pub exprs: Arena<ExprId, Expr>,
    pub stmts: Arena<StmtId, Stmt>,
    pub types: Arena<TypeId, TypeRef>,
    pub pats: Arena<PatId, Pattern>,
    pub items: Arena<ItemId, Item>,
}

impl AstArena {
    pub fn new() -> Self {
        Self::default()
    }
}
