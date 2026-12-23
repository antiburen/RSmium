//! Arbol sintactico en arena: los nodos se referencian por indice, de modo que
//! liberarlo no recurre.

use crate::lexer::{BinOp, Name};
use crate::value::IdMap;

#[doc(hidden)] // interno de rsm-js
pub type N = u32;
/// Nodo ausente.
#[doc(hidden)] // interno de rsm-js
pub const NIL: N = 0;
#[doc(hidden)] // interno de rsm-js
pub type ScopeId = u32;
#[doc(hidden)] // interno de rsm-js
pub type FuncId = u32;
#[doc(hidden)] // interno de rsm-js
pub const NO_FUNC: FuncId = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum UnOp {
    Neg,
    Plus,
    Not,
    BitNot,
    TypeOf,
    Void,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum VarKind {
    Var,
    Let,
    Const,
    /// `using`: constante que se libera al salir de su ambito.
    Using,
    /// `await using`.
    AwaitUsing,
}

impl VarKind {
    pub fn disposes(self) -> bool {
        matches!(self, VarKind::Using | VarKind::AwaitUsing)
    }
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Key {
    Name(Name),
    Num(f64),
    Computed(N),
    Private(Name),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum PropKind {
    Init,
    Shorthand,
    Method,
    Get,
    Set,
    Spread,
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Prop {
    pub kind: PropKind,
    pub key: Key,
    pub value: N,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum MemberKind {
    Method,
    Get,
    Set,
    Field,
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Member {
    pub kind: MemberKind,
    pub is_static: bool,
    pub key: Key,
    /// Funcion del metodo; NO_FUNC en campos.
    pub func: FuncId,
    /// En campos con clave calculada, variable sintetica que guarda la clave.
    pub key_var: Name,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Class {
    pub name: Option<Name>,
    pub heritage: N,
    pub ctor: FuncId,
    pub members: Box<[Member]>,
    /// Funcion sintetica con los inicializadores de instancia o estaticos.
    pub inst_init: FuncId,
    pub static_init: FuncId,
    pub scope: ScopeId,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Case {
    /// NIL en `default`.
    pub test: N,
    pub body: Box<[N]>,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum Node {
    Nil,
    Num(f64),
    Str(Name),
    BigInt(Name),
    Null,
    True,
    False,
    Regex(Name, Name),
    /// Textos (n+1) y expresiones (n).
    Template(Box<[Name]>, Box<[N]>),
    /// Etiqueta, (cocido, crudo), expresiones.
    Tagged(N, Box<[(Name, Name)]>, Box<[N]>),
    Ident(Name),
    This,
    NewTarget,
    ImportMeta,
    /// Especificador y opciones (NIL si no hay).
    ImportCall(N, N),
    Array(Box<[N]>),
    Hole,
    Spread(N),
    Object(Box<[Prop]>),
    /// `{a = 1}`: solo valido si se reinterpreta como patron.
    CoverInit(Name, N),
    Func(FuncId),
    Class(Box<Class>),
    Unary(UnOp, N),
    /// (prefijo, incremento, objetivo)
    Update(bool, bool, N),
    Binary(BinOp, N, N),
    Logical(BinOp, N, N),
    Assign(N, N),
    OpAssign(BinOp, N, N),
    Cond(N, N, N),
    Call(N, Box<[N]>, bool),
    New(N, Box<[N]>),
    Member(N, Name, bool),
    Index(N, N, bool),
    PrivMember(N, Name, bool),
    /// Delimita el alcance del cortocircuito de `?.`.
    OptChain(N),
    SuperMember(Name),
    SuperIndex(N),
    SuperCall(Box<[N]>),
    Seq(Box<[N]>),
    Yield(N),
    YieldStar(N),
    Await(N),
    PrivIn(Name, N),
    // Patrones
    ArrPat(Box<[N]>),
    ObjPat(Box<[(Key, N)]>, N),
    Default(N, N),
    Rest(N),
    // Sentencias
    Expr(N),
    Var(VarKind, Box<[(N, N)]>),
    FuncDecl(FuncId),
    Return(N),
    If(N, N, N),
    For(ScopeId, Box<[N; 4]>),
    ForIn(ScopeId, N, N, N),
    /// (ambito, izquierda, derecha, cuerpo, es `for await`)
    ForOf(ScopeId, N, N, N, bool),
    While(N, N),
    DoWhile(N, N),
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(N),
    /// bloque, parametro, cuerpo del catch, finally, ambito del catch
    Try(Box<(N, N, N, N, ScopeId)>),
    Switch(N, Box<[Case]>, ScopeId),
    Labeled(Name, N),
    Block(ScopeId, Box<[N]>),
    Empty,
    With(ScopeId, N, N),
    /// Inicializador de campo en la funcion sintetica de la clase.
    Field(Key, N),
    StaticBlock(FuncId),
    /// `export default expr`, tambien con una clase anonima.
    ExportDefault(N),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum FuncKind {
    Normal,
    Arrow,
    Method,
    Accessor,
    BaseCtor,
    DerivedCtor,
    /// Inicializador de campos o bloque estatico.
    ClassInit,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Func {
    pub name: Option<Name>,
    pub kind: FuncKind,
    pub is_async: bool,
    pub is_gen: bool,
    pub strict: bool,
    pub is_decl: bool,
    pub params: Box<[N]>,
    pub simple: bool,
    pub body: Box<[N]>,
    /// Flecha con expresion: `body[0]` es la expresion.
    pub expr_body: bool,
    pub scope: ScopeId,
    /// Ambito propio del cuerpo si los parametros tienen expresiones; si no, igual a `scope`.
    pub body_scope: ScopeId,
    pub start: u32,
    pub end: u32,
    pub length: u32,
    /// Funcion analizada cuyo cuerpo se ha descartado: se volvera a leer si se llama.
    pub lazy: Option<Box<LazyFunc>>,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct LazyFunc {
    /// Nombres libres.
    pub free: Vec<Name>,
    /// Donde empieza la lectura: el parentesis de los parametros o, en las flechas, la funcion.
    pub pos: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum ScopeKind {
    Function,
    Arrow,
    /// Cuerpo separado de los parametros.
    Body,
    Block,
    Switch,
    Catch,
    Class,
    With,
    Script,
    Module,
    Eval,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum DeclKind {
    Var,
    Param,
    Let,
    Const,
    Class,
    /// Funcion declarada en un bloque.
    BlockFunc,
    Catch,
    /// Nombre propio de una expresion de funcion: inmutable en silencio.
    FuncName,
    /// this, arguments, new.target...
    Implicit,
    Import,
    PrivField,
    PrivMethod,
    PrivGet,
    PrivSet,
    PrivAccessor,
}

impl DeclKind {
    pub fn lexical(self) -> bool {
        matches!(self, DeclKind::Let | DeclKind::Const | DeclKind::Class | DeclKind::BlockFunc | DeclKind::Import)
    }
    pub fn tdz(self) -> bool {
        matches!(self, DeclKind::Let | DeclKind::Const | DeclKind::Class | DeclKind::Import)
    }
}

#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Decl {
    pub name: Name,
    pub kind: DeclKind,
    pub captured: bool,
    pub is_static: bool,
}

#[derive(Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct Scope {
    pub kind: ScopeKind,
    pub decls: Vec<Decl>,
    index: IdMap<Name, u32>,
    /// Funciones que se instancian al entrar.
    pub funcs: Vec<N>,
    /// Contiene un `eval` directo, propio o anidado.
    pub has_eval: bool,
    /// `eval` directo en modo laxo que puede declarar variables aqui.
    pub sloppy_eval: bool,
    pub strict: bool,
}

impl Scope {
    pub fn new(kind: ScopeKind, strict: bool) -> Scope {
        Scope { kind, decls: Vec::new(), index: IdMap::default(), funcs: Vec::new(), has_eval: false, sloppy_eval: false, strict }
    }
    pub fn find(&self, n: Name) -> Option<usize> {
        if self.decls.len() <= 8 {
            return self.decls.iter().position(|d| d.name == n);
        }
        self.index.get(&n).map(|&i| i as usize)
    }
    pub fn add(&mut self, name: Name, kind: DeclKind) -> usize {
        if let Some(i) = self.find(name) {
            return i;
        }
        let i = self.decls.len();
        self.decls.push(Decl { name, kind, captured: false, is_static: false });
        if i == 8 {
            self.index.extend(self.decls.iter().enumerate().map(|(i, d)| (d.name, i as u32)));
        } else if i > 8 {
            self.index.insert(name, i as u32);
        }
        i
    }
}

#[doc(hidden)] // interno de rsm-js
pub struct Ast {
    pub nodes: Vec<Node>,
    /// Posicion en el fuente; el bit alto indica que iba entre parentesis.
    pub pos: Vec<u32>,
    pub funcs: Vec<Func>,
    pub scopes: Vec<Scope>,
    /// Nombres exportados y, si los hay, locales a los que apuntan.
    pub exports: Vec<(Name, Option<Name>)>,
    pub module: ModuleAst,
}

/// Nombre importado de otro modulo; sin `name`, su espacio de nombres.
#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct ModuleEntry {
    pub request: u32,
    pub name: Option<Name>,
    /// Nombre local o, en las reexportaciones, el exportado.
    pub local: Name,
    pub pos: u32,
}

/// Declaraciones `import` y `export` de un modulo.
#[derive(Default, Debug)]
#[doc(hidden)] // interno de rsm-js
pub struct ModuleAst {
    /// Especificador, atributo `type` y posicion; sin repeticiones.
    pub requests: Vec<(Name, Option<Name>, u32)>,
    pub imports: Vec<ModuleEntry>,
    pub indirect: Vec<ModuleEntry>,
    /// Peticiones de `export * from`.
    pub stars: Vec<u32>,
    /// Hay algun `await` fuera de toda funcion.
    pub has_tla: bool,
}

const PAREN: u32 = 1 << 31;

impl Ast {
    pub fn pos(&self, n: N) -> u32 {
        self.pos[n as usize] & !PAREN
    }
    pub fn is_paren(&self, n: N) -> bool {
        self.pos[n as usize] & PAREN != 0
    }
    pub fn set_paren(&mut self, n: N) {
        self.pos[n as usize] |= PAREN;
    }
    pub fn get(&self, n: N) -> &Node {
        &self.nodes[n as usize]
    }
}
