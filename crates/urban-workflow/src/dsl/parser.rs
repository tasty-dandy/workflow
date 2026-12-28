//! Analyse syntaxique, écrite à la main d'après `grammar/WorkflowParser.g4`.
//!
//! Une erreur n'arrête pas l'analyse : elle reprend à la déclaration
//! suivante, pour signaler plusieurs fautes d'un coup.

use super::ast::*;
use super::error::SyntaxError;
use super::lexer::{Kind, Lexed, Token, lex, unquote};
use crate::config::Span;
use crate::script::ParamType;
use crate::value::Segment;

/// Une erreur est déjà consignée : remonter jusqu'au point de reprise.
struct Failed;

type Parse<T> = Result<T, Failed>;

struct Parser<'a> {
    source: &'a str,
    filename: &'a str,
    tokens: Vec<Token<'a>>,
    at: usize,
    errors: Vec<SyntaxError>,
}

/// Profondeur maximale d'imbrication (parenthèses, `NOT`), pour refuser
/// proprement un script qui épuiserait la pile.
const MAX_DEPTH: usize = 200;

/// Analyse un script complet ou un fragment.
pub(crate) fn parse_script(source: &str, filename: &str) -> Result<Script, Vec<SyntaxError>> {
    let mut parser = Parser::new(source, filename);
    let script = parser.script();
    parser.finish(script)
}

/// Analyse un script du langage `expression`.
pub(crate) fn parse_expression(
    source: &str,
    filename: &str,
) -> Result<Expression, Vec<SyntaxError>> {
    let mut parser = Parser::new(source, filename);
    let expression = parser.expression(0, 0).and_then(|expression| {
        parser.eat(Kind::Semicolon);
        parser.expect(Kind::Eof)?;
        Ok(expression)
    });
    parser.finish(expression)
}

/// Lit un chemin `@…` seul.
pub(crate) fn parse_path(raw: &str) -> Result<PathNode, Vec<SyntaxError>> {
    let mut parser = Parser::new(raw, "");
    let path = parser.path().and_then(|path| {
        parser.expect(Kind::Eof)?;
        Ok(path)
    });
    parser.finish(path)
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, filename: &'a str) -> Self {
        let Lexed { tokens, errors } = lex(source, filename);
        Self {
            source,
            filename,
            tokens,
            at: 0,
            errors,
        }
    }

    fn finish<T>(mut self, parsed: Parse<T>) -> Result<T, Vec<SyntaxError>> {
        match parsed {
            Ok(parsed) if self.errors.is_empty() => Ok(parsed),
            _ => {
                self.errors.sort_by_key(|error| error.index);
                Err(self.errors)
            }
        }
    }

    // ----- mots -----

    fn token(&self) -> Token<'a> {
        self.peek(0)
    }

    fn peek(&self, ahead: usize) -> Token<'a> {
        // La liste se termine toujours par Eof.
        self.tokens[(self.at + ahead).min(self.tokens.len() - 1)]
    }

    fn is(&self, kind: Kind) -> bool {
        self.token().kind == kind
    }

    fn position(&self) -> Position {
        self.token().position
    }

    fn advance(&mut self) -> Token<'a> {
        let token = self.token();
        if token.kind != Kind::Eof {
            self.at += 1;
        }
        token
    }

    fn eat(&mut self, kind: Kind) -> bool {
        let found = self.is(kind);
        if found {
            self.advance();
        }
        found
    }

    fn error(&mut self, message: String) {
        let token = self.token();
        self.errors.push(SyntaxError {
            message,
            filename: self.filename.into(),
            line: token.position.line,
            column: token.position.column,
            index: token.index,
            text: token.text.into(),
        });
    }

    fn unexpected<T>(&mut self, expected: &[Kind]) -> Parse<T> {
        let names: Vec<_> = expected.iter().map(|kind| kind.display()).collect();
        let expected = match names.as_slice() {
            [only] => (*only).to_owned(),
            _ => format!("{{{}}}", names.join(", ")),
        };
        let found = self.token().text;
        self.error(format!("mismatched input '{found}' expecting {expected}"));
        Err(Failed)
    }

    fn expect(&mut self, kind: Kind) -> Parse<Token<'a>> {
        if self.is(kind) {
            return Ok(self.advance());
        }
        self.unexpected(&[kind])
    }

    fn key(&mut self) -> Parse<String> {
        Ok(self.expect(Kind::Ident)?.text.to_owned())
    }

    fn key_at(&mut self) -> Parse<At<String>> {
        let position = self.position();
        Ok(At {
            node: self.key()?,
            position,
        })
    }

    fn text(&mut self) -> Parse<String> {
        Ok(unquote(self.expect(Kind::Text)?.text))
    }

    fn optional_text(&mut self) -> Parse<String> {
        if self.is(Kind::Text) {
            self.text()
        } else {
            Ok(String::new())
        }
    }

    fn number<T: std::str::FromStr>(&mut self) -> Parse<T> {
        if self.is(Kind::Number) {
            if let Ok(value) = self.token().text.parse() {
                self.advance();
                return Ok(value);
            }
            self.error(format!("number out of range: {}", self.token().text));
            return Err(Failed);
        }
        self.unexpected(&[Kind::Number])
    }

    /// Texte source des mots lus depuis le mot numéro `from`.
    fn source_since(&self, from: usize) -> Source {
        let first = self.tokens[from];
        let last = self.tokens[self.at.saturating_sub(1).max(from)];
        Source {
            text: self.source[first.offset..last.offset + last.text.len()].to_owned(),
            span: Span {
                start_line: first.position.line,
                start_column: first.position.column,
                start_index: first.index,
                stop_line: last.position.line,
                stop_column: last.position.column,
                stop_index: last.index + last.text.chars().count() - 1,
            },
        }
    }

    // ----- script -----

    fn script(&mut self) -> Parse<Script> {
        let mut script = Script {
            is_fragment: self.eat(Kind::Fragment),
            includes: Vec::new(),
            name: String::new(),
            version: None,
            concurrency: None,
            description: None,
            filters: Vec::new(),
            declarations: Vec::new(),
            initializers: None,
            states: Vec::new(),
        };
        if self.header(&mut script).is_err() {
            self.resynchronize();
        }
        self.body(&mut script)?;
        Ok(script)
    }

    fn header(&mut self, script: &mut Script) -> Parse<()> {
        if !script.is_fragment {
            while self.eat(Kind::Include) {
                script.includes.push(self.text()?);
            }
        }
        if !self.is(Kind::Name) && !script.is_fragment && script.includes.is_empty() {
            return self.unexpected(&[Kind::Fragment, Kind::Include, Kind::Name]);
        }
        self.expect(Kind::Name)?;
        script.name = self.key()?;
        if !script.is_fragment {
            if self.eat(Kind::Version) {
                script.version = Some(self.number()?);
            }
            if self.eat(Kind::Concurency) {
                script.concurrency = Some(self.number()?);
            }
        }
        if self.eat(Kind::Description) {
            script.description = Some(self.text()?);
        }
        if !script.is_fragment && self.eat(Kind::Matching) {
            script.filters = self.matchings()?;
        }
        Ok(())
    }

    /// Déclarations, puis `INITIALIZE`, puis états : l'ordre est imposé.
    fn body(&mut self, script: &mut Script) -> Parse<()> {
        while !self.is(Kind::Eof) {
            let position = self.position();
            let is_state = self.is(Kind::Define) && self.peek(1).kind == Kind::State;
            let result = if self.is(Kind::Define) && !is_state {
                if script.initializers.is_some() || !script.states.is_empty() {
                    self.advance();
                    self.unexpected(&[Kind::State])
                } else {
                    self.declaration().map(|node| {
                        script.declarations.push(At { node, position });
                    })
                }
            } else if is_state && !script.is_fragment {
                self.advance();
                self.state()
                    .map(|node| script.states.push(At { node, position }))
            } else if self.is(Kind::Initialize)
                && !script.is_fragment
                && script.initializers.is_none()
                && script.states.is_empty()
            {
                // Pas de « ; » après INITIALIZE WORKFLOW.
                match self.initializing() {
                    Ok(node) => script.initializers = Some(At { node, position }),
                    Err(Failed) => self.resynchronize(),
                }
                continue;
            } else if is_state {
                self.advance();
                self.unexpected(&DECLARATIONS)
            } else if script.is_fragment && script.declarations.is_empty() {
                self.unexpected(&[Kind::Define])
            } else {
                self.unexpected(&[Kind::Eof])
            };
            match result.and_then(|()| self.semicolon()) {
                Ok(()) => {}
                Err(Failed) => self.resynchronize(),
            }
        }
        if script.is_fragment && script.declarations.is_empty() && self.errors.is_empty() {
            return self.unexpected(&[Kind::Define]);
        }
        Ok(())
    }

    /// Un « ; » oublié devant la construction suivante est signalé sans
    /// perdre cette construction.
    fn semicolon(&mut self) -> Parse<()> {
        if self.eat(Kind::Semicolon) {
            return Ok(());
        }
        if matches!(
            self.token().kind,
            Kind::Define | Kind::Initialize | Kind::Eof
        ) {
            let found = self.token().text;
            self.error(format!("missing ';' at '{found}'"));
            return Ok(());
        }
        self.unexpected(&[Kind::Semicolon])
    }

    /// Avance jusqu'à la construction suivante.
    fn resynchronize(&mut self) {
        loop {
            match self.token().kind {
                Kind::Eof | Kind::Define | Kind::Initialize => return,
                Kind::Semicolon => {
                    self.advance();
                    return;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    // ----- déclarations -----

    fn declaration(&mut self) -> Parse<Declaration> {
        self.expect(Kind::Define)?;
        let position = self.position();
        match self.token().kind {
            Kind::Event => {
                self.advance();
                let name = self.key()?;
                let label = self.optional_text()?;
                let schema = self.reference(Kind::As)?;
                let mut unique = Vec::new();
                if self.eat(Kind::Unique) {
                    self.expect(Kind::LeftParen)?;
                    unique.push(self.key_at()?);
                    while self.eat(Kind::Comma) {
                        unique.push(self.key_at()?);
                    }
                    self.expect(Kind::RightParen)?;
                }
                Ok(Declaration::Event(EventDeclaration {
                    position,
                    name,
                    label,
                    schema,
                    unique,
                }))
            }
            Kind::Rule => Ok(Declaration::Rule(self.function(position)?)),
            Kind::Action => Ok(Declaration::Action(self.function(position)?)),
            Kind::Artifact => {
                self.advance();
                let name = self.key()?;
                let label = self.optional_text()?;
                let schema = self.reference(Kind::As)?;
                let Some(script) = self.reference(Kind::Using)? else {
                    return self.unexpected(&[Kind::Using]);
                };
                Ok(Declaration::Artifact(ArtifactDeclaration {
                    name,
                    label,
                    schema,
                    script,
                }))
            }
            Kind::Const => {
                self.advance();
                let name = self.key()?;
                let from = self.at;
                let value = match self.token().kind {
                    Kind::Text => ConstValue::Text(self.text()?),
                    Kind::Ident => ConstValue::Text(self.key()?),
                    Kind::Number if unit(self.peek(1).kind).is_some() => {
                        ConstValue::Number(i64::try_from(self.delay()?).unwrap_or(i64::MAX))
                    }
                    Kind::Number => ConstValue::Number(self.number()?),
                    _ => return self.unexpected(&[Kind::Text, Kind::Number, Kind::Ident]),
                };
                let source = self.source_since(from);
                Ok(Declaration::Const(ConstDeclaration {
                    name,
                    value,
                    source,
                    label: self.optional_text()?,
                }))
            }
            _ => self.unexpected(&DECLARATIONS),
        }
    }

    fn function(&mut self, position: Position) -> Parse<FunctionDeclaration> {
        self.advance();
        let name = self.key()?;
        self.expect(Kind::LeftParen)?;
        let mut parameters = Vec::new();
        if !self.is(Kind::RightParen) {
            loop {
                let position = self.position();
                let kind = match self.token().kind {
                    Kind::TextType => ParamType::Text,
                    Kind::Integer => ParamType::Integer,
                    Kind::Decimal => ParamType::Decimal,
                    _ => {
                        return self.unexpected(&[Kind::Decimal, Kind::Integer, Kind::TextType]);
                    }
                };
                self.advance();
                let node = (kind, self.key()?);
                parameters.push(At { node, position });
                if !self.eat(Kind::Comma) {
                    break;
                }
            }
        }
        self.expect(Kind::RightParen)?;
        Ok(FunctionDeclaration {
            position,
            name,
            parameters,
            label: self.optional_text()?,
            script: self.reference(Kind::As)?,
        })
    }

    /// `AS @nom` ou `USING @nom` ; le `@` est facultatif.
    fn reference(&mut self, keyword: Kind) -> Parse<Option<At<String>>> {
        if !self.eat(keyword) {
            return Ok(None);
        }
        let position = self.position();
        if !self.eat(Kind::At) && !self.is(Kind::Ident) {
            return self.unexpected(&[Kind::At, Kind::Ident]);
        }
        let node = self.composite_key()?;
        Ok(Some(At { node, position }))
    }

    fn composite_key(&mut self) -> Parse<String> {
        let mut name = self.key()?;
        while self.eat(Kind::Dot) {
            name.push('.');
            name.push_str(&self.key()?);
        }
        Ok(name)
    }

    /// Un délai, en minutes.
    fn delay(&mut self) -> Parse<u64> {
        let number: u64 = self.number()?;
        let Some(factor) = unit(self.token().kind) else {
            return self.unexpected(&[Kind::Day, Kind::Hour, Kind::Minute]);
        };
        self.advance();
        Ok(number.saturating_mul(factor))
    }

    /// `(clé = 'valeur' …)`.
    fn matchings(&mut self) -> Parse<Vec<(String, String)>> {
        self.expect(Kind::LeftParen)?;
        let mut items = Vec::new();
        loop {
            let key = self.key()?;
            self.expect(Kind::Equal)?;
            items.push((key, self.text()?));
            if self.eat(Kind::RightParen) {
                return Ok(items);
            }
            if !self.is(Kind::Ident) {
                return self.unexpected(&[Kind::RightParen, Kind::Ident]);
            }
        }
    }

    // ----- initialisation et états -----

    fn initializing(&mut self) -> Parse<Vec<Initializer>> {
        self.expect(Kind::Initialize)?;
        self.expect(Kind::Workflow)?;
        let mut items = Vec::new();
        loop {
            self.expect(Kind::On)?;
            self.expect(Kind::Event)?;
            items.push(Initializer {
                event: self.key()?,
                guard: self.guard()?,
                recursive: self.eat(Kind::Recursive),
                target: {
                    self.expect(Kind::Switch)?;
                    self.key_at()?
                },
            });
            if !self.is(Kind::On) {
                return Ok(items);
            }
        }
    }

    fn state(&mut self) -> Parse<State> {
        let position = self.position();
        self.expect(Kind::State)?;
        let name = self.key()?;
        let label = self.optional_text()?;
        let schema = self.reference(Kind::As)?;
        let mut state = State {
            position,
            name,
            label,
            schema,
            actions: Vec::new(),
            handlers: Vec::new(),
        };
        while self.is(Kind::On) && self.peek(1).kind != Kind::Event {
            self.advance();
            let on_enter = self.eat(Kind::Enter);
            let on_exit = if on_enter {
                self.eat(Kind::And) && self.expect(Kind::Exit).map(|_| true)?
            } else if self.eat(Kind::Exit) {
                true
            } else {
                return self.unexpected(&[Kind::Event, Kind::Enter, Kind::Exit]);
            };
            self.expect(Kind::State)?;
            state.actions.push(StateAction {
                on_enter,
                on_exit,
                block: self.block()?,
            });
        }
        while self.is(Kind::On) || self.is(Kind::Expire) {
            let position = self.position();
            let node = self.handler()?;
            state.handlers.push(At { node, position });
        }
        Ok(state)
    }

    fn handler(&mut self) -> Parse<Handler> {
        let trigger = if self.eat(Kind::Expire) {
            self.expect(Kind::After)?;
            let from = self.at;
            Trigger::Expire {
                minutes: self.delay()?,
                source: self.source_since(from),
            }
        } else {
            self.expect(Kind::On)?;
            self.expect(Kind::Event)?;
            Trigger::Event(self.key()?)
        };
        let mut branches = vec![self.branch()?];
        while self.starts_block() || self.is(Kind::Switch) {
            branches.push(self.branch()?);
        }
        Ok(Handler { trigger, branches })
    }

    /// Une branche prend tous les blocs jusqu'au `SWITCH` qui la clôt. Le
    /// premier `WHEN` est celui de la branche, les suivants ceux des blocs.
    fn branch(&mut self) -> Parse<Branch> {
        let guard = self.guard()?;
        let mut blocks = Vec::new();
        while self.starts_block() {
            blocks.push(self.block()?);
        }
        let target = if self.eat(Kind::Switch) {
            Some(self.key_at()?)
        } else if blocks.is_empty() {
            return self.unexpected(&[Kind::Execute, Kind::Store, Kind::Switch, Kind::Ident]);
        } else {
            None
        };
        Ok(Branch {
            guard,
            blocks,
            target,
        })
    }

    fn starts_block(&self) -> bool {
        self.is(Kind::When) || self.is(Kind::Waiting) || self.starts_step()
    }

    fn starts_step(&self) -> bool {
        matches!(self.token().kind, Kind::Execute | Kind::Store | Kind::Ident)
    }

    fn block(&mut self) -> Parse<Block> {
        let from = self.at;
        let guard = self.guard()?;
        let mut delay = 0;
        if self.eat(Kind::Waiting) {
            delay = self.delay()?;
            self.expect(Kind::Before)?;
        }
        let mut steps = vec![self.step()?];
        while self.starts_step() {
            steps.push(self.step()?);
        }
        Ok(Block {
            guard,
            delay,
            steps,
            source: self.source_since(from),
        })
    }

    fn step(&mut self) -> Parse<Step> {
        if self.eat(Kind::Store) {
            let mut items = self.matchings()?;
            while self.is(Kind::LeftParen) {
                items.extend(self.matchings()?);
            }
            return Ok(Step::Store(items));
        }
        let kind = if self.eat(Kind::Execute) {
            None
        } else if self.is(Kind::Ident) {
            Some(self.key()?)
        } else {
            return self.unexpected(&[Kind::Execute, Kind::Store, Kind::Ident]);
        };
        let mut calls = vec![self.call()?];
        while self.is(Kind::Ident) && self.peek(1).kind == Kind::LeftParen {
            calls.push(self.call()?);
        }
        Ok(Step::Execute { kind, calls })
    }

    // ----- appels et conditions -----

    fn call(&mut self) -> Parse<At<Call>> {
        let position = self.position();
        let name = self.key()?;
        self.expect(Kind::LeftParen)?;
        let mut arguments = Vec::new();
        if !self.is(Kind::RightParen) {
            loop {
                arguments.push(self.argument()?);
                if !self.eat(Kind::Comma) {
                    break;
                }
            }
        }
        self.expect(Kind::RightParen)?;
        let node = Call { name, arguments };
        Ok(At { node, position })
    }

    fn argument(&mut self) -> Parse<At<Argument>> {
        let position = self.position();
        let name = self.key()?;
        self.expect(Kind::Equal)?;
        let (value, raw) = match self.token().kind {
            Kind::Text => {
                let raw = self.token().text.to_owned();
                (ArgumentNode::Text(self.text()?), raw)
            }
            Kind::At => {
                let path = self.path()?;
                let raw = path.raw.clone();
                (ArgumentNode::Path(path), raw)
            }
            Kind::Ident => {
                let name = self.composite_key()?;
                (ArgumentNode::Name(name.clone()), name)
            }
            _ => return self.unexpected(&[Kind::Text, Kind::At, Kind::Ident]),
        };
        let node = Argument { name, value, raw };
        Ok(At { node, position })
    }

    fn path(&mut self) -> Parse<PathNode> {
        let from = self.at;
        self.expect(Kind::At)?;
        let mut path = PathNode {
            root: self.key()?,
            segments: Vec::new(),
            brackets: false,
            raw: String::new(),
        };
        loop {
            if self.eat(Kind::Dot) {
                path.segments.push(Segment::Key(self.key()?));
            } else if self.eat(Kind::LeftBracket) {
                path.brackets = true;
                path.segments.push(match self.token().kind {
                    Kind::Number => Segment::Index(self.number()?),
                    Kind::Text => Segment::Key(self.text()?),
                    _ => return self.unexpected(&[Kind::Text, Kind::Number]),
                });
                self.expect(Kind::RightBracket)?;
            } else {
                break;
            }
        }
        path.raw = self.tokens[from..self.at].iter().map(|t| t.text).collect();
        Ok(path)
    }

    fn guard(&mut self) -> Parse<Option<Guarded>> {
        if !self.eat(Kind::When) {
            return Ok(None);
        }
        let from = self.at;
        let condition = self.condition_or(0)?;
        Ok(Some(Guarded {
            condition,
            source: self.source_since(from),
        }))
    }

    fn deeper(&mut self, depth: usize) -> Parse<usize> {
        if depth >= MAX_DEPTH {
            self.error("expression nested too deeply".into());
            return Err(Failed);
        }
        Ok(depth + 1)
    }

    fn condition_or(&mut self, depth: usize) -> Parse<ConditionNode> {
        let mut left = self.condition_and(depth)?;
        while self.eat(Kind::Or) {
            let right = self.condition_and(depth)?;
            left = ConditionNode::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn condition_and(&mut self, depth: usize) -> Parse<ConditionNode> {
        let mut left = self.condition(depth)?;
        while self.eat(Kind::And) {
            let right = self.condition(depth)?;
            left = ConditionNode::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn condition(&mut self, depth: usize) -> Parse<ConditionNode> {
        match self.token().kind {
            Kind::Not => {
                let depth = self.deeper(depth)?;
                self.advance();
                Ok(ConditionNode::Not(Box::new(self.condition(depth)?)))
            }
            Kind::LeftParen => {
                let depth = self.deeper(depth)?;
                self.advance();
                let inner = self.condition_or(depth)?;
                self.expect(Kind::RightParen)?;
                Ok(ConditionNode::Group(Box::new(inner)))
            }
            Kind::Ident => Ok(ConditionNode::Call(self.call()?)),
            _ => self.unexpected(&[Kind::Not, Kind::LeftParen, Kind::Ident]),
        }
    }

    // ----- expressions des scripts -----

    /// Priorités, de la plus forte à la plus faible : moins unaire (10),
    /// `* /` (9), `+ -` (8), comparaisons (7), `IN` (6), `IS NULL` (5),
    /// `NOT` (4), `AND` (3), `OR` (2).
    fn expression(&mut self, minimum: u8, depth: usize) -> Parse<Expression> {
        let depth = self.deeper(depth)?;
        let mut left = if self.eat(Kind::Minus) {
            Expression::Negate(Box::new(self.expression(10, depth)?))
        } else if self.eat(Kind::Not) {
            Expression::Not(Box::new(self.expression(4, depth)?))
        } else {
            self.primary(depth)?
        };
        loop {
            let kind = self.token().kind;
            if let Some((priority, operator)) = binary(kind) {
                if priority < minimum {
                    return Ok(left);
                }
                self.advance();
                let right = self.expression(priority + 1, depth)?;
                left = Expression::Binary(operator, Box::new(left), Box::new(right));
                continue;
            }
            let negated = kind == Kind::Not && self.peek(1).kind == Kind::In;
            if (kind == Kind::In || negated) && minimum <= 6 {
                if negated {
                    self.advance();
                }
                self.advance();
                self.expect(Kind::LeftParen)?;
                left = Expression::In {
                    subject: Box::new(left),
                    choices: self.expressions(depth)?,
                    negated,
                };
            } else if kind == Kind::Is && minimum <= 5 {
                self.advance();
                let negated = self.eat(Kind::Not);
                self.expect(Kind::Null)?;
                left = Expression::IsNull {
                    subject: Box::new(left),
                    negated,
                };
            } else {
                return Ok(left);
            }
        }
    }

    /// `expression (, expression)* )`.
    fn expressions(&mut self, depth: usize) -> Parse<Vec<Expression>> {
        let mut items = vec![self.expression(0, depth)?];
        while self.eat(Kind::Comma) {
            items.push(self.expression(0, depth)?);
        }
        self.expect(Kind::RightParen)?;
        Ok(items)
    }

    fn primary(&mut self, depth: usize) -> Parse<Expression> {
        let position = self.position();
        Ok(match self.token().kind {
            Kind::Number if self.peek(1).kind == Kind::Dot => {
                let whole = self.advance().text;
                self.advance();
                let decimals = self.expect(Kind::Number)?.text;
                let value: f64 = format!("{whole}.{decimals}").parse().unwrap_or(f64::NAN);
                Expression::Literal(value.into())
            }
            Kind::Number => Expression::Literal(self.number::<i64>()?.into()),
            Kind::Text => Expression::Literal(self.text()?.into()),
            Kind::True | Kind::False => {
                Expression::Literal((self.advance().kind == Kind::True).into())
            }
            Kind::Null => {
                self.advance();
                Expression::Literal(serde_json::Value::Null)
            }
            Kind::At => Expression::Path(At {
                node: self.path()?,
                position,
            }),
            Kind::Ident => {
                let name = self.key()?;
                if !self.eat(Kind::LeftParen) {
                    return Ok(Expression::Name(At {
                        node: name,
                        position,
                    }));
                }
                let arguments = if self.eat(Kind::RightParen) {
                    Vec::new()
                } else {
                    self.expressions(depth)?
                };
                Expression::Call(At {
                    node: (name, arguments),
                    position,
                })
            }
            Kind::LeftParen => {
                self.advance();
                let inner = self.expression(0, depth)?;
                self.expect(Kind::RightParen)?;
                inner
            }
            _ => {
                return self.unexpected(&[
                    Kind::False,
                    Kind::Not,
                    Kind::Null,
                    Kind::True,
                    Kind::Text,
                    Kind::LeftParen,
                    Kind::At,
                    Kind::Minus,
                    Kind::Number,
                    Kind::Ident,
                ]);
            }
        })
    }
}

const DECLARATIONS: [Kind; 5] = [
    Kind::Action,
    Kind::Artifact,
    Kind::Const,
    Kind::Event,
    Kind::Rule,
];

/// Durée d'une unité, en minutes.
fn unit(kind: Kind) -> Option<u64> {
    match kind {
        Kind::Minute => Some(1),
        Kind::Hour => Some(60),
        Kind::Day => Some(60 * 24),
        _ => None,
    }
}

fn binary(kind: Kind) -> Option<(u8, BinaryOperator)> {
    Some(match kind {
        Kind::Star => (9, BinaryOperator::Multiply),
        Kind::Slash => (9, BinaryOperator::Divide),
        Kind::Plus => (8, BinaryOperator::Add),
        Kind::Minus => (8, BinaryOperator::Subtract),
        Kind::Equal => (7, BinaryOperator::Equal),
        Kind::NotEqual => (7, BinaryOperator::NotEqual),
        Kind::Less => (7, BinaryOperator::Less),
        Kind::LessEqual => (7, BinaryOperator::LessEqual),
        Kind::Greater => (7, BinaryOperator::Greater),
        Kind::GreaterEqual => (7, BinaryOperator::GreaterEqual),
        Kind::And => (3, BinaryOperator::And),
        Kind::Or => (2, BinaryOperator::Or),
        _ => return None,
    })
}
