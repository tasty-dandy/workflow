//! Registre des règles métier écrites en Rust.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::error::{BoxError, Error, ErrorKind, Result};
use crate::model::RunContext;
use crate::text;
use crate::value::Args;

/// Paramètres acceptés par une règle ou un script, contrôlés à chaque appel
/// au chargement du workflow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature {
    required: Vec<String>,
    optional: Vec<String>,
    open: bool,
}

impl Signature {
    /// Paramètres obligatoires.
    pub fn new<S: Into<String>>(required: impl IntoIterator<Item = S>) -> Self {
        Self {
            required: required.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Ajoute un paramètre facultatif.
    #[must_use]
    pub fn optional(mut self, name: impl Into<String>) -> Self {
        self.optional.push(name.into());
        self
    }

    /// Accepte n'importe quel paramètre supplémentaire.
    #[must_use]
    pub fn open(mut self) -> Self {
        self.open = true;
        self
    }

    /// Les paramètres nommés, obligatoires d'abord.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.required
            .iter()
            .chain(&self.optional)
            .map(String::as_str)
    }

    /// Contrôle l'appel `owner(argument=…)` ; `owner` sert aux messages.
    pub(crate) fn check(&self, owner: &str, provided: &[&str]) -> Result<()> {
        let mut seen = HashSet::new();
        let duplicated: HashSet<_> = provided
            .iter()
            .filter(|name| !seen.insert(**name))
            .collect();
        if !duplicated.is_empty() {
            return Err(Error::new(
                ErrorKind::DuplicatedName,
                format!(
                    "duplicated argument(s) {} in call to {owner}",
                    text::sorted_names(duplicated)
                ),
            ));
        }
        let unknown: Vec<_> = provided
            .iter()
            .filter(|name| !self.names().any(|known| known == **name))
            .collect();
        if !self.open && !unknown.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidArgumentName,
                format!(
                    "unknown argument(s) {} in call to {owner}; expected: {}",
                    text::names(unknown),
                    text::sorted_names(self.names())
                ),
            ));
        }
        let missing: Vec<_> = self
            .required
            .iter()
            .filter(|name| !seen.contains(name.as_str()))
            .collect();
        if !missing.is_empty() {
            return Err(Error::new(
                ErrorKind::MissingArgumentName,
                format!(
                    "missing argument(s) {} in call to {owner}",
                    text::names(missing)
                ),
            ));
        }
        Ok(())
    }
}

impl From<()> for Signature {
    fn from((): ()) -> Self {
        Self::default()
    }
}

impl<S: Into<String>, const N: usize> From<[S; N]> for Signature {
    fn from(required: [S; N]) -> Self {
        Self::new(required)
    }
}

impl From<Vec<String>> for Signature {
    fn from(required: Vec<String>) -> Self {
        Self::new(required)
    }
}

/// Ce que peut retourner une règle : un booléen, ou un `Result` si elle peut
/// échouer. Un échec interrompt le traitement de l'événement.
pub trait RuleOutput {
    /// Convertit le résultat de la règle.
    fn into_result(self) -> Result<bool, BoxError>;
}

impl RuleOutput for bool {
    fn into_result(self) -> Result<bool, BoxError> {
        Ok(self)
    }
}

impl<E: Into<BoxError>> RuleOutput for Result<bool, E> {
    fn into_result(self) -> Result<bool, BoxError> {
        self.map_err(Into::into)
    }
}

pub(crate) type RuleFunction =
    Arc<dyn Fn(&RunContext, &Args) -> Result<bool, BoxError> + Send + Sync>;

/// Règles métier écrites en Rust, enregistrées par nom.
///
/// ```
/// use urban_workflow::RuleRegistry;
///
/// let rules = RuleRegistry::new()
///     .with("IsMajor", ["age"], |_, args| args.i64("age") >= Some(18))?;
/// assert!(rules.contains("IsMajor"));
/// # Ok::<(), urban_workflow::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct RuleRegistry(IndexMap<String, (Signature, RuleFunction)>);

impl RuleRegistry {
    /// Un registre vide.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enregistre une règle ; refuse un nom déjà pris.
    pub fn add<R: RuleOutput>(
        &mut self,
        name: impl Into<String>,
        signature: impl Into<Signature>,
        rule: impl Fn(&RunContext, &Args) -> R + Send + Sync + 'static,
    ) -> Result<()> {
        let name = name.into();
        if self.contains(&name) {
            return Err(Error::new(
                ErrorKind::DuplicatedName,
                format!("rule name {} is already registered", text::repr(&name)),
            ));
        }
        let function: RuleFunction = Arc::new(move |ctx, args| rule(ctx, args).into_result());
        self.0.insert(name, (signature.into(), function));
        Ok(())
    }

    /// Comme [`RuleRegistry::add`], en chaîne.
    pub fn with<R: RuleOutput>(
        mut self,
        name: impl Into<String>,
        signature: impl Into<Signature>,
        rule: impl Fn(&RunContext, &Args) -> R + Send + Sync + 'static,
    ) -> Result<Self> {
        self.add(name, signature, rule)?;
        Ok(self)
    }

    /// Vrai si la règle est enregistrée.
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Les noms enregistrés.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&(Signature, RuleFunction)> {
        self.0.get(name)
    }
}

impl fmt::Debug for RuleRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}
