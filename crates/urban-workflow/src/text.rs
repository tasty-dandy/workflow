//! Texte des valeurs JSON, au format de la version Python du moteur.
//!
//! L'empreinte anti-doublon et les filtres `MATCHING` portent sur le texte
//! d'une valeur. Reprendre la même écriture (`True`, `None`, `1.0`…) garde
//! les empreintes déjà stockées comparables d'une version à l'autre.

use serde_json::Value as Json;

/// `str(valeur)`.
pub(crate) fn display(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        other => repr_json(other),
    }
}

/// `repr(valeur)` d'une valeur JSON.
pub(crate) fn repr_json(value: &Json) -> String {
    match value {
        Json::Null => "None".into(),
        Json::Bool(true) => "True".into(),
        Json::Bool(false) => "False".into(),
        Json::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() => repr_float(float),
            _ => number.to_string(),
        },
        Json::String(text) => repr(text),
        Json::Array(items) => {
            let items: Vec<_> = items.iter().map(repr_json).collect();
            format!("[{}]", items.join(", "))
        }
        Json::Object(map) => {
            let items: Vec<_> = map
                .iter()
                .map(|(key, item)| format!("{}: {}", repr(key), repr_json(item)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

fn repr_float(value: f64) -> String {
    let magnitude = value.abs();
    if value == 0.0 || (1e-4..1e16).contains(&magnitude) {
        // Écriture décimale la plus courte ; un entier garde son « .0 ».
        return format!("{value:?}");
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((mantissa, exponent)) => {
            let (sign, digits) = match exponent.strip_prefix('-') {
                Some(digits) => ('-', digits),
                None => ('+', exponent),
            };
            format!("{mantissa}e{sign}{digits:0>2}")
        }
        None => text,
    }
}

/// `repr(texte)` : entre apostrophes, ou entre guillemets si le texte
/// contient une apostrophe et pas de guillemet.
pub(crate) fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (0x7f..=0xa0).contains(&(c as u32)) => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Liste de noms : `['a', 'b']`.
pub(crate) fn names<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> String {
    let items: Vec<_> = items.into_iter().map(|item| repr(item.as_ref())).collect();
    format!("[{}]", items.join(", "))
}

/// Comme [`names`], triée.
pub(crate) fn sorted_names<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> String {
    let mut items: Vec<String> = items.into_iter().map(|s| s.as_ref().to_owned()).collect();
    items.sort_unstable();
    names(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn python_text_of_values() {
        assert_eq!(display(&json!("l'été")), "l'été");
        assert_eq!(display(&json!(null)), "None");
        assert_eq!(
            display(&json!([true, 1, 1.0, "l'été", {"a": "x"}])),
            "[True, 1, 1.0, \"l'été\", {'a': 'x'}]"
        );
        assert_eq!(display(&json!(1e16)), "1e+16");
        assert_eq!(display(&json!(1.5e-7)), "1.5e-07");
        assert_eq!(display(&json!(0.0001)), "0.0001");
    }
}
