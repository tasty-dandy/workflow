# Page de test

Le moteur Rust compilé en WebAssembly, avec l'interface du playground Python.
Aucune donnée ne quitte le navigateur.

- `src/` : l'API appelée par la page (analyse, diagramme, simulation…), et les
  fonctions Rust d'exemple ;
- `web/` : l'interface. `static/engine.js` relie les deux ;
- `web/static/vendor/` : bibliothèques tierces construites. `schema-editor.js`
  vient de `playground/schema-editor` dans le
  [dépôt Python](https://github.com/gaelgael5/urban-workflow) ;
- `tests/golden.rs` : comparaison avec la version Python (voir `tools/golden`).

```bash
apps/playground-web/build.sh
python3 -m http.server -d target/site
```
