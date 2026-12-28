//! Analyse, diagramme, génération, simulation et aperçu d'artefact.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};
use urban_workflow::dsl::surface::Surface;
use urban_workflow::{
    Clock, CompiledScript, EXPRESSION_LANGUAGE, Engine, Error, ErrorKind, MemoryStorage, Result,
    RuleRegistry, RunContext, SchemaRegistry, Script, ScriptBinding, ScriptLanguage,
    ScriptRegistry, StateInstance, Workflow, WorkflowConfig, WorkflowLoader, WorkflowScript,
    WorkflowsConfig, parse_incoming_event, produce_artifact,
};

use crate::functions;
use crate::symbols::{self, Subject};

/// Nom du script dans les positions d'erreur.
const FILENAME: &str = "playground";
/// Langage qui tient la place d'un script en erreur : l'erreur est déjà
/// signalée, inutile d'y ajouter un « script inconnu ».
const PLACEHOLDER: &str = "invalide";

#[derive(Deserialize)]
struct Parameter {
    name: String,
}

/// Règle simulée par le panneau de paramétrage.
#[derive(Deserialize)]
struct RuleSetting {
    name: String,
    #[serde(default)]
    params: Vec<Parameter>,
    #[serde(default = "yes")]
    result: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct SchemaSetting {
    name: String,
    yaml: String,
}

#[derive(Deserialize)]
struct ScriptSetting {
    name: String,
    #[serde(default = "expression")]
    language: String,
    #[serde(default)]
    source: String,
}

fn expression() -> String {
    EXPRESSION_LANGUAGE.into()
}

/// Ce que l'utilisateur a paramétré autour du script.
#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    rules: Vec<RuleSetting>,
    #[serde(default)]
    schemas: Vec<SchemaSetting>,
    #[serde(default)]
    scripts: Vec<ScriptSetting>,
}

#[derive(Deserialize)]
pub(crate) struct AnalyzeRequest {
    script: String,
    #[serde(flatten)]
    settings: Settings,
}

#[derive(Deserialize)]
pub(crate) struct DiagramRequest {
    script: String,
}

#[derive(Deserialize)]
pub(crate) struct GenerateRequest {
    model: Surface,
    #[serde(flatten)]
    settings: Settings,
}

#[derive(Deserialize)]
pub(crate) struct SimulateRequest {
    script: String,
    #[serde(flatten)]
    settings: Settings,
    #[serde(default)]
    events: Vec<Map<String, Json>>,
}

#[derive(Deserialize)]
pub(crate) struct ArtifactPreviewRequest {
    script: String,
    #[serde(flatten)]
    settings: Settings,
    artifact: String,
    #[serde(default)]
    event: Map<String, Json>,
    #[serde(default)]
    state: String,
}

// ----- registres -----

fn is_identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_$#".contains(c))
}

/// Règles simulées, avec leur vraie signature. Celles qu'un script évalue
/// sont ignorées.
fn rules(settings: &[RuleSetting], script: &str) -> Result<RuleRegistry> {
    let scripted = symbols::scripted_rules(script);
    let mut registry = RuleRegistry::new();
    for setting in settings {
        let name = &setting.name;
        if !is_identifier(name) || scripted.contains(name) || registry.contains(name) {
            continue;
        }
        let params = setting.params.iter().map(|p| p.name.clone());
        let params: Vec<String> = params.filter(|name| is_identifier(name)).collect();
        let result = setting.result;
        registry.add(name, params, move |_, _| result)?;
    }
    Ok(registry)
}

struct Placeholder;

impl ScriptLanguage for Placeholder {
    fn name(&self) -> &str {
        PLACEHOLDER
    }

    fn compile(&self, _: &Script, _: &ScriptBinding<'_>) -> Result<CompiledScript> {
        Ok(Arc::new(|_, _| Ok(false.into())))
    }
}

fn error_entry(message: impl Into<String>, line: usize, column: usize) -> Json {
    json!({"line": line, "column": column, "message": message.into(), "severity": "error"})
}

fn in_script(mut entry: Json, script: &str) -> Json {
    entry["script"] = script.into();
    entry
}

fn syntax_entries(error: &Error) -> impl Iterator<Item = Json> {
    let errors = error.syntax_errors().iter();
    errors.map(|e| error_entry(&e.message, e.line, e.column))
}

fn add_script(registry: &mut ScriptRegistry, setting: &ScriptSetting) -> Vec<Json> {
    let name = &setting.name;
    if functions::FUNCTIONS
        .iter()
        .any(|native| native.name == name)
    {
        let message = format!(
            "@{name} est une fonction Rust fournie par la page : nom réservé, choisir un autre nom"
        );
        return vec![in_script(error_entry(message, 1, 0), name)];
    }
    let mut errors = Vec::new();
    match setting.language.as_str() {
        EXPRESSION_LANGUAGE => {
            if let Err(error) = registry.add_script(name, &setting.language, &setting.source) {
                errors.extend(syntax_entries(&error).map(|entry| in_script(entry, name)));
                if errors.is_empty() {
                    errors.push(in_script(error_entry(error.message(), 1, 0), name));
                }
            }
        }
        "jslt" => errors.push(in_script(
            error_entry(
                "le langage jslt n'est pas encore disponible dans la version Rust",
                1,
                0,
            ),
            name,
        )),
        other => errors.push(in_script(
            error_entry(
                format!("langage '{other}' non modifiable dans la page"),
                1,
                0,
            ),
            name,
        )),
    }
    if !errors.is_empty()
        && let Err(error) = registry.add(Script::new(name, PLACEHOLDER, ""))
    {
        errors.push(in_script(error_entry(error.message(), 1, 0), name));
    }
    errors
}

/// Registres de la page, et les problèmes rencontrés en les construisant.
struct Workbench {
    loader: WorkflowLoader,
    schemas: Option<SchemaRegistry>,
    scripts: ScriptRegistry,
    schema_problems: Vec<String>,
    script_errors: Vec<Json>,
}

impl Workbench {
    fn new(settings: &Settings, script: &str) -> Result<Self> {
        let mut schema_problems = Vec::new();
        let mut schemas = (!settings.schemas.is_empty()).then(SchemaRegistry::new);
        for setting in &settings.schemas {
            let added = schemas
                .as_mut()
                .map(|s| s.add_yaml(&setting.name, &setting.yaml));
            if let Some(Err(error)) = added {
                schema_problems.push(format!("schéma '{}' : {error}", setting.name));
            }
        }
        let mut scripts = ScriptRegistry::new();
        scripts.register_language(Placeholder)?;
        functions::register(&mut scripts)?;
        let mut script_errors = Vec::new();
        let mut seen = BTreeSet::new();
        for setting in &settings.scripts {
            if !setting.name.is_empty() && seen.insert(&setting.name) {
                script_errors.extend(add_script(&mut scripts, setting));
            }
        }
        let mut loader = WorkflowLoader::new()
            .rules(rules(&settings.rules, script)?)
            .scripts(scripts.clone());
        if let Some(schemas) = &schemas {
            loader = loader.schemas(schemas.clone());
        }
        Ok(Self {
            loader,
            schemas,
            scripts,
            schema_problems,
            script_errors,
        })
    }

    fn load(&self, script: &str) -> Result<WorkflowConfig> {
        self.loader
            .compile(&WorkflowScript::parse(FILENAME, script)?)
    }
}

// ----- erreurs positionnées -----

fn pattern(source: &str) -> Regex {
    Regex::new(source).unwrap_or_else(|error| panic!("{source}: {error}"))
}

static POSITIONED: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?s)^(?:([^:\n]*):)?(\d+):(\d+):\s*(.*)$"));
static USED_AT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\(in (?:rule|artifact) '([^']*)' (?:called|declared) at (?:[^:\n]*:)?(\d+):(\d+)\)\s*$",
    )
});

/// Une erreur dans un script en donne deux : l'une dans le script, l'autre
/// dans le workflow, là où le script est utilisé.
fn positioned(error: &Error, scripts: &ScriptRegistry) -> Vec<Json> {
    let number = |text: &str| text.parse().unwrap_or(1);
    let Some(found) = POSITIONED.captures(error.message()) else {
        return vec![error_entry(error.message(), 1, 0)];
    };
    let (line, column, message) = (number(&found[2]), number(&found[3]), &found[4]);
    let entry = error_entry(message, line, column);
    let Some(origin) = found
        .get(1)
        .map(|m| m.as_str())
        .filter(|o| scripts.contains(o))
    else {
        return vec![entry];
    };
    let used = USED_AT.captures(message);
    let (line, column) = used.map_or((1, 0), |used| (number(&used[2]), number(&used[3])));
    let short = USED_AT.replace(message, "");
    let short = format!("script @{origin} : {}", short.trim());
    vec![in_script(entry, origin), error_entry(short, line, column)]
}

fn load_errors(error: &Error, scripts: &ScriptRegistry) -> Vec<Json> {
    let entries: Vec<_> = syntax_entries(error).collect();
    if entries.is_empty() {
        positioned(error, scripts)
    } else {
        entries
    }
}

// ----- analyse -----

pub(crate) fn analyze(request: &AnalyzeRequest) -> Json {
    analyze_script(&request.script, &request.settings)
}

fn analyze_script(script: &str, settings: &Settings) -> Json {
    let bench = match Workbench::new(settings, script) {
        Ok(bench) => bench,
        Err(error) => {
            return json!({"ok": false, "is_fragment": false, "summary": null,
                "errors": [error_entry(error.message(), 1, 0)],
                "symbols": symbols::from_text(script)});
        }
    };
    let entries = bench.schema_problems.iter();
    let mut errors: Vec<_> = entries.map(|p| error_entry(p, 1, 0)).collect();
    let mut found = symbols::from_text(script);
    let mut summary = Json::Null;
    let mut is_fragment = false;

    match WorkflowScript::parse(FILENAME, script) {
        Err(error) => {
            is_fragment = script.trim_start().starts_with("FRAGMENT");
            errors.extend(load_errors(&error, &bench.scripts));
        }
        Ok(parsed) => {
            is_fragment |= parsed.is_fragment();
            if errors.is_empty() {
                let loaded = if is_fragment {
                    bench.loader.check_fragment(&parsed)
                } else {
                    bench.loader.compile(&parsed)
                };
                match loaded {
                    Ok(config) => {
                        found = symbols::from_config(&config, script);
                        if !is_fragment {
                            summary = summarize(&config);
                        }
                    }
                    Err(error) => errors.extend(load_errors(&error, &bench.scripts)),
                }
            }
        }
    }
    errors.extend(bench.script_errors);

    let schemas = bench.schemas.as_ref();
    complete_symbols(&mut found, settings, schemas);
    for subject in [Subject::Event, Subject::State] {
        let clashes = subject.clashes(&found, schemas).into_iter();
        errors.extend(clashes.map(|problem| error_entry(problem, 1, 0)));
    }
    json!({
        "ok": errors.is_empty(),
        "is_fragment": is_fragment,
        "errors": errors,
        "symbols": found,
        "summary": summary,
    })
}

fn complete_symbols(
    found: &mut Map<String, Json>,
    settings: &Settings,
    schemas: Option<&SchemaRegistry>,
) {
    let names: BTreeSet<_> = settings.schemas.iter().map(|s| &s.name).collect();
    let scripts = settings.scripts.iter().filter(|s| !s.name.is_empty());
    let scripts: Vec<_> = scripts
        .map(|s| json!({"name": s.name, "language": s.language}))
        .collect();
    let mut payload: BTreeSet<String> = ["ExternalId", "EventDate", "CreationDate", "DedupKey"]
        .map(String::from)
        .into();
    for name in &names {
        payload.extend(
            symbols::schema_properties(schemas, name)
                .into_iter()
                .map(|p| p.0),
        );
    }
    let artifacts = found
        .get("artifacts")
        .and_then(Json::as_array)
        .into_iter()
        .flatten();
    let artifacts: Map<String, Json> = artifacts
        .filter_map(|artifact| {
            let schema = artifact["schema_ref"].as_str().unwrap_or_default();
            let properties = symbols::schema_properties(schemas, schema);
            let paths = symbols::flatten(&properties);
            Some((artifact["name"].as_str()?.to_owned(), paths.into()))
        })
        .collect();
    let events = Subject::Event.properties(found, schemas);
    let states = Subject::State.properties(found, schemas);
    for (key, value) in [
        ("schemas", json!(names)),
        ("scripts", scripts.into()),
        ("native_scripts", functions::describe()),
        ("jslt_functions", json!([])),
        ("payload_properties", json!(payload)),
        ("event_properties", events),
        ("base_paths", Subject::Event.base_paths()),
        ("state_properties", states),
        ("base_state_paths", Subject::State.base_paths()),
        ("artifact_properties", artifacts.into()),
    ] {
        found.insert(key.into(), value);
    }
    for key in ["event_details", "state_details"] {
        found.entry(key).or_insert_with(|| json!([]));
    }
}

fn summarize(config: &WorkflowConfig) -> Json {
    let events: Vec<_> = config
        .events
        .values()
        .filter(|event| !symbols::is_technical(&event.name))
        .map(|event| {
            json!({
                "name": event.name,
                "label": event.label,
                "schema_ref": event.schema_ref,
                "unique": event.dedup_keys,
            })
        })
        .collect();
    let when = |guard: &Option<Arc<urban_workflow::Guard>>| {
        guard
            .as_ref()
            .map(|guard| guard.text.clone())
            .unwrap_or_default()
    };
    let initializers: Vec<_> = config
        .initializers
        .values()
        .map(|init| {
            json!({
                "event": init.event_name,
                "recursive": init.recursive,
                "switchs": [{"target": init.target_state, "when": when(&init.guard)}],
            })
        })
        .collect();
    let states: Vec<_> = config
        .states
        .values()
        .map(|state| {
            let events: Vec<_> = state
                .events
                .values()
                .map(|event| {
                    let transitions = event.transitions.iter();
                    let transitions: Vec<_> = transitions
                        .map(|t| json!({"target": t.target_state, "when": when(&t.guard)}))
                        .collect();
                    json!({"name": event.name, "transitions": transitions})
                })
                .collect();
            json!({"name": state.name, "label": state.label, "events": events})
        })
        .collect();
    json!({
        "name": config.name,
        "version": config.version,
        "concurrency": config.concurrency,
        "label": config.label,
        "filters": config.filters,
        "events": events,
        "initializers": initializers,
        "states": states,
    })
}

// ----- diagramme -----

pub(crate) fn diagram(request: &DiagramRequest) -> Json {
    match Surface::extract(&request.script, FILENAME) {
        Ok(model) => json!({"ok": true, "errors": [], "model": model}),
        Err(error) => {
            let mut errors: Vec<_> = syntax_entries(&error).collect();
            if errors.is_empty() {
                errors.push(error_entry(error.message(), 1, 0));
            }
            json!({"ok": false, "errors": errors, "model": null})
        }
    }
}

pub(crate) fn generate(request: &GenerateRequest) -> Json {
    let script = request.model.render();
    let mut analysis = analyze_script(&script, &request.settings);
    json!({
        "ok": analysis["ok"].take(),
        "script": script,
        "errors": analysis["errors"].take(),
        "summary": analysis["summary"].take(),
    })
}

// ----- simulation -----

fn describe(error: &Error) -> String {
    format!("{:?}: {error}", error.kind())
}

pub(crate) fn simulate(request: &SimulateRequest) -> Json {
    let refused = |error: String| json!({"ok": false, "error": error, "steps": []});
    let bench = match Workbench::new(&request.settings, &request.script) {
        Ok(bench) => bench,
        Err(error) => return refused(error.to_string()),
    };
    if !bench.schema_problems.is_empty() {
        return refused(bench.schema_problems.join(" ; "));
    }
    if !bench.script_errors.is_empty() {
        let text = |value: &Json| value.as_str().unwrap_or_default().to_owned();
        let problems = bench.script_errors.iter().map(|error| {
            let (script, message) = (text(&error["script"]), text(&error["message"]));
            format!(
                "script @{script} {}:{} : {message}",
                error["line"], error["column"]
            )
        });
        return refused(problems.collect::<Vec<_>>().join(" ; "));
    }
    let storage = MemoryStorage::new();
    let engine = bench
        .load(&request.script)
        .and_then(|config| WorkflowsConfig::new().with(config))
        .map(|configs| Engine::new(configs, storage.clone()));
    let engine = match engine {
        Ok(engine) => engine,
        Err(error) => return refused(error.to_string()),
    };
    let steps = request.events.iter().map(|event| step(&engine, event));
    let steps: Vec<_> = steps.collect();
    let workflows: Vec<_> = storage.workflows().iter().map(show_workflow).collect();
    json!({"ok": true, "steps": steps, "workflows": workflows})
}

fn step(engine: &Engine, event: &Map<String, Json>) -> Json {
    let name = event.get("Name").cloned().unwrap_or_else(|| "?".into());
    let contexts = match engine.evaluate(event.clone().into()) {
        Ok(contexts) => contexts,
        Err(error) => return json!({"event": name, "error": describe(&error)}),
    };
    let impacted: Vec<_> = contexts
        .iter()
        .map(|ctx| {
            let actions: Vec<_> = ctx
                .event
                .actions
                .iter()
                .map(|a| json!({"name": a.name, "kind": a.kind, "message": a.execute_message}))
                .collect();
            json!({
                "workflow": ctx.workflow.workflow_name,
                "external_id": ctx.workflow.external_id,
                "from_state": ctx.event.from_state,
                "to_state": ctx.event.to_state,
                "actions": actions,
                "log": ctx.functional_log,
            })
        })
        .collect();
    json!({"event": name, "impacted": impacted})
}

fn show_workflow(workflow: &Workflow) -> Json {
    let events: Vec<_> = workflow
        .events
        .iter()
        .map(|event| {
            json!({
                "name": event.name,
                "from": event.from_state,
                "to": event.to_state,
                "integration_date": event.integration_date.map(|date| date.to_string()),
            })
        })
        .collect();
    // Une instance par SWITCH, avec l'événement qui l'a créée.
    let states: Vec<_> = workflow
        .states
        .iter()
        .map(|state| {
            json!({
                "name": state.name,
                "uuid": state.uuid.to_string(),
                "creation_date": state.creation_date.map(|date| date.to_string()),
                "event_id": state.event_id.map(|id| id.to_string()),
            })
        })
        .collect();
    json!({
        "workflow": workflow.workflow_name,
        "external_id": workflow.external_id,
        "state": workflow.current_state(),
        "extended_datas": workflow.extended_datas,
        "events": events,
        "states": states,
    })
}

// ----- aperçu d'artefact -----

pub(crate) fn artifact_preview(request: &ArtifactPreviewRequest) -> Json {
    match preview(request) {
        Ok(value) => json!({"ok": true, "value": value}),
        Err(error) => {
            let error_message = error.to_string();
            json!({"ok": false, "error": error_message, "errors": error.details()})
        }
    }
}

fn preview(request: &ArtifactPreviewRequest) -> Result<Json> {
    let refused = |message: String| Error::new(ErrorKind::Artifact, message);
    let bench = Workbench::new(&request.settings, &request.script)?;
    if !bench.schema_problems.is_empty() {
        return Err(refused(bench.schema_problems.join(" ; ")));
    }
    if let Some(first) = bench.script_errors.first() {
        let text = |key: &str| first[key].as_str().unwrap_or_default().to_owned();
        return Err(refused(format!(
            "script @{} : {}",
            text("script"),
            text("message")
        )));
    }
    let config = bench.load(&request.script)?;
    if !config.artifacts.contains_key(&request.artifact) {
        return Err(refused(format!(
            "artefact '{}' non déclaré",
            request.artifact
        )));
    }
    // Un workflow fraîchement entré dans l'état demandé.
    let event = parse_incoming_event(request.event.clone().into())?;
    let clock = Clock::system();
    let workflow = Workflow::new(&config.name, config.version, &event.external_id);
    let entered = (!request.state.is_empty()).then(|| StateInstance {
        name: request.state.clone(),
        uuid: event.uuid,
        creation_date: Some(clock.now()),
        event_id: Some(event.uuid),
        extended_datas: Map::new(),
    });
    let mut ctx = RunContext::new(workflow, event, clock);
    ctx.pending_states.extend(entered);
    produce_artifact(
        &config,
        &request.artifact,
        &bench.scripts,
        &ctx,
        &request.state,
    )
}
