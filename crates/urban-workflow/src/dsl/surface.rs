//! Modèle de surface d'un script : sa structure, sérialisable, sans
//! compilation. C'est le format d'échange des outils (vue diagramme,
//! génération de scripts) ; gardes, blocs d'exécution et délais y restent du
//! texte source.
//!
//! Relire puis récrire un script rendu par [`Surface::render`] le laisse
//! inchangé. Un `WHEN` en tête du premier bloc d'une branche sans garde est
//! relu comme la garde de la branche : c'est la lecture de la grammaire.

use serde::{Deserialize, Serialize};

use super::ast::{self, Declaration, Script, Trigger};
use super::loader::WorkflowScript;
use crate::error::{Error, ErrorKind, Result};

/// `DEFINE EVENT`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Event {
    pub name: String,
    pub label: String,
    pub schema_ref: String,
    pub unique: Vec<String>,
}

/// Paramètre d'une règle ou d'une action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Parameter {
    /// `TEXT`, `INTEGER` ou `DECIMAL`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
}

impl Default for Parameter {
    fn default() -> Self {
        Self {
            kind: "TEXT".into(),
            name: String::new(),
        }
    }
}

/// `DEFINE RULE` ou `DEFINE ACTION`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Function {
    pub name: String,
    pub params: Vec<Parameter>,
    pub label: String,
    pub script: String,
}

/// `DEFINE ARTIFACT`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Artifact {
    pub name: String,
    pub label: String,
    pub schema_ref: String,
    pub script: String,
}

/// `DEFINE CONST` ; `value` est du texte source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Constant {
    pub name: String,
    pub value: String,
    pub label: String,
}

/// Filtre `MATCHING`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Filter {
    pub key: String,
    pub value: String,
}

/// Une entrée d'`INITIALIZE WORKFLOW`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Initializer {
    pub event: String,
    pub switch: String,
    pub when: String,
    pub recursive: bool,
}

/// Une branche ; `switch` vide = actions seules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Transition {
    pub when: String,
    pub executes: Vec<String>,
    pub switch: String,
}

/// `ON EVENT` (`event`) ou `EXPIRE AFTER` (`expire_after`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Handler {
    pub event: String,
    pub expire_after: String,
    pub transitions: Vec<Transition>,
}

/// `ON ENTER|EXIT STATE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct StateAction {
    /// `ENTER`, `EXIT` ou `ENTER AND EXIT`.
    pub trigger: String,
    pub execute: String,
}

impl Default for StateAction {
    fn default() -> Self {
        Self {
            trigger: "ENTER".into(),
            execute: String::new(),
        }
    }
}

/// `DEFINE STATE`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct State {
    pub name: String,
    pub label: String,
    pub schema_ref: String,
    pub actions: Vec<StateAction>,
    pub handlers: Vec<Handler>,
}

/// Un script complet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Surface {
    pub name: String,
    pub version: u32,
    pub concurrency: u32,
    pub description: String,
    pub filters: Vec<Filter>,
    pub events: Vec<Event>,
    pub rules: Vec<Function>,
    pub actions: Vec<Function>,
    pub artifacts: Vec<Artifact>,
    pub consts: Vec<Constant>,
    pub initializers: Vec<Initializer>,
    pub states: Vec<State>,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: 1,
            concurrency: 1,
            description: String::new(),
            filters: Vec::new(),
            events: Vec::new(),
            rules: Vec::new(),
            actions: Vec::new(),
            artifacts: Vec::new(),
            consts: Vec::new(),
            initializers: Vec::new(),
            states: Vec::new(),
        }
    }
}

// ----- script → modèle -----

/// Texte source, lignes de continuation ramenées à la colonne de départ.
fn snippet(source: &ast::Source) -> String {
    let base = source.span.start_column;
    let mut lines = source.text.lines().map(str::trim_end);
    let mut result = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        let indent = line.bytes().take(base).take_while(|b| *b == b' ').count();
        result.push('\n');
        result.push_str(&line[indent..]);
    }
    result
}

fn guard(guard: Option<&ast::Guarded>) -> String {
    guard
        .map(|guard| snippet(&guard.source))
        .unwrap_or_default()
}

fn reference(reference: Option<&ast::At<String>>) -> String {
    reference.map(|r| r.node.clone()).unwrap_or_default()
}

fn function(declared: &ast::FunctionDeclaration) -> Function {
    let params = declared.parameters.iter().map(|parameter| Parameter {
        kind: parameter.node.0.as_str().into(),
        name: parameter.node.1.clone(),
    });
    Function {
        name: declared.name.clone(),
        params: params.collect(),
        label: declared.label.clone(),
        script: reference(declared.script.as_ref()),
    }
}

fn handler(handler: &ast::Handler) -> Handler {
    let (event, expire_after) = match &handler.trigger {
        Trigger::Event(name) => (name.clone(), String::new()),
        Trigger::Expire { source, .. } => (String::new(), snippet(source)),
    };
    let transitions = handler.branches.iter().map(|branch| Transition {
        when: guard(branch.guard.as_ref()),
        executes: branch.blocks.iter().map(|b| snippet(&b.source)).collect(),
        switch: reference(branch.target.as_ref()),
    });
    Handler {
        event,
        expire_after,
        transitions: transitions.collect(),
    }
}

fn state(state: &ast::State) -> State {
    let actions = state.actions.iter().map(|action| StateAction {
        trigger: match (action.on_enter, action.on_exit) {
            (true, true) => "ENTER AND EXIT",
            (true, false) => "ENTER",
            _ => "EXIT",
        }
        .into(),
        execute: snippet(&action.block.source),
    });
    State {
        name: state.name.clone(),
        label: state.label.clone(),
        schema_ref: reference(state.schema.as_ref()),
        actions: actions.collect(),
        handlers: state.handlers.iter().map(|h| handler(&h.node)).collect(),
    }
}

impl TryFrom<&WorkflowScript> for Surface {
    type Error = Error;

    /// Refuse un fragment et un script à `INCLUDE` : un modèle est un
    /// workflow autonome.
    fn try_from(parsed: &WorkflowScript) -> Result<Self> {
        if parsed.is_fragment() {
            return Err(Error::new(
                ErrorKind::Surface,
                "un FRAGMENT n'est pas représentable en diagramme",
            ));
        }
        if !parsed.includes().is_empty() {
            return Err(Error::new(
                ErrorKind::Surface,
                format!(
                    "les scripts à INCLUDE ne sont pas représentables en diagramme \
                     (inclusions : {})",
                    parsed.includes().join(", ")
                ),
            ));
        }
        Ok(Self::of(&parsed.script))
    }
}

impl Surface {
    /// Analyse un script et en donne la structure. Aucune règle métier
    /// n'est requise.
    pub fn extract(source: &str, filename: &str) -> Result<Self> {
        Self::try_from(&WorkflowScript::parse(filename, source)?)
    }

    fn of(script: &Script) -> Self {
        let filters = script.filters.iter().map(|(key, value)| Filter {
            key: key.clone(),
            value: value.clone(),
        });
        let mut model = Self {
            name: script.name.clone(),
            version: script.version.unwrap_or(1),
            concurrency: script.concurrency.unwrap_or(1),
            description: script.description.clone().unwrap_or_default(),
            filters: filters.collect(),
            states: script.states.iter().map(|s| state(&s.node)).collect(),
            ..Self::default()
        };
        for declaration in &script.declarations {
            match &declaration.node {
                Declaration::Event(event) => model.events.push(Event {
                    name: event.name.clone(),
                    label: event.label.clone(),
                    schema_ref: reference(event.schema.as_ref()),
                    unique: event.unique.iter().map(|key| key.node.clone()).collect(),
                }),
                Declaration::Rule(rule) => model.rules.push(function(rule)),
                Declaration::Action(action) => model.actions.push(function(action)),
                Declaration::Artifact(artifact) => model.artifacts.push(Artifact {
                    name: artifact.name.clone(),
                    label: artifact.label.clone(),
                    schema_ref: reference(artifact.schema.as_ref()),
                    script: artifact.script.node.clone(),
                }),
                Declaration::Const(constant) => model.consts.push(Constant {
                    name: constant.name.clone(),
                    value: snippet(&constant.source),
                    label: constant.label.clone(),
                }),
            }
        }
        for initializer in script.initializers.iter().flat_map(|at| &at.node) {
            model.initializers.push(Initializer {
                event: initializer.event.clone(),
                switch: initializer.target.node.clone(),
                when: guard(initializer.guard.as_ref()),
                recursive: initializer.recursive,
            });
        }
        model
    }

    /// Script canonique du modèle. Le texte n'est pas contrôlé ici : le
    /// charger est sa validation.
    pub fn render(&self) -> String {
        let mut out = Lines(vec![format!("NAME {} VERSION {}", self.name, self.version)]);
        if self.concurrency != 1 {
            out.push(format!("CONCURENCY {}", self.concurrency));
        }
        if !self.description.is_empty() {
            out.push(format!("DESCRIPTION {}", quote(&self.description)));
        }
        if !self.filters.is_empty() {
            let filters: Vec<_> = self
                .filters
                .iter()
                .map(|filter| format!("{} = {}", filter.key, quote(&filter.value)))
                .collect();
            out.push(format!("MATCHING ({})", filters.join(" ")));
        }
        out.push("");
        self.render_declarations(&mut out);
        self.render_initializers(&mut out);
        for state in &self.states {
            state.render(&mut out);
        }
        out.push("");
        out.0.join("\n")
    }

    fn render_declarations(&self, out: &mut Lines) {
        for event in &self.events {
            let head = format!("DEFINE EVENT  {}{}", event.name, label(&event.label));
            let mut extras = Vec::new();
            if !event.schema_ref.is_empty() {
                extras.push(format!("AS @{}", bare(&event.schema_ref)));
            }
            if !event.unique.is_empty() {
                extras.push(format!("UNIQUE ({})", event.unique.join(", ")));
            }
            if extras.is_empty() {
                out.push(format!("{head};"));
            } else {
                out.push(head);
                out.push(format!("    {};", extras.join(" ")));
            }
        }
        let rules = self.rules.iter().map(|rule| ("RULE  ", rule));
        let actions = self.actions.iter().map(|action| ("ACTION", action));
        for (keyword, function) in rules.chain(actions) {
            let params: Vec<_> = function
                .params
                .iter()
                .map(|param| format!("{} {}", param.kind, param.name))
                .collect();
            let script = match bare(&function.script) {
                "" => String::new(),
                script => format!(" AS @{script}"),
            };
            out.push(format!(
                "DEFINE {keyword} {} ({}){}{script};",
                function.name,
                params.join(", "),
                label(&function.label)
            ));
        }
        for artifact in &self.artifacts {
            out.push(format!(
                "DEFINE ARTIFACT {}{}",
                artifact.name,
                label(&artifact.label)
            ));
            let schema = match bare(&artifact.schema_ref) {
                "" => String::new(),
                schema => format!("AS @{schema} "),
            };
            out.push(format!("    {schema}USING @{};", bare(&artifact.script)));
        }
        for constant in &self.consts {
            out.push(format!(
                "DEFINE CONST  {} {}{};",
                constant.name,
                constant.value,
                label(&constant.label)
            ));
        }
    }

    fn render_initializers(&self, out: &mut Lines) {
        if self.initializers.is_empty() {
            return;
        }
        out.push("");
        out.push("INITIALIZE WORKFLOW");
        for init in &self.initializers {
            let recursive = if init.recursive { " RECURSIVE" } else { "" };
            let suffix = format!("{recursive} SWITCH {}", init.switch);
            let head = format!("    ON EVENT {}", init.event);
            if init.when.is_empty() {
                out.push(format!("{head}{suffix}"));
            } else if init.when.contains('\n') {
                out.push(head);
                out.snippet(&format!("WHEN {}", init.when), "        ");
                out.push(format!("       {suffix}"));
            } else {
                out.push(format!("{head} WHEN {}{suffix}", init.when));
            }
        }
    }
}

impl State {
    fn render(&self, out: &mut Lines) {
        out.push("");
        let schema = match bare(&self.schema_ref) {
            "" => String::new(),
            schema => format!(" AS @{schema}"),
        };
        out.push(format!(
            "DEFINE STATE {}{}{schema}",
            self.name,
            label(&self.label)
        ));
        for action in &self.actions {
            out.push(format!("    ON {} STATE", action.trigger));
            out.snippet(&action.execute, "        ");
        }
        for handler in &self.handlers {
            if handler.expire_after.is_empty() {
                out.push(format!("    ON EVENT {}", handler.event));
            } else {
                out.push(format!("    EXPIRE AFTER {}", handler.expire_after));
            }
            for transition in &handler.transitions {
                let mut indent = "        ";
                if !transition.when.is_empty() {
                    out.snippet(&format!("WHEN {}", transition.when), indent);
                    indent = "            ";
                }
                for execute in &transition.executes {
                    out.snippet(execute, indent);
                }
                if !transition.switch.is_empty() {
                    out.push(format!("{indent}SWITCH {}", transition.switch));
                }
            }
        }
        out.push(";");
    }
}

struct Lines(Vec<String>);

impl Lines {
    fn push(&mut self, line: impl Into<String>) {
        self.0.push(line.into());
    }

    fn snippet(&mut self, snippet: &str, indent: &str) {
        for line in snippet.lines() {
            self.push(if line.is_empty() {
                String::new()
            } else {
                format!("{indent}{line}")
            });
        }
    }
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn label(label: &str) -> String {
    if label.is_empty() {
        String::new()
    } else {
        format!(" {}", quote(label))
    }
}

/// Nom d'une référence, avec ou sans son `@`.
fn bare(reference: &str) -> &str {
    reference.trim_start_matches('@')
}
