# urban-workflow

Moteur de workflow piloté par un **langage dédié** : on décrit une machine à
états dans un fichier texte, le moteur reçoit des événements JSON, fait avancer
les dossiers et produit les messages à envoyer.

Portage en Rust de [urban-workflow](https://github.com/gaelgael5/urban-workflow)
(Python). Les deux versions lisent les mêmes scripts.

- **Essayer dans le navigateur** : <https://tasty-dandy.github.io/workflow/>
  (branche `dev`, tout s'exécute dans la page)
- **Utiliser en Rust** : [README du crate](crates/urban-workflow/README.md)
- **Écrire un workflow** : [guide du langage](docs/guide-dsl.md),
  [langage des règles](docs/langage-expression.md),
  [artefacts](docs/guide-artefacts.md) et [messages](docs/guide-messages.md)

## Avancement

| Étape | Contenu | État |
|---|---|---|
| 1 | Langage, règles, schémas, moteur, stockage en mémoire, page de test | fait |
| 2 | Artefacts et messages en JSLT, avec [urban-json](https://crates.io/crates/urban-json) | fait |
| 3 | Stockage SQL | à faire |

## Organisation

| Dossier | Contenu |
|---|---|
| `crates/urban-workflow` | la bibliothèque, publiée sur crates.io |
| `apps/playground-web` | la page de test statique |
| `docs`, `grammar` | guides et grammaire de référence |
| `tools/golden` | comparaison avec la version Python |

## Branches

Le travail se fait sur une branche tirée de `dev`.

- `dev` : chaque mise à jour publie la page de test.
- `main` : chaque mise à jour publie sur crates.io la version inscrite dans
  `Cargo.toml`, si elle n'y est pas déjà. **Changer la version avant de
  fusionner vers `main`** pour livrer.

## Développer

```bash
cargo test --workspace
```

La page de test se construit avec `apps/playground-web/build.sh` (cible
`wasm32-unknown-unknown` et `wasm-bindgen-cli`), puis se sert avec n'importe quel
serveur de fichiers depuis `target/site`.

## Différences avec la version Python

Voir [docs/ecarts-python.md](docs/ecarts-python.md).

## Licence

MIT. Les fichiers de `grammar/` sont sous licence Apache 2.0.
