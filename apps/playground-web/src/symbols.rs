//! Symboles d'un script, pour l'aide à la saisie de l'éditeur.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value as Json, json};
use urban_workflow::{
    FunctionKind, SchemaRegistry, WorkflowConfig, base_event_schema, base_state_schema,
};

fn pattern(source: &str) -> Regex {
    // Motifs constants, couverts par les tests : un motif invalide ne
    // correspondrait à rien.
    Regex::new(source).unwrap_or_else(|error| panic!("{source}: {error}"))
}

macro_rules! patterns {
    ($($name:ident = $source:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| pattern($source));)*
    };
}

// Repli pendant la frappe, quand le script ne compile pas : c'est justement
// là que l'éditeur doit connaître les noms déclarés.
patterns! {
    EVENT = r"(?i)\bDEFINE\s+EVENT\s+(\w+)";
    EVENT_SCHEMA = r"(?i)\bDEFINE\s+EVENT\s+(\w+)(?:\s*'(?:[^']|'')*')?\s+AS\s+@(\w+)";
    STATE_SCHEMA = r"(?i)\bDEFINE\s+STATE\s+(\w+)(?:\s*'(?:[^']|'')*')?\s+AS\s+@(\w+)";
    RULE = r"(?i)\bDEFINE\s+RULE\s+(\w+)\s*\(([^)]*)\)";
    ACTION = r"(?i)\bDEFINE\s+ACTION\s+(\w+)\s*\(([^)]*)\)";
    RULE_SCRIPT = r"\bDEFINE\s+RULE\s+(\w+)\s*\([^)]*\)\s*(?:'(?:[^']|'')*')?\s*AS\s+@([\w.]+)";
    ACTION_SCRIPT = r"\bDEFINE\s+ACTION\s+(\w+)\s*\([^)]*\)\s*(?:'(?:[^']|'')*')?\s*AS\s+@([\w.]+)";
    ARTIFACT = r"\bDEFINE\s+ARTIFACT\s+(\w+)\s*(?:'((?:[^']|'')*)')?\s*(?:AS\s+@([\w.]+)\s*)?(?:USING\s+@([\w.]+))?";
    CONST = r"(?i)\bDEFINE\s+CONST\s+(\w+)";
    STATE = r"(?i)\bDEFINE\s+STATE\s+(\w+)";
    PARAMETER = r"(?i)(TEXT|INTEGER|DECIMAL)\s+(\w+)";
}

fn names(pattern: &Regex, script: &str) -> BTreeSet<String> {
    let found = pattern.captures_iter(script);
    found.map(|captures| captures[1].to_owned()).collect()
}

fn pairs(pattern: &Regex, script: &str) -> BTreeMap<String, String> {
    let found = pattern.captures_iter(script);
    found
        .map(|captures| (captures[1].to_owned(), captures[2].to_owned()))
        .collect()
}

/// Règles évaluées par un script : elles n'ont pas à être simulées.
pub(crate) fn scripted_rules(script: &str) -> BTreeSet<String> {
    names(&RULE_SCRIPT, script)
}

pub(crate) fn from_text(script: &str) -> Map<String, Json> {
    let functions = |pattern: &Regex, references: &Regex| -> Json {
        let references = pairs(references, script);
        let found = pattern.captures_iter(script);
        found
            .map(|captures| {
                let parameters = PARAMETER.captures_iter(&captures[2]);
                let parameters: Vec<_> = parameters
                    .map(|p| json!({"name": p[2], "type": p[1].to_uppercase()}))
                    .collect();
                json!({
                    "name": captures[1],
                    "params": parameters,
                    "script": references.get(&captures[1]).map_or("", String::as_str),
                })
            })
            .collect()
    };
    let artifacts: Vec<_> = ARTIFACT
        .captures_iter(script)
        .map(|captures| {
            let group = |index| captures.get(index).map_or("", |found| found.as_str());
            json!({
                "name": group(1),
                "label": group(2).replace("''", "'"),
                "schema_ref": group(3),
                "script": group(4),
            })
        })
        .collect();
    object(json!({
        "events": names(&EVENT, script),
        "rules": functions(&RULE, &RULE_SCRIPT),
        "actions": functions(&ACTION, &ACTION_SCRIPT),
        "artifacts": artifacts,
        "constants": names(&CONST, script),
        "states": names(&STATE, script),
        "event_schema_refs": pairs(&EVENT_SCHEMA, script),
        "state_schema_refs": pairs(&STATE_SCHEMA, script),
    }))
}

pub(crate) fn from_config(config: &WorkflowConfig, script: &str) -> Map<String, Json> {
    // Le chargement ajoute les événements seulement utilisés : le texte dit
    // lesquels sont déclarés.
    let declared_in_text = names(&EVENT, script);
    let functions = |kind: FunctionKind| -> Json {
        let functions = config.functions.values().filter(|f| f.kind == kind);
        functions
            .map(|function| {
                let parameters: Vec<_> = function
                    .parameters
                    .iter()
                    .map(|(name, kind)| json!({"name": name, "type": kind.as_str()}))
                    .collect();
                json!({
                    "name": function.name,
                    "params": parameters,
                    "comment": function.label,
                    "script": function.script_ref,
                })
            })
            .collect()
    };
    let events: Vec<_> = config
        .events
        .values()
        .filter(|event| !is_technical(&event.name))
        .map(|event| {
            json!({
                "name": event.name,
                "label": event.label,
                "schema_ref": event.schema_ref,
                "unique": event.dedup_keys,
                "declared": declared_in_text.contains(&event.name),
            })
        })
        .collect();
    let artifacts: Vec<_> = config
        .artifacts
        .values()
        .map(|artifact| {
            json!({
                "name": artifact.name,
                "label": artifact.label,
                "schema_ref": artifact.schema_ref,
                "script": artifact.script_ref,
            })
        })
        .collect();
    let constants: Vec<_> = config
        .constants
        .iter()
        .map(|(name, c)| json!({"name": name, "value": c.value, "comment": c.label}))
        .collect();
    let states: Vec<_> = config
        .states
        .values()
        .map(|s| json!({"name": s.name, "label": s.label, "schema_ref": s.schema_ref}))
        .collect();
    object(json!({
        "events": config.events.keys().collect::<BTreeSet<_>>(),
        "event_details": events,
        "rules": functions(FunctionKind::Rule),
        "actions": functions(FunctionKind::Action),
        "artifacts": artifacts,
        "constants": constants,
        "states": config.states.keys().collect::<BTreeSet<_>>(),
        "state_details": states,
    }))
}

pub(crate) fn is_technical(event: &str) -> bool {
    event.starts_with('$') || event.starts_with("__")
}

fn object(value: Json) -> Map<String, Json> {
    match value {
        Json::Object(map) => map,
        _ => Map::new(),
    }
}

/// Objets dont les chemins se complètent dans l'éditeur.
#[derive(Clone, Copy)]
pub(crate) enum Subject {
    Event,
    State,
}

impl Subject {
    fn base(self) -> &'static Map<String, Json> {
        static EMPTY: LazyLock<Map<String, Json>> = LazyLock::new(Map::new);
        let schema = match self {
            Self::Event => base_event_schema(),
            Self::State => base_state_schema(),
        };
        schema.properties().unwrap_or(&EMPTY)
    }

    /// `{nom: schéma}` : selon la configuration, sinon selon le texte.
    fn schema_refs(self, symbols: &Map<String, Json>) -> Vec<(String, String)> {
        let (details, names, references) = match self {
            Self::Event => ("event_details", "events", "event_schema_refs"),
            Self::State => ("state_details", "states", "state_schema_refs"),
        };
        let text = |value: &Json| value.as_str().unwrap_or_default().to_owned();
        let items = |key: &str| {
            symbols
                .get(key)
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
        };
        let detailed: Vec<_> = items(details)
            .map(|detail| (text(&detail["name"]), text(&detail["schema_ref"])))
            .collect();
        if !detailed.is_empty() {
            return detailed;
        }
        let references = symbols.get(references);
        items(names)
            .map(text)
            .filter(|name| !is_technical(name))
            .map(|name| {
                let schema = references.and_then(|found| found.get(&name)).map(text);
                (name, schema.unwrap_or_default())
            })
            .collect()
    }

    /// Chemins proposés pour chaque objet : ceux de son schéma d'abord, puis
    /// ceux du socle.
    pub(crate) fn properties(
        self,
        symbols: &Map<String, Json>,
        schemas: Option<&SchemaRegistry>,
    ) -> Json {
        let mut result = Map::new();
        for (name, reference) in self.schema_refs(symbols) {
            let mut properties = schema_properties(schemas, &reference);
            for (key, value) in self.base() {
                properties
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
            result.insert(name, flatten(&properties).into());
        }
        result.into()
    }

    pub(crate) fn base_paths(self) -> Json {
        flatten(self.base()).into()
    }

    /// Schémas métier qui redéfinissent un champ du socle : leurs
    /// contraintes se contrediraient.
    pub(crate) fn clashes(
        self,
        symbols: &Map<String, Json>,
        schemas: Option<&SchemaRegistry>,
    ) -> Vec<String> {
        let owner = match self {
            Self::Event => "des événements",
            Self::State => "des états",
        };
        let references: BTreeSet<_> = self
            .schema_refs(symbols)
            .into_iter()
            .map(|(_, reference)| reference)
            .collect();
        let mut problems = Vec::new();
        for reference in references {
            let own = schema_properties(schemas, &reference);
            let clash: BTreeSet<_> = own
                .keys()
                .filter(|key| self.base().contains_key(*key))
                .collect();
            if !clash.is_empty() {
                let clash: Vec<_> = clash.into_iter().map(String::as_str).collect();
                problems.push(format!(
                    "schéma '{reference}' : {} appartien(nen)t au socle commun {owner} et ne se \
                     redéfini(ssen)t pas dans un schéma métier",
                    clash.join(", ")
                ));
            }
        }
        problems
    }
}

pub(crate) fn schema_properties(schemas: Option<&SchemaRegistry>, name: &str) -> Map<String, Json> {
    let schema = schemas.and_then(|schemas| schemas.get(name).ok());
    let properties = schema.and_then(|schema| schema.properties());
    properties.cloned().unwrap_or_default()
}

/// Chemins d'un schéma avec leur type : objets (`Client.Pays`) et premier
/// élément des listes (`Lignes[0].Qte`).
pub(crate) fn flatten(properties: &Map<String, Json>) -> Vec<Json> {
    let mut paths = Vec::new();
    descend(properties, "", 0, &mut paths);
    paths
}

fn descend(properties: &Map<String, Json>, prefix: &str, depth: usize, paths: &mut Vec<Json>) {
    if depth > 4 {
        return;
    }
    for (name, schema) in properties {
        let Some(schema) = schema.as_object() else {
            continue;
        };
        let path = format!("{prefix}{name}");
        paths.push(json!({"path": path, "type": kind(schema)}));
        if let Some(inner) = schema.get("properties").and_then(Json::as_object) {
            descend(inner, &format!("{path}."), depth + 1, paths);
        }
        if let Some(items) = schema.get("items").and_then(Json::as_object) {
            paths.push(json!({"path": format!("{path}[0]"), "type": kind(items)}));
            if let Some(inner) = items.get("properties").and_then(Json::as_object) {
                descend(inner, &format!("{path}[0]."), depth + 1, paths);
            }
        }
    }
}

fn kind(schema: &Map<String, Json>) -> String {
    match schema.get("type") {
        Some(Json::String(kind)) => kind.clone(),
        Some(Json::Array(kinds)) => {
            let kinds: Vec<_> = kinds.iter().filter_map(Json::as_str).collect();
            kinds.join("|")
        }
        _ => "any".into(),
    }
}
