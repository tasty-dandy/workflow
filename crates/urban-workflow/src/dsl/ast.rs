//! Arbre syntaxique du DSL.

use std::fmt;

use crate::config::Span;
use crate::script::ParamType;
use crate::value::Segment;

/// Position dans un script : ligne à partir de 1, colonne à partir de 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    /// Ligne.
    pub line: usize,
    /// Colonne, en caractères.
    pub column: usize,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// Un élément et sa position.
#[derive(Debug, Clone)]
pub(crate) struct At<T> {
    pub node: T,
    pub position: Position,
}

/// Texte source d'une construction, avec sa position.
#[derive(Debug, Clone, Default)]
pub(crate) struct Source {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) struct Script {
    /// Vrai pour un `FRAGMENT`.
    pub is_fragment: bool,
    pub includes: Vec<String>,
    pub name: String,
    pub version: Option<u32>,
    pub concurrency: Option<u32>,
    pub description: Option<String>,
    pub filters: Vec<(String, String)>,
    pub declarations: Vec<At<Declaration>>,
    pub initializers: Option<At<Vec<Initializer>>>,
    pub states: Vec<At<State>>,
}

#[derive(Debug, Clone)]
pub(crate) enum Declaration {
    Event(EventDeclaration),
    Rule(FunctionDeclaration),
    Action(FunctionDeclaration),
    Artifact(ArtifactDeclaration),
    Const(ConstDeclaration),
}

#[derive(Debug, Clone)]
pub(crate) struct EventDeclaration {
    /// Position du mot `EVENT`.
    pub position: Position,
    pub name: String,
    pub label: String,
    pub schema: Option<At<String>>,
    pub unique: Vec<At<String>>,
}

#[derive(Debug, Clone)]
pub(crate) struct FunctionDeclaration {
    /// Position du mot `RULE` ou `ACTION`.
    pub position: Position,
    pub name: String,
    pub parameters: Vec<At<(ParamType, String)>>,
    pub label: String,
    pub script: Option<At<String>>,
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactDeclaration {
    pub name: String,
    pub label: String,
    pub schema: Option<At<String>>,
    pub script: At<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ConstDeclaration {
    pub name: String,
    pub value: ConstValue,
    pub source: Source,
    pub label: String,
}

#[derive(Debug, Clone)]
pub(crate) enum ConstValue {
    Text(String),
    Number(i64),
}

#[derive(Debug, Clone)]
pub(crate) struct Initializer {
    pub event: String,
    pub guard: Option<Guarded>,
    pub recursive: bool,
    pub target: At<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Guarded {
    pub condition: ConditionNode,
    pub source: Source,
}

#[derive(Debug, Clone)]
pub(crate) enum ConditionNode {
    Call(At<Call>),
    Not(Box<ConditionNode>),
    And(Box<ConditionNode>, Box<ConditionNode>),
    Or(Box<ConditionNode>, Box<ConditionNode>),
    Group(Box<ConditionNode>),
}

/// `Nom(argument = valeur, …)` : appel de règle ou d'action.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub name: String,
    pub arguments: Vec<At<Argument>>,
}

#[derive(Debug, Clone)]
pub(crate) struct Argument {
    pub name: String,
    pub value: ArgumentNode,
    /// La valeur telle qu'écrite.
    pub raw: String,
}

#[derive(Debug, Clone)]
pub(crate) enum ArgumentNode {
    Text(String),
    Path(PathNode),
    /// Constante, ou texte nu.
    Name(String),
}

/// Chemin `@Racine.a[0]['b']`.
#[derive(Debug, Clone)]
pub(crate) struct PathNode {
    pub root: String,
    pub segments: Vec<Segment>,
    /// Vrai si le chemin porte un segment entre crochets.
    pub brackets: bool,
    pub raw: String,
}

#[derive(Debug, Clone)]
pub(crate) struct State {
    /// Position du mot `STATE`.
    pub position: Position,
    pub name: String,
    pub label: String,
    pub schema: Option<At<String>>,
    pub actions: Vec<StateAction>,
    pub handlers: Vec<At<Handler>>,
}

#[derive(Debug, Clone)]
pub(crate) struct StateAction {
    pub on_enter: bool,
    pub on_exit: bool,
    pub block: Block,
}

#[derive(Debug, Clone)]
pub(crate) struct Handler {
    pub trigger: Trigger,
    pub branches: Vec<Branch>,
}

#[derive(Debug, Clone)]
pub(crate) enum Trigger {
    Event(String),
    Expire { minutes: u64, source: Source },
}

#[derive(Debug, Clone)]
pub(crate) struct Branch {
    pub guard: Option<Guarded>,
    pub blocks: Vec<Block>,
    pub target: Option<At<String>>,
}

/// `(WHEN …)? (WAITING … BEFORE)? (EXECUTE … | STORE …)+`.
#[derive(Debug, Clone)]
pub(crate) struct Block {
    pub guard: Option<Guarded>,
    /// Délai en minutes.
    pub delay: u64,
    pub steps: Vec<Step>,
    pub source: Source,
}

#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// `EXECUTE` (`kind` absent) ou une nature d'action propre.
    Execute {
        kind: Option<String>,
        calls: Vec<At<Call>>,
    },
    Store(Vec<(String, String)>),
}

/// Expression d'un script `.expr`.
#[derive(Debug, Clone)]
pub(crate) enum Expression {
    Literal(serde_json::Value),
    Path(At<PathNode>),
    Name(At<String>),
    Call(At<(String, Vec<Expression>)>),
    Negate(Box<Expression>),
    Binary(BinaryOperator, Box<Expression>, Box<Expression>),
    In {
        subject: Box<Expression>,
        choices: Vec<Expression>,
        negated: bool,
    },
    IsNull {
        subject: Box<Expression>,
        negated: bool,
    },
    Not(Box<Expression>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinaryOperator {
    Multiply,
    Divide,
    Add,
    Subtract,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
}
