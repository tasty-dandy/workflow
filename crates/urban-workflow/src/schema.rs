//! Schémas des événements, des états et des artefacts.
//!
//! Les schémas sont du JSON Schema, en général écrits en YAML. Ils vivent à
//! part des scripts DSL, qui les désignent par leur nom (`AS @nom`).

use std::fmt;
#[cfg(feature = "schemas")]
use std::path::Path;
use std::sync::{Arc, LazyLock};

use indexmap::IndexMap;
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

use crate::error::{Error, ErrorKind, Result};
use crate::text;

static BASE_EVENT: LazyLock<Schema> = LazyLock::new(|| {
    Schema::base(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "urban-workflow base event",
        "type": "object",
        "properties": {
            "Name": {"type": "string", "minLength": 1},
            "Uuid": {"type": "string", "format": "uuid"},
            "ExternalId": {"type": "string"},
            "CreationDate": {"type": "string", "format": "date-time"},
            "EventDate": {"type": "string", "format": "date-time"},
            "DedupKey": {"type": "string", "minLength": 1},
            "IntegrationDate": {
                "type": "string",
                "format": "date-time",
                "readOnly": true,
                "description":
                    "Date d'insertion de l'événement dans le système (posée par le moteur).",
            },
        },
        "required": ["Name"],
    }))
});

static BASE_STATE: LazyLock<Schema> = LazyLock::new(|| {
    Schema::base(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "urban-workflow base state",
        "type": "object",
        "properties": {
            "Name": {"type": "string", "readOnly": true, "description": "Nom de l'état."},
            "Uuid": {
                "type": "string",
                "format": "uuid",
                "readOnly": true,
                "description": "Identité de l'instance (une par SWITCH).",
            },
            "CreationDate": {
                "type": "string",
                "format": "date-time",
                "readOnly": true,
                "description": "Date d'entrée dans l'état.",
            },
            "EventId": {
                "type": "string",
                "format": "uuid",
                "readOnly": true,
                "description": "Uuid de l'événement entrant qui a créé l'état.",
            },
        },
        "required": ["Name"],
    }))
});

/// Socle commun de tout événement, validé en plus de son schéma métier.
pub fn base_event_schema() -> &'static Schema {
    &BASE_EVENT
}

/// Socle commun de toute instance d'état, posé par le moteur au `SWITCH`.
pub fn base_state_schema() -> &'static Schema {
    &BASE_STATE
}

/// Un JSON Schema prêt à valider.
#[derive(Clone)]
pub struct Schema {
    document: Json,
    #[cfg(feature = "schemas")]
    validator: Option<Arc<jsonschema::Validator>>,
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.document.fmt(f)
    }
}

impl Schema {
    fn base(document: Json) -> Self {
        Self::new(document.clone()).unwrap_or(Self {
            document,
            #[cfg(feature = "schemas")]
            validator: None,
        })
    }

    /// Prépare un schéma ; refuse un schéma mal formé.
    pub fn new(document: Json) -> Result<Self> {
        if !document.is_object() {
            return Err(Error::new(
                ErrorKind::Schema,
                "un schéma doit être un objet (mapping)",
            ));
        }
        Ok(Self {
            #[cfg(feature = "schemas")]
            validator: Some(Arc::new(build_validator(&document)?)),
            document,
        })
    }

    /// Lit un schéma écrit en YAML (ou en JSON).
    #[cfg(feature = "schemas")]
    pub fn from_yaml(text: &str) -> Result<Self> {
        let document: Json = serde_saphyr::from_str(text)
            .map_err(|error| Error::new(ErrorKind::Schema, format!("YAML invalide : {error}")))?;
        Self::new(document)
    }

    /// Le document JSON Schema.
    pub fn document(&self) -> &Json {
        &self.document
    }

    /// Les propriétés déclarées au premier niveau.
    pub fn properties(&self) -> Option<&Map<String, Json>> {
        self.document.get("properties")?.as_object()
    }

    /// Valide une valeur ; l'erreur liste toutes les violations.
    #[cfg(feature = "schemas")]
    pub fn validate(&self, value: &Json) -> Result<()> {
        let Some(validator) = &self.validator else {
            return Ok(());
        };
        let errors: Vec<String> = validator
            .iter_errors(value)
            .map(|error| {
                let path = error.instance_path().to_string();
                match path.strip_prefix('/') {
                    Some(path) => format!("{path}: {error}"),
                    None => format!("<racine>: {error}"),
                }
            })
            .collect();
        if errors.is_empty() {
            return Ok(());
        }
        let title = ["title", "$id"]
            .iter()
            .find_map(|key| self.document.get(key)?.as_str())
            .unwrap_or("?");
        Err(Error::new(
            ErrorKind::Schema,
            format!(
                "payload invalide pour le schéma {title} : {}",
                errors.join(" ; ")
            ),
        )
        .with_details(errors))
    }

    /// Sans la fonctionnalité `schemas`, valider est refusé plutôt
    /// qu'ignoré.
    #[cfg(not(feature = "schemas"))]
    pub fn validate(&self, _value: &Json) -> Result<()> {
        Err(Error::new(
            ErrorKind::Schema,
            "la validation des schémas demande la fonctionnalité `schemas` d'urban-workflow",
        ))
    }
}

#[cfg(feature = "schemas")]
fn build_validator(document: &Json) -> Result<jsonschema::Validator> {
    jsonschema::options()
        .should_validate_formats(true)
        // Même lecture des dates que le moteur : une date sans fuseau est
        // acceptée, comme dans les événements entrants.
        .with_format("date-time", |text: &str| {
            crate::moment::Moment::parse(text).is_some()
        })
        .build(document)
        .map_err(|error| Error::new(ErrorKind::Schema, format!("schéma invalide : {error}")))
}

/// SHA-256 des propriétés `keys` d'un document. Une propriété absente compte
/// comme vide.
pub fn dedup_hash<S: AsRef<str>>(keys: &[S], document: &Map<String, Json>) -> String {
    let material: Vec<String> = keys
        .iter()
        .map(|key| {
            let key = key.as_ref();
            let value = document.get(key).map(text::display).unwrap_or_default();
            format!("{key}={value}")
        })
        .collect();
    let digest = Sha256::digest(material.join("|").as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Registre nommé des schémas.
#[derive(Debug, Clone, Default)]
pub struct SchemaRegistry(IndexMap<String, Arc<Schema>>);

impl SchemaRegistry {
    /// Un registre vide.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enregistre un schéma.
    pub fn add(&mut self, name: &str, schema: Schema) -> Result<()> {
        if self.contains(name) {
            return Err(Error::new(
                ErrorKind::DuplicatedName,
                format!("schema {} is already registered", text::repr(name)),
            ));
        }
        self.0.insert(name.to_owned(), Arc::new(schema));
        Ok(())
    }

    /// Enregistre un schéma depuis son texte YAML.
    #[cfg(feature = "schemas")]
    pub fn add_yaml(&mut self, name: &str, text: &str) -> Result<()> {
        self.add(name, Schema::from_yaml(text)?)
    }

    /// Charge un fichier YAML ; le nom du schéma est celui du fichier.
    #[cfg(feature = "schemas")]
    pub fn add_file(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        self.add_yaml(&crate::io::stem(path), &crate::io::read(path)?)
    }

    /// Charge les fichiers `.yaml` d'un répertoire.
    #[cfg(feature = "schemas")]
    pub fn add_directory(&mut self, path: impl AsRef<Path>) -> Result<()> {
        for file in crate::io::files(path.as_ref())? {
            if file
                .extension()
                .is_some_and(|extension| extension == "yaml")
            {
                self.add_file(file)?;
            }
        }
        Ok(())
    }

    /// Vrai si le schéma est enregistré.
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Le schéma `name`.
    pub fn get(&self, name: &str) -> Result<&Arc<Schema>> {
        self.0.get(name).ok_or_else(|| {
            Error::new(
                ErrorKind::UnknownSchema,
                format!(
                    "no schema registered under name {}; known: {}",
                    text::repr(name),
                    text::sorted_names(self.0.keys())
                ),
            )
        })
    }
}
