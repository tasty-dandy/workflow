//! Langage `expression` des scripts de règles (fichiers `.expr`).
//!
//! Une donnée imprévue ne fait pas échouer l'événement : une valeur absente
//! vaut `NULL`, une comparaison d'ordre impossible est fausse, un calcul
//! impossible donne `NULL`, et `AND`, `OR`, `NOT` lisent `NULL` comme faux.
//! Une date ISO 8601 d'un document se compare à `NOW()`.

use serde_json::{Number, Value as Json};

use super::ast::{At, BinaryOperator, Expression};
use super::parser::parse_expression;
use crate::error::{Error, ErrorKind, Result};
use crate::model::RunContext;
use crate::script::{CompiledScript, Script, ScriptBinding, ScriptLanguage};
use crate::text;
use crate::value::{Args, Num, Value};

/// Nom du langage.
pub const EXPRESSION_LANGUAGE: &str = "expression";

pub(crate) struct ExpressionLanguage;

impl ScriptLanguage for ExpressionLanguage {
    fn name(&self) -> &str {
        EXPRESSION_LANGUAGE
    }

    fn extensions(&self) -> &[&str] {
        &["expr"]
    }

    fn check(&self, script: &Script) -> Result<()> {
        parse(script).map(drop)
    }

    fn compile(&self, script: &Script, binding: &ScriptBinding<'_>) -> Result<CompiledScript> {
        let expression = compile(parse(script)?, binding)?;
        Ok(std::sync::Arc::from(expression))
    }
}

fn parse(script: &Script) -> Result<Expression> {
    parse_expression(&script.source, &script.origin).map_err(|errors| {
        let details: Vec<_> = errors.iter().map(ToString::to_string).collect();
        let message = format!(
            "{} syntax error(s) in script {}: {}",
            errors.len(),
            text::repr(&script.origin),
            details.join("; ")
        );
        Error::syntax(message, errors)
    })
}

type Compiled = Box<dyn Fn(&RunContext, &Args) -> Result<Value> + Send + Sync>;

fn compile(expression: Expression, binding: &ScriptBinding<'_>) -> Result<Compiled> {
    Ok(match expression {
        Expression::Literal(value) => constant(value),
        Expression::Path(At { node, position }) => {
            let path = binding.path(&node.raw, position)?;
            Box::new(move |ctx, _| path.resolve(ctx))
        }
        Expression::Name(name) => identifier(name, binding)?,
        Expression::Call(call) => function(call, binding)?,
        Expression::Negate(inner) => {
            let inner = compile(*inner, binding)?;
            Box::new(move |ctx, args| {
                let zero = Json::from(0).into();
                Ok(arithmetic(
                    BinaryOperator::Subtract,
                    &zero,
                    &inner(ctx, args)?,
                ))
            })
        }
        Expression::Binary(operator, left, right) => {
            let (left, right) = (compile(*left, binding)?, compile(*right, binding)?);
            binary(operator, left, right)
        }
        Expression::In {
            subject,
            choices,
            negated,
        } => {
            let subject = compile(*subject, binding)?;
            let choices = compile_all(choices, binding)?;
            Box::new(move |ctx, args| {
                let value = subject(ctx, args)?;
                for choice in &choices {
                    if choice(ctx, args)? == value {
                        return Ok((!negated).into());
                    }
                }
                Ok(negated.into())
            })
        }
        Expression::IsNull { subject, negated } => {
            let subject = compile(*subject, binding)?;
            Box::new(move |ctx, args| Ok((subject(ctx, args)?.is_null() != negated).into()))
        }
        Expression::Not(inner) => {
            let inner = compile(*inner, binding)?;
            Box::new(move |ctx, args| Ok((!inner(ctx, args)?.is_truthy()).into()))
        }
    })
}

fn compile_all(items: Vec<Expression>, binding: &ScriptBinding<'_>) -> Result<Vec<Compiled>> {
    items
        .into_iter()
        .map(|item| compile(item, binding))
        .collect()
}

fn constant(value: Json) -> Compiled {
    Box::new(move |_, _| Ok(value.clone().into()))
}

fn binary(operator: BinaryOperator, left: Compiled, right: Compiled) -> Compiled {
    use BinaryOperator as Op;
    match operator {
        Op::And => Box::new(move |ctx, args| {
            Ok((left(ctx, args)?.is_truthy() && right(ctx, args)?.is_truthy()).into())
        }),
        Op::Or => Box::new(move |ctx, args| {
            Ok((left(ctx, args)?.is_truthy() || right(ctx, args)?.is_truthy()).into())
        }),
        Op::Add | Op::Subtract | Op::Multiply | Op::Divide => Box::new(move |ctx, args| {
            Ok(arithmetic(operator, &left(ctx, args)?, &right(ctx, args)?))
        }),
        _ => Box::new(move |ctx, args| {
            let (left, right) = (left(ctx, args)?, right(ctx, args)?);
            Ok(match operator {
                Op::Equal => left == right,
                Op::NotEqual => left != right,
                Op::Less => left < right,
                Op::LessEqual => left <= right,
                Op::Greater => left > right,
                _ => left >= right,
            }
            .into())
        }),
    }
}

/// Un paramètre de la règle masque une constante homonyme. Un nom inconnu
/// est refusé : une faute de frappe deviendrait sinon un texte.
fn identifier(name: At<String>, binding: &ScriptBinding<'_>) -> Result<Compiled> {
    let At {
        node: name,
        position,
    } = name;
    if binding.parameters.contains_key(&name) {
        return Ok(Box::new(move |_, args| {
            Ok(args.get(&name).cloned().unwrap_or(Value::NULL))
        }));
    }
    let constants = &binding.document.constants;
    if let Some(value) = constants.get(&name) {
        return Ok(constant(value.clone()));
    }
    Err(binding.error(
        ErrorKind::InvalidArgumentName,
        position,
        &format!(
            "unknown identifier {}; parameters: {}, constants: {} (text literals take quotes)",
            text::repr(&name),
            text::sorted_names(binding.parameters.keys()),
            text::sorted_names(constants.keys())
        ),
    ))
}

type Function = fn(&RunContext, &[Value]) -> Value;

/// Fonctions disponibles : nom, nombre d'arguments, calcul.
const FUNCTIONS: [(&str, usize, Function); 6] = [
    ("CONTAINS", 2, |_, args| contains(&args[0], &args[1]).into()),
    ("DAYS_BETWEEN", 2, |_, args| between(args, 86_400.0)),
    ("HOURS_BETWEEN", 2, |_, args| between(args, 3_600.0)),
    ("LENGTH", 1, |_, args| length(&args[0])),
    ("MINUTES_BETWEEN", 2, |_, args| between(args, 60.0)),
    ("NOW", 0, |ctx, _| ctx.clock.now().into()),
];

fn function(call: At<(String, Vec<Expression>)>, binding: &ScriptBinding<'_>) -> Result<Compiled> {
    let At {
        node: (name, arguments),
        position,
    } = call;
    let upper = name.to_uppercase();
    let Some((_, arity, function)) = FUNCTIONS.into_iter().find(|f| f.0 == upper) else {
        return Err(binding.error(
            ErrorKind::InvalidMethodReference,
            position,
            &format!(
                "unknown function {}; available: {}",
                text::repr(&name),
                text::names(FUNCTIONS.map(|f| f.0))
            ),
        ));
    };
    let arguments = compile_all(arguments, binding)?;
    if arguments.len() != arity {
        return Err(binding.error(
            ErrorKind::InvalidArgumentValue,
            position,
            &format!(
                "function {upper} expects {arity} argument(s), got {}",
                arguments.len()
            ),
        ));
    }
    Ok(Box::new(move |ctx, args| {
        let values = arguments
            .iter()
            .map(|argument| argument(ctx, args))
            .collect::<Result<Vec<_>>>()?;
        Ok(function(ctx, &values))
    }))
}

fn between(args: &[Value], unit: f64) -> Value {
    let dates = args[0].as_moment().zip(args[1].as_moment());
    dates
        .and_then(|(start, end)| start.seconds_until(&end))
        .map_or(Value::NULL, |seconds| Value::number(seconds / unit))
}

fn length(value: &Value) -> Value {
    let length = match value {
        Value::Json(Json::String(text)) => text.chars().count(),
        Value::Json(Json::Array(items)) => items.len(),
        Value::Json(Json::Object(map)) => map.len(),
        _ => return Value::NULL,
    };
    Json::from(length).into()
}

fn contains(container: &Value, item: &Value) -> bool {
    let item_text = match item {
        Value::Json(Json::String(text)) => Some(text),
        _ => None,
    };
    match container {
        Value::Json(Json::String(text)) => item_text.is_some_and(|item| text.contains(item)),
        Value::Json(Json::Object(map)) => item_text.is_some_and(|item| map.contains_key(item)),
        Value::Json(Json::Array(items)) => items
            .iter()
            .any(|element| Value::from(element.clone()) == *item),
        _ => false,
    }
}

fn arithmetic(operator: BinaryOperator, left: &Value, right: &Value) -> Value {
    use BinaryOperator as Op;
    let (Value::Json(left), Value::Json(right)) = (left, right) else {
        return Value::NULL;
    };
    match (operator, left, right) {
        (Op::Add, Json::String(a), Json::String(b)) => return Json::from(format!("{a}{b}")).into(),
        (Op::Add, Json::Array(a), Json::Array(b)) => {
            return Json::from([a.as_slice(), b].concat()).into();
        }
        _ => {}
    }
    let Some((a, b)) = Num::of(left).zip(Num::of(right)) else {
        return Value::NULL;
    };
    if let (Num::Int(a), Num::Int(b)) = (a, b) {
        let exact = match operator {
            Op::Add => a.checked_add(b),
            Op::Subtract => a.checked_sub(b),
            Op::Multiply => a.checked_mul(b),
            _ => None,
        };
        if let Some(number) = exact.and_then(Number::from_i128) {
            return Json::Number(number).into();
        }
    }
    let (a, b) = (a.float(), b.float());
    match operator {
        Op::Add => Value::number(a + b),
        Op::Subtract => Value::number(a - b),
        Op::Multiply => Value::number(a * b),
        Op::Divide if b != 0.0 => Value::number(a / b),
        _ => Value::NULL,
    }
}
