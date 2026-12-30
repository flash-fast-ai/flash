//! The syntax tree: exactly what was written, with no types resolved.

use crate::diag::Span;

#[derive(Debug, Clone)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct Module {
    /// Names of functions and structs that were left out because of an error.
    pub broken: Vec<String>,
    pub fns: Vec<Fn>,
    pub structs: Vec<Struct>,
    pub tests: Vec<Test>,
    /// Statements outside any function; they form `main`.
    pub script: Vec<Stmt>,
}

#[derive(Debug)]
pub struct Fn {
    pub name: Name,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
}

/// A parameter without a type is generic: it takes the argument's type.
#[derive(Debug)]
pub struct Param {
    pub mutable: bool,
    pub name: Name,
    pub ty: Option<TypeExpr>,
}

#[derive(Debug)]
pub struct Struct {
    pub name: Name,
    pub fields: Vec<(Name, TypeExpr)>,
}

#[derive(Debug)]
pub struct Test {
    pub name: String,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub enum TypeExpr {
    Name(Name),
    /// `[T]`
    List(Box<TypeExpr>),
    /// `[K: V]`
    Map(Box<TypeExpr>, Box<TypeExpr>),
    /// `T?`
    Opt(Box<TypeExpr>),
}

#[derive(Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    Let { mutable: bool, name: Name, ty: Option<TypeExpr>, init: Expr },
    Assign { target: Expr, op: Option<BinOp>, value: Expr },
    Expr(Expr),
    While { cond: Cond, body: Block },
    For { vars: Vec<Name>, over: Over, body: Block },
    Ret(Option<Expr>),
    Break,
    Continue,
}

#[derive(Debug)]
pub enum Over {
    Range { start: Expr, end: Expr, inclusive: bool },
    Each(Expr),
}

/// A condition, or `let name = optional`.
#[derive(Debug)]
pub struct Cond {
    pub bind: Option<Name>,
    pub expr: Expr,
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    /// Includes a directly preceding minus sign.
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(Vec<StrPiece>),
    None,
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Name(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Span, Box<Expr>, Box<Expr>),
    /// `a.f(b)` is `f(a, b)` with `method` set.
    Call {
        name: Name,
        args: Vec<Arg>,
        method: bool,
    },
    Field(Box<Expr>, Name),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    /// `x?`
    Try(Box<Expr>),
    /// `x!`
    Force(Box<Expr>),
    If(Box<Cond>, Block, Option<Block>),
    /// Allowed only as a call argument.
    Lambda(Vec<Name>, Block),
    /// `ret`, `break` or `continue`, only on the right of `??`.
    Leave(Box<Stmt>),
}

impl ExprKind {
    /// Can it be useful without its value?
    pub fn is_action(&self) -> bool {
        match self {
            ExprKind::Call { .. } | ExprKind::Try(_) | ExprKind::Force(_) => true,
            ExprKind::Binary(BinOp::Else, _, _, b) => {
                matches!(b.kind, ExprKind::Leave(_)) || b.kind.is_action()
            }
            _ => false,
        }
    }
}

#[derive(Debug)]
pub enum StrPiece {
    Text(String),
    Expr(Expr, Option<Format>),
}

/// How an inserted value is written.
#[derive(Debug, Clone, Copy)]
pub enum Format {
    /// `{x:.2f}`
    Digits(u8),
    /// `{x:5}`: numbers go to the right, text to the left.
    Width(u8),
    /// `{x:<5}`, `{x:>5}`, `{x:05}`
    Left(u8),
    Right(u8),
    Zeros(u8),
}

#[derive(Debug)]
pub struct Arg {
    pub name: Option<Name>,
    pub mutable: bool,
    pub value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    AddWrap,
    SubWrap,
    MulWrap,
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
    /// `a ?? b`: `b` if `a` is none.
    Else,
}

impl BinOp {
    pub fn is_compare(self) -> bool {
        use BinOp::*;
        matches!(self, Eq | Ne | Lt | Le | Gt | Ge)
    }

    /// The operator and its binding power; higher binds tighter.
    pub fn from_symbol(s: &str) -> Option<(BinOp, u8)> {
        use BinOp::*;
        Some(match s {
            "||" => (Or, 1),
            "&&" => (And, 2),
            "==" => (Eq, 3),
            "!=" => (Ne, 3),
            "<" => (Lt, 3),
            "<=" => (Le, 3),
            ">" => (Gt, 3),
            ">=" => (Ge, 3),
            "|" => (BitOr, 4),
            "^" => (BitXor, 5),
            "&" => (BitAnd, 6),
            "<<" => (Shl, 7),
            ">>" => (Shr, 7),
            "+" => (Add, 8),
            "-" => (Sub, 8),
            "+%" => (AddWrap, 8),
            "-%" => (SubWrap, 8),
            "*" => (Mul, 9),
            "/" => (Div, 9),
            "%" => (Rem, 9),
            "*%" => (MulWrap, 9),
            "??" => (Else, 10),
            _ => return None,
        })
    }
}
