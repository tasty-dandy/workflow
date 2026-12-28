//! Fonctions Rust fournies par la page, comme le ferait une application par
//! `ScriptRegistry::add_function`. Un workflow les référence comme tout
//! script : `DEFINE RULE … AS @iban_valide`.
//!
//! Elles montrent ce qu'une expression ne sait pas écrire. Une donnée
//! absente ou mal formée donne `false`, jamais une erreur.

use serde_json::{Value as Json, json};
use urban_workflow::urban_json::FunctionRegistry;
use urban_workflow::{Args, Result, RunContext, ScriptRegistry};

type Function = fn(&RunContext, &Args) -> bool;

pub(crate) struct NativeFunction {
    pub name: &'static str,
    pub params: &'static [&'static str],
    doc: &'static str,
    function: Function,
}

const SOURCE: &str = include_str!("functions.rs");

pub(crate) const FUNCTIONS: [NativeFunction; 3] = [
    NativeFunction {
        name: "iban_valide",
        params: &["iban"],
        doc: "Vrai si `iban` a une clé de contrôle correcte (ISO 13616, modulo 97).",
        function: iban_valide,
    },
    NativeFunction {
        name: "email_valide",
        params: &["adresse"],
        doc: "Vrai si `adresse` a la forme d'une adresse électronique.",
        function: email_valide,
    },
    NativeFunction {
        name: "jours_ouvres_depuis",
        params: &["depuis", "jours"],
        doc: "Vrai si au moins `jours` jours ouvrés (lundi→vendredi) se sont écoulés entre \
              `depuis` et maintenant (horloge du moteur).",
        function: jours_ouvres_depuis,
    },
];

fn iban_valide(_: &RunContext, args: &Args) -> bool {
    let Some(iban) = args.str("iban") else {
        return false;
    };
    let compact = iban.replace(' ', "").to_uppercase();
    let bytes = compact.as_bytes();
    let well_formed = (15..=34).contains(&bytes.len())
        && bytes[..2].iter().all(u8::is_ascii_uppercase)
        && bytes[2..4].iter().all(u8::is_ascii_digit)
        && bytes.iter().all(u8::is_ascii_alphanumeric);
    if !well_formed {
        return false;
    }
    // Les 4 premiers caractères passent à la fin, chaque lettre devient un
    // nombre (A=10 … Z=35) : l'IBAN est valide si le tout vaut 1 modulo 97.
    let rearranged = compact[4..].chars().chain(compact[..4].chars());
    let remainder = rearranged
        .filter_map(|c| c.to_digit(36))
        .fold(0, |r, d| (r * if d < 10 { 10 } else { 100 } + d) % 97);
    remainder == 1
}

fn email_valide(_: &RunContext, args: &Args) -> bool {
    let Some((local, domain)) = args.str("adresse").and_then(|a| a.trim().split_once('@')) else {
        return false;
    };
    let plain =
        |text: &str| !text.is_empty() && !text.contains(|c: char| c == '@' || c.is_whitespace());
    let Some((host, extension)) = domain.rsplit_once('.') else {
        return false;
    };
    plain(local)
        && plain(host)
        && extension.len() >= 2
        && extension.chars().all(|c| c.is_ascii_alphabetic())
}

fn jours_ouvres_depuis(ctx: &RunContext, args: &Args) -> bool {
    let (Some(depuis), Some(jours)) = (args.moment("depuis"), args.i64("jours")) else {
        return false;
    };
    let today = ctx.clock.now().local().date();
    let mut day = depuis.local().date();
    let mut count = 0;
    while day < today && count < jours {
        let Ok(next) = day.tomorrow() else {
            break;
        };
        day = next;
        if day.weekday().to_monday_one_offset() <= 5 {
            count += 1;
        }
    }
    count >= jours
}

pub(crate) fn register(registry: &mut ScriptRegistry) -> Result<()> {
    for native in &FUNCTIONS {
        let params: Vec<String> = native.params.iter().map(|&p| p.to_owned()).collect();
        registry.add_function(native.name, params, native.function)?;
    }
    Ok(())
}

/// Catalogue pour la vue Scripts : nom, paramètres, documentation, source.
pub(crate) fn describe() -> Json {
    let describe = |native: &NativeFunction| {
        let head = format!("fn {}(", native.name);
        let source = SOURCE.find(&head).map_or("", |start| {
            let rest = &SOURCE[start..];
            rest.find("\n}\n").map_or(rest, |end| &rest[..end + 2])
        });
        json!({
            "name": native.name,
            "language": "rust",
            "params": native.params,
            "doc": native.doc,
            "source": source,
        })
    };
    FUNCTIONS.iter().map(describe).collect()
}

/// Fonctions d'urban-json, pour compléter les scripts jslt.
pub(crate) fn jslt_catalogue() -> Json {
    let functions = FunctionRegistry::builtin().iter();
    functions
        .map(|function| {
            let params: Vec<_> = function.parameters.iter().map(|p| &p.name).collect();
            json!({
                "name": function.name,
                "params": params,
                "returns": function.returns,
                "doc": function.description,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use urban_workflow::{Clock, IncomingEvent, Moment, Workflow};

    fn call(function: Function, args: &[(&str, Json)]) -> bool {
        let now = Moment::parse("2026-11-09T10:00:00Z").unwrap_or_else(Moment::now);
        let event = IncomingEvent::new("E", "");
        let ctx = RunContext::new(Workflow::new("W", 1, ""), event, Clock::fixed(now));
        let args = args
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone().into()));
        function(&ctx, &args.collect())
    }

    #[test]
    fn iban() {
        for (iban, valid) in [
            (json!("FR76 3000 6000 0112 3456 7890 189"), true),
            (json!("FR76 3000 6000 0112 3456 7890 188"), false),
            (json!("FR76"), false),
            (json!("FRé6 3000 6000 0112 3456"), false),
            (json!(12), false),
        ] {
            assert_eq!(
                call(iban_valide, &[("iban", iban.clone())]),
                valid,
                "{iban}"
            );
        }
    }

    #[test]
    fn email() {
        for (address, valid) in [
            ("a.b@exemple.fr", true),
            ("a@b", false),
            ("a@b@c.fr", false),
            ("a b@c.fr", false),
            ("@c.fr", false),
        ] {
            assert_eq!(
                call(email_valide, &[("adresse", address.into())]),
                valid,
                "{address}"
            );
        }
    }

    #[test]
    fn working_days() {
        // Du vendredi 6 au lundi 9 novembre 2026 : un jour ouvré.
        let since = |days: i64| {
            let args = [("depuis", json!("2026-11-06")), ("jours", json!(days))];
            call(jours_ouvres_depuis, &args)
        };
        assert!(since(1));
        assert!(!since(2));
    }

    #[test]
    fn sources_are_shown() {
        let catalogue = describe();
        assert_eq!(catalogue.as_array().map(Vec::len), Some(3));
        for entry in catalogue.as_array().into_iter().flatten() {
            assert!(
                entry["source"].as_str().is_some_and(|s| s.ends_with("\n}")),
                "{entry}"
            );
        }
    }
}
