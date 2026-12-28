//! Compare le moteur Rust aux réponses enregistrées de la version Python
//! (voir `tools/golden/README.md`).

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Map, Value as Json, json};
use urban_workflow_playground_web::handle;

fn regex(source: &str) -> Regex {
    Regex::new(source).unwrap_or_else(|error| panic!("{error}"))
}

static UUID: LazyLock<Regex> =
    LazyLock::new(|| regex("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"));
static DATE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?([+-]\d\d:\d\d)?"));
static SYNTAX: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"mismatched|extraneous|missing .* at |no viable|token recognition|attendu")
});
static LOG: LazyLock<Regex> = LazyLock::new(|| regex(r"(?s)^(\w+)\(.*\) (->|!!) (.*)$"));

/// Même normalisation que `tools/golden/build.py`.
fn normalize(value: Json, known: &str) -> Json {
    match value {
        Json::String(text) => {
            let keep = |mark: &'static str| {
                move |found: &Captures<'_>| {
                    if known.contains(&found[0]) {
                        found[0].to_owned()
                    } else {
                        mark.to_owned()
                    }
                }
            };
            let text = UUID.replace_all(&text, keep("<uuid>"));
            DATE.replace_all(&text, keep("<date>")).into_owned().into()
        }
        Json::Array(items) => items.into_iter().map(|i| normalize(i, known)).collect(),
        Json::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                let item = match (key.as_str(), item) {
                    ("native_scripts" | "jslt_functions", _) => continue,
                    ("errors", Json::Array(items)) => errors(items),
                    ("error", _) => "<erreur>".into(),
                    ("log", Json::Array(lines)) => lines.into_iter().map(log).collect(),
                    (_, item) => item,
                };
                out.insert(key, normalize(item, known));
            }
            out.into()
        }
        other => other,
    }
}

/// Textes propres à une bibliothèque ou à un langage.
fn own_words(mut entry: Json) -> Json {
    let message = entry["message"].as_str().unwrap_or_default();
    let message = match message.split_once(" : ") {
        Some((schema, rest)) if schema.starts_with("schéma '") && !rest.contains("appartien") => {
            format!("{schema} : <erreur>")
        }
        _ => message.replace("fonction Rust fournie par la page", "<fonction native>"),
    };
    entry["message"] = message.into();
    entry
}

fn errors(entries: Vec<Json>) -> Json {
    // Un aperçu d'artefact liste ses violations en simples textes : seul le
    // champ fautif se compare, le reste vient de la bibliothèque de schémas.
    let entries: Vec<_> = entries
        .into_iter()
        .map(|entry| match entry {
            Json::String(message) => json!({"message": message.split(": ").next()}),
            entry => entry,
        })
        .collect();
    let is_syntax = |entry: &Json| {
        entry["message"]
            .as_str()
            .is_some_and(|m| SYNTAX.is_match(m))
    };
    match entries.first() {
        Some(first) if entries.iter().any(is_syntax) => {
            json!([{"line": first["line"], "column": first["column"]}])
        }
        _ => entries.into_iter().map(own_words).collect(),
    }
}

fn log(line: Json) -> Json {
    let text = line.as_str().unwrap_or_default();
    match LOG.captures(text) {
        Some(found) if &found[2] == "!!" => format!("{} !! <erreur>", &found[1]).into(),
        Some(found) => format!("{} -> {}", &found[1], &found[3]).into(),
        None => line,
    }
}

fn differences(path: &str, expected: &Json, actual: &Json, out: &mut Vec<String>) {
    match (expected, actual) {
        (Json::Object(a), Json::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                let null = &Json::Null;
                let (a, b) = (a.get(key).unwrap_or(null), b.get(key).unwrap_or(null));
                differences(&format!("{path}.{key}"), a, b, out);
            }
        }
        (Json::Array(a), Json::Array(b)) if a.len() == b.len() => {
            for (index, (a, b)) in a.iter().zip(b).enumerate() {
                differences(&format!("{path}[{index}]"), a, b, out);
            }
        }
        _ if expected == actual => {}
        _ => out.push(format!(
            "{path}\n    python : {expected}\n    rust   : {actual}"
        )),
    }
}

#[test]
fn same_answers_as_the_python_version() {
    let cases: Vec<Json> = serde_json::from_str(include_str!("golden.json"))
        .unwrap_or_else(|error| panic!("golden.json : {error}"));
    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let path = case["path"].as_str().unwrap_or_default();
        let body = case["body"].to_string();
        let actual = handle(path, &body).unwrap_or_else(|error| json!({"refused": error}));
        let mut found = Vec::new();
        differences("", &case["expected"], &normalize(actual, &body), &mut found);
        if !found.is_empty() {
            failures.push(format!(
                "#{index} {} {path}\n  {}",
                case["name"],
                found.join("\n  ")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} cas sur {} diffèrent :\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
