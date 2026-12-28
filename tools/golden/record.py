"""Extension pytest : enregistre les scripts, schémas, règles et événements
que les tests de la version Python font passer dans le moteur.

Un cas par test, écrit dans le fichier GOLDEN_CASES. Voir README.md.
"""

import json
import os

import pytest

CASES = {}
CURRENT = {"case": None}


def _case():
    return CURRENT["case"]


def _add(kind, value):
    case = _case()
    if case is None:
        return
    try:
        json.dumps(value)
    except (TypeError, ValueError):
        return
    if value not in case[kind]:
        case[kind].append(value)


@pytest.fixture(autouse=True)
def _golden_case(request):
    case = {"scripts": [], "schemas": [], "expressions": [], "events": [], "requests": []}
    CURRENT["case"] = CASES[request.node.nodeid] = case
    yield
    CURRENT["case"] = None


def _wrap(owner, name, before):
    original = getattr(owner, name)
    function = getattr(original, "__func__", original)

    def wrapper(*args, **kwargs):
        before(*args, **kwargs)
        return function(*args, **kwargs)

    setattr(owner, name, classmethod(wrapper) if hasattr(original, "__func__") else wrapper)


def pytest_configure(config):
    from urban_workflow.dsl.parser import WorkflowScriptParser
    from urban_workflow.engine.engine import WorkflowEngine
    from urban_workflow.schemas import SchemaRegistry
    from urban_workflow.scripts import ScriptRegistry
    from urban_workflow_playground import app

    _wrap(WorkflowScriptParser, "parse_string",
          lambda cls, source, filename="": _add("scripts", source))
    _wrap(SchemaRegistry, "add_yaml",
          lambda self, name, text, *a, **k: _add("schemas", {"name": name, "yaml": text}))

    def script(self, name, source, language="expression", *a, **k):
        _add("expressions", {"name": name, "language": language, "source": source})

    _wrap(ScriptRegistry, "add_script", script)
    _wrap(WorkflowEngine, "evaluate_event",
          lambda self, payload, *a, **k: isinstance(payload, dict) and _add("events", payload))
    for name in ("analyze", "simulate", "diagram", "generate", "artifact_preview"):
        def keep(request, *a, _name=name, **k):
            _add("requests", {"path": f"api/{_name.replace('_', '-')}", "body": request.model_dump()})
        _wrap(app, name, keep)


def pytest_unconfigure(config):
    with open(os.environ["GOLDEN_CASES"], "w", encoding="utf-8") as out:
        json.dump(CASES, out, ensure_ascii=False)
