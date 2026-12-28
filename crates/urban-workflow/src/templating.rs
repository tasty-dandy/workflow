//! Messages d'action mis en forme par des templates JSLT.
//!
//! Un document JSON par action ([`action_document`]), un template par nom
//! d'action ([`TemplateRegistry`]), des en-têtes ([`MetadataRegistry`]).

use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Map, Value as Json, json};
use urban_json::{FunctionRegistry, Template};

use crate::constants;
use crate::error::{Error, ErrorKind, Result};
use crate::io;
use crate::jslt::{parse, transform};
use crate::model::{Datas, PushedAction, ResultAction, RunContext};
use crate::moment::Moment;
use crate::text;
use crate::translator::ActionTranslator;

/// Template des actions qui n'ont pas le leur.
pub const DEFAULT_ACTION_TEMPLATE: &str = r#"{
    "Uuid":       $.action.uuid,
    "Name":       $.action.name,
    "PushedAt":   $.now,
    "Arguments":  $.action.arguments,
    "WorkflowId": $.workflow.uuid,
    "EventId":    $.event.uuid,
    "From_State": $.event.from_state,
    "To_State":   $.event.to_state
}"#;

/// Enveloppe des actions différées ; le corps de l'action y est joint sous
/// `Message`.
pub const REMINDER_TEMPLATE: &str = r#"{
    "Uuid":     $.action.uuid,
    "Name":     $.action.name,
    "Kind":     $.action.kind,
    "Delay":    $.action.delay,
    "PushedAt": $.now
}"#;

/// Document que lit le template d'une action : `action`, `workflow`, `event`,
/// `incoming` et `now`. Les données métier sont jointes à leur section ; les
/// champs du moteur l'emportent.
pub fn action_document(ctx: &RunContext, action: &ResultAction) -> Result<Json> {
    let section = |datas: &Datas, fields: Json| {
        let mut section = datas.clone();
        if let Json::Object(fields) = fields {
            section.extend(fields);
        }
        section
    };
    let date = |date: Option<Moment>| date.map(|date| date.to_string());
    let (workflow, event, incoming) = (&ctx.workflow, &ctx.event, &ctx.incoming_event);
    Ok(json!({
        "action": {
            "uuid": action.uuid.to_string(),
            "name": action.name,
            "label": action.label,
            "kind": action.kind,
            "delay": action.delay,
            "arguments": action.resolve_arguments(ctx)?,
        },
        "workflow": section(&workflow.extended_datas, json!({
            "uuid": workflow.uuid.to_string(),
            "name": workflow.workflow_name,
            "version": workflow.version,
            "external_id": workflow.external_id,
            "state": workflow.current_state(),
        })),
        "event": section(&event.extended_datas, json!({
            "uuid": event.uuid.to_string(),
            "name": event.name,
            "from_state": event.from_state,
            "to_state": event.to_state,
            "creation_date": date(event.creation_date),
            "event_date": date(event.event_date),
            "integration_date": date(event.integration_date),
        })),
        "incoming": section(&incoming.extended_datas, json!({
            "uuid": incoming.uuid.to_string(),
            "name": incoming.name,
            "external_id": incoming.external_id,
            "creation_date": date(incoming.creation_date),
            "event_date": date(incoming.event_date),
            "integration_date": date(incoming.integration_date),
        })),
        "now": ctx.clock.now().to_string(),
    }))
}

/// Templates par nom d'action, avec un template par défaut.
#[derive(Debug, Clone)]
pub struct TemplateRegistry {
    functions: FunctionRegistry,
    templates: IndexMap<String, Template>,
    default: Option<Template>,
}

impl TemplateRegistry {
    /// Un registre qui ne contient que [`DEFAULT_ACTION_TEMPLATE`] et, pour
    /// les actions différées, [`REMINDER_TEMPLATE`].
    pub fn new() -> Result<Self> {
        let reminder = parse(REMINDER_TEMPLATE, constants::PUSH_REMINDER)?;
        Ok(Self {
            functions: FunctionRegistry::builtin().clone(),
            templates: IndexMap::from([(constants::PUSH_REMINDER.to_owned(), reminder)]),
            default: Some(parse(DEFAULT_ACTION_TEMPLATE, "default")?),
        })
    }

    /// Remplace les fonctions utilisables dans les templates.
    #[must_use]
    pub fn with_functions(mut self, functions: FunctionRegistry) -> Self {
        self.functions = functions;
        self
    }

    /// Donne son template à une action, à la place du précédent.
    pub fn add_template(&mut self, action: &str, source: &str) -> Result<()> {
        let template = parse(source, action)?;
        self.templates.insert(action.to_owned(), template);
        Ok(())
    }

    /// Remplace le template par défaut.
    pub fn set_default(&mut self, source: &str) -> Result<()> {
        self.default = Some(parse(source, "default")?);
        Ok(())
    }

    /// Retire le template par défaut : une action sans template est refusée.
    pub fn remove_default(&mut self) {
        self.default = None;
    }

    /// Charge les fichiers `.jslt` d'un répertoire : le nom du fichier est
    /// celui de l'action, `default.jslt` donne le template par défaut.
    pub fn add_directory(&mut self, path: impl AsRef<Path>) -> Result<()> {
        for file in io::files(path.as_ref())? {
            if file.extension().is_none_or(|extension| extension != "jslt") {
                continue;
            }
            let template = parse(&io::read(&file)?, &file.to_string_lossy())?;
            match io::stem(&file).as_str() {
                "default" => self.default = Some(template),
                action => {
                    self.templates.insert(action.to_owned(), template);
                }
            }
        }
        Ok(())
    }

    /// Vrai si l'action a son propre template.
    pub fn contains(&self, action: &str) -> bool {
        self.templates.contains_key(action)
    }

    /// Applique le template d'une action, sinon celui par défaut.
    pub fn transform(&self, action: &str, document: Json) -> Result<Json> {
        let template = self.templates.get(action).or(self.default.as_ref());
        let template = template.ok_or_else(|| {
            Error::new(
                ErrorKind::Template,
                format!(
                    "no template registered for action {} and no default template",
                    text::repr(action)
                ),
            )
        })?;
        transform(template, document, &self.functions).map_err(|error| {
            Error::new(
                ErrorKind::Template,
                format!("template of action {} failed: {error}", text::repr(action)),
            )
            .with_source(error)
        })
    }
}

/// En-têtes des messages, par nom d'action, avec des en-têtes par défaut.
#[derive(Debug, Clone, Default)]
pub struct MetadataRegistry {
    default: Map<String, Json>,
    by_action: IndexMap<String, Map<String, Json>>,
}

fn headers<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Map<String, Json> {
    let pairs = pairs.into_iter();
    pairs
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}

impl MetadataRegistry {
    /// Un registre sans en-tête.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fixe les en-têtes des actions qui n'ont pas les leurs.
    #[must_use]
    pub fn with_default<'a>(mut self, pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        self.default = headers(pairs);
        self
    }

    /// Ajoute des en-têtes à une action ; une clé déjà présente est remplacée.
    #[must_use]
    pub fn with<'a>(
        mut self,
        action: &str,
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        let entry = self.by_action.entry(action.to_owned()).or_default();
        entry.extend(headers(pairs));
        self
    }

    /// En-têtes d'une action, sinon ceux par défaut.
    pub fn get(&self, action: &str) -> &Map<String, Json> {
        self.by_action.get(action).unwrap_or(&self.default)
    }
}

/// Construit les messages d'action avec des templates JSLT.
///
/// ```
/// use urban_workflow::{JsltActionTranslator, MetadataRegistry, TemplateRegistry};
///
/// let mut templates = TemplateRegistry::new()?;
/// templates.add_template("Notifier", r#"{ "dossier": $.workflow.external_id }"#)?;
/// let metadatas = MetadataRegistry::new().with("Notifier", [("canal", "mail")]);
/// let translator = JsltActionTranslator::new(templates, metadatas);
/// // Engine::new(configs, storage).with_translator(translator)
/// # Ok::<(), urban_workflow::Error>(())
/// ```
#[derive(Debug, Clone)]
pub struct JsltActionTranslator {
    templates: TemplateRegistry,
    metadatas: MetadataRegistry,
}

impl JsltActionTranslator {
    /// Un traducteur sur ces templates et ces en-têtes.
    pub fn new(templates: TemplateRegistry, metadatas: MetadataRegistry) -> Self {
        Self {
            templates,
            metadatas,
        }
    }
}

impl ActionTranslator for JsltActionTranslator {
    fn translate(&self, ctx: &RunContext, action: &ResultAction) -> Result<PushedAction> {
        let render = |action: &ResultAction| {
            self.templates
                .transform(&action.name, action_document(ctx, action)?)
        };
        let mut body = render(action)?;
        let mut sent_as = action.name.as_str();
        if action.delay > 0 {
            let mut wrapper = render(&ResultAction {
                name: constants::PUSH_REMINDER.into(),
                label: String::new(),
                kind: constants::PUSH_ACTION.into(),
                arguments: IndexMap::new(),
                ..action.clone()
            })?;
            if let Json::Object(wrapper) = &mut wrapper {
                wrapper.insert("Message".into(), body);
            }
            body = wrapper;
            sent_as = constants::PUSH_REMINDER;
        }
        Ok(PushedAction {
            uuid: action.uuid,
            name: action.name.clone(),
            kind: action.kind.clone(),
            execute_message: Some(json!({"Header": self.metadatas.get(sent_as), "Body": body})),
            result_message: None,
        })
    }
}
