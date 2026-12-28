//! API de la page de test, exécutée dans le navigateur.
//!
//! Mêmes chemins et mêmes documents JSON que le serveur Python d'origine :
//! c'est ce qui permet de garder ses composants, et de comparer les deux
//! moteurs cas par cas.

mod api;
mod functions;
mod symbols;

use serde::de::DeserializeOwned;
use serde_json::Value as Json;

/// Traite un appel ; `Err` décrit une requête refusée.
pub fn handle(path: &str, body: &str) -> Result<Json, String> {
    match path {
        "api/base-event-schema" => Ok(urban_workflow::base_event_schema().document().clone()),
        "api/base-state-schema" => Ok(urban_workflow::base_state_schema().document().clone()),
        "api/analyze" => Ok(api::analyze(&read(body)?)),
        "api/diagram" => Ok(api::diagram(&read(body)?)),
        "api/generate" => Ok(api::generate(&read(body)?)),
        "api/simulate" => Ok(api::simulate(&read(body)?)),
        "api/artifact-preview" => Ok(api::artifact_preview(&read(body)?)),
        _ => Err(format!("chemin inconnu : {path}")),
    }
}

fn read<T: DeserializeOwned>(body: &str) -> Result<T, String> {
    serde_json::from_str(body).map_err(|error| format!("requête illisible : {error}"))
}

/// Point d'entrée JavaScript.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn call(path: &str, body: &str) -> Result<String, String> {
    handle(path, body).map(|response| response.to_string())
}
