//! Configuration d'un workflow : ce que construit le DSL et qu'exécute le
//! moteur.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::Value as Json;

use crate::constants;
use crate::error::{Error, ErrorKind, Result};
use crate::model::{IncomingEvent, ResultAction, RunContext};
use crate::registry::RuleFunction;
use crate::schema::Schema;
use crate::script::{CompiledScript, ParamType};
use crate::text;
use crate::value::{Args, ArgumentValue};

/// Portion d'un script DSL. Les lignes commencent à 1, les colonnes et les
/// index (en caractères) à 0 ; la fin est celle du dernier mot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Span {
    /// Ligne du premier mot.
    pub start_line: usize,
    /// Colonne du premier mot.
    pub start_column: usize,
    /// Index du premier caractère.
    pub start_index: usize,
    /// Ligne du dernier mot.
    pub stop_line: usize,
    /// Colonne du dernier mot.
    pub stop_column: usize,
    /// Index du dernier caractère.
    pub stop_index: usize,
}

#[derive(Clone)]
pub(crate) enum Callee {
    Rule(RuleFunction),
    Script(CompiledScript),
}

/// Condition `WHEN` compilée.
#[derive(Clone)]
pub(crate) enum Condition {
    Call {
        name: String,
        callee: Callee,
        arguments: Vec<(String, ArgumentValue)>,
    },
    Not(Box<Condition>),
    And(Box<Condition>, Box<Condition>),
    Or(Box<Condition>, Box<Condition>),
    /// `EXPIRE AFTER` : l'état n'a pas changé depuis la pose du rappel,
    /// puis la garde propre de la branche.
    StillInState(Option<Box<Condition>>),
    /// Sortie d'état pour une autre cause que l'expiration.
    NotExpired,
}

impl Condition {
    pub(crate) fn evaluate(&self, ctx: &mut RunContext) -> Result<bool> {
        Ok(match self {
            Self::Call {
                name,
                callee,
                arguments,
            } => {
                let args = arguments
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), value.resolve(ctx)?)))
                    .collect::<Result<Args>>()?;
                let result = match callee {
                    Callee::Rule(rule) => rule(ctx, &args).map_err(|source| {
                        Error::new(ErrorKind::Rule, format!("rule {name} failed: {source}"))
                            .with_source(source)
                    }),
                    Callee::Script(script) => script(ctx, &args).map(|value| value.is_truthy()),
                };
                match &result {
                    Ok(value) => ctx
                        .functional_log
                        .push(format!("{name}({args}) -> {value}")),
                    Err(error) => ctx
                        .functional_log
                        .push(format!("{name}({args}) !! {error}")),
                }
                result?
            }
            Self::Not(inner) => {
                let result = !inner.evaluate(ctx)?;
                ctx.functional_log.push(format!("NOT -> {result}"));
                result
            }
            Self::And(left, right) => {
                let result = left.evaluate(ctx)? && right.evaluate(ctx)?;
                ctx.functional_log.push(format!("AND -> {result}"));
                result
            }
            Self::Or(left, right) => {
                let result = left.evaluate(ctx)? || right.evaluate(ctx)?;
                ctx.functional_log.push(format!("OR -> {result}"));
                result
            }
            Self::StillInState(own) => {
                let expected = ctx.incoming_event.extended_datas.get("CurrentState");
                let still = expected
                    .is_some_and(|state| text::display(state) == ctx.workflow.current_state());
                match own {
                    Some(own) if still => own.evaluate(ctx)?,
                    _ => still,
                }
            }
            Self::NotExpired => ctx.incoming_event.name != constants::EXPIRED_EVENT,
        })
    }
}

/// Garde `WHEN` : sa condition, son texte et sa position dans le script.
pub struct Guard {
    pub(crate) condition: Condition,
    /// Texte source de la condition.
    pub text: String,
    /// Écriture normalisée, parenthèses explicites.
    pub code: String,
    /// Position dans le script ; `None` pour une garde posée par le moteur.
    pub span: Option<Span>,
}

impl fmt::Debug for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WHEN {}", self.text)
    }
}

/// `DEFINE EVENT`, ou événement seulement utilisé.
#[derive(Debug, Clone, Default)]
pub struct DeclaredEvent {
    /// Nom.
    pub name: String,
    /// Libellé.
    pub label: String,
    /// Nom donné après `AS @` ; vide sinon.
    pub schema_ref: String,
    /// Schéma résolu, si un registre a été fourni au chargement.
    pub schema: Option<Arc<Schema>>,
    /// Propriétés `UNIQUE (…)`.
    pub dedup_keys: Vec<String>,
}

/// `DEFINE ARTIFACT`.
#[derive(Debug, Clone, Default)]
pub struct DeclaredArtifact {
    /// Nom.
    pub name: String,
    /// Libellé.
    pub label: String,
    /// Nom donné après `AS @` ; vide sinon.
    pub schema_ref: String,
    /// Schéma résolu, si un registre a été fourni au chargement.
    pub schema: Option<Arc<Schema>>,
    /// Script producteur (`USING @script`).
    pub script_ref: String,
}

/// Nature d'une [`DeclaredFunction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionKind {
    /// `DEFINE RULE`.
    Rule,
    /// `DEFINE ACTION`.
    Action,
}

impl fmt::Display for FunctionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rule => "rule",
            Self::Action => "action",
        })
    }
}

/// `DEFINE RULE` ou `DEFINE ACTION`.
#[derive(Debug, Clone)]
pub struct DeclaredFunction {
    /// Nom.
    pub name: String,
    /// Règle ou action.
    pub kind: FunctionKind,
    /// Libellé.
    pub label: String,
    /// Paramètres typés.
    pub parameters: IndexMap<String, ParamType>,
    /// Nom donné après `AS @` ; vide sinon.
    pub script_ref: String,
}

/// `DEFINE CONST`.
#[derive(Debug, Clone)]
pub struct DeclaredConstant {
    /// Valeur : texte ou nombre (un délai est en minutes).
    pub value: Json,
    /// Libellé.
    pub label: String,
}

/// Action à produire (`EXECUTE`, `STORE`).
#[derive(Debug, Clone, Default)]
pub struct ActionConfig {
    /// Nom.
    pub name: String,
    /// Libellé.
    pub label: String,
    /// Délai en minutes (`WAITING … BEFORE`).
    pub delay: u64,
    /// Nature ([`constants::PUSH_ACTION`], [`constants::SET_VALUE_ACTION`]…).
    pub kind: String,
    /// Arguments, résolus à la construction du message.
    pub arguments: IndexMap<String, ArgumentValue>,
}

impl ActionConfig {
    pub(crate) fn collect(&self, ctx: &RunContext) -> ResultAction {
        ResultAction {
            uuid: uuid::Uuid::new_v4(),
            name: self.name.clone(),
            label: self.label.clone(),
            delay: self.delay,
            kind: self.kind.clone(),
            event_date: ctx.clock.now(),
            arguments: self.arguments.clone(),
        }
    }
}

/// Bloc `WHEN … → actions`.
#[derive(Debug, Clone, Default)]
pub struct RuleConfig {
    /// Garde ; `None` = toujours.
    pub guard: Option<Arc<Guard>>,
    /// Actions du bloc.
    pub actions: Vec<ActionConfig>,
}

/// Branche `(WHEN …)? … SWITCH état`.
#[derive(Debug, Clone, Default)]
pub struct TransitionConfig {
    /// État cible.
    pub target_state: String,
    /// Garde ; `None` = toujours.
    pub guard: Option<Arc<Guard>>,
    /// Actions de la branche.
    pub rules: Vec<RuleConfig>,
}

/// `ON EVENT` ou `EXPIRE AFTER` d'un état.
#[derive(Debug, Clone, Default)]
pub struct EventHandlerConfig {
    /// Événement écouté.
    pub name: String,
    /// Branches, dans l'ordre d'essai.
    pub transitions: Vec<TransitionConfig>,
}

/// `DEFINE STATE`.
#[derive(Debug, Clone, Default)]
pub struct StateConfig {
    /// Nom.
    pub name: String,
    /// Libellé.
    pub label: String,
    /// Nom donné après `AS @` ; vide sinon.
    pub schema_ref: String,
    /// Schéma résolu, si un registre a été fourni au chargement.
    pub schema: Option<Arc<Schema>>,
    /// Événements écoutés.
    pub events: IndexMap<String, EventHandlerConfig>,
    /// Actions d'entrée.
    pub enter_rules: Vec<RuleConfig>,
    /// Actions de sortie.
    pub exit_rules: Vec<RuleConfig>,
}

/// `INITIALIZE WORKFLOW ON EVENT … SWITCH …`.
#[derive(Debug, Clone, Default)]
pub struct InitializerConfig {
    /// Événement créateur.
    pub event_name: String,
    /// Vrai si l'événement est aussitôt réévalué dans l'état initial.
    pub recursive: bool,
    /// État initial.
    pub target_state: String,
    /// Garde ; `None` = toujours.
    pub guard: Option<Arc<Guard>>,
}

/// Machine à états déclarée : une version d'un workflow.
#[derive(Debug, Clone, Default)]
pub struct WorkflowConfig {
    /// Nom.
    pub name: String,
    /// Libellé (`DESCRIPTION`).
    pub label: String,
    /// Version.
    pub version: u32,
    /// Nombre d'instances permises par dossier (`CONCURENCY`).
    pub concurrency: u32,
    /// CRC32 du script source.
    pub crc: u32,
    /// Filtres `MATCHING`.
    pub filters: IndexMap<String, String>,
    /// Créations, par événement.
    pub initializers: IndexMap<String, InitializerConfig>,
    /// Événements déclarés ou utilisés.
    pub events: IndexMap<String, DeclaredEvent>,
    /// Artefacts déclarés.
    pub artifacts: IndexMap<String, DeclaredArtifact>,
    /// Règles et actions déclarées : elles partagent leur espace de noms.
    pub functions: IndexMap<String, DeclaredFunction>,
    /// Constantes déclarées.
    pub constants: IndexMap<String, DeclaredConstant>,
    /// États.
    pub states: IndexMap<String, StateConfig>,
}

impl WorkflowConfig {
    /// Déclare les événements seulement utilisés et contrôle que chaque
    /// branche mène à un état défini.
    pub(crate) fn finish(&mut self) -> Result<()> {
        let mut used = vec![constants::RESULT_EVENT.to_owned()];
        used.extend(self.initializers.keys().cloned());
        used.extend(self.states.values().flat_map(|s| s.events.keys().cloned()));
        for name in used {
            let label = match name.as_str() {
                constants::RESULT_EVENT => {
                    "technical result of execution of an order pushed by the current workflow"
                }
                constants::EXPIRED_EVENT => "Expiration of the state",
                _ => "",
            };
            self.events
                .entry(name)
                .or_insert_with_key(|name| DeclaredEvent {
                    name: name.clone(),
                    label: label.into(),
                    ..DeclaredEvent::default()
                });
        }

        let initial = self.initializers.values().map(|i| &i.target_state);
        let targets = self
            .states
            .values()
            .flat_map(|state| state.events.values())
            .flat_map(|handler| handler.transitions.iter().map(|t| &t.target_state));
        for target in initial.chain(targets) {
            self.state(target)?;
        }
        Ok(())
    }

    pub(crate) fn state(&self, name: &str) -> Result<&StateConfig> {
        self.states.get(name).ok_or_else(|| {
            Error::new(
                ErrorKind::MissingState,
                format!("missing state name {name}"),
            )
        })
    }

    /// Vrai si les données de l'événement satisfont `MATCHING`.
    pub fn matches(&self, event: &IncomingEvent) -> bool {
        self.filters.iter().all(|(key, expected)| {
            event
                .extended_datas
                .get(key)
                .is_some_and(|actual| !actual.is_null() && text::display(actual) == *expected)
        })
    }
}

/// Configurations chargées dans le moteur, avec leurs versions.
#[derive(Debug, Clone, Default)]
pub struct WorkflowsConfig {
    configs: Vec<Arc<WorkflowConfig>>,
    selected: HashMap<String, BTreeSet<u32>>,
}

impl WorkflowsConfig {
    /// Une collection vide.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ajoute une configuration ; refuse un couple nom et version déjà pris.
    pub fn add(&mut self, config: WorkflowConfig) -> Result<()> {
        if self.get(&config.name, config.version).is_ok() {
            return Err(Error::new(
                ErrorKind::DuplicatedName,
                format!(
                    "workflow {} V {} is already loaded",
                    config.name, config.version
                ),
            ));
        }
        self.configs.push(Arc::new(config));
        Ok(())
    }

    /// Comme [`WorkflowsConfig::add`], en chaîne.
    pub fn with(mut self, config: WorkflowConfig) -> Result<Self> {
        self.add(config)?;
        Ok(self)
    }

    /// Restreint la **création** de workflows `name` à `version` (cumulable).
    /// Les workflows déjà créés gardent leur version d'origine.
    pub fn select_version(&mut self, name: impl Into<String>, version: u32) {
        self.selected
            .entry(name.into())
            .or_default()
            .insert(version);
    }

    /// Configurations candidates à la création pour un événement.
    pub(crate) fn matching(&self, event: &IncomingEvent) -> impl Iterator<Item = &WorkflowConfig> {
        self.configs
            .iter()
            .map(|config| &**config)
            .filter(|config| {
                self.selected
                    .get(&config.name)
                    .is_none_or(|versions| versions.contains(&config.version))
                    && config.matches(event)
            })
    }

    /// La configuration d'un workflow existant.
    pub fn get(&self, name: &str, version: u32) -> Result<&WorkflowConfig> {
        self.iter()
            .find(|config| config.name == name && config.version == version)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::MissingConfiguration,
                    format!("missing configuration {name} V {version}"),
                )
            })
    }

    /// Les configurations chargées.
    pub fn iter(&self) -> impl Iterator<Item = &WorkflowConfig> {
        self.configs.iter().map(|config| &**config)
    }
}

impl WorkflowConfig {
    pub(crate) fn constant_values(&self) -> IndexMap<String, Json> {
        let constants = self.constants.iter();
        constants
            .map(|(name, constant)| (name.clone(), constant.value.clone()))
            .collect()
    }
}
