//! Analizador de XPath 1.0. Lo recibe una pagina cualquiera: la longitud, los tokens y la
//! anidacion estan acotados, y las cadenas de operadores son listas (no arboles profundos).

/// Bytes de la expresion, tokens y niveles de parentesis, predicados y argumentos.
const MAX_BYTES: usize = 64 * 1024;
const MAX_TOKENS: usize = 4096;
const MAX_DEPTH: usize = 64;

#[derive(Debug, PartialEq)]
pub(crate) enum Error {
    /// No es una expresion valida (o pasa de los limites).
    Syntax,
    /// Un prefijo sin espacio de nombres.
    Namespace,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    Itself,
}

const AXES: [(&str, Axis); 13] = [
    ("ancestor", Axis::Ancestor),
    ("ancestor-or-self", Axis::AncestorOrSelf),
    ("attribute", Axis::Attribute),
    ("child", Axis::Child),
    ("descendant", Axis::Descendant),
    ("descendant-or-self", Axis::DescendantOrSelf),
    ("following", Axis::Following),
    ("following-sibling", Axis::FollowingSibling),
    ("namespace", Axis::Namespace),
    ("parent", Axis::Parent),
    ("preceding", Axis::Preceding),
    ("preceding-sibling", Axis::PrecedingSibling),
    ("self", Axis::Itself),
];

#[derive(Debug)]
pub(crate) enum Test {
    Node,
    Text,
    Comment,
    Instruction(Option<String>),
    /// `*`
    Any,
    /// `p:*`, con el espacio de nombres ya resuelto.
    Namespace(String),
    /// `p:n` o `n` (sin espacio de nombres: `None`).
    Name(Option<String>, String),
}

#[derive(Debug)]
pub(crate) struct Step {
    pub axis: Axis,
    pub test: Test,
    pub predicates: Vec<Expr>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Function {
    Last,
    Position,
    Count,
    Id,
    LocalName,
    NamespaceUri,
    Name,
    String,
    Concat,
    StartsWith,
    Contains,
    SubstringBefore,
    SubstringAfter,
    Substring,
    StringLength,
    NormalizeSpace,
    Translate,
    Boolean,
    Not,
    True,
    False,
    Lang,
    Number,
    Sum,
    Floor,
    Ceiling,
    Round,
}

/// Nombre, funcion y cuantos argumentos admite.
const FUNCTIONS: [(&str, Function, usize, usize); 27] = [
    ("last", Function::Last, 0, 0),
    ("position", Function::Position, 0, 0),
    ("count", Function::Count, 1, 1),
    ("id", Function::Id, 1, 1),
    ("local-name", Function::LocalName, 0, 1),
    ("namespace-uri", Function::NamespaceUri, 0, 1),
    ("name", Function::Name, 0, 1),
    ("string", Function::String, 0, 1),
    ("concat", Function::Concat, 2, MAX_TOKENS),
    ("starts-with", Function::StartsWith, 2, 2),
    ("contains", Function::Contains, 2, 2),
    ("substring-before", Function::SubstringBefore, 2, 2),
    ("substring-after", Function::SubstringAfter, 2, 2),
    ("substring", Function::Substring, 2, 3),
    ("string-length", Function::StringLength, 0, 1),
    ("normalize-space", Function::NormalizeSpace, 0, 1),
    ("translate", Function::Translate, 3, 3),
    ("boolean", Function::Boolean, 1, 1),
    ("not", Function::Not, 1, 1),
    ("true", Function::True, 0, 0),
    ("false", Function::False, 0, 0),
    ("lang", Function::Lang, 1, 1),
    ("number", Function::Number, 0, 1),
    ("sum", Function::Sum, 1, 1),
    ("floor", Function::Floor, 1, 1),
    ("ceiling", Function::Ceiling, 1, 1),
    ("round", Function::Round, 1, 1),
];

#[derive(Debug)]
pub(crate) enum Expr {
    /// Operadores de la misma precedencia, de izquierda a derecha.
    Chain(Box<Expr>, Vec<(Op, Expr)>),
    /// `-x`; `true` si el numero de signos es impar.
    Negate(Box<Expr>, bool),
    Union(Vec<Expr>),
    /// Camino desde la raiz (`/a`) o desde el nodo de contexto.
    Path(bool, Vec<Step>),
    /// `(x)[p]` y, detras, `/a/b`.
    Filter(Box<Expr>, Vec<Expr>, Vec<Step>),
    Literal(String),
    Number(f64),
    /// `$x`: como en Chrome, vale la cadena vacia.
    Variable,
    Call(Function, Vec<Expr>),
}

#[derive(Debug, PartialEq)]
enum Token {
    Open,
    Close,
    OpenBracket,
    CloseBracket,
    Dot,
    DotDot,
    At,
    Comma,
    Colons,
    Slash,
    DoubleSlash,
    Pipe,
    Op(Op),
    Minus,
    Literal(String),
    Number(f64),
    Variable,
    /// `*` como prueba de nodo, con su prefijo (`p:*`).
    Star(Option<String>),
    Name(Option<String>, String),
}

impl Token {
    /// Tras este token, `*` multiplica y un nombre es un operador.
    fn ends_operand(&self) -> bool {
        !matches!(
            self,
            Token::At
                | Token::Colons
                | Token::Open
                | Token::OpenBracket
                | Token::Comma
                | Token::Op(_)
                | Token::Minus
                | Token::Slash
                | Token::DoubleSlash
                | Token::Pipe
        )
    }
}

fn name_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn name_char(c: char) -> bool {
    name_start(c) || c.is_alphanumeric() || matches!(c, '.' | '-' | '\u{B7}' | '\u{300}'..='\u{36F}')
}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn tokens(src: &str) -> Result<Vec<Token>, Error> {
    if src.len() > MAX_BYTES {
        return Err(Error::Syntax);
    }
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let ncname = |mut i: usize| {
        let start = i;
        while name_char(at(i)) {
            i += 1;
        }
        (chars[start..i].iter().collect::<String>(), i)
    };
    while i < chars.len() {
        let c = chars[i];
        let next = at(i + 1);
        let operand_before = out.last().is_some_and(Token::ends_operand);
        let (token, after) = match c {
            _ if space(c) => {
                i += 1;
                continue;
            }
            '(' => (Token::Open, i + 1),
            ')' => (Token::Close, i + 1),
            '[' => (Token::OpenBracket, i + 1),
            ']' => (Token::CloseBracket, i + 1),
            '.' if next == '.' => (Token::DotDot, i + 2),
            '.' if !next.is_ascii_digit() => (Token::Dot, i + 1),
            '@' => (Token::At, i + 1),
            ',' => (Token::Comma, i + 1),
            ':' if next == ':' => (Token::Colons, i + 2),
            '/' if next == '/' => (Token::DoubleSlash, i + 2),
            '/' => (Token::Slash, i + 1),
            '|' => (Token::Pipe, i + 1),
            '+' => (Token::Op(Op::Add), i + 1),
            '-' => (Token::Minus, i + 1),
            '=' => (Token::Op(Op::Eq), i + 1),
            '!' if next == '=' => (Token::Op(Op::Ne), i + 2),
            '<' if next == '=' => (Token::Op(Op::Le), i + 2),
            '<' => (Token::Op(Op::Lt), i + 1),
            '>' if next == '=' => (Token::Op(Op::Ge), i + 2),
            '>' => (Token::Op(Op::Gt), i + 1),
            '*' if operand_before => (Token::Op(Op::Mul), i + 1),
            '*' => (Token::Star(None), i + 1),
            '"' | '\'' => {
                let end = (i + 1..chars.len()).find(|&j| chars[j] == c).ok_or(Error::Syntax)?;
                (Token::Literal(chars[i + 1..end].iter().collect()), end + 1)
            }
            '0'..='9' | '.' => {
                let mut j = i;
                while at(j).is_ascii_digit() {
                    j += 1;
                }
                if at(j) == '.' {
                    j += 1;
                    while at(j).is_ascii_digit() {
                        j += 1;
                    }
                }
                let n = chars[i..j].iter().collect::<String>().parse().map_err(|_| Error::Syntax)?;
                (Token::Number(n), j)
            }
            '$' if name_start(next) => {
                let (_, mut j) = ncname(i + 1);
                if at(j) == ':' && name_start(at(j + 1)) {
                    j = ncname(j + 1).1;
                }
                (Token::Variable, j)
            }
            _ if name_start(c) => {
                let (name, j) = ncname(i);
                if operand_before {
                    let op = match name.as_str() {
                        "and" => Op::And,
                        "or" => Op::Or,
                        "mod" => Op::Mod,
                        "div" => Op::Div,
                        _ => return Err(Error::Syntax),
                    };
                    (Token::Op(op), j)
                } else if at(j) == ':' && at(j + 1) == '*' {
                    (Token::Star(Some(name)), j + 2)
                } else if at(j) == ':' && name_start(at(j + 1)) {
                    let (local, k) = ncname(j + 1);
                    (Token::Name(Some(name), local), k)
                } else {
                    (Token::Name(None, name), j)
                }
            }
            _ => return Err(Error::Syntax),
        };
        if out.len() >= MAX_TOKENS {
            return Err(Error::Syntax);
        }
        out.push(token);
        i = after;
    }
    Ok(out)
}

/// Espacio de nombres de un prefijo, segun la pagina.
pub(crate) type Resolve<'a> = dyn FnMut(&str) -> Option<String> + 'a;

struct Parser<'a, 'r> {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    resolve: &'a mut Resolve<'r>,
    /// Un prefijo sin resolver no corta el analisis: antes se ve si la sintaxis es valida.
    unresolved: bool,
}

pub(crate) fn parse(src: &str, resolve: &mut Resolve) -> Result<Expr, Error> {
    let mut p = Parser { tokens: tokens(src)?, at: 0, depth: 0, resolve, unresolved: false };
    let e = p.expr()?;
    if p.at != p.tokens.len() {
        return Err(Error::Syntax);
    }
    if p.unresolved {
        return Err(Error::Namespace);
    }
    Ok(e)
}

/// Niveles de operadores binarios, del que liga menos al que liga mas.
const LEVELS: usize = 6;

fn level_of(op: Op) -> usize {
    match op {
        Op::Or => 0,
        Op::And => 1,
        Op::Eq | Op::Ne => 2,
        Op::Lt | Op::Le | Op::Gt | Op::Ge => 3,
        Op::Add | Op::Sub => 4,
        Op::Mul | Op::Div | Op::Mod => 5,
    }
}

impl Parser<'_, '_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn take(&mut self, t: &Token) -> bool {
        let found = self.peek() == Some(t);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, t: &Token) -> Result<(), Error> {
        if self.take(t) { Ok(()) } else { Err(Error::Syntax) }
    }

    fn namespace(&mut self, prefix: &str) -> String {
        (self.resolve)(prefix).unwrap_or_else(|| {
            self.unresolved = true;
            String::new()
        })
    }

    fn expr(&mut self) -> Result<Expr, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::Syntax);
        }
        let e = self.binary(0);
        self.depth -= 1;
        e
    }

    fn operator(&self, level: usize) -> Option<Op> {
        let op = match self.peek()? {
            Token::Op(op) => *op,
            Token::Minus => Op::Sub,
            _ => return None,
        };
        (level_of(op) == level).then_some(op)
    }

    fn binary(&mut self, level: usize) -> Result<Expr, Error> {
        if level == LEVELS {
            return self.unary();
        }
        let first = self.binary(level + 1)?;
        let mut rest = Vec::new();
        while let Some(op) = self.operator(level) {
            self.at += 1;
            rest.push((op, self.binary(level + 1)?));
        }
        Ok(if rest.is_empty() { first } else { Expr::Chain(Box::new(first), rest) })
    }

    fn unary(&mut self) -> Result<Expr, Error> {
        let mut signs = 0;
        while self.take(&Token::Minus) {
            signs += 1;
        }
        let mut union = vec![self.path()?];
        while self.take(&Token::Pipe) {
            union.push(self.path()?);
        }
        let e = if union.len() == 1 { union.pop().ok_or(Error::Syntax)? } else { Expr::Union(union) };
        Ok(if signs == 0 { e } else { Expr::Negate(Box::new(e), signs % 2 == 1) })
    }

    /// Empieza una expresion primaria (y no un paso de un camino).
    fn primary_next(&self) -> bool {
        match self.peek() {
            Some(Token::Open | Token::Literal(_) | Token::Number(_) | Token::Variable) => true,
            Some(Token::Name(prefix, name)) => {
                self.tokens.get(self.at + 1) == Some(&Token::Open)
                    && (prefix.is_some() || !matches!(name.as_str(), "node" | "text" | "comment" | "processing-instruction"))
            }
            _ => false,
        }
    }

    fn step_next(&self) -> bool {
        matches!(self.peek(), Some(Token::Dot | Token::DotDot | Token::At | Token::Star(_) | Token::Name(..)))
    }

    fn path(&mut self) -> Result<Expr, Error> {
        if !self.primary_next() {
            let mut steps = Vec::new();
            if self.take(&Token::DoubleSlash) {
                steps.push(any_descendant());
                self.relative(&mut steps)?;
                return Ok(Expr::Path(true, steps));
            }
            if self.take(&Token::Slash) {
                if self.step_next() {
                    self.relative(&mut steps)?;
                }
                return Ok(Expr::Path(true, steps));
            }
            self.relative(&mut steps)?;
            return Ok(Expr::Path(false, steps));
        }
        let primary = self.primary()?;
        let predicates = self.predicates()?;
        let mut steps = Vec::new();
        if self.take(&Token::DoubleSlash) {
            steps.push(any_descendant());
            self.relative(&mut steps)?;
        } else if self.take(&Token::Slash) {
            self.relative(&mut steps)?;
        }
        Ok(if predicates.is_empty() && steps.is_empty() { primary } else { Expr::Filter(Box::new(primary), predicates, steps) })
    }

    fn primary(&mut self) -> Result<Expr, Error> {
        self.at += 1;
        match self.tokens.get(self.at - 1) {
            Some(Token::Open) => {
                let e = self.expr()?;
                self.expect(&Token::Close)?;
                Ok(e)
            }
            Some(Token::Literal(s)) => Ok(Expr::Literal(s.clone())),
            Some(&Token::Number(n)) => Ok(Expr::Number(n)),
            Some(Token::Variable) => Ok(Expr::Variable),
            Some(Token::Name(None, name)) => {
                let &(_, f, min, max) = FUNCTIONS.iter().find(|x| x.0 == name.as_str()).ok_or(Error::Syntax)?;
                self.expect(&Token::Open)?;
                let mut args = Vec::new();
                if !self.take(&Token::Close) {
                    loop {
                        args.push(self.expr()?);
                        if !self.take(&Token::Comma) {
                            break;
                        }
                    }
                    self.expect(&Token::Close)?;
                }
                if args.len() < min || args.len() > max {
                    return Err(Error::Syntax);
                }
                Ok(Expr::Call(f, args))
            }
            _ => Err(Error::Syntax),
        }
    }

    fn predicates(&mut self) -> Result<Vec<Expr>, Error> {
        let mut out = Vec::new();
        while self.take(&Token::OpenBracket) {
            out.push(self.expr()?);
            self.expect(&Token::CloseBracket)?;
        }
        Ok(out)
    }

    fn relative(&mut self, steps: &mut Vec<Step>) -> Result<(), Error> {
        loop {
            steps.push(self.step()?);
            if self.take(&Token::DoubleSlash) {
                steps.push(any_descendant());
            } else if !self.take(&Token::Slash) {
                return Ok(());
            }
        }
    }

    fn step(&mut self) -> Result<Step, Error> {
        if self.take(&Token::Dot) {
            return Ok(Step { axis: Axis::Itself, test: Test::Node, predicates: Vec::new() });
        }
        if self.take(&Token::DotDot) {
            return Ok(Step { axis: Axis::Parent, test: Test::Node, predicates: Vec::new() });
        }
        let mut axis = Axis::Child;
        if self.take(&Token::At) {
            axis = Axis::Attribute;
        } else if let Some(Token::Name(None, name)) = self.peek()
            && self.tokens.get(self.at + 1) == Some(&Token::Colons)
        {
            axis = AXES.iter().find(|a| a.0 == name.as_str()).ok_or(Error::Syntax)?.1;
            self.at += 2;
        }
        self.at += 1;
        let test = match self.tokens.get(self.at - 1) {
            Some(Token::Star(None)) => Test::Any,
            Some(Token::Star(Some(prefix))) => {
                let prefix = prefix.clone();
                Test::Namespace(self.namespace(&prefix))
            }
            Some(Token::Name(None, name)) if self.tokens.get(self.at) == Some(&Token::Open) => {
                let name = name.clone();
                self.at += 1;
                let test = match name.as_str() {
                    "node" => Test::Node,
                    "text" => Test::Text,
                    "comment" => Test::Comment,
                    "processing-instruction" => {
                        let target = match self.peek() {
                            Some(Token::Literal(s)) => Some(s.clone()),
                            _ => None,
                        };
                        self.at += usize::from(target.is_some());
                        Test::Instruction(target)
                    }
                    _ => return Err(Error::Syntax),
                };
                self.expect(&Token::Close)?;
                test
            }
            Some(Token::Name(prefix, name)) => {
                let (prefix, name) = (prefix.clone(), name.clone());
                Test::Name(prefix.map(|p| self.namespace(&p)), name)
            }
            _ => return Err(Error::Syntax),
        };
        Ok(Step { axis, test, predicates: self.predicates()? })
    }
}

/// El paso que abrevia `//`.
fn any_descendant() -> Step {
    Step { axis: Axis::DescendantOrSelf, test: Test::Node, predicates: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Expr, Error> {
        parse(s, &mut |prefix| (prefix == "a").then(|| "urn:a".into()))
    }

    #[test]
    fn valid_and_invalid_expressions() {
        for good in [
            "/",
            "//a",
            "a//b[1]",
            "..",
            "@*",
            "child :: a",
            "* * *",
            "and and and",
            "div mod 1",
            "(a|b)[last()]/c",
            "id('x')/a",
            "- -1",
            "a:b/a:*",
            "$v + 1",
            "processing-instruction('x')",
            ".5 + 1.",
            "concat('a', 'b', 'c')",
            "1 = 2 or 3 < 4 and 5 != 6",
        ] {
            assert!(p(good).is_ok(), "{good}: {:?}", p(good));
        }
        for bad in ["", "//", "a[", "1 +", "foo()", "concat('a')", "not(1,2)", "child::comment('x')", "a b", "*:a", "'x", "a::b", "1 ! 2", "#", "count()"] {
            assert_eq!(p(bad).err(), Some(Error::Syntax), "{bad}");
        }
        for unknown in ["b:x", "//b:*", "//xml:lang"] {
            assert_eq!(p(unknown).err(), Some(Error::Namespace), "{unknown}");
        }
    }

    #[test]
    fn limits_are_checked() {
        let deep = format!("{}1{}", "(".repeat(1000), ")".repeat(1000));
        assert_eq!(p(&deep).err(), Some(Error::Syntax));
        let predicates = format!("a{}{}", "[a".repeat(1000), "]".repeat(1000));
        assert_eq!(p(&predicates).err(), Some(Error::Syntax));
        assert_eq!(p(&"1+".repeat(5000)).err(), Some(Error::Syntax));
        assert_eq!(p(&"a".repeat(70_000)).err(), Some(Error::Syntax));
        // Cadenas largas sin anidar no son profundas.
        assert!(p(&format!("1{}", "+1".repeat(2000))).is_ok());
        assert!(p(&format!("{}1", "-".repeat(2000))).is_ok());
        assert!(p(&format!("a{}", "/a".repeat(2000))).is_ok());
    }
}
