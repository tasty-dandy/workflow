//! Arbre syntaxique → [`WorkflowConfig`], avec tous les contrôles de
//! chargement : déclarations, arguments, scripts, chemins, états cibles.
//! Chaque erreur commence par sa position.

use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::{Map, Value as Json};

use super::ast::*;
use super::parser::parse_path;
use crate::artifact;
use crate::config::*;
use crate::constants;
use crate::document::DocumentSource;
use crate::error::{Error, ErrorKind, Result};
use crate::registry::RuleRegistry;
use crate::schema::{Schema, SchemaRegistry, base_event_schema, base_state_schema};
use crate::script::{CompiledScript, ParamType, ScriptBinding, ScriptRegistry};
use crate::text;
use crate::value::{ArgumentValue, ArtifactPath, ContextRef, DocumentPath, Producer, Segment};

/// Registres de l'application. Un registre absent laisse les références
/// `@nom` correspondantes sans résolution.
pub(crate) struct Registries<'a> {
    pub rules: &'a RuleRegistry,
    pub schemas: Option<&'a SchemaRegistry>,
    pub scripts: Option<&'a ScriptRegistry>,
}

/// Compile un script, précédé des fragments qu'il inclut.
pub(crate) fn compile(
    registries: Registries<'_>,
    fragments: &[(&str, &Script)],
    filename: &str,
    script: &Script,
) -> Result<WorkflowConfig> {
    let mut compiler = Compiler::new(registries, filename);
    for (fragment_name, fragment) in fragments {
        compiler.filename = fragment_name;
        compiler.declare(fragment)?;
    }
    compiler.filename = filename;
    compiler.full(script)?;
    Ok(compiler.config)
}

/// Compile les seules déclarations d'un fragment.
pub(crate) fn declarations(
    registries: Registries<'_>,
    filename: &str,
    fragment: &Script,
) -> Result<WorkflowConfig> {
    let mut compiler = Compiler::new(registries, filename);
    compiler.declare(fragment)?;
    Ok(compiler.config)
}

struct Compiler<'a> {
    registries: Registries<'a>,
    filename: &'a str,
    config: WorkflowConfig,
    /// Où citer une erreur de script : position, déjà mise en forme, de sa
    /// référence.
    references: IndexMap<(bool, String), String>,
    /// Cibles de `SWITCH`, contrôlées une fois tous les états connus.
    targets: Vec<At<String>>,
}

/// Bloc où une condition ou un argument est écrit : il décide de ce que
/// désignent `@IncomingEvent`, `@state` et `@artifact`.
#[derive(Clone, Copy, Default)]
struct Scope<'s> {
    event: Option<&'s str>,
    state: Option<&'s StateConfig>,
    /// Contrôle d'un script à sa déclaration : le bloc est encore inconnu.
    checking: bool,
    action: bool,
}

/// Met en forme une erreur à l'endroit où le chemin est écrit.
type Raise<'r> = &'r dyn Fn(ErrorKind, &str) -> Error;

fn duplicated(message: String) -> (ErrorKind, String) {
    (ErrorKind::DuplicatedName, message)
}

impl<'a> Compiler<'a> {
    fn new(registries: Registries<'a>, filename: &'a str) -> Self {
        Self {
            registries,
            filename,
            config: WorkflowConfig::default(),
            references: IndexMap::new(),
            targets: Vec::new(),
        }
    }

    fn place(&self, position: Position) -> String {
        if self.filename.is_empty() {
            position.to_string()
        } else {
            format!("{}:{position}", self.filename)
        }
    }

    fn error(&self, position: Position, kind: ErrorKind, message: impl std::fmt::Display) -> Error {
        Error::new(kind, format!("{}: {message}", self.place(position)))
    }

    fn fail<T>(&self, position: Position, (kind, message): (ErrorKind, String)) -> Result<T> {
        Err(self.error(position, kind, message))
    }

    // ----- script -----

    fn declare(&mut self, script: &Script) -> Result<()> {
        if let Some(label) = &script.description {
            self.config.label.clone_from(label);
        }
        for At { node, position } in &script.declarations {
            self.declaration(node, *position)?;
        }
        Ok(())
    }

    fn full(&mut self, script: &Script) -> Result<()> {
        self.config.name.clone_from(&script.name);
        self.config.version = script.version.unwrap_or(1);
        self.config.concurrency = script.concurrency.unwrap_or(1);
        self.config.filters = script.filters.iter().cloned().collect();
        self.declare(script)?;
        // Une constante peut être déclarée après la règle qui l'utilise :
        // les scripts sont contrôlés une fois toutes les déclarations vues.
        self.check_scripts()?;

        for At { node, position } in &script.states {
            let state = self.state(node)?;
            if self.config.states.contains_key(&state.name) {
                let name = text::repr(&state.name);
                return self.fail(
                    *position,
                    duplicated(format!("state {name} is already defined")),
                );
            }
            self.config.states.insert(state.name.clone(), state);
        }
        if let Some(At { node, position }) = &script.initializers {
            for initializer in node {
                let compiled = self.initializer(initializer)?;
                if self.config.initializers.contains_key(&compiled.event_name) {
                    let name = text::repr(&compiled.event_name);
                    let message = format!("initializer for event {name} is already defined");
                    return self.fail(*position, duplicated(message));
                }
                self.config
                    .initializers
                    .insert(compiled.event_name.clone(), compiled);
            }
        }
        for At { node, position } in &self.targets {
            if !self.config.states.contains_key(node) {
                let message = format!("missing state name {node}");
                return self.fail(*position, (ErrorKind::MissingState, message));
            }
        }
        self.config.finish()
    }

    // ----- déclarations -----

    fn declaration(&mut self, declaration: &Declaration, define: Position) -> Result<()> {
        match declaration {
            Declaration::Event(event) => {
                let declared = self.event(event)?;
                if self.config.events.contains_key(&event.name) {
                    let name = text::repr(&event.name);
                    let message = format!("event {name} is already declared");
                    return self.fail(define, duplicated(message));
                }
                self.config.events.insert(event.name.clone(), declared);
            }
            Declaration::Rule(function) => self.function(function, FunctionKind::Rule)?,
            Declaration::Action(function) => self.function(function, FunctionKind::Action)?,
            Declaration::Artifact(artifact) => {
                let declared = self.artifact(artifact)?;
                let name = &artifact.name;
                if self.config.artifacts.contains_key(name) {
                    let message = format!("artifact {} is already declared", text::repr(name));
                    return self.fail(define, duplicated(message));
                }
                self.references
                    .insert((true, name.clone()), self.place(define));
                self.config.artifacts.insert(name.clone(), declared);
            }
            Declaration::Const(constant) => {
                let name = &constant.name;
                if self.config.constants.contains_key(name) {
                    let message = format!("constant {} is already declared", text::repr(name));
                    return self.fail(define, duplicated(message));
                }
                let value = match &constant.value {
                    ConstValue::Text(text) => text.clone().into(),
                    ConstValue::Number(number) => (*number).into(),
                };
                let label = constant.label.clone();
                self.config
                    .constants
                    .insert(name.clone(), DeclaredConstant { value, label });
            }
        }
        Ok(())
    }

    fn schema(
        &self,
        reference: Option<&At<String>>,
        position: Position,
    ) -> Result<(String, Option<Arc<Schema>>)> {
        let Some(At { node: name, .. }) = reference else {
            return Ok(Default::default());
        };
        let schema = match self.registries.schemas {
            Some(schemas) => {
                let schema = schemas.get(name);
                Some(
                    schema
                        .map_err(|e| self.error(position, e.kind(), &e))?
                        .clone(),
                )
            }
            None => None,
        };
        Ok((name.clone(), schema))
    }

    /// Refuse une référence à un script inconnu, si un registre est fourni.
    fn script_reference(&self, owner: &str, reference: &At<String>) -> Result<()> {
        let Some(scripts) = self.registries.scripts else {
            return Ok(());
        };
        scripts.get(&reference.node).map(drop).map_err(|error| {
            self.error(
                reference.position,
                error.kind(),
                format!("{owner}: {error}"),
            )
        })
    }

    fn event(&self, event: &EventDeclaration) -> Result<DeclaredEvent> {
        let (schema_ref, schema) = self.schema(event.schema.as_ref(), event.position)?;
        let mut dedup_keys: Vec<String> = Vec::new();
        for At {
            node: key,
            position,
        } in &event.unique
        {
            if dedup_keys.contains(key) {
                let message = format!("duplicated UNIQUE property {}", text::repr(key));
                return self.fail(*position, duplicated(message));
            }
            dedup_keys.push(key.clone());
        }
        Ok(DeclaredEvent {
            name: event.name.clone(),
            label: event.label.clone(),
            schema_ref,
            schema,
            dedup_keys,
        })
    }

    fn artifact(&self, artifact: &ArtifactDeclaration) -> Result<DeclaredArtifact> {
        let position = artifact
            .schema
            .as_ref()
            .unwrap_or(&artifact.script)
            .position;
        let (schema_ref, schema) = self.schema(artifact.schema.as_ref(), position)?;
        let owner = format!("artifact {}", text::repr(&artifact.name));
        self.script_reference(&owner, &artifact.script)?;
        Ok(DeclaredArtifact {
            name: artifact.name.clone(),
            label: artifact.label.clone(),
            schema_ref,
            schema,
            script_ref: artifact.script.node.clone(),
        })
    }

    fn function(&mut self, function: &FunctionDeclaration, kind: FunctionKind) -> Result<()> {
        let name = &function.name;
        let shown = text::repr(name);
        if let Some(previous) = self.config.functions.get(name) {
            let message = format!("{kind} {shown} is already declared as a {}", previous.kind);
            return self.fail(function.position, duplicated(message));
        }
        let mut parameters = IndexMap::new();
        for At {
            node: (kind, parameter),
            position,
        } in &function.parameters
        {
            if parameters.insert(parameter.clone(), *kind).is_some() {
                let message = format!("duplicated parameter {}", text::repr(parameter));
                return self.fail(*position, duplicated(message));
            }
        }
        if let Some(reference) = &function.script {
            // Une règle est un script ou une fonction Rust, jamais les deux.
            if kind == FunctionKind::Rule && self.registries.rules.contains(name) {
                let message = format!(
                    "rule {shown} references a script (AS @...) and is also registered in code; \
                     keep only one"
                );
                return self.fail(function.position, duplicated(message));
            }
            self.script_reference(&format!("{kind} {shown}"), reference)?;
            self.references
                .insert((false, name.clone()), self.place(reference.position));
        }
        let declared = DeclaredFunction {
            name: name.clone(),
            kind,
            label: function.label.clone(),
            parameters,
            script_ref: function
                .script
                .as_ref()
                .map(|s| s.node.clone())
                .unwrap_or_default(),
        };
        self.config.functions.insert(name.clone(), declared);
        Ok(())
    }

    /// Contrôle chaque script de règle et d'artefact, utilisé ou non.
    fn check_scripts(&self) -> Result<()> {
        let Some(scripts) = self.registries.scripts else {
            return Ok(());
        };
        let scope = Scope {
            checking: true,
            ..Scope::default()
        };
        let suffix = |artifact: bool, name: &String| {
            let owner = if artifact { "artifact" } else { "rule" };
            let place = &self.references[&(artifact, name.clone())];
            format!(" (in {owner} {} declared at {place})", text::repr(name))
        };
        for function in self.config.functions.values() {
            if function.kind == FunctionKind::Rule && !function.script_ref.is_empty() {
                self.rule_script(function, scripts, scope)
                    .map_err(|error| error.suffixed(&suffix(false, &function.name)))?;
            }
        }
        for artifact in self.config.artifacts.values() {
            self.artifact_script(artifact, scripts, scope)
                .map_err(|error| error.suffixed(&suffix(true, &artifact.name)))?;
        }
        Ok(())
    }

    fn document(&self, scope: Scope<'_>) -> DocumentSource {
        DocumentSource {
            state: scope.state.map(|s| s.name.clone()).unwrap_or_default(),
            constants: self.config.constant_values(),
        }
    }

    /// Compilé à chaque site d'appel : `@state` et le contrôle des chemins
    /// dépendent du bloc appelant.
    fn rule_script(
        &self,
        function: &DeclaredFunction,
        scripts: &ScriptRegistry,
        scope: Scope<'_>,
    ) -> Result<CompiledScript> {
        let script = scripts.get(&function.script_ref)?;
        scripts.compile(&ScriptBinding {
            owner: &function.name,
            parameters: &function.parameters,
            document: self.document(scope),
            script,
            paths: &|raw, position| self.script_path(raw, position, &script.origin, scope),
        })
    }

    fn artifact_script(
        &self,
        declared: &DeclaredArtifact,
        scripts: &ScriptRegistry,
        scope: Scope<'_>,
    ) -> Result<Producer> {
        let origin = &scripts.get(&declared.script_ref)?.origin;
        artifact::producer(declared, scripts, self.document(scope), &|raw, position| {
            self.script_path(raw, position, origin, scope)
        })
    }

    /// Chemin écrit dans un script : ses erreurs sont positionnées dans le
    /// script, et `@artifact` n'y est pas disponible.
    fn script_path(
        &self,
        raw: &str,
        position: Position,
        origin: &str,
        scope: Scope<'_>,
    ) -> Result<ArgumentValue> {
        let raise =
            |kind, message: &str| Error::new(kind, format!("{origin}:{position}: {message}"));
        let path = read_path(raw).map_err(|e| raise(e.kind(), e.message()))?;
        let scope = Scope {
            action: false,
            ..scope
        };
        self.path(&path, &raise, scope)
    }

    // ----- états -----

    fn state(&mut self, state: &State) -> Result<StateConfig> {
        let (schema_ref, schema) = self.schema(state.schema.as_ref(), state.position)?;
        // Ce que les chemins `@state` ont besoin de connaître de l'état.
        let header = StateConfig {
            name: state.name.clone(),
            label: state.label.clone(),
            schema_ref,
            schema,
            ..StateConfig::default()
        };
        let scope = Scope {
            state: Some(&header),
            ..Scope::default()
        };
        let mut events = IndexMap::new();
        let (mut enter_rules, mut exit_rules) = (Vec::new(), Vec::new());
        for action in &state.actions {
            let rule = self.block(&action.block, scope)?;
            if action.on_enter {
                enter_rules.push(rule.clone());
            }
            if action.on_exit {
                exit_rules.push(rule);
            }
        }
        for At { node, position } in &state.handlers {
            let handler = self.handler(node, scope)?;
            if events.contains_key(&handler.name) {
                let message = format!(
                    "event {} is already handled in state {}",
                    text::repr(&handler.name),
                    text::repr(&state.name)
                );
                return self.fail(*position, duplicated(message));
            }
            if let Trigger::Expire { minutes, .. } = node.trigger {
                let (enter, exit) = expiration_rules(minutes);
                enter_rules.push(enter);
                exit_rules.push(exit);
            }
            events.insert(handler.name.clone(), handler);
        }
        Ok(StateConfig {
            events,
            enter_rules,
            exit_rules,
            ..header
        })
    }

    fn initializer(&mut self, initializer: &Initializer) -> Result<InitializerConfig> {
        self.targets.push(initializer.target.clone());
        let scope = Scope {
            event: Some(&initializer.event),
            ..Scope::default()
        };
        Ok(InitializerConfig {
            event_name: initializer.event.clone(),
            recursive: initializer.recursive,
            target_state: initializer.target.node.clone(),
            guard: self.guard(initializer.guard.as_ref(), scope)?,
        })
    }

    fn handler(&mut self, handler: &Handler, scope: Scope<'_>) -> Result<EventHandlerConfig> {
        let (name, expires) = match &handler.trigger {
            Trigger::Event(name) => (name.as_str(), false),
            Trigger::Expire { .. } => (constants::EXPIRED_EVENT, true),
        };
        let scope = Scope {
            event: Some(name),
            ..scope
        };
        let mut transitions = Vec::new();
        for branch in &handler.branches {
            let mut guard = self.guard(branch.guard.as_ref(), scope)?;
            if expires {
                guard = Some(still_in_state(guard));
            }
            let rules = branch.blocks.iter().map(|block| self.block(block, scope));
            let rules = rules.collect::<Result<_>>()?;
            let mut target_state = String::new();
            if let Some(target) = &branch.target {
                target_state.clone_from(&target.node);
                self.targets.push(target.clone());
            }
            transitions.push(TransitionConfig {
                target_state,
                guard,
                rules,
            });
        }
        Ok(EventHandlerConfig {
            name: name.to_owned(),
            transitions,
        })
    }

    fn block(&self, block: &Block, scope: Scope<'_>) -> Result<RuleConfig> {
        let guard = self.guard(block.guard.as_ref(), scope)?;
        let mut actions = Vec::new();
        for step in &block.steps {
            match step {
                Step::Store(items) => actions.extend(items.iter().map(|(key, value)| {
                    let literal = |text: &String| ArgumentValue::Literal(text.clone().into());
                    ActionConfig {
                        name: format!("update {key}"),
                        label: format!("update {key} to {value}"),
                        kind: constants::SET_VALUE_ACTION.into(),
                        delay: block.delay,
                        arguments: [
                            ("key".into(), literal(key)),
                            ("value".into(), literal(value)),
                        ]
                        .into(),
                    }
                })),
                Step::Execute { kind, calls } => {
                    for call in calls {
                        actions.push(ActionConfig {
                            name: call.node.name.clone(),
                            label: self
                                .config
                                .functions
                                .get(&call.node.name)
                                .map(|declared| declared.label.clone())
                                .unwrap_or_default(),
                            delay: block.delay,
                            kind: kind.as_deref().unwrap_or(constants::PUSH_ACTION).into(),
                            arguments: self.action_arguments(call, scope)?,
                        });
                    }
                }
            }
        }
        Ok(RuleConfig { guard, actions })
    }

    fn action_arguments(
        &self,
        call: &At<Call>,
        scope: Scope<'_>,
    ) -> Result<IndexMap<String, ArgumentValue>> {
        let name = text::repr(&call.node.name);
        // Règles et actions partagent leurs noms : une règle déclarée est
        // acceptée ici, comme elle l'a toujours été.
        let Some(declared) = self.config.functions.get(&call.node.name) else {
            let message = format!("action {name} is not declared (DEFINE ACTION)");
            return self.fail(call.position, (ErrorKind::InvalidMethodReference, message));
        };
        let scope = Scope {
            action: true,
            ..scope
        };
        let mut arguments = IndexMap::new();
        for At {
            node: argument,
            position,
        } in &call.node.arguments
        {
            let key = text::repr(&argument.name);
            if arguments.contains_key(&argument.name) {
                let message = format!("duplicated argument {key} in call to action {name}");
                return self.fail(*position, duplicated(message));
            }
            let Some(kind) = declared.parameters.get(&argument.name) else {
                let message = format!(
                    "unknown argument {key} in call to action {name}; expected: {}",
                    text::sorted_names(declared.parameters.keys())
                );
                return self.fail(*position, (ErrorKind::InvalidArgumentName, message));
            };
            let value = self.argument(argument, *position, Some(*kind), scope)?;
            arguments.insert(argument.name.clone(), value);
        }
        let missing: Vec<_> = declared
            .parameters
            .keys()
            .filter(|name| !arguments.contains_key(*name))
            .collect();
        if !missing.is_empty() {
            let message = format!(
                "missing argument(s) {} in call to action {name}",
                text::sorted_names(missing)
            );
            return self.fail(call.position, (ErrorKind::MissingArgumentName, message));
        }
        Ok(arguments)
    }

    // ----- conditions -----

    fn guard(&self, guard: Option<&Guarded>, scope: Scope<'_>) -> Result<Option<Arc<Guard>>> {
        let Some(guard) = guard else {
            return Ok(None);
        };
        let (condition, code) = self.condition(&guard.condition, scope)?;
        Ok(Some(Arc::new(Guard {
            condition,
            text: guard.source.text.clone(),
            code,
            span: Some(guard.source.span),
        })))
    }

    fn condition(&self, node: &ConditionNode, scope: Scope<'_>) -> Result<(Condition, String)> {
        Ok(match node {
            ConditionNode::Call(call) => self.rule_call(call, scope)?,
            ConditionNode::Not(inner) => {
                let (inner, code) = self.condition(inner, scope)?;
                (Condition::Not(Box::new(inner)), format!("NOT {code}"))
            }
            ConditionNode::And(left, right) => {
                let (left, left_code) = self.condition(left, scope)?;
                let (right, right_code) = self.condition(right, scope)?;
                (
                    Condition::And(Box::new(left), Box::new(right)),
                    format!("({left_code} AND {right_code})"),
                )
            }
            ConditionNode::Or(left, right) => {
                let (left, left_code) = self.condition(left, scope)?;
                let (right, right_code) = self.condition(right, scope)?;
                (
                    Condition::Or(Box::new(left), Box::new(right)),
                    format!("({left_code} OR {right_code})"),
                )
            }
            ConditionNode::Group(inner) => {
                let (inner, code) = self.condition(inner, scope)?;
                (inner, format!("({code})"))
            }
        })
    }

    fn rule_call(&self, call: &At<Call>, scope: Scope<'_>) -> Result<(Condition, String)> {
        let At {
            node: Call { name, arguments },
            position,
        } = call;
        let shown = text::repr(name);
        let declared = self.config.functions.get(name);
        let scripted = declared.filter(|declared| !declared.script_ref.is_empty());
        let provided: Vec<&str> = arguments.iter().map(|a| a.node.name.as_str()).collect();

        let callee = if let Some(declared) = scripted {
            let Some(scripts) = self.registries.scripts else {
                let message = format!(
                    "rule {shown} is implemented by script @{} but no ScriptRegistry was provided",
                    declared.script_ref
                );
                return self.fail(*position, (ErrorKind::InvalidMethodReference, message));
            };
            let script = self
                .rule_script(declared, scripts, scope)
                .map_err(|error| {
                    let place = self.place(*position);
                    error.suffixed(&format!(" (in rule {shown} called at {place})"))
                })?;
            let missing: Vec<_> = declared
                .parameters
                .keys()
                .filter(|parameter| !provided.contains(&parameter.as_str()))
                .collect();
            if !missing.is_empty() {
                let missing = text::names(missing);
                let message = format!("missing argument(s) {missing} in call to rule {shown}");
                return self.fail(*position, (ErrorKind::MissingArgumentName, message));
            }
            Callee::Script(script)
        } else {
            let Some((signature, rule)) = self.registries.rules.get(name) else {
                let message = format!("rule {shown} is not registered");
                return self.fail(*position, (ErrorKind::InvalidMethodReference, message));
            };
            signature
                .check(&format!("rule {shown}"), &provided)
                .map_err(|error| self.error(*position, error.kind(), &error))?;
            Callee::Rule(rule.clone())
        };

        let mut resolved: Vec<(String, ArgumentValue)> = Vec::new();
        for At {
            node: argument,
            position,
        } in arguments
        {
            let key = text::repr(&argument.name);
            let kind = declared.map(|d| d.parameters.get(&argument.name).copied());
            if let (Some(declared), Some(None)) = (declared, kind) {
                let message = format!(
                    "unknown argument {key} in call to rule {shown}; declared: {}",
                    text::sorted_names(declared.parameters.keys())
                );
                return self.fail(*position, (ErrorKind::InvalidArgumentName, message));
            }
            if resolved.iter().any(|(name, _)| *name == argument.name) {
                let message = format!("duplicated argument {key} in call to rule {shown}");
                return self.fail(*position, duplicated(message));
            }
            let value = self.argument(argument, *position, kind.flatten(), scope)?;
            resolved.push((argument.name.clone(), value));
        }
        let code: Vec<_> = arguments
            .iter()
            .map(|a| format!("{}={}", a.node.name, a.node.raw))
            .collect();
        let condition = Condition::Call {
            name: name.clone(),
            callee,
            arguments: resolved,
        };
        Ok((condition, format!("{name}({})", code.join(", "))))
    }

    // ----- arguments et chemins -----

    /// Un nom nu désigne une constante si elle existe, sinon c'est un texte.
    fn argument(
        &self,
        argument: &Argument,
        position: Position,
        kind: Option<ParamType>,
        scope: Scope<'_>,
    ) -> Result<ArgumentValue> {
        let value = match &argument.value {
            ArgumentNode::Path(path) => {
                let raise = |kind, message: &str| self.error(position, kind, message);
                return self.path(path, &raise, scope);
            }
            ArgumentNode::Text(text) => Json::from(text.clone()),
            ArgumentNode::Name(name) => match self.config.constants.get(name) {
                Some(constant) => constant.value.clone(),
                None => name.clone().into(),
            },
        };
        convert(&value, kind)
            .map(ArgumentValue::Literal)
            .map_err(|message| self.error(position, ErrorKind::InvalidArgumentValue, message))
    }

    fn path(&self, node: &PathNode, raise: Raise<'_>, scope: Scope<'_>) -> Result<ArgumentValue> {
        let path = DocumentPath(node.segments.clone());
        match node.root.to_lowercase().as_str() {
            "incomingevent" => {
                let declared = scope.event.filter(|_| !scope.checking);
                if let Some(event) = declared.and_then(|name| self.config.events.get(name))
                    && let Some(schema) = &event.schema
                {
                    PathCheck {
                        root: "IncomingEvent",
                        owner: format!("event {}", text::repr(&event.name)),
                        schema_ref: &event.schema_ref,
                    }
                    .check(
                        &path,
                        0,
                        with_base(base_event_schema(), schema),
                        raise,
                    )?;
                }
                Ok(ArgumentValue::Event(path))
            }
            "state" => {
                let state = match scope.state {
                    _ if scope.checking => String::new(),
                    Some(state) => {
                        if let Some(schema) = &state.schema {
                            PathCheck {
                                root: "state",
                                owner: format!("state {}", text::repr(&state.name)),
                                schema_ref: &state.schema_ref,
                            }
                            .check(
                                &path,
                                0,
                                with_base(base_state_schema(), schema),
                                raise,
                            )?;
                        }
                        state.name.clone()
                    }
                    None => {
                        return Err(raise(
                            ErrorKind::InvalidArgumentValue,
                            "@state is only available inside a DEFINE STATE block \
                             (no state exists yet in INITIALIZE WORKFLOW)",
                        ));
                    }
                };
                Ok(ArgumentValue::State { path, state })
            }
            "artifact" => self.artifact_path(path, raise, scope),
            _ => context_path(node, raise),
        }
    }

    fn artifact_path(
        &self,
        path: DocumentPath,
        raise: Raise<'_>,
        scope: Scope<'_>,
    ) -> Result<ArgumentValue> {
        if !scope.action {
            return Err(raise(
                ErrorKind::InvalidArgumentValue,
                ARTIFACT_OUT_OF_ACTION,
            ));
        }
        let Some(Segment::Key(name)) = path.0.first().cloned() else {
            return Err(raise(
                ErrorKind::InvalidArgumentValue,
                "@artifact needs an artifact name: @artifact.<Name>",
            ));
        };
        let shown = text::repr(&name);
        let Some(declared) = self.config.artifacts.get(&name) else {
            let declared = text::sorted_names(self.config.artifacts.keys());
            return Err(raise(
                ErrorKind::InvalidArgumentValue,
                &format!("unknown artifact {shown} (DEFINE ARTIFACT); declared: {declared}"),
            ));
        };
        let Some(scripts) = self.registries.scripts else {
            return Err(raise(
                ErrorKind::InvalidMethodReference,
                &format!(
                    "artifact {shown} is produced by script @{} but no ScriptRegistry was provided",
                    declared.script_ref
                ),
            ));
        };
        let producer = self.artifact_script(declared, scripts, scope)?;
        if let Some(schema) = &declared.schema {
            PathCheck {
                root: "artifact",
                owner: format!("artifact {shown}"),
                schema_ref: &declared.schema_ref,
            }
            .check(&path, 1, schema.document().clone(), raise)?;
        }
        Ok(ArgumentValue::Artifact(ArtifactPath {
            path,
            name,
            producer,
        }))
    }
}

const ARTIFACT_OUT_OF_ACTION: &str = "@artifact.<Name> is only available in EXECUTE action \
     arguments (an artifact is data handed to an action)";

fn context_path(node: &PathNode, raise: Raise<'_>) -> Result<ArgumentValue> {
    if node.brackets {
        return Err(raise(
            ErrorKind::InvalidArgumentValue,
            &format!(
                "index/key segments are only supported on @IncomingEvent and @state paths, \
                 not on @{}",
                node.root
            ),
        ));
    }
    Ok(ArgumentValue::Context(ContextRef::parse(&node.raw)))
}

fn read_path(raw: &str) -> Result<PathNode> {
    parse_path(raw).map_err(|errors| {
        let details: Vec<_> = errors.iter().map(|e| e.message.as_str()).collect();
        Error::new(
            ErrorKind::InvalidArgumentValue,
            format!("invalid path {}: {}", text::repr(raw), details.join("; ")),
        )
    })
}

/// Chemin écrit dans un script, sans workflow pour le contrôler.
pub(crate) fn lazy_path(raw: &str, state: &str) -> Result<ArgumentValue> {
    let node = read_path(raw)?;
    let path = DocumentPath(node.segments.clone());
    let raise = |kind, message: &str| Error::new(kind, message);
    match node.root.to_lowercase().as_str() {
        "incomingevent" => Ok(ArgumentValue::Event(path)),
        "state" => Ok(ArgumentValue::State {
            path,
            state: state.to_owned(),
        }),
        "artifact" => Err(raise(
            ErrorKind::InvalidArgumentValue,
            ARTIFACT_OUT_OF_ACTION,
        )),
        _ => context_path(&node, &raise),
    }
}

/// Convertit un littéral vers le type déclaré.
fn convert(value: &Json, kind: Option<ParamType>) -> Result<Json, String> {
    let (converted, target) = match kind {
        None => return Ok(value.clone()),
        Some(ParamType::Text) => return Ok(text::display(value).into()),
        Some(ParamType::Integer) => (
            match value {
                Json::String(text) => text.trim().parse::<i64>().ok().map(Json::from),
                other => Some(other.clone()),
            },
            "int",
        ),
        Some(ParamType::Decimal) => {
            let number = match value {
                Json::String(text) => text.trim().parse::<f64>().ok(),
                other => other.as_f64(),
            };
            let finite = number.filter(|number| number.is_finite());
            (finite.map(Json::from), "float")
        }
    };
    converted.ok_or_else(|| format!("cannot convert {} to {target}", text::repr_json(value)))
}

/// Schéma métier complété des propriétés du socle de son objet.
fn with_base(base: &Schema, schema: &Schema) -> Json {
    let mut properties: Map<String, Json> = base.properties().cloned().unwrap_or_default();
    if let Some(own) = schema.properties() {
        properties.extend(own.clone());
    }
    let mut document = schema.document().clone();
    if let Some(document) = document.as_object_mut() {
        document.insert("properties".into(), properties.into());
    }
    document
}

/// Contrôle d'un chemin contre le schéma de l'objet qu'il parcourt.
struct PathCheck<'a> {
    root: &'a str,
    owner: String,
    schema_ref: &'a str,
}

impl PathCheck<'_> {
    /// Refuse une propriété absente de `properties`. S'arrête sans erreur
    /// dès que le schéma ne permet plus de trancher (`$ref`, `anyOf`…).
    fn check(
        &self,
        path: &DocumentPath,
        skip: usize,
        schema: Json,
        raise: Raise<'_>,
    ) -> Result<()> {
        let mut node = Some(&schema);
        for (depth, segment) in path.0.iter().enumerate().skip(skip) {
            let Some(current) = node.and_then(Json::as_object).filter(|s| !undecidable(s)) else {
                return Ok(());
            };
            let Segment::Key(name) = segment else {
                node = current.get("items");
                continue;
            };
            let Some(known) = current.get("properties").and_then(Json::as_object) else {
                return Ok(());
            };
            node = known.get(name);
            if node.is_none() {
                let shown = DocumentPath(path.0[..=depth].to_vec()).display(self.root);
                return Err(raise(
                    ErrorKind::InvalidArgumentValue,
                    &format!(
                        "unknown property {} in {} (schema @{}); known: {}",
                        text::repr(&shown),
                        self.owner,
                        self.schema_ref,
                        text::sorted_names(known.keys())
                    ),
                ));
            }
        }
        Ok(())
    }
}

fn undecidable(schema: &Map<String, Json>) -> bool {
    ["$ref", "allOf", "anyOf", "oneOf", "patternProperties"]
        .iter()
        .any(|key| schema.contains_key(*key))
        || schema
            .get("additionalProperties")
            .is_some_and(Json::is_object)
}

// ----- EXPIRE AFTER -----

/// À l'entrée de l'état, pousser le rappel différé ; à la sortie, l'annuler
/// sauf si l'on sort à cause de l'expiration.
fn expiration_rules(delay: u64) -> (RuleConfig, RuleConfig) {
    let action = |name: &str, label: &str, delay| ActionConfig {
        name: name.into(),
        label: label.into(),
        delay,
        kind: constants::PUSH_ACTION.into(),
        arguments: IndexMap::new(),
    };
    let not_expired = Guard {
        condition: Condition::NotExpired,
        text: format!("@IncomingEvent.Name != '{}'", constants::EXPIRED_EVENT),
        code: String::new(),
        span: None,
    };
    (
        RuleConfig {
            guard: None,
            actions: vec![action(constants::EXPIRED_EVENT, "Expiration", delay)],
        },
        RuleConfig {
            guard: Some(Arc::new(not_expired)),
            actions: vec![action(
                constants::CANCEL_REMINDER_ACTION,
                "Cancel Expiration",
                0,
            )],
        },
    )
}

/// L'expiration ne vaut que si l'état n'a pas changé depuis.
fn still_in_state(own: Option<Arc<Guard>>) -> Arc<Guard> {
    const TEXT: &str = "@IncomingEvent.CurrentState == @Workflow.CurrentState";
    Arc::new(match own {
        None => Guard {
            condition: Condition::StillInState(None),
            text: TEXT.into(),
            code: String::new(),
            span: None,
        },
        Some(own) => Guard {
            condition: Condition::StillInState(Some(Box::new(own.condition.clone()))),
            text: format!("{TEXT} AND {}", own.text),
            code: own.code.clone(),
            span: own.span,
        },
    })
}
