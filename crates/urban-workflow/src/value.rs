//! Valeurs résolues à l'exécution : littéraux, chemins `@…`, artefacts.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::{Map, Number, Value as Json};

use crate::document::{event_document, state_document};
use crate::error::{Error, ErrorKind, Result};
use crate::model::{Event, IncomingEvent, RunContext, Workflow};
use crate::moment::Moment;
use crate::text;

/// Valeur manipulée par les règles : du JSON, ou une date de l'horloge ou du
/// contexte.
#[derive(Debug, Clone)]
pub enum Value {
    /// Valeur JSON.
    Json(Json),
    /// Date-heure.
    Moment(Moment),
}

impl Value {
    /// La valeur absente.
    pub const NULL: Self = Self::Json(Json::Null);

    pub(crate) fn number(value: f64) -> Self {
        Self::Json(Number::from_f64(value).map_or(Json::Null, Json::Number))
    }

    /// Forme JSON ; une date devient son texte ISO 8601.
    pub fn into_json(self) -> Json {
        match self {
            Self::Json(json) => json,
            Self::Moment(moment) => Json::String(moment.to_string()),
        }
    }

    /// Vrai pour la valeur absente.
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Json(Json::Null))
    }

    /// Lecture booléenne : `NULL`, `FALSE`, `0` et les valeurs vides sont
    /// fausses.
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Moment(_) => true,
            Self::Json(json) => match json {
                Json::Null => false,
                Json::Bool(value) => *value,
                Json::Number(number) => number.as_f64() != Some(0.0),
                Json::String(text) => !text.is_empty(),
                Json::Array(items) => !items.is_empty(),
                Json::Object(map) => !map.is_empty(),
            },
        }
    }

    /// La date portée par la valeur : une date, ou son texte ISO 8601.
    pub fn as_moment(&self) -> Option<Moment> {
        match self {
            Self::Moment(moment) => Some(*moment),
            Self::Json(Json::String(text)) => Moment::parse(text),
            Self::Json(_) => None,
        }
    }

    /// Paire de dates si l'un des deux côtés en est une. Deux textes restent
    /// des textes.
    fn as_moments(&self, other: &Self) -> Option<(Moment, Moment)> {
        if matches!((self, other), (Self::Json(_), Self::Json(_))) {
            return None;
        }
        self.as_moment().zip(other.as_moment())
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        if let Some((a, b)) = self.as_moments(other) {
            return a == b;
        }
        match (self, other) {
            (Self::Json(a), Self::Json(b)) => json_eq(a, b),
            _ => false,
        }
    }
}

impl PartialOrd for Value {
    /// `None` quand l'ordre n'a pas de sens (types différents, `NULL`…).
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if let Some((a, b)) = self.as_moments(other) {
            return a.partial_cmp(&b);
        }
        match (self, other) {
            (Self::Json(a), Self::Json(b)) => json_cmp(a, b),
            _ => None,
        }
    }
}

impl From<Json> for Value {
    fn from(value: Json) -> Self {
        Self::Json(value)
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Json(Json::Bool(value))
    }
}

impl From<Moment> for Value {
    fn from(value: Moment) -> Self {
        Self::Moment(value)
    }
}

/// Nombre exact ou approché ; un booléen se lit 0 ou 1.
#[derive(Clone, Copy)]
pub(crate) enum Num {
    Int(i128),
    Float(f64),
}

impl Num {
    pub(crate) fn of(value: &Json) -> Option<Self> {
        match value {
            Json::Bool(value) => Some(Self::Int((*value).into())),
            Json::Number(number) => number
                .as_i64()
                .map(i128::from)
                .or_else(|| number.as_u64().map(i128::from))
                .map(Self::Int)
                .or_else(|| number.as_f64().map(Self::Float)),
            _ => None,
        }
    }

    pub(crate) fn float(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Float(value) => value,
        }
    }

    fn cmp(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            _ => self.float().partial_cmp(&other.float()),
        }
    }
}

fn json_eq(a: &Json, b: &Json) -> bool {
    if let Some((a, b)) = Num::of(a).zip(Num::of(b)) {
        return a.cmp(b) == Some(Ordering::Equal);
    }
    match (a, b) {
        (Json::Null, Json::Null) => true,
        (Json::String(a), Json::String(b)) => a == b,
        (Json::Array(a), Json::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| json_eq(a, b))
        }
        (Json::Object(a), Json::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| json_eq(a, b)))
        }
        _ => false,
    }
}

fn json_cmp(a: &Json, b: &Json) -> Option<Ordering> {
    if let Some((a, b)) = Num::of(a).zip(Num::of(b)) {
        return a.cmp(b);
    }
    match (a, b) {
        (Json::String(a), Json::String(b)) => Some(a.cmp(b)),
        (Json::Array(a), Json::Array(b)) => match a.iter().zip(b).find(|(a, b)| !json_eq(a, b)) {
            Some((a, b)) => json_cmp(a, b),
            None => Some(a.len().cmp(&b.len())),
        },
        _ => None,
    }
}

/// Arguments reçus par une règle ou un script, déjà résolus et convertis au
/// type déclaré.
#[derive(Debug, Clone, Default)]
pub struct Args(IndexMap<String, Value>);

impl Args {
    /// L'argument `name`.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    /// L'argument `name` en JSON (une date n'en est pas : voir [`Args::moment`]).
    pub fn json(&self, name: &str) -> Option<&Json> {
        match self.0.get(name) {
            Some(Value::Json(json)) => Some(json),
            _ => None,
        }
    }

    /// L'argument `name`, si c'est un texte.
    pub fn str(&self, name: &str) -> Option<&str> {
        self.json(name).and_then(Json::as_str)
    }

    /// L'argument `name`, si c'est un entier.
    pub fn i64(&self, name: &str) -> Option<i64> {
        self.json(name).and_then(Json::as_i64)
    }

    /// L'argument `name`, si c'est un nombre.
    pub fn f64(&self, name: &str) -> Option<f64> {
        self.json(name).and_then(Json::as_f64)
    }

    /// L'argument `name`, si c'est une date ou un texte ISO 8601.
    pub fn moment(&self, name: &str) -> Option<Moment> {
        self.0.get(name).and_then(Value::as_moment)
    }

    /// Les arguments, dans l'ordre de l'appel.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    /// Les arguments sous forme d'objet JSON.
    pub fn to_json(&self) -> Map<String, Json> {
        self.0
            .iter()
            .map(|(name, value)| (name.clone(), value.clone().into_json()))
            .collect()
    }
}

impl FromIterator<(String, Value)> for Args {
    fn from_iter<T: IntoIterator<Item = (String, Value)>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// `clé=valeur, …` : forme du journal fonctionnel.
impl fmt::Display for Args {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, (name, value)) in self.0.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            write!(f, "{separator}{name}={}", value.clone().into_json())?;
        }
        Ok(())
    }
}

/// Segment d'un chemin : propriété ou index de liste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// `.Nom` ou `['Nom']`.
    Key(String),
    /// `[0]`.
    Index(usize),
}

/// Suite de segments lue dans un document JSON. Un chemin absent donne
/// `NULL` : un champ facultatif absent est un cas métier normal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocumentPath(pub Vec<Segment>);

impl DocumentPath {
    pub(crate) fn lookup(&self, document: Json) -> Json {
        let mut current = &document;
        for segment in &self.0 {
            let next = match segment {
                Segment::Key(key) => current.as_object().and_then(|map| map.get(key)),
                Segment::Index(index) => current.as_array().and_then(|items| items.get(*index)),
            };
            match next {
                Some(value) => current = value,
                None => return Json::Null,
            }
        }
        current.clone()
    }

    /// Écriture du chemin sous la racine `root` : `@root.a[0]['b c']`.
    pub(crate) fn display(&self, root: &str) -> String {
        let mut out = format!("@{root}");
        for segment in &self.0 {
            match segment {
                Segment::Index(index) => out.push_str(&format!("[{index}]")),
                Segment::Key(key) if is_identifier(key) => {
                    out.push('.');
                    out.push_str(key);
                }
                Segment::Key(key) => out.push_str(&format!("['{}']", key.replace('\'', "''"))),
            }
        }
        out
    }
}

pub(crate) fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '#'))
}

/// Référence `@a.b.c` vers une donnée du contexte : `@Workflow.Uuid`,
/// `@Event.ToState`, `@MaDonnee`…
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRef(Vec<String>);

enum Node<'a> {
    Context(&'a RunContext),
    Workflow(&'a Workflow),
    Incoming(&'a IncomingEvent),
    Event(&'a Event),
    Value(Value),
}

impl ContextRef {
    /// Lit un chemin, avec ou sans son `@`.
    pub fn parse(text: &str) -> Self {
        let path = text.strip_prefix('@').unwrap_or(text);
        Self(path.split('.').map(str::to_owned).collect())
    }

    /// Lit la donnée désignée.
    pub fn resolve(&self, ctx: &RunContext) -> Result<Value> {
        let mut node = Node::Context(ctx);
        for segment in &self.0 {
            node = node.child(segment).ok_or_else(|| {
                Error::new(
                    ErrorKind::ResolutionArgument,
                    format!("missing key {segment} in path {}", self.0.join(".")),
                )
            })?;
        }
        match node {
            Node::Value(value) => Ok(value),
            _ => Err(Error::new(
                ErrorKind::ResolutionArgument,
                format!("path {} does not designate a value", self.0.join(".")),
            )),
        }
    }
}

impl<'a> Node<'a> {
    /// Propriété du modèle d'abord (nom `CamelCase` ou `snake_case`), puis
    /// données métier de l'objet.
    fn child(self, segment: &str) -> Option<Self> {
        let name = snake_case(segment);
        let name = name.as_str();
        let text = |text: &str| Node::Value(Json::from(text).into());
        let uuid = |uuid: &uuid::Uuid| Node::Value(Json::from(uuid.to_string()).into());
        let date = |date: Option<Moment>| Node::Value(date.map_or(Value::NULL, Value::Moment));
        let datas = |datas: &Map<String, Json>| Node::Value(Json::from(datas.clone()).into());

        let (found, extended) = match self {
            Self::Context(ctx) => (
                match name {
                    "workflow" => Some(Node::Workflow(&ctx.workflow)),
                    "incoming_event" => Some(Node::Incoming(&ctx.incoming_event)),
                    "event" => Some(Node::Event(&ctx.event)),
                    "extended_datas" => Some(datas(&ctx.extended_datas)),
                    _ => None,
                },
                &ctx.extended_datas,
            ),
            Self::Workflow(workflow) => (
                match name {
                    "workflow_name" => Some(text(&workflow.workflow_name)),
                    "version" => Some(Node::Value(Json::from(workflow.version).into())),
                    "uuid" => Some(uuid(&workflow.uuid)),
                    "external_id" => Some(text(&workflow.external_id)),
                    "concurrency" => Some(Node::Value(Json::from(workflow.concurrency).into())),
                    "creation_date" => Some(date(workflow.creation_date)),
                    "last_update_date" => Some(date(workflow.last_update_date)),
                    "recursive" => Some(Node::Value(workflow.recursive.into())),
                    "current_state" => Some(text(workflow.current_state())),
                    "last_event" => Some(
                        workflow
                            .last_event()
                            .map_or(Node::Value(Value::NULL), Node::Event),
                    ),
                    "extended_datas" => Some(datas(&workflow.extended_datas)),
                    _ => None,
                },
                &workflow.extended_datas,
            ),
            Self::Incoming(event) => (
                match name {
                    "name" => Some(text(&event.name)),
                    "uuid" => Some(uuid(&event.uuid)),
                    "external_id" => Some(text(&event.external_id)),
                    "creation_date" => Some(date(event.creation_date)),
                    "event_date" => Some(date(event.event_date)),
                    "integration_date" => Some(date(event.integration_date)),
                    "dedup_key" => Some(text(&event.dedup_key)),
                    "extended_datas" => Some(datas(&event.extended_datas)),
                    _ => None,
                },
                &event.extended_datas,
            ),
            Self::Event(event) => (
                match name {
                    "name" => Some(text(&event.name)),
                    "uuid" => Some(uuid(&event.uuid)),
                    "creation_date" => Some(date(event.creation_date)),
                    "event_date" => Some(date(event.event_date)),
                    "integration_date" => Some(date(event.integration_date)),
                    "from_state" => Some(text(&event.from_state)),
                    "to_state" => Some(text(&event.to_state)),
                    "dedup_hash" => Some(text(&event.dedup_hash)),
                    "extended_datas" => Some(datas(&event.extended_datas)),
                    _ => None,
                },
                &event.extended_datas,
            ),
            Self::Value(Value::Json(Json::Object(mut map))) => {
                return map.shift_remove(segment).map(|v| Node::Value(v.into()));
            }
            Self::Value(_) => return None,
        };
        found.or_else(|| {
            extended
                .get(segment)
                .map(|value| Node::Value(value.clone().into()))
        })
    }
}

fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, c) in name.chars().enumerate() {
        if index > 0 && c.is_ascii_uppercase() {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// Producteur d'un artefact : exécute son script et valide le JSON obtenu.
pub(crate) type Producer = Arc<dyn Fn(&RunContext) -> Result<Json> + Send + Sync>;

/// Valeur calculée par l'application au moment de construire le message.
pub type Computed = Arc<dyn Fn(&RunContext) -> Result<Value> + Send + Sync>;

/// Valeur d'argument, résolue au moment de l'exécution.
#[derive(Clone)]
#[non_exhaustive]
pub enum ArgumentValue {
    /// Littéral.
    Literal(Json),
    /// `@Workflow.X`, `@Event.X`…
    Context(ContextRef),
    /// `@IncomingEvent.…` : le document de l'événement entrant, celui que
    /// valident les schémas.
    Event(DocumentPath),
    /// `@state.…` : l'instance la plus récente de l'état du bloc où le
    /// chemin est écrit.
    State {
        /// Chemin dans l'instance.
        path: DocumentPath,
        /// Nom de l'état du bloc.
        state: String,
    },
    /// `@artifact.Nom.…` : l'artefact, produit à la résolution.
    Artifact(ArtifactPath),
    /// Valeur fournie par l'application.
    Computed(Computed),
}

/// Chemin dans un artefact.
#[derive(Clone)]
pub struct ArtifactPath {
    pub(crate) path: DocumentPath,
    pub(crate) name: String,
    pub(crate) producer: Producer,
}

impl ArgumentValue {
    /// Résout la valeur contre le contexte.
    pub fn resolve(&self, ctx: &RunContext) -> Result<Value> {
        Ok(match self {
            Self::Literal(value) => value.clone().into(),
            Self::Context(reference) => reference.resolve(ctx)?,
            Self::Event(path) => path
                .lookup(event_document(&ctx.incoming_event).into())
                .into(),
            Self::State { path, state } => path.lookup(state_document(ctx, state).into()).into(),
            Self::Artifact(artifact) => {
                // Le premier segment est le nom de l'artefact.
                let produced = (artifact.producer)(ctx)?;
                DocumentPath(artifact.path.0[1..].to_vec())
                    .lookup(produced)
                    .into()
            }
            Self::Computed(function) => function(ctx)?,
        })
    }
}

impl fmt::Debug for ArgumentValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literal(value) => f.write_str(&text::repr_json(value)),
            Self::Context(reference) => write!(f, "@{}", reference.0.join(".")),
            Self::Event(path) => f.write_str(&path.display("IncomingEvent")),
            Self::State { path, state } => write!(f, "{} ({state})", path.display("state")),
            Self::Artifact(artifact) => {
                write!(
                    f,
                    "{} ({})",
                    artifact.path.display("artifact"),
                    artifact.name
                )
            }
            Self::Computed(_) => f.write_str("<computed>"),
        }
    }
}

impl From<Json> for ArgumentValue {
    /// Un texte commençant par `@` devient une référence au contexte.
    fn from(value: Json) -> Self {
        match value.as_str() {
            Some(text) if text.starts_with('@') => Self::Context(ContextRef::parse(text)),
            _ => Self::Literal(value),
        }
    }
}
