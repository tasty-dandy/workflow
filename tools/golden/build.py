"""Rejoue les cas enregistrés dans l'API Python du playground et écrit les
réponses attendues, comparées ensuite par tests/golden.rs. Voir README.md.

    python build.py cas.json exemples.json golden.json
"""

import json
import re
import sys
from pathlib import Path

from urban_workflow_playground import app

EXTRA = Path(__file__).with_name("extra.json")
UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
DATE = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?([+-]\d\d:\d\d)?")
CALL = re.compile(r"\b([A-Za-z]\w*)\s*\(([^()]*)\)")
SYNTAX = re.compile(r"mismatched|extraneous|missing .* at |no viable|token recognition|attendu")
LOG = re.compile(r"^(\w+)\(.*\) (->|!!) (.*)$", re.DOTALL)


def rules_of(script, mode):
    """Règles à simuler : tout ce qui est appelé avec des arguments nommés.
    ``mode`` : toutes vraies, toutes fausses, ou selon la longueur du nom."""
    rules = {}
    for name, arguments in CALL.findall(script):
        names = rules.setdefault(name, {})
        names.update(dict.fromkeys(re.findall(r"(\w+)\s*=", arguments)))
    results = {"vraies": lambda _: True, "fausses": lambda _: False,
               "mixtes": lambda name: len(name) % 2 == 0}
    return [{"name": name, "result": results[mode](name),
             "params": [{"name": n} for n in names]} for name, names in rules.items()]


def requests():
    cases = json.load(open(sys.argv[1], encoding="utf-8"))
    for example in json.load(open(sys.argv[2], encoding="utf-8")).items():
        name, data = example
        cases[f"exemple {name}"] = {
            "scripts": [data["script"]], "schemas": data.get("schemas") or [],
            "expressions": [{"language": "expression", **s} for s in data.get("scripts") or []],
            "events": data.get("events") or [], "requests": [],
        }
    for case in json.load(open(EXTRA, encoding="utf-8")):
        cases[case.pop("name")] = {"schemas": [], "expressions": [], "events": [],
                                   "requests": [], **case}
    for name, case in cases.items():
        for request in case["requests"]:
            yield name, request["path"], request["body"]
        for script in case["scripts"]:
            yield name, "api/diagram", {"script": script}
            for mode in ("vraies", "fausses", "mixtes"):
                body = {"script": script, "rules": rules_of(script, mode),
                        "schemas": case["schemas"], "scripts": case["expressions"]}
                if mode == "vraies":
                    yield name, "api/analyze", body
                if mode == "vraies" and case["events"]:
                    for artifact in re.findall(r"DEFINE ARTIFACT (\w+)", script):
                        for state in ["", *re.findall(r"DEFINE STATE (\w+)", script)]:
                            yield name, "api/artifact-preview", {
                                **body, "artifact": artifact, "state": state,
                                "event": case["events"][0]}
                if case["events"]:
                    yield name, "api/simulate", {**body, "events": case["events"]}


def in_scope(body):
    """Hors du périmètre comparé : INCLUDE (le playground Python l'ignore),
    langages propres à un test."""
    if any(s.get("language", "expression") not in ("expression", "jslt") for s in body.get("scripts", [])):
        return False
    return "INCLUDE" not in body.get("script", "")


def respond(path, body):
    kinds = {
        "api/analyze": (app.AnalyzeRequest, app.analyze),
        "api/simulate": (app.SimulateRequest, app.simulate),
        "api/diagram": (app.DiagramRequest, app.diagram),
        "api/generate": (app.GenerateRequest, app.generate),
        "api/artifact-preview": (app.ArtifactPreviewRequest, app.artifact_preview),
    }
    model, function = kinds[path]
    return json.loads(json.dumps(function(model(**body))))


def normalize(value, known):
    """Efface ce qui change à chaque exécution ou d'un langage à l'autre."""
    if isinstance(value, str):
        value = UUID.sub(lambda m: m[0] if m[0] in known else "<uuid>", value)
        return DATE.sub(lambda m: m[0] if m[0] in known else "<date>", value)
    if isinstance(value, list):
        return [normalize(item, known) for item in value]
    if not isinstance(value, dict):
        return value
    out = {}
    for key, item in value.items():
        if key in ("python_scripts", "jslt_functions"):
            continue
        if key == "errors":
            item = errors(item)
        elif key == "error":
            item = "<erreur>"
        elif key == "log":
            item = [log(line) for line in item]
        out[key] = normalize(item, known)
    return out


def errors(entries):
    """Les textes des erreurs de syntaxe viennent d'ANTLR : seule compte la
    position de la première."""
    # Un aperçu d'artefact liste ses violations en simples textes : seul le
    # champ fautif se compare, le reste vient de la bibliothèque de schémas.
    entries = [{"message": e.split(": ")[0]} if isinstance(e, str) else e for e in entries]
    if any(SYNTAX.search(entry["message"]) for entry in entries):
        first = entries[0]
        return [{"line": first["line"], "column": first["column"]}]
    return [{**entry, "message": own_words(entry["message"])} for entry in entries]


def own_words(message):
    """Textes propres à une bibliothèque ou à un langage."""
    message = re.sub(r"^(schéma '[^']*' : )(?!.*appartien).*", r"\1<erreur>", message, flags=re.DOTALL)
    return message.replace("fonction Python fournie par le serveur", "<fonction native>")


def log(line):
    match = LOG.match(line)
    if match:
        outcome = match[3].lower() if match[2] == "->" else "<erreur>"
        return f"{match[1]} {match[2]} {outcome}"
    return line.replace("-> True", "-> true").replace("-> False", "-> false")


def main():
    golden, seen = [], set()
    for name, path, body in requests():
        key = json.dumps([path, body], sort_keys=True)
        if key in seen or not in_scope(body):
            continue
        seen.add(key)
        try:
            response = respond(path, body)
        except Exception as error:  # l'API Python elle-même échoue
            print("ignoré", name, path, repr(error)[:150], file=sys.stderr)
            continue
        golden.append({"name": name, "path": path, "body": body,
                       "expected": normalize(response, json.dumps(body))})
    with open(sys.argv[3], "w", encoding="utf-8") as out:
        out.write("[\n" + ",\n".join(json.dumps(g, ensure_ascii=False) for g in golden) + "\n]\n")
    print(len(golden), "cas", file=sys.stderr)


main()
