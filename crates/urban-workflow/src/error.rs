//! Erreurs du moteur.

use std::error::Error as StdError;
use std::fmt;

use crate::dsl::SyntaxError;

/// Erreur métier quelconque, levée par une règle, un script ou une sortie.
pub type BoxError = Box<dyn StdError + Send + Sync>;

/// Résultat du moteur.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Nature d'une [`Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Le payload de l'événement entrant n'a pas pu être lu.
    InvalidIncomingEventFormat,
    /// Aucune configuration ne correspond au nom et à la version demandés.
    MissingConfiguration,
    /// Un `SWITCH` désigne un état qui n'est pas défini.
    MissingState,
    /// Le verrou d'un contexte d'exécution n'a pas pu être obtenu.
    LockFailed,
    /// Un chemin `@a.b.c` n'a pas pu être résolu dans le contexte.
    ResolutionArgument,
    /// Une règle, une action ou une fonction est utilisée sans être connue.
    InvalidMethodReference,
    /// Un argument nommé ne correspond pas à la signature déclarée.
    InvalidArgumentName,
    /// Un argument requis par la signature n'a pas été fourni.
    MissingArgumentName,
    /// Un nom (argument, règle, action, état…) est déclaré deux fois.
    DuplicatedName,
    /// Une valeur d'argument n'est pas convertible vers le type déclaré.
    InvalidArgumentValue,
    /// `AS @schema` désigne un schéma non enregistré.
    UnknownSchema,
    /// `AS @script` ou `USING @script` désigne un script non enregistré.
    UnknownScript,
    /// Un artefact n'a pas pu être produit, ou ne respecte pas son schéma.
    Artifact,
    /// Un payload ne respecte pas le schéma déclaré, ou un schéma est invalide.
    Schema,
    /// Le script DSL contient des erreurs de syntaxe.
    Syntax,
    /// Le script n'est pas représentable en modèle de surface.
    Surface,
    /// Une transformation JSLT a échoué, ou une action n'a pas de template.
    Template,
    /// Une règle métier a échoué pendant l'évaluation.
    Rule,
    /// Une sortie (stockage, bus) a échoué.
    Output,
    /// Un fichier n'a pas pu être lu.
    Io,
}

/// Erreur du moteur : une nature, un message lisible et, selon le cas, les
/// violations de schéma ou les erreurs de syntaxe détaillées.
#[derive(Debug)]
pub struct Error(Box<Inner>);

#[derive(Debug)]
struct Inner {
    kind: ErrorKind,
    message: String,
    details: Vec<String>,
    syntax: Vec<SyntaxError>,
    source: Option<BoxError>,
}

impl Error {
    /// Construit une erreur.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self(Box::new(Inner {
            kind,
            message: message.into(),
            details: Vec::new(),
            syntax: Vec::new(),
            source: None,
        }))
    }

    pub(crate) fn syntax(message: String, errors: Vec<SyntaxError>) -> Self {
        let mut error = Self::new(ErrorKind::Syntax, message);
        error.0.syntax = errors;
        error
    }

    /// Joint la liste des violations constatées.
    #[must_use]
    pub fn with_details(mut self, details: Vec<String>) -> Self {
        self.0.details = details;
        self
    }

    /// Joint l'erreur d'origine.
    #[must_use]
    pub fn with_source(mut self, source: impl Into<BoxError>) -> Self {
        self.0.source = Some(source.into());
        self
    }

    /// Complète le message (`… (in rule 'X' called at 12:8)`).
    #[must_use]
    pub(crate) fn suffixed(mut self, suffix: &str) -> Self {
        self.0.message.push_str(suffix);
        self
    }

    /// Nature de l'erreur.
    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// Message lisible. Les erreurs du chargement commencent par leur
    /// position : `fichier:ligne:colonne: …`.
    pub fn message(&self) -> &str {
        &self.0.message
    }

    /// Violations de schéma, le cas échéant.
    pub fn details(&self) -> &[String] {
        &self.0.details
    }

    /// Erreurs de syntaxe positionnées, le cas échéant.
    pub fn syntax_errors(&self) -> &[SyntaxError] {
        &self.0.syntax
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.0.source.as_ref().map(|e| &**e as _)
    }
}
