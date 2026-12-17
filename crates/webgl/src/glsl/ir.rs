//! Tipos y representacion intermedia ya comprobada de un sombreador.

use std::fmt;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scalar {
    Float,
    Int,
    Uint,
    Bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dim {
    D2,
    D3,
    Cube,
    D2Array,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerTy {
    pub dim: Dim,
    /// Tipo de lo que devuelve (`isampler`, `usampler`).
    pub scalar: Scalar,
    pub shadow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Void,
    /// Escalar (`n == 1`) o vector.
    Vec(Scalar, u8),
    /// Matriz de `c` columnas y `r` filas, siempre de reales.
    Mat(u8, u8),
    Sampler(SamplerTy),
    Struct(u32),
}

/// Tipo con su tamano de matriz (`array == 0`: no es matriz de elementos).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ty {
    pub kind: Kind,
    pub array: u32,
}

impl Ty {
    pub const VOID: Ty = Ty { kind: Kind::Void, array: 0 };
    pub const FLOAT: Ty = Ty::vec(Scalar::Float, 1);
    pub const INT: Ty = Ty::vec(Scalar::Int, 1);
    pub const UINT: Ty = Ty::vec(Scalar::Uint, 1);
    pub const BOOL: Ty = Ty::vec(Scalar::Bool, 1);
    pub const fn vec(s: Scalar, n: u8) -> Ty {
        Ty { kind: Kind::Vec(s, n), array: 0 }
    }
    pub const fn mat(c: u8, r: u8) -> Ty {
        Ty { kind: Kind::Mat(c, r), array: 0 }
    }
    pub fn elem(self) -> Ty {
        Ty { array: 0, ..self }
    }
    pub fn is_array(self) -> bool {
        self.array > 0
    }
    pub fn scalar(self) -> Option<Scalar> {
        match self.kind {
            Kind::Vec(s, _) => Some(s),
            Kind::Mat(..) => Some(Scalar::Float),
            _ => None,
        }
    }
    pub fn is_scalar(self) -> bool {
        self.array == 0 && matches!(self.kind, Kind::Vec(_, 1))
    }
    pub fn is_vector(self) -> bool {
        self.array == 0 && matches!(self.kind, Kind::Vec(_, n) if n > 1)
    }
    pub fn is_matrix(self) -> bool {
        self.array == 0 && matches!(self.kind, Kind::Mat(..))
    }
    pub fn is_sampler(self) -> bool {
        matches!(self.kind, Kind::Sampler(_))
    }
    pub fn is_struct(self) -> bool {
        matches!(self.kind, Kind::Struct(_))
    }
    pub fn is_numeric(self) -> bool {
        self.array == 0 && matches!(self.kind, Kind::Vec(Scalar::Float | Scalar::Int | Scalar::Uint, _) | Kind::Mat(..))
    }
    pub fn is(self, s: Scalar) -> bool {
        self.array == 0 && matches!(self.kind, Kind::Vec(x, _) if x == s)
    }
    /// Componentes de un vector o escalar; columnas*filas de una matriz.
    pub fn comps(self) -> u32 {
        match self.kind {
            Kind::Vec(_, n) => n as u32,
            Kind::Mat(c, r) => c as u32 * r as u32,
            _ => 0,
        }
    }
    pub fn vec_size(self) -> u8 {
        match self.kind {
            Kind::Vec(_, n) => n,
            _ => 0,
        }
    }
    /// Columna de una matriz, componente de un vector.
    pub fn index_result(self) -> Option<Ty> {
        if self.array > 0 {
            return Some(self.elem());
        }
        match self.kind {
            Kind::Vec(s, n) if n > 1 => Some(Ty::vec(s, 1)),
            Kind::Mat(_, r) => Some(Ty::vec(Scalar::Float, r)),
            _ => None,
        }
    }
    pub fn index_bound(self) -> u32 {
        if self.array > 0 {
            return self.array;
        }
        match self.kind {
            Kind::Vec(_, n) => n as u32,
            Kind::Mat(c, _) => c as u32,
            _ => 0,
        }
    }
    pub fn with_scalar(self, s: Scalar) -> Ty {
        match self.kind {
            Kind::Vec(_, n) => Ty { kind: Kind::Vec(s, n), array: self.array },
            _ => self,
        }
    }
}

/// Bloque de uniformes (GLSL ES 3.00). La disposicion es siempre `std140` (WebGL 2 trata
/// `shared` y `packed` igual).
#[derive(Clone, Debug)]
pub struct Block {
    pub name: Rc<str>,
    pub instance: Option<Rc<str>>,
    /// Elementos de una matriz de bloques (0: no lo es).
    pub array: u32,
    /// Estructura con los miembros (tipo de la instancia).
    pub struct_id: u32,
    /// Miembros guardados por filas (`layout(row_major)`).
    pub row_major: Vec<bool>,
    pub line: u32,
}

/// Definicion de una estructura.
#[derive(Clone, Debug)]
pub struct StructDef {
    pub name: Rc<str>,
    pub fields: Vec<(Rc<str>, Ty, Prec)>,
    /// Nombre en HLSL (unico).
    pub hlsl: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Prec {
    #[default]
    None,
    Low,
    Medium,
    High,
}

/// Variable predefinida.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    Position,
    PointSize,
    FragCoord,
    FrontFacing,
    FragColor,
    FragData,
    PointCoord,
    DepthRange,
    FragDepth,
    VertexId,
    InstanceId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// Global sin calificador.
    Global,
    Local,
    Const,
    Uniform,
    /// `attribute` o `in` del sombreador de vertices.
    Attribute,
    /// `varying`, `out` de vertices o `in` de fragmentos.
    Varying,
    /// `out` del sombreador de fragmentos (GLSL ES 3.00).
    FragOut,
    ParamIn,
    ParamOut,
    ParamInOut,
    Builtin(Builtin),
    /// Instancia de un bloque de uniformes (`uniform B { ... } b;`): su tipo es la estructura
    /// del bloque.
    Block(u32),
    /// Miembro de un bloque sin nombre de instancia: (bloque, miembro).
    BlockMember(u32, u32),
}

/// Interpolacion de un `varying` (GLSL ES 3.00).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Interp {
    #[default]
    Smooth,
    Flat,
    Centroid,
}

#[derive(Clone, Debug)]
pub struct Var {
    pub name: Rc<str>,
    pub ty: Ty,
    pub storage: Storage,
    pub prec: Prec,
    pub invariant: bool,
    pub interp: Interp,
    /// `layout(location = n)`.
    pub location: Option<u32>,
    /// Valor de una constante ya plegada.
    pub value: Option<Rc<[Cv]>>,
    /// Indice de bucle (reglas del Apendice A).
    pub loop_index: bool,
    pub line: u32,
    /// Lo lee o escribe algun codigo (uso estatico).
    pub used: bool,
}

/// Componente constante.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cv {
    F(f32),
    I(i32),
    U(u32),
    B(bool),
}

impl Cv {
    pub fn f(self) -> f32 {
        match self {
            Cv::F(v) => v,
            Cv::I(v) => v as f32,
            Cv::U(v) => v as f32,
            Cv::B(v) => v as u8 as f32,
        }
    }
    pub fn i(self) -> i32 {
        match self {
            Cv::F(v) => v as i32,
            Cv::I(v) => v,
            Cv::U(v) => v as i32,
            Cv::B(v) => v as i32,
        }
    }
    pub fn u(self) -> u32 {
        match self {
            Cv::F(v) => v as u32,
            Cv::I(v) => v as u32,
            Cv::U(v) => v,
            Cv::B(v) => v as u32,
        }
    }
    pub fn b(self) -> bool {
        match self {
            Cv::F(v) => v != 0.0,
            Cv::I(v) => v != 0,
            Cv::U(v) => v != 0,
            Cv::B(v) => v,
        }
    }
    pub fn to(self, s: Scalar) -> Cv {
        match s {
            Scalar::Float => Cv::F(self.f()),
            Scalar::Int => Cv::I(self.i()),
            Scalar::Uint => Cv::U(self.u()),
            Scalar::Bool => Cv::B(self.b()),
        }
    }
}

impl fmt::Display for Cv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Cv::F(v) => {
                if v.is_nan() {
                    write!(f, "(0.0/0.0)")
                } else if v.is_infinite() {
                    write!(f, "{}(1.0/0.0)", if v < 0.0 { "-" } else { "" })
                } else {
                    let s = format!("{v:?}");
                    if s.contains(['.', 'e', 'E']) { write!(f, "{s}") } else { write!(f, "{s}.0") }
                }
            }
            Cv::I(v) => {
                if v == i32::MIN {
                    write!(f, "(-2147483647 - 1)")
                } else {
                    write!(f, "{v}")
                }
            }
            Cv::U(v) => write!(f, "{v}u"),
            Cv::B(v) => write!(f, "{v}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Un {
    Neg,
    Plus,
    Not,
    BitNot,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    Xor,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Comma,
}

pub type VarId = u32;
pub type FnId = u32;

#[derive(Clone, Debug)]
pub enum Ek {
    /// Valor en `Expr::c`.
    Const,
    Var(VarId),
    Unary(Un, Box<Expr>),
    Binary(Bin, Box<Expr>, Box<Expr>),
    /// Asignacion simple (`None`) o compuesta.
    Assign(Option<Bin>, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Field(Box<Expr>, u32),
    Swizzle(Box<Expr>, Vec<u8>),
    Call(FnId, Vec<Expr>),
    /// Funcion predefinida por su nombre en GLSL.
    Builtin(&'static str, Vec<Expr>),
    /// Constructor del tipo de la expresion.
    Ctor(Vec<Expr>),
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub k: Ek,
    pub ty: Ty,
    /// Valor plegado si es una expresion constante.
    pub c: Option<Rc<[Cv]>>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    /// Declaracion de variables con su inicializador.
    Decl(Vec<(VarId, Option<Expr>)>),
    Expr(Expr),
    Block(Vec<Stmt>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        cond_decl: Option<(VarId, Expr)>,
        step: Option<Expr>,
        body: Box<Stmt>,
        unroll: bool,
    },
    While {
        cond: Expr,
        cond_decl: Option<(VarId, Expr)>,
        body: Box<Stmt>,
    },
    DoWhile(Box<Stmt>, Expr),
    Switch(Expr, Vec<Stmt>),
    /// `case` (con valor) o `default` (`None`) dentro de un `switch`.
    Case(Option<i64>),
    Break,
    Continue,
    Return(Option<Expr>),
    Discard,
    Empty,
}

#[derive(Clone, Debug)]
pub struct Func {
    pub name: Rc<str>,
    pub ret: Ty,
    pub ret_prec: Prec,
    pub params: Vec<VarId>,
    pub body: Option<Vec<Stmt>>,
    pub line: u32,
    /// Funciones de usuario a las que llama.
    pub calls: Vec<FnId>,
}

/// Elemento de nivel superior, en orden de fuente.
#[derive(Clone, Debug)]
pub enum Top {
    Globals(Vec<(VarId, Option<Expr>)>),
    Func(FnId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Es100,
    Es300,
}

/// Sombreador analizado y validado.
#[derive(Clone, Debug)]
pub struct Shader {
    pub stage: Stage,
    pub version: Version,
    pub vars: Vec<Var>,
    pub structs: Vec<StructDef>,
    pub blocks: Vec<Block>,
    pub funcs: Vec<Func>,
    pub top: Vec<Top>,
    pub main: FnId,
    /// Extensiones de GLSL activadas.
    pub extensions: Vec<String>,
    pub invariant_all: bool,
    pub warnings: Vec<String>,
}

impl Shader {
    pub fn var(&self, id: VarId) -> &Var {
        &self.vars[id as usize]
    }
    pub fn struct_def(&self, id: u32) -> &StructDef {
        &self.structs[id as usize]
    }
    /// Nombre de un tipo como en GLSL.
    pub fn type_name(&self, t: Ty) -> String {
        let base = match t.kind {
            Kind::Void => "void".to_string(),
            Kind::Vec(s, 1) => match s {
                Scalar::Float => "float",
                Scalar::Int => "int",
                Scalar::Uint => "uint",
                Scalar::Bool => "bool",
            }
            .to_string(),
            Kind::Vec(s, n) => format!(
                "{}vec{n}",
                match s {
                    Scalar::Float => "",
                    Scalar::Int => "i",
                    Scalar::Uint => "u",
                    Scalar::Bool => "b",
                }
            ),
            Kind::Mat(c, r) if c == r => format!("mat{c}"),
            Kind::Mat(c, r) => format!("mat{c}x{r}"),
            Kind::Sampler(s) => {
                let p = match s.scalar {
                    Scalar::Int => "i",
                    Scalar::Uint => "u",
                    _ => "",
                };
                let d = match s.dim {
                    Dim::D2 => "2D",
                    Dim::D3 => "3D",
                    Dim::Cube => "Cube",
                    Dim::D2Array => "2DArray",
                };
                format!("{p}sampler{d}{}", if s.shadow { "Shadow" } else { "" })
            }
            Kind::Struct(i) => self.structs[i as usize].name.to_string(),
        };
        if t.array > 0 { format!("{base}[{}]", t.array) } else { base }
    }
    /// Componentes escalares de un valor del tipo (estructuras y matrices de elementos incluidas).
    pub fn scalar_count(&self, t: Ty) -> u64 {
        let one = match t.kind {
            Kind::Struct(i) => self.structs[i as usize].fields.iter().map(|f| self.scalar_count(f.1)).sum(),
            Kind::Sampler(_) | Kind::Void => 0,
            _ => t.comps() as u64,
        };
        one * (t.array.max(1) as u64)
    }
    /// El tipo contiene (en algun campo) una matriz de elementos.
    pub fn contains_array(&self, t: Ty) -> bool {
        t.array > 0 || matches!(t.kind, Kind::Struct(i) if self.structs[i as usize].fields.iter().any(|f| self.contains_array(f.1)))
    }
    pub fn contains_sampler(&self, t: Ty) -> bool {
        match t.kind {
            Kind::Sampler(_) => true,
            Kind::Struct(i) => self.structs[i as usize].fields.iter().any(|f| self.contains_sampler(f.1)),
            _ => false,
        }
    }
    /// Variables de una clase de almacenamiento, en orden de declaracion.
    pub fn vars_with(&self, s: Storage) -> impl Iterator<Item = (VarId, &Var)> {
        self.vars.iter().enumerate().filter(move |(_, v)| v.storage == s).map(|(i, v)| (i as VarId, v))
    }
}
