# Comparaison avec la version Python

`apps/playground-web/tests/golden.json` contient des requêtes et les réponses de
la version Python ; `tests/golden.rs` vérifie que la version Rust répond pareil.
Les cas viennent de ses tests, des exemples de sa page, et de `extra.json`.

Pour le régénérer, après `pip install -e . -e playground pytest` dans un clone de
[urban-workflow](https://github.com/gaelgael5/urban-workflow), branche `dev` :

```bash
GOLDEN_CASES=/tmp/cases.json PYTHONPATH=<ce dépôt>/tools/golden python -m pytest -p record
```

```bash
node <ce dépôt>/tools/golden/examples.js playground/urban_workflow_playground/static/uw/examples.js /tmp/examples.json
```

```bash
python <ce dépôt>/tools/golden/build.py /tmp/cases.json /tmp/examples.json <ce dépôt>/apps/playground-web/tests/golden.json
```

Sont ignorés les scripts `jslt` et les `INCLUDE`, et neutralisés les
identifiants, les dates du jour, et les textes d'erreur propres à une
bibliothèque.
